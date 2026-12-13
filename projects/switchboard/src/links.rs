//! Live connections from running omp sessions.
//!
//! An extension inside each interactive omp session connects to a Unix socket
//! in the state directory. Over it the session says which session it is,
//! shows the text it is writing, and takes what the user types on the page.
//! Only the extension can put a message into its session, so a session
//! without one can be read on the page but not answered.
//!
//! Frames are JSON, one a line. From the session:
//! `hello {session, working, retrying, activeTool, queued, model, thinking,
//! modes}`,
//! `catalog {commands, magicWords}`, `partial {text}`, `changed`,
//! `pin {target}`, `result {requestId, ok, error}`, `pong`. To the session:
//! `command {requestId, session, action, text}` (`action` is `prompt`,
//! `abort`, or `control` with a `control` object), `ping`.

use std::collections::HashMap;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::OwnedReadHalf;
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Notify, broadcast, mpsc, oneshot, watch};
use tokio::time::Instant;

use crate::acp::DeliveryMode;
use crate::control::{
    CommandInfo, Control, MAX_MAGIC_WORDS, MagicWord, ThinkingLevel, commands_from,
};

const SOCKET: &str = "extension.sock";
/// Longest frame a session may send.
const LINE_BYTES: usize = 256 * 1024;
/// A quiet session is pinged this often, and dropped when it stays silent.
const PING: Duration = Duration::from_secs(20);
const SILENCE: Duration = Duration::from_secs(60);
/// How long a session has to say what it did with a command.
const ANSWER: Duration = Duration::from_secs(10);

/// A connected session, as the page sees it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkView {
    pub session: String,
    /// The agent is in the middle of a turn.
    pub working: bool,
    /// omp is between attempts of a failed model call.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub retrying: bool,
    /// Currently executing tool name, when reported by the extension.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_tool: Option<String>,
    /// Follow-up messages queued behind the active turn.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub queued: Vec<String>,
    /// The session's model, `provider/id`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking: Option<ThinkingLevel>,
    /// omp's plan and goal modes, when the terminal reports them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modes: Option<Modes>,
}

/// omp's plan and goal modes. A state this daemon does not know drops the
/// whole value rather than reach the page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Modes {
    pub plan: ModeState,
    pub goal: ModeState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModeState {
    Inactive,
    Active,
    Paused,
}

/// The text a session's assistant has written so far in an unfinished message.
#[derive(Clone, Debug, Serialize)]
pub struct Partial {
    pub session: String,
    pub text: String,
}

pub enum Action {
    /// Send this text as the user. A session that already took a message
    /// under the same `id` says so again without taking it twice.
    Prompt {
        text: String,
        id: Option<String>,
        deliver_as: DeliveryMode,
    },
    /// Stop the turn under way.
    Abort,
    /// Carry out `control`; once only under one `id`, as a prompt.
    Control {
        control: Control,
        id: Option<String>,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub enum CommandError {
    /// No extension speaks for the session; nothing was sent.
    NotConnected,
    /// The command was sent and no answer came, in time or before the
    /// connection closed; whether the session acted is unknown.
    Unanswered,
    /// The session answered that it did not act, and why.
    Refused(String),
}

pub struct Links {
    state: Mutex<State>,
    views: watch::Sender<Arc<Vec<LinkView>>>,
    partials: broadcast::Sender<Partial>,
    pins: mpsc::UnboundedSender<(String, String)>,
    pins_rx: Mutex<Option<mpsc::UnboundedReceiver<(String, String)>>>,
    changed: Notify,
}

#[derive(Default)]
struct State {
    /// Source of connection and request ids.
    counter: u64,
    /// The connection that speaks for each session.
    sessions: HashMap<String, Link>,
    /// Commands sent and not yet answered, by request id.
    pending: HashMap<String, Pending>,
    /// The magic words a session last reported. They are the user's, not a
    /// session's, so they outlive the session that told them.
    magic_words: Vec<MagicWord>,
}

struct Link {
    connection: u64,
    view: LinkView,
    listed: Arc<[CommandInfo]>,
    commands: mpsc::Sender<String>,
}

struct Pending {
    connection: u64,
    answer: oneshot::Sender<Result<(), String>>,
}

// Optional parts are read loosely: a frame that does not parse ends the
// connection, and a newer extension may send more than this daemon knows.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum Frame {
    #[serde(rename_all = "camelCase")]
    Hello {
        session: String,
        working: bool,
        #[serde(default)]
        retrying: bool,
        #[serde(default)]
        active_tool: Option<String>,
        #[serde(default)]
        queued: Vec<String>,
        #[serde(default)]
        model: Option<String>,
        #[serde(default)]
        thinking: Option<String>,
        #[serde(default)]
        modes: Option<serde_json::Value>,
    },
    #[serde(rename_all = "camelCase")]
    Catalog {
        #[serde(default)]
        commands: Vec<serde_json::Value>,
        #[serde(default)]
        magic_words: Vec<serde_json::Value>,
    },
    Partial {
        text: String,
    },
    Changed,
    Pin {
        target: String,
    },
    #[serde(rename_all = "camelCase")]
    Result {
        request_id: String,
        ok: bool,
        error: Option<String>,
    },
    Pong,
    /// A frame a newer extension sends that this daemon does not know.
    #[serde(other)]
    Unknown,
}

/// A short single-line value, or nothing.
fn short(text: Option<String>, max: usize) -> Option<String> {
    text.filter(|t| !t.is_empty() && t.len() <= max && !t.chars().any(char::is_control))
}

fn read_magic_words(words: Vec<serde_json::Value>) -> Vec<MagicWord> {
    words
        .into_iter()
        .filter_map(|word| serde_json::from_value::<MagicWord>(word).ok())
        .filter(MagicWord::is_valid)
        .take(MAX_MAGIC_WORDS)
        .collect()
}

impl Links {
    pub fn new() -> Arc<Links> {
        let (pins, pins_rx) = mpsc::unbounded_channel();
        Arc::new(Links {
            state: Mutex::default(),
            views: watch::Sender::new(Arc::default()),
            partials: broadcast::Sender::new(64),
            pins,
            pins_rx: Mutex::new(Some(pins_rx)),
            changed: Notify::new(),
        })
    }

    pub fn take_pins(&self) -> Option<mpsc::UnboundedReceiver<(String, String)>> {
        self.pins_rx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }

    /// Accepts sessions on the socket in `state_dir` until the process ends.
    pub fn listen(self: &Arc<Self>, state_dir: &Path) -> io::Result<()> {
        let path = state_dir.join(SOCKET);
        // A socket file outlives the daemon that made it. The caller holds the
        // database, so no other daemon is listening on this one.
        match std::fs::remove_file(&path) {
            Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
            Ok(()) | Err(_) => {}
        }
        let listener = UnixListener::bind(&path)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        let links = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                match listener.accept().await {
                    Ok((stream, _)) => {
                        tokio::spawn(Arc::clone(&links).serve(stream));
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "cannot accept a session connection");
                        tokio::time::sleep(Duration::from_secs(1)).await;
                    }
                }
            }
        });
        Ok(())
    }

    /// The connected sessions, sorted by id; changes as they come and go.
    pub fn views(&self) -> watch::Receiver<Arc<Vec<LinkView>>> {
        self.views.subscribe()
    }

    /// Text as sessions write it. A slow reader misses updates, and each
    /// update holds the whole text, so the next one catches it up.
    pub fn partials(&self) -> broadcast::Receiver<Partial> {
        self.partials.subscribe()
    }

    /// Returns once a session has said its transcript changed.
    pub async fn changed(&self) {
        self.changed.notified().await;
    }

    pub fn is_connected(&self, session: &str) -> bool {
        self.lock().sessions.contains_key(session)
    }

    /// Whether a connected session said omp is retrying a failed call.
    pub fn retrying(&self, session: &str) -> bool {
        self.lock()
            .sessions
            .get(session)
            .is_some_and(|link| link.view.retrying)
    }

    /// Whether a connected session said its plan mode is on.
    pub fn plan_active(&self, session: &str) -> bool {
        self.lock().sessions.get(session).is_some_and(|link| {
            link.view
                .modes
                .as_ref()
                .is_some_and(|modes| modes.plan == ModeState::Active)
        })
    }

    /// The commands a connected session's extension listed: its extension,
    /// prompt and skill commands, not omp's built-ins.
    pub fn listed_commands(&self, session: &str) -> Option<Arc<[CommandInfo]>> {
        self.lock()
            .sessions
            .get(session)
            .map(|link| Arc::clone(&link.listed))
    }

    /// The magic words a session last reported, empty until one has.
    pub fn magic_words(&self) -> Vec<MagicWord> {
        self.lock().magic_words.clone()
    }

    /// Has the session do `action`, and waits for it to say it did.
    pub async fn command(&self, session: &str, action: Action) -> Result<(), CommandError> {
        let (request, commands, answered) = {
            let mut state = self.lock();
            let link = state
                .sessions
                .get(session)
                .ok_or(CommandError::NotConnected)?;
            let (connection, commands) = (link.connection, link.commands.clone());
            state.counter += 1;
            let request = format!("r{}", state.counter);
            let (answer, answered) = oneshot::channel();
            state
                .pending
                .insert(request.clone(), Pending { connection, answer });
            (request, commands, answered)
        };
        let frame = match &action {
            Action::Prompt {
                text,
                id,
                deliver_as,
            } => {
                let mut f = json!({
                    "type": "command", "requestId": request, "session": session,
                    "action": "prompt", "text": text, "promptId": id,
                });
                if *deliver_as != DeliveryMode::FollowUp
                    && let Some(obj) = f.as_object_mut()
                {
                    obj.insert(
                        "deliverAs".into(),
                        serde_json::to_value(deliver_as).unwrap_or_default(),
                    );
                }
                f
            }
            Action::Abort => json!({
                "type": "command", "requestId": request, "session": session,
                "action": "abort", "text": null, "promptId": null,
            }),
            Action::Control { control, id } => json!({
                "type": "command", "requestId": request, "session": session,
                "action": "control", "control": control, "promptId": id,
            }),
        };
        let send_and_wait = async {
            if commands.send(frame.to_string()).await.is_err() {
                self.lock().pending.remove(&request);
                return Err(CommandError::NotConnected);
            }
            match answered.await {
                Ok(Ok(())) => Ok(()),
                Ok(Err(why)) => Err(CommandError::Refused(why)),
                // The connection closed and took the waiting answer with it. The
                // session may have acted first, so this is not "nothing sent".
                Err(_) => Err(CommandError::Unanswered),
            }
        };
        match tokio::time::timeout(ANSWER, send_and_wait).await {
            Ok(outcome) => outcome,
            Err(_) => {
                self.lock().pending.remove(&request);
                Err(CommandError::Unanswered)
            }
        }
    }

    // A poisoned lock still holds consistent maps: no holder panics midway.
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn publish(&self, state: &State) {
        let mut views: Vec<LinkView> = state
            .sessions
            .values()
            .map(|link| link.view.clone())
            .collect();
        views.sort_by(|a, b| a.session.cmp(&b.session));
        self.views.send_if_modified(|held| {
            let differs = **held != views;
            if differs {
                *held = Arc::new(views);
            }
            differs
        });
    }

    /// Speaks with one session until it hangs up, misbehaves or goes silent.
    async fn serve(self: Arc<Self>, stream: UnixStream) {
        let connection = {
            let mut state = self.lock();
            state.counter += 1;
            state.counter
        };
        let (read, mut write) = stream.into_split();
        let (frames, mut received) = mpsc::channel(16);
        let reader = tokio::spawn(read_frames(read, frames));
        let (commands, mut outgoing) = mpsc::channel::<String>(16);
        // The session this connection speaks for, once it has said.
        let mut session: Option<String> = None;
        // What the extension last listed; it outlasts a switch of session.
        let mut listed: Arc<[CommandInfo]> = Arc::from([]);
        let mut heard = Instant::now();
        let mut pings = tokio::time::interval(PING);
        loop {
            let line = tokio::select! {
                frame = received.recv() => {
                    let Some(frame) = frame else { break };
                    heard = Instant::now();
                    if !self.take(connection, &mut session, &mut listed, &commands, frame) {
                        break;
                    }
                    continue;
                }
                Some(command) = outgoing.recv() => command,
                _ = pings.tick() => {
                    if heard.elapsed() > SILENCE {
                        break;
                    }
                    r#"{"type":"ping"}"#.to_owned()
                }
            };
            let write_io = async {
                write.write_all(line.as_bytes()).await?;
                write.write_all(b"\n").await?;
                write.flush().await
            };
            if !matches!(
                tokio::time::timeout(Duration::from_secs(5), write_io).await,
                Ok(Ok(()))
            ) {
                break;
            }
        }
        reader.abort();
        let mut state = self.lock();
        if let Some(session) = session
            && state
                .sessions
                .get(&session)
                .is_some_and(|link| link.connection == connection)
        {
            state.sessions.remove(&session);
        }
        // Dropping an answer tells its waiter the session is gone.
        state
            .pending
            .retain(|_, pending| pending.connection != connection);
        self.publish(&state);
    }

    /// Acts on one frame; false ends the connection.
    fn take(
        &self,
        connection: u64,
        bound: &mut Option<String>,
        listed: &mut Arc<[CommandInfo]>,
        commands: &mpsc::Sender<String>,
        frame: Frame,
    ) -> bool {
        match frame {
            Frame::Hello {
                session,
                working,
                retrying,
                active_tool,
                queued,
                model,
                thinking,
                modes,
            } => {
                if !valid_id(&session) {
                    return false;
                }
                let mut state = self.lock();
                // A terminal that switched session stops speaking for the
                // one it left.
                if let Some(left) = bound.take()
                    && left != session
                    && state
                        .sessions
                        .get(&left)
                        .is_some_and(|link| link.connection == connection)
                {
                    state.sessions.remove(&left);
                }
                let view = LinkView {
                    session: session.clone(),
                    working,
                    retrying,
                    active_tool: short(active_tool, 128),
                    queued: queued
                        .into_iter()
                        .filter(|q| !q.is_empty())
                        .take(16)
                        .collect(),
                    model: short(model, 200),
                    thinking: thinking.as_deref().and_then(ThinkingLevel::parse),
                    modes: modes.and_then(|m| serde_json::from_value::<Modes>(m).ok()),
                };
                state.sessions.insert(
                    session.clone(),
                    Link {
                        connection,
                        view,
                        listed: Arc::clone(listed),
                        commands: commands.clone(),
                    },
                );
                *bound = Some(session);
                self.publish(&state);
            }
            Frame::Catalog {
                commands: entries,
                magic_words,
            } => {
                *listed = Arc::from(commands_from(&entries, CommandInfo::from_omp));
                let magic_words = read_magic_words(magic_words);
                let mut state = self.lock();
                if !magic_words.is_empty() {
                    state.magic_words = magic_words;
                }
                if let Some(session) = bound.as_deref()
                    && let Some(link) = state.sessions.get_mut(session)
                    && link.connection == connection
                {
                    link.listed = Arc::clone(listed);
                }
            }
            Frame::Partial { text } => {
                if let Some(session) = bound.clone() {
                    let owns = self
                        .lock()
                        .sessions
                        .get(&session)
                        .is_some_and(|link| link.connection == connection);
                    if owns {
                        // Nobody may be watching; that is not a failure.
                        drop(self.partials.send(Partial { session, text }));
                    }
                }
            }
            Frame::Changed => self.changed.notify_one(),
            Frame::Pin { target } => {
                if let Some(session) = bound.clone()
                    && !target.trim().is_empty()
                    && target.len() <= 4096
                {
                    let owns = self
                        .lock()
                        .sessions
                        .get(&session)
                        .is_some_and(|link| link.connection == connection);
                    if owns {
                        drop(self.pins.send((session, target)));
                    }
                }
            }
            Frame::Result {
                request_id,
                ok,
                error,
            } => {
                let mut state = self.lock();
                let ours = state
                    .pending
                    .get(&request_id)
                    .is_some_and(|pending| pending.connection == connection);
                if ours && let Some(pending) = state.pending.remove(&request_id) {
                    let outcome = if ok {
                        Ok(())
                    } else {
                        Err(error.unwrap_or_else(|| "the session gave no reason".to_owned()))
                    };
                    // The waiter may have given up; nothing is owed then.
                    drop(pending.answer.send(outcome));
                }
            }
            Frame::Pong | Frame::Unknown => {}
        }
        true
    }
}

/// Session and message ids name files and travel in URLs and frames.
pub fn valid_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b':')
}

/// Forwards each frame read from a session; ends, closing `frames`, at the
/// first line that is too long or is not a frame, and says which in the log.
async fn read_frames(read: OwnedReadHalf, frames: mpsc::Sender<Frame>) {
    let mut reader = BufReader::new(read);
    let mut line = Vec::new();
    loop {
        line.clear();
        let mut limited = (&mut reader).take(LINE_BYTES as u64 + 1);
        match limited.read_until(b'\n', &mut line).await {
            Ok(read) if read > 0 && line.ends_with(b"\n") => {}
            Ok(read) if read > LINE_BYTES => {
                tracing::warn!(
                    limit = LINE_BYTES,
                    "a session's extension sent a line over the limit; hanging up"
                );
                return;
            }
            // The end of the stream, or an error reading it.
            Ok(_) | Err(_) => return,
        }
        let frame = match serde_json::from_slice::<Frame>(&line) {
            Ok(frame) => frame,
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    "a session's extension sent a frame this daemon cannot read; hanging up"
                );
                return;
            }
        };
        if frames.send(frame).await.is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_id_is_a_short_name_without_path_or_markup_characters() {
        assert!(valid_id("01a23f91-8379-7408-bf0d-68035ac89916"));
        assert!(valid_id("claude:01a23f91-8379-7408-bf0d-68035ac89916"));
        for bad in ["", "a/b", "..", "a b", "<x>", &"a".repeat(129)] {
            assert!(!valid_id(bad), "{bad:?}");
        }
    }
}

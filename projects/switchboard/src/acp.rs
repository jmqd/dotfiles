//! Drives the agent sessions Switchboard runs itself, over the agent's stdio.
//!
//! omp runs in its RPC mode (`omp --mode rpc`: omp's own JSONL commands,
//! responses and events). agy, gemini and claude run as Agent Client
//! Protocol agents (ACP v1, JSON-RPC 2.0: `agy acp`, `gemini --acp`,
//! `claude-code-acp`). Either way the daemon creates, resumes, forks,
//! prompts, steers, cancels and answers the agent's questions; the two
//! protocols share the process handling and the state the page is shown.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rustix::io::Errno;
use rustix::process::{Pid, Signal, kill_process_group, test_kill_process_group};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::sync::{Notify, broadcast, mpsc, oneshot, watch};
use tokio::task::{JoinHandle, JoinSet};

use crate::bridge::Partial;
use crate::control::{CommandInfo, Control, ModeChange, ThinkingLevel, commands_from};
use crate::discover;
use crate::harness::HarnessKind;

const INIT_TIMEOUT: Duration = Duration::from_secs(15);
const SESSION_RPC_TIMEOUT: Duration = Duration::from_secs(20);
/// omp acknowledges a prompt once it admits the message, after the commands
/// it received earlier have run, and a compaction among them takes minutes.
const PROMPT_ACK_TIMEOUT: Duration = Duration::from_secs(600);
/// How long omp is given to finish its session once its input is closed.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_PARTIAL_CHARS: usize = 8_000;
/// Minimum interval between non-empty streamed partial broadcasts per session.
const PARTIAL_THROTTLE: Duration = Duration::from_millis(80);
/// The most of an agent's stderr kept, to say why it failed.
const STDERR_TAIL: usize = 8 * 1024;
/// How long the end of an agent's stderr is waited for once its output has
/// ended, so that what it said before it exited is read.
const STDERR_DRAIN: Duration = Duration::from_millis(500);
/// The longest line of an agent's output read; a longer one is passed over,
/// so that no frame can grow the reader's buffer without bound.
const MAX_LINE: usize = 64 * 1024 * 1024;
/// The most room the line buffer keeps between lines, so that one long
/// frame does not hold its size for the agent's life.
const LINE_KEPT: usize = 64 * 1024;
/// The most queued messages the page is shown, and the most characters of
/// each, as for a terminal session.
const QUEUE_PREVIEWS: usize = 16;
const QUEUE_PREVIEW_CHARS: usize = 120;
/// The most characters of one slash command's output the page is shown.
const COMMAND_OUTPUT_CHARS: usize = 4000;
/// The request id the `ready` frame of omp's RPC mode is handed back under;
/// commands are numbered from 1.
const READY: u64 = 0;
/// The session events omp sends a session the daemon runs; every other
/// kind it has, or adds later, stays in omp.
const OMP_EVENTS: [&str; 10] = [
    "agent_start",
    "agent_end",
    "message_update",
    "message_end",
    "tool_execution_end",
    "manual_compaction_end",
    "auto_compaction_end",
    "model_changed",
    "thinking_level_changed",
    "queue_update",
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DeliveryMode {
    #[default]
    FollowUp,
    Steer,
    Aside,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionOptionView {
    pub option_id: String,
    pub name: String,
    pub kind: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionView {
    /// Switchboard request handle passed back to `ResolvePermission`.
    pub request_id: String,
    /// Graph session id (`<id>` for omp, `<harness>:<id>` otherwise).
    pub session: String,
    pub tool_call_id: Option<String>,
    pub title: String,
    pub options: Vec<PermissionOptionView>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpSessionView {
    pub session: String,
    pub harness: HarnessKind,
    pub cwd: String,
    pub working: bool,
    pub supports_steering: bool,
    /// True for Switchboard's dedicated orchestrator session, kept separate
    /// from regular coding sessions.
    #[serde(default, skip_serializing_if = "is_false")]
    pub orchestrator: bool,
    /// Messages waiting for the turn in progress to take them, oldest
    /// first, clipped for display.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queued: Vec<String>,
    /// `provider/id` of the model the session runs on, when the agent says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The thinking level the session runs at, when the agent says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<ThinkingLevel>,
    /// What omp printed for the last slash command it ran itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_output: Option<CommandOutput>,
    /// Stable Unix-ms timestamp when this ACP session was registered, used as
    /// the fallback `modified` time until its transcript flushes to disk.
    #[serde(default)]
    pub created_at: u64,
}

fn is_false(v: &bool) -> bool {
    !*v
}

/// Extra launch options for specialized hosted sessions (such as Switchboard's
/// dedicated orchestrator session).
#[derive(Clone, Debug, Default)]
pub struct SpawnOptions {
    pub extra_args: Vec<String>,
    pub mcp_servers: Vec<Value>,
    pub env: Vec<(String, String)>,
    pub orchestrator: bool,
}

/// What omp printed for a slash command it ran without a turn, such as the
/// result or error of `/compact`. omp says it with no request id and out of
/// order with its answers, so each output is numbered as it arrives.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandOutput {
    /// 1 for the session's first output, counting up.
    pub seq: u64,
    /// Clipped to `COMMAND_OUTPUT_CHARS`.
    pub text: String,
}

/// How the daemon talks to a session's agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Protocol {
    /// Agent Client Protocol v1: JSON-RPC 2.0 over stdio.
    Acp,
    /// omp's RPC mode: its own JSONL commands, responses and events.
    OmpRpc,
}

/// Why a message or control did not reach a session, or may not have.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PromptError {
    /// It was not carried out, so the same one may be sent again.
    Refused(String),
    /// It was sent and the agent did not say in time whether it took it.
    /// The agent may still act on it, so its id stays taken.
    Unanswered,
}

impl std::fmt::Display for PromptError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PromptError::Refused(why) => f.write_str(why),
            PromptError::Unanswered => {
                f.write_str("the agent did not say in time whether it took it")
            }
        }
    }
}

impl From<String> for PromptError {
    fn from(why: String) -> PromptError {
        PromptError::Refused(why)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpStateView {
    pub sessions: Vec<AcpSessionView>,
    pub permissions: Vec<PermissionView>,
}

#[derive(Clone, Debug)]
pub struct AcpBinaries {
    pub omp: PathBuf,
    pub agy: PathBuf,
    pub gemini: PathBuf,
    pub claude_acp: PathBuf,
}

/// The harnesses a session can be started on, in the order they are offered.
const OFFERED: [HarnessKind; 4] = [
    HarnessKind::Omp,
    HarnessKind::Claude,
    HarnessKind::Gemini,
    HarnessKind::Antigravity,
];

/// A harness a session can be started on, and whether its agent is there to
/// start.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Startable {
    pub harness: HarnessKind,
    /// The command that starts its agent.
    pub program: String,
    /// Why that command cannot be run; absent when it can. This is how
    /// things stand when asked: starting a session is what settles it.
    pub missing: Option<String>,
}

/// How an agent is started, and spoken to once it runs.
struct Launch<'a> {
    program: &'a Path,
    args: &'static [&'static str],
    protocol: Protocol,
}

impl AcpBinaries {
    fn command_for(&self, harness: HarnessKind) -> Result<Launch<'_>, String> {
        let (program, args, protocol): (&Path, &'static [&'static str], _) = match harness {
            HarnessKind::Omp => (&self.omp, &["--mode", "rpc"], Protocol::OmpRpc),
            HarnessKind::Antigravity => (&self.agy, &["acp"], Protocol::Acp),
            HarnessKind::Gemini => (&self.gemini, &["--acp"], Protocol::Acp),
            HarnessKind::Claude => (&self.claude_acp, &[], Protocol::Acp),
            HarnessKind::Pi | HarnessKind::Codex => {
                return Err(format!("{harness:?} does not expose an ACP server"));
            }
        };
        Ok(Launch {
            program,
            args,
            protocol,
        })
    }

    fn startable(&self) -> Vec<Startable> {
        OFFERED
            .into_iter()
            .filter_map(|harness| {
                let launch = self.command_for(harness).ok()?;
                let mut command = launch.program.display().to_string();
                for arg in launch.args {
                    command.push(' ');
                    command.push_str(arg);
                }
                Some(Startable {
                    harness,
                    program: command,
                    missing: absent(launch.program),
                })
            })
            .collect()
    }
}

/// Why `program` cannot be run, looked for as the system looks for it: at
/// its path when it names one, along `PATH` when it is a bare name.
fn absent(program: &Path) -> Option<String> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::PermissionsExt;
    let runs = |path: &Path| {
        std::fs::metadata(path)
            .is_ok_and(|found| found.is_file() && found.permissions().mode() & 0o111 != 0)
    };
    if program.as_os_str().as_bytes().contains(&b'/') {
        return (!runs(program)).then(|| format!("there is no program at {}", program.display()));
    }
    let found = std::env::var_os("PATH")
        .is_some_and(|dirs| std::env::split_paths(&dirs).any(|dir| runs(&dir.join(program))));
    (!found).then(|| format!("{} is not on the daemon's PATH", program.display()))
}

/// The directory an agent is started in: the absolute path of a directory
/// that is there. The protocol wants an absolute path, and the daemon's own
/// directory is not the asker's: it is `/` under launchd.
pub struct WorkDir(String);

impl WorkDir {
    pub fn parse(text: &str) -> Result<WorkDir, String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("a working directory is required".into());
        }
        let path = Path::new(text);
        if !path.is_absolute() {
            return Err(format!(
                "the working directory {text:?} is not an absolute path"
            ));
        }
        if !path.is_dir() {
            return Err(format!("the working directory {text:?} is not a directory"));
        }
        Ok(WorkDir(text.to_owned()))
    }

    fn as_str(&self) -> &str {
        &self.0
    }
}

/// Why a session was not resumed.
#[derive(Debug)]
pub enum ResumeError {
    /// Another omp process holds the session. omp would let a second one
    /// resume it and, at that one's first write, move it to a fork which
    /// still answers to the old id. The daemon would then list the session
    /// as resumed while it talks to one nobody asked for.
    HeldElsewhere,
    Failed(String),
}

impl std::fmt::Display for ResumeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ResumeError::HeldElsewhere => {
                f.write_str("the session is open in another omp, which would fork it")
            }
            ResumeError::Failed(why) => f.write_str(why),
        }
    }
}

/// Outcome of a serialized auto-fork for an externally held donor session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AutoFork {
    /// This caller spawned the new fork and should record `MarkSuperseded`.
    Created(String),
    /// Another concurrent caller already forked this donor into the hosted survivor.
    Reused(String),
}

pub struct AcpHub {
    bins: AcpBinaries,
    state: Mutex<HubState>,
    views: watch::Sender<Arc<AcpStateView>>,
    partials: broadcast::Sender<Partial>,
    changed: Notify,
    /// Told each time a resume ends, whichever way.
    resumed: Notify,
    /// Told each time an auto-fork ends, whichever way.
    forked: Notify,
    /// How long a request that commits the agent is waited for before its
    /// outcome is unknown: a prompt's acknowledgement, a compaction's end.
    ack_timeout: Duration,
}

/// A resume under way. Dropping it lets the next one for the session start.
struct Resuming<'a> {
    hub: &'a AcpHub,
    id: String,
}

impl Drop for Resuming<'_> {
    fn drop(&mut self) {
        self.hub.lock().resuming.remove(&self.id);
        self.hub.resumed.notify_waiters();
    }
}

/// An auto-fork under way for `donor`. Dropping without completion clears the
/// in-flight marker so subsequent callers may retry.
struct Forking<'a> {
    hub: &'a AcpHub,
    donor: String,
    completed: bool,
}

impl Drop for Forking<'_> {
    fn drop(&mut self) {
        if !self.completed {
            let mut state = self.hub.lock();
            if matches!(state.auto_forks.get(&self.donor), Some(None)) {
                state.auto_forks.remove(&self.donor);
            }
        }
        self.hub.forked.notify_waiters();
    }
}

#[derive(Default)]
struct HubState {
    counter: u64,
    sessions: HashMap<String, HostedSession>,
    /// Sessions a resume is under way for.
    resuming: HashSet<String>,
    /// Donor sessions currently auto-forking (`None`) or already forked to a
    /// hosted survivor (`Some(survivor)`).
    auto_forks: HashMap<String, Option<String>>,
    permissions: HashMap<String, PendingPermission>,
}

struct HostedSession {
    raw_id: String,
    harness: HarnessKind,
    cwd: String,
    orchestrator: bool,
    session_file: Option<String>,
    created_at: u64,
    partial: String,
    partial_dirty: bool,
    partial_flush_scheduled: bool,
    last_partial_sent: Option<tokio::time::Instant>,
    taken_prompts: VecDeque<String>,
    in_flight_ids: HashMap<String, watch::Receiver<Option<Result<(), PromptError>>>>,
    peer: Arc<RpcPeer>,
    turns: Turns,
}

/// Guards an in-flight idempotent prompt or control id so concurrent retries
/// wait for the first attempt's real outcome instead of assuming success.
struct InFlightId<'a> {
    hub: &'a AcpHub,
    session_id: String,
    id: String,
    done: Option<watch::Sender<Option<Result<(), PromptError>>>>,
}

impl InFlightId<'_> {
    fn finish(mut self, outcome: &Result<(), PromptError>) {
        if let Some(tx) = self.done.take() {
            {
                let mut state = self.hub.lock();

                if let Some(hosted) = state.sessions.get_mut(&self.session_id) {
                    hosted.in_flight_ids.remove(&self.id);

                    if !matches!(outcome, Err(PromptError::Refused(_))) {
                        record_taken_id(hosted, &self.id);
                    }
                }
            }
            drop(tx.send(Some(outcome.clone())));
        }
    }
}

impl Drop for InFlightId<'_> {
    fn drop(&mut self) {
        if let Some(tx) = self.done.take() {
            {
                let mut state = self.hub.lock();

                if let Some(hosted) = state.sessions.get_mut(&self.session_id) {
                    hosted.in_flight_ids.remove(&self.id);
                }
            }
            drop(tx.send(Some(Err(PromptError::Refused("request cancelled".into())))));
        }
    }
}

/// Removes a pending RPC waiter from `peer.pending` if the caller is dropped
/// before an answer arrives.
struct PendingRpcGuard<'a> {
    peer: &'a RpcPeer,
    id: u64,
}

impl Drop for PendingRpcGuard<'_> {
    fn drop(&mut self) {
        self.peer.forget(self.id);
    }
}

/// Prunes closed compaction waiters when `compact()` finishes or is cancelled.
struct CompactionGuard<'a> {
    peer: &'a RpcPeer,
}

impl Drop for CompactionGuard<'_> {
    fn drop(&mut self) {
        self.peer
            .compaction_ends
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|waiter| !waiter.is_closed());
    }
}

/// What the daemon knows of a session's turns, which its protocol decides.
enum Turns {
    Acp(AcpTurns),
    Omp(OmpTurns),
}

struct AcpTurns {
    /// A `session/prompt` is out, or about to be sent.
    working: bool,
    /// Messages sent during a turn to an agent that takes none there, in
    /// the order sent. Each becomes a turn when the one before it ends.
    waiting: VecDeque<String>,
    supports_steering: bool,
}

/// omp queues messages sent during a turn itself, so the daemon only
/// follows what it reports.
struct OmpTurns {
    /// Between `agent_start` and the terminal `agent_end`.
    running: bool,
    /// Prompts sent to an idle session that have neither started a turn nor
    /// ended without one, by request id.
    admitting: Vec<u64>,
    /// omp's queue: steering messages, then follow-ups.
    queued: Vec<String>,
    model: Option<String>,
    thinking: Option<ThinkingLevel>,
    /// What omp printed last for a slash command it ran itself.
    output: Option<CommandOutput>,
}

impl OmpTurns {
    fn working(&self) -> bool {
        self.running || !self.admitting.is_empty()
    }

    /// Takes what `get_state` says of the model and thinking level.
    fn read_state(&mut self, state: &Value) {
        self.model = model_name(&state["model"]);
        self.thinking = state["thinkingLevel"]
            .as_str()
            .and_then(ThinkingLevel::parse);
    }
}

/// `provider/id` of an omp model object.
fn model_name(model: &Value) -> Option<String> {
    let provider = model["provider"].as_str()?;
    let id = model["id"].as_str()?;
    Some(format!("{provider}/{id}"))
}

struct PendingPermission {
    view: PermissionView,
    question: Question,
    peer: Arc<RpcPeer>,
}

/// What the agent asked, which decides how the answer is written back.
enum Question {
    /// An ACP `session/request_permission`; the options are the agent's.
    Acp { rpc_id: Value },
    /// An omp `select` dialog; option `i` is its `i`th label.
    OmpSelect { ui_id: String },
    /// An omp `confirm` dialog; the options are `yes` and `no`.
    OmpConfirm { ui_id: String },
}

impl PendingPermission {
    /// Writes back `option_id`, which is one of the view's options.
    fn answer(self, option_id: &str) -> Result<(), String> {
        match self.question {
            Question::Acp { rpc_id } => self.peer.respond(
                rpc_id,
                json!({
                    "outcome": {
                        "outcome": "selected",
                        "optionId": option_id,
                    }
                }),
            ),
            Question::OmpSelect { ui_id } => {
                let label = self
                    .view
                    .options
                    .iter()
                    .find(|option| option.option_id == option_id)
                    .map(|option| option.name.clone())
                    .unwrap_or_default();
                self.peer.post(json!({
                    "type": "extension_ui_response",
                    "id": ui_id,
                    "value": label,
                }))
            }
            Question::OmpConfirm { ui_id } => self.peer.post(json!({
                "type": "extension_ui_response",
                "id": ui_id,
                "confirmed": option_id == "yes",
            })),
        }
    }

    /// Tells the agent that the question will not be answered.
    fn withdraw(self) {
        let sent = match self.question {
            Question::Acp { rpc_id } => self
                .peer
                .respond(rpc_id, json!({ "outcome": { "outcome": "cancelled" } })),
            Question::OmpSelect { ui_id } | Question::OmpConfirm { ui_id } => {
                self.peer.post(ui_cancelled(&ui_id))
            }
        };
        drop(sent);
    }
}

fn ui_cancelled(ui_id: &str) -> Value {
    json!({ "type": "extension_ui_response", "id": ui_id, "cancelled": true })
}

/// Why a request to an agent brought no answer to use.
#[derive(Debug)]
enum RpcError {
    /// The agent answered with an error. An ACP agent's carries its
    /// JSON-RPC code.
    Refused { code: Option<i64>, message: String },
    /// The request was not written, or the agent exited before answering.
    Lost(String),
    /// The request was written and no answer came in time: the agent may
    /// still act on it.
    Unanswered(String),
}

impl RpcError {
    fn message(self) -> String {
        match self {
            RpcError::Refused { message, .. }
            | RpcError::Lost(message)
            | RpcError::Unanswered(message) => message,
        }
    }

    fn is_method_unsupported(&self) -> bool {
        let RpcError::Refused {
            code: Some(code),
            message,
        } = self
        else {
            return false;
        };
        if *code == -32601 {
            return true;
        }
        let lower = message.to_ascii_lowercase();
        lower.contains("method not found")
            || lower.contains("not supported")
            || lower.contains("unsupported method")
            || lower.contains("unknown method")
    }
}

impl From<RpcError> for PromptError {
    fn from(err: RpcError) -> PromptError {
        match err {
            RpcError::Unanswered(_) => PromptError::Unanswered,
            RpcError::Refused { message, .. } | RpcError::Lost(message) => {
                PromptError::Refused(message)
            }
        }
    }
}

struct ManagedChild {
    child: Child,
    /// Process group id captured at spawn time (the child's own PID, since
    /// `process_group(0)` made it the leader). Retained even after the leader
    /// is reaped so surviving grandchildren can still be terminated.
    pgid: Option<Pid>,
    terminated: bool,
}

struct RpcPeer {
    protocol: Protocol,
    /// Lines for the agent's input. Unbounded, so that a line is queued
    /// while the hub's lock is held and lines go out in the order decided.
    tx: mpsc::UnboundedSender<String>,
    /// Has the writer close the agent's input once it has written what it
    /// was given.
    close_input: Arc<Notify>,
    pending: Mutex<HashMap<u64, oneshot::Sender<Result<Value, RpcError>>>>,
    next_id: Mutex<u64>,
    child: Mutex<ManagedChild>,
    /// The slash commands the agent listed last. Kept here rather than with
    /// the session because an agent can list them before the daemon has
    /// registered the session.
    commands: Mutex<Vec<CommandInfo>>,
    /// The end of what the agent wrote to stderr.
    stderr: Arc<Mutex<VecDeque<u8>>>,
    /// Waiters for the end of omp's manual compaction under way, FIFO.
    compaction_ends: Mutex<VecDeque<oneshot::Sender<Value>>>,
}

/// An agent process that no session is registered for yet. Dropping it ends
/// the process. The task that reads the agent's output holds the peer too,
/// so an agent whose spawn, resume or fork failed would otherwise wait on
/// its input, listed nowhere, for as long as the daemon runs.
struct Starting {
    peer: Arc<RpcPeer>,
    registered: bool,
}

impl Drop for Starting {
    fn drop(&mut self) {
        if !self.registered {
            self.peer.kill_now();
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SignalState {
    /// Signal delivered; processes in the group may still be shutting down.
    Signaled,
    /// No processes remain in the group.
    Gone,
    /// On macOS/XNU, `killpg` returns `EPERM` while the group leader is mid-exit
    /// (`P_WEXIT`) before `waitpid(WNOHANG)` observes it as a zombie.
    Exiting,
}

/// Signals `pgid` with `sig`. Reaps a zombie leader on macOS `EPERM` so clean
/// exits do not log spurious permission errors.
fn signal_pgrp(child: &mut Child, pgid: Pid, sig: Signal, leader_gone: &mut bool) -> SignalState {
    match kill_process_group(pgid, sig) {
        Ok(()) => SignalState::Signaled,
        Err(Errno::SRCH) => SignalState::Gone,
        Err(Errno::PERM) => {
            if !*leader_gone && matches!(child.try_wait(), Ok(Some(_))) {
                *leader_gone = true;
                return match kill_process_group(pgid, sig) {
                    Ok(()) => SignalState::Signaled,
                    Err(Errno::SRCH) | Err(Errno::PERM) => SignalState::Gone,
                    Err(err) => {
                        eprintln!("cannot stop ACP process group {}: {err}", pgid.as_raw_pid());
                        SignalState::Gone
                    }
                };
            }
            if *leader_gone {
                SignalState::Gone
            } else {
                SignalState::Exiting
            }
        }
        Err(err) => {
            eprintln!("cannot stop ACP process group {}: {err}", pgid.as_raw_pid());
            SignalState::Gone
        }
    }
}

fn pgrp_alive(child: &mut Child, pgid: Pid, leader_gone: &mut bool) -> bool {
    match test_kill_process_group(pgid) {
        Ok(()) => true,
        Err(Errno::SRCH) => false,
        Err(Errno::PERM) => {
            if !*leader_gone && matches!(child.try_wait(), Ok(Some(_))) {
                *leader_gone = true;
                return test_kill_process_group(pgid).is_ok();
            }
            !*leader_gone
        }
        Err(_) => false,
    }
}

/// The id an omp command is sent under: omp RPC ids are strings.
fn command_id(number: u64) -> String {
    format!("sb-{number}")
}

fn command_number(id: &str) -> Option<u64> {
    id.strip_prefix("sb-")?.parse().ok()
}

impl RpcPeer {
    /// The agent's name in errors about talking to it.
    fn who(&self) -> &'static str {
        match self.protocol {
            Protocol::Acp => "ACP process",
            Protocol::OmpRpc => "omp",
        }
    }

    fn closed_input(&self) -> String {
        format!("{} closed its input", self.who())
    }

    /// Numbers a request and registers where its answer is handed.
    fn expect_answer(&self) -> (u64, oneshot::Receiver<Result<Value, RpcError>>) {
        let mut next = self.next_id.lock().unwrap_or_else(|e| e.into_inner());
        *next += 1;
        let id = *next;
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, tx);
        (id, rx)
    }

    fn forget(&self, id: u64) {
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id);
    }

    /// Hands `outcome` to whoever waits for the answer to request `id`.
    fn settle(&self, id: u64, outcome: Result<Value, RpcError>) {
        let waiter = self
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id);
        if let Some(waiter) = waiter {
            drop(waiter.send(outcome));
        }
    }

    /// Queues `line` for the agent's input.
    fn send_line(&self, line: String) -> Result<(), String> {
        self.tx.send(line).map_err(|_| self.closed_input())
    }

    /// Queues `line`, which carries request `id`.
    fn send_request(&self, id: u64, line: String) -> Result<(), RpcError> {
        self.send_line(line).map_err(|why| {
            self.forget(id);
            RpcError::Lost(why)
        })
    }

    /// Waits for the answer to request `id`, which errors call `what`.
    async fn answer(
        &self,
        id: u64,
        answer: oneshot::Receiver<Result<Value, RpcError>>,
        timeout: Duration,
        what: &str,
    ) -> Result<Value, RpcError> {
        let _guard = PendingRpcGuard { peer: self, id };

        match tokio::time::timeout(timeout, answer).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(self.exited()),
            Err(_) => {
                let protocol = match self.protocol {
                    Protocol::Acp => "ACP",
                    Protocol::OmpRpc => "omp",
                };
                Err(RpcError::Unanswered(format!("{protocol} {what} timed out")))
            }
        }
    }

    /// The agent exited, saying what it last wrote to stderr.
    fn exited(&self) -> RpcError {
        RpcError::Lost(self.with_stderr(format!("{} exited before answering", self.who())))
    }

    /// `message` with the end of what the agent wrote to stderr, if anything.
    fn with_stderr(&self, message: String) -> String {
        let tail = self.stderr_tail();
        if tail.is_empty() {
            return message;
        }
        format!("{message}; {} wrote: {tail}", self.who())
    }

    fn stderr_tail(&self) -> String {
        let kept = self.stderr.lock().unwrap_or_else(|e| e.into_inner());
        let (front, back) = kept.as_slices();
        let bytes = [front, back].concat();
        String::from_utf8_lossy(&bytes).trim().to_owned()
    }

    /// Why the agent could not be started, from `err` and its stderr.
    fn start_failure(&self, err: RpcError) -> String {
        match err {
            // Says what the agent wrote already.
            RpcError::Lost(why) => why,
            other => self.with_stderr(other.message()),
        }
    }

    async fn request_rpc(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, RpcError> {
        let (id, answer) = self.expect_answer();
        let msg = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        self.send_request(id, msg.to_string())?;
        self.answer(id, answer, timeout, method).await
    }

    async fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        self.request_rpc(method, params, timeout)
            .await
            .map_err(RpcError::message)
    }

    fn notify(&self, method: &str, params: Value) -> Result<(), String> {
        let msg = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        });
        self.send_line(msg.to_string())
    }

    fn respond(&self, id: Value, result: Value) -> Result<(), String> {
        let msg = json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": result,
        });
        self.send_line(msg.to_string())
    }

    /// Queues omp's command `frame` under request `id`.
    fn send_numbered(&self, id: u64, mut frame: Value) -> Result<(), RpcError> {
        frame["id"] = json!(command_id(id));
        self.send_request(id, frame.to_string())
    }

    /// Queues omp's command `frame`, and says where its answer is handed.
    fn send_command(
        &self,
        frame: Value,
    ) -> Result<(u64, oneshot::Receiver<Result<Value, RpcError>>), RpcError> {
        let (id, answer) = self.expect_answer();
        self.send_numbered(id, frame)?;
        Ok((id, answer))
    }

    /// Sends omp the command `frame` and waits for its response's `data`.
    async fn command(&self, frame: Value, timeout: Duration) -> Result<Value, RpcError> {
        let what = frame["type"].as_str().unwrap_or("command").to_owned();
        let (id, answer) = self.send_command(frame)?;
        self.answer(id, answer, timeout, &what).await
    }

    /// Keeps the commands the agent listed in `list`, read with `read`.
    fn set_commands(&self, list: &Value, read: fn(&Value) -> Option<CommandInfo>) {
        let Some(list) = list.as_array() else {
            return;
        };
        *self.commands.lock().unwrap_or_else(|e| e.into_inner()) = commands_from(list, read);
    }

    /// Queues an omp frame that is not a command, which nothing answers.
    fn post(&self, frame: Value) -> Result<(), String> {
        self.send_line(frame.to_string())
    }

    /// Closes the agent's input once what was sent before is written, and
    /// gives the agent `grace` to exit by itself.
    async fn end_input(&self, grace: Duration) {
        self.close_input.notify_one();
        let deadline = tokio::time::Instant::now() + grace;
        loop {
            {
                let mut mc = self.child.lock().unwrap_or_else(|e| e.into_inner());
                if mc.terminated || matches!(mc.child.try_wait(), Ok(Some(_))) {
                    return;
                }
            }
            if tokio::time::Instant::now() >= deadline {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Gracefully stops the agent process group (`SIGTERM`), waits briefly for
    /// clean exit, and escalates to `SIGKILL` on the entire process group if
    /// the leader or any grandchild survives.
    async fn terminate(&self) {
        let (pgid, mut leader_gone) = {
            let mut mc = self.child.lock().unwrap_or_else(|e| e.into_inner());
            if mc.terminated {
                return;
            }
            let mut leader_gone = matches!(mc.child.try_wait(), Ok(Some(_)));
            let state = match mc.pgid {
                Some(pgid) => signal_pgrp(&mut mc.child, pgid, Signal::TERM, &mut leader_gone),
                None => SignalState::Gone,
            };
            if leader_gone && state == SignalState::Gone {
                mc.terminated = true;
                return;
            }
            (mc.pgid, leader_gone)
        };

        for _ in 0..10 {
            tokio::time::sleep(Duration::from_millis(15)).await;
            let mut mc = self.child.lock().unwrap_or_else(|e| e.into_inner());
            if mc.terminated {
                return;
            }
            if !leader_gone {
                leader_gone = matches!(mc.child.try_wait(), Ok(Some(_)));
            }
            let group_alive = match pgid {
                Some(pgid) => pgrp_alive(&mut mc.child, pgid, &mut leader_gone),
                None => false,
            };
            if leader_gone && !group_alive {
                mc.terminated = true;
                return;
            }
        }

        let mut mc = self.child.lock().unwrap_or_else(|e| e.into_inner());
        if mc.terminated {
            return;
        }
        if !leader_gone {
            leader_gone = matches!(mc.child.try_wait(), Ok(Some(_)));
        }
        if let Some(pgid) = pgid {
            signal_pgrp(&mut mc.child, pgid, Signal::KILL, &mut leader_gone);
        }
        if !leader_gone {
            drop(mc.child.start_kill());
            drop(mc.child.try_wait());
        }
        mc.terminated = true;
    }

    /// Synchronous teardown used from `Drop`: reaps an already-exited leader
    /// first to avoid macOS zombie `EPERM`, then sends `SIGTERM` followed by
    /// `SIGKILL` to the process group if anything remains alive.
    fn kill_now(&self) {
        let mut mc = self.child.lock().unwrap_or_else(|e| e.into_inner());
        if mc.terminated {
            return;
        }
        let mut leader_gone = matches!(mc.child.try_wait(), Ok(Some(_)));
        if let Some(pgid) = mc.pgid
            && signal_pgrp(&mut mc.child, pgid, Signal::TERM, &mut leader_gone) != SignalState::Gone
        {
            signal_pgrp(&mut mc.child, pgid, Signal::KILL, &mut leader_gone);
        }
        if !leader_gone {
            drop(mc.child.start_kill());
            drop(mc.child.try_wait());
        }
        mc.terminated = true;
    }
}

impl Drop for RpcPeer {
    fn drop(&mut self) {
        self.kill_now();
    }
}

impl AcpHub {
    pub fn new(bins: AcpBinaries) -> Arc<AcpHub> {
        AcpHub::with_ack_timeout(bins, PROMPT_ACK_TIMEOUT)
    }

    fn with_ack_timeout(bins: AcpBinaries, ack_timeout: Duration) -> Arc<AcpHub> {
        Arc::new(AcpHub {
            bins,
            state: Mutex::default(),
            views: watch::Sender::new(Arc::default()),
            partials: broadcast::Sender::new(256),
            changed: Notify::new(),
            resumed: Notify::new(),
            forked: Notify::new(),
            ack_timeout,
        })
    }

    /// Validates that `harness` can be hosted and its binary is executable
    /// before performing side effects such as creating a worktree.
    pub fn check_startable(&self, harness: HarnessKind) -> Result<(), String> {
        let launch = self.bins.command_for(harness)?;
        if let Some(why) = absent(launch.program) {
            return Err(why);
        }
        Ok(())
    }

    /// Clears any remembered auto-fork mapping for `donor` (e.g. after
    /// `UnmarkSuperseded`).
    pub fn clear_auto_fork(&self, donor: &str) {
        self.lock().auto_forks.remove(donor);
    }

    pub fn views(&self) -> watch::Receiver<Arc<AcpStateView>> {
        self.views.subscribe()
    }

    pub fn snapshot(&self) -> Arc<AcpStateView> {
        Arc::clone(&self.views.borrow())
    }

    pub fn partials(&self) -> broadcast::Receiver<Partial> {
        self.partials.subscribe()
    }

    pub async fn changed(&self) {
        self.changed.notified().await;
    }

    pub fn is_hosted(&self, session_id: &str) -> bool {
        self.lock().sessions.contains_key(session_id)
    }

    /// Whether a session is hosted over omp's RPC mode.
    pub fn runs_omp(&self, session_id: &str) -> bool {
        self.lock()
            .sessions
            .get(session_id)
            .is_some_and(|hosted| matches!(hosted.turns, Turns::Omp(_)))
    }

    /// Waits out a resume of the session that is under way, if one is.
    pub async fn settle(&self, session_id: &str) {
        loop {
            let settled = self.resumed.notified();
            tokio::pin!(settled);
            // Register BEFORE checking `resuming` so a concurrent `notify_waiters()`
            // cannot fire between unlock and `.await` and be lost.
            settled.as_mut().enable();
            if !self.lock().resuming.contains(session_id) {
                return;
            }
            settled.await;
        }
    }

    /// Terminates all hosted ACP sessions cleanly on daemon shutdown.
    pub async fn shutdown_all(self: &Arc<Self>) {
        let sessions: Vec<String> = self.lock().sessions.keys().cloned().collect();
        let mut set = JoinSet::new();

        for sid in sessions {
            let hub = Arc::clone(self);
            set.spawn(async move {
                drop(hub.close_session(&sid).await);
            });
        }

        while set.join_next().await.is_some() {}
    }

    /// The harnesses a session can be started on, in the order they are
    /// offered, each with whether its agent is there to start.
    pub fn startable(&self) -> Vec<Startable> {
        self.bins.startable()
    }

    /// Starts an agent on a new session and optionally sends its initial
    /// prompt: ACP's `session/new`, or a plain `omp --mode rpc`.
    pub async fn create_session(
        self: &Arc<Self>,
        harness: HarnessKind,
        cwd: &WorkDir,
        initial_prompt: Option<(String, Option<String>)>,
    ) -> Result<String, String> {
        self.create_session_with(harness, cwd, initial_prompt, &SpawnOptions::default())
            .await
    }

    /// Starts an agent on a new session with explicit [`SpawnOptions`].
    pub async fn create_session_with(
        self: &Arc<Self>,
        harness: HarnessKind,
        cwd: &WorkDir,
        initial_prompt: Option<(String, Option<String>)>,
        options: &SpawnOptions,
    ) -> Result<String, String> {
        let extra_refs: Vec<&str> = options.extra_args.iter().map(String::as_str).collect();
        let (starting, raw_id, session_file, turns) = match self.bins.command_for(harness)?.protocol
        {
            Protocol::Acp => {
                let (starting, turns) = self
                    .start_acp(harness, cwd, &extra_refs, &options.env)
                    .await?;
                let reply = starting
                    .peer
                    .request(
                        "session/new",
                        json!({ "cwd": cwd.as_str(), "mcpServers": options.mcp_servers }),
                        SESSION_RPC_TIMEOUT,
                    )
                    .await?;
                let raw_id = reply
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .ok_or("ACP session/new returned no sessionId")?
                    .to_owned();

                if !crate::object::is_valid_raw_id(&raw_id) {
                    return Err(format!(
                        "ACP session/new returned invalid sessionId {raw_id:?}"
                    ));
                }

                (starting, raw_id, None, turns)
            }
            Protocol::OmpRpc => self.start_omp(cwd, &extra_refs, &options.env).await?,
        };
        let full_id = harness.format_id(&raw_id);
        if !self.register(
            full_id.clone(),
            raw_id,
            harness,
            cwd.as_str().to_owned(),
            options.orchestrator,
            session_file,
            turns,
            starting,
        ) {
            return Err(format!(
                "the agent's new session {full_id} is hosted already"
            ));
        }

        if let Some((text, prompt_id)) = initial_prompt
            && let Err(err) = self
                .prompt(&full_id, text, prompt_id, DeliveryMode::FollowUp)
                .await
        {
            drop(self.close_session(&full_id).await);
            return Err(err.to_string());
        }
        Ok(full_id)
    }

    /// Resumes an existing session: ACP's `session/resume`, falling back to
    /// `session/load`, or `omp --mode rpc --resume`.
    pub async fn resume_session(
        self: &Arc<Self>,
        harness: HarnessKind,
        session_id: &str,
        cwd: &WorkDir,
    ) -> Result<String, ResumeError> {
        self.resume_session_with(harness, session_id, cwd, &SpawnOptions::default())
            .await
    }

    /// Resumes an existing session with explicit [`SpawnOptions`].
    pub async fn resume_session_with(
        self: &Arc<Self>,
        harness: HarnessKind,
        session_id: &str,
        cwd: &WorkDir,
        options: &SpawnOptions,
    ) -> Result<String, ResumeError> {
        let raw_check = harness.raw_id(session_id);

        if !crate::object::is_valid_raw_id(raw_check) {
            return Err(ResumeError::Failed(format!(
                "invalid session id {session_id:?}"
            )));
        }

        let full_id = harness.format_id(raw_check);
        // One resume of a session at a time. The agent of a resume under way
        // may hold the session already, and a second resume would take that
        // agent for a terminal's and refuse.
        let _resuming = loop {
            let settled = self.resumed.notified();
            tokio::pin!(settled);
            settled.as_mut().enable();
            {
                let mut state = self.lock();
                if state.sessions.contains_key(&full_id) {
                    return Ok(full_id);
                }
                if state.resuming.insert(full_id.clone()) {
                    break Resuming {
                        hub: self,
                        id: full_id.clone(),
                    };
                }
            }
            settled.await;
        };
        let raw_id = harness.raw_id(&full_id).to_owned();

        // Only omp says who holds a session; private orchestrator session dirs
        // are owned exclusively by Switchboard.
        if harness == HarnessKind::Omp && !options.orchestrator {
            let held = discover::held_leases(&self.bins.omp, &[raw_id.as_str()])
                .await
                .map_err(ResumeError::Failed)?;
            if held.contains(&raw_id) {
                return Err(ResumeError::HeldElsewhere);
            }
        }
        let protocol = self
            .bins
            .command_for(harness)
            .map_err(ResumeError::Failed)?
            .protocol;
        let extra_refs: Vec<&str> = options.extra_args.iter().map(String::as_str).collect();
        let (starting, session_file, turns) = match protocol {
            Protocol::Acp => {
                let (starting, turns) = self
                    .start_acp(harness, cwd, &extra_refs, &options.env)
                    .await
                    .map_err(ResumeError::Failed)?;
                let params = json!({
                    "sessionId": raw_id,
                    "cwd": cwd.as_str(),
                    "mcpServers": options.mcp_servers,
                });
                if let Err(err) = starting
                    .peer
                    .request_rpc("session/resume", params.clone(), SESSION_RPC_TIMEOUT)
                    .await
                {
                    if !err.is_method_unsupported() {
                        return Err(ResumeError::Failed(err.message()));
                    }
                    starting
                        .peer
                        .request("session/load", params, SESSION_RPC_TIMEOUT)
                        .await
                        .map_err(ResumeError::Failed)?;
                }

                (starting, None, turns)
            }
            Protocol::OmpRpc => {
                let flag = format!("--resume={raw_id}");
                let mut omp_args: Vec<&str> = extra_refs;
                omp_args.push(&flag);
                let (starting, opened, session_file, turns) = self
                    .start_omp(cwd, &omp_args, &options.env)
                    .await
                    .map_err(ResumeError::Failed)?;
                // `--resume` takes a prefix of an id too, which can name
                // another session than the one asked for.
                if opened != raw_id {
                    return Err(ResumeError::Failed(format!(
                        "omp opened session {opened} when asked to resume {raw_id}"
                    )));
                }

                (starting, session_file, turns)
            }
        };
        // Nothing else hosts it by now: resumes of one session take turns,
        // and only a resume hosts a session under the id it already had.
        self.register(
            full_id.clone(),
            raw_id,
            harness,
            cwd.as_str().to_owned(),
            options.orchestrator,
            session_file,
            turns,
            starting,
        );
        Ok(full_id)
    }

    /// Returns the transcript file path reported by the hosted agent, when
    /// known.
    pub fn session_file(&self, session_id: &str) -> Option<String> {
        self.lock()
            .sessions
            .get(session_id)
            .and_then(|s| s.session_file.clone())
    }

    /// Forks an existing session into a new hosted session (ACP's
    /// `session/fork`, or `omp --mode rpc --fork`), and optionally sends an
    /// initial prompt on the fork.
    pub async fn fork_session(
        self: &Arc<Self>,
        harness: HarnessKind,
        source_session_id: &str,
        cwd: &WorkDir,
        initial_prompt: Option<String>,
    ) -> Result<String, String> {
        let raw_source = harness.raw_id(source_session_id).to_owned();

        if !crate::object::is_valid_raw_id(&raw_source) {
            return Err(format!("invalid source session id {source_session_id:?}"));
        }

        let (starting, new_raw, session_file, turns) =
            match self.bins.command_for(harness)?.protocol {
                Protocol::Acp => {
                    let (starting, turns) = self.start_acp(harness, cwd, &[], &[]).await?;
                    let reply = starting
                        .peer
                        .request(
                            "session/fork",
                            json!({
                                "sessionId": raw_source,
                                "cwd": cwd.as_str(),
                                "mcpServers": [],
                            }),
                            SESSION_RPC_TIMEOUT,
                        )
                        .await?;
                    let new_raw = reply
                        .get("sessionId")
                        .and_then(Value::as_str)
                        .ok_or("ACP session/fork returned no sessionId")?
                        .to_owned();

                    if !crate::object::is_valid_raw_id(&new_raw) {
                        return Err(format!(
                            "ACP session/fork returned invalid sessionId {new_raw:?}"
                        ));
                    }

                    (starting, new_raw, None, turns)
                }
                Protocol::OmpRpc => {
                    let flag = format!("--fork={raw_source}");
                    let started = self.start_omp(cwd, &[&flag], &[]).await?;

                    if started.1 == raw_source {
                        return Err(format!("omp opened {raw_source} instead of forking it"));
                    }

                    started
                }
            };
        let full_id = harness.format_id(&new_raw);
        if !self.register(
            full_id.clone(),
            new_raw,
            harness,
            cwd.as_str().to_owned(),
            false,
            session_file,
            turns,
            starting,
        ) {
            return Err(format!("the agent's fork {full_id} is hosted already"));
        }
        if let Some(text) = initial_prompt
            && !text.trim().is_empty()
            && let Err(err) = self
                .prompt(&full_id, text, None, DeliveryMode::FollowUp)
                .await
        {
            drop(self.close_session(&full_id).await);
            return Err(err.to_string());
        }
        Ok(full_id)
    }

    /// Serializes automatic forking of an externally held donor session so
    /// concurrent prompts spawn at most one fork and reuse the hosted survivor.
    pub async fn fork_or_reuse(
        self: &Arc<Self>,
        harness: HarnessKind,
        donor_session_id: &str,
        cwd: &WorkDir,
    ) -> Result<AutoFork, String> {
        let mut forking = loop {
            let settled = self.forked.notified();
            tokio::pin!(settled);
            settled.as_mut().enable();
            {
                let mut state = self.lock();
                match state.auto_forks.get(donor_session_id) {
                    Some(Some(survivor)) if state.sessions.contains_key(survivor) => {
                        return Ok(AutoFork::Reused(survivor.clone()));
                    }
                    Some(None) => {}
                    Some(Some(_)) | None => {
                        state.auto_forks.insert(donor_session_id.to_owned(), None);
                        break Forking {
                            hub: self,
                            donor: donor_session_id.to_owned(),
                            completed: false,
                        };
                    }
                }
            }
            settled.await;
        };
        let survivor = self
            .fork_session(harness, donor_session_id, cwd, None)
            .await?;
        {
            let mut state = self.lock();
            state
                .auto_forks
                .insert(donor_session_id.to_owned(), Some(survivor.clone()));
            forking.completed = true;
        }
        Ok(AutoFork::Created(survivor))
    }

    /// Sends a message to a hosted session. A message sent again under the
    /// id of one that was delivered, or may have been, is not sent again.
    ///
    /// omp queues a message sent during a turn itself, as a steer or a
    /// follow-up. An ACP session takes one prompt at a time: a second one
    /// for a session in a turn is refused by some agents and cancels the
    /// turn in others. So a message sent there during a turn goes to an
    /// agent that takes messages there, and otherwise waits here for the
    /// turn to end.
    pub async fn prompt(
        self: &Arc<Self>,
        session_id: &str,
        text: String,
        prompt_id: Option<String>,
        delivery: DeliveryMode,
    ) -> Result<(), PromptError> {
        enum Route<'a> {
            Wait(watch::Receiver<Option<Result<(), PromptError>>>),
            Offer {
                peer: Arc<RpcPeer>,
                raw_id: String,
                in_flight: Option<InFlightId<'a>>,
            },
            Omp {
                peer: Arc<RpcPeer>,
                id: u64,
                answer: oneshot::Receiver<Result<Value, RpcError>>,
                starts_turn: bool,
                in_flight: Option<InFlightId<'a>>,
            },
            Refused {
                why: String,
                in_flight: Option<InFlightId<'a>>,
            },
        }
        let route = {
            let mut state = self.lock();
            let hosted = state.sessions.get_mut(session_id).ok_or_else(not_hosted)?;

            if hosted.peer.tx.is_closed() {
                return Err(PromptError::Refused(hosted.peer.closed_input()));
            }

            if let Some(pid) = &prompt_id {
                if hosted.taken_prompts.iter().any(|taken| taken == pid) {
                    return Ok(());
                }

                if let Some(wait) = hosted.in_flight_ids.get(pid) {
                    Route::Wait(wait.clone())
                } else {
                    match &mut hosted.turns {
                        Turns::Acp(turns) if !(turns.working && turns.supports_steering) => {
                            record_taken_id(hosted, pid);
                            self.prompt_or_queue(&mut state, session_id, text);
                            return Ok(());
                        }
                        _ => {
                            let (tx, rx) = watch::channel(None);
                            hosted.in_flight_ids.insert(pid.clone(), rx);
                            let in_flight = Some(InFlightId {
                                hub: self,
                                session_id: session_id.to_owned(),
                                id: pid.clone(),
                                done: Some(tx),
                            });
                            let peer = Arc::clone(&hosted.peer);
                            let route = match &mut hosted.turns {
                                Turns::Acp(_) => Route::Offer {
                                    peer,
                                    raw_id: hosted.raw_id.clone(),
                                    in_flight,
                                },
                                Turns::Omp(turns) => {
                                    let (id, answer) = peer.expect_answer();
                                    let starts_turn = !turns.working();
                                    let frame = json!({
                                        "type": "prompt",
                                        "message": &text,
                                        "streamingBehavior": match delivery {
                                            DeliveryMode::Steer => "steer",
                                            DeliveryMode::FollowUp | DeliveryMode::Aside => "followUp",
                                        },
                                    });

                                    match peer.send_numbered(id, frame) {
                                        Ok(()) => {
                                            if starts_turn {
                                                turns.admitting.push(id);
                                            }

                                            Route::Omp {
                                                peer,
                                                id,
                                                answer,
                                                starts_turn,
                                                in_flight,
                                            }
                                        }
                                        Err(err) => Route::Refused {
                                            why: err.message(),
                                            in_flight,
                                        },
                                    }
                                }
                            };

                            if matches!(
                                route,
                                Route::Omp {
                                    starts_turn: true,
                                    ..
                                }
                            ) {
                                self.publish(&state);
                                self.changed.notify_one();
                            }

                            route
                        }
                    }
                }
            } else {
                let peer = Arc::clone(&hosted.peer);
                let route = match &mut hosted.turns {
                    Turns::Acp(turns) if turns.working && turns.supports_steering => Route::Offer {
                        peer,
                        raw_id: hosted.raw_id.clone(),
                        in_flight: None,
                    },
                    Turns::Acp(_) => {
                        self.prompt_or_queue(&mut state, session_id, text);
                        return Ok(());
                    }
                    // Decided and queued under the lock, so that of two prompts
                    // sent at once only one takes the session for idle, and omp
                    // reads them in the order decided. omp reads
                    // `streamingBehavior` only during a turn.
                    Turns::Omp(turns) => {
                        let (id, answer) = peer.expect_answer();
                        let starts_turn = !turns.working();
                        let frame = json!({
                            "type": "prompt",
                            "message": &text,
                            "streamingBehavior": match delivery {
                                DeliveryMode::Steer => "steer",
                                DeliveryMode::FollowUp | DeliveryMode::Aside => "followUp",
                            },
                        });

                        match peer.send_numbered(id, frame) {
                            Ok(()) => {
                                if starts_turn {
                                    // The session works from now, before omp
                                    // says its turn has started.
                                    turns.admitting.push(id);
                                }

                                Route::Omp {
                                    peer,
                                    id,
                                    answer,
                                    starts_turn,
                                    in_flight: None,
                                }
                            }
                            Err(err) => Route::Refused {
                                why: err.message(),
                                in_flight: None,
                            },
                        }
                    }
                };

                if matches!(
                    route,
                    Route::Omp {
                        starts_turn: true,
                        ..
                    }
                ) {
                    self.publish(&state);
                    // The graph shows a turn from its start.
                    self.changed.notify_one();
                }

                route
            }
        };
        let (sent, in_flight) = match route {
            Route::Wait(mut rx) => {
                let outcome = match rx.wait_for(|v| v.is_some()).await {
                    Ok(guard) => guard
                        .clone()
                        .unwrap_or_else(|| Err(PromptError::Refused("request cancelled".into()))),
                    Err(_) => Err(PromptError::Refused("request cancelled".into())),
                };
                return outcome;
            }
            Route::Offer {
                peer,
                raw_id,
                in_flight,
            } => (
                self.offer_to_turn(session_id, &peer, raw_id, text, delivery)
                    .await,
                in_flight,
            ),
            Route::Omp {
                peer,
                id,
                answer,
                starts_turn,
                in_flight,
            } => {
                let acknowledged = peer.answer(id, answer, self.ack_timeout, "prompt").await;
                // A prompt that starts no turn does not keep the session
                // working; one that is unanswered may still start one.
                let turnless = match &acknowledged {
                    Ok(data) => data["agentInvoked"] == false,
                    Err(RpcError::Unanswered(_)) => false,
                    Err(RpcError::Refused { .. } | RpcError::Lost(_)) => true,
                };
                if starts_turn && turnless {
                    self.change_omp(session_id, |turns| turns.admitting.retain(|a| *a != id));
                }

                (acknowledged.map(drop).map_err(PromptError::from), in_flight)
            }
            Route::Refused { why, in_flight } => (Err(PromptError::Refused(why)), in_flight),
        };

        if let Some(in_flight) = in_flight {
            in_flight.finish(&sent);
        }
        sent
    }

    /// Offers `text` to the turn an ACP agent is in by `_session/steering`,
    /// which agents that say they have it take. It names the queue the
    /// message joins: `steering` unless told `followUp`.
    async fn offer_to_turn(
        self: &Arc<Self>,
        session_id: &str,
        peer: &RpcPeer,
        raw_id: String,
        text: String,
        delivery: DeliveryMode,
    ) -> Result<(), PromptError> {
        let mut params = json!({
            "sessionId": raw_id,
            "prompt": [{ "type": "text", "text": text }],
        });
        match delivery {
            DeliveryMode::Steer => {}
            DeliveryMode::FollowUp | DeliveryMode::Aside => {
                params["_meta"] = json!({ "steering": { "queue": "followUp" } });
            }
        }

        match try_inject(peer, params).await? {
            InjectOutcome::Taken => Ok(()),
            // The turn ended before the agent read the message.
            InjectOutcome::NoTurn => {
                let mut state = self.lock();
                if !state.sessions.contains_key(session_id) {
                    return Err(not_hosted());
                }
                self.prompt_or_queue(&mut state, session_id, text);
                Ok(())
            }
        }
    }

    /// Starts a turn with `text`, or has it wait for the turn that is
    /// running. The session must be hosted over ACP.
    fn prompt_or_queue(self: &Arc<Self>, state: &mut HubState, session_id: &str, text: String) {
        let Some(hosted) = state.sessions.get_mut(session_id) else {
            return;
        };
        let Turns::Acp(turns) = &mut hosted.turns else {
            return;
        };
        if turns.working {
            turns.waiting.push_back(text);
            self.publish(state);
            return;
        }
        turns.working = true;
        let (peer, raw_id) = (Arc::clone(&hosted.peer), hosted.raw_id.clone());
        self.publish(state);
        // The graph shows a turn from its start, whatever the agent sends
        // first.
        self.changed.notify_one();

        let hub = Arc::clone(self);
        let sid = session_id.to_owned();
        tokio::spawn(async move {
            let mut text = text;
            loop {
                let params = json!({
                    "sessionId": raw_id,
                    "prompt": [{ "type": "text", "text": text }],
                });
                if let Err(err) = peer
                    .request("session/prompt", params, Duration::from_secs(3600))
                    .await
                {
                    eprintln!("ACP prompt on {sid} ended with error: {err}");
                }

                let (next, stale_perms, still_owner, flushed) = {
                    let mut state = hub.lock();
                    // Only mutate the session if this peer still owns it; a
                    // late-finishing peer must not clobber a resumed session.
                    let mut still_owner = false;
                    let mut flushed = None;
                    let next = state
                        .sessions
                        .get_mut(&sid)
                        .filter(|hosted| Arc::ptr_eq(&hosted.peer, &peer))
                        .and_then(|hosted| {
                            still_owner = true;

                            if hosted.partial_dirty && !hosted.partial.is_empty() {
                                flushed = Some(std::mem::take(&mut hosted.partial));
                            } else {
                                hosted.partial.clear();
                            }

                            hosted.partial_dirty = false;
                            hosted.last_partial_sent = None;

                            let Turns::Acp(turns) = &mut hosted.turns else {
                                return None;
                            };

                            let next = turns.waiting.pop_front();
                            turns.working = next.is_some();
                            next
                        });
                    let stale_perms = take_permissions_for_peer(&mut state, &sid, &peer);

                    if still_owner || !stale_perms.is_empty() {
                        hub.publish(&state);
                    }

                    (next, stale_perms, still_owner, flushed)
                };
                withdraw(stale_perms);

                if still_owner {
                    if let Some(text) = flushed {
                        drop(hub.partials.send(Partial {
                            session: sid.clone(),
                            text,
                        }));
                    }

                    drop(hub.partials.send(Partial {
                        session: sid.clone(),
                        text: String::new(),
                    }));
                    hub.changed.notify_one();
                }

                match next {
                    Some(waiting) => text = waiting,
                    None => break,
                }
            }
        });
    }

    /// Cancels the active turn of a hosted session: ACP's `session/cancel`,
    /// or omp's `abort_and_restore_queue`, its Esc, which takes the queued
    /// messages back first. The daemon drops them: to abort is to stop.
    pub async fn cancel(&self, session_id: &str) -> Result<(), String> {
        let (peer, raw_id, withdrawn) = {
            let mut state = self.lock();
            let hosted = state
                .sessions
                .get_mut(session_id)
                .ok_or("session is not hosted over ACP")?;
            // What waited for this turn to end would start the next one at
            // once.
            match &mut hosted.turns {
                Turns::Acp(turns) => turns.waiting.clear(),
                Turns::Omp(_) => {}
            }
            let turn = (Arc::clone(&hosted.peer), hosted.raw_id.clone());
            let withdrawn = take_permissions(&mut state, session_id);
            self.publish(&state);
            (turn.0, turn.1, withdrawn)
        };
        let sent = match peer.protocol {
            Protocol::Acp => peer
                .notify("session/cancel", json!({ "sessionId": raw_id }))
                .map(|()| None),
            Protocol::OmpRpc => peer
                .send_command(json!({ "type": "abort_and_restore_queue" }))
                .map(Some)
                .map_err(RpcError::message),
        };
        // The protocol has a client that cancels a turn answer every request
        // of that turn that still waits. Left alone, the request stayed on
        // the page as a card for a turn that was over.
        withdraw(withdrawn);
        let cancelled = match sent {
            Ok(Some((id, answer))) => peer
                .answer(id, answer, SESSION_RPC_TIMEOUT, "abort_and_restore_queue")
                .await
                .map(drop)
                .map_err(RpcError::message),
            Ok(None) => Ok(()),
            Err(why) => Err(why),
        };
        self.changed.notify_one();
        cancelled
    }

    /// Closes a hosted session and terminates its agent: after ACP's
    /// `session/close`, or once omp has finished with its input closed.
    pub async fn close_session(&self, session_id: &str) -> Result<(), String> {
        let (hosted, withdrawn) = {
            let mut state = self.lock();
            let hosted = state
                .sessions
                .remove(session_id)
                .ok_or("session is not hosted over ACP")?;
            state
                .auto_forks
                .retain(|_, survivor| survivor.as_deref() != Some(session_id));
            let withdrawn = take_permissions(&mut state, session_id);
            self.publish(&state);
            (hosted, withdrawn)
        };
        withdraw(withdrawn);
        match hosted.peer.protocol {
            Protocol::Acp => drop(
                hosted
                    .peer
                    .request(
                        "session/close",
                        json!({ "sessionId": hosted.raw_id }),
                        CLOSE_TIMEOUT,
                    )
                    .await,
            ),
            Protocol::OmpRpc => hosted.peer.end_input(CLOSE_TIMEOUT).await,
        }
        hosted.peer.terminate().await;
        self.changed.notify_one();
        Ok(())
    }

    /// Answers a question the agent asked: an ACP permission request, or an
    /// omp `select` or `confirm` dialog.
    pub async fn resolve_permission(
        &self,
        session_id: &str,
        request_id: &str,
        option_id: &str,
    ) -> Result<(), String> {
        let perm = {
            let mut state = self.lock();
            let Entry::Occupied(waiting) = state.permissions.entry(request_id.to_owned()) else {
                return Err("unknown or already resolved permission request".into());
            };
            let view = &waiting.get().view;
            if view.session != session_id {
                return Err("unknown or already resolved permission request".into());
            }
            // The agent decides what may be granted, and the user saw only
            // these answers. The request keeps waiting for one of them.
            if !view.options.iter().any(|o| o.option_id == option_id) {
                return Err("the agent did not offer that answer".into());
            }
            let perm = waiting.remove();
            self.publish(&state);
            perm
        };
        perm.answer(option_id)?;
        self.changed.notify_one();
        Ok(())
    }

    /// Has a hosted session carry out `control`. A control sent again under
    /// the id of one that was carried out, or may have been, is not carried
    /// out again.
    pub async fn control(
        &self,
        session_id: &str,
        control: &Control,
        id: Option<&str>,
    ) -> Result<(), PromptError> {
        enum ControlRoute<'a> {
            Wait(watch::Receiver<Option<Result<(), PromptError>>>),
            Run {
                harness: HarnessKind,
                peer: Arc<RpcPeer>,
                in_flight: Option<InFlightId<'a>>,
            },
        }
        let route = {
            let mut state = self.lock();
            let hosted = state.sessions.get_mut(session_id).ok_or_else(not_hosted)?;

            if hosted.peer.tx.is_closed() {
                return Err(PromptError::Refused(hosted.peer.closed_input()));
            }

            if let Some(cid) = id {
                if hosted.taken_prompts.iter().any(|taken| taken == cid) {
                    return Ok(());
                }

                if let Some(wait) = hosted.in_flight_ids.get(cid) {
                    ControlRoute::Wait(wait.clone())
                } else {
                    let (tx, rx) = watch::channel(None);
                    hosted.in_flight_ids.insert(cid.to_owned(), rx);

                    ControlRoute::Run {
                        harness: hosted.harness,
                        peer: Arc::clone(&hosted.peer),
                        in_flight: Some(InFlightId {
                            hub: self,
                            session_id: session_id.to_owned(),
                            id: cid.to_owned(),
                            done: Some(tx),
                        }),
                    }
                }
            } else {
                ControlRoute::Run {
                    harness: hosted.harness,
                    peer: Arc::clone(&hosted.peer),
                    in_flight: None,
                }
            }
        };
        let (harness, peer, in_flight) = match route {
            ControlRoute::Wait(mut rx) => {
                return match rx.wait_for(|v| v.is_some()).await {
                    Ok(guard) => guard
                        .clone()
                        .unwrap_or_else(|| Err(PromptError::Refused("request cancelled".into()))),
                    Err(_) => Err(PromptError::Refused("request cancelled".into())),
                };
            }
            ControlRoute::Run {
                harness,
                peer,
                in_flight,
            } => (harness, peer, in_flight),
        };
        let done = match peer.protocol {
            Protocol::Acp => Err(PromptError::Refused(format!(
                "{harness:?} sessions do not take {} from Switchboard",
                control.label()
            ))),
            Protocol::OmpRpc => self.control_omp(peer, control).await,
        };

        if let Some(in_flight) = in_flight {
            in_flight.finish(&done);
        }
        done
    }

    async fn control_omp(&self, peer: Arc<RpcPeer>, control: &Control) -> Result<(), PromptError> {
        let frame = match control {
            Control::Compact { instructions } => {
                let mut frame = json!({ "type": "compact" });
                if let Some(focus) = instructions {
                    frame["customInstructions"] = json!(focus);
                }
                return self.compact(&peer, frame).await;
            }
            Control::SetModel { model } => {
                if let Some(role) = model.strip_prefix('@') {
                    let (provider, model_id) = role_model(&peer, model, role).await?;
                    json!({
                        "type": "set_model",
                        "provider": provider,
                        "modelId": model_id,
                        "role": role,
                    })
                } else {
                    let (provider, model_id) = match model.split_once('/') {
                        Some((provider, model_id)) => (provider.to_owned(), model_id.to_owned()),
                        None => (provider_of(&peer, model).await?, model.clone()),
                    };
                    json!({ "type": "set_model", "provider": provider, "modelId": model_id })
                }
            }
            Control::SetThinking { level } => {
                json!({ "type": "set_thinking_level", "level": level.as_str() })
            }
            Control::Mode(change) => match change {
                ModeChange::GoalEnter { objective } => {
                    json!({ "type": "goal", "op": "create", "objective": objective })
                }
                ModeChange::GoalPause => json!({ "type": "goal", "op": "pause" }),
                ModeChange::GoalResume => json!({ "type": "goal", "op": "resume" }),
                ModeChange::GoalDrop => json!({ "type": "goal", "op": "drop" }),
                ModeChange::PlanEnter | ModeChange::PlanExit => {
                    return Err(PromptError::Refused(
                        "only a terminal session has plan mode".into(),
                    ));
                }
            },
            Control::Paste { .. } => {
                return Err(PromptError::Refused(
                    "only a terminal session has a composer to paste into".into(),
                ));
            }
        };
        // omp reports the model and thinking level it switches to as events.
        peer.command(frame, SESSION_RPC_TIMEOUT)
            .await
            .map(drop)
            .map_err(PromptError::from)
    }

    /// Has omp compact, and says how it ended. omp refuses a compaction it
    /// cannot start in its answer to `compact`, which it gives once the
    /// compaction is over. Its `manual_compaction_end` says the same, and
    /// can come first. Its `manual_compaction_start` comes before omp has
    /// checked that there is anything to compact, so it says nothing.
    async fn compact(&self, peer: &RpcPeer, frame: Value) -> Result<(), PromptError> {
        let (end_tx, mut ended) = oneshot::channel();
        // Before the command is sent, so that its end is not missed.
        peer.compaction_ends
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_back(end_tx);
        let _compaction_guard = CompactionGuard { peer };
        let (id, mut answer) = peer.send_command(frame)?;
        let _rpc_guard = PendingRpcGuard { peer, id };
        let outcome = tokio::select! {
            answered = &mut answer => match answered {
                Ok(answered) => answered.map(drop).map_err(PromptError::from),
                Err(_) => Err(PromptError::Refused(peer.exited().message())),
            },
            end = &mut ended => match end {
                Ok(end) => compaction_outcome(&end),
                Err(_) => Err(PromptError::Refused(peer.exited().message())),
            },
            () = tokio::time::sleep(self.ack_timeout) => Err(PromptError::Unanswered),
        };
        drop(ended);
        outcome
    }

    /// The slash commands a hosted session offers; `None` when it is not hosted.
    pub fn commands(&self, session_id: &str) -> Option<Vec<CommandInfo>> {
        self.lock().sessions.get(session_id).map(|hosted| {
            hosted
                .peer
                .commands
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        })
    }

    /// Whether a hosted session offers the slash command `name`.
    pub fn knows_command(&self, session_id: &str, name: &str) -> bool {
        self.lock().sessions.get(session_id).is_some_and(|hosted| {
            hosted
                .peer
                .commands
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .any(|command| command.answers_to(name))
        })
    }

    /// Starts the agent of `harness` in `cwd` with `extra` arguments, in a
    /// process group of its own, and returns it with its output.
    fn spawn_agent(
        &self,
        harness: HarnessKind,
        cwd: &WorkDir,
        extra: &[&str],
        extra_env: &[(String, String)],
    ) -> Result<(Starting, AgentOutput), String> {
        let launch = self.bins.command_for(harness)?;
        let mut cmd = Command::new(launch.program);
        cmd.args(launch.args)
            .args(extra)
            .current_dir(cwd.as_str())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env("SWITCHBOARD_DISABLED", "1")
            .process_group(0)
            .kill_on_drop(true);

        for (k, v) in extra_env {
            cmd.env(k, v);
        }

        let mut child = cmd
            .spawn()
            .map_err(|err| format!("cannot start {}: {err}", launch.program.display()))?;
        let stdin = child.stdin.take().ok_or("missing agent stdin")?;
        let stdout = child.stdout.take().ok_or("missing agent stdout")?;
        let stderr = child.stderr.take().ok_or("missing agent stderr")?;
        let (tx, rx) = mpsc::unbounded_channel::<String>();
        let close_input = Arc::new(Notify::new());
        tokio::spawn(write_lines(stdin, rx, Arc::clone(&close_input)));
        let kept = Arc::new(Mutex::new(VecDeque::new()));
        let stderr = tokio::spawn(keep_stderr(stderr, Arc::clone(&kept)));

        let pgid = child
            .id()
            .and_then(|id| i32::try_from(id).ok())
            .and_then(Pid::from_raw);
        let starting = Starting {
            peer: Arc::new(RpcPeer {
                protocol: launch.protocol,
                tx,
                close_input,
                pending: Mutex::default(),
                next_id: Mutex::new(READY),
                child: Mutex::new(ManagedChild {
                    child,
                    pgid,
                    terminated: false,
                }),
                commands: Mutex::default(),
                stderr: kept,
                compaction_ends: Mutex::default(),
            }),
            registered: false,
        };
        Ok((starting, AgentOutput { stdout, stderr }))
    }

    /// Starts an ACP agent and says hello to it (`initialize`).
    async fn start_acp(
        self: &Arc<Self>,
        harness: HarnessKind,
        cwd: &WorkDir,
        extra: &[&str],
        extra_env: &[(String, String)],
    ) -> Result<(Starting, Turns), String> {
        let (starting, output) = self.spawn_agent(harness, cwd, extra, extra_env)?;
        let peer = Arc::clone(&starting.peer);
        tokio::spawn(read_lines(
            Arc::clone(self),
            harness,
            Arc::clone(&peer),
            output,
        ));

        let init = peer
            .request_rpc(
                "initialize",
                json!({
                    "protocolVersion": 1,
                    "clientCapabilities": {
                        "fs": { "readTextFile": false, "writeTextFile": false },
                        "terminal": false,
                    },
                    "clientInfo": { "name": "switchboard", "version": "0.2.0" },
                }),
                INIT_TIMEOUT,
            )
            .await
            .map_err(|err| peer.start_failure(err))?;
        // Where omp's ACP server said it: beside its capabilities.
        // `_session/steering` is omp's own method, so an agent that says the
        // same in another place is not known to have it, and would refuse
        // every message sent during a turn.
        let supports_steering = init["_meta"]["steering"]["supported"] == true;
        let turns = AcpTurns {
            working: false,
            waiting: VecDeque::new(),
            supports_steering,
        };
        Ok((starting, Turns::Acp(turns)))
    }

    /// Starts omp in its RPC mode with `extra` arguments, and reads which
    /// session it opened and what that session runs on.
    async fn start_omp(
        self: &Arc<Self>,
        cwd: &WorkDir,
        extra: &[&str],
        extra_env: &[(String, String)],
    ) -> Result<(Starting, String, Option<String>, Turns), String> {
        let (starting, output) = self.spawn_agent(HarnessKind::Omp, cwd, extra, extra_env)?;
        let peer = Arc::clone(&starting.peer);
        let (ready_tx, ready) = oneshot::channel();
        peer.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(READY, ready_tx);
        tokio::spawn(read_lines(
            Arc::clone(self),
            HarnessKind::Omp,
            Arc::clone(&peer),
            output,
        ));
        let failed = |err: RpcError| peer.start_failure(err);
        peer.answer(READY, ready, INIT_TIMEOUT, "start")
            .await
            .map_err(failed)?;

        peer.command(
            json!({
                "type": "set_event_filter",
                "events": OMP_EVENTS,
                "messageUpdates": "delta",
            }),
            SESSION_RPC_TIMEOUT,
        )
        .await
        .map_err(failed)?;
        let state = peer
            .command(json!({ "type": "get_state" }), SESSION_RPC_TIMEOUT)
            .await
            .map_err(failed)?;
        let raw_id = state["sessionId"]
            .as_str()
            .ok_or_else(|| peer.with_stderr("omp get_state returned no sessionId".into()))?
            .to_owned();

        if !crate::object::is_valid_raw_id(&raw_id) {
            return Err(peer.with_stderr(format!(
                "omp get_state returned invalid sessionId {raw_id:?}"
            )));
        }

        let session_file = state["sessionFile"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let listed = peer
            .command(
                json!({ "type": "get_available_commands" }),
                SESSION_RPC_TIMEOUT,
            )
            .await
            .map_err(failed)?;
        peer.set_commands(&listed["commands"], CommandInfo::from_omp);
        let mut turns = OmpTurns {
            running: state["isStreaming"] == true,
            admitting: Vec::new(),
            queued: queue_of(&state["queuedMessages"]),
            model: None,
            thinking: None,
            output: None,
        };
        turns.read_state(&state);
        Ok((starting, raw_id, session_file, Turns::Omp(turns)))
    }

    /// Records a session and the agent that hosts it. When the session is
    /// hosted already, that agent stays and the one just started is ended.
    #[allow(clippy::too_many_arguments)]
    fn register(
        &self,
        full_id: String,
        raw_id: String,
        harness: HarnessKind,
        cwd: String,
        orchestrator: bool,
        session_file: Option<String>,
        turns: Turns,
        mut starting: Starting,
    ) -> bool {
        let mut state = self.lock();
        if state.sessions.contains_key(&full_id) {
            return false;
        }
        starting.registered = true;
        let created_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        state.sessions.insert(
            full_id,
            HostedSession {
                raw_id,
                harness,
                cwd,
                orchestrator,
                session_file,
                created_at,
                partial: String::new(),
                partial_dirty: false,
                partial_flush_scheduled: false,
                last_partial_sent: None,
                taken_prompts: VecDeque::new(),
                in_flight_ids: HashMap::new(),
                peer: Arc::clone(&starting.peer),
                turns,
            },
        );
        self.publish(&state);
        self.changed.notify_one();
        true
    }

    /// Appends `delta` to `session`'s partial buffer (if `peer` still owns it)
    /// and broadcasts updates at most once per [`PARTIAL_THROTTLE`], coalescing
    /// bursty token deltas while never delaying empty clears.
    fn emit_partial(self: &Arc<Self>, session: &str, peer: &Arc<RpcPeer>, delta: &str) {
        let immediate = {
            let mut state = self.lock();

            let Some(hosted) = state.sessions.get_mut(session) else {
                return;
            };

            if !Arc::ptr_eq(&hosted.peer, peer) {
                return;
            }

            hosted.partial.push_str(delta);
            trim_tail_chars(&mut hosted.partial, MAX_PARTIAL_CHARS);
            let now = tokio::time::Instant::now();

            if hosted
                .last_partial_sent
                .is_none_or(|at| now.saturating_duration_since(at) >= PARTIAL_THROTTLE)
            {
                hosted.last_partial_sent = Some(now);
                hosted.partial_dirty = false;
                Some(hosted.partial.clone())
            } else {
                hosted.partial_dirty = true;

                if !hosted.partial_flush_scheduled {
                    hosted.partial_flush_scheduled = true;
                    let wait = PARTIAL_THROTTLE.saturating_sub(
                        hosted
                            .last_partial_sent
                            .map_or(Duration::ZERO, |at| now.saturating_duration_since(at)),
                    );
                    let hub = Arc::clone(self);
                    let sid = session.to_owned();
                    let peer = Arc::clone(peer);
                    tokio::spawn(async move {
                        tokio::time::sleep(wait).await;
                        let text = {
                            let mut state = hub.lock();

                            let Some(hosted) = state.sessions.get_mut(&sid) else {
                                return;
                            };

                            if !Arc::ptr_eq(&hosted.peer, &peer) {
                                return;
                            }

                            hosted.partial_flush_scheduled = false;

                            if !hosted.partial_dirty || hosted.partial.is_empty() {
                                return;
                            }

                            hosted.partial_dirty = false;
                            hosted.last_partial_sent = Some(tokio::time::Instant::now());
                            hosted.partial.clone()
                        };
                        drop(hub.partials.send(Partial { session: sid, text }));
                    });
                }

                None
            }
        };

        if let Some(text) = immediate {
            drop(self.partials.send(Partial {
                session: session.to_owned(),
                text,
            }));
        }
    }

    /// Takes one message an ACP agent wrote; `acp_message` leaves out of
    /// graph-only `session/update` notifications what this passes over.
    fn handle_incoming(
        self: &Arc<Self>,
        harness: HarnessKind,
        peer: &Arc<RpcPeer>,
        mut msg: Value,
    ) {
        let method = msg.get("method").and_then(Value::as_str);
        let id = msg.get("id").cloned();
        match (method, id) {
            // Response to a request Switchboard sent.
            (None, Some(id_val)) => {
                let Some(num) = id_val.as_u64() else { return };
                let outcome = if let Some(err) = msg.get("error").filter(|e| !e.is_null()) {
                    let code = err.get("code").and_then(Value::as_i64);
                    let reason = err
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("ACP error")
                        .to_owned();
                    Err(RpcError::Refused {
                        code,
                        message: reason,
                    })
                } else {
                    Ok(msg.get_mut("result").map_or(Value::Null, Value::take))
                };
                peer.settle(num, outcome);
            }
            // Agent notification: `session/update`.
            (Some("session/update"), None) => {
                let Some(params) = msg.get("params") else {
                    return;
                };
                let Some(raw_sid) = params.get("sessionId").and_then(Value::as_str) else {
                    return;
                };
                let full_id = harness.format_id(raw_sid);
                let update = params.get("update");
                let kind = update
                    .and_then(|u| u.get("sessionUpdate"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if kind == "agent_message_chunk" {
                    let delta = update
                        .and_then(|u| u.get("content"))
                        .and_then(|c| c.get("text"))
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    if !delta.is_empty() {
                        self.emit_partial(&full_id, peer, delta);
                    }
                } else if kind == "available_commands_update" {
                    if let Some(update) = update {
                        peer.set_commands(&update["availableCommands"], CommandInfo::from_acp);
                    }
                } else if changes_graph(kind, update) {
                    self.changed.notify_one();
                }
            }
            // Agent request: `session/request_permission`.
            (Some("session/request_permission"), Some(rpc_id)) => {
                let refuse = |peer: &RpcPeer, rpc_id: Value| {
                    drop(peer.respond(rpc_id, json!({ "outcome": { "outcome": "cancelled" } })));
                };
                let Some(params) = msg.get("params") else {
                    refuse(peer, rpc_id);
                    return;
                };
                let Some(raw_sid) = params.get("sessionId").and_then(Value::as_str) else {
                    refuse(peer, rpc_id);
                    return;
                };
                let full_id = harness.format_id(raw_sid);
                let tool_call = params.get("toolCall");
                let tool_call_id = tool_call
                    .and_then(|t| t.get("toolCallId"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let title = tool_call
                    .and_then(|t| t.get("title"))
                    .and_then(Value::as_str)
                    .unwrap_or("Tool permission requested")
                    .to_owned();
                let options: Vec<PermissionOptionView> = params
                    .get("options")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|opt| {
                                Some(PermissionOptionView {
                                    option_id: opt.get("optionId")?.as_str()?.to_owned(),
                                    name: opt
                                        .get("name")
                                        .and_then(Value::as_str)
                                        .unwrap_or("Select")
                                        .to_owned(),
                                    kind: opt
                                        .get("kind")
                                        .and_then(Value::as_str)
                                        .unwrap_or("allow_once")
                                        .to_owned(),
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                if options.is_empty() {
                    refuse(peer, rpc_id);
                    return;
                }
                let mut state = self.lock();

                if !state
                    .sessions
                    .get(&full_id)
                    .is_some_and(|hosted| Arc::ptr_eq(&hosted.peer, peer))
                {
                    drop(state);
                    refuse(peer, rpc_id);
                    return;
                }

                state.counter += 1;
                let request_id = format!("perm-{}", state.counter);
                let view = PermissionView {
                    request_id: request_id.clone(),
                    session: full_id,
                    tool_call_id,
                    title,
                    options,
                };
                state.permissions.insert(
                    request_id,
                    PendingPermission {
                        view,
                        question: Question::Acp { rpc_id },
                        peer: Arc::clone(peer),
                    },
                );
                self.publish(&state);
                self.changed.notify_one();
            }
            // Unsupported client-capability request from agent: return JSON-RPC Method not found.
            (Some(_), Some(rpc_id)) => {
                let err_msg = json!({
                    "jsonrpc": "2.0",
                    "id": rpc_id,
                    "error": { "code": -32601, "message": "Method not supported by Switchboard" },
                });
                drop(peer.send_line(err_msg.to_string()));
            }
            _ => {}
        }
    }

    /// Takes one frame omp wrote. Kinds the daemon does not use, among them
    /// kinds omp adds later, are passed over. Frames of the kinds that carry
    /// bulk arrive with only the fields `OmpBulkFrame` keeps.
    fn handle_omp_frame(self: &Arc<Self>, peer: &Arc<RpcPeer>, mut frame: Value) {
        match frame["type"].as_str().unwrap_or_default() {
            "ready" => peer.settle(READY, Ok(frame)),
            "response" => {
                let Some(id) = frame["id"].as_str().and_then(command_number) else {
                    return;
                };

                let success = frame["success"] == true;
                let turnless = !success || frame["data"]["agentInvoked"] == false;

                if turnless {
                    self.on_omp_session(peer, true, |_, turns| {
                        turns.admitting.retain(|a| *a != id);
                    });
                }

                let outcome = if success {
                    Ok(frame.get_mut("data").map_or(Value::Null, Value::take))
                } else {
                    Err(RpcError::Refused {
                        code: None,
                        message: frame["error"]
                            .as_str()
                            .unwrap_or("omp refused the command")
                            .to_owned(),
                    })
                };
                peer.settle(id, outcome);
            }
            // A prompt has started its turn, or ended without one, by the
            // time omp says how it ended.
            "prompt_result" => {
                let Some(id) = frame["id"].as_str().and_then(command_number) else {
                    return;
                };
                self.on_omp_session(peer, true, |_, turns| {
                    turns.admitting.retain(|a| *a != id);
                });
            }
            "agent_start" => {
                self.on_omp_session(peer, true, |_, turns| {
                    turns.running = true;
                    turns.admitting.clear();
                });
                self.changed.notify_one();
            }
            "agent_end" => {
                // The run goes on after an end that is not terminal.
                if frame["isTerminal"] == false {
                    return;
                }

                let ended = self.on_omp_session(peer, true, |hosted, turns| {
                    turns.running = false;
                    hosted.clear()
                });

                if let Some((session, flushed)) = ended {
                    if let Some(text) = flushed {
                        drop(self.partials.send(Partial {
                            session: session.clone(),
                            text,
                        }));
                    }

                    drop(self.partials.send(Partial {
                        session,
                        text: String::new(),
                    }));
                }
                self.changed.notify_one();
            }
            "message_update" => {
                let event = &frame["assistantMessageEvent"];
                if frame["message"]["role"] != "assistant" || event["type"] != "text_delta" {
                    return;
                }
                let Some(delta) = event["delta"].as_str().filter(|d| !d.is_empty()) else {
                    return;
                };

                let session = {
                    let state = self.lock();

                    state
                        .sessions
                        .iter()
                        .find(|(_, hosted)| Arc::ptr_eq(&hosted.peer, peer))
                        .map(|(id, _)| id.clone())
                };

                if let Some(session) = session {
                    self.emit_partial(&session, peer, delta);
                }
            }
            "message_end" => {
                if frame["message"]["role"] == "assistant" {
                    // The message is in the transcript now, which the page
                    // shows instead.
                    let cleared = self.on_omp_session(peer, false, |hosted, _| {
                        let had = !hosted.partial.is_empty();
                        let flushed = hosted.clear();
                        (had, flushed)
                    });

                    if let Some((session, (true, flushed))) = cleared {
                        if let Some(text) = flushed {
                            drop(self.partials.send(Partial {
                                session: session.clone(),
                                text,
                            }));
                        }

                        drop(self.partials.send(Partial {
                            session,
                            text: String::new(),
                        }));
                    }
                }
                self.changed.notify_one();
            }
            "manual_compaction_end" => {
                let mut waiters = peer
                    .compaction_ends
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());

                while let Some(waiter) = waiters.pop_front() {
                    if waiter.send(frame.clone()).is_ok() {
                        break;
                    }
                }

                drop(waiters);
                self.changed.notify_one();
            }
            "tool_execution_end" | "auto_compaction_end" => {
                self.changed.notify_one();
            }
            "model_changed" => self.refresh_omp_state(peer),
            "thinking_level_changed" => {
                let level = frame["thinkingLevel"]
                    .as_str()
                    .and_then(ThinkingLevel::parse);
                self.on_omp_session(peer, true, |_, turns| turns.thinking = level);
                self.changed.notify_one();
            }
            "queue_update" => {
                let queued = queue_of(&frame);
                self.on_omp_session(peer, true, |_, turns| turns.queued = queued);
            }
            "command_output" => {
                let text = clip(
                    frame["text"].as_str().unwrap_or_default(),
                    COMMAND_OUTPUT_CHARS,
                );
                self.on_omp_session(peer, true, |_, turns| {
                    let seq = turns.output.as_ref().map_or(1, |last| last.seq + 1);
                    turns.output = Some(CommandOutput { seq, text });
                });
                self.changed.notify_one();
            }
            "available_commands_update" => {
                peer.set_commands(&frame["commands"], CommandInfo::from_omp);
            }
            "extension_ui_request" => self.omp_dialog(peer, &frame),
            "notice" if frame["level"] == "error" => eprintln!(
                "omp {}: {}",
                self.session_of(peer),
                frame["message"].as_str().unwrap_or_default()
            ),
            "extension_error" => eprintln!(
                "omp {}: the extension {} failed on {}: {}",
                self.session_of(peer),
                frame["extensionPath"].as_str().unwrap_or("?"),
                frame["event"].as_str().unwrap_or("?"),
                frame["error"].as_str().unwrap_or_default()
            ),
            _ => {}
        }
    }

    /// The id of the session `peer` hosts, for the daemon's log.
    fn session_of(&self, peer: &Arc<RpcPeer>) -> String {
        self.lock()
            .sessions
            .iter()
            .find(|(_, hosted)| Arc::ptr_eq(&hosted.peer, peer))
            .map_or_else(|| "(starting)".to_owned(), |(id, _)| id.clone())
    }

    /// Applies `change` to the partial text and turns of the omp session
    /// `peer` hosts, and returns the session's id with what `change`
    /// returned; `None` before the session is registered.
    fn on_omp_session<R>(
        &self,
        peer: &Arc<RpcPeer>,
        publish: bool,
        change: impl FnOnce(&mut HostedPartial<'_>, &mut OmpTurns) -> R,
    ) -> Option<(String, R)> {
        let mut state = self.lock();
        let (session, hosted) = state
            .sessions
            .iter_mut()
            .find(|(_, hosted)| Arc::ptr_eq(&hosted.peer, peer))?;
        let HostedSession {
            partial,
            partial_dirty,
            last_partial_sent,
            turns: Turns::Omp(turns),
            ..
        } = hosted
        else {
            return None;
        };

        let mut hp = HostedPartial {
            partial,
            partial_dirty,
            last_partial_sent,
        };
        let changed = change(&mut hp, turns);
        let session = session.clone();
        if publish {
            self.publish(&state);
        }
        Some((session, changed))
    }

    /// Applies `change` to the turns of the omp session `session_id`.
    fn change_omp(&self, session_id: &str, change: impl FnOnce(&mut OmpTurns)) {
        let mut state = self.lock();
        if let Some(HostedSession {
            turns: Turns::Omp(turns),
            ..
        }) = state.sessions.get_mut(session_id)
        {
            change(turns);
            self.publish(&state);
        }
    }

    /// Reads the model and thinking level again, which `model_changed`
    /// does not carry.
    fn refresh_omp_state(self: &Arc<Self>, peer: &Arc<RpcPeer>) {
        let hub = Arc::clone(self);
        let peer = Arc::clone(peer);
        tokio::spawn(async move {
            match peer
                .command(json!({ "type": "get_state" }), SESSION_RPC_TIMEOUT)
                .await
            {
                Ok(state) => {
                    hub.on_omp_session(&peer, true, |_, turns| turns.read_state(&state));
                    hub.changed.notify_one();
                }
                Err(err) => eprintln!(
                    "omp did not say which model it switched to: {}",
                    err.message()
                ),
            }
        });
    }

    /// Shows the page an omp dialog it can answer: a `select` or a `confirm`
    /// becomes a permission card. The page cannot show `input`, `editor`,
    /// `form` or `ask` dialogs yet, so those are cancelled at once, which
    /// omp takes as the user dismissing them. The other methods want no
    /// answer.
    fn omp_dialog(self: &Arc<Self>, peer: &Arc<RpcPeer>, frame: &Value) {
        let Some(ui_id) = frame["id"].as_str() else {
            return;
        };
        let title = |otherwise: &str| {
            frame["title"]
                .as_str()
                .filter(|title| !title.trim().is_empty())
                .unwrap_or(otherwise)
                .to_owned()
        };
        let (question, title, options) = match frame["method"].as_str().unwrap_or_default() {
            "select" => {
                let options: Vec<PermissionOptionView> = frame["options"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .enumerate()
                    .map(|(index, label)| PermissionOptionView {
                        option_id: index.to_string(),
                        name: label.to_owned(),
                        kind: choice_kind(label).to_owned(),
                    })
                    .collect();
                if options.is_empty() {
                    self.dismiss(peer, ui_id);
                    return;
                }
                let question = Question::OmpSelect {
                    ui_id: ui_id.to_owned(),
                };
                (question, title("omp asks you to choose"), options)
            }
            "confirm" => {
                let mut title = title("omp asks you to confirm");
                if let Some(message) = frame["message"].as_str().filter(|m| !m.trim().is_empty()) {
                    title = format!("{title}: {message}");
                }
                let option = |id: &str, name: &str, kind: &str| PermissionOptionView {
                    option_id: id.to_owned(),
                    name: name.to_owned(),
                    kind: kind.to_owned(),
                };
                let question = Question::OmpConfirm {
                    ui_id: ui_id.to_owned(),
                };
                let options = vec![
                    option("yes", "Yes", "allow_once"),
                    option("no", "No", "reject_once"),
                ];
                (question, title, options)
            }
            "input" | "editor" | "form" | "ask" => {
                self.dismiss(peer, ui_id);
                return;
            }
            // omp answered the dialog itself: it timed out, or its turn ended.
            "cancel" => {
                let Some(target) = frame["targetId"].as_str() else {
                    return;
                };
                let mut state = self.lock();
                let before = state.permissions.len();
                state.permissions.retain(|_, p| {
                    let asked = match &p.question {
                        Question::OmpSelect { ui_id } | Question::OmpConfirm { ui_id } => {
                            ui_id == target
                        }
                        Question::Acp { .. } => false,
                    };
                    !(asked && Arc::ptr_eq(&p.peer, peer))
                });
                if state.permissions.len() != before {
                    self.publish(&state);
                    self.changed.notify_one();
                }
                return;
            }
            _ => return,
        };
        let mut state = self.lock();
        let Some(session) = state
            .sessions
            .iter()
            .find(|(_, hosted)| Arc::ptr_eq(&hosted.peer, peer))
            .map(|(id, _)| id.clone())
        else {
            // Asked while omp starts, before anyone can see the session; the
            // daemon would wait for omp's start until it timed out.
            drop(state);
            self.dismiss(peer, ui_id);
            return;
        };
        state.counter += 1;
        let request_id = format!("perm-{}", state.counter);
        let view = PermissionView {
            request_id: request_id.clone(),
            session,
            tool_call_id: None,
            title,
            options,
        };
        state.permissions.insert(
            request_id,
            PendingPermission {
                view,
                question,
                peer: Arc::clone(peer),
            },
        );
        self.publish(&state);
        self.changed.notify_one();
    }

    /// Cancels the omp dialog `ui_id`.
    fn dismiss(&self, peer: &Arc<RpcPeer>, ui_id: &str) {
        drop(peer.post(ui_cancelled(ui_id)));
    }

    /// Forgets the sessions and questions of an agent whose output ended,
    /// and returns the ids of the sessions it hosted.
    fn handle_disconnect(&self, peer: &Arc<RpcPeer>) -> Vec<String> {
        let mut state = self.lock();
        let before_perms = state.permissions.len();
        let gone_ids: Vec<String> = state
            .sessions
            .iter()
            .filter(|(_, s)| Arc::ptr_eq(&s.peer, peer))
            .map(|(id, _)| id.clone())
            .collect();
        state.sessions.retain(|_, s| !Arc::ptr_eq(&s.peer, peer));
        if !gone_ids.is_empty() {
            state.auto_forks.retain(|_, survivor| {
                survivor
                    .as_deref()
                    .is_none_or(|sid| !gone_ids.iter().any(|gone| gone == sid))
            });
        }
        state.permissions.retain(|_, p| !Arc::ptr_eq(&p.peer, peer));
        if !gone_ids.is_empty() || state.permissions.len() != before_perms {
            self.publish(&state);
            self.changed.notify_one();
        }
        gone_ids
    }

    fn lock(&self) -> MutexGuard<'_, HubState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn publish(&self, state: &HubState) {
        let mut sessions: Vec<AcpSessionView> = state
            .sessions
            .iter()
            .map(|(id, s)| {
                let mut view = AcpSessionView {
                    session: id.clone(),
                    harness: s.harness,
                    cwd: s.cwd.clone(),
                    working: false,
                    supports_steering: false,
                    orchestrator: s.orchestrator,
                    queued: Vec::new(),
                    model: None,
                    thinking: None,
                    command_output: None,
                    created_at: s.created_at,
                };
                match &s.turns {
                    Turns::Acp(turns) => {
                        view.working = turns.working;
                        view.supports_steering = turns.supports_steering;
                        view.queued = previews(turns.waiting.iter().map(String::as_str));
                    }
                    Turns::Omp(turns) => {
                        view.working = turns.working();
                        view.supports_steering = true;
                        view.queued = turns.queued.clone();
                        view.model = turns.model.clone();
                        view.thinking = turns.thinking;
                        view.command_output = turns.output.clone();
                    }
                }
                view
            })
            .collect();
        sessions.sort_by(|a, b| a.session.cmp(&b.session));
        let mut permissions: Vec<PermissionView> =
            state.permissions.values().map(|p| p.view.clone()).collect();
        permissions.sort_by(|a, b| a.request_id.cmp(&b.request_id));
        let next = AcpStateView {
            sessions,
            permissions,
        };
        self.views.send_if_modified(|held| {
            let differs = **held != next;
            if differs {
                *held = Arc::new(next);
            }
            differs
        });
    }
}

/// The provider of the one model omp has under the bare id `model_id`.
async fn provider_of(peer: &RpcPeer, model_id: &str) -> Result<String, String> {
    let listed = peer
        .command(
            json!({ "type": "get_available_models" }),
            SESSION_RPC_TIMEOUT,
        )
        .await
        .map_err(RpcError::message)?;
    let providers: Vec<&str> = listed["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|model| model["id"] == model_id)
        .filter_map(|model| model["provider"].as_str())
        .collect();
    match providers.as_slice() {
        [provider] => Ok((*provider).to_owned()),
        [] => Err(format!("omp has no model {model_id}")),
        several => Err(format!(
            "{model_id} is a model of {}: name it as provider/{model_id}",
            several.join(", ")
        )),
    }
}

/// The provider and id of the model omp gives the role `role`, which the
/// page names as `spec` (`@role`), from omp's model picker.
async fn role_model(peer: &RpcPeer, spec: &str, role: &str) -> Result<(String, String), String> {
    let picked = peer
        .command(
            json!({ "type": "get_model_picker", "query": spec }),
            SESSION_RPC_TIMEOUT,
        )
        .await
        .map_err(RpcError::message)?;
    picked["rows"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|row| row["role"] == role)
        .find_map(|row| {
            Some((
                row["provider"].as_str()?.to_owned(),
                row["id"].as_str()?.to_owned(),
            ))
        })
        .ok_or_else(|| format!("omp has no model for the role {role}"))
}

/// How the compaction that `manual_compaction_end` reports ended.
fn compaction_outcome(end: &Value) -> Result<(), PromptError> {
    if !end["result"].is_null() {
        return Ok(());
    }
    if end["aborted"] == true {
        return Err(PromptError::Refused("the compaction was cancelled".into()));
    }
    Err(PromptError::Refused(
        end["errorMessage"]
            .as_str()
            .unwrap_or("omp did not compact")
            .to_owned(),
    ))
}

/// The ACP option kind the page colours an omp choice by. omp's tool
/// approval offers `Deny` beside the ways to approve.
fn choice_kind(label: &str) -> &'static str {
    if label == "Deny" {
        "reject_once"
    } else {
        "allow_once"
    }
}

/// omp's queue, as `queue_update` and `get_state.queuedMessages` give it,
/// clipped for display: steering messages, then follow-ups.
fn queue_of(queues: &Value) -> Vec<String> {
    previews(
        ["steering", "followUp"]
            .into_iter()
            .flat_map(|queue| queues[queue].as_array().into_iter().flatten())
            .filter_map(Value::as_str),
    )
}

/// The first `QUEUE_PREVIEWS` of `queued`, each clipped to
/// `QUEUE_PREVIEW_CHARS`.
fn previews<'a>(queued: impl Iterator<Item = &'a str>) -> Vec<String> {
    queued
        .take(QUEUE_PREVIEWS)
        .map(|text| clip(text, QUEUE_PREVIEW_CHARS))
        .collect()
}

/// `text` cut to `max` characters, with `…` when it was longer.
fn clip(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((cut, _)) => format!("{}…", &text[..cut]),
        None => text.to_owned(),
    }
}

fn not_hosted() -> PromptError {
    PromptError::Refused("session is not hosted over ACP".into())
}

struct HostedPartial<'a> {
    partial: &'a mut String,
    partial_dirty: &'a mut bool,
    last_partial_sent: &'a mut Option<tokio::time::Instant>,
}

impl HostedPartial<'_> {
    /// Clears partial state and returns any buffered throttled text that has
    /// not been broadcast yet so callers can flush it before sending an empty
    /// terminator.
    fn clear(&mut self) -> Option<String> {
        let flushed =
            (*self.partial_dirty && !self.partial.is_empty()).then(|| std::mem::take(self.partial));
        self.partial.clear();
        *self.partial_dirty = false;
        *self.last_partial_sent = None;
        flushed
    }
}

/// Records `id` as a completed or unanswered prompt/control id, keeping the
/// 64 most recent entries.
fn record_taken_id(hosted: &mut HostedSession, id: &str) {
    if hosted.taken_prompts.iter().any(|taken| taken == id) {
        return;
    }

    hosted.taken_prompts.push_back(id.to_owned());

    if hosted.taken_prompts.len() > 64 {
        hosted.taken_prompts.pop_front();
    }
}

/// Takes the permission requests of `session_id` that still wait for an
/// answer out of `state`.
fn take_permissions(state: &mut HubState, session_id: &str) -> Vec<PendingPermission> {
    state
        .permissions
        .extract_if(|_, p| p.view.session == session_id)
        .map(|(_, p)| p)
        .collect()
}

/// Takes the permission requests of `session_id` belonging to `peer`.
fn take_permissions_for_peer(
    state: &mut HubState,
    session_id: &str,
    peer: &Arc<RpcPeer>,
) -> Vec<PendingPermission> {
    state
        .permissions
        .extract_if(|_, p| p.view.session == session_id && Arc::ptr_eq(&p.peer, peer))
        .map(|(_, p)| p)
        .collect()
}

/// Tells the agent that `requests` will not be answered.
fn withdraw(requests: Vec<PendingPermission>) {
    for request in requests {
        request.withdraw();
    }
}

/// Whether an update other than streamed text changes what the graph shows,
/// so that the daemon looks at the sessions again now. Thoughts, usage
/// counts and the output of a running tool arrive many times a second and
/// change nothing in it, and each look runs omp, git and gh.
fn changes_graph(kind: &str, update: Option<&Value>) -> bool {
    match kind {
        // A tool starts, or the session is renamed.
        "tool_call" | "session_info_update" => true,
        // A tool ends, and its result is in the transcript.
        "tool_call_update" => update
            .and_then(|u| u.get("status"))
            .and_then(Value::as_str)
            .is_some_and(|status| status == "completed" || status == "failed"),
        _ => false,
    }
}

/// What an agent did with a message offered to the turn it is in.
enum InjectOutcome {
    Taken,
    /// No turn is running any more; the message needs a prompt of its own.
    NoTurn,
}

/// Offers a message to the running turn by `_session/steering`.
async fn try_inject(peer: &RpcPeer, params: Value) -> Result<InjectOutcome, PromptError> {
    let reply = peer
        .request_rpc("_session/steering", params, SESSION_RPC_TIMEOUT)
        .await?;
    match reply["outcome"].as_str() {
        Some("injected") => Ok(InjectOutcome::Taken),
        Some("promptRequired") => Ok(InjectOutcome::NoTurn),
        _ => Err(PromptError::Refused(
            reply["reason"]
                .as_str()
                .unwrap_or("the agent did not take the message")
                .to_owned(),
        )),
    }
}

fn trim_tail_chars(text: &mut String, max_chars: usize) {
    let count = text.chars().count();
    if count <= max_chars {
        return;
    }
    if let Some((byte_idx, _)) = text.char_indices().nth(count - max_chars) {
        text.drain(..byte_idx);
    }
}

/// Writes `rx` to the agent's input, and closes it once `close` is told
/// and what was sent before is written.
async fn write_lines(
    mut stdin: ChildStdin,
    mut rx: mpsc::UnboundedReceiver<String>,
    close: Arc<Notify>,
) {
    loop {
        let line = tokio::select! {
            biased;
            line = rx.recv() => line,
            () = close.notified() => None,
        };
        let Some(line) = line else { break };
        if stdin.write_all(line.as_bytes()).await.is_err()
            || stdin.write_all(b"\n").await.is_err()
            || stdin.flush().await.is_err()
        {
            break;
        }
    }
}

/// Keeps the last `STDERR_TAIL` bytes the agent writes to stderr in
/// `kept`, reading all of it so that the agent never blocks on it.
async fn keep_stderr(mut stderr: ChildStderr, kept: Arc<Mutex<VecDeque<u8>>>) {
    let mut chunk = [0u8; 4096];
    loop {
        let read = match stderr.read(&mut chunk).await {
            Ok(0) | Err(_) => return,
            Ok(read) => read,
        };
        let mut kept = kept.lock().unwrap_or_else(|e| e.into_inner());
        kept.extend(&chunk[..read]);
        let excess = kept.len().saturating_sub(STDERR_TAIL);
        kept.drain(..excess);
    }
}

/// What an agent writes.
struct AgentOutput {
    stdout: ChildStdout,
    /// The task keeping the end of its stderr.
    stderr: JoinHandle<()>,
}

/// What `next_line` read.
#[derive(Debug, PartialEq, Eq)]
enum Line {
    /// A line, without its newline, is in the buffer.
    Read,
    /// A line of this many bytes, over the limit, was passed over without
    /// being kept.
    TooLong(usize),
    /// The output has ended or cannot be read.
    End,
}

/// Reads the next line of `reader` into `line`, keeping at most `max`
/// bytes of it. A line without a newline at the end of the output is read
/// as a line.
async fn next_line(
    reader: &mut (impl AsyncBufRead + Unpin),
    line: &mut Vec<u8>,
    max: usize,
) -> Line {
    line.clear();
    // The length of a line found to be over `max`, counted so far.
    let mut skipped: Option<usize> = None;
    loop {
        let Ok(available) = reader.fill_buf().await else {
            return Line::End;
        };
        if available.is_empty() {
            return match skipped {
                Some(len) => Line::TooLong(len),
                None if line.is_empty() => Line::End,
                None => Line::Read,
            };
        }
        let (used, ended) = match available.iter().position(|&byte| byte == b'\n') {
            Some(newline) => (newline + 1, true),
            None => (available.len(), false),
        };
        let content = &available[..used - usize::from(ended)];
        skipped = match skipped {
            Some(len) => Some(len + content.len()),
            None if line.len() + content.len() > max => {
                let len = line.len() + content.len();
                line.clear();
                Some(len)
            }
            None => {
                line.extend_from_slice(content);
                None
            }
        };
        reader.consume(used);
        if ended {
            return skipped.map_or(Line::Read, Line::TooLong);
        }
    }
}

/// Deserializes a field as present whatever its value, `null` included.
fn present<'de, D: serde::Deserializer<'de>>(value: D) -> Result<bool, D::Error> {
    serde::de::IgnoredAny::deserialize(value).map(|_| true)
}

/// What `handle_incoming` reads of a `session/update` notification whose
/// kind only tells whether the graph changed. Such updates carry tool
/// calls with their input, output and diffs, and the conversation
/// `session/load` replays; the rest of the frame is passed over unread.
#[derive(Deserialize, Serialize)]
struct AcpGraphUpdate {
    /// Whether the frame has an id, which makes it a request.
    #[serde(rename = "id", default, deserialize_with = "present", skip_serializing)]
    has_id: bool,
    method: String,
    params: AcpUpdateParams,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct AcpUpdateParams {
    session_id: String,
    update: AcpUpdateKind,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct AcpUpdateKind {
    session_update: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    status: Option<String>,
}

/// Parses a message an ACP agent wrote, leaving out of graph-only
/// `session/update` notifications what `handle_incoming` passes over.
fn acp_message(line: &[u8]) -> Option<Value> {
    let maybe_update = std::str::from_utf8(line)
        .map_or(true, |s| s.contains("session/update") || s.contains("\\u"));

    if maybe_update
        && let Ok(update) = serde_json::from_slice::<AcpGraphUpdate>(line)
        && !update.has_id
        && update.method == "session/update"
        && !matches!(
            update.params.update.session_update.as_str(),
            "agent_message_chunk" | "available_commands_update"
        )
    {
        return serde_json::to_value(update).ok();
    }
    serde_json::from_slice(line).ok()
}

/// What `handle_omp_frame` reads of the frames that carry bulk it passes
/// over: `agent_end` carries every message of the run, `message_update`
/// the whole message so far, twice, `message_end` the whole message, and
/// `tool_execution_end` the tool's result.
#[derive(Deserialize, Serialize)]
struct OmpBulkFrame {
    #[serde(rename = "type")]
    kind: String,
    #[serde(
        rename = "isTerminal",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    is_terminal: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    message: Option<OmpMessageRole>,
    #[serde(
        rename = "assistantMessageEvent",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    event: Option<OmpMessageDelta>,
}

#[derive(Deserialize, Serialize)]
struct OmpMessageRole {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    role: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct OmpMessageDelta {
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    delta: Option<String>,
}

/// Parses a frame omp wrote, leaving out of the kinds that carry bulk what
/// `handle_omp_frame` passes over. A frame of those kinds that does not
/// have the shape `OmpBulkFrame` expects is parsed whole.
fn omp_frame(line: &[u8]) -> Option<Value> {
    let maybe_bulk = std::str::from_utf8(line).map_or(true, |s| {
        s.contains("agent_end")
            || s.contains("message_update")
            || s.contains("message_end")
            || s.contains("tool_execution_end")
            || s.contains("\\u")
    });

    if maybe_bulk
        && let Ok(frame) = serde_json::from_slice::<OmpBulkFrame>(line)
        && matches!(
            frame.kind.as_str(),
            "agent_end" | "message_update" | "message_end" | "tool_execution_end"
        )
    {
        return serde_json::to_value(frame).ok();
    }
    serde_json::from_slice(line).ok()
}

async fn read_lines(
    hub: Arc<AcpHub>,
    harness: HarnessKind,
    peer: Arc<RpcPeer>,
    output: AgentOutput,
) {
    let mut stdout = BufReader::new(output.stdout);
    let mut line = Vec::new();
    // A line that is not JSON, invalid UTF-8 within it included, is passed
    // over; the agent goes on being read.
    loop {
        match next_line(&mut stdout, &mut line, MAX_LINE).await {
            Line::Read => match peer.protocol {
                Protocol::Acp => {
                    if let Some(msg) = acp_message(&line) {
                        hub.handle_incoming(harness, &peer, msg);
                    }
                }
                Protocol::OmpRpc => {
                    if let Some(frame) = omp_frame(&line) {
                        hub.handle_omp_frame(&peer, frame);
                    }
                }
            },
            Line::TooLong(len) => eprintln!(
                "the agent of {} wrote a line of {len} bytes, over the limit of {MAX_LINE}; it was passed over",
                hub.session_of(&peer)
            ),
            Line::End => break,
        }
        line.shrink_to(LINE_KEPT);
    }

    // What the agent said as it exited explains the requests it leaves
    // unanswered. A process it left running may hold stderr open, so the
    // wait is short and the task is aborted if it times out.
    let mut stderr = output.stderr;

    if tokio::time::timeout(STDERR_DRAIN, &mut stderr)
        .await
        .is_err()
    {
        stderr.abort();
    }

    peer.pending
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    for session in hub.handle_disconnect(&peer) {
        eprintln!(
            "{}",
            peer.with_stderr(format!("the agent of {session} exited"))
        );
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn trim_tail_chars_preserves_multibyte_boundaries() {
        let mut s = format!("prefix{}", "漢".repeat(10));
        trim_tail_chars(&mut s, 5);
        assert_eq!(s, "漢".repeat(5));
    }

    #[test]
    fn rpc_error_method_unsupported_distinguishes_method_not_found_from_domain_and_transport() {
        let refused = |code: i64, message: &str| RpcError::Refused {
            code: Some(code),
            message: message.into(),
        };
        assert!(refused(-32601, "anything").is_method_unsupported());
        assert!(refused(-32000, "Method not supported by agent").is_method_unsupported());
        assert!(
            !RpcError::Unanswered("ACP session/resume timed out".into()).is_method_unsupported()
        );
        assert!(!RpcError::Lost("ACP process exited".into()).is_method_unsupported());
        assert!(!refused(-32000, "session transcript corrupted").is_method_unsupported());
        assert!(!refused(-32602, "invalid params").is_method_unsupported());
    }

    #[tokio::test]
    async fn next_line_passes_over_a_line_over_the_limit_and_reads_on() {
        let output = format!("{{\"a\":1}}\n{}\n{{\"b\":2}}", "x".repeat(20));
        let mut reader = BufReader::with_capacity(4, output.as_bytes());
        let mut line = Vec::new();
        let mut read = Vec::new();
        loop {
            let next = next_line(&mut reader, &mut line, 10).await;
            assert!(line.len() <= 10);
            if next == Line::End {
                break;
            }
            read.push((next, String::from_utf8(line.clone()).unwrap()));
        }
        assert_eq!(
            read,
            vec![
                (Line::Read, r#"{"a":1}"#.to_owned()),
                (Line::TooLong(20), String::new()),
                (Line::Read, r#"{"b":2}"#.to_owned()),
            ]
        );
    }

    #[test]
    fn bulky_frames_keep_only_what_the_handlers_read() {
        let end = omp_frame(
            br#"{"type":"agent_end","isTerminal":false,"messages":[{"role":"user","content":"hi"}]}"#,
        );
        assert_eq!(
            end,
            Some(json!({ "type": "agent_end", "isTerminal": false }))
        );
        let update = omp_frame(
            br#"{"type":"message_update","message":{"role":"assistant","content":[{"type":"text","text":"Hel"}]},"assistantMessageEvent":{"type":"text_delta","delta":"lo","partial":{"role":"assistant"}}}"#,
        );
        assert_eq!(
            update,
            Some(json!({
                "type": "message_update",
                "message": { "role": "assistant" },
                "assistantMessageEvent": { "type": "text_delta", "delta": "lo" },
            }))
        );
        // A frame the bulk shape does not fit is read whole.
        let notice = omp_frame(br#"{"type":"notice","level":"error","message":"boom"}"#);
        assert_eq!(
            notice,
            Some(json!({ "type": "notice", "level": "error", "message": "boom" }))
        );
        let tool = acp_message(
            br#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"tool_call_update","toolCallId":"t1","status":"completed","content":[{"type":"diff","newText":"x"}]}}}"#,
        );
        assert_eq!(
            tool,
            Some(json!({
                "method": "session/update",
                "params": {
                    "sessionId": "s1",
                    "update": { "sessionUpdate": "tool_call_update", "status": "completed" },
                },
            }))
        );
        let chunk = br#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"hi"}}}}"#;
        assert_eq!(acp_message(chunk), serde_json::from_slice(chunk).ok());
    }

    fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    fn hub_with(omp: PathBuf, agy: PathBuf) -> Arc<AcpHub> {
        AcpHub::new(binaries(omp, agy))
    }

    fn binaries(omp: PathBuf, agy: PathBuf) -> AcpBinaries {
        AcpBinaries {
            omp,
            agy,
            gemini: PathBuf::from("/nonexistent/gemini"),
            claude_acp: PathBuf::from("/nonexistent/claude-agent-acp"),
        }
    }

    /// A hub, a hosted omp session on the `omp_rpc` stand-in with `cases`,
    /// and the stand-in's log.
    async fn omp_session(
        dir: &Path,
        cases: &str,
        ack_timeout: Duration,
    ) -> (Arc<AcpHub>, String, PathBuf) {
        let cwd = WorkDir::parse(dir.to_str().unwrap()).unwrap();
        let log = dir.join("omp.log");
        let omp = omp_rpc(dir, &log, "rpc-new-1", cases);
        let hub = AcpHub::with_ack_timeout(binaries(omp, nowhere("agy")), ack_timeout);
        let sid = hub
            .create_session(HarnessKind::Omp, &cwd, None)
            .await
            .unwrap();
        (hub, sid, log)
    }

    fn nowhere(program: &str) -> PathBuf {
        Path::new("/nonexistent").join(program)
    }

    /// A POSIX sh stand-in for `omp --mode rpc`. It logs its arguments and
    /// every line it is sent to `log`, says it is ready, and answers the
    /// commands Switchboard starts with, saying it opened `session`. `cases`
    /// are `case` arms for the line read, tried first; they may use `$id`
    /// and `reply ID COMMAND DATA`.
    fn omp_rpc(dir: &Path, log: &Path, session: &str, cases: &str) -> PathBuf {
        write_script(
            dir,
            "omp",
            &format!(
                r#"#!/bin/sh
case "$*" in
*lease*) printf '{{"held":[],"unknown":[]}}\n'; exit 0 ;;
esac
printf 'args %s\n' "$*" >> '{log}'
reply() {{ printf '{{"id":"%s","type":"response","command":"%s","success":true,"data":%s}}\n' "$1" "$2" "$3"; }}
printf '{{"type":"ready","protocolVersion":1}}\n'
while IFS= read -r line; do
  printf '%s\n' "$line" >> '{log}'
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":"\(sb-[0-9]*\)".*/\1/p')
  case "$line" in
{cases}
  *'"type":"set_event_filter"'*) reply "$id" set_event_filter '{{}}' ;;
  *'"type":"get_state"'*) reply "$id" get_state '{{"sessionId":"{session}","model":{{"provider":"anthropic","id":"claude-x"}},"thinkingLevel":"high","isStreaming":false}}' ;;
  *'"type":"get_available_commands"'*) reply "$id" get_available_commands '{{"commands":[{{"name":"compact","source":"builtin"}}]}}' ;;
  esac
done
"#,
                log = log.display()
            ),
        )
    }

    /// Waits a few seconds at most for `holds`.
    async fn until(what: &str, mut holds: impl FnMut() -> bool) {
        for _ in 0..300 {
            if holds() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{what} never came to be");
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap_or_default()
    }

    #[tokio::test]
    async fn a_new_omp_session_is_hosted_under_the_id_omp_reports() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = WorkDir::parse(dir.path().to_str().unwrap()).unwrap();
        let log = dir.path().join("omp.log");
        let omp = omp_rpc(dir.path(), &log, "rpc-new-1", "");
        let hub = hub_with(omp, nowhere("agy"));

        let sid = hub
            .create_session(HarnessKind::Omp, &cwd, None)
            .await
            .unwrap();
        assert_eq!(sid, "rpc-new-1");
        let view = hub.snapshot();
        let hosted = &view.sessions[0];
        assert_eq!(
            (
                hosted.session.as_str(),
                hosted.model.as_deref(),
                hosted.thinking
            ),
            (
                "rpc-new-1",
                Some("anthropic/claude-x"),
                Some(ThinkingLevel::High)
            )
        );
        let logged = read(&log);
        assert!(logged.starts_with("args --mode rpc\n"), "{logged}");
        assert!(logged.contains(r#""messageUpdates":"delta""#), "{logged}");
        hub.close_session(&sid).await.unwrap();
    }

    #[tokio::test]
    async fn resuming_refuses_a_session_omp_opened_in_place_of_the_one_asked_for() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = WorkDir::parse(dir.path().to_str().unwrap()).unwrap();
        let log = dir.path().join("omp.log");
        let omp = omp_rpc(dir.path(), &log, "s1-other", "");
        let hub = hub_with(omp, nowhere("agy"));

        let err = hub
            .resume_session(HarnessKind::Omp, "s1", &cwd)
            .await
            .unwrap_err();
        match err {
            ResumeError::Failed(why) => assert!(why.contains("s1-other"), "{why}"),
            other => panic!("expected Failed, got {other:?}"),
        }
        assert!(!hub.is_hosted("s1") && !hub.is_hosted("s1-other"));
        assert!(
            read(&log).starts_with("args --mode rpc --resume=s1\n"),
            "{}",
            read(&log)
        );
    }

    #[tokio::test]
    async fn resume_and_fork_reject_flag_like_or_path_traversal_session_ids() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = WorkDir::parse(dir.path().to_str().unwrap()).unwrap();
        let log = dir.path().join("omp.log");
        let omp = omp_rpc(dir.path(), &log, "s1", "");
        let hub = hub_with(omp, nowhere("agy"));

        for bad in ["--plan-yolo", "omp:--config=evil", "../escape"] {
            assert!(
                hub.resume_session(HarnessKind::Omp, bad, &cwd)
                    .await
                    .is_err(),
                "resume accepted {bad:?}"
            );
            assert!(
                hub.fork_session(HarnessKind::Omp, bad, &cwd, None)
                    .await
                    .is_err(),
                "fork accepted {bad:?}"
            );
        }

        assert!(!log.exists(), "omp should never spawn for invalid ids");
    }

    #[tokio::test]
    async fn every_message_says_which_queue_it_joins_should_a_turn_be_running() {
        let dir = tempfile::tempdir().unwrap();
        let (hub, sid, log) = omp_session(
            dir.path(),
            r#"  *'"type":"prompt"'*)
    reply "$id" prompt '{}'
    case "$line" in
    *'"message":"first"'*) printf '{"type":"agent_start"}\n' ;;
    *) printf '{"type":"queue_update","steering":["use staging"],"followUp":["then docs"]}\n' ;;
    esac ;;"#,
            PROMPT_ACK_TIMEOUT,
        )
        .await;

        for (text, delivery) in [
            ("first", DeliveryMode::FollowUp),
            ("use staging", DeliveryMode::Steer),
            ("then docs", DeliveryMode::Aside),
        ] {
            hub.prompt(&sid, text.to_owned(), None, delivery)
                .await
                .unwrap();
        }
        let logged = read(&log);
        let sent = |text: &str| {
            let needle = format!(r#""message":"{text}""#);
            logged
                .lines()
                .find(|line| line.contains(&needle))
                .unwrap()
                .to_owned()
        };
        // omp reads it only during a turn, so the first, sent while idle,
        // carries it too.
        assert!(
            sent("first").contains(r#""streamingBehavior":"followUp""#),
            "{logged}"
        );
        assert!(
            sent("use staging").contains(r#""streamingBehavior":"steer""#),
            "{logged}"
        );
        assert!(
            sent("then docs").contains(r#""streamingBehavior":"followUp""#),
            "{logged}"
        );
        until("omp's queue on the page", || {
            hub.snapshot().sessions[0].queued == ["use staging", "then docs"]
        })
        .await;
        assert!(hub.snapshot().sessions[0].working);
        hub.close_session(&sid).await.unwrap();
    }

    #[tokio::test]
    async fn a_message_omp_does_not_acknowledge_in_time_is_not_sent_again_under_its_id() {
        let dir = tempfile::tempdir().unwrap();
        let (hub, sid, log) = omp_session(
            dir.path(),
            r#"  *'"type":"prompt"'*) : ;;"#,
            Duration::from_millis(200),
        )
        .await;

        let send = || {
            hub.prompt(
                &sid,
                "hold".into(),
                Some("m-1".into()),
                DeliveryMode::FollowUp,
            )
        };
        assert_eq!(send().await, Err(PromptError::Unanswered));
        // It may still be taken, so a retry under its id delivers nothing.
        assert_eq!(send().await, Ok(()));
        assert_eq!(read(&log).matches(r#""message":"hold""#).count(), 1);
        hub.close_session(&sid).await.unwrap();
    }

    #[tokio::test]
    async fn a_compaction_is_taken_when_it_ends_with_a_result_and_refused_otherwise() {
        let dir = tempfile::tempdir().unwrap();
        let (hub, sid, log) = omp_session(
            dir.path(),
            r#"  *'"type":"compact"'*)
    case "$line" in
    *'"customInstructions":"at once"'*) printf '{"id":"%s","type":"response","command":"compact","success":false,"error":"No model selected"}\n' "$id" ;;
    *'"customInstructions":"nothing"'*)
      printf '{"type":"manual_compaction_start"}\n'
      printf '{"id":"%s","type":"response","command":"compact","success":false,"error":"Nothing to compact"}\n' "$id" ;;
    *)
      printf '{"type":"manual_compaction_start"}\n'
      printf '{"type":"manual_compaction_end","aborted":false,"result":{"summary":"kept the parser","tokensBefore":48210}}\n'
      sleep 2
      reply "$id" compact '{}' ;;
    esac ;;"#,
            PROMPT_ACK_TIMEOUT,
        )
        .await;
        let compact = |focus: &str| Control::Compact {
            instructions: Some(focus.to_owned()),
        };

        assert_eq!(
            hub.control(&sid, &compact("at once"), None).await,
            Err(PromptError::Refused("No model selected".into()))
        );
        // omp says it starts before it looks for anything to compact.
        assert_eq!(
            hub.control(&sid, &compact("nothing"), None).await,
            Err(PromptError::Refused("Nothing to compact".into()))
        );
        // Its end says how it went, before omp answers the command.
        let asked = std::time::Instant::now();
        hub.control(&sid, &compact("keep the parser"), None)
            .await
            .unwrap();
        assert!(asked.elapsed() < Duration::from_millis(1500));
        assert!(read(&log).contains(r#""customInstructions":"keep the parser""#));
        hub.close_session(&sid).await.unwrap();
    }

    #[tokio::test]
    async fn a_control_sent_again_under_its_id_is_carried_out_once() {
        let dir = tempfile::tempdir().unwrap();
        let (hub, sid, log) = omp_session(
            dir.path(),
            r#"  *'"type":"goal"'*) reply "$id" goal '{"goal":null,"state":null}' ;;
  *'"type":"set_thinking_level"'*) reply "$id" set_thinking_level '{}' ;;"#,
            PROMPT_ACK_TIMEOUT,
        )
        .await;

        let goal = Control::Mode(ModeChange::GoalEnter {
            objective: "ship the parser".into(),
        });
        hub.control(&sid, &goal, None).await.unwrap();
        let logged = read(&log);
        let created = logged
            .lines()
            .find(|line| line.contains(r#""type":"goal""#))
            .unwrap();
        assert!(
            created.contains(r#""op":"create""#)
                && created.contains(r#""objective":"ship the parser""#),
            "{created}"
        );

        let think = Control::SetThinking {
            level: ThinkingLevel::High,
        };
        for _ in 0..2 {
            hub.control(&sid, &think, Some("c-1")).await.unwrap();
        }
        assert_eq!(read(&log).matches("set_thinking_level").count(), 1);
        // A refused one was not carried out, so its id may be used again.
        for _ in 0..2 {
            assert_eq!(
                hub.control(&sid, &Control::Mode(ModeChange::PlanEnter), Some("c-2"))
                    .await,
                Err(PromptError::Refused(
                    "only a terminal session has plan mode".into()
                ))
            );
        }
        hub.close_session(&sid).await.unwrap();
    }

    #[tokio::test]
    async fn dialogs_the_page_cannot_show_are_dismissed_and_a_confirm_is_answered() {
        let dir = tempfile::tempdir().unwrap();
        let (hub, sid, log) = omp_session(
            dir.path(),
            r#"  *'"type":"prompt"'*)
    reply "$id" prompt '{}'
    printf '{"type":"agent_start"}\n'
    printf '{"type":"extension_ui_request","id":"ui-e","method":"editor","title":"Edit the plan"}\n'
    printf '{"type":"extension_ui_request","id":"ui-f","method":"form","html":"<form></form>"}\n'
    printf '{"type":"extension_ui_request","id":"ui-c","method":"confirm","title":"Delete the build?","message":"rm -rf build"}\n' ;;"#,
            PROMPT_ACK_TIMEOUT,
        )
        .await;
        hub.prompt(&sid, "tidy up".into(), None, DeliveryMode::FollowUp)
            .await
            .unwrap();

        until("the card", || !hub.snapshot().permissions.is_empty()).await;
        let asked = hub.snapshot().permissions[0].clone();
        assert_eq!(asked.title, "Delete the build?: rm -rf build");
        let options: Vec<(&str, &str)> = asked
            .options
            .iter()
            .map(|o| (o.option_id.as_str(), o.name.as_str()))
            .collect();
        assert_eq!(options, [("yes", "Yes"), ("no", "No")]);
        let answer_to = |ui_id: &str| {
            read(&log)
                .lines()
                .find(|line| {
                    line.contains("extension_ui_response")
                        && line.contains(&format!(r#""id":"{ui_id}""#))
                })
                .map(str::to_owned)
        };
        until("the dismissals", || {
            answer_to("ui-e").is_some() && answer_to("ui-f").is_some()
        })
        .await;
        for ui_id in ["ui-e", "ui-f"] {
            assert!(answer_to(ui_id).unwrap().contains(r#""cancelled":true"#));
        }
        hub.resolve_permission(&sid, &asked.request_id, "yes")
            .await
            .unwrap();
        until("the answer", || answer_to("ui-c").is_some()).await;
        assert!(answer_to("ui-c").unwrap().contains(r#""confirmed":true"#));
        hub.close_session(&sid).await.unwrap();
    }

    #[tokio::test]
    async fn stopping_takes_omps_queue_back_and_withdraws_its_question() {
        let dir = tempfile::tempdir().unwrap();
        let (hub, sid, log) = omp_session(
            dir.path(),
            r#"  *'"type":"prompt"'*)
    reply "$id" prompt '{}'
    printf '{"type":"agent_start"}\n'
    printf '{"type":"extension_ui_request","id":"ui-1","method":"select","title":"Run the tests?","options":["Approve","Deny"]}\n' ;;
  *'"type":"abort_and_restore_queue"'*) reply "$id" abort_and_restore_queue '{"steering":["later"],"followUp":[]}' ;;"#,
            PROMPT_ACK_TIMEOUT,
        )
        .await;
        hub.prompt(&sid, "run them".into(), None, DeliveryMode::FollowUp)
            .await
            .unwrap();
        until("the card", || !hub.snapshot().permissions.is_empty()).await;

        hub.cancel(&sid).await.unwrap();
        assert!(hub.snapshot().permissions.is_empty());
        let withdrawn = |log: &str| {
            log.lines()
                .any(|line| line.contains(r#""id":"ui-1""#) && line.contains(r#""cancelled":true"#))
        };
        until("the withdrawal", || withdrawn(&read(&log))).await;
        let logged = read(&log);
        assert!(
            logged.contains(r#""type":"abort_and_restore_queue""#),
            "{logged}"
        );
        hub.close_session(&sid).await.unwrap();
    }

    #[tokio::test]
    async fn an_omp_that_cannot_start_says_why_in_the_error() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = WorkDir::parse(dir.path().to_str().unwrap()).unwrap();
        let omp = write_script(
            dir.path(),
            "omp",
            r#"#!/bin/sh
case "$*" in
*lease*) printf '{"held":[],"unknown":[]}\n'; exit 0 ;;
esac
echo 'Error: Session "s9" not found.' >&2
exit 1
"#,
        );
        let hub = hub_with(omp, nowhere("agy"));
        match hub.resume_session(HarnessKind::Omp, "s9", &cwd).await {
            Err(ResumeError::Failed(why)) => {
                assert!(why.contains(r#"Error: Session "s9" not found."#), "{why}");
            }
            other => panic!("expected Failed, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_select_dialog_is_a_permission_whose_answer_goes_back_as_its_label() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = WorkDir::parse(dir.path().to_str().unwrap()).unwrap();
        let log = dir.path().join("omp.log");
        let omp = omp_rpc(
            dir.path(),
            &log,
            "rpc-new-1",
            r#"  *'"type":"prompt"'*)
    reply "$id" prompt '{}'
    printf '{"type":"agent_start"}\n'
    printf '{"type":"extension_ui_request","id":"ui-1","method":"select","title":"Run the tests?","options":["Approve","Deny"]}\n' ;;"#,
        );
        let hub = hub_with(omp, nowhere("agy"));
        let sid = hub
            .create_session(HarnessKind::Omp, &cwd, None)
            .await
            .unwrap();
        hub.prompt(&sid, "run them".into(), None, DeliveryMode::FollowUp)
            .await
            .unwrap();

        until("the card", || !hub.snapshot().permissions.is_empty()).await;
        let asked = hub.snapshot().permissions[0].clone();
        assert_eq!(
            (asked.session.as_str(), asked.title.as_str()),
            ("rpc-new-1", "Run the tests?")
        );
        let options: Vec<(&str, &str, &str)> = asked
            .options
            .iter()
            .map(|o| (o.option_id.as_str(), o.name.as_str(), o.kind.as_str()))
            .collect();
        assert_eq!(
            options,
            [("0", "Approve", "allow_once"), ("1", "Deny", "reject_once")]
        );
        assert_eq!(
            hub.resolve_permission(&sid, &asked.request_id, "2").await,
            Err("the agent did not offer that answer".to_owned())
        );
        hub.resolve_permission(&sid, &asked.request_id, "0")
            .await
            .unwrap();

        until("the answer", || {
            read(&log).contains("extension_ui_response")
        })
        .await;
        let logged = read(&log);
        let answer = logged
            .lines()
            .find(|line| line.contains("extension_ui_response"))
            .unwrap();
        assert!(
            answer.contains(r#""id":"ui-1""#) && answer.contains(r#""value":"Approve""#),
            "{answer}"
        );
        assert!(hub.snapshot().permissions.is_empty());
        hub.close_session(&sid).await.unwrap();
    }

    #[tokio::test]
    async fn the_page_is_shown_what_omp_printed_last_for_a_command() {
        let dir = tempfile::tempdir().unwrap();
        let (hub, sid, _log) = omp_session(
            dir.path(),
            r#"  *'"type":"prompt"'*)
    printf '{"type":"command_output","text":"Compacting…"}\n'
    reply "$id" prompt '{"agentInvoked":false}'
    printf '{"type":"command_output","text":"Nothing to compact"}\n' ;;"#,
            PROMPT_ACK_TIMEOUT,
        )
        .await;
        assert_eq!(hub.snapshot().sessions[0].command_output, None);

        hub.prompt(&sid, "/compact".into(), None, DeliveryMode::FollowUp)
            .await
            .unwrap();
        let last = CommandOutput {
            seq: 2,
            text: "Nothing to compact".into(),
        };
        until("the second output", || {
            hub.snapshot().sessions[0].command_output.as_ref() == Some(&last)
        })
        .await;
        let view = serde_json::to_value(&hub.snapshot().sessions[0]).unwrap();
        assert_eq!(
            view["commandOutput"],
            json!({ "seq": 2, "text": "Nothing to compact" })
        );
        hub.close_session(&sid).await.unwrap();
    }

    #[tokio::test]
    async fn the_commands_omp_lists_later_replace_those_it_started_with() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = WorkDir::parse(dir.path().to_str().unwrap()).unwrap();
        let log = dir.path().join("omp.log");
        let omp = omp_rpc(
            dir.path(),
            &log,
            "rpc-new-1",
            r#"  *'"type":"prompt"'*)
    reply "$id" prompt '{"agentInvoked":false}'
    printf '{"type":"available_commands_update","commands":[{"name":"handoff","description":"Hand the session on","input":{"hint":"[focus]"},"source":"builtin"}]}\n' ;;"#,
        );
        let hub = hub_with(omp, nowhere("agy"));
        let sid = hub
            .create_session(HarnessKind::Omp, &cwd, None)
            .await
            .unwrap();
        let names = || -> Vec<String> {
            hub.commands(&sid)
                .unwrap()
                .into_iter()
                .map(|c| c.name)
                .collect()
        };
        assert_eq!(names(), ["compact"]);

        // A command that finishes without a turn leaves the session idle.
        hub.prompt(&sid, "/reload-plugins".into(), None, DeliveryMode::FollowUp)
            .await
            .unwrap();
        assert!(!hub.snapshot().sessions[0].working);
        until("the new list", || names() == ["handoff"]).await;
        let handoff = &hub.commands(&sid).unwrap()[0];
        assert_eq!(
            (handoff.hint.as_deref(), handoff.source.as_str()),
            (Some("[focus]"), "builtin")
        );
        assert_eq!(hub.commands("not-hosted"), None);
        hub.close_session(&sid).await.unwrap();
    }

    #[tokio::test]
    async fn a_model_named_by_id_or_role_is_found_among_omps_models() {
        let dir = tempfile::tempdir().unwrap();
        let (hub, sid, log) = omp_session(
            dir.path(),
            r#"  *'"type":"get_available_models"'*) reply "$id" get_available_models '{"models":[{"provider":"openai","id":"gpt-9"},{"provider":"anthropic","id":"claude-x"},{"provider":"bedrock","id":"claude-x"}]}' ;;
  *'"type":"get_model_picker"'*) reply "$id" get_model_picker '{"rows":[{"role":"slow","provider":"anthropic","id":"claude-opus-5-5","name":"Claude Opus 5.5"}],"recent":0,"total":1}' ;;
  *'"type":"set_model"'*) reply "$id" set_model '{}' ;;"#,
            PROMPT_ACK_TIMEOUT,
        )
        .await;
        let set = |model: &str| Control::SetModel {
            model: model.to_owned(),
        };
        let switches = || -> Vec<String> {
            read(&log)
                .lines()
                .filter(|line| line.contains(r#""type":"set_model""#))
                .map(str::to_owned)
                .collect()
        };

        hub.control(&sid, &set("gpt-9"), None).await.unwrap();
        let by_id = &switches()[0];
        assert!(
            by_id.contains(r#""provider":"openai""#) && by_id.contains(r#""modelId":"gpt-9""#),
            "{by_id}"
        );
        hub.control(&sid, &set("@slow"), None).await.unwrap();
        let by_role = &switches()[1];
        assert!(
            by_role.contains(r#""provider":"anthropic""#)
                && by_role.contains(r#""modelId":"claude-opus-5-5""#)
                && by_role.contains(r#""role":"slow""#),
            "{by_role}"
        );
        let refused = |why: &str| Err(PromptError::Refused(why.to_owned()));
        let ambiguous = hub.control(&sid, &set("claude-x"), None).await;
        assert!(
            matches!(&ambiguous, Err(PromptError::Refused(why)) if why.contains("anthropic, bedrock")),
            "{ambiguous:?}"
        );
        assert_eq!(
            hub.control(&sid, &set("gpt-0"), None).await,
            refused("omp has no model gpt-0")
        );
        assert_eq!(
            hub.control(&sid, &set("@plan"), None).await,
            refused("omp has no model for the role plan")
        );
        assert_eq!(switches().len(), 2);
        hub.close_session(&sid).await.unwrap();
    }

    #[tokio::test]
    async fn resume_session_preserves_domain_error_and_falls_back_only_on_method_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = WorkDir::parse(dir.path().to_str().unwrap()).unwrap();
        let log = dir.path().join("rpc.log");

        // 1. Agent returns a domain error (-32000) from session/resume: must NOT call session/load.
        let domain_err_agy = write_script(
            dir.path(),
            "agy-domain-err",
            &format!(
                r#"#!/bin/sh
while IFS= read -r line; do
  printf '%s\n' "$line" >> '{}'
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
  *'"method":"initialize"'*) printf '{{"jsonrpc":"2.0","id":%s,"result":{{}}}}\n' "$id" ;;
  *'"method":"session/resume"'*) printf '{{"jsonrpc":"2.0","id":%s,"error":{{"code":-32000,"message":"corrupt transcript"}}}}\n' "$id" ;;
  *'"method":"session/load"'*) printf '{{"jsonrpc":"2.0","id":%s,"result":{{}}}}\n' "$id" ;;
  esac
done
"#,
                log.display()
            ),
        );
        let hub = hub_with(nowhere("omp"), domain_err_agy);
        let err = hub
            .resume_session(HarnessKind::Antigravity, "s1", &cwd)
            .await
            .unwrap_err();
        match err {
            ResumeError::Failed(msg) => assert_eq!(msg, "corrupt transcript"),
            other => panic!("expected Failed, got {other:?}"),
        }
        let logged = std::fs::read_to_string(&log).unwrap();
        assert!(
            !logged.contains("session/load"),
            "domain error must not trigger session/load fallback: {logged}"
        );

        // 2. Agent returns -32601 Method not found from session/resume: DOES fall back to session/load.
        let log2 = dir.path().join("rpc2.log");
        let unsupported_agy = write_script(
            dir.path(),
            "agy-method-not-found",
            &format!(
                r#"#!/bin/sh
while IFS= read -r line; do
  printf '%s\n' "$line" >> '{}'
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
  *'"method":"initialize"'*) printf '{{"jsonrpc":"2.0","id":%s,"result":{{}}}}\n' "$id" ;;
  *'"method":"session/resume"'*) printf '{{"jsonrpc":"2.0","id":%s,"error":{{"code":-32601,"message":"Method not found"}}}}\n' "$id" ;;
  *'"method":"session/load"'*) printf '{{"jsonrpc":"2.0","id":%s,"result":{{}}}}\n' "$id" ;;
  *'"method":"session/close"'*) printf '{{"jsonrpc":"2.0","id":%s,"result":{{}}}}\n' "$id"; exit 0 ;;
  esac
done
"#,
                log2.display()
            ),
        );
        let hub2 = hub_with(nowhere("omp"), unsupported_agy);
        let sid = hub2
            .resume_session(HarnessKind::Antigravity, "s2", &cwd)
            .await
            .unwrap();
        assert_eq!(sid, "agy:s2");
        let logged2 = std::fs::read_to_string(&log2).unwrap();
        assert!(logged2.contains("session/load"), "{logged2}");
        hub2.close_session("agy:s2").await.unwrap();
    }

    #[tokio::test]
    async fn close_session_kills_grandchild_ignoring_sigterm() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = WorkDir::parse(dir.path().to_str().unwrap()).unwrap();
        let grandchild_pid_file = dir.path().join("grandchild.pid");

        let agy = write_script(
            dir.path(),
            "agy-grandchild",
            &format!(
                r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
  *'"method":"initialize"'*) printf '{{"jsonrpc":"2.0","id":%s,"result":{{}}}}\n' "$id" ;;
  *'"method":"session/new"'*)
    /bin/sh -c 'trap "" TERM; echo $$ > "{}"; sleep 30' </dev/null >/dev/null 2>&1 &
    printf '{{"jsonrpc":"2.0","id":%s,"result":{{"sessionId":"gc-1"}}}}\n' "$id"
    ;;
  *'"method":"session/close"'*)
    printf '{{"jsonrpc":"2.0","id":%s,"result":{{}}}}\n' "$id"
    exit 0
    ;;
  esac
done
"#,
                grandchild_pid_file.display()
            ),
        );
        let hub = hub_with(nowhere("omp"), agy);
        let sid = hub
            .create_session(HarnessKind::Antigravity, &cwd, None)
            .await
            .unwrap();
        // Wait until the grandchild writes its pid.
        let mut gc_pid = None;
        for _ in 0..50 {
            if let Ok(raw) = std::fs::read_to_string(&grandchild_pid_file)
                && let Ok(n) = raw.trim().parse::<i32>()
            {
                gc_pid = Pid::from_raw(n);
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let gc_pid = gc_pid.expect("grandchild should have recorded its pid");
        assert!(
            rustix::process::test_kill_process(gc_pid).is_ok(),
            "grandchild should be alive before close_session"
        );

        hub.close_session(&sid).await.unwrap();
        // Give the kernel a brief moment to reap the SIGKILLed grandchild.
        let mut dead = false;
        for _ in 0..40 {
            if rustix::process::test_kill_process(gc_pid) == Err(Errno::SRCH) {
                dead = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert!(
            dead,
            "grandchild {} survived close_session SIGKILL escalation",
            gc_pid.as_raw_pid()
        );
    }
}

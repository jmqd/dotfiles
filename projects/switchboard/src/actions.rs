//! Daemon-authoritative control, curation and host actions, plus the loopback
//! client used by `switchboard dump`, `switchboard act` and `switchboard open`.

use std::fs;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use rustix::process::{Pid, test_kill_process};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;
use tokio::process::Command as AsyncCommand;

use crate::acp::DeliveryMode;
use crate::auth::{Ticket, Token};
use crate::engine::ProjectPhase;
use crate::harness::HarnessKind;
use crate::object::{KindHint, ObjectKey};
use crate::refs;
use crate::review::{MarkRequest, StatedPlan, Verdict};
use crate::run::run;
use crate::store::{
    SuggestionBucket, SuggestionKind, SuggestionStatus, TriageDisposition, WorkstreamStatus,
};
use crate::watch::{WatchRepeat, WatchStatus};

/// Target scope for programmatic cache invalidation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "scope", rename_all = "camelCase")]
pub enum CacheTarget {
    AllProjects,
    ProjectDashboard {
        #[serde(rename = "projectId", alias = "project_id")]
        project_id: String,
    },
    SessionSummary {
        #[serde(rename = "sessionId", alias = "session_id")]
        session_id: String,
    },
    AllSummaries,
}

const DAEMON_INFO: &str = "daemon.json";
const LOGIN_PAGE: &str = "login.html";
const MAX_URL_LEN: usize = 4096;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriageItemInput {
    pub key: String,
    #[serde(default, rename = "stateDigest", alias = "state_digest")]
    pub state_digest: String,
}

fn default_acp_harness() -> HarnessKind {
    HarnessKind::Omp
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum DaemonAction {
    /// Pins a GitHub PR/issue/commit, Slack thread, or `https://`/`slack://` URL to a session.
    PinObject {
        session: String,
        target: String,
        #[serde(default)]
        note: Option<String>,
    },
    /// Removes a pinned object (`object` may be the object id, canonical key, or URL).
    UnpinObject {
        session: String,
        object: String,
    },
    /// Mutes overlap warnings between two intentionally paired sessions.
    MuteOverlap {
        sessions: [String; 2],
    },
    UnmuteOverlap {
        sessions: [String; 2],
    },
    /// Records that `donor` was consolidated into `survivor`.
    MarkSuperseded {
        donor: String,
        survivor: String,
    },
    UnmarkSuperseded {
        donor: String,
    },
    /// Opens an allowlisted `https://` or `slack://` URL on the host.
    OpenUrl {
        url: String,
    },
    /// Opens a local file path in the configured editor (`emacsclient -n`).
    OpenEditor {
        path: String,
        #[serde(default)]
        line: Option<u32>,
    },
    /// Focuses the terminal a session runs in. Not built yet: the daemon
    /// refuses it.
    FocusTerminal {
        tty: String,
    },
    /// Sends a prompt or steering message to an open or ACP-resumable session.
    SessionPrompt {
        session: String,
        text: String,
        #[serde(default)]
        id: Option<String>,
        #[serde(default, rename = "deliverAs", alias = "deliver_as")]
        deliver_as: Option<DeliveryMode>,
    },
    /// Aborts the current turn of an open session.
    SessionAbort {
        session: String,
    },
    /// Spawns a fresh ACP-hosted session (`session/new`), optionally seeded with
    /// an existing workstream's context and assigned to that workstream.
    AcpSpawn {
        harness: HarnessKind,
        #[serde(default)]
        cwd: String,
        #[serde(default)]
        prompt: Option<String>,
        #[serde(default)]
        workstream: Option<String>,
    },
    /// Creates a sibling git worktree on `branch` and spawns an ACP session inside it.
    SpawnWorktreeSession {
        #[serde(default, rename = "sourceCwd", alias = "source_cwd")]
        source_cwd: String,
        branch: String,
        #[serde(default, rename = "worktreePath", alias = "worktree_path")]
        worktree_path: Option<String>,
        #[serde(default = "default_acp_harness")]
        harness: HarnessKind,
        #[serde(default)]
        prompt: Option<String>,
        #[serde(default)]
        workstream: Option<String>,
    },
    /// Resumes an existing session over ACP (`session/resume` / `session/load`).
    AcpResume {
        session: String,
        #[serde(default)]
        cwd: Option<String>,
    },
    /// Forks an existing session over ACP (`session/fork`).
    AcpFork {
        session: String,
        #[serde(default)]
        cwd: Option<String>,
        #[serde(default)]
        prompt: Option<String>,
    },
    /// Closes an ACP-hosted session (`session/close`).
    AcpClose {
        session: String,
    },
    /// Answers an interactive ACP `session/request_permission` prompt.
    ResolvePermission {
        session: String,
        #[serde(rename = "requestId", alias = "request_id")]
        request_id: String,
        #[serde(rename = "optionId", alias = "option_id")]
        option_id: String,
    },
    /// Records a verdict on one block of the review of `session`. A
    /// rejection or a comment is also sent on as a message to the one
    /// session that wrote the block's file, which need not be `session`,
    /// and to no one when that is not known. The message is named `id`,
    /// so that sending it again cannot say it twice.
    ReviewMark {
        session: String,
        #[serde(flatten)]
        mark: MarkRequest,
        /// The plan of the review the block was listed in; absent when it
        /// was the session's own commits, all of them.
        #[serde(default)]
        plan: Option<Box<StatedPlan>>,
        #[serde(default)]
        id: Option<String>,
        #[serde(default, rename = "deliverAs", alias = "deliver_as")]
        deliver_as: Option<DeliveryMode>,
    },
    /// Asks models to read the commits the review of `session` reads and
    /// pick the decisions in them that a human should judge. A change that
    /// was read is read `again` only when asked to.
    LeverageRead {
        session: String,
        /// The plan of the review; absent when it is the session's own
        /// commits, all of them.
        #[serde(default)]
        plan: Option<Box<StatedPlan>>,
        #[serde(default)]
        again: bool,
    },
    /// Keeps what the reviewer says of the flag at `flag` of the reading
    /// `reading`, which ended at `readAt`. A rejection or a comment is
    /// also sent on, as a message named `id`, to the one session that
    /// wrote the flagged file, and to no one when that is not known.
    LeverageAnswer {
        session: String,
        #[serde(default)]
        plan: Option<Box<StatedPlan>>,
        reading: String,
        #[serde(rename = "readAt")]
        read_at: i64,
        flag: usize,
        verdict: Verdict,
        #[serde(default)]
        note: Option<String>,
        #[serde(default)]
        id: Option<String>,
        #[serde(default, rename = "deliverAs", alias = "deliver_as")]
        deliver_as: Option<DeliveryMode>,
    },
    /// Creates or updates a durable top-level project.
    UpsertProject {
        #[serde(default)]
        id: Option<String>,
        name: String,
        #[serde(default)]
        hue: Option<String>,
    },
    DeleteProject {
        id: String,
    },
    /// Creates, promotes, or updates a durable workstream.
    UpsertWorkstream {
        #[serde(default)]
        id: Option<String>,
        #[serde(default)]
        name: Option<String>,
        #[serde(default, rename = "projectId", alias = "project_id")]
        project_id: Option<String>,
        #[serde(default)]
        status: Option<WorkstreamStatus>,
        #[serde(default)]
        summary: Option<String>,
        #[serde(default)]
        decisions: Option<String>,
    },
    DeleteWorkstream {
        id: String,
    },
    /// Assigns one or more sessions to a durable workstream (or clears with `None`).
    MoveSession {
        #[serde(default)]
        session: Option<String>,
        #[serde(default)]
        sessions: Vec<String>,
        #[serde(default, rename = "workstreamId", alias = "workstream_id")]
        workstream_id: Option<String>,
    },
    /// Marks one or more inbox/triage items `seen` or `snoozed` (or clears when `None`).
    TriageMark {
        items: Vec<TriageItemInput>,
        #[serde(default)]
        disposition: Option<TriageDisposition>,
    },
    /// Compiles and schedules an agent-native free-flow event watch.
    CreateWatch {
        #[serde(default)]
        id: Option<String>,
        session: String,
        text: String,
        #[serde(default)]
        repeat: Option<WatchRepeat>,
        #[serde(default, rename = "evaluateNow", alias = "evaluate_now")]
        evaluate_now: bool,
    },
    /// Pauses, resumes, edits, or forces evaluation of an existing watch.
    UpdateWatch {
        id: String,
        #[serde(default)]
        status: Option<WatchStatus>,
        #[serde(default)]
        repeat: Option<WatchRepeat>,
        #[serde(default)]
        text: Option<String>,
        #[serde(default, rename = "evaluateNow", alias = "evaluate_now")]
        evaluate_now: bool,
    },
    DeleteWatch {
        id: String,
    },
    /// Runs an out-of-band graph-aware prompt transform pipeline on `draft`.
    TransformPrompt {
        #[serde(default)]
        session: Option<String>,
        draft: String,
        #[serde(default)]
        pipeline: Option<String>,
        #[serde(default)]
        steps: Vec<String>,
    },
    /// Sends a prompt (expanding `@`-entity mentions) to multiple marked sessions.
    BatchPrompt {
        sessions: Vec<String>,
        text: String,
        #[serde(default, rename = "deliverAs", alias = "deliver_as")]
        deliver_as: Option<DeliveryMode>,
    },
    /// Closes multiple ACP-hosted sessions in one batch action.
    BatchCloseAcp {
        sessions: Vec<String>,
    },
    /// Creates a manual bidirectional link between any two graph nodes (or a
    /// node URI and a GitHub/Slack/https target that will be resolved into an object).
    LinkNodes {
        a: String,
        b: String,
        #[serde(default)]
        note: Option<String>,
    },
    /// Removes a manual bidirectional link between two graph nodes.
    UnlinkNodes {
        a: String,
        b: String,
    },
    /// Sets or patches durable overrides on a Switchboard entity URI
    /// (`session:*`, `project:*`, `object:*`, `workstream:*`).
    SetEntityOverride {
        uri: String,
        #[serde(default)]
        title: Option<String>,
        #[serde(default, rename = "clearTitle", alias = "clear_title")]
        clear_title: bool,
        #[serde(default)]
        topic: Option<String>,
        #[serde(default, rename = "clearTopic", alias = "clear_topic")]
        clear_topic: bool,
        #[serde(default, rename = "shortSummary", alias = "short_summary")]
        short_summary: Option<String>,
        #[serde(default, rename = "clearShortSummary", alias = "clear_short_summary")]
        clear_short_summary: bool,
        #[serde(default)]
        summary: Option<String>,
        #[serde(default, rename = "clearSummary", alias = "clear_summary")]
        clear_summary: bool,
        #[serde(default)]
        phase: Option<ProjectPhase>,
        #[serde(default, rename = "clearPhase", alias = "clear_phase")]
        clear_phase: bool,
        #[serde(default, rename = "phaseReason", alias = "phase_reason")]
        phase_reason: Option<String>,
        #[serde(default, rename = "clearPhaseReason", alias = "clear_phase_reason")]
        clear_phase_reason: bool,
        #[serde(default, rename = "nextStep", alias = "next_step")]
        next_step: Option<String>,
        #[serde(default, rename = "clearNextStep", alias = "clear_next_step")]
        clear_next_step: bool,
        #[serde(default)]
        hue: Option<String>,
        #[serde(default, rename = "clearHue", alias = "clear_hue")]
        clear_hue: bool,
        #[serde(default)]
        note: Option<String>,
        #[serde(default, rename = "clearNote", alias = "clear_note")]
        clear_note: bool,
        #[serde(default)]
        source: Option<String>,
    },
    /// Clears all overrides on a Switchboard entity URI.
    ClearEntityOverride {
        uri: String,
    },
    /// Updates or patches a project's dashboard brief (`overview`,
    /// `nextAction`, `statusPoints`, `risksOrMissed`).
    UpdateProjectDashboard {
        #[serde(rename = "projectId", alias = "project_id")]
        project_id: String,
        #[serde(default)]
        overview: Option<String>,
        #[serde(default, rename = "clearOverview", alias = "clear_overview")]
        clear_overview: bool,
        #[serde(default, rename = "nextAction", alias = "next_action")]
        next_action: Option<String>,
        #[serde(default, rename = "clearNextAction", alias = "clear_next_action")]
        clear_next_action: bool,
        #[serde(default, rename = "statusPoints", alias = "status_points")]
        status_points: Option<Vec<String>>,
        #[serde(default, rename = "clearStatusPoints", alias = "clear_status_points")]
        clear_status_points: bool,
        #[serde(default, rename = "risksOrMissed", alias = "risks_or_missed")]
        risks_or_missed: Option<Vec<String>>,
        #[serde(
            default,
            rename = "clearRisksOrMissed",
            alias = "clear_risks_or_missed"
        )]
        clear_risks_or_missed: bool,
        #[serde(default)]
        source: Option<String>,
    },
    /// Clears all brief and diagram overrides for a project dashboard.
    ClearProjectDashboardOverride {
        #[serde(rename = "projectId", alias = "project_id")]
        project_id: String,
    },
    /// Adds or replaces a validated interactive diagram on a project dashboard.
    UpsertProjectDiagram {
        #[serde(rename = "projectId", alias = "project_id")]
        project_id: String,
        #[serde(default)]
        index: Option<usize>,
        #[serde(default, rename = "matchTitle", alias = "match_title")]
        match_title: Option<String>,
        diagram: Value,
        #[serde(default)]
        source: Option<String>,
    },
    /// Deletes a diagram by index or title from a project dashboard.
    DeleteProjectDiagram {
        #[serde(rename = "projectId", alias = "project_id")]
        project_id: String,
        #[serde(default)]
        index: Option<usize>,
        #[serde(default)]
        title: Option<String>,
    },
    /// Invalidates cached summaries, project compilation, or project
    /// dashboards.
    InvalidateCache {
        target: CacheTarget,
    },
    /// Creates a durable Switchboard suggestion/recommendation, optionally
    /// carrying an executable `DaemonAction`.
    CreateSuggestion {
        #[serde(default)]
        id: Option<String>,
        #[serde(default, rename = "targetUri", alias = "target_uri")]
        target_uri: Option<String>,
        #[serde(default)]
        bucket: Option<SuggestionBucket>,
        #[serde(default)]
        kind: Option<SuggestionKind>,
        title: String,
        #[serde(default)]
        detail: Option<String>,
        #[serde(default)]
        action: Option<Value>,
        #[serde(default, rename = "actionLabel", alias = "action_label")]
        action_label: Option<String>,
        #[serde(default)]
        source: Option<String>,
    },
    /// Updates an existing suggestion (status, wording, bucket, or action).
    UpdateSuggestion {
        id: String,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        detail: Option<String>,
        #[serde(default)]
        bucket: Option<SuggestionBucket>,
        #[serde(default)]
        kind: Option<SuggestionKind>,
        #[serde(default)]
        status: Option<SuggestionStatus>,
        #[serde(default)]
        action: Option<Value>,
        #[serde(default, rename = "clearAction", alias = "clear_action")]
        clear_action: bool,
        #[serde(default, rename = "actionLabel", alias = "action_label")]
        action_label: Option<String>,
    },
    /// Permanently deletes a suggestion by id.
    DeleteSuggestion {
        id: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionResponse {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub superseded_session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub object_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Strictly allowlists `https://` and `slack://` external URLs with a non-empty
/// host/target and no whitespace or control characters.
pub fn is_allowed_external_url(url: &str) -> bool {
    if url.is_empty() || url.len() > MAX_URL_LEN {
        return false;
    }
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("slack://"));
    let Some(rest) = rest else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    !authority.is_empty() && !authority.starts_with('-')
}

/// Parses a user-supplied target (`https://github.com/...`, `owner/repo#12`,
/// Slack permalink, or `https://`/`slack://` link) into an [`ObjectKey`].
pub fn parse_pin_target(raw: &str) -> Result<(ObjectKey, Option<KindHint>), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("target cannot be empty".into());
    }
    if let Some(found) = refs::find(trimmed).into_iter().next() {
        return Ok((found.key, found.hint));
    }
    if let Some((repo, num_str)) = trimmed.split_once('#')
        && let Some((owner, name)) = repo.split_once('/')
        && !owner.is_empty()
        && !name.is_empty()
        && !name.contains('/')
        && owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
        && let Ok(number) = num_str.parse::<u64>()
        && number > 0
        && number <= i32::MAX as u64
    {
        return Ok((
            ObjectKey::GitHub {
                repo: repo.to_ascii_lowercase(),
                number,
            },
            None,
        ));
    }
    if is_allowed_external_url(trimmed) {
        return Ok((
            ObjectKey::Link {
                url: trimmed.to_owned(),
            },
            None,
        ));
    }
    Err("expected a GitHub reference, https:// URL, or slack:// URL".into())
}

/// Opens an allowlisted URL via the configured host opener (`/usr/bin/open` or
/// `xdg-open`). Waits briefly for immediate failures (missing binary, bad exit)
/// while detaching cleanly if the opener stays alive hosting a browser window.
pub async fn open_external_url(open_bin: &Path, url: &str) -> Result<(), String> {
    let trimmed = url.trim();
    if !is_allowed_external_url(trimmed) {
        return Err("only https:// and slack:// URLs may be opened".into());
    }

    let mut cmd = AsyncCommand::new(open_bin);
    cmd.arg(trimmed)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .process_group(0);
    let mut child = cmd
        .spawn()
        .map_err(|err| format!("cannot start {}: {err}", open_bin.display()))?;
    let stderr_task = child.stderr.take().map(|mut pipe| {
        tokio::spawn(async move {
            let mut kept = Vec::new();
            drop((&mut pipe).take(64 * 1024).read_to_end(&mut kept).await);
            drop(tokio::io::copy(&mut pipe, &mut tokio::io::sink()).await);
            String::from_utf8_lossy(&kept).into_owned()
        })
    });

    match tokio::time::timeout(Duration::from_secs(2), child.wait()).await {
        Ok(Ok(status)) => {
            if status.success() {
                Ok(())
            } else {
                let stderr = match stderr_task {
                    Some(task) => tokio::time::timeout(Duration::from_millis(200), task)
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .unwrap_or_default(),
                    None => String::new(),
                };

                Err(program_failed(open_bin, &stderr))
            }
        }
        Ok(Err(err)) => Err(format!("{} failed: {err}", open_bin.display())),
        Err(_) => {
            // Opener stayed alive (e.g. `xdg-open` launching a foreground
            // browser); detach and reap it in the background so it does not
            // become a zombie or fail the request with a 502.
            tokio::spawn(async move {
                drop(child.wait().await);
            });

            Ok(())
        }
    }
}

/// Why a host program failed, as the page shows it: the program's name,
/// not the full store path, and what it said only when it said anything.
fn program_failed(program: &Path, stderr: &str) -> String {
    let name = program.file_name().map_or_else(
        || program.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    match stderr.trim() {
        "" => format!("{name} failed"),
        why => format!("{name} failed: {why}"),
    }
}

/// `path` as the editor may be given it: the absolute path of a file on
/// this machine.
pub fn editor_path(path: &str) -> Result<&str, String> {
    let path = path.trim();
    let parsed = Path::new(path);
    let local = parsed.is_absolute()
        && !path.chars().any(char::is_control)
        // Emacs's `substitute-in-file-name` resets `//` to `/` and `/~` to
        // `$HOME`, and `expand-file-name` collapses `..` (e.g.
        // `/foo/../ssh:host:/etc/passwd`), any of which would bypass the
        // leading-TRAMP check.
        && !path.contains("//")
        && !path.contains("/~")
        && !path.split('/').any(|seg| seg == "." || seg == "..")
        && parsed
            .components()
            .all(|c| matches!(c, Component::RootDir | Component::Normal(_)))
        // Emacs reads a first part with a colon in it, as in
        // `/ssh:host:/etc/passwd`, as a file on another machine, and
        // connects to that machine.
        && !path[1..]
            .split('/')
            .next()
            .is_some_and(|first| first.contains(':'));
    if local {
        Ok(path)
    } else {
        Err("editor path must be the absolute path of a local file".into())
    }
}

/// Opens a local absolute file path in `emacsclient -n`.
pub async fn open_editor(editor_bin: &Path, path: &str, line: Option<u32>) -> Result<(), String> {
    let trimmed = editor_path(path)?;
    let mut owned = vec!["-n".to_owned()];
    if let Some(line) = line.filter(|l| *l > 0) {
        owned.push(format!("+{line}"));
    }
    owned.push("--".to_owned());
    owned.push(trimmed.to_owned());
    let args: Vec<&str> = owned.iter().map(String::as_str).collect();
    let output = run(editor_bin, &args, None, None, Duration::from_secs(10)).await?;
    if !output.success {
        return Err(program_failed(editor_bin, &output.stderr));
    }
    Ok(())
}

/// Default OS URL opener executable.
pub fn default_open_bin() -> &'static str {
    if cfg!(target_os = "macos") {
        "/usr/bin/open"
    } else {
        "xdg-open"
    }
}

/// Writes a page only the user can read that sends a browser on to
/// `address`, and returns the page's path. `switchboard open` starts a
/// browser with this file where it would have given the address: the
/// arguments of a process can be read by every user of the machine for as
/// long as it runs, and the address signs a browser in.
///
/// The address is the ticket's own, built from the program's host name, a
/// port and hex digits: nothing a caller passes can end the string or the
/// script.
pub fn write_login_page(
    state_dir: &Path,
    ticket: &Ticket,
    host_name: &'static str,
    port: u16,
) -> io::Result<PathBuf> {
    let path = state_dir.join(LOGIN_PAGE);
    let fresh = state_dir.join(format!("{LOGIN_PAGE}.{}", std::process::id()));
    let body = format!(
        "<!doctype html>\n<meta charset=\"utf-8\">\n<title>Switchboard</title>\n\
         <script>location.replace(\"{}\")</script>\n",
        ticket.address(host_name, port)
    );
    drop(fs::remove_file(&fresh));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&fresh)?;
    file.write_all(body.as_bytes())?;
    drop(file);
    // Renamed into place, so a browser never reads half a page.
    fs::rename(&fresh, &path)?;
    // Absolute, as a `file:` address needs; the state directory may have
    // been given relative to where the command ran.
    fs::canonicalize(path)
}

/// Removes the sign-in page once a browser has signed in with it.
pub fn remove_login_page(state_dir: &Path) {
    drop(fs::remove_file(state_dir.join(LOGIN_PAGE)));
}

/// `path` as a `file:` address.
pub fn file_url(path: &Path) -> String {
    let mut url = String::from("file://");
    for &byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'.' | b'_' | b'~') {
            url.push(char::from(byte));
        } else {
            url.push_str(&format!("%{byte:02X}"));
        }
    }
    url
}

#[derive(Serialize, Deserialize)]
struct DaemonInfo {
    port: u16,
    #[serde(default)]
    pid: Option<u32>,
}

pub fn write_daemon_info(state_dir: &Path, port: u16) -> std::io::Result<()> {
    let path = state_dir.join(DAEMON_INFO);
    let pid = std::process::id();
    let body = serde_json::to_string(&DaemonInfo {
        port,
        pid: Some(pid),
    })
    .unwrap_or_default();
    let tmp = state_dir.join(format!("{DAEMON_INFO}.{pid}"));
    drop(fs::remove_file(&tmp));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    file.write_all(body.as_bytes())?;
    drop(file);
    fs::rename(&tmp, &path)?;
    Ok(())
}

pub fn remove_daemon_info(state_dir: &Path) {
    drop(fs::remove_file(state_dir.join(DAEMON_INFO)));
}

/// Calls kill(2) directly: NixOS has no `/bin/kill` to spawn.
/// Another user's process (`EPERM`) cannot be this user's daemon.
fn pid_is_alive(pid: u32) -> bool {
    let Some(pid) = i32::try_from(pid).ok().and_then(Pid::from_raw) else {
        return false;
    };

    test_kill_process(pid).is_ok()
}

pub fn daemon_port(state_dir: &Path) -> Option<u16> {
    let raw = fs::read_to_string(state_dir.join(DAEMON_INFO)).ok()?;
    let info = serde_json::from_str::<DaemonInfo>(&raw).ok()?;
    if let Some(pid) = info.pid
        && !pid_is_alive(pid)
    {
        return None;
    }
    Some(info.port)
}

pub struct LoopbackReply {
    pub status: u16,
    pub body: String,
}

/// Read timeout for loopback requests to the local daemon. Set above the
/// daemon's longest LLM/ACP request waits (75-120s) so slow operations do not
/// time out prematurely on the CLI side.
const DAEMON_READ_TIMEOUT: Duration = Duration::from_secs(150);

/// Sends an authenticated HTTP/1.1 request to the running loopback daemon.
/// Returns `Ok(None)` if no daemon is listening on the recorded port.
pub fn daemon_request(
    state_dir: &Path,
    host_name: &str,
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> Result<Option<LoopbackReply>, String> {
    let Some(port) = daemon_port(state_dir) else {
        return Ok(None);
    };
    let token = Token::load_or_create(state_dir)
        .map_err(|err| format!("cannot read sign-in token: {err}"))?;
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_secs(2)) else {
        return Ok(None);
    };
    stream
        .set_read_timeout(Some(DAEMON_READ_TIMEOUT))
        .map_err(|e| e.to_string())?;
    let payload = body.map(Value::to_string).unwrap_or_default();
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\n\
         Host: {host_name}:{port}\r\n\
         Origin: http://{host_name}:{port}\r\n\
         Authorization: Bearer {}\r\n\
         Connection: close\r\n",
        token.as_str()
    );
    if body.is_some() {
        req.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            payload.len()
        ));
    }
    req.push_str("\r\n");
    req.push_str(&payload);
    stream
        .write_all(req.as_bytes())
        .map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).map_err(|err| {
        if matches!(
            err.kind(),
            std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
        ) {
            format!(
                "daemon did not reply within {}s; the action may still have been applied",
                DAEMON_READ_TIMEOUT.as_secs()
            )
        } else {
            err.to_string()
        }
    })?;
    let Some(split) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        return Err("malformed HTTP response from daemon".into());
    };
    let head = String::from_utf8_lossy(&raw[..split]);
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or("missing HTTP status from daemon")?;
    let body = decode_http_body(&head, &raw[split + 4..])?;
    Ok(Some(LoopbackReply { status, body }))
}

fn decode_http_body(head: &str, raw_body: &[u8]) -> Result<String, String> {
    let is_chunked = head.lines().any(|line| {
        line.split_once(':').is_some_and(|(k, v)| {
            k.trim().eq_ignore_ascii_case("transfer-encoding")
                && v.to_ascii_lowercase().contains("chunked")
        })
    });
    if !is_chunked {
        return String::from_utf8(raw_body.to_vec()).map_err(|e| e.to_string());
    }
    let mut out = Vec::new();
    let mut pos = 0;
    let mut terminated = false;

    while pos < raw_body.len() {
        let Some(rel_end) = raw_body[pos..].windows(2).position(|w| w == b"\r\n") else {
            return Err("truncated chunked response".into());
        };
        let len_str = String::from_utf8_lossy(&raw_body[pos..pos + rel_end]);
        let hex_part = len_str.split(';').next().unwrap_or_default().trim();
        let size = usize::from_str_radix(hex_part, 16)
            .map_err(|_| format!("invalid chunk size {hex_part:?}"))?;
        pos += rel_end + 2;
        if size == 0 {
            terminated = true;
            break;
        }

        let Some(end) = pos.checked_add(size) else {
            return Err("truncated chunked response".into());
        };

        let Some(next) = end.checked_add(2) else {
            return Err("truncated chunked response".into());
        };

        if next > raw_body.len() || &raw_body[end..next] != b"\r\n" {
            return Err("truncated chunked response".into());
        }

        out.extend_from_slice(&raw_body[pos..end]);
        pos = next;
    }

    if !terminated {
        return Err("truncated chunked response".into());
    }
    String::from_utf8(out).map_err(|e| e.to_string())
}

pub fn error_message(reply: &LoopbackReply) -> String {
    serde_json::from_str::<Value>(&reply.body)
        .ok()
        .and_then(|v| v.get("error").and_then(Value::as_str).map(str::to_owned))
        .unwrap_or_else(|| format!("daemon returned status {}", reply.status))
}

pub fn ok_response(object_id: Option<String>, detail: Option<String>) -> Value {
    serde_json::to_value(ActionResponse {
        ok: true,
        session_id: None,
        superseded_session_id: None,
        object_id,
        detail,
    })
    .unwrap_or_else(|_| json!({ "ok": true }))
}

pub fn ok_session_response(session_id: String, detail: Option<String>) -> Value {
    serde_json::to_value(ActionResponse {
        ok: true,
        session_id: Some(session_id),
        superseded_session_id: None,
        object_id: None,
        detail,
    })
    .unwrap_or_else(|_| json!({ "ok": true }))
}

pub fn ok_superseded_response(session_id: String, superseded: String) -> Value {
    serde_json::to_value(ActionResponse {
        ok: true,
        session_id: Some(session_id),
        superseded_session_id: Some(superseded),
        object_id: None,
        detail: Some("forked".into()),
    })
    .unwrap_or_else(|_| json!({ "ok": true }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_allowlist_permits_only_https_and_slack_schemes() {
        assert!(is_allowed_external_url(
            "https://github.com/acme/widgets/pull/42"
        ));
        assert!(is_allowed_external_url(
            "slack://channel?team=T1&id=C1&message=1773312120.000200"
        ));
        for bad in [
            "",
            "http://github.com/acme/widgets/pull/42",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,hi",
            "https://",
            "https://-bad-flag",
            "https://github.com/acme/widgets\n--args",
            "--args",
        ] {
            assert!(!is_allowed_external_url(bad), "{bad:?}");
        }
    }

    #[test]
    fn parse_pin_target_recognizes_github_shorthand_urls_and_external_links() {
        let (key, hint) = parse_pin_target("https://github.com/Acme/Widgets/pull/12").expect("pr");
        assert_eq!(
            (key, hint),
            (
                ObjectKey::GitHub {
                    repo: "acme/widgets".into(),
                    number: 12
                },
                Some(KindHint::PullRequest)
            )
        );
        let (key2, _) = parse_pin_target("Acme/Widgets#19").expect("shorthand");
        assert_eq!(
            key2,
            ObjectKey::GitHub {
                repo: "acme/widgets".into(),
                number: 19
            }
        );
        let (key3, _) = parse_pin_target("https://linear.app/acme/issue/ENG-42").expect("link");
        assert_eq!(
            key3,
            ObjectKey::Link {
                url: "https://linear.app/acme/issue/ENG-42".into()
            }
        );
        assert!(parse_pin_target("file:///etc/hosts").is_err());
    }

    #[test]
    fn chunked_http_bodies_decode_cleanly() {
        let head = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked";
        let raw = b"5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
        assert_eq!(decode_http_body(head, raw).expect("decode"), "hello world");
        assert!(decode_http_body(head, b"5\r\nhello\r\n").is_err());
        assert!(decode_http_body(head, b"5\r\nhelloXX").is_err());
    }

    #[test]
    fn a_path_with_spaces_and_accents_makes_a_valid_file_address() {
        assert_eq!(
            file_url(Path::new("/Users/a b/état/login.html")),
            "file:///Users/a%20b/%C3%A9tat/login.html"
        );
    }

    #[test]
    fn the_editor_is_given_only_local_absolute_paths() {
        assert_eq!(editor_path(" /src/app/main.rs "), Ok("/src/app/main.rs"));
        // Dot-segment traversal could collapse into a leading TRAMP prefix.
        assert!(editor_path("/foo/../ssh:host:/etc/passwd").is_err());
        assert!(editor_path("/src/./main.rs").is_err());
        // A colon further in is part of an ordinary file name.
        assert_eq!(
            editor_path("/src/notes/10:30.md"),
            Ok("/src/notes/10:30.md")
        );
        for refused in [
            "",
            "main.rs",
            "-e",
            "/src/a\nb",
            "/ssh:host.example:/etc/passwd",
            "/sudo::/etc/shadow",
            "/scp:me@host#2222:x",
            "//ssh:host.example:/etc/passwd",
            "/src//ssh:host.example:/etc/passwd",
            "/src/~root/.ssh/id_rsa",
        ] {
            assert!(editor_path(refused).is_err(), "{refused:?}");
        }
    }
}

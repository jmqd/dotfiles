//! Agent Client Protocol (ACP v1, JSON-RPC 2.0 over stdio) session driver.
//!
//! Spawns per-session or per-harness ACP subprocesses (`omp acp`, `agy acp`,
//! `gemini --acp`, `claude-code-acp`) to create, resume, fork, prompt, steer,
//! cancel, and answer interactive tool-permission requests from Switchboard.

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
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::{Notify, broadcast, mpsc, oneshot, watch};

use crate::discover;
use crate::harness::HarnessKind;
use crate::links::Partial;

const INIT_TIMEOUT: Duration = Duration::from_secs(15);
const SESSION_RPC_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_PARTIAL_CHARS: usize = 8_000;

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
    /// Stable Unix-ms timestamp when this ACP session was registered, used as
    /// the fallback `modified` time until its transcript flushes to disk.
    #[serde(default)]
    pub created_at: u64,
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

impl AcpBinaries {
    fn command_for(
        &self,
        harness: HarnessKind,
    ) -> Result<(&Path, &'static [&'static str]), String> {
        match harness {
            HarnessKind::Omp => Ok((&self.omp, &["acp"])),
            HarnessKind::Antigravity => Ok((&self.agy, &["acp"])),
            HarnessKind::Gemini => Ok((&self.gemini, &["--acp"])),
            HarnessKind::Claude => Ok((&self.claude_acp, &[])),
            HarnessKind::Pi | HarnessKind::Codex => {
                Err(format!("{harness:?} does not expose an ACP server"))
            }
        }
    }

    fn startable(&self) -> Vec<Startable> {
        OFFERED
            .into_iter()
            .filter_map(|harness| {
                let (program, args) = self.command_for(harness).ok()?;
                let mut command = program.display().to_string();
                for arg in args {
                    command.push(' ');
                    command.push_str(arg);
                }
                Some(Startable {
                    harness,
                    program: command,
                    missing: absent(program),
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
    created_at: u64,
    /// A `session/prompt` is out, or about to be sent.
    working: bool,
    /// Messages sent during a turn to an agent that takes none there, in
    /// the order sent. Each becomes a turn when the one before it ends.
    waiting: VecDeque<String>,
    partial: String,
    supports_steering: bool,
    taken_prompts: Vec<String>,
    peer: Arc<RpcPeer>,
}

struct PendingPermission {
    view: PermissionView,
    rpc_id: Value,
    peer: Arc<RpcPeer>,
}

#[derive(Debug)]
struct RpcError {
    /// JSON-RPC error code when the agent returned a structured error response;
    /// `None` for transport failures (closed stdin, exited process, timeout).
    code: Option<i64>,
    message: String,
}

impl RpcError {
    fn transport(message: impl Into<String>) -> Self {
        Self {
            code: None,
            message: message.into(),
        }
    }

    fn is_method_unsupported(&self) -> bool {
        if self.code == Some(-32601) {
            return true;
        }
        if self.code.is_some() {
            let lower = self.message.to_ascii_lowercase();
            return lower.contains("method not found")
                || lower.contains("not supported")
                || lower.contains("unsupported method")
                || lower.contains("unknown method");
        }
        false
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
    tx: mpsc::Sender<String>,
    pending: Mutex<HashMap<u64, oneshot::Sender<Result<Value, RpcError>>>>,
    next_id: Mutex<u64>,
    child: Mutex<ManagedChild>,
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

impl RpcPeer {
    async fn request_rpc(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, RpcError> {
        let (id, rx) = {
            let mut next = self.next_id.lock().unwrap_or_else(|e| e.into_inner());
            *next += 1;
            let id = *next;
            let (tx, rx) = oneshot::channel();
            self.pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(id, tx);
            (id, rx)
        };
        let msg = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        if self.tx.send(msg.to_string()).await.is_err() {
            self.pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
            return Err(RpcError::transport("ACP process closed its input"));
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(RpcError::transport("ACP process exited before answering")),
            Err(_) => {
                self.pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&id);
                Err(RpcError::transport(format!("ACP {method} timed out")))
            }
        }
    }

    async fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        self.request_rpc(method, params, timeout)
            .await
            .map_err(|err| err.message)
    }

    async fn notify(&self, method: &str, params: Value) -> Result<(), String> {
        let msg = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        });
        self.tx
            .send(msg.to_string())
            .await
            .map_err(|_| "ACP process closed its input".to_owned())
    }

    async fn respond(&self, id: Value, result: Value) -> Result<(), String> {
        let msg = json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": result,
        });
        self.tx
            .send(msg.to_string())
            .await
            .map_err(|_| "ACP process closed its input".to_owned())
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
            && signal_pgrp(&mut mc.child, pgid, Signal::TERM, &mut leader_gone)
                == SignalState::Signaled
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
        Arc::new(AcpHub {
            bins,
            state: Mutex::default(),
            views: watch::Sender::new(Arc::default()),
            partials: broadcast::Sender::new(64),
            changed: Notify::new(),
            resumed: Notify::new(),
            forked: Notify::new(),
        })
    }

    /// Validates that `harness` exposes an ACP server and its binary is
    /// executable before performing side effects such as creating a worktree.
    pub fn check_startable(&self, harness: HarnessKind) -> Result<(), String> {
        let (program, _) = self.bins.command_for(harness)?;
        if let Some(why) = absent(program) {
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
    pub async fn shutdown_all(&self) {
        let sessions: Vec<String> = self.lock().sessions.keys().cloned().collect();
        for sid in sessions {
            drop(self.close_session(&sid).await);
        }
    }

    /// The harnesses a session can be started on, in the order they are
    /// offered, each with whether its agent is there to start.
    pub fn startable(&self) -> Vec<Startable> {
        self.bins.startable()
    }

    /// Spawns a fresh ACP session (`session/new`) and optionally sends its initial prompt.
    pub async fn create_session(
        self: &Arc<Self>,
        harness: HarnessKind,
        cwd: &WorkDir,
        initial_prompt: Option<(String, Option<String>)>,
    ) -> Result<String, String> {
        let (starting, caps) = self.spawn_peer(harness, cwd).await?;
        let reply = starting
            .peer
            .request(
                "session/new",
                json!({ "cwd": cwd.as_str(), "mcpServers": [] }),
                SESSION_RPC_TIMEOUT,
            )
            .await?;
        let raw_id = reply
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or("ACP session/new returned no sessionId")?
            .to_owned();
        let full_id = harness.format_id(&raw_id);
        if !self.register(
            full_id.clone(),
            raw_id,
            harness,
            cwd.as_str().to_owned(),
            caps,
            starting,
        ) {
            return Err(format!(
                "the agent's new session {full_id} is hosted already"
            ));
        }
        if let Some((text, prompt_id)) = initial_prompt {
            self.prompt(&full_id, text, prompt_id, DeliveryMode::FollowUp)
                .await?;
        }
        Ok(full_id)
    }

    /// Resumes an existing session over ACP (`session/resume`, falling back to `session/load`).
    pub async fn resume_session(
        self: &Arc<Self>,
        harness: HarnessKind,
        session_id: &str,
        cwd: &WorkDir,
    ) -> Result<String, ResumeError> {
        let full_id = harness.format_id(harness.raw_id(session_id));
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
        // Only omp says who holds a session.
        if harness == HarnessKind::Omp {
            let held = discover::held_leases(&self.bins.omp, &[raw_id.as_str()])
                .await
                .map_err(ResumeError::Failed)?;
            if held.contains(&raw_id) {
                return Err(ResumeError::HeldElsewhere);
            }
        }
        let (starting, caps) = self
            .spawn_peer(harness, cwd)
            .await
            .map_err(ResumeError::Failed)?;
        let params = json!({
            "sessionId": raw_id,
            "cwd": cwd.as_str(),
            "mcpServers": [],
        });
        if let Err(err) = starting
            .peer
            .request_rpc("session/resume", params.clone(), SESSION_RPC_TIMEOUT)
            .await
        {
            if !err.is_method_unsupported() {
                return Err(ResumeError::Failed(err.message));
            }
            starting
                .peer
                .request("session/load", params, SESSION_RPC_TIMEOUT)
                .await
                .map_err(ResumeError::Failed)?;
        }
        // Nothing else hosts it by now: resumes of one session take turns,
        // and only a resume hosts a session under the id it already had.
        self.register(
            full_id.clone(),
            raw_id,
            harness,
            cwd.as_str().to_owned(),
            caps,
            starting,
        );
        Ok(full_id)
    }

    /// Forks an existing session into a new ACP-hosted session (`session/fork`),
    /// and optionally sends an initial prompt on the fork.
    pub async fn fork_session(
        self: &Arc<Self>,
        harness: HarnessKind,
        source_session_id: &str,
        cwd: &WorkDir,
        initial_prompt: Option<String>,
    ) -> Result<String, String> {
        let raw_source = harness.raw_id(source_session_id).to_owned();
        let (starting, caps) = self.spawn_peer(harness, cwd).await?;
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
        let full_id = harness.format_id(&new_raw);
        if !self.register(
            full_id.clone(),
            new_raw,
            harness,
            cwd.as_str().to_owned(),
            caps,
            starting,
        ) {
            return Err(format!("the agent's fork {full_id} is hosted already"));
        }
        if let Some(text) = initial_prompt
            && !text.trim().is_empty()
        {
            self.prompt(&full_id, text, None, DeliveryMode::FollowUp)
                .await?;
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

    /// Sends a message to an ACP-hosted session. A session takes one prompt
    /// at a time: a second one for a session in a turn is refused by some
    /// agents and makes omp cancel the turn. So a message sent during a turn
    /// goes to an agent that takes messages there, and otherwise waits here
    /// for the turn to end.
    pub async fn prompt(
        self: &Arc<Self>,
        session_id: &str,
        text: String,
        prompt_id: Option<String>,
        delivery: DeliveryMode,
    ) -> Result<(), String> {
        let (peer, raw_id) = {
            let mut state = self.lock();
            let hosted = state
                .sessions
                .get_mut(session_id)
                .ok_or("session is not hosted over ACP")?;
            if let Some(pid) = &prompt_id {
                if hosted.taken_prompts.contains(pid) {
                    return Ok(());
                }
                hosted.taken_prompts.push(pid.clone());
                if hosted.taken_prompts.len() > 64 {
                    hosted.taken_prompts.remove(0);
                }
            }
            if !(hosted.working && hosted.supports_steering) {
                self.prompt_or_queue(&mut state, session_id, text);
                return Ok(());
            }
            (Arc::clone(&hosted.peer), hosted.raw_id.clone())
        };

        // omp's method for a message during a turn. It names the queue the
        // message joins: `steering` unless told `followUp`.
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
        match offer(&peer, params).await {
            Ok(Offered::Taken) => Ok(()),
            // The turn ended before the agent read the message.
            Ok(Offered::NoTurn) => {
                let mut state = self.lock();
                if !state.sessions.contains_key(session_id) {
                    return Err("session is not hosted over ACP".into());
                }
                self.prompt_or_queue(&mut state, session_id, text);
                Ok(())
            }
            Err(why) => {
                // Not delivered, so the same message may be sent again: the
                // page sends a retry under the id of the first try.
                if let Some(pid) = &prompt_id
                    && let Some(hosted) = self.lock().sessions.get_mut(session_id)
                {
                    hosted.taken_prompts.retain(|taken| taken != pid);
                }
                Err(why)
            }
        }
    }

    /// Starts a turn with `text`, or has it wait for the turn that is
    /// running. The session must be hosted.
    fn prompt_or_queue(self: &Arc<Self>, state: &mut HubState, session_id: &str, text: String) {
        let Some(hosted) = state.sessions.get_mut(session_id) else {
            return;
        };
        if hosted.working {
            hosted.waiting.push_back(text);
            return;
        }
        hosted.working = true;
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
                let (next, stale_perms) = {
                    let mut state = hub.lock();
                    // Gone when the session was closed or its agent exited.
                    let next = state.sessions.get_mut(&sid).and_then(|hosted| {
                        hosted.partial.clear();
                        let next = hosted.waiting.pop_front();
                        hosted.working = next.is_some();
                        next
                    });
                    let stale_perms = take_permissions(&mut state, &sid);
                    hub.publish(&state);
                    (next, stale_perms)
                };
                if !stale_perms.is_empty() {
                    withdraw(stale_perms).await;
                }
                drop(hub.partials.send(Partial {
                    session: sid.clone(),
                    text: String::new(),
                }));
                hub.changed.notify_one();
                match next {
                    Some(waiting) => text = waiting,
                    None => break,
                }
            }
        });
    }

    /// Cancels the active turn of an ACP-hosted session (`session/cancel`).
    pub async fn cancel(&self, session_id: &str) -> Result<(), String> {
        let (peer, raw_id, withdrawn) = {
            let mut state = self.lock();
            let hosted = state
                .sessions
                .get_mut(session_id)
                .ok_or("session is not hosted over ACP")?;
            // To abort is to stop: what waited for this turn to end would
            // start the next one at once.
            hosted.waiting.clear();
            let turn = (Arc::clone(&hosted.peer), hosted.raw_id.clone());
            let withdrawn = take_permissions(&mut state, session_id);
            self.publish(&state);
            (turn.0, turn.1, withdrawn)
        };
        let cancelled = peer
            .notify("session/cancel", json!({ "sessionId": raw_id }))
            .await;
        // The protocol has a client that cancels a turn answer every request
        // of that turn that still waits. Left alone, the request stayed on
        // the page as a card for a turn that was over.
        withdraw(withdrawn).await;
        self.changed.notify_one();
        cancelled
    }

    /// Closes an ACP-hosted session and terminates its subprocess.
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
        withdraw(withdrawn).await;
        drop(
            hosted
                .peer
                .request(
                    "session/close",
                    json!({ "sessionId": hosted.raw_id }),
                    Duration::from_secs(3),
                )
                .await,
        );
        hosted.peer.terminate().await;
        self.changed.notify_one();
        Ok(())
    }

    /// Answers an interactive `session/request_permission` prompt.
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
        perm.peer
            .respond(
                perm.rpc_id,
                json!({
                    "outcome": {
                        "outcome": "selected",
                        "optionId": option_id,
                    }
                }),
            )
            .await?;
        self.changed.notify_one();
        Ok(())
    }

    async fn spawn_peer(
        self: &Arc<Self>,
        harness: HarnessKind,
        cwd: &WorkDir,
    ) -> Result<(Starting, AgentCaps), String> {
        let (bin, args) = self.bins.command_for(harness)?;
        let mut cmd = Command::new(bin);
        cmd.args(args)
            .current_dir(cwd.as_str())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .env("SWITCHBOARD_DISABLED", "1")
            .process_group(0)
            .kill_on_drop(true);
        let mut child = cmd
            .spawn()
            .map_err(|err| format!("cannot start {} for ACP: {err}", bin.display()))?;
        let stdin = child.stdin.take().ok_or("missing ACP stdin")?;
        let stdout = child.stdout.take().ok_or("missing ACP stdout")?;
        let (tx, rx) = mpsc::channel::<String>(32);
        tokio::spawn(write_lines(stdin, rx));

        let pgid = child
            .id()
            .and_then(|id| i32::try_from(id).ok())
            .and_then(Pid::from_raw);
        let starting = Starting {
            peer: Arc::new(RpcPeer {
                tx,
                pending: Mutex::default(),
                next_id: Mutex::new(0),
                child: Mutex::new(ManagedChild {
                    child,
                    pgid,
                    terminated: false,
                }),
            }),
            registered: false,
        };
        let peer = &starting.peer;
        tokio::spawn(read_lines(
            Arc::clone(self),
            harness,
            Arc::clone(peer),
            stdout,
        ));

        let init = peer
            .request(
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
            .await?;
        // Where omp says it: beside its capabilities. `_session/steering` is
        // omp's own method, so an agent that says the same in another place
        // is not known to have it, and would refuse every message sent
        // during a turn.
        let supports_steering = init["_meta"]["steering"]["supported"] == true;
        Ok((starting, AgentCaps { supports_steering }))
    }

    /// Records a session and the agent that hosts it. When the session is
    /// hosted already, that agent stays and the one just started is ended.
    fn register(
        &self,
        full_id: String,
        raw_id: String,
        harness: HarnessKind,
        cwd: String,
        caps: AgentCaps,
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
                created_at,
                working: false,
                waiting: VecDeque::new(),
                partial: String::new(),
                supports_steering: caps.supports_steering,
                taken_prompts: Vec::new(),
                peer: Arc::clone(&starting.peer),
            },
        );
        self.publish(&state);
        self.changed.notify_one();
        true
    }

    fn handle_incoming(self: &Arc<Self>, harness: HarnessKind, peer: &Arc<RpcPeer>, msg: Value) {
        let method = msg.get("method").and_then(Value::as_str);
        let id = msg.get("id").cloned();
        match (method, id) {
            // Response to a request Switchboard sent.
            (None, Some(id_val)) => {
                let Some(num) = id_val.as_u64() else { return };
                let waiter = peer
                    .pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&num);
                if let Some(waiter) = waiter {
                    let outcome = if let Some(err) = msg.get("error") {
                        let code = err.get("code").and_then(Value::as_i64);
                        let reason = err
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("ACP error")
                            .to_owned();
                        Err(RpcError {
                            code,
                            message: reason,
                        })
                    } else {
                        Ok(msg.get("result").cloned().unwrap_or(Value::Null))
                    };
                    drop(waiter.send(outcome));
                }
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
                        let text = {
                            let mut state = self.lock();
                            let Some(hosted) = state.sessions.get_mut(&full_id) else {
                                return;
                            };
                            hosted.partial.push_str(delta);
                            trim_tail_chars(&mut hosted.partial, MAX_PARTIAL_CHARS);
                            hosted.partial.clone()
                        };
                        drop(self.partials.send(Partial {
                            session: full_id,
                            text,
                        }));
                    }
                } else if changes_graph(kind, update) {
                    self.changed.notify_one();
                }
            }
            // Agent request: `session/request_permission`.
            (Some("session/request_permission"), Some(rpc_id)) => {
                let Some(params) = msg.get("params") else {
                    let peer = Arc::clone(peer);
                    tokio::spawn(async move {
                        drop(
                            peer.respond(rpc_id, json!({ "outcome": { "outcome": "cancelled" } }))
                                .await,
                        );
                    });
                    return;
                };
                let Some(raw_sid) = params.get("sessionId").and_then(Value::as_str) else {
                    let peer = Arc::clone(peer);
                    tokio::spawn(async move {
                        drop(
                            peer.respond(rpc_id, json!({ "outcome": { "outcome": "cancelled" } }))
                                .await,
                        );
                    });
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
                    let peer = Arc::clone(peer);
                    tokio::spawn(async move {
                        drop(
                            peer.respond(rpc_id, json!({ "outcome": { "outcome": "cancelled" } }))
                                .await,
                        );
                    });
                    return;
                }
                let mut state = self.lock();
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
                        rpc_id,
                        peer: Arc::clone(peer),
                    },
                );
                self.publish(&state);
                self.changed.notify_one();
            }
            // Unsupported client-capability request from agent: return JSON-RPC Method not found.
            (Some(_), Some(rpc_id)) => {
                let peer = Arc::clone(peer);
                tokio::spawn(async move {
                    let err_msg = json!({
                        "jsonrpc": "2.0",
                        "id": rpc_id,
                        "error": { "code": -32601, "message": "Method not supported by Switchboard" },
                    });
                    drop(peer.tx.send(err_msg.to_string()).await);
                });
            }
            _ => {}
        }
    }

    fn handle_disconnect(&self, peer: &Arc<RpcPeer>) {
        let mut state = self.lock();
        let before_sessions = state.sessions.len();
        let before_perms = state.permissions.len();
        let gone_ids: HashSet<String> = state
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
                    .is_none_or(|sid| !gone_ids.contains(sid))
            });
        }
        state.permissions.retain(|_, p| !Arc::ptr_eq(&p.peer, peer));
        if state.sessions.len() != before_sessions || state.permissions.len() != before_perms {
            self.publish(&state);
            self.changed.notify_one();
        }
    }

    fn lock(&self) -> MutexGuard<'_, HubState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn publish(&self, state: &HubState) {
        let mut sessions: Vec<AcpSessionView> = state
            .sessions
            .iter()
            .map(|(id, s)| AcpSessionView {
                session: id.clone(),
                harness: s.harness,
                cwd: s.cwd.clone(),
                working: s.working,
                supports_steering: s.supports_steering,
                created_at: s.created_at,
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

struct AgentCaps {
    supports_steering: bool,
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

/// Tells the agent that `requests` will not be answered.
async fn withdraw(requests: Vec<PendingPermission>) {
    for request in requests {
        drop(
            request
                .peer
                .respond(
                    request.rpc_id,
                    json!({ "outcome": { "outcome": "cancelled" } }),
                )
                .await,
        );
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
enum Offered {
    Taken,
    /// No turn is running any more; the message needs a prompt of its own.
    NoTurn,
}

/// Offers a message to the running turn by omp's `_session/steering`.
async fn offer(peer: &RpcPeer, params: Value) -> Result<Offered, String> {
    let reply = peer
        .request("_session/steering", params, SESSION_RPC_TIMEOUT)
        .await?;
    match reply["outcome"].as_str() {
        Some("injected") => Ok(Offered::Taken),
        Some("promptRequired") => Ok(Offered::NoTurn),
        _ => Err(reply["reason"]
            .as_str()
            .unwrap_or("the agent did not take the message")
            .to_owned()),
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

async fn write_lines(mut stdin: ChildStdin, mut rx: mpsc::Receiver<String>) {
    while let Some(line) = rx.recv().await {
        if stdin.write_all(line.as_bytes()).await.is_err()
            || stdin.write_all(b"\n").await.is_err()
            || stdin.flush().await.is_err()
        {
            break;
        }
    }
}

async fn read_lines(
    hub: Arc<AcpHub>,
    harness: HarnessKind,
    peer: Arc<RpcPeer>,
    stdout: ChildStdout,
) {
    let mut lines = BufReader::new(stdout).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        if let Ok(val) = serde_json::from_str::<Value>(&line) {
            hub.handle_incoming(harness, &peer, val);
        }
    }
    peer.pending
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    hub.handle_disconnect(&peer);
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
        assert!(
            RpcError {
                code: Some(-32601),
                message: "anything".into(),
            }
            .is_method_unsupported()
        );
        assert!(
            RpcError {
                code: Some(-32000),
                message: "Method not supported by agent".into(),
            }
            .is_method_unsupported()
        );
        assert!(!RpcError::transport("ACP session/resume timed out").is_method_unsupported());
        assert!(
            !RpcError {
                code: Some(-32000),
                message: "session transcript corrupted".into(),
            }
            .is_method_unsupported()
        );
        assert!(
            !RpcError {
                code: Some(-32602),
                message: "invalid params".into(),
            }
            .is_method_unsupported()
        );
    }

    fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    fn hub_with_omp(omp: PathBuf) -> Arc<AcpHub> {
        AcpHub::new(AcpBinaries {
            omp,
            agy: PathBuf::from("/nonexistent/agy"),
            gemini: PathBuf::from("/nonexistent/gemini"),
            claude_acp: PathBuf::from("/nonexistent/claude-agent-acp"),
        })
    }

    #[tokio::test]
    async fn resume_session_preserves_domain_error_and_falls_back_only_on_method_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = WorkDir::parse(dir.path().to_str().unwrap()).unwrap();
        let log = dir.path().join("rpc.log");

        // 1. Agent returns a domain error (-32000) from session/resume: must NOT call session/load.
        let domain_err_omp = write_script(
            dir.path(),
            "omp-domain-err",
            &format!(
                r#"#!/bin/sh
case "$*" in
*lease*) printf '{{"held":[],"unknown":[]}}\n'; exit 0 ;;
esac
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
        let hub = hub_with_omp(domain_err_omp);
        let err = hub
            .resume_session(HarnessKind::Omp, "s1", &cwd)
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
        let unsupported_omp = write_script(
            dir.path(),
            "omp-method-not-found",
            &format!(
                r#"#!/bin/sh
case "$*" in
*lease*) printf '{{"held":[],"unknown":[]}}\n'; exit 0 ;;
esac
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
        let hub2 = hub_with_omp(unsupported_omp);
        let sid = hub2
            .resume_session(HarnessKind::Omp, "s2", &cwd)
            .await
            .unwrap();
        assert_eq!(sid, "s2");
        let logged2 = std::fs::read_to_string(&log2).unwrap();
        assert!(logged2.contains("session/load"), "{logged2}");
        hub2.close_session("s2").await.unwrap();
    }

    #[tokio::test]
    async fn close_session_kills_grandchild_ignoring_sigterm() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = WorkDir::parse(dir.path().to_str().unwrap()).unwrap();
        let grandchild_pid_file = dir.path().join("grandchild.pid");

        let omp = write_script(
            dir.path(),
            "omp-grandchild",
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
        let hub = hub_with_omp(omp);
        let sid = hub
            .create_session(HarnessKind::Omp, &cwd, None)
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

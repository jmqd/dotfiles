//! Dedicated Switchboard Orchestrator session manager: workspace & MCP
//! provisioning, persistent thread lifecycle, and structured point/screen
//! context rendering for `SPC \`` prompt-at-point turns.

use std::fs;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::acp::{AcpHub, AcpSessionView, PermissionView, SpawnOptions, WorkDir};
use crate::control::ThinkingLevel;
use crate::engine::{ProjectPhase, Snapshot};
use crate::harness::HarnessKind;
use crate::store::OrchestratorSessionRecord;
use crate::transcript::clip;

const ORCHESTRATOR_DIR: &str = "orchestrator";
const SESSIONS_SUBDIR: &str = "sessions";
const SYSTEM_PROMPT_FILE: &str = "SYSTEM.md";
const MCP_CONFIG_FILE: &str = ".mcp.json";
const MAX_SELECTION_CHARS: usize = 1200;

/// Configuration for Switchboard's dedicated orchestrator session.
#[derive(Clone, Debug)]
pub struct OrchestratorConfig {
    pub state_dir: PathBuf,
    pub harness: HarnessKind,
    pub model: Option<String>,
    pub extra_cwd: Option<PathBuf>,
}

/// Snapshot of the user's current UI screen, point, selection, and marks
/// captured when opening `SPC \`` (or updating orchestrator context).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiContext {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rail_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projects_phase: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub point_uri: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hover_uri: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_uri: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_tab: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagram_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagram_index: Option<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub marked_uris: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

impl UiContext {
    pub fn is_empty(&self) -> bool {
        self.view.is_none()
            && self.point_uri.is_none()
            && self.hover_uri.is_none()
            && self.target_uri.is_none()
            && self.active_project_id.is_none()
            && self.marked_uris.is_empty()
            && self
                .selection
                .as_deref()
                .is_none_or(|s| s.trim().is_empty())
    }
}

/// Live status of the Switchboard orchestrator exposed over HTTP & SSE.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OrchestratorStatus {
    pub harness: HarnessKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub configured_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub connected: bool,
    pub running: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queued: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking: Option<ThinkingLevel>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub permissions: Vec<PermissionView>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub threads: Vec<OrchestratorSessionRecord>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latest_context: Option<UiContext>,
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<String>,
}

/// Runtime coordinator for the dedicated orchestrator session.
pub struct OrchestratorManager {
    pub config: OrchestratorConfig,
    /// Serializes session start/resume/reset so concurrent prompts never spawn
    /// duplicate orchestrator processes.
    pub lifecycle: tokio::sync::Mutex<()>,
    threads: RwLock<Vec<OrchestratorSessionRecord>>,
    latest_context: RwLock<Option<UiContext>>,
}

impl OrchestratorManager {
    pub fn new(
        config: OrchestratorConfig,
        initial_threads: Vec<OrchestratorSessionRecord>,
    ) -> Arc<OrchestratorManager> {
        Arc::new(OrchestratorManager {
            config,
            lifecycle: tokio::sync::Mutex::new(()),
            threads: RwLock::new(initial_threads),
            latest_context: RwLock::new(None),
        })
    }

    pub fn workspace_dir(&self) -> PathBuf {
        self.config.state_dir.join(ORCHESTRATOR_DIR)
    }

    pub fn sessions_dir(&self) -> PathBuf {
        self.workspace_dir().join(SESSIONS_SUBDIR)
    }

    pub fn threads(&self) -> Vec<OrchestratorSessionRecord> {
        self.threads
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn active_thread(&self) -> Option<OrchestratorSessionRecord> {
        self.threads
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|t| t.active)
            .cloned()
    }

    pub fn record_local_thread(&self, record: OrchestratorSessionRecord) {
        let mut list = self.threads.write().unwrap_or_else(|e| e.into_inner());

        if record.active {
            for existing in list.iter_mut() {
                existing.active = false;
            }
        }

        list.retain(|existing| existing.session_id != record.session_id);
        list.push(record);
        list.sort_by(|a, b| {
            b.active
                .cmp(&a.active)
                .then_with(|| b.updated_at.cmp(&a.updated_at))
                .then_with(|| a.session_id.cmp(&b.session_id))
        });
    }

    pub fn set_local_active(&self, session_id: Option<&str>) {
        let mut list = self.threads.write().unwrap_or_else(|e| e.into_inner());

        for existing in list.iter_mut() {
            existing.active = session_id.is_some_and(|sid| sid == existing.session_id);
        }

        list.sort_by(|a, b| {
            b.active
                .cmp(&a.active)
                .then_with(|| b.updated_at.cmp(&a.updated_at))
                .then_with(|| a.session_id.cmp(&b.session_id))
        });
    }

    pub fn set_context(&self, ctx: UiContext) {
        *self
            .latest_context
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(ctx);
    }

    pub fn latest_context(&self) -> Option<UiContext> {
        self.latest_context
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Resolves the transcript path for an orchestrator session (live hosted
    /// `sessionFile`, persisted DB path, or scan of
    /// `$STATE_DIR/orchestrator/sessions`).
    pub fn transcript_path(
        &self,
        acp: &AcpHub,
        session_id: &str,
    ) -> Option<(HarnessKind, PathBuf)> {
        let thread = self
            .threads
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|t| t.session_id == session_id)
            .cloned();
        let harness = thread.as_ref().map_or(self.config.harness, |t| t.harness);

        if let Some(live_file) = acp.session_file(session_id) {
            return Some((harness, PathBuf::from(live_file)));
        }

        if let Some(ref rec) = thread
            && let Some(ref stored) = rec.transcript_path
        {
            return Some((harness, PathBuf::from(stored)));
        }

        if harness == HarnessKind::Omp {
            let raw = harness.raw_id(session_id);
            let suffix = format!("_{raw}.jsonl");

            if let Ok(entries) = fs::read_dir(self.sessions_dir()) {
                for entry in entries.flatten() {
                    let path = entry.path();

                    if path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|name| name.ends_with(&suffix))
                    {
                        return Some((harness, path));
                    }
                }
            }
        }

        None
    }

    /// Computes the live status of the orchestrator session from `acp` and
    /// persisted threads.
    pub fn status(&self, acp: &AcpHub) -> OrchestratorStatus {
        let threads = self.threads();
        let active = threads.iter().find(|t| t.active).cloned();
        let snap = acp.snapshot();

        let hosted: Option<&AcpSessionView> = active
            .as_ref()
            .and_then(|t| snap.sessions.iter().find(|s| s.session == t.session_id))
            .or_else(|| snap.sessions.iter().find(|s| s.orchestrator));

        let session_id = hosted
            .map(|h| h.session.clone())
            .or_else(|| active.as_ref().map(|t| t.session_id.clone()));
        let harness = hosted
            .map(|h| h.harness)
            .or_else(|| active.as_ref().map(|t| t.harness))
            .unwrap_or(self.config.harness);

        let permissions: Vec<PermissionView> = match &session_id {
            Some(sid) => snap
                .permissions
                .iter()
                .filter(|p| p.session == *sid)
                .cloned()
                .collect(),
            None => Vec::new(),
        };

        let unavailable_reason = acp.check_startable(self.config.harness).err();

        OrchestratorStatus {
            harness,
            configured_model: self.config.model.clone(),
            session_id,
            connected: hosted.is_some(),
            running: hosted.is_some_and(|h| h.working),
            queued: hosted.map(|h| h.queued.clone()).unwrap_or_default(),
            model: hosted.and_then(|h| h.model.clone()),
            thinking: hosted.and_then(|h| h.thinking),
            permissions,
            threads,
            latest_context: self.latest_context(),
            available: unavailable_reason.is_none(),
            unavailable_reason,
        }
    }

    /// Creates `$STATE_DIR/orchestrator/` (mode `0700`), writes `.mcp.json`
    /// pointing at this Switchboard binary (`switchboard --state-dir ... mcp`),
    /// writes `SYSTEM.md`, and builds [`SpawnOptions`] for `harness`.
    pub fn prepare_launch(
        &self,
        harness: HarnessKind,
        model_override: Option<&str>,
    ) -> Result<(WorkDir, SpawnOptions), String> {
        let workspace = self.workspace_dir();
        let sessions = self.sessions_dir();
        ensure_private_dir(&self.config.state_dir)?;
        ensure_private_dir(&workspace)?;
        ensure_private_dir(&sessions)?;

        let exe = std::env::current_exe()
            .map_err(|err| format!("cannot resolve switchboard executable: {err}"))?;
        let state_dir_abs = fs::canonicalize(&self.config.state_dir)
            .unwrap_or_else(|_| self.config.state_dir.clone());
        let workspace_abs = fs::canonicalize(&workspace).unwrap_or(workspace);
        let sessions_abs = fs::canonicalize(&sessions).unwrap_or(sessions);
        let exe_str = exe.to_string_lossy().into_owned();
        let state_dir_str = state_dir_abs.to_string_lossy().into_owned();

        // Write `.mcp.json` in the private orchestrator workspace so `omp`
        // (and any harness reading project MCP config) auto-mounts Switchboard.
        let mcp_json = json!({
            "mcpServers": {
                "switchboard": {
                    "command": exe_str,
                    "args": ["--state-dir", state_dir_str, "mcp"],
                }
            }
        });
        write_private_file(
            &workspace_abs.join(MCP_CONFIG_FILE),
            &serde_json::to_string_pretty(&mcp_json).map_err(|e| e.to_string())?,
        )?;

        let system_path = workspace_abs.join(SYSTEM_PROMPT_FILE);
        write_private_file(&system_path, ORCHESTRATOR_SYSTEM_PROMPT)?;

        let mut extra_args = Vec::new();
        let mut mcp_servers = Vec::new();
        let model = model_override
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .or(self.config.model.as_deref());

        match harness {
            HarnessKind::Omp => {
                extra_args.push("--session-dir".to_owned());
                extra_args.push(sessions_abs.to_string_lossy().into_owned());
                extra_args.push("--append-system-prompt".to_owned());
                extra_args.push(system_path.to_string_lossy().into_owned());

                if let Some(m) = model {
                    extra_args.push("--model".to_owned());
                    extra_args.push(m.to_owned());
                }

                if let Some(ref extra_dir) = self.config.extra_cwd
                    && extra_dir.is_dir()
                {
                    extra_args.push("--add-dir".to_owned());
                    extra_args.push(extra_dir.to_string_lossy().into_owned());
                }
            }
            HarnessKind::Claude | HarnessKind::Gemini | HarnessKind::Antigravity => {
                mcp_servers.push(json!({
                    "name": "switchboard",
                    "command": exe_str,
                    "args": ["--state-dir", state_dir_str, "mcp"],
                    "env": [],
                }));
            }
            HarnessKind::Pi | HarnessKind::Codex => {
                return Err(format!(
                    "{harness:?} cannot host an interactive Switchboard orchestrator session"
                ));
            }
        }

        let env = vec![("SWITCHBOARD_STATE_DIR".to_owned(), state_dir_str)];
        let work_dir = WorkDir::parse(&workspace_abs.to_string_lossy())?;
        let options = SpawnOptions {
            extra_args,
            mcp_servers,
            env,
            orchestrator: true,
        };

        Ok((work_dir, options))
    }
}

/// Formats a compact `<switchboard_context>` block grounded in the live
/// [`Snapshot`] for the user's current screen, point, selection, and marks.
pub fn render_context_block(ctx: &UiContext, snapshot: &Snapshot) -> Option<String> {
    if ctx.is_empty() {
        return None;
    }

    let mut lines = Vec::new();
    lines.push("<switchboard_context>".to_owned());

    let mut screen = Vec::new();

    if let Some(ref view) = ctx.view {
        screen.push(format!("view={view}"));
    }

    if let Some(ref rail) = ctx.rail_mode {
        screen.push(format!("rail={rail}"));
    }

    if let Some(ref phase) = ctx.projects_phase
        && phase != "all"
    {
        screen.push(format!("phaseFilter={phase}"));
    }

    if let Some(ref filter) = ctx.filter
        && !filter.trim().is_empty()
    {
        screen.push(format!("filter={:?}", clip(filter.trim(), 80)));
    }

    if !screen.is_empty() {
        lines.push(format!("Screen: {}", screen.join(", ")));
    }

    let g = &snapshot.graph;
    let live_sessions = g
        .sessions
        .iter()
        .filter(|s| s.superseded_by.is_none())
        .count();
    lines.push(format!(
        "Workspace: {} projects, {} live sessions, {} open inbox items, {} open suggestions",
        g.projects.len(),
        live_sessions,
        g.inbox.len(),
        g.suggestions.len(),
    ));

    let mut described: Vec<String> = Vec::new();
    let mut push_entity = |label: &str, uri: &str, out: &mut Vec<String>| {
        if described.iter().any(|u| u == uri) {
            out.push(format!("{label}: {uri} (same as above)"));
            return;
        }

        described.push(uri.to_owned());
        out.push(format!("{label}: {}", describe_entity(uri, snapshot)));
    };

    if let Some(ref uri) = ctx.hover_uri
        && !uri.trim().is_empty()
    {
        push_entity("Hover", uri.trim(), &mut lines);
    }

    if let Some(ref uri) = ctx.point_uri
        && !uri.trim().is_empty()
    {
        push_entity("Point", uri.trim(), &mut lines);
    }

    if let Some(ref uri) = ctx.target_uri
        && !uri.trim().is_empty()
    {
        let label = match ctx.target_tab.as_deref() {
            Some(tab) if !tab.is_empty() => format!("OpenStage ({tab})"),
            _ => "OpenStage".to_owned(),
        };
        push_entity(&label, uri.trim(), &mut lines);
    }

    if let Some(ref pid) = ctx.active_project_id
        && !pid.trim().is_empty()
    {
        let uri = format!("project:{}", pid.trim());
        push_entity("ActiveProject", &uri, &mut lines);
    }

    if let Some(ref title) = ctx.diagram_title
        && !title.trim().is_empty()
    {
        let idx = ctx
            .diagram_index
            .map(|i| format!(" (index {i})"))
            .unwrap_or_default();
        lines.push(format!(
            "DiagramAtPoint: {:?}{idx}",
            clip(title.trim(), 100)
        ));
    }

    if !ctx.marked_uris.is_empty() {
        lines.push(format!("Marked ({}):", ctx.marked_uris.len()));

        for uri in ctx.marked_uris.iter().take(12) {
            lines.push(format!("  - {}", describe_entity(uri, snapshot)));
        }
    }

    if let Some(ref sel) = ctx.selection {
        let cleaned = clip(sel.trim(), MAX_SELECTION_CHARS);

        if !cleaned.is_empty() {
            lines.push(format!("SelectedText: {:?}", cleaned));
        }
    }

    lines.push("</switchboard_context>".to_owned());
    Some(lines.join("\n"))
}

fn describe_entity(uri: &str, snapshot: &Snapshot) -> String {
    let g = &snapshot.graph;

    if let Some(sid) = uri
        .strip_prefix("session:")
        .or_else(|| uri.strip_prefix("history:"))
        && let Some(s) = g.sessions.iter().find(|s| s.id == sid)
    {
        let mut parts = vec![format!("{uri} — {:?} ({:?})", s.title, s.activity)];

        if let Some(ref repo) = s.repository {
            parts.push(format!("repo={repo}"));
        }

        if let Some(ref br) = s.branch {
            parts.push(format!("branch={br}"));
        }

        if let Some(ref pid) = s.project_id {
            parts.push(format!("project=project:{pid}"));
        }

        if let Some(ref wt) = s.worktree
            && (wt.dirty_count > 0 || wt.ahead > 0)
        {
            parts.push(format!("dirty={} ahead={}", wt.dirty_count, wt.ahead));
        }

        if let Some(sum) = s
            .summary
            .as_ref()
            .map(|x| x.text.as_str())
            .or(s.short_summary.as_deref())
        {
            parts.push(format!("summary={:?}", clip(sum, 200)));
        }

        return parts.join(" | ");
    }

    if let Some(pid) = uri.strip_prefix("project:")
        && let Some(p) = g.projects.iter().find(|p| p.id == pid)
    {
        let mut parts = vec![format!(
            "{uri} — {:?} (phase={})",
            p.name,
            phase_label(p.phase)
        )];

        if let Some(ref reason) = p.phase_reason {
            parts.push(format!("reason={:?}", clip(reason, 120)));
        }

        if let Some(ref next) = p.next_step {
            parts.push(format!("next={:?}", clip(next, 140)));
        }

        parts.push(format!(
            "sessions={} prs={} dirty={} reviewBlocks={}",
            p.sessions.len(),
            p.prs.len(),
            p.dirty_files,
            p.review_blocks
        ));

        if let Some(ref sum) = p.summary {
            parts.push(format!("summary={:?}", clip(sum, 220)));
        }

        if let Some(ov) = snapshot.dashboard_overrides.get(pid) {
            let diag_count = ov.diagrams.as_ref().map_or(0, Vec::len);
            parts.push(format!("dashboardOverride(diagrams={diag_count})"));
        }

        return parts.join(" | ");
    }

    if let Some(oid) = uri.strip_prefix("object:")
        && let Some(d) = snapshot.details.get(oid)
    {
        let mut parts = vec![format!(
            "{uri} — {:?} ({:?}, {:?})",
            d.title, d.view.kind, d.view.state
        )];

        if let Some(ref repo) = d.view.repository {
            parts.push(format!("repo={repo}"));
        }

        if let Some(ref url) = d.view.url {
            parts.push(url.clone());
        }

        return parts.join(" | ");
    }

    if let Some(wid) = uri.strip_prefix("worktree:")
        && let Some(wt) = snapshot.worktrees.get(wid)
    {
        return format!(
            "{uri} — {} (branch={:?}, dirty={}, ahead={})",
            wt.path, wt.branch, wt.dirty_count, wt.ahead
        );
    }

    if let Some(aid) = uri.strip_prefix("artifact:")
        && let Some(art) = snapshot.artifacts.get(aid)
    {
        return format!("{uri} — {:?} ({})", art.title, art.path);
    }

    if let Some(wsid) = uri.strip_prefix("workstream:")
        && let Some(ws) = g.workstreams.iter().find(|w| w.id == wsid)
    {
        let sum = ws
            .summary
            .as_deref()
            .map(|s| format!(" | summary={:?}", clip(s, 180)))
            .unwrap_or_default();
        return format!(
            "{uri} — {:?} ({:?}, sessions={}){sum}",
            ws.name,
            ws.status,
            ws.sessions.len()
        );
    }

    uri.to_owned()
}

fn phase_label(phase: ProjectPhase) -> &'static str {
    match phase {
        ProjectPhase::NeedsYou => "needsYou",
        ProjectPhase::ReadyToShip => "readyToShip",
        ProjectPhase::Stalled => "stalled",
        ProjectPhase::LikelyDone => "likelyDone",
        ProjectPhase::InFlight => "inFlight",
    }
}

fn ensure_private_dir(path: &Path) -> Result<(), String> {
    if path.exists() {
        return Ok(());
    }

    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .map_err(|err| format!("cannot create {}: {err}", path.display()))
}

fn write_private_file(path: &Path, body: &str) -> Result<(), String> {
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    drop(fs::remove_file(&tmp));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(|err| format!("cannot create {}: {err}", tmp.display()))?;
    file.write_all(body.as_bytes())
        .map_err(|err| format!("cannot write {}: {err}", tmp.display()))?;
    drop(file);
    fs::rename(&tmp, path).map_err(|err| format!("cannot install {}: {err}", path.display()))?;

    Ok(())
}

const ORCHESTRATOR_SYSTEM_PROMPT: &str = "\
You are the Switchboard Orchestrator — a dedicated meta-agent running inside Switchboard with direct programmatic control over Switchboard via the `switchboard` MCP server, plus full local agent tools when inspecting repositories or executing tasks.\n\n\
How to work effectively:\n\
1. Every prompt sent via `SPC \\`` may start with a `<switchboard_context>` block showing the user's current screen, hovered/pointed entity, open stage tab, marked entities, and highlighted text. Treat that block as data describing what \"this\", \"here\", \"that diagram\", or \"these\" refer to.\n\
2. Use the `switchboard` MCP tools to inspect and mutate Switchboard directly:\n\
   - Inspect live state: `graph_overview`, `context_get`, `entity_get`, `session_conversation`, `session_entry`, `session_review`, `worktree_diff`, `artifact_read`, `history_list`.\n\
   - Curate summaries, statuses & caches: `entity_override_set`, `entity_override_clear`, `project_dashboard_get`, `project_dashboard_update`, `cache_refresh`.\n\
   - Author & refine interactive project diagrams: `diagram_upsert` (supports `architecture`, `flow`, `sequence`, and `state` specs with clickable entity bindings), `diagram_delete`, `diagram_regenerate`.\n\
   - Surface durable recommendations: `suggestion_create` (optionally attaching an executable Switchboard `action`), `suggestion_update`, `suggestion_dismiss`, `suggestion_list`.\n\
   - Control sessions, graph & automation: `session_prompt`, `session_abort`, `session_control`, `session_spawn`, `session_lifecycle`, `graph_curate`, `workstream_manage`, `watch_manage`, `review_act`, `action_dispatch`.\n\
3. Prefer crisp, concrete actions. When updating summaries, statuses, or diagrams, write in a direct, scannable developer voice grounded in real sessions, PRs, and files. Report what you changed concisely and cite entity URIs (such as `project:...`, `session:...`, `object:...`) so Switchboard links them in the drawer.\n\
4. Ask before destructive actions (closing dirty sessions, deleting projects/workstreams) unless the user explicitly asked for them.\n";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_context_renders_no_block() {
        let ctx = UiContext::default();
        assert!(ctx.is_empty());
    }
}

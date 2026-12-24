//! Maps live omp sessions to the pull requests, issues and threads they touch,
//! and serves the result as a local web page.

mod acp;
mod actions;
mod artifact;
mod auth;
mod bridge;
mod command_probe;
mod control;
mod conversation;
mod diagram;
mod discover;
mod engine;
mod github;
mod harness;
mod http;
mod intent;
mod keymap;
mod leverage;
mod llm;
mod mcp;
mod object;
mod orchestrator;
mod plan;
mod refs;
mod relate;
mod review;
mod review_queue;
mod run;
mod store;
mod svg;
mod think;
mod transcript;
mod transform;
mod watch;
mod worktree;

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::{ExitCode, Stdio};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use clap::{Args, Parser, Subcommand};
use serde_json::json;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch as tokio_watch};

use crate::acp::{AcpBinaries, AcpHub, DeliveryMode};
use crate::actions::{CacheTarget, DaemonAction};
use crate::discover::Root;
use crate::engine::{
    Config, Engine, EntityOverridePatch, ProjectDashboardPatch, ProjectPhase, SuggestionInput,
    SuggestionPatch, unix_seconds,
};
use crate::harness::HarnessKind;
use crate::keymap::{BindingOverride, KeymapConfig, KeymapPreset};
use crate::orchestrator::{OrchestratorConfig, OrchestratorManager};
use crate::store::{SuggestionBucket, SuggestionKind, SuggestionStatus};
use crate::think::{ModelSlot, PendingAsk};
use crate::transform::{PipelineOverride, TransformConfig, TransformOverride};

/// Name the page is served under; browsers resolve `*.localhost` to loopback.
const HOST_NAME: &str = "switchboard.localhost";
/// Model calls running at once.
const MODEL_CALLS: usize = 2;
/// Rounds of questions `dump` asks before printing; one answer can raise the next.
const DUMP_ROUNDS: usize = 8;

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(flatten)]
    common: Common,
    #[command(subcommand)]
    command: Command,
}

#[derive(Args)]
struct Common {
    /// State directory for the database and daemon files [env:
    /// SWITCHBOARD_STATE_DIR, default: $XDG_STATE_HOME/switchboard]
    #[arg(long, global = true)]
    state_dir: Option<PathBuf>,
    /// omp agent directory containing `sessions/`; repeatable
    /// [default: ~/.omp/agent and every ~/.omp/profiles/*/agent]
    #[arg(
        long,
        global = true,
        help_heading = "Discovery",
        hide_short_help = true
    )]
    agent_dir: Vec<PathBuf>,
    /// Archive agent directory without ownership leases; repeatable
    /// [default: ~/.pi/agent]
    #[arg(
        long,
        global = true,
        help_heading = "Discovery",
        hide_short_help = true
    )]
    archive_dir: Vec<PathBuf>,
    /// Claude Code directory containing `projects/`; repeatable [default:
    /// ~/.claude]
    #[arg(
        long,
        global = true,
        help_heading = "Discovery",
        hide_short_help = true
    )]
    claude_dir: Vec<PathBuf>,
    /// Antigravity CLI directory containing `brain/`; repeatable
    /// [default: ~/.gemini/antigravity-cli]
    #[arg(
        long,
        global = true,
        help_heading = "Discovery",
        hide_short_help = true
    )]
    agy_dir: Vec<PathBuf>,
    /// Gemini CLI directory containing `tmp/`; repeatable [default: ~/.gemini]
    #[arg(
        long,
        global = true,
        help_heading = "Discovery",
        hide_short_help = true
    )]
    gemini_dir: Vec<PathBuf>,
    /// Codex directory containing `sessions/`; repeatable [default: ~/.codex]
    #[arg(
        long,
        global = true,
        help_heading = "Discovery",
        hide_short_help = true
    )]
    codex_dir: Vec<PathBuf>,
    /// Path to the omp executable (used for session leases and model calls)
    #[arg(
        long,
        global = true,
        default_value = "omp",
        help_heading = "Binaries",
        hide_short_help = true
    )]
    omp_bin: PathBuf,
    /// Path to the Antigravity CLI executable (`agy acp`)
    #[arg(
        long,
        global = true,
        default_value = "agy",
        help_heading = "Binaries",
        hide_short_help = true
    )]
    agy_bin: PathBuf,
    /// Path to the Gemini CLI executable (`gemini --acp`)
    #[arg(
        long,
        global = true,
        default_value = "gemini",
        help_heading = "Binaries",
        hide_short_help = true
    )]
    gemini_bin: PathBuf,
    /// Path to the Claude Code executable (used to list open sessions)
    #[arg(
        long,
        global = true,
        default_value = "claude",
        help_heading = "Binaries",
        hide_short_help = true
    )]
    claude_bin: PathBuf,
    /// Path to the Claude ACP adapter executable
    #[arg(
        long,
        global = true,
        default_value = "claude-code-acp",
        help_heading = "Binaries",
        hide_short_help = true
    )]
    claude_acp_bin: PathBuf,
    /// Path to `lsof` (used to inspect open lock and rollout files)
    #[arg(
        long,
        global = true,
        default_value = "lsof",
        help_heading = "Binaries",
        hide_short_help = true
    )]
    lsof_bin: PathBuf,
    /// Path to the GitHub CLI (used for PR and issue metadata)
    #[arg(
        long,
        global = true,
        default_value = "gh",
        help_heading = "Binaries",
        hide_short_help = true
    )]
    gh_bin: PathBuf,
    /// Path to the git executable (used for worktree status, diffs, and
    /// reviews)
    #[arg(
        long,
        global = true,
        default_value = "git",
        help_heading = "Binaries",
        hide_short_help = true
    )]
    git_bin: PathBuf,
    /// Path to trueflow (used to list unapproved review blocks and record
    /// verdicts)
    #[arg(
        long,
        global = true,
        default_value = "trueflow",
        help_heading = "Binaries",
        hide_short_help = true
    )]
    trueflow_bin: PathBuf,
    /// Host opener for external URLs [default: /usr/bin/open on macOS, xdg-open on Linux]
    #[arg(long, global = true, help_heading = "Binaries", hide_short_help = true)]
    open_bin: Option<PathBuf>,
    /// Editor client for local file jumps
    #[arg(
        long,
        global = true,
        default_value = "emacsclient",
        help_heading = "Binaries",
        hide_short_help = true
    )]
    editor_bin: PathBuf,
    /// Directory for plans of repositories you do not own
    /// [default: <state-dir>/plans]
    #[arg(
        long,
        global = true,
        help_heading = "Discovery",
        hide_short_help = true
    )]
    plans_dir: Option<PathBuf>,
    /// Disable GitHub API lookups
    #[arg(
        long,
        global = true,
        help_heading = "Discovery",
        hide_short_help = true
    )]
    no_network: bool,
    // Stored rows are kept for the history window and a month more. The bound
    // keeps that sum inside what a timestamp can hold: past it the cutoff
    // wrapped around and the daily cleaning removed every row.
    /// Number of days to include in closed session history (max 36500)
    #[arg(long, global = true, default_value_t = 7, value_parser = clap::value_parser!(u64).range(..=36_500), help_heading = "Discovery", hide_short_help = true)]
    history_days: u64,
    /// Model used for session summaries, primary objects, and Slack thread
    /// inference
    #[arg(
        long,
        global = true,
        default_value = "anthropic/claude-opus-5-6:low",
        help_heading = "Model & Review",
        hide_short_help = true
    )]
    model: String,
    /// Model used to group sessions and PRs into projects and write project
    /// dashboards
    #[arg(
        long,
        global = true,
        default_value = "anthropic/claude-sonnet-5-6:low",
        help_heading = "Model & Review",
        hide_short_help = true
    )]
    project_model: String,
    /// Model used for interactive review suggestions (defaults to --model)
    #[arg(
        long,
        global = true,
        help_heading = "Model & Review",
        hide_short_help = true
    )]
    suggest_model: Option<String>,
    /// Harness hosting the Switchboard orchestrator session (`omp`, `claude`,
    /// `gemini`, `agy`)
    #[arg(
        long,
        global = true,
        default_value = "omp",
        help_heading = "Model & Review",
        hide_short_help = true
    )]
    orchestrator_harness: String,
    /// Optional model override for the orchestrator session
    #[arg(
        long,
        global = true,
        help_heading = "Model & Review",
        hide_short_help = true
    )]
    orchestrator_model: Option<String>,
    /// Optional extra workspace directory added to the orchestrator session
    #[arg(
        long,
        global = true,
        help_heading = "Model & Review",
        hide_short_help = true
    )]
    orchestrator_cwd: Option<PathBuf>,
    /// Disable all model calls
    #[arg(
        long,
        global = true,
        help_heading = "Model & Review",
        hide_short_help = true
    )]
    no_llm: bool,
    /// Model used to review session commits for high-impact decisions;
    /// repeatable. Each model reviews independently, and the first responder
    /// merges the reports. Omit to disable model reviews
    #[arg(
        long = "review-model",
        global = true,
        help_heading = "Model & Review",
        hide_short_help = true
    )]
    review_models: Vec<String>,
    /// Review brief passed to each review model
    /// [default: ~/.omp/agent/skills/leverage-review/brief.md]
    #[arg(
        long,
        global = true,
        help_heading = "Model & Review",
        hide_short_help = true
    )]
    review_brief: Option<PathBuf>,
    /// Automatically run model reviews on a session's branch after it becomes
    /// idle
    #[arg(
        long,
        global = true,
        help_heading = "Model & Review",
        hide_short_help = true
    )]
    review_auto: bool,
    /// Disable background review-queue scans of open sessions
    #[arg(
        long,
        global = true,
        help_heading = "Model & Review",
        hide_short_help = true
    )]
    no_review_queue: bool,
    /// Modal directional keymap preset (`hjkl` default; `ijkl` binds Shift-I to insert)
    #[arg(long, global = true, value_enum, default_value_t = KeymapPreset::Hjkl, help_heading = "UI & Transforms", hide_short_help = true)]
    keymap: KeymapPreset,
    /// Override a key binding (`normal:<keys>=<cmd>` or `leader:<keys>=<cmd>`; `=none` unbinds)
    #[arg(
        long = "bind",
        global = true,
        help_heading = "UI & Transforms",
        hide_short_help = true
    )]
    bindings: Vec<BindingOverride>,
    /// Define or override a prompt transform (`<id>[|<name>]=<prompt>`)
    #[arg(
        long = "transform",
        global = true,
        help_heading = "UI & Transforms",
        hide_short_help = true
    )]
    transforms: Vec<TransformOverride>,
    /// Define or override a prompt transform pipeline (`<id>[|<name>]=<step1,step2>`)
    #[arg(
        long = "pipeline",
        global = true,
        help_heading = "UI & Transforms",
        hide_short_help = true
    )]
    pipelines: Vec<PipelineOverride>,
}

#[derive(Subcommand)]
enum Command {
    /// Serve the web interface on loopback until stopped.
    Serve {
        #[arg(long, default_value_t = 8788)]
        port: u16,
        /// Interval in seconds between session directory scans
        #[arg(long, default_value_t = 5, value_parser = clap::value_parser!(u64).range(1..))]
        poll_seconds: u64,
    },
    /// Print the current graph as JSON once.
    Dump {
        /// Limit output to one session (ID or unique prefix) and its linked
        /// objects.
        #[arg(long)]
        session: Option<String>,
        /// Print recent closed sessions instead of open sessions.
        #[arg(long)]
        history: bool,
    },
    /// Print the sign-in URL for a browser.
    LoginUrl {
        /// Port the daemon serves on [default: running daemon port or 8788]
        #[arg(long)]
        port: Option<u16>,
    },
    /// Open Switchboard, signed in, in an app window or browser.
    Open {
        /// Port the daemon serves on [default: running daemon port or 8788]
        #[arg(long)]
        port: Option<u16>,
    },
    /// Run a session, graph, or host action through the daemon.
    Act {
        #[command(subcommand)]
        action: ActCommand,
    },
    /// Schedule, list, pause, resume, or remove event watches.
    Watch {
        #[command(subcommand)]
        action: WatchCommand,
    },
    /// Run Switchboard as a stdio Model Context Protocol (MCP) server.
    Mcp,
}

#[derive(Subcommand)]
enum WatchCommand {
    /// Schedule a plain-English watch condition and follow-up action for a
    /// session.
    Add {
        /// Plain-English description of the watch condition and follow-up
        /// action.
        text: String,
        /// Target session ID that receives the follow-up prompt when triggered.
        #[arg(long)]
        session: String,
        /// Keep watching across subsequent transitions instead of firing once.
        #[arg(long)]
        standing: bool,
        /// Evaluate immediately against the current state instead of waiting for the next transition.
        #[arg(long)]
        evaluate_now: bool,
    },
    /// List scheduled watches and recent triggered actions.
    List,
    /// Pause an active watch.
    Pause { id: String },
    /// Resume a paused or triggered watch.
    Resume { id: String },
    /// Poll state and evaluate a watch immediately.
    Check { id: String },
    /// Delete a watch.
    Rm { id: String },
}

#[derive(Subcommand)]
enum ActCommand {
    /// Pin a PR, issue, commit, Slack thread, or URL to a session.
    Pin {
        session: String,
        target: String,
        #[arg(long)]
        note: Option<String>,
    },
    /// Remove a pinned object from a session.
    Unpin { session: String, object: String },
    /// Mute overlap warnings between two intentionally paired sessions.
    MuteOverlap {
        session_a: String,
        session_b: String,
    },
    /// Restore overlap warnings between two sessions.
    UnmuteOverlap {
        session_a: String,
        session_b: String,
    },
    /// Record that `donor` was consolidated into `survivor`.
    Supersede { donor: String, survivor: String },
    /// Clear a `supersededBy` marker on `donor`.
    Unsupersede { donor: String },
    /// Open an allowlisted `https://` or `slack://` URL via the daemon.
    OpenUrl { url: String },
    /// Open an absolute local file path in the editor via the daemon.
    OpenEditor {
        path: String,
        #[arg(long)]
        line: Option<u32>,
    },
    /// Send a prompt or steering message to an open or resumable session.
    Prompt {
        session: String,
        text: String,
        #[arg(long)]
        id: Option<String>,
        #[arg(long)]
        steer: bool,
    },
    /// Abort the active turn of an open session.
    Abort { session: String },
    /// Start a new hosted session (`omp`, `agy`, `gemini`, or `claude`).
    Spawn {
        #[arg(long, default_value = "omp")]
        harness: String,
        #[arg(long, default_value = "")]
        cwd: String,
        #[arg(long)]
        prompt: Option<String>,
        #[arg(long)]
        workstream: Option<String>,
    },
    /// Create a sibling git worktree on `branch` and start a session in it.
    SpawnWorktree {
        branch: String,
        #[arg(long, default_value = "")]
        cwd: String,
        #[arg(long)]
        path: Option<String>,
        #[arg(long, default_value = "omp")]
        harness: String,
        #[arg(long)]
        prompt: Option<String>,
        #[arg(long)]
        workstream: Option<String>,
    },
    /// Resume a closed session under Switchboard.
    Resume {
        session: String,
        #[arg(long)]
        cwd: Option<String>,
    },
    /// Fork a session into a new hosted session.
    Fork {
        session: String,
        #[arg(long)]
        cwd: Option<String>,
        #[arg(long)]
        prompt: Option<String>,
    },
    /// Close a hosted session.
    CloseSession { session: String },
    /// Answer a pending permission request.
    Approve {
        session: String,
        request_id: String,
        option_id: String,
    },
    /// Run a prompt transform pipeline on `draft`.
    Transform {
        draft: String,
        #[arg(long)]
        session: Option<String>,
        #[arg(long)]
        pipeline: Option<String>,
    },
    /// Create a bidirectional link between two graph nodes (URIs or URLs).
    Link {
        a: String,
        b: String,
        #[arg(long)]
        note: Option<String>,
    },
    /// Remove a manual link between two graph nodes.
    Unlink { a: String, b: String },
    /// Set or update durable title, summary, or status overrides on an entity
    /// URI.
    Override {
        uri: String,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        short_summary: Option<String>,
        #[arg(long)]
        summary: Option<String>,
        #[arg(long)]
        phase: Option<String>,
        #[arg(long)]
        phase_reason: Option<String>,
        #[arg(long)]
        next_step: Option<String>,
        #[arg(long)]
        note: Option<String>,
    },
    /// Clear durable overrides on an entity URI.
    ClearOverride { uri: String },
    /// Create a durable Switchboard suggestion.
    Suggest {
        title: String,
        #[arg(long)]
        target: Option<String>,
        #[arg(long)]
        detail: Option<String>,
        #[arg(long)]
        bucket: Option<String>,
        #[arg(long)]
        action_json: Option<String>,
        #[arg(long)]
        action_label: Option<String>,
    },
    /// Dismiss or delete a durable suggestion.
    DismissSuggestion {
        id: String,
        #[arg(long)]
        delete: bool,
    },
    /// Invalidate cached summaries, project compilations, or project
    /// dashboards.
    InvalidateCache {
        /// Scope: `projects`, `dashboard`, `session`, or `all`.
        scope: String,
        #[arg(long)]
        id: Option<String>,
    },
}

fn config(common: Common) -> Result<Config, String> {
    let home = std::env::home_dir().ok_or("cannot locate the home directory")?;
    let explicit_roots = !common.agent_dir.is_empty()
        || !common.archive_dir.is_empty()
        || !common.claude_dir.is_empty()
        || !common.agy_dir.is_empty()
        || !common.gemini_dir.is_empty()
        || !common.codex_dir.is_empty();
    let roots = if !explicit_roots {
        discover::default_roots(&home)
    } else {
        let named = |dir: &PathBuf, leased| {
            // `~/.omp/agent` is shown as `omp`; any other directory by its own name.
            let own = dir.file_name().filter(|name| *name != "agent");
            let name = own
                .or_else(|| dir.parent().and_then(Path::file_name))
                .map(|n| n.to_string_lossy().trim_start_matches('.').to_owned())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| "sessions".to_owned());
            Root::of_agent_dir(name, dir, leased)
        };
        let mut roots: Vec<Root> = common
            .agent_dir
            .iter()
            .map(|dir| named(dir, true))
            .chain(common.archive_dir.iter().map(|dir| named(dir, false)))
            .collect();
        for dir in &common.claude_dir {
            roots.push(Root::of_harness(
                "claude".into(),
                HarnessKind::Claude,
                dir,
                "projects",
            ));
        }
        for dir in &common.agy_dir {
            roots.push(Root::of_harness(
                "agy".into(),
                HarnessKind::Antigravity,
                dir,
                "brain",
            ));
        }
        for dir in &common.gemini_dir {
            roots.push(Root::of_harness(
                "gemini".into(),
                HarnessKind::Gemini,
                dir,
                "tmp",
            ));
        }
        for dir in &common.codex_dir {
            roots.push(Root::of_harness(
                "codex".into(),
                HarnessKind::Codex,
                dir,
                "sessions",
            ));
        }
        roots
    };
    let state_dir = match common.state_dir {
        Some(dir) => dir,
        None => match std::env::var_os("SWITCHBOARD_STATE_DIR").filter(|v| !v.is_empty()) {
            Some(raw) => {
                let path = PathBuf::from(raw);

                if path.is_absolute() {
                    path
                } else {
                    std::env::current_dir()
                        .map_err(|err| format!("cannot resolve SWITCHBOARD_STATE_DIR: {err}"))?
                        .join(path)
                }
            }
            None => std::env::var_os("XDG_STATE_HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .filter(|dir| dir.is_absolute())
                .unwrap_or_else(|| home.join(".local/state"))
                .join("switchboard"),
        },
    };
    let readers = (!common.no_llm && !common.review_models.is_empty()).then(|| {
        Arc::new(leverage::Readers {
            git: common.git_bin.clone(),
            omp: common.omp_bin.clone(),
            state_dir: state_dir.clone(),
            brief: common
                .review_brief
                .unwrap_or_else(|| home.join(".omp/agent/skills/leverage-review/brief.md")),
            models: common.review_models,
        })
    });
    Ok(Config {
        roots,
        plans_dir: common.plans_dir.unwrap_or_else(|| state_dir.join("plans")),
        state_dir,
        omp: common.omp_bin,
        agy: common.agy_bin,
        gemini: common.gemini_bin,
        claude: common.claude_bin,
        claude_acp: common.claude_acp_bin,
        lsof: common.lsof_bin,
        gh: common.gh_bin,
        git: common.git_bin,
        trueflow: common.trueflow_bin,
        open: common
            .open_bin
            .unwrap_or_else(|| PathBuf::from(actions::default_open_bin())),
        editor: common.editor_bin,
        keymap: {
            let mut km = KeymapConfig::from_preset(common.keymap);
            km.apply_overrides(&common.bindings);
            km
        },
        transforms: {
            let mut tc = TransformConfig::default();
            tc.apply_overrides(&common.transforms, &common.pipelines)?;
            tc
        },
        network: !common.no_network,
        history: Duration::from_secs(common.history_days.saturating_mul(24 * 60 * 60)),
        model: (!common.no_llm).then_some(common.model),
        project_model: (!common.no_llm).then_some(common.project_model),
        suggest_model: common.suggest_model,
        orchestrator_harness: parse_startable_harness(&common.orchestrator_harness)?,
        orchestrator_model: common
            .orchestrator_model
            .map(|m| m.trim().to_owned())
            .filter(|m| !m.is_empty()),
        orchestrator_cwd: common.orchestrator_cwd,
        reviews: review_queue::Settings {
            scan: !common.no_review_queue,
            readers,
            auto: common.review_auto,
        },
        home,
    })
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    let outcome = match config(cli.common) {
        Ok(cfg) => match cli.command {
            Command::Serve { port, poll_seconds } => {
                serve(cfg, port, Duration::from_secs(poll_seconds)).await
            }
            Command::Dump { session, history } => dump(cfg, session.as_deref(), history).await,
            Command::LoginUrl { port } => login_url(&cfg, port),
            Command::Open { port } => open_window(&cfg, port).await,
            Command::Act { action } => run_act(cfg, action).await,
            Command::Watch { action } => run_watch(cfg, action).await,
            Command::Mcp => {
                let state_dir = cfg.state_dir;

                match tokio::task::spawn_blocking(move || mcp::run_stdio(&state_dir, HOST_NAME))
                    .await
                {
                    Ok(res) => res,
                    Err(err) => Err(format!("MCP task stopped: {err}")),
                }
            }
        },
        Err(err) => Err(err),
    };
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("switchboard: {err}");
            ExitCode::FAILURE
        }
    }
}

async fn daemon_request_async(
    state_dir: PathBuf,
    method: &'static str,
    path: &'static str,
    body: Option<serde_json::Value>,
) -> Result<Option<actions::LoopbackReply>, String> {
    tokio::task::spawn_blocking(move || {
        actions::daemon_request(&state_dir, HOST_NAME, method, path, body.as_ref())
    })
    .await
    .map_err(|err| format!("daemon request task stopped: {err}"))?
}

/// Filters a serialized `Graph` JSON object down to the single session matching
/// `wanted`, plus only its objects, worktrees, and artifacts. Shared between
/// offline `dump` and online `dump_via_daemon` so both outputs stay identical.
fn filter_graph_for_session(
    graph: &mut serde_json::Value,
    wanted: &str,
    history: bool,
) -> Result<(), String> {
    let scope = if history { "recent" } else { "open" };
    let sessions = graph
        .get_mut("sessions")
        .and_then(serde_json::Value::as_array_mut)
        .ok_or("graph missing sessions")?;
    sessions.retain(|s| {
        s.get("id")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|id| id.starts_with(wanted))
    });
    match sessions.len() {
        1 => {}
        0 => return Err(format!("no {scope} session matches {wanted}")),
        many => return Err(format!("{many} {scope} sessions match {wanted}")),
    }
    let sid = sessions[0]
        .get("id")
        .and_then(serde_json::Value::as_str)
        .ok_or("session missing id")?
        .to_owned();
    let kept_objects: std::collections::HashSet<String> = sessions[0]
        .get("objects")
        .and_then(serde_json::Value::as_array)
        .map(|edges| {
            edges
                .iter()
                .filter_map(|e| e.get("object").and_then(serde_json::Value::as_str))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    if let Some(objects) = graph
        .get_mut("objects")
        .and_then(serde_json::Value::as_array_mut)
    {
        objects.retain(|o| {
            o.get("id")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|id| kept_objects.contains(id))
        });
    }
    for key in ["worktrees", "artifacts"] {
        let mut empty = false;
        if let Some(items) = graph.get_mut(key).and_then(serde_json::Value::as_array_mut) {
            items.retain(|item| {
                item.get("sessions")
                    .and_then(serde_json::Value::as_array)
                    .is_some_and(|sids| sids.iter().any(|v| v.as_str() == Some(sid.as_str())))
            });
            empty = items.is_empty();
        }
        if empty && let Some(obj) = graph.as_object_mut() {
            obj.remove(key);
        }
    }
    Ok(())
}

async fn dump(cfg: Config, session: Option<&str>, history: bool) -> Result<(), String> {
    let state_dir = cfg.state_dir.clone();
    let mut engine = match Engine::open(cfg).await {
        Ok(engine) => engine,
        Err(store::Error::Locked) => {
            return dump_via_daemon(&state_dir, session, history).await;
        }
        Err(err) => return Err(err.to_string()),
    };
    let mut snapshot = if history {
        engine.history().await
    } else {
        engine.refresh().await
    }
    .map_err(|e| e.to_string())?;
    // The daemon asks the model in the background; one run asks here and
    // rebuilds until nothing is left to ask. History never asks.
    if let (false, Some(runner)) = (history, engine.runner()) {
        let project_runner = engine.project_runner();

        for _ in 0..DUMP_ROUNDS {
            let asks = engine.next_asks(usize::MAX);
            if asks.is_empty() {
                break;
            }

            for PendingAsk {
                digest,
                slot,
                prompt,
            } in asks
            {
                let chosen = match slot {
                    ModelSlot::Main => &runner,
                    ModelSlot::Project => project_runner.as_ref().unwrap_or(&runner),
                };
                let reply = llm::ask(chosen, &prompt).await;
                engine
                    .answered(digest, reply)
                    .await
                    .map_err(|e| e.to_string())?;
            }
            snapshot = engine.refresh().await.map_err(|e| e.to_string())?;
        }
    }
    let mut graph = serde_json::to_value(&snapshot.graph).map_err(|e| e.to_string())?;
    if let Some(wanted) = session {
        filter_graph_for_session(&mut graph, wanted, history)?;
    }
    let json = serde_json::to_string_pretty(&graph).map_err(|e| e.to_string())?;
    println!("{json}");
    Ok(())
}

async fn dump_via_daemon(
    state_dir: &Path,
    session: Option<&str>,
    history: bool,
) -> Result<(), String> {
    let path = if history {
        "/api/history"
    } else {
        "/api/graph"
    };
    let Some(reply) = daemon_request_async(state_dir.to_path_buf(), "GET", path, None).await?
    else {
        return Err(store::Error::Locked.to_string());
    };
    if reply.status != 200 {
        return Err(actions::error_message(&reply));
    }
    let mut graph: serde_json::Value =
        serde_json::from_str(&reply.body).map_err(|e| e.to_string())?;
    if let Some(wanted) = session {
        filter_graph_for_session(&mut graph, wanted, history)?;
    }
    let json = serde_json::to_string_pretty(&graph).map_err(|e| e.to_string())?;
    println!("{json}");
    Ok(())
}

async fn open_window(cfg: &Config, port: Option<u16>) -> Result<(), String> {
    let port = port
        .or_else(|| actions::daemon_port(&cfg.state_dir))
        .unwrap_or(8788);
    // A sign-in that works once, not the token: what a browser is started
    // with shows among its arguments, which every user of the machine can
    // read for as long as its window is open.
    let ticket = auth::Ticket::issue(&cfg.state_dir)
        .map_err(|err| format!("cannot set up the sign-in: {err}"))?;
    // A chromeless `--app` window where a Chromium is installed. It is
    // started with a private page that leads to the ticket's address, so
    // that not even the ticket is among its arguments.
    let page = actions::write_login_page(&cfg.state_dir, &ticket, HOST_NAME, port)
        .map_err(|err| format!("cannot write the sign-in page: {err}"))?;
    let app_arg = format!("--app={}", actions::file_url(&page));
    for candidate in ["chromium", "google-chrome", "brave"] {
        if launch(Path::new(candidate), &[&app_arg, "--class=switchboard"])
            .await
            .is_ok()
        {
            return Ok(());
        }
    }
    // Otherwise the system's opener, which takes an address and may open a
    // page file in something other than a browser.
    actions::remove_login_page(&cfg.state_dir);
    launch(&cfg.open, &[&ticket.address(HOST_NAME, port)]).await
}

/// Listens on `asked` at both loopback addresses; 0 lets the system pick.
///
/// Some browsers try `::1` first for a name under `localhost`, and send the
/// sign-in cookie, or a ticket, to whoever listens there. So the daemon does
/// not serve a port that someone else holds on `::1`: a port that was asked
/// for is refused, and one that the system picked is picked again. A machine
/// without that address is served on 127.0.0.1 alone.
async fn bind_loopback(asked: u16) -> Result<(TcpListener, Option<TcpListener>), String> {
    let tries = if asked == 0 { 8 } else { 1 };
    let mut taken = String::new();
    for _ in 0..tries {
        let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, asked)))
            .await
            .map_err(|err| format!("cannot listen on 127.0.0.1:{asked}: {err}"))?;
        let port = listener
            .local_addr()
            .map_err(|err| format!("cannot read the listening address: {err}"))?
            .port();
        match TcpListener::bind(SocketAddr::from((Ipv6Addr::LOCALHOST, port))).await {
            Ok(other) => return Ok((listener, Some(other))),
            Err(err) if err.kind() == std::io::ErrorKind::AddrInUse => {
                taken = format!("cannot listen on [::1]:{port}: {err}");
            }
            Err(err) => {
                eprintln!("not listening on [::1]:{port}: {err}");
                return Ok((listener, None));
            }
        }
    }
    Err(taken)
}

/// Starts `program` and leaves it running. The first instance of a browser
/// does not exit until its window closes, so waiting for it as for the other
/// programs this daemon runs meant killing the window at the time limit. A
/// program that fails within half a second counts as not started.
async fn launch(program: &Path, args: &[&str]) -> Result<(), String> {
    let name = program.display();
    let mut child = tokio::process::Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // Its own process group: ^C in the terminal that ran
        // `switchboard open` must not reach the browser.
        .process_group(0)
        .spawn()
        .map_err(|err| format!("cannot start {name}: {err}"))?;
    for _ in 0..10 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => return Err(format!("{name} failed: {status}")),
            Ok(None) => {}
            Err(err) => return Err(format!("{name} failed: {err}")),
        }
    }
    Ok(())
}

/// `--cwd` named in full. The daemon that acts on it runs somewhere else,
/// where a path relative to this command's directory names another place.
fn full_cwd(cwd: &str) -> Result<String, String> {
    std::fs::canonicalize(cwd)
        .map_err(|err| format!("cannot use --cwd {cwd}: {err}"))?
        .into_os_string()
        .into_string()
        .map_err(|_| format!("--cwd {cwd} is not UTF-8"))
}

/// Resolves a CLI path argument (relative or absolute) against the caller's
/// working directory before sending it to the daemon, whose own cwd may be `/`.
fn resolve_cli_path(raw: &str, flag: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(format!("{flag} cannot be empty"));
    }
    let p = Path::new(trimmed);
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|err| format!("cannot determine current directory: {err}"))?
            .join(p)
    };
    let resolved = if abs.exists() {
        std::fs::canonicalize(&abs).unwrap_or_else(|_| normalize_lexical(&abs))
    } else if let (Some(parent), Some(name)) = (abs.parent(), abs.file_name()) {
        if parent.exists() {
            std::fs::canonicalize(parent)
                .map(|p| p.join(name))
                .unwrap_or_else(|_| normalize_lexical(&abs))
        } else {
            normalize_lexical(&abs)
        }
    } else {
        normalize_lexical(&abs)
    };
    resolved
        .into_os_string()
        .into_string()
        .map_err(|_| format!("{flag} {raw} is not UTF-8"))
}

fn normalize_lexical(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();

    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }

    out
}

fn require_valid_id(id: &str, label: &str) -> Result<(), String> {
    if !object::is_valid_id(id) {
        return Err(format!("malformed {label}"));
    }
    Ok(())
}

async fn run_act(cfg: Config, cmd: ActCommand) -> Result<(), String> {
    let action = match cmd {
        ActCommand::Pin {
            session,
            target,
            note,
        } => DaemonAction::PinObject {
            session,
            target,
            note,
        },
        ActCommand::Unpin { session, object } => DaemonAction::UnpinObject { session, object },
        ActCommand::MuteOverlap {
            session_a,
            session_b,
        } => DaemonAction::MuteOverlap {
            sessions: [session_a, session_b],
        },
        ActCommand::UnmuteOverlap {
            session_a,
            session_b,
        } => DaemonAction::UnmuteOverlap {
            sessions: [session_a, session_b],
        },
        ActCommand::Supersede { donor, survivor } => {
            DaemonAction::MarkSuperseded { donor, survivor }
        }
        ActCommand::Unsupersede { donor } => DaemonAction::UnmarkSuperseded { donor },
        ActCommand::OpenUrl { url } => DaemonAction::OpenUrl { url },
        ActCommand::OpenEditor { path, line } => DaemonAction::OpenEditor {
            path: resolve_cli_path(&path, "path")?,
            line,
        },
        ActCommand::Prompt {
            session,
            text,
            id,
            steer,
        } => DaemonAction::SessionPrompt {
            session,
            text,
            id,
            deliver_as: Some(if steer {
                DeliveryMode::Steer
            } else {
                DeliveryMode::FollowUp
            }),
        },
        ActCommand::Abort { session } => DaemonAction::SessionAbort { session },
        ActCommand::Spawn {
            harness,
            cwd,
            prompt,
            workstream,
        } => {
            let kind = match harness.as_str() {
                "omp" => HarnessKind::Omp,
                "agy" | "antigravity" => HarnessKind::Antigravity,
                "gemini" => HarnessKind::Gemini,
                "claude" => HarnessKind::Claude,
                other => return Err(format!("unsupported ACP harness {other:?}")),
            };
            let resolved_cwd = if cwd.trim().is_empty() {
                if workstream.is_some() {
                    String::new()
                } else {
                    full_cwd(".")?
                }
            } else {
                full_cwd(&cwd)?
            };
            DaemonAction::AcpSpawn {
                harness: kind,
                cwd: resolved_cwd,
                prompt,
                workstream,
            }
        }
        ActCommand::SpawnWorktree {
            branch,
            cwd,
            path,
            harness,
            prompt,
            workstream,
        } => {
            let kind = match harness.as_str() {
                "omp" => HarnessKind::Omp,
                "agy" | "antigravity" => HarnessKind::Antigravity,
                "gemini" => HarnessKind::Gemini,
                "claude" => HarnessKind::Claude,
                other => return Err(format!("unsupported ACP harness {other:?}")),
            };
            let resolved_cwd = if cwd.trim().is_empty() {
                if workstream.is_some() {
                    String::new()
                } else {
                    full_cwd(".")?
                }
            } else {
                full_cwd(&cwd)?
            };
            let resolved_target = path
                .as_deref()
                .map(|p| resolve_cli_path(p, "--path"))
                .transpose()?;
            DaemonAction::SpawnWorktreeSession {
                source_cwd: resolved_cwd,
                branch,
                worktree_path: resolved_target,
                harness: kind,
                prompt,
                workstream,
            }
        }
        ActCommand::Resume { session, cwd } => DaemonAction::AcpResume {
            session,
            cwd: cwd.as_deref().map(full_cwd).transpose()?,
        },
        ActCommand::Fork {
            session,
            cwd,
            prompt,
        } => DaemonAction::AcpFork {
            session,
            cwd: cwd.as_deref().map(full_cwd).transpose()?,
            prompt,
        },
        ActCommand::CloseSession { session } => DaemonAction::AcpClose { session },
        ActCommand::Approve {
            session,
            request_id,
            option_id,
        } => DaemonAction::ResolvePermission {
            session,
            request_id,
            option_id,
        },
        ActCommand::Transform {
            draft,
            session,
            pipeline,
        } => DaemonAction::TransformPrompt {
            session,
            draft,
            pipeline,
            steps: Vec::new(),
        },
        ActCommand::Link { a, b, note } => DaemonAction::LinkNodes { a, b, note },
        ActCommand::Unlink { a, b } => DaemonAction::UnlinkNodes { a, b },
        ActCommand::Override {
            uri,
            title,
            short_summary,
            summary,
            phase,
            phase_reason,
            next_step,
            note,
        } => {
            let parsed_phase = phase.as_deref().map(parse_project_phase).transpose()?;

            DaemonAction::SetEntityOverride {
                uri,
                title,
                clear_title: false,
                topic: None,
                clear_topic: false,
                short_summary,
                clear_short_summary: false,
                summary,
                clear_summary: false,
                phase: parsed_phase,
                clear_phase: false,
                phase_reason,
                clear_phase_reason: false,
                next_step,
                clear_next_step: false,
                hue: None,
                clear_hue: false,
                note,
                clear_note: false,
                source: Some("cli".to_owned()),
            }
        }
        ActCommand::ClearOverride { uri } => DaemonAction::ClearEntityOverride { uri },
        ActCommand::Suggest {
            title,
            target,
            detail,
            bucket,
            action_json,
            action_label,
        } => {
            let parsed_bucket = bucket.as_deref().map(parse_suggestion_bucket).transpose()?;
            let action = action_json
                .as_deref()
                .map(|raw| {
                    serde_json::from_str::<serde_json::Value>(raw)
                        .map_err(|e| format!("invalid --action-json: {e}"))
                })
                .transpose()?;

            DaemonAction::CreateSuggestion {
                id: None,
                target_uri: target,
                bucket: parsed_bucket,
                kind: Some(SuggestionKind::Custom),
                title,
                detail,
                action,
                action_label,
                source: Some("cli".to_owned()),
            }
        }
        ActCommand::DismissSuggestion { id, delete } => {
            if delete {
                DaemonAction::DeleteSuggestion { id }
            } else {
                DaemonAction::UpdateSuggestion {
                    id,
                    title: None,
                    detail: None,
                    bucket: None,
                    kind: None,
                    status: Some(SuggestionStatus::Dismissed),
                    action: None,
                    clear_action: false,
                    action_label: None,
                }
            }
        }
        ActCommand::InvalidateCache { scope, id } => {
            let target = match scope.as_str() {
                "projects" | "allProjects" => CacheTarget::AllProjects,
                "dashboard" | "projectDashboard" => CacheTarget::ProjectDashboard {
                    project_id: id.ok_or("--id <project-id> is required for dashboard scope")?,
                },
                "session" | "sessionSummary" => CacheTarget::SessionSummary {
                    session_id: id.ok_or("--id <session-id> is required for session scope")?,
                },
                "all" | "allSummaries" => CacheTarget::AllSummaries,
                other => {
                    return Err(format!(
                        "unknown cache scope {other:?}: expected projects, dashboard, session, or all"
                    ));
                }
            };

            DaemonAction::InvalidateCache { target }
        }
    };
    run_action(cfg, action).await
}

fn parse_startable_harness(raw: &str) -> Result<HarnessKind, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "omp" => Ok(HarnessKind::Omp),
        "claude" => Ok(HarnessKind::Claude),
        "gemini" => Ok(HarnessKind::Gemini),
        "agy" | "antigravity" => Ok(HarnessKind::Antigravity),
        other => Err(format!(
            "unsupported orchestrator harness {other:?}: expected omp, claude, gemini, or agy"
        )),
    }
}

fn parse_project_phase(raw: &str) -> Result<ProjectPhase, String> {
    match raw.trim() {
        "needsYou" | "needs-you" => Ok(ProjectPhase::NeedsYou),
        "readyToShip" | "ready-to-ship" => Ok(ProjectPhase::ReadyToShip),
        "stalled" => Ok(ProjectPhase::Stalled),
        "likelyDone" | "likely-done" => Ok(ProjectPhase::LikelyDone),
        "inFlight" | "in-flight" => Ok(ProjectPhase::InFlight),
        other => Err(format!(
            "unknown phase {other:?}: expected needsYou, readyToShip, stalled, likelyDone, or inFlight"
        )),
    }
}

fn parse_suggestion_bucket(raw: &str) -> Result<SuggestionBucket, String> {
    match raw.trim() {
        "quickWin" | "quick-win" => Ok(SuggestionBucket::QuickWin),
        "readyToClose" | "ready-to-close" => Ok(SuggestionBucket::ReadyToClose),
        "missed" => Ok(SuggestionBucket::Missed),
        "insight" => Ok(SuggestionBucket::Insight),
        other => Err(format!(
            "unknown bucket {other:?}: expected quickWin, readyToClose, missed, or insight"
        )),
    }
}

async fn run_action(cfg: Config, action: DaemonAction) -> Result<(), String> {
    let body = serde_json::to_value(&action).map_err(|e| e.to_string())?;
    if let Some(reply) =
        daemon_request_async(cfg.state_dir.clone(), "POST", "/api/actions", Some(body)).await?
    {
        if (200..300).contains(&reply.status) {
            println!("{}", reply.body);
            return Ok(());
        }
        return Err(actions::error_message(&reply));
    }
    // When the daemon is not running, apply offline-capable curation and host
    // actions directly against the database or host binaries, matching the
    // daemon's input validation.
    match action {
        DaemonAction::OpenUrl { url } => {
            actions::open_external_url(&cfg.open, &url).await?;
            println!("{}", actions::ok_response(None, None));
            Ok(())
        }
        DaemonAction::OpenEditor { path, line } => {
            actions::open_editor(&cfg.editor, &path, line).await?;
            println!("{}", actions::ok_response(None, None));
            Ok(())
        }
        DaemonAction::PinObject {
            session,
            target,
            note,
        } => {
            require_valid_id(&session, "session id")?;
            let mut engine = Engine::open(cfg).await.map_err(|e| e.to_string())?;
            let id = engine.pin_object(&session, &target, note).await?;
            println!("{}", actions::ok_response(Some(id), None));
            Ok(())
        }
        DaemonAction::UnpinObject { session, object } => {
            require_valid_id(&session, "session id")?;
            let mut engine = Engine::open(cfg).await.map_err(|e| e.to_string())?;
            let _ = engine.unpin_object(&session, &object).await?;
            println!("{}", actions::ok_response(None, None));
            Ok(())
        }
        DaemonAction::MuteOverlap { sessions } => {
            require_valid_id(&sessions[0], "session id")?;
            require_valid_id(&sessions[1], "session id")?;
            if sessions[0] == sessions[1] {
                return Err("expected two distinct session ids".into());
            }
            let mut engine = Engine::open(cfg).await.map_err(|e| e.to_string())?;
            engine.mute_overlap(&sessions[0], &sessions[1]).await?;
            println!("{}", actions::ok_response(None, None));
            Ok(())
        }
        DaemonAction::UnmuteOverlap { sessions } => {
            require_valid_id(&sessions[0], "session id")?;
            require_valid_id(&sessions[1], "session id")?;
            if sessions[0] == sessions[1] {
                return Err("expected two distinct session ids".into());
            }
            let mut engine = Engine::open(cfg).await.map_err(|e| e.to_string())?;
            let _ = engine.unmute_overlap(&sessions[0], &sessions[1]).await?;
            println!("{}", actions::ok_response(None, None));
            Ok(())
        }
        DaemonAction::MarkSuperseded { donor, survivor } => {
            require_valid_id(&donor, "donor session id")?;
            require_valid_id(&survivor, "survivor session id")?;
            if donor == survivor {
                return Err("expected distinct donor and survivor ids".into());
            }
            let mut engine = Engine::open(cfg).await.map_err(|e| e.to_string())?;
            engine.mark_superseded(&donor, &survivor).await?;
            println!("{}", actions::ok_response(None, None));
            Ok(())
        }
        DaemonAction::UnmarkSuperseded { donor } => {
            require_valid_id(&donor, "session id")?;
            let mut engine = Engine::open(cfg).await.map_err(|e| e.to_string())?;
            let _ = engine.unmark_superseded(&donor).await?;
            println!("{}", actions::ok_response(None, None));
            Ok(())
        }
        DaemonAction::UpsertProject { id, name, hue } => {
            if let Some(ref pid) = id {
                require_valid_id(pid, "project id")?;
            }
            let mut engine = Engine::open(cfg).await.map_err(|e| e.to_string())?;
            let pid = engine.upsert_project(id, name, hue).await?;
            println!("{}", actions::ok_response(Some(pid), None));
            Ok(())
        }
        DaemonAction::DeleteProject { id } => {
            require_valid_id(&id, "project id")?;
            let mut engine = Engine::open(cfg).await.map_err(|e| e.to_string())?;
            let _ = engine.delete_project(&id).await?;
            println!("{}", actions::ok_response(None, None));
            Ok(())
        }
        DaemonAction::UpsertWorkstream {
            id,
            name,
            project_id,
            status,
            summary,
            decisions,
        } => {
            if let Some(ref wid) = id {
                require_valid_id(wid, "workstream id")?;
            }
            let mut engine = Engine::open(cfg).await.map_err(|e| e.to_string())?;
            let wid = engine
                .upsert_workstream(id, name, project_id, status, summary, decisions)
                .await?;
            println!("{}", actions::ok_response(Some(wid), None));
            Ok(())
        }
        DaemonAction::DeleteWorkstream { id } => {
            require_valid_id(&id, "workstream id")?;
            let mut engine = Engine::open(cfg).await.map_err(|e| e.to_string())?;
            let _ = engine.delete_workstream(&id).await?;
            println!("{}", actions::ok_response(None, None));
            Ok(())
        }
        DaemonAction::MoveSession {
            session,
            mut sessions,
            workstream_id,
        } => {
            if let Some(s) = session {
                sessions.push(s);
            }
            if sessions.is_empty() {
                return Err("expected at least one session id".into());
            }
            for s in &sessions {
                require_valid_id(s, "session id")?;
            }
            let mut engine = Engine::open(cfg).await.map_err(|e| e.to_string())?;
            engine
                .move_sessions_to_workstream(&sessions, workstream_id)
                .await?;
            println!("{}", actions::ok_response(None, None));
            Ok(())
        }
        DaemonAction::TriageMark { items, disposition } => {
            let pairs: Vec<(String, String)> = items
                .into_iter()
                .map(|it| (it.key, it.state_digest))
                .collect();
            let mut engine = Engine::open(cfg).await.map_err(|e| e.to_string())?;
            engine.mark_triage(&pairs, disposition).await?;
            println!("{}", actions::ok_response(None, None));
            Ok(())
        }
        DaemonAction::CreateWatch {
            id,
            session,
            text,
            repeat,
            evaluate_now,
        } => {
            require_valid_id(&session, "session id")?;
            if let Some(ref wid) = id {
                require_valid_id(wid, "watch id")?;
            }

            let text = text.trim().to_owned();

            if text.is_empty() {
                return Err("watch description cannot be empty".into());
            }

            if evaluate_now {
                return Err(
                    "switchboard serve is not running for this state directory; cannot evaluate watch offline"
                        .into(),
                );
            }

            let mut engine = Engine::open(cfg).await.map_err(|e| e.to_string())?;
            let snap = engine.refresh().await.map_err(|e| e.to_string())?;
            let runner = engine.runner();
            let (trigger, resolved_repeat) =
                watch::compile_watch(&text, &session, repeat, &snap, runner.as_ref()).await?;
            let probe = watch::Watch {
                id: "probe".into(),
                target_session: session.clone(),
                raw_text: text.clone(),
                trigger: trigger.clone(),
                repeat: resolved_repeat,
                status: watch::WatchStatus::Active,
                created_at: 0,
                updated_at: 0,
                baseline_fingerprint: None,
                last_evaluated_fingerprint: None,
                last_fired_fingerprint: None,
                last_reason: None,
                fire_count: 0,
            };
            let (_, baseline_fp) = watch::scope_snapshot_and_fingerprint(&probe, &snap);
            let created = engine
                .create_watch(
                    id,
                    session,
                    text,
                    trigger,
                    resolved_repeat,
                    Some(baseline_fp),
                    evaluate_now,
                )
                .await?;
            println!("{}", json!({ "ok": true, "watch": created }));
            Ok(())
        }
        DaemonAction::UpdateWatch {
            id,
            status,
            repeat,
            text,
            evaluate_now,
        } => {
            require_valid_id(&id, "watch id")?;
            if evaluate_now {
                return Err(
                    "switchboard serve is not running for this state directory; cannot evaluate watch offline"
                        .into(),
                );
            }
            let mut engine = Engine::open(cfg).await.map_err(|e| e.to_string())?;
            let snap = engine.refresh().await.map_err(|e| e.to_string())?;
            let Some(existing) = snap.graph.watches.iter().find(|w| w.id == id).cloned() else {
                return Err(format!("unknown watch {id}"));
            };
            let runner = engine.runner();
            let recompiled = match text.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty()) {
                Some(new_text) => {
                    let (trig, _) = watch::compile_watch(
                        &new_text,
                        &existing.target_session,
                        repeat.or(Some(existing.repeat)),
                        &snap,
                        runner.as_ref(),
                    )
                    .await?;
                    Some((new_text, trig))
                }
                None => None,
            };
            let mut probe = existing;
            if let Some((ref new_text, ref new_trigger)) = recompiled {
                probe.raw_text.clone_from(new_text);
                probe.trigger = new_trigger.clone();
            }
            let (_, current_fp) = watch::scope_snapshot_and_fingerprint(&probe, &snap);
            let updated = engine
                .patch_watch(
                    &id,
                    status,
                    repeat,
                    recompiled,
                    Some(current_fp),
                    evaluate_now,
                )
                .await?;
            println!("{}", json!({ "ok": true, "watch": updated }));
            Ok(())
        }
        DaemonAction::DeleteWatch { id } => {
            require_valid_id(&id, "watch id")?;
            let mut engine = Engine::open(cfg).await.map_err(|e| e.to_string())?;
            let _ = engine.delete_watch(&id).await?;
            println!("{}", actions::ok_response(None, None));
            Ok(())
        }
        DaemonAction::TransformPrompt {
            session,
            draft,
            pipeline,
            steps,
        } => {
            let transforms = cfg.transforms.clone();
            let mut engine = Engine::open(cfg).await.map_err(|e| e.to_string())?;
            let snap = engine.refresh().await.map_err(|e| e.to_string())?;
            let runner = engine.runner();
            let out = transform::run_transform_pipeline(
                runner.as_ref(),
                &transforms,
                session.as_deref(),
                &draft,
                pipeline.as_deref(),
                &steps,
                &snap,
            )
            .await?;
            println!(
                "{}",
                serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?
            );
            Ok(())
        }
        DaemonAction::LinkNodes { a, b, note } => {
            let mut engine = Engine::open(cfg).await.map_err(|e| e.to_string())?;
            let (a_uri, b_uri) = engine.link_nodes(&a, &b, note).await?;
            println!("{}", json!({ "ok": true, "a": a_uri, "b": b_uri }));
            Ok(())
        }
        DaemonAction::UnlinkNodes { a, b } => {
            let mut engine = Engine::open(cfg).await.map_err(|e| e.to_string())?;
            let removed = engine.unlink_nodes(&a, &b).await?;
            println!(
                "{}",
                actions::ok_response(
                    None,
                    Some(if removed { "unlinked" } else { "absent" }.into())
                )
            );
            Ok(())
        }
        DaemonAction::SetEntityOverride {
            uri,
            title,
            clear_title,
            topic,
            clear_topic,
            short_summary,
            clear_short_summary,
            summary,
            clear_summary,
            phase,
            clear_phase,
            phase_reason,
            clear_phase_reason,
            next_step,
            clear_next_step,
            hue,
            clear_hue,
            note,
            clear_note,
            source,
        } => {
            let mut engine = Engine::open(cfg).await.map_err(|e| e.to_string())?;
            let rec = engine
                .set_entity_override(EntityOverridePatch {
                    uri,
                    title,
                    clear_title,
                    topic,
                    clear_topic,
                    short_summary,
                    clear_short_summary,
                    summary,
                    clear_summary,
                    phase,
                    clear_phase,
                    phase_reason,
                    clear_phase_reason,
                    next_step,
                    clear_next_step,
                    hue,
                    clear_hue,
                    note,
                    clear_note,
                    source,
                })
                .await?;
            println!("{}", json!({ "ok": true, "override": rec }));
            Ok(())
        }
        DaemonAction::ClearEntityOverride { uri } => {
            let mut engine = Engine::open(cfg).await.map_err(|e| e.to_string())?;
            let removed = engine.clear_entity_override(&uri).await?;
            println!("{}", json!({ "ok": true, "removed": removed }));
            Ok(())
        }
        DaemonAction::UpdateProjectDashboard {
            project_id,
            overview,
            clear_overview,
            next_action,
            clear_next_action,
            status_points,
            clear_status_points,
            risks_or_missed,
            clear_risks_or_missed,
            source,
        } => {
            let mut engine = Engine::open(cfg).await.map_err(|e| e.to_string())?;
            let rec = engine
                .update_project_dashboard_override(ProjectDashboardPatch {
                    project_id,
                    overview,
                    clear_overview,
                    next_action,
                    clear_next_action,
                    status_points,
                    clear_status_points,
                    risks_or_missed,
                    clear_risks_or_missed,
                    source,
                })
                .await?;
            println!("{}", json!({ "ok": true, "override": rec }));
            Ok(())
        }
        DaemonAction::ClearProjectDashboardOverride { project_id } => {
            let mut engine = Engine::open(cfg).await.map_err(|e| e.to_string())?;
            let removed = engine.clear_project_dashboard_override(&project_id).await?;
            println!("{}", json!({ "ok": true, "removed": removed }));
            Ok(())
        }
        DaemonAction::CreateSuggestion {
            id,
            target_uri,
            bucket,
            kind,
            title,
            detail,
            action,
            action_label,
            source,
        } => {
            let mut engine = Engine::open(cfg).await.map_err(|e| e.to_string())?;
            let rec = engine
                .create_suggestion(SuggestionInput {
                    id,
                    target_uri,
                    bucket,
                    kind,
                    title,
                    detail,
                    action,
                    action_label,
                    source,
                })
                .await?;
            println!("{}", json!({ "ok": true, "suggestion": rec }));
            Ok(())
        }
        DaemonAction::UpdateSuggestion {
            id,
            title,
            detail,
            bucket,
            kind,
            status,
            action,
            clear_action,
            action_label,
        } => {
            let mut engine = Engine::open(cfg).await.map_err(|e| e.to_string())?;
            let rec = engine
                .update_suggestion(SuggestionPatch {
                    id,
                    title,
                    detail,
                    bucket,
                    kind,
                    status,
                    action,
                    clear_action,
                    action_label,
                })
                .await?;
            println!("{}", json!({ "ok": true, "suggestion": rec }));
            Ok(())
        }
        DaemonAction::DeleteSuggestion { id } => {
            let mut engine = Engine::open(cfg).await.map_err(|e| e.to_string())?;
            let removed = engine.delete_suggestion(&id).await?;
            println!("{}", json!({ "ok": true, "removed": removed }));
            Ok(())
        }
        DaemonAction::InvalidateCache { target } => {
            let mut engine = Engine::open(cfg).await.map_err(|e| e.to_string())?;
            let cleared = engine.invalidate_cache(target).await?;
            println!("{}", json!({ "ok": true, "cleared": cleared }));
            Ok(())
        }
        DaemonAction::UpsertProjectDiagram { .. }
        | DaemonAction::DeleteProjectDiagram { .. }
        | DaemonAction::FocusTerminal { .. }
        | DaemonAction::SessionPrompt { .. }
        | DaemonAction::BatchPrompt { .. }
        | DaemonAction::SessionAbort { .. }
        | DaemonAction::AcpSpawn { .. }
        | DaemonAction::SpawnWorktreeSession { .. }
        | DaemonAction::AcpResume { .. }
        | DaemonAction::AcpFork { .. }
        | DaemonAction::AcpClose { .. }
        | DaemonAction::BatchCloseAcp { .. }
        | DaemonAction::ReviewMark { .. }
        | DaemonAction::LeverageRead { .. }
        | DaemonAction::LeverageAnswer { .. }
        | DaemonAction::ResolvePermission { .. } => {
            Err("switchboard serve is not running for this state directory".into())
        }
    }
}

async fn run_watch(cfg: Config, cmd: WatchCommand) -> Result<(), String> {
    match cmd {
        WatchCommand::List => {
            if let Some(reply) =
                daemon_request_async(cfg.state_dir.clone(), "GET", "/api/watches", None).await?
            {
                if (200..300).contains(&reply.status) {
                    let val: serde_json::Value =
                        serde_json::from_str(&reply.body).map_err(|e| e.to_string())?;
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&val).map_err(|e| e.to_string())?
                    );
                    return Ok(());
                }
                return Err(actions::error_message(&reply));
            }
            let mut engine = Engine::open(cfg).await.map_err(|e| e.to_string())?;
            let snap = engine.refresh().await.map_err(|e| e.to_string())?;
            let payload = json!({
                "watches": snap.graph.watches,
                "events": snap.graph.watch_events,
            });
            println!(
                "{}",
                serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?
            );
            Ok(())
        }
        WatchCommand::Add {
            text,
            session,
            standing,
            evaluate_now,
        } => {
            run_action(
                cfg,
                DaemonAction::CreateWatch {
                    id: None,
                    session,
                    text,
                    repeat: standing.then_some(watch::WatchRepeat::Standing),
                    evaluate_now,
                },
            )
            .await
        }
        WatchCommand::Pause { id } => {
            run_action(
                cfg,
                DaemonAction::UpdateWatch {
                    id,
                    status: Some(watch::WatchStatus::Paused),
                    repeat: None,
                    text: None,
                    evaluate_now: false,
                },
            )
            .await
        }
        WatchCommand::Resume { id } => {
            run_action(
                cfg,
                DaemonAction::UpdateWatch {
                    id,
                    status: Some(watch::WatchStatus::Active),
                    repeat: None,
                    text: None,
                    evaluate_now: false,
                },
            )
            .await
        }
        WatchCommand::Check { id } => {
            run_action(
                cfg,
                DaemonAction::UpdateWatch {
                    id,
                    status: Some(watch::WatchStatus::Active),
                    repeat: None,
                    text: None,
                    evaluate_now: true,
                },
            )
            .await
        }
        WatchCommand::Rm { id } => run_action(cfg, DaemonAction::DeleteWatch { id }).await,
    }
}

/// The token travels in the fragment, which browsers do not send to servers
/// or keep in the address after the page has read it.
fn login_url(cfg: &Config, port: Option<u16>) -> Result<(), String> {
    let port = port
        .or_else(|| actions::daemon_port(&cfg.state_dir))
        .unwrap_or(8788);
    let token = auth::Token::load_or_create(&cfg.state_dir)
        .map_err(|err| format!("cannot set up the sign-in token: {err}"))?;
    println!("http://{HOST_NAME}:{port}/#token={}", token.as_str());
    Ok(())
}

async fn serve(cfg: Config, port: u16, poll: Duration) -> Result<(), String> {
    let token = auth::Token::load_or_create(&cfg.state_dir)
        .map_err(|err| format!("cannot set up the sign-in token: {err}"))?;
    let state_dir = cfg.state_dir.clone();
    let open_bin = cfg.open.clone();
    let editor_bin = cfg.editor.clone();
    let git_bin = cfg.git.clone();
    let trueflow_bin = cfg.trueflow.clone();
    let plans_dir = cfg.plans_dir.clone();
    let keymap = cfg.keymap.clone();
    let transforms = cfg.transforms.clone();
    let orchestrator_cfg = OrchestratorConfig {
        state_dir: state_dir.clone(),
        harness: cfg.orchestrator_harness,
        model: cfg.orchestrator_model.clone(),
        extra_cwd: cfg.orchestrator_cwd.clone(),
    };
    let acp_bins = AcpBinaries {
        omp: cfg.omp.clone(),
        agy: cfg.agy.clone(),
        gemini: cfg.gemini.clone(),
        claude_acp: cfg.claude_acp.clone(),
    };
    let command_probe = command_probe::CommandProbe::new(cfg.omp.clone());
    let mut engine = Engine::open(cfg).await.map_err(|e| e.to_string())?;
    let orchestrator =
        OrchestratorManager::new(orchestrator_cfg, engine.orchestrator_sessions_list());
    let (orchestrator_seq, _) = tokio_watch::channel(0u64);
    // After the engine: holding the database is what makes this the one
    // daemon of the state directory, and so the owner of its socket.
    let bridge = bridge::Bridge::new();
    bridge
        .listen(&state_dir)
        .map_err(|err| format!("cannot listen for sessions: {err}"))?;
    let acp = AcpHub::new(acp_bins);
    engine.attach_runtime(Arc::clone(&bridge), Arc::clone(&acp));
    engine.set_watched_open_ttl((poll.as_secs() as i64).clamp(1, 30));
    let runner = engine.runner().map(Arc::new);
    let project_runner = engine.project_runner().map(Arc::new);
    let suggester = engine.suggester().map(Arc::new);
    let first = engine.refresh().await.map_err(|e| e.to_string())?;

    let (listener, other) = bind_loopback(port).await?;
    let port = listener
        .local_addr()
        .map_err(|err| format!("cannot read the listening address: {err}"))?
        .port();
    if let Err(err) = actions::write_daemon_info(&state_dir, port) {
        eprintln!("cannot record daemon port: {err}");
    }
    let (version, _) = tokio_watch::channel(first.graph.version);
    let (jobs, mut pending_jobs) = mpsc::channel(8);
    let (stop, stopped) = tokio_watch::channel(false);
    let mut hosts: Vec<String> = [HOST_NAME, "localhost", "127.0.0.1", "[::1]"]
        .iter()
        .map(|host| format!("{host}:{port}"))
        .collect();

    if port == 80 {
        hosts.extend(
            [HOST_NAME, "localhost", "127.0.0.1", "[::1]"]
                .into_iter()
                .map(str::to_owned),
        );
    }

    let shared = Arc::new(http::AppState {
        snapshot: RwLock::new(first),
        history: RwLock::new(None),
        history_epoch: std::sync::atomic::AtomicU64::new(0),
        history_build: tokio::sync::Mutex::new(()),
        version,
        jobs,
        hosts,
        token,
        cookie: format!("switchboard-{port}"),
        bridge: Arc::clone(&bridge),
        acp: Arc::clone(&acp),
        command_probe,
        open_bin,
        editor_bin,
        git_bin,
        trueflow_bin,
        plans_dir,
        runner: runner.clone(),
        project_runner: project_runner.clone(),
        suggester,
        keymap,
        transforms,
        suggested: http::SuggestionCache::default(),
        dashboards: http::ProjectDashboardCache::default(),
        orchestrator,
        orchestrator_seq,
        state_dir: state_dir.clone(),
        stopped: stopped.clone(),
        reads: http::ReadPool::default(),
    });

    let app = http::router(Arc::clone(&shared));
    let mut servers = Vec::new();
    servers.push(tokio::spawn(serve_on(
        listener,
        app.clone(),
        stopped.clone(),
    )));
    if let Some(listener) = other {
        servers.push(tokio::spawn(serve_on(listener, app, stopped)));
    }
    println!("listening on http://{HOST_NAME}:{port}");

    let (answers, mut answered) = mpsc::channel(MODEL_CALLS);
    let (watch_tx, mut watch_rx) = mpsc::channel(16);
    let (review_tx, mut review_rx) = mpsc::channel(8);
    let mut calls = 0;
    start_asks(
        &mut engine,
        runner.as_ref(),
        project_runner.as_ref(),
        &answers,
        &mut calls,
    );
    start_watch_evals(&mut engine, runner.as_ref(), &shared, &watch_tx);
    start_reviews(&mut engine, &shared, &review_tx);

    let mut pins = bridge.take_pins();
    let mut ticks = tokio::time::interval(poll);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ticks.tick().await;
    // Coalesce follow-up full refreshes requested by rapid HTTP mutations or
    // bursts of session/ACP change signals.
    const MUTATION_REFRESH_COALESCE: Duration = Duration::from_millis(25);
    const SIGNAL_REFRESH_COALESCE: Duration = Duration::from_millis(50);
    let mut refresh_at: Option<tokio::time::Instant> = None;
    let schedule_refresh = |refresh_at: &mut Option<tokio::time::Instant>, delay: Duration| {
        let soon = tokio::time::Instant::now() + delay;
        *refresh_at = Some(refresh_at.map_or(soon, |prev| prev.min(soon)));
    };
    // Created once: a signal that arrives during a refresh must still be seen.
    let mut shutdown = std::pin::pin!(shutdown_signal());
    loop {
        tokio::select! {
            _ = ticks.tick() => {
                refresh_at = None;
                start_reviews(&mut engine, &shared, &review_tx);
                publish(&mut engine, &shared).await;
                start_asks(&mut engine, runner.as_ref(), project_runner.as_ref(), &answers, &mut calls);
                start_watch_evals(&mut engine, runner.as_ref(), &shared, &watch_tx);
            }
            () = async {
                match refresh_at {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => std::future::pending().await,
                }
            } => {
                refresh_at = None;
                start_reviews(&mut engine, &shared, &review_tx);
                publish(&mut engine, &shared).await;
                start_asks(&mut engine, runner.as_ref(), project_runner.as_ref(), &answers, &mut calls);
                start_watch_evals(&mut engine, runner.as_ref(), &shared, &watch_tx);
            }
            // A session finished a message or changed state: coalesce rapid
            // bursts.
            () = bridge.changed() => {
                schedule_refresh(&mut refresh_at, SIGNAL_REFRESH_COALESCE);
            }
            () = acp.changed() => {
                schedule_refresh(&mut refresh_at, SIGNAL_REFRESH_COALESCE);
            }
            Some((session, target)) = async {
                match pins.as_mut() {
                    Some(rx) => rx.recv().await,
                    None => std::future::pending().await,
                }
            } => {
                match engine.pin_object(&session, &target, None).await {
                    Ok(_) => {
                        shared.invalidate_history();
                        start_reviews(&mut engine, &shared, &review_tx);
                        publish_cached(&mut engine, &shared).await;
                        schedule_refresh(&mut refresh_at, MUTATION_REFRESH_COALESCE);
                    }
                    Err(err) => eprintln!("cannot pin {target:?} for {session}: {err}"),
                }
            }
            Some((digest, reply)) = answered.recv() => {
                calls -= 1;
                if let Err(err) = engine.answered(digest, reply).await {
                    eprintln!("cannot store a model reply: {err}");
                }
                start_reviews(&mut engine, &shared, &review_tx);
                publish_cached(&mut engine, &shared).await;
                start_asks(&mut engine, runner.as_ref(), project_runner.as_ref(), &answers, &mut calls);
                start_watch_evals(&mut engine, runner.as_ref(), &shared, &watch_tx);
            }
            Some(done) = watch_rx.recv() => {
                match engine.complete_watch_eval(done).await {
                    Ok(true) => {
                        refresh_at = None;
                        start_reviews(&mut engine, &shared, &review_tx);
                        publish(&mut engine, &shared).await;
                        start_asks(&mut engine, runner.as_ref(), project_runner.as_ref(), &answers, &mut calls);
                        start_watch_evals(&mut engine, runner.as_ref(), &shared, &watch_tx);
                    }
                    Ok(false) => {
                        // A freed concurrency slot may let queued watches start immediately.
                        start_watch_evals(&mut engine, runner.as_ref(), &shared, &watch_tx);
                    }
                    Err(err) => {
                        eprintln!("cannot record watch evaluation: {err}");
                        start_watch_evals(&mut engine, runner.as_ref(), &shared, &watch_tx);
                    }
                }
            }
            Some(done) = review_rx.recv() => {
                let changed = match done {
                    ReviewDone::Scanned { session, key, work } => {
                        engine.reviews.scanned(session, key, work)
                    }
                    ReviewDone::Read { job, started_at, reading } => {
                        let now = unix_seconds();
                        let kept = engine
                            .reviews
                            .finished(&engine.store, job, started_at, reading, now)
                            .await;
                        if let Err(err) = kept {
                            eprintln!("cannot store a leverage reading: {err}");
                        }
                        true
                    }
                };
                // Also when nothing changed: a scan that ended makes room
                // for the next.
                let started = start_reviews(&mut engine, &shared, &review_tx);
                if changed || started {
                    publish_cached(&mut engine, &shared).await;
                    start_asks(&mut engine, runner.as_ref(), project_runner.as_ref(), &answers, &mut calls);
                    start_watch_evals(&mut engine, runner.as_ref(), &shared, &watch_tx);
                }
            }
            Some(job) = pending_jobs.recv() => match job {
                http::EngineRequest::History { reply } => {
                    let built = engine.history().await.map_err(|e| e.to_string());
                    // The requester may have gone away; nothing is owed then.
                    drop(reply.send(built));
                }
                http::EngineRequest::Mutate { mutation, reply } => {
                    let needs_full_refresh = mutation_needs_full_refresh(&mutation);
                    let outcome = apply_mutation(&mut engine, *mutation).await;
                    if outcome.is_ok() {
                        shared.invalidate_history();
                        start_reviews(&mut engine, &shared, &review_tx);
                        publish_cached(&mut engine, &shared).await;
                        if needs_full_refresh {
                            schedule_refresh(&mut refresh_at, MUTATION_REFRESH_COALESCE);
                        } else {
                            start_asks(&mut engine, runner.as_ref(), project_runner.as_ref(), &answers, &mut calls);
                            start_watch_evals(&mut engine, runner.as_ref(), &shared, &watch_tx);
                        }
                    }
                    drop(reply.send(outcome));
                }
                http::EngineRequest::RefreshProjects { reply } => {
                    engine.bump_project_refresh();
                    publish_cached(&mut engine, &shared).await;
                    start_asks(&mut engine, runner.as_ref(), project_runner.as_ref(), &answers, &mut calls);
                    drop(reply.send(Ok(())));
                }
                http::EngineRequest::GetModelReply { digest, reply } => {
                    drop(reply.send(engine.cached_reply(&digest)));
                }
                http::EngineRequest::PutModelReply {
                    digest,
                    task,
                    body,
                    reply,
                } => {
                    let stored = engine
                        .store_model_reply(digest, task, body)
                        .await
                        .map_err(|e| e.to_string());
                    drop(reply.send(stored));
                }
            },
            () = &mut shutdown => break,
        }
    }

    // Close engine-loop receivers immediately so any in-flight HTTP handlers
    // waiting on `jobs` fail cleanly with ShuttingDown instead of deadlocking
    // graceful server shutdown.
    drop(pending_jobs);
    drop(pins);
    actions::remove_daemon_info(&state_dir);
    stop.send_replace(true);
    acp.shutdown_all().await;

    for mut server in servers {
        match tokio::time::timeout(Duration::from_secs(5), &mut server).await {
            Ok(Ok(())) => {}
            Ok(Err(err)) => eprintln!("server task failed: {err}"),
            Err(_) => {
                eprintln!("server shutdown timed out; aborting remaining connections");
                server.abort();
            }
        }
    }
    Ok(())
}

/// Rebuilds the graph and hands it to the page.
async fn apply_mutation(
    engine: &mut Engine,
    mutation: http::Mutation,
) -> Result<serde_json::Value, String> {
    match mutation {
        http::Mutation::PinObject {
            session,
            target,
            note,
        } => {
            let id = engine.pin_object(&session, &target, note).await?;
            Ok(actions::ok_response(Some(id), None))
        }
        http::Mutation::PinObjects { pins } => {
            let ids = engine.pin_objects(&pins).await?;
            Ok(json!({ "ok": true, "ids": ids }))
        }
        http::Mutation::UnpinObject { session, object } => {
            let removed = engine.unpin_object(&session, &object).await?;
            Ok(actions::ok_response(
                None,
                Some(if removed { "unpinned" } else { "absent" }.into()),
            ))
        }
        http::Mutation::MuteOverlap { sessions } => {
            engine.mute_overlap(&sessions[0], &sessions[1]).await?;
            Ok(actions::ok_response(None, None))
        }
        http::Mutation::UnmuteOverlap { sessions } => {
            let _ = engine.unmute_overlap(&sessions[0], &sessions[1]).await?;
            Ok(actions::ok_response(None, None))
        }
        http::Mutation::MarkSuperseded { donor, survivor } => {
            engine.mark_superseded(&donor, &survivor).await?;
            Ok(actions::ok_response(None, None))
        }
        http::Mutation::UnmarkSuperseded { donor } => {
            let _ = engine.unmark_superseded(&donor).await?;
            Ok(actions::ok_response(None, None))
        }
        http::Mutation::UpsertProject { id, name, hue } => {
            let pid = engine.upsert_project(id, name, hue).await?;
            Ok(actions::ok_response(Some(pid), None))
        }
        http::Mutation::DeleteProject { id } => {
            let _ = engine.delete_project(&id).await?;
            Ok(actions::ok_response(None, None))
        }
        http::Mutation::UpsertWorkstream {
            id,
            name,
            project_id,
            status,
            summary,
            decisions,
        } => {
            let wid = engine
                .upsert_workstream(id, name, project_id, status, summary, decisions)
                .await?;
            Ok(actions::ok_response(Some(wid), None))
        }
        http::Mutation::DeleteWorkstream { id } => {
            let _ = engine.delete_workstream(&id).await?;
            Ok(actions::ok_response(None, None))
        }
        http::Mutation::MoveSession {
            sessions,
            workstream_id,
        } => {
            engine
                .move_sessions_to_workstream(&sessions, workstream_id)
                .await?;
            Ok(actions::ok_response(None, None))
        }
        http::Mutation::TriageMark { items, disposition } => {
            engine.mark_triage(&items, disposition).await?;
            Ok(actions::ok_response(None, None))
        }
        http::Mutation::CreateWatch {
            id,
            target_session,
            raw_text,
            trigger,
            repeat,
            baseline_fingerprint,
            evaluate_now,
        } => {
            let created = engine
                .create_watch(
                    id,
                    target_session,
                    raw_text,
                    trigger,
                    repeat,
                    baseline_fingerprint,
                    evaluate_now,
                )
                .await?;
            Ok(json!({ "ok": true, "watch": created }))
        }
        http::Mutation::PatchWatch {
            id,
            status,
            repeat,
            recompiled,
            current_fingerprint,
            evaluate_now,
        } => {
            let updated = engine
                .patch_watch(
                    &id,
                    status,
                    repeat,
                    recompiled,
                    current_fingerprint,
                    evaluate_now,
                )
                .await?;
            Ok(json!({ "ok": true, "watch": updated }))
        }
        http::Mutation::DeleteWatch { id } => {
            let _ = engine.delete_watch(&id).await?;
            Ok(actions::ok_response(None, None))
        }
        http::Mutation::LinkNodes { a, b, note } => {
            let (a_uri, b_uri) = engine.link_nodes(&a, &b, note).await?;
            Ok(json!({ "ok": true, "a": a_uri, "b": b_uri }))
        }
        http::Mutation::UnlinkNodes { a, b } => {
            let removed = engine.unlink_nodes(&a, &b).await?;
            Ok(actions::ok_response(
                None,
                Some(if removed { "unlinked" } else { "absent" }.into()),
            ))
        }
        http::Mutation::AskReading {
            subject,
            session,
            again,
        } => {
            let asked = engine.reviews.ask(subject, session, again);
            Ok(json!({ "ok": true, "asked": asked }))
        }
        http::Mutation::AnswerFlag {
            reading,
            read_at,
            flag,
            answer,
        } => {
            engine
                .reviews
                .answer(&engine.store, &reading, read_at, flag, answer)
                .await?;
            Ok(actions::ok_response(None, None))
        }
        http::Mutation::ReviewMarked { worktree } => {
            engine.reviews.touch(&worktree);
            Ok(actions::ok_response(None, None))
        }
        http::Mutation::SetEntityOverride { patch } => {
            let rec = engine.set_entity_override(patch).await?;
            Ok(json!({ "ok": true, "override": rec }))
        }
        http::Mutation::ClearEntityOverride { uri } => {
            let removed = engine.clear_entity_override(&uri).await?;
            Ok(json!({ "ok": true, "removed": removed }))
        }
        http::Mutation::UpdateProjectDashboard { patch } => {
            let rec = engine.update_project_dashboard_override(patch).await?;
            Ok(json!({ "ok": true, "override": rec }))
        }
        http::Mutation::ClearProjectDashboardOverride { project_id } => {
            let removed = engine.clear_project_dashboard_override(&project_id).await?;
            Ok(json!({ "ok": true, "removed": removed }))
        }
        http::Mutation::UpsertProjectDiagram {
            project_id,
            index,
            match_title,
            diagram,
            base_diagrams,
            source,
        } => {
            let rec = engine
                .upsert_project_diagram(
                    &project_id,
                    index,
                    match_title.as_deref(),
                    diagram,
                    base_diagrams,
                    source,
                )
                .await?;

            Ok(json!({ "ok": true, "override": rec }))
        }
        http::Mutation::DeleteProjectDiagram {
            project_id,
            index,
            title,
            base_diagrams,
        } => {
            let removed = engine
                .delete_project_diagram(&project_id, index, title.as_deref(), base_diagrams)
                .await?;

            Ok(json!({ "ok": true, "removed": removed }))
        }
        http::Mutation::InvalidateCache { target } => {
            let cleared = engine.invalidate_cache(target).await?;
            Ok(json!({ "ok": true, "cleared": cleared }))
        }
        http::Mutation::CreateSuggestion { input } => {
            let rec = engine.create_suggestion(input).await?;
            Ok(json!({ "ok": true, "suggestion": rec }))
        }
        http::Mutation::UpdateSuggestion { patch } => {
            let rec = engine.update_suggestion(patch).await?;
            Ok(json!({ "ok": true, "suggestion": rec }))
        }
        http::Mutation::DeleteSuggestion { id } => {
            let removed = engine.delete_suggestion(&id).await?;
            Ok(json!({ "ok": true, "removed": removed }))
        }
        http::Mutation::RecordOrchestratorSession { record } => {
            engine.record_orchestrator_session(record).await?;
            Ok(actions::ok_response(None, None))
        }
        http::Mutation::SetActiveOrchestratorSession { session_id } => {
            engine
                .set_active_orchestrator_session(session_id.as_deref())
                .await?;

            Ok(actions::ok_response(None, None))
        }
    }
}

fn mutation_needs_full_refresh(mutation: &http::Mutation) -> bool {
    match mutation {
        http::Mutation::PinObject { .. }
        | http::Mutation::PinObjects { .. }
        | http::Mutation::LinkNodes { .. } => true,
        http::Mutation::CreateWatch { evaluate_now, .. }
        | http::Mutation::PatchWatch { evaluate_now, .. } => *evaluate_now,
        http::Mutation::UnpinObject { .. }
        | http::Mutation::MuteOverlap { .. }
        | http::Mutation::UnmuteOverlap { .. }
        | http::Mutation::MarkSuperseded { .. }
        | http::Mutation::UnmarkSuperseded { .. }
        | http::Mutation::UpsertProject { .. }
        | http::Mutation::DeleteProject { .. }
        | http::Mutation::UpsertWorkstream { .. }
        | http::Mutation::DeleteWorkstream { .. }
        | http::Mutation::MoveSession { .. }
        | http::Mutation::TriageMark { .. }
        | http::Mutation::DeleteWatch { .. }
        | http::Mutation::UnlinkNodes { .. }
        | http::Mutation::AskReading { .. }
        | http::Mutation::AnswerFlag { .. }
        | http::Mutation::ReviewMarked { .. }
        | http::Mutation::SetEntityOverride { .. }
        | http::Mutation::ClearEntityOverride { .. }
        | http::Mutation::UpdateProjectDashboard { .. }
        | http::Mutation::ClearProjectDashboardOverride { .. }
        | http::Mutation::UpsertProjectDiagram { .. }
        | http::Mutation::DeleteProjectDiagram { .. }
        | http::Mutation::InvalidateCache { .. }
        | http::Mutation::CreateSuggestion { .. }
        | http::Mutation::UpdateSuggestion { .. }
        | http::Mutation::DeleteSuggestion { .. }
        | http::Mutation::RecordOrchestratorSession { .. }
        | http::Mutation::SetActiveOrchestratorSession { .. } => false,
    }
}

fn store_snapshot(shared: &http::AppState, snapshot: Arc<engine::Snapshot>) {
    let version = snapshot.graph.version;
    *shared.snapshot.write().unwrap_or_else(|e| e.into_inner()) = snapshot;
    let changed = shared.version.send_if_modified(|held| {
        let changed = *held != version;
        *held = version;
        changed
    });

    if changed {
        shared
            .history_epoch
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    }
}

async fn publish(engine: &mut Engine, shared: &http::AppState) {
    match engine.refresh().await {
        Ok(snapshot) => store_snapshot(shared, snapshot),
        Err(err) => eprintln!("refresh failed: {err}"),
    }
}

async fn publish_cached(engine: &mut Engine, shared: &http::AppState) {
    match engine.refresh_cached().await {
        Ok(snapshot) => store_snapshot(shared, snapshot),
        Err(err) => eprintln!("cached refresh failed: {err}"),
    }
}

/// Starts the questions the latest build wants answered, up to the limit.
fn start_asks(
    engine: &mut Engine,
    runner: Option<&Arc<llm::LlmRunner>>,
    project_runner: Option<&Arc<llm::LlmRunner>>,
    answers: &mpsc::Sender<(String, Result<String, String>)>,
    calls: &mut usize,
) {
    let Some(runner) = runner else { return };

    for PendingAsk {
        digest,
        slot,
        prompt,
    } in engine.next_asks(MODEL_CALLS - *calls)
    {
        *calls += 1;
        let chosen = match slot {
            ModelSlot::Main => Arc::clone(runner),
            ModelSlot::Project => Arc::clone(project_runner.unwrap_or(runner)),
        };
        let answers = answers.clone();
        tokio::spawn(async move {
            let reply = llm::ask(&chosen, &prompt).await;
            // The daemon may be shutting down; the reply is then not needed.
            drop(answers.send((digest, reply)).await);
        });
    }
}

/// What a task of the review queue came to.
enum ReviewDone {
    Scanned {
        session: String,
        key: review_queue::ScanKey,
        work: Option<review_queue::SessionWork>,
    },
    Read {
        job: review_queue::Job,
        started_at: i64,
        reading: leverage::LeverageRun,
    },
}

/// Starts the scans the review queue is due, and the next reading when
/// none is under way, on background tasks. Returns whether a reading was
/// started. It comes before a publish, so that the graph that goes out
/// says what is being read; the sessions it goes by are those of the
/// graph before, which a new session joins one look later.
fn start_reviews(
    engine: &mut Engine,
    shared: &Arc<http::AppState>,
    done: &mpsc::Sender<ReviewDone>,
) -> bool {
    let snapshot = Arc::clone(&shared.snapshot.read().unwrap_or_else(|e| e.into_inner()));
    for (session, key) in engine.reviews.due_scans(&snapshot.graph.sessions) {
        let (shared, snapshot, done) = (Arc::clone(shared), Arc::clone(&snapshot), done.clone());
        tokio::spawn(async move {
            let scanned = session.clone();
            // The scan runs in a task of its own, so that one that panics
            // still ends: its session would otherwise count as being
            // scanned until the daemon stops.
            let scan = tokio::spawn(async move {
                let tools = review::Tools {
                    git: &shared.git_bin,
                    trueflow: &shared.trueflow_bin,
                };
                review_queue::scan(&tools, &snapshot, &scanned).await
            });
            let work = scan.await.unwrap_or_else(|err| {
                eprintln!("the scan of the commits of {session} stopped: {err}");
                None
            });
            // The daemon may be shutting down; the scan is then not needed.
            drop(done.send(ReviewDone::Scanned { session, key, work }).await);
        });
    }
    let now = u64::try_from(unix_seconds())
        .unwrap_or(0)
        .saturating_mul(1000);
    let Some(started) = engine.reviews.next_reading(&snapshot.graph.sessions, now) else {
        return false;
    };
    let done = done.clone();
    tokio::spawn(async move {
        let review_queue::StartedJob {
            job,
            readers,
            earlier,
            at,
        } = started;
        let subject = job.subject.clone();
        // In a task of its own, as a scan is: while a reading counts as
        // under way no other starts.
        let read = tokio::spawn(async move { readers.read(&subject, &earlier).await });
        let reading = read.await.unwrap_or_else(|err| {
            eprintln!("the reading for {} stopped: {err}", job.session);

            leverage::LeverageRun {
                readers: Vec::new(),
                outcome: leverage::Outcome::Failed {
                    why: "the reading stopped before it ended".to_owned(),
                },
            }
        });
        let read = ReviewDone::Read {
            job,
            started_at: at,
            reading,
        };
        drop(done.send(read).await);
    });
    true
}

/// Maximum concurrent in-flight watch evaluations.
const WATCH_EVAL_CALLS: usize = 4;

/// Starts due edge-triggered watch evaluations on background tasks.
fn start_watch_evals(
    engine: &mut Engine,
    runner: Option<&Arc<llm::LlmRunner>>,
    shared: &Arc<http::AppState>,
    watch_tx: &mpsc::Sender<watch::WatchEvalFinished>,
) {
    let snap = Arc::clone(&shared.snapshot.read().unwrap_or_else(|e| e.into_inner()));
    for due in engine.due_watch_evaluations(&snap, WATCH_EVAL_CALLS) {
        let runner = runner.cloned();
        let shared = Arc::clone(shared);
        let snap = Arc::clone(&snap);
        let tx = watch_tx.clone();
        tokio::spawn(async move {
            let watch_id = due.watch.id.clone();
            let fingerprint = due.fingerprint.clone();
            let generation = due.generation;
            // Run evaluation and delivery in an inner task so a panic still
            // reports completion and clears `watches_in_flight`.
            let eval = tokio::spawn(async move {
                let outcome = match watch::evaluate_watch(
                    runner.as_deref(),
                    &due.watch,
                    &snap,
                    &due.state_text,
                )
                .await
                {
                    Ok(outcome) => outcome,
                    Err(err) => {
                        eprintln!("watch evaluation for {} failed: {err}", due.watch.id);
                        return watch::WatchEvalResult::Aborted;
                    }
                };
                let still_active = shared
                    .snapshot
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .graph
                    .watches
                    .iter()
                    .any(|w| {
                        w.id == due.watch.id
                            && w.status == watch::WatchStatus::Active
                            && w.updated_at == due.watch.updated_at
                    });
                let delivery = if outcome.triggered && still_active {
                    let prompt_id = format!("watch-{}-{}", due.watch.id, due.watch.fire_count + 1);
                    Some(
                        http::deliver_watch_prompt(
                            &shared,
                            &due.watch.target_session,
                            outcome.prompt.clone(),
                            prompt_id,
                        )
                        .await,
                    )
                } else {
                    None
                };
                watch::WatchEvalResult::Evaluated { outcome, delivery }
            });
            let result = eval.await.unwrap_or_else(|err| {
                eprintln!("watch evaluation for {watch_id} stopped: {err}");
                watch::WatchEvalResult::Aborted
            });
            drop(
                tx.send(watch::WatchEvalFinished {
                    watch_id,
                    fingerprint,
                    generation,
                    result,
                })
                .await,
            );
        });
    }
}

async fn serve_on(
    listener: TcpListener,
    app: axum::Router,
    mut stopped: tokio_watch::Receiver<bool>,
) {
    let served = axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            // A closed channel means the daemon is gone, which also means stop.
            while !*stopped.borrow_and_update() && stopped.changed().await.is_ok() {}
        })
        .await;
    if let Err(err) = served {
        eprintln!("server stopped: {err}");
    }
}

async fn shutdown_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    match signal(SignalKind::terminate()) {
        Ok(mut terminate) => {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = terminate.recv() => {}
            }
        }
        Err(err) => {
            eprintln!("cannot watch SIGTERM: {err}");
            if let Err(err) = tokio::signal::ctrl_c().await {
                eprintln!("cannot watch SIGINT: {err}");
                std::future::pending::<()>().await;
            }
        }
    }
}

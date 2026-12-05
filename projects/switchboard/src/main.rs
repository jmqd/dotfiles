//! Maps live omp sessions to the pull requests, issues and threads they touch,
//! and serves the result as a local web page.

mod acp;
mod actions;
mod artifact;
mod auth;
mod conversation;
mod discover;
mod engine;
mod github;
mod harness;
mod http;
mod keymap;
mod links;
mod model;
mod object;
mod refs;
mod relate;
mod review;
mod run;
mod store;
mod svg;
mod think;
mod transcript;
mod worktree;

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::{ExitCode, Stdio};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use clap::{Args, Parser, Subcommand};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};

use crate::acp::{AcpBinaries, AcpHub, DeliveryMode};
use crate::actions::DaemonAction;
use crate::discover::Root;
use crate::engine::{Config, Engine};
use crate::harness::HarnessKind;
use crate::keymap::{BindingOverride, KeymapConfig, KeymapPreset};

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
    /// Directory for the database [default: $XDG_STATE_HOME/switchboard]
    #[arg(long, global = true)]
    state_dir: Option<PathBuf>,
    /// omp agent directory holding `sessions/`; repeatable
    /// [default: ~/.omp/agent and every ~/.omp/profiles/*/agent]
    #[arg(long, global = true)]
    agent_dir: Vec<PathBuf>,
    /// Agent directory whose sessions have no ownership lease; repeatable
    /// [default: ~/.pi/agent]
    #[arg(long, global = true)]
    archive_dir: Vec<PathBuf>,
    /// Claude Code directory holding `projects/`; repeatable [default: ~/.claude]
    #[arg(long, global = true)]
    claude_dir: Vec<PathBuf>,
    /// Antigravity CLI directory holding `brain/`; repeatable
    /// [default: ~/.gemini/antigravity-cli]
    #[arg(long, global = true)]
    agy_dir: Vec<PathBuf>,
    /// Gemini CLI directory holding `tmp/`; repeatable [default: ~/.gemini]
    #[arg(long, global = true)]
    gemini_dir: Vec<PathBuf>,
    /// Codex directory holding `sessions/`; repeatable [default: ~/.codex]
    #[arg(long, global = true)]
    codex_dir: Vec<PathBuf>,
    /// The omp executable, asked which sessions are open
    #[arg(long, global = true, default_value = "omp")]
    omp_bin: PathBuf,
    /// The Antigravity CLI executable (`agy acp`)
    #[arg(long, global = true, default_value = "agy")]
    agy_bin: PathBuf,
    /// The Gemini CLI executable (`gemini --acp`)
    #[arg(long, global = true, default_value = "gemini")]
    gemini_bin: PathBuf,
    /// The Claude Code executable, asked which sessions are open
    #[arg(long, global = true, default_value = "claude")]
    claude_bin: PathBuf,
    /// The Claude ACP adapter executable
    #[arg(long, global = true, default_value = "claude-code-acp")]
    claude_acp_bin: PathBuf,
    /// `lsof`, asked which lock and rollout files are open
    #[arg(long, global = true, default_value = "lsof")]
    lsof_bin: PathBuf,
    /// The GitHub CLI, asked for titles and states
    #[arg(long, global = true, default_value = "gh")]
    gh_bin: PathBuf,
    #[arg(long, global = true, default_value = "git")]
    git_bin: PathBuf,
    /// trueflow, asked which blocks of a session's work have no approval
    #[arg(long, global = true, default_value = "trueflow")]
    trueflow_bin: PathBuf,
    /// Host opener for external URLs [default: /usr/bin/open on macOS, xdg-open on Linux]
    #[arg(long, global = true)]
    open_bin: Option<PathBuf>,
    /// Editor client for local file jumps
    #[arg(long, global = true, default_value = "emacsclient")]
    editor_bin: PathBuf,
    /// Do not look objects up on GitHub
    #[arg(long, global = true)]
    no_network: bool,
    // Stored rows are kept for the history window and a month more. The bound
    // keeps that sum inside what a timestamp can hold: past it the cutoff
    // wrapped around and the daily cleaning removed every row.
    /// Days the history list reaches back, at most 36500
    #[arg(long, global = true, default_value_t = 7, value_parser = clap::value_parser!(u64).range(..=36_500))]
    history_days: u64,
    /// Model that writes summaries, groups sessions and infers Slack threads
    #[arg(long, global = true, default_value = "anthropic/claude-opus-5-5:low")]
    model: String,
    /// Do not call the model
    #[arg(long, global = true)]
    no_llm: bool,
    /// Modal directional keymap preset (`hjkl` default; `ijkl` binds Shift-I to insert)
    #[arg(long, global = true, value_enum, default_value_t = KeymapPreset::Hjkl)]
    keymap: KeymapPreset,
    /// Override a key binding (`normal:<keys>=<cmd>` or `leader:<keys>=<cmd>`; `=none` unbinds)
    #[arg(long = "bind", global = true)]
    bindings: Vec<BindingOverride>,
}

#[derive(Subcommand)]
enum Command {
    /// Serve the page on loopback until stopped.
    Serve {
        #[arg(long, default_value_t = 8788)]
        port: u16,
        /// Seconds between looks at the session files
        #[arg(long, default_value_t = 5, value_parser = clap::value_parser!(u64).range(1..))]
        poll_seconds: u64,
    },
    /// Print the graph as JSON once.
    Dump {
        /// Only this session (id or unique prefix) and its objects.
        #[arg(long)]
        session: Option<String>,
        /// Print recent sessions that are not open instead of the open ones.
        #[arg(long)]
        history: bool,
    },
    /// Print the address that signs a browser in to the page.
    LoginUrl {
        /// Port the daemon serves on
        #[arg(long, default_value_t = 8788)]
        port: u16,
    },
    /// Open Switchboard, signed in, in a dedicated app window (or browser).
    Open {
        /// Port the daemon serves on [default: running daemon port or 8788]
        #[arg(long)]
        port: Option<u16>,
    },
    /// Run a session, curation or host action through the daemon.
    Act {
        #[command(subcommand)]
        action: ActCommand,
    },
}

#[derive(Subcommand)]
enum ActCommand {
    /// Pin a PR, issue, commit, Slack thread or URL to a session.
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
    /// Spawn a new ACP-hosted session (`omp`, `agy`, `gemini` or `claude`).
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
    /// Create a sibling git worktree on `branch` and spawn an ACP session inside it.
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
    /// Resume a closed session under Switchboard's ACP client.
    Resume {
        session: String,
        #[arg(long)]
        cwd: Option<String>,
    },
    /// Fork a session into a new ACP-hosted session.
    Fork {
        session: String,
        #[arg(long)]
        cwd: Option<String>,
        #[arg(long)]
        prompt: Option<String>,
    },
    /// Close an ACP-hosted session.
    CloseSession { session: String },
    /// Answer a pending ACP permission request.
    Approve {
        session: String,
        request_id: String,
        option_id: String,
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
        None => std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .filter(|dir| dir.is_absolute())
            .unwrap_or_else(|| home.join(".local/state"))
            .join("switchboard"),
    };
    Ok(Config {
        roots,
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
        network: !common.no_network,
        history: Duration::from_secs(common.history_days.saturating_mul(24 * 60 * 60)),
        model: (!common.no_llm).then_some(common.model),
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

async fn dump(cfg: Config, session: Option<&str>, history: bool) -> Result<(), String> {
    let state_dir = cfg.state_dir.clone();
    let mut engine = match Engine::open(cfg).await {
        Ok(engine) => engine,
        Err(store::Error::Locked) => {
            return dump_via_daemon(&state_dir, session, history);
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
        for _ in 0..DUMP_ROUNDS {
            let asks = engine.next_asks(usize::MAX);
            if asks.is_empty() {
                break;
            }
            for (digest, prompt) in asks {
                let reply = model::ask(&runner, &prompt).await;
                engine
                    .answered(digest, reply)
                    .await
                    .map_err(|e| e.to_string())?;
            }
            snapshot = engine.refresh().await.map_err(|e| e.to_string())?;
        }
    }
    let mut graph = snapshot.graph.clone();
    if let Some(wanted) = session {
        let scope = if history { "recent" } else { "open" };
        graph.sessions.retain(|s| s.id.starts_with(wanted));
        match graph.sessions.len() {
            1 => {}
            0 => return Err(format!("no {scope} session matches {wanted}")),
            many => return Err(format!("{many} {scope} sessions match {wanted}")),
        }
        graph.objects.retain(|object| {
            graph.sessions[0]
                .objects
                .iter()
                .any(|edge| edge.object == object.id)
        });
        let sid = graph.sessions[0].id.clone();
        graph.worktrees.retain(|wt| wt.sessions.contains(&sid));
        graph.artifacts.retain(|art| art.sessions.contains(&sid));
    }
    let json = serde_json::to_string_pretty(&graph).map_err(|e| e.to_string())?;
    println!("{json}");
    Ok(())
}

fn dump_via_daemon(state_dir: &Path, session: Option<&str>, history: bool) -> Result<(), String> {
    let path = if history {
        "/api/history"
    } else {
        "/api/graph"
    };
    let Some(reply) = actions::daemon_request(state_dir, HOST_NAME, "GET", path, None)? else {
        return Err(store::Error::Locked.to_string());
    };
    if reply.status != 200 {
        return Err(actions::error_message(&reply));
    }
    let mut graph: serde_json::Value =
        serde_json::from_str(&reply.body).map_err(|e| e.to_string())?;
    if let Some(wanted) = session {
        let scope = if history { "recent" } else { "open" };
        let sessions = graph
            .get_mut("sessions")
            .and_then(serde_json::Value::as_array_mut)
            .ok_or("daemon graph missing sessions")?;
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
        let kept: std::collections::HashSet<String> = sessions[0]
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
                    .is_some_and(|id| kept.contains(id))
            });
        }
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
        ActCommand::OpenEditor { path, line } => DaemonAction::OpenEditor { path, line },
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
            let resolved_cwd = if cwd.trim().is_empty() && workstream.is_some() {
                String::new()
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
            DaemonAction::SpawnWorktreeSession {
                source_cwd: resolved_cwd,
                branch,
                worktree_path: path,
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
    };
    let body = serde_json::to_value(&action).map_err(|e| e.to_string())?;
    if let Some(reply) = actions::daemon_request(
        &cfg.state_dir,
        HOST_NAME,
        "POST",
        "/api/actions",
        Some(&body),
    )? {
        if (200..300).contains(&reply.status) {
            println!("{}", reply.body);
            return Ok(());
        }
        return Err(actions::error_message(&reply));
    }
    // When the daemon is not running, apply offline-capable curation and host
    // actions directly against the database or host binaries.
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
            let mut engine = Engine::open(cfg).await.map_err(|e| e.to_string())?;
            let id = engine.pin_object(&session, &target, note).await?;
            println!("{}", actions::ok_response(Some(id), None));
            Ok(())
        }
        DaemonAction::UnpinObject { session, object } => {
            let mut engine = Engine::open(cfg).await.map_err(|e| e.to_string())?;
            let _ = engine.unpin_object(&session, &object).await?;
            println!("{}", actions::ok_response(None, None));
            Ok(())
        }
        DaemonAction::MuteOverlap { sessions } => {
            let mut engine = Engine::open(cfg).await.map_err(|e| e.to_string())?;
            engine.mute_overlap(&sessions[0], &sessions[1]).await?;
            println!("{}", actions::ok_response(None, None));
            Ok(())
        }
        DaemonAction::UnmuteOverlap { sessions } => {
            let mut engine = Engine::open(cfg).await.map_err(|e| e.to_string())?;
            let _ = engine.unmute_overlap(&sessions[0], &sessions[1]).await?;
            println!("{}", actions::ok_response(None, None));
            Ok(())
        }
        DaemonAction::MarkSuperseded { donor, survivor } => {
            let mut engine = Engine::open(cfg).await.map_err(|e| e.to_string())?;
            engine.mark_superseded(&donor, &survivor).await?;
            println!("{}", actions::ok_response(None, None));
            Ok(())
        }
        DaemonAction::UnmarkSuperseded { donor } => {
            let mut engine = Engine::open(cfg).await.map_err(|e| e.to_string())?;
            let _ = engine.unmark_superseded(&donor).await?;
            println!("{}", actions::ok_response(None, None));
            Ok(())
        }
        DaemonAction::UpsertProject { id, name, hue } => {
            let mut engine = Engine::open(cfg).await.map_err(|e| e.to_string())?;
            let pid = engine.upsert_project(id, name, hue).await?;
            println!("{}", actions::ok_response(Some(pid), None));
            Ok(())
        }
        DaemonAction::DeleteProject { id } => {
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
            let mut engine = Engine::open(cfg).await.map_err(|e| e.to_string())?;
            let wid = engine
                .upsert_workstream(id, name, project_id, status, summary, decisions)
                .await?;
            println!("{}", actions::ok_response(Some(wid), None));
            Ok(())
        }
        DaemonAction::DeleteWorkstream { id } => {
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
            let mut engine = Engine::open(cfg).await.map_err(|e| e.to_string())?;
            engine
                .move_sessions_to_workstream(&sessions, workstream_id)
                .await?;
            println!("{}", actions::ok_response(None, None));
            Ok(())
        }
        DaemonAction::TriageMark { items, disposition } => {
            let pairs: Vec<(String, String)> =
                items.into_iter().map(|it| (it.key, it.state_digest)).collect();
            let mut engine = Engine::open(cfg).await.map_err(|e| e.to_string())?;
            engine.mark_triage(&pairs, disposition).await?;
            println!("{}", actions::ok_response(None, None));
            Ok(())
        }
        DaemonAction::FocusTerminal { .. }
        | DaemonAction::SessionPrompt { .. }
        | DaemonAction::SessionAbort { .. }
        | DaemonAction::AcpSpawn { .. }
        | DaemonAction::SpawnWorktreeSession { .. }
        | DaemonAction::AcpResume { .. }
        | DaemonAction::AcpFork { .. }
        | DaemonAction::AcpClose { .. }
        | DaemonAction::ReviewMark { .. }
        | DaemonAction::ResolvePermission { .. } => {
            Err("switchboard serve is not running for this state directory".into())
        }
    }
}

/// The token travels in the fragment, which browsers do not send to servers
/// or keep in the address after the page has read it.
fn login_url(cfg: &Config, port: u16) -> Result<(), String> {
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
    let keymap = cfg.keymap.clone();
    let acp_bins = AcpBinaries {
        omp: cfg.omp.clone(),
        agy: cfg.agy.clone(),
        gemini: cfg.gemini.clone(),
        claude_acp: cfg.claude_acp.clone(),
    };
    let mut engine = Engine::open(cfg).await.map_err(|e| e.to_string())?;
    // After the engine: holding the database is what makes this the one
    // daemon of the state directory, and so the owner of its socket.
    let links = links::Links::new();
    links
        .listen(&state_dir)
        .map_err(|err| format!("cannot listen for sessions: {err}"))?;
    let acp = AcpHub::new(acp_bins);
    engine.attach_runtime(Arc::clone(&links), Arc::clone(&acp));
    let first = engine.refresh().await.map_err(|e| e.to_string())?;

    let (listener, other) = bind_loopback(port).await?;
    let port = listener
        .local_addr()
        .map_err(|err| format!("cannot read the listening address: {err}"))?
        .port();
    if let Err(err) = actions::write_daemon_info(&state_dir, port) {
        eprintln!("cannot record daemon port: {err}");
    }
    let (version, _) = watch::channel(first.graph.version);
    let (jobs, mut pending_jobs) = mpsc::channel(8);
    let shared = Arc::new(http::Shared {
        snapshot: RwLock::new(first),
        history: RwLock::new(None),
        version,
        jobs,
        hosts: [HOST_NAME, "localhost", "127.0.0.1", "[::1]"]
            .iter()
            .map(|host| format!("{host}:{port}"))
            .collect(),
        token,
        cookie: format!("switchboard-{port}"),
        links: Arc::clone(&links),
        acp: Arc::clone(&acp),
        open_bin,
        editor_bin,
        git_bin,
        trueflow_bin,
        keymap,
        state_dir: state_dir.clone(),
    });

    let app = http::router(Arc::clone(&shared));
    let (stop, stopped) = watch::channel(false);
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

    let runner = engine.runner().map(Arc::new);
    let (answers, mut answered) = mpsc::channel(MODEL_CALLS);
    let mut calls = 0;
    start_asks(&mut engine, runner.as_ref(), &answers, &mut calls);

    let mut pins = links.take_pins();
    let mut ticks = tokio::time::interval(poll);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ticks.tick().await;
    // Created once: a signal that arrives during a refresh must still be seen.
    let mut shutdown = std::pin::pin!(shutdown_signal());
    loop {
        tokio::select! {
            _ = ticks.tick() => {
                publish(&mut engine, &shared).await;
                start_asks(&mut engine, runner.as_ref(), &answers, &mut calls);
            }
            // A session finished a message: show it now, not at the next look.
            () = links.changed() => {
                publish(&mut engine, &shared).await;
                start_asks(&mut engine, runner.as_ref(), &answers, &mut calls);
            }
            () = acp.changed() => {
                publish(&mut engine, &shared).await;
                start_asks(&mut engine, runner.as_ref(), &answers, &mut calls);
            }
            Some((session, target)) = async {
                match pins.as_mut() {
                    Some(rx) => rx.recv().await,
                    None => std::future::pending().await,
                }
            } => {
                match engine.pin_object(&session, &target, None).await {
                    Ok(_) => {
                        publish(&mut engine, &shared).await;
                        start_asks(&mut engine, runner.as_ref(), &answers, &mut calls);
                    }
                    Err(err) => eprintln!("cannot pin {target:?} for {session}: {err}"),
                }
            }
            Some((digest, reply)) = answered.recv() => {
                calls -= 1;
                if let Err(err) = engine.answered(digest, reply).await {
                    eprintln!("cannot store a model reply: {err}");
                }
                publish(&mut engine, &shared).await;
                start_asks(&mut engine, runner.as_ref(), &answers, &mut calls);
            }
            Some(job) = pending_jobs.recv() => match job {
                http::Job::History { reply } => {
                    let built = engine.history().await.map_err(|e| e.to_string());
                    // The requester may have gone away; nothing is owed then.
                    drop(reply.send(built));
                }
                http::Job::Mutate { mutation, reply } => {
                    let outcome = apply_mutation(&mut engine, mutation).await;
                    if outcome.is_ok() {
                        publish(&mut engine, &shared).await;
                        start_asks(&mut engine, runner.as_ref(), &answers, &mut calls);
                    }
                    drop(reply.send(outcome));
                }
            },
            () = &mut shutdown => break,
        }
    }
    actions::remove_daemon_info(&state_dir);
    stop.send_replace(true);
    for server in servers {
        if let Err(err) = server.await {
            eprintln!("server task failed: {err}");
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
    }
}

async fn publish(engine: &mut Engine, shared: &http::Shared) {
    match engine.refresh().await {
        Ok(snapshot) => {
            let version = snapshot.graph.version;
            *shared.snapshot.write().unwrap_or_else(|e| e.into_inner()) = snapshot;
            shared.version.send_if_modified(|held| {
                let changed = *held != version;
                *held = version;
                changed
            });
        }
        Err(err) => eprintln!("refresh failed: {err}"),
    }
}

/// Starts the questions the latest build wants answered, up to the limit.
fn start_asks(
    engine: &mut Engine,
    runner: Option<&Arc<model::Runner>>,
    answers: &mpsc::Sender<(String, Result<String, String>)>,
    calls: &mut usize,
) {
    let Some(runner) = runner else { return };
    for (digest, prompt) in engine.next_asks(MODEL_CALLS - *calls) {
        *calls += 1;
        let (runner, answers) = (Arc::clone(runner), answers.clone());
        tokio::spawn(async move {
            let reply = model::ask(&runner, &prompt).await;
            // The daemon may be shutting down; the reply is then not needed.
            drop(answers.send((digest, reply)).await);
        });
    }
}

async fn serve_on(listener: TcpListener, app: axum::Router, mut stopped: watch::Receiver<bool>) {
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

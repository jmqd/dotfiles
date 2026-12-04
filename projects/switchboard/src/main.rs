//! Maps live omp sessions to the pull requests, issues and threads they touch,
//! and serves the result as a local web page.

mod auth;
mod conversation;
mod discover;
mod engine;
mod github;
mod harness;
mod http;
mod links;
mod model;
mod object;
mod refs;
mod relate;
mod run;
mod store;
mod svg;
mod think;
mod transcript;
mod worktree;

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use clap::{Args, Parser, Subcommand};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};

use crate::discover::Root;
use crate::engine::{Config, Engine};
use crate::harness::HarnessKind;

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
    /// The Claude Code executable, asked which sessions are open
    #[arg(long, global = true, default_value = "claude")]
    claude_bin: PathBuf,
    /// `lsof`, asked which lock and rollout files are open
    #[arg(long, global = true, default_value = "lsof")]
    lsof_bin: PathBuf,
    /// The GitHub CLI, asked for titles and states
    #[arg(long, global = true, default_value = "gh")]
    gh_bin: PathBuf,
    #[arg(long, global = true, default_value = "git")]
    git_bin: PathBuf,
    /// Do not look objects up on GitHub
    #[arg(long, global = true)]
    no_network: bool,
    /// Days the history list reaches back
    #[arg(long, global = true, default_value_t = 7)]
    history_days: u64,
    /// Model that writes summaries, groups sessions and infers Slack threads
    #[arg(long, global = true, default_value = "anthropic/claude-opus-5-5:low")]
    model: String,
    /// Do not call the model
    #[arg(long, global = true)]
    no_llm: bool,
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
        claude: common.claude_bin,
        lsof: common.lsof_bin,
        gh: common.gh_bin,
        git: common.git_bin,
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
    let mut engine = Engine::open(cfg).await.map_err(|e| e.to_string())?;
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
    }
    let json = serde_json::to_string_pretty(&graph).map_err(|e| e.to_string())?;
    println!("{json}");
    Ok(())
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
    let mut engine = Engine::open(cfg).await.map_err(|e| e.to_string())?;
    let first = engine.refresh().await.map_err(|e| e.to_string())?;
    // After the engine: holding the database is what makes this the one
    // daemon of the state directory, and so the owner of its socket.
    let links = links::Links::new();
    links
        .listen(&state_dir)
        .map_err(|err| format!("cannot listen for sessions: {err}"))?;

    let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port)))
        .await
        .map_err(|err| format!("cannot listen on 127.0.0.1:{port}: {err}"))?;
    let port = listener
        .local_addr()
        .map_err(|err| format!("cannot read the listening address: {err}"))?
        .port();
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
    });

    let app = http::router(Arc::clone(&shared));
    let (stop, stopped) = watch::channel(false);
    let mut servers = Vec::new();
    servers.push(tokio::spawn(serve_on(
        listener,
        app.clone(),
        stopped.clone(),
    )));
    // Best effort: some browsers try ::1 first for `*.localhost`.
    match TcpListener::bind(SocketAddr::from((Ipv6Addr::LOCALHOST, port))).await {
        Ok(listener) => servers.push(tokio::spawn(serve_on(listener, app, stopped))),
        Err(err) => eprintln!("not listening on [::1]:{port}: {err}"),
    }
    println!("listening on http://{HOST_NAME}:{port}");

    let runner = engine.runner().map(Arc::new);
    let (answers, mut answered) = mpsc::channel(MODEL_CALLS);
    let mut calls = 0;
    start_asks(&mut engine, runner.as_ref(), &answers, &mut calls);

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
            },
            () = &mut shutdown => break,
        }
    }
    stop.send_replace(true);
    for server in servers {
        if let Err(err) = server.await {
            eprintln!("server task failed: {err}");
        }
    }
    Ok(())
}

/// Rebuilds the graph and hands it to the page.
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

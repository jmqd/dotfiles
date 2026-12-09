//! Reads channels and messages from the Slack desktop app's local
//! IndexedDB cache, without the network or Slack credentials.

mod bytes;
mod idb;
mod leveldb;
mod slack;
mod v8;

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use clap::{Parser, Subcommand};

use crate::slack::{Replies, Workspace};

/// The IndexedDB database and object store where Slack's web client
/// persists its Redux state.
const DATABASE: &str = "reduxPersistence";
const OBJECT_STORE: &str = "reduxPersistenceStore";
const STATE_KEY_PREFIX: &str = "persist:slack-client-";
/// The cache directory, relative to Slack's application data directory.
const CACHE_DIR: &str = "IndexedDB/https_app.slack.com_0.indexeddb.leveldb";
/// Slack rewrites its state blob and compacts tables while it runs, so a
/// read can name a file that is gone by the time it opens it.
const READ_ATTEMPTS: u32 = 3;

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    /// Slack's `https_app.slack.com_0.indexeddb.leveldb` directory.
    /// Defaults to the desktop app's.
    #[arg(long, global = true)]
    dir: Option<PathBuf>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// List channels as TSV: id, name, cached message count.
    Channels,
    /// Print a channel's latest cached messages as JSON Lines, oldest first.
    Messages {
        /// Channel id, name (with or without `#`), or `@name` for a direct message.
        channel: String,
        /// How many messages to print.
        #[arg(short = 'n', long, default_value_t = 50)]
        count: usize,
        /// Include thread replies that Slack does not show in the channel.
        #[arg(long)]
        replies: bool,
    },
    /// Print each workspace's decoded Redux state as one JSON line.
    Dump,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let dir = match cli.dir {
        Some(dir) => dir,
        None => default_cache_dir()?,
    };
    ensure!(dir.is_dir(), "no Slack cache at {}", dir.display());
    let workspaces = load_workspaces(&dir)?;
    let mut out = io::BufWriter::new(io::stdout().lock());
    match cli.command {
        Command::Channels => {
            let mut channels: Vec<_> = workspaces.iter().flat_map(Workspace::channels).collect();
            channels.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(b.id)));
            for channel in channels {
                writeln!(
                    out,
                    "{}\t{}\t{}",
                    channel.id, channel.name, channel.cached_messages
                )?;
            }
        }
        Command::Messages {
            channel,
            count,
            replies,
        } => {
            let mut matches = workspaces
                .iter()
                .filter_map(|workspace| Some((workspace, workspace.find_channel(&channel)?)));
            let Some((workspace, id)) = matches.next() else {
                bail!("no channel {channel:?} in the cache; `slack-cache channels` lists them");
            };
            ensure!(
                matches.next().is_none(),
                "{channel:?} names a channel in more than one workspace; pass its id"
            );
            let replies = if replies {
                Replies::Include
            } else {
                Replies::Hide
            };
            let messages = workspace.latest_messages(id, count, replies)?;
            if messages.len() < count {
                eprintln!(
                    "note: the cache holds {} such messages in {channel}",
                    messages.len()
                );
            }
            for message in messages {
                serde_json::to_writer(&mut out, &message)?;
                writeln!(out)?;
            }
        }
        Command::Dump => {
            for workspace in &workspaces {
                serde_json::to_writer(&mut out, &workspace.state)?;
                writeln!(out)?;
            }
        }
    }
    out.flush()?;
    Ok(())
}

/// Returns the first Slack cache directory that exists: the direct-download
/// and App Store apps on macOS; the native, Flatpak, and Snap apps on Linux.
fn default_cache_dir() -> Result<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?);
    // Electron puts app data under $XDG_CONFIG_HOME, which the XDG spec
    // says to ignore unless it is an absolute path.
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .unwrap_or_else(|| home.join(".config"));
    let app_dirs = [
        home.join("Library/Application Support/Slack"),
        home.join(
            "Library/Containers/com.tinyspeck.slackmacgap/Data/Library/Application Support/Slack",
        ),
        config.join("Slack"),
        home.join(".var/app/com.slack.Slack/config/Slack"),
        home.join("snap/slack/current/.config/Slack"),
    ];
    let candidates: Vec<PathBuf> = app_dirs.iter().map(|app| app.join(CACHE_DIR)).collect();
    if let Some(dir) = candidates.iter().find(|dir| dir.is_dir()) {
        return Ok(dir.clone());
    }
    let tried: Vec<String> = candidates
        .iter()
        .map(|dir| dir.display().to_string())
        .collect();
    bail!(
        "found no Slack cache; tried:\n  {}\npass --dir",
        tried.join("\n  ")
    )
}

fn load_workspaces(dir: &Path) -> Result<Vec<Workspace>> {
    let mut attempt = 1;
    loop {
        match read_workspaces(dir) {
            Err(error) if attempt < READ_ATTEMPTS && is_not_found(&error) => {
                attempt += 1;
                thread::sleep(Duration::from_millis(200));
            }
            result => return result,
        }
    }
}

fn read_workspaces(dir: &Path) -> Result<Vec<Workspace>> {
    let db = idb::IndexedDb::open(dir)?;
    let Some(store) = db.object_store(DATABASE, OBJECT_STORE)? else {
        bail!(
            "the cache has no {DATABASE}/{OBJECT_STORE} store; Slack may have changed its format"
        );
    };
    let mut workspaces = Vec::new();
    for record in db.records(store)? {
        let idb::Key::String(key) = &record.key else {
            continue;
        };
        if key.starts_with(STATE_KEY_PREFIX) {
            let state = v8::decode(&record.value).with_context(|| format!("decoding {key}"))?;
            workspaces.push(Workspace { state });
        }
    }
    ensure!(
        !workspaces.is_empty(),
        "the cache holds no signed-in workspace"
    );
    Ok(workspaces)
}

fn is_not_found(error: &anyhow::Error) -> bool {
    error
        .chain()
        .filter_map(|cause| cause.downcast_ref::<io::Error>())
        .any(|io| io.kind() == io::ErrorKind::NotFound)
}

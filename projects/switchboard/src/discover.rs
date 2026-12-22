//! Finds session files, reads their headers, and asks omp which are open.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::Deserialize;

use crate::harness::{self, HarnessKind, RootIndex};
use crate::run::run;
use crate::transcript::{self, Header};

/// A directory of session buckets.
#[derive(Clone, Debug)]
pub struct Root {
    /// Shown on the page: `omp`, `omp:<profile>`, `pi`, `claude`, `agy`, `gemini` or `codex`.
    pub name: String,
    pub harness: HarnessKind,
    pub base: PathBuf,
    pub sessions: PathBuf,
    /// Breadcrumbs that map a terminal to its session.
    pub terminal_sessions: PathBuf,
    /// omp keeps an ownership lease for sessions in this root.
    pub leased: bool,
}

impl Root {
    pub fn of_agent_dir(name: String, agent_dir: &Path, leased: bool) -> Root {
        Root {
            name,
            harness: if leased {
                HarnessKind::Omp
            } else {
                HarnessKind::Pi
            },
            base: agent_dir.to_path_buf(),
            sessions: agent_dir.join("sessions"),
            terminal_sessions: agent_dir.join("terminal-sessions"),
            leased,
        }
    }

    pub fn of_harness(
        name: String,
        harness: HarnessKind,
        base: &Path,
        sessions_subdir: &str,
    ) -> Root {
        Root {
            name,
            harness,
            base: base.to_path_buf(),
            sessions: base.join(sessions_subdir),
            terminal_sessions: PathBuf::new(),
            leased: false,
        }
    }
}

/// omp's agent directory and its profiles, the legacy pi archive, and installed
/// Claude Code, Antigravity, Gemini CLI and Codex transcript directories.
pub fn default_roots(home: &Path) -> Vec<Root> {
    let mut roots = vec![Root::of_agent_dir(
        "omp".into(),
        &home.join(".omp/agent"),
        true,
    )];
    let mut profiles: Vec<PathBuf> = fs::read_dir(home.join(".omp/profiles"))
        .map(|dir| {
            dir.flatten()
                .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                .map(|entry| entry.path())
                .collect()
        })
        .unwrap_or_default();
    profiles.sort();
    for profile in profiles {
        if let Some(name) = profile.file_name().and_then(|n| n.to_str()) {
            roots.push(Root::of_agent_dir(
                format!("omp:{name}"),
                &profile.join("agent"),
                true,
            ));
        }
    }
    roots.push(Root::of_agent_dir(
        "pi".into(),
        &home.join(".pi/agent"),
        false,
    ));
    roots.push(Root::of_harness(
        "claude".into(),
        HarnessKind::Claude,
        &home.join(".claude"),
        "projects",
    ));
    roots.push(Root::of_harness(
        "agy".into(),
        HarnessKind::Antigravity,
        &home.join(".gemini/antigravity-cli"),
        "brain",
    ));
    roots.push(Root::of_harness(
        "gemini".into(),
        HarnessKind::Gemini,
        &home.join(".gemini"),
        "tmp",
    ));
    roots.push(Root::of_harness(
        "codex".into(),
        HarnessKind::Codex,
        &home.join(".codex"),
        "sessions",
    ));
    roots
}

#[derive(Clone, Debug)]
pub struct SessionFile {
    /// Index into the configured roots.
    pub root: usize,
    pub path: PathBuf,
    pub modified: SystemTime,
    pub size: u64,
}

/// Every top-level session file, ordered by path. A missing root is empty.
pub fn session_files(roots: &[Root]) -> Vec<SessionFile> {
    let mut files = Vec::new();
    for (root, config) in roots.iter().enumerate() {
        match config.harness {
            HarnessKind::Omp | HarnessKind::Pi => {
                let Ok(buckets) = fs::read_dir(&config.sessions) else {
                    continue;
                };
                for bucket in buckets.flatten() {
                    let Ok(entries) = fs::read_dir(bucket.path()) else {
                        continue;
                    };
                    for entry in entries.flatten() {
                        let path = entry.path();
                        if path.extension().is_none_or(|ext| ext != "jsonl") {
                            continue;
                        }
                        let Ok(meta) = entry.metadata() else { continue };
                        if !meta.is_file() {
                            continue;
                        }
                        files.push(SessionFile {
                            root,
                            path,
                            modified: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                            size: meta.len(),
                        });
                    }
                }
            }
            other => {
                for (path, modified, size) in harness::session_files(other, &config.sessions) {
                    files.push(SessionFile {
                        root,
                        path,
                        modified,
                        size,
                    });
                }
            }
        }
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    files
}

/// Subagent transcripts stored under a session's artifact directory, ordered
/// by path. Advisor transcripts are observers, not workers, and are left out.
pub fn subagent_transcripts(session: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![session.with_extension("")];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                pending.push(path);
            } else if kind.is_file()
                && path.extension().is_some_and(|ext| ext == "jsonl")
                && !entry.file_name().to_string_lossy().starts_with("__advisor")
            {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

#[derive(Clone, Debug)]
pub struct SessionHead {
    pub header: Header,
    /// Title from omp's title slot, without icon glyphs.
    pub title: Option<String>,
}

/// Longest header line read; a longer first line is not a session.
const HEAD_LIMIT: u64 = 1 << 20;

/// Reads the title slot and session header. `None` means the file does not
/// start with a session header.
pub fn read_head(path: &Path) -> io::Result<Option<SessionHead>> {
    let mut reader = BufReader::new(File::open(path)?.take(HEAD_LIMIT));
    let mut line = Vec::new();
    reader.read_until(b'\n', &mut line)?;
    let title = transcript::slot_title(&line)
        .map(|title| plain_title(&title))
        .filter(|title| !title.is_empty());
    let header = match transcript::header(&line) {
        Some(header) => Some(header),
        None => {
            // Current files put the title slot first and the header second.
            line.clear();
            reader.read_until(b'\n', &mut line)?;
            transcript::header(&line)
        }
    };

    Ok(header.map(|header| SessionHead { header, title }))
}

pub fn read_head_for(
    harness: HarnessKind,
    path: &Path,
    index: &RootIndex,
) -> io::Result<Option<SessionHead>> {
    match harness {
        HarnessKind::Omp | HarnessKind::Pi => read_head(path),
        other => Ok(
            harness::read_head(other, path, index)?.map(|(header, title)| SessionHead {
                header,
                title: title.map(|t| plain_title(&t)).filter(|t| !t.is_empty()),
            }),
        ),
    }
}

/// Drops the private-use icon glyphs omp puts in titles; a browser without
/// the terminal's icon font would draw them as boxes.
fn plain_title(title: &str) -> String {
    title
        .chars()
        .filter(
            |c| !matches!(*c as u32, 0xE000..=0xF8FF | 0xF_0000..=0xF_FFFD | 0x10_0000..=0x10_FFFD),
        )
        .collect::<String>()
        .trim()
        .to_owned()
}

/// Maps each session file to the terminal that last opened it.
pub fn terminals(root: &Root) -> HashMap<PathBuf, String> {
    let mut by_session: HashMap<PathBuf, (SystemTime, String)> = HashMap::new();

    if root.terminal_sessions.as_os_str().is_empty() {
        return HashMap::new();
    }

    let Ok(entries) = fs::read_dir(&root.terminal_sessions) else {
        return HashMap::new();
    };
    for entry in entries.flatten() {
        let Ok(crumb) = fs::read_to_string(entry.path()) else {
            continue;
        };

        // Line 1 is the cwd, line 2 the session file.
        let Some(session) = crumb.lines().nth(1) else {
            continue;
        };

        let modified = entry
            .metadata()
            .ok()
            .and_then(|meta| meta.modified().ok())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        let name = entry.file_name().to_string_lossy().into_owned();
        let key = PathBuf::from(session);
        let replace = by_session
            .get(&key)
            .is_none_or(|(held_mod, held_name)| (modified, &name) > (*held_mod, held_name));

        if replace {
            by_session.insert(key, (modified, name));
        }
    }
    by_session
        .into_iter()
        .map(|(path, (_, name))| (path, name))
        .collect()
}

#[derive(Deserialize)]
struct LeaseReply {
    held: Vec<String>,
}

/// Ids per `omp session lease` call, to stay well under the argument limit.
const LEASE_BATCH: usize = 2000;

/// The sessions among `ids` that a running omp owns. Asking does not claim
/// the lease, so it never makes a running session fork.
pub async fn held_leases(omp: &Path, ids: &[&str]) -> Result<HashSet<String>, String> {
    if ids.len() <= LEASE_BATCH {
        let mut args = vec!["session", "lease", "--json", "--"];
        args.extend_from_slice(ids);
        let output = run(omp, &args, None, None, Duration::from_secs(20)).await?;
        if !output.success {
            return Err(format!(
                "omp session lease failed: {}",
                output.stderr.trim()
            ));
        }
        let reply: LeaseReply = serde_json::from_str(&output.stdout)
            .map_err(|err| format!("omp session lease printed unexpected output: {err}"))?;
        return Ok(reply.held.into_iter().collect());
    }

    let mut held = HashSet::new();
    let mut chunks = ids.chunks(LEASE_BATCH);
    let mut in_flight = tokio::task::JoinSet::new();
    const CONCURRENCY: usize = 4;
    let spawn_batch = |set: &mut tokio::task::JoinSet<Result<Vec<String>, String>>,
                       omp: PathBuf,
                       batch: &[&str]| {
        let owned: Vec<String> = batch.iter().map(|s| (*s).to_owned()).collect();
        set.spawn(async move {
            let mut args: Vec<&str> = Vec::with_capacity(owned.len() + 4);
            args.extend_from_slice(&["session", "lease", "--json", "--"]);
            args.extend(owned.iter().map(String::as_str));
            let output = run(&omp, &args, None, None, Duration::from_secs(20)).await?;

            if !output.success {
                return Err(format!(
                    "omp session lease failed: {}",
                    output.stderr.trim()
                ));
            }

            let reply: LeaseReply = serde_json::from_str(&output.stdout)
                .map_err(|err| format!("omp session lease printed unexpected output: {err}"))?;

            Ok(reply.held)
        });
    };

    for _ in 0..CONCURRENCY {
        let Some(batch) = chunks.next() else {
            break;
        };

        spawn_batch(&mut in_flight, omp.to_path_buf(), batch);
    }

    while let Some(joined) = in_flight.join_next().await {
        let batch_held =
            joined.map_err(|err| format!("omp session lease task stopped: {err}"))??;
        held.extend(batch_held);

        if let Some(batch) = chunks.next() {
            spawn_batch(&mut in_flight, omp.to_path_buf(), batch);
        }
    }
    Ok(held)
}

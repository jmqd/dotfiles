//! Tidies one repository's git worktrees. [`Tidy::plan`] reads fresh git
//! state and proposes, for each worktree, to keep it, prune its record,
//! remove it, or rescue its uncommitted work and then remove it.
//! [`Tidy::apply`] carries out the entries the user chose, each checked
//! again right before it acts.
//!
//! Nothing here deletes work. Removing a worktree moves its directory, with
//! its ignored files, to the Trash by a single `rename(2)`. Uncommitted work
//! is first committed with plumbing onto a new `rescue/<name>` branch, which
//! runs no hooks and leaves the worktree's branch and index alone.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::io::{ErrorKind, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use rustix::fs::{CWD, RenameFlags, renameat_with};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::{Mutex, Semaphore};
use tokio::task::JoinSet;

use crate::object::{hex, utc_civil};
use crate::run::run_env;
use crate::transcript::{clip, shell_quote_arg};

/// How long a git call that only reads may take.
const READ_LIMIT: Duration = Duration::from_secs(30);
/// How long a git call that writes may take: `git add -A` hashes every
/// changed file.
const WRITE_LIMIT: Duration = Duration::from_secs(120);
/// Worktrees read at once while planning; each runs its git calls one after
/// another, so this bounds the git processes.
const GIT_AT_ONCE: usize = 4;
/// Untracked files past any of these are not committed to a rescue branch:
/// they are most likely build output and would bloat the repository.
const UNTRACKED_BYTES_CAP: u64 = 50 << 20;
const UNTRACKED_FILE_CAP: u64 = 10 << 20;
const UNTRACKED_FILES_CAP: u64 = 10_000;
/// Files counted in a worktree's ignored directories before its size is
/// given as a lower bound.
const IGNORED_FILES_COUNTED: u64 = 100_000;
/// Characters of git's complaint kept in a failure.
const ERROR_CHARS: usize = 300;
/// Names tried in the Trash before giving up.
const TRASH_NAMES: u32 = 100;
/// The scratch index a rescue builds its tree in, inside the worktree's own
/// administrative directory, which pruning removes with it.
const RESCUE_INDEX: &str = "switchboard-rescue.index";

/// Held while entries are applied: git locks a repository's worktree
/// metadata, so entries run one at a time.
static APPLYING: Mutex<()> = Mutex::const_new(());

/// Where removed worktrees go.
#[derive(Clone, Debug)]
pub enum Trash {
    /// A directory that holds the moved items alone, as macOS's `~/.Trash`.
    Folder(PathBuf),
    /// A freedesktop.org trash: items under `files/`, each described by
    /// `info/<name>.trashinfo`.
    Xdg(PathBuf),
}

impl Trash {
    /// The user's own Trash: `~/.Trash` on macOS, else the XDG one.
    pub fn of_user(home: &Path) -> Trash {
        if cfg!(target_os = "macos") {
            Trash::Folder(home.join(".Trash"))
        } else {
            let data = std::env::var_os("XDG_DATA_HOME")
                .map(PathBuf::from)
                .filter(|dir| dir.is_absolute())
                .unwrap_or_else(|| home.join(".local/share"));

            Trash::Xdg(data.join("Trash"))
        }
    }

    /// The directory moved items land in.
    fn items(&self) -> PathBuf {
        match self {
            Trash::Folder(dir) => dir.clone(),
            Trash::Xdg(dir) => dir.join("files"),
        }
    }

    /// Moves `dir` into the Trash as `<name> <UTC time>` and returns where
    /// it went. Only a rename: a move to another volume fails rather than
    /// copy and delete.
    fn put(&self, dir: &Path, now: i64) -> Result<PathBuf, String> {
        let kind = fs::symlink_metadata(dir)
            .map_err(|err| format!("cannot read {}: {err}", dir.display()))?
            .file_type();

        if !kind.is_dir() {
            return Err(format!("{} is not a directory", dir.display()));
        }

        let name = dir
            .file_name()
            .ok_or_else(|| format!("{} has no name", dir.display()))?;
        let at = utc_civil(now);
        let mut stem = name.to_os_string();
        stem.push(format!(
            " {}-{:02}-{:02} {:02}.{:02}.{:02}",
            at.year, at.month, at.day, at.hour, at.minute, at.second
        ));
        let items = self.items();
        fs::create_dir_all(&items)
            .map_err(|err| format!("cannot make {}: {err}", items.display()))?;

        for attempt in 1..=TRASH_NAMES {
            let mut candidate = stem.clone();

            if attempt > 1 {
                candidate.push(format!(" {attempt}"));
            }

            let target = items.join(&candidate);
            let info = match self {
                Trash::Folder(_) => None,
                Trash::Xdg(trash) => match reserve_info(trash, &candidate, dir, now)? {
                    Some(info) => Some(info),
                    None => continue,
                },
            };

            match renameat_with(CWD, dir, CWD, &target, RenameFlags::NOREPLACE) {
                Ok(()) => return Ok(target),
                Err(err) => {
                    if let Some(info) = info {
                        // Our own record of a move that did not happen.
                        if let Err(left) = fs::remove_file(&info) {
                            tracing::warn!(path = %info.display(), error = %left, "cannot remove a trash record");
                        }
                    }

                    if err != rustix::io::Errno::EXIST {
                        return Err(format!(
                            "cannot move {} to {}: {}",
                            dir.display(),
                            items.display(),
                            std::io::Error::from(err)
                        ));
                    }
                }
            }
        }

        Err(format!(
            "no free name for {} in {}",
            dir.display(),
            items.display()
        ))
    }
}

/// Writes the `.trashinfo` that names where `name` came from, before the
/// move as the freedesktop.org spec asks. `None` when the name is taken.
fn reserve_info(
    trash: &Path,
    name: &OsStr,
    origin: &Path,
    now: i64,
) -> Result<Option<PathBuf>, String> {
    let dir = trash.join("info");
    fs::create_dir_all(&dir).map_err(|err| format!("cannot make {}: {err}", dir.display()))?;
    let mut file_name = name.to_os_string();
    file_name.push(".trashinfo");
    let path = dir.join(file_name);
    let mut file = match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
    {
        Ok(file) => file,
        Err(err) if err.kind() == ErrorKind::AlreadyExists => return Ok(None),
        Err(err) => return Err(format!("cannot write {}: {err}", path.display())),
    };
    let at = utc_civil(now);
    let record = format!(
        "[Trash Info]\nPath={}\nDeletionDate={}-{:02}-{:02}T{:02}:{:02}:{:02}\n",
        percent_encoded(origin.as_os_str()),
        at.year,
        at.month,
        at.day,
        at.hour,
        at.minute,
        at.second
    );
    file.write_all(record.as_bytes())
        .map_err(|err| format!("cannot write {}: {err}", path.display()))?;

    Ok(Some(path))
}

/// A path as a URI path: every byte but unreserved ones and `/` escaped.
fn percent_encoded(path: &OsStr) -> String {
    let mut out = String::with_capacity(path.len());

    for &byte in path.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }

    out
}

/// What is checked out in a worktree.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Checkout {
    Branch(String),
    Detached,
    Bare,
}

/// One record of `git worktree list --porcelain -z`.
#[derive(Clone, Debug)]
struct Listed {
    path: PathBuf,
    /// `None` for a bare repository and a branch with no commit yet.
    head: Option<String>,
    checkout: Checkout,
    /// The reason given, empty when none was.
    locked: Option<String>,
    prunable: Option<String>,
}

fn parse_list(output: &str) -> Vec<Listed> {
    let mut out = Vec::new();
    let mut current: Option<Listed> = None;

    for field in output.split('\0') {
        if field.is_empty() {
            out.extend(current.take());
            continue;
        }

        let (key, value) = field.split_once(' ').unwrap_or((field, ""));

        if key == "worktree" {
            out.extend(current.take());
            current = Some(Listed {
                path: PathBuf::from(value),
                head: None,
                checkout: Checkout::Detached,
                locked: None,
                prunable: None,
            });
            continue;
        }

        let Some(listed) = current.as_mut() else {
            continue;
        };

        match key {
            "HEAD" => {
                listed.head = Some(value.to_owned()).filter(|oid| oid.bytes().any(|b| b != b'0'))
            }
            "branch" => {
                let name = value.strip_prefix("refs/heads/").unwrap_or(value);
                listed.checkout = Checkout::Branch(name.to_owned());
            }
            "detached" => listed.checkout = Checkout::Detached,
            "bare" => listed.checkout = Checkout::Bare,
            "locked" => listed.locked = Some(value.to_owned()),
            "prunable" => listed.prunable = Some(value.to_owned()),
            _ => {}
        }
    }

    out.extend(current);
    out
}

/// A repository as `git worktree list` gives it.
struct Repo {
    /// The main worktree, or the bare repository: git's first record.
    main: PathBuf,
    worktrees: Vec<Listed>,
    /// The full name of the branch work is merged into, when there is one.
    default: Option<String>,
}

impl Repo {
    async fn read(git: &Path, any: &Path) -> Result<Repo, String> {
        let listed = git_in(
            git,
            any,
            &["worktree", "list", "--porcelain", "-z"],
            &[],
            READ_LIMIT,
        )
        .await?;
        let worktrees = parse_list(&listed);
        let main = worktrees
            .first()
            .map(|first| first.path.clone())
            .ok_or_else(|| format!("{} lists no worktree", any.display()))?;
        let default = default_branch(git, &main).await;

        Ok(Repo {
            main,
            worktrees,
            default,
        })
    }

    fn find(&self, path: &str) -> Option<&Listed> {
        self.worktrees
            .iter()
            .find(|listed| listed.path.as_os_str() == OsStr::new(path))
    }
}

/// `refs/remotes/origin/HEAD`'s target, else `main`, else `master`.
async fn default_branch(git: &Path, main: &Path) -> Option<String> {
    let origin = git_in(
        git,
        main,
        &["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"],
        &[],
        READ_LIMIT,
    )
    .await;

    if let Ok(target) = origin {
        return Some(target.trim().to_owned());
    }

    for local in ["refs/heads/main", "refs/heads/master"] {
        let found = git_in(
            git,
            main,
            &["rev-parse", "--verify", "--quiet", local],
            &[],
            READ_LIMIT,
        )
        .await;

        if found.is_ok() {
            return Some(local.to_owned());
        }
    }

    None
}

/// What a set of files on disk holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Tally {
    pub files: u64,
    pub bytes: u64,
    pub largest: u64,
    /// False when not every file was counted, so the figures are a lower
    /// bound.
    pub complete: bool,
}

/// Counts the files at `paths` under `root`, descending into directories
/// without following links, up to `most` files.
fn tally(root: &Path, paths: &[String], most: u64) -> Tally {
    let mut tally = Tally {
        complete: true,
        ..Tally::default()
    };
    let mut stack: Vec<PathBuf> = paths.iter().map(|rel| root.join(rel)).collect();

    while let Some(path) = stack.pop() {
        if tally.files >= most {
            tally.complete = false;
            break;
        }

        let Ok(meta) = fs::symlink_metadata(&path) else {
            tally.complete = false;
            continue;
        };

        if meta.is_dir() {
            match fs::read_dir(&path) {
                Ok(entries) => {
                    for entry in entries {
                        match entry {
                            Ok(entry) => stack.push(entry.path()),
                            Err(_) => tally.complete = false,
                        }
                    }
                }
                Err(_) => tally.complete = false,
            }
        } else {
            tally.files += 1;
            tally.bytes = tally.bytes.saturating_add(meta.len());
            tally.largest = tally.largest.max(meta.len());
        }
    }

    tally
}

/// A linked worktree's state as read for a plan.
#[derive(Clone, Debug)]
struct Probe {
    /// Digest of the status output: any change to what is uncommitted
    /// changes it.
    digest: String,
    tracked: u64,
    untracked: Tally,
    ignored: Tally,
    /// On a branch: HEAD is in the default branch. Detached: a branch or
    /// tag holds HEAD.
    reachable: bool,
    /// The scratch index a rescue would use.
    index: PathBuf,
}

async fn probe(git: &Path, listed: &Listed, default: Option<&str>) -> Result<Probe, String> {
    let dir = &listed.path;
    // Without `--no-optional-locks` git rewrites the index under
    // `index.lock`, and a commit a session runs meanwhile fails.
    let status = git_in(
        git,
        dir,
        &[
            "--no-optional-locks",
            "status",
            "--porcelain=v2",
            "-z",
            "--untracked-files=all",
        ],
        &[],
        READ_LIMIT,
    )
    .await?;
    let digest = hex(&Sha256::digest(status.as_bytes()));
    let (tracked, untracked) = parse_status(&status);
    let ignored = git_in(
        git,
        dir,
        &[
            "ls-files",
            "-z",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
        ],
        &[],
        READ_LIMIT,
    )
    .await?;
    let ignored: Vec<String> = ignored
        .split('\0')
        .filter(|rel| !rel.is_empty())
        .map(|rel| rel.trim_end_matches('/').to_owned())
        .collect();
    let reachable = match &listed.checkout {
        Checkout::Branch(_) => match default {
            Some(default) => is_ancestor(git, dir, default).await?,
            None => false,
        },
        Checkout::Detached => !git_in(
            git,
            dir,
            &[
                "for-each-ref",
                "--count=1",
                "--contains",
                "HEAD",
                "--format=%(refname)",
                "refs/heads",
                "refs/tags",
            ],
            &[],
            READ_LIMIT,
        )
        .await?
        .trim()
        .is_empty(),
        Checkout::Bare => false,
    };
    let index = admin_dir(dir)?.join(RESCUE_INDEX);
    let root = dir.clone();
    let (untracked, ignored) = tokio::task::spawn_blocking(move || {
        (
            tally(&root, &untracked, UNTRACKED_FILES_CAP + 1),
            tally(&root, &ignored, IGNORED_FILES_COUNTED),
        )
    })
    .await
    .map_err(|err| format!("cannot measure files: {err}"))?;

    Ok(Probe {
        digest,
        tracked,
        untracked,
        ignored,
        reachable,
        index,
    })
}

/// Tracked changes counted, and untracked paths, in `git status
/// --porcelain=v2 -z` output.
fn parse_status(output: &str) -> (u64, Vec<String>) {
    let mut tracked = 0;
    let mut untracked = Vec::new();
    let mut records = output.split('\0');

    while let Some(record) = records.next() {
        if let Some(path) = record.strip_prefix("? ") {
            untracked.push(path.to_owned());
        } else if record.starts_with("2 ") {
            // A rename names the path it came from as the next record.
            records.next();
            tracked += 1;
        } else if record.starts_with("1 ") || record.starts_with("u ") {
            tracked += 1;
        }
    }

    (tracked, untracked)
}

/// Whether HEAD in `dir` is in `default`. Exit 1 says it is not; any other
/// failure says something on stderr and is an error.
async fn is_ancestor(git: &Path, dir: &Path, default: &str) -> Result<bool, String> {
    let args = [
        OsStr::new("-C"),
        dir.as_os_str(),
        OsStr::new("merge-base"),
        OsStr::new("--is-ancestor"),
        OsStr::new("HEAD"),
        OsStr::new(default),
    ];
    let out = run_env(git, &args, &[], None, None, READ_LIMIT)
        .await
        .map_err(|err| one_line(&err))?;

    if out.success {
        Ok(true)
    } else if out.stderr.trim().is_empty() {
        Ok(false)
    } else {
        Err(one_line(&out.stderr))
    }
}

/// The worktree's administrative directory, which its `.git` file names.
fn admin_dir(dir: &Path) -> Result<PathBuf, String> {
    let dot_git = dir.join(".git");
    let text = fs::read_to_string(&dot_git)
        .map_err(|err| format!("cannot read {}: {err}", dot_git.display()))?;
    let named = text
        .lines()
        .find_map(|line| line.strip_prefix("gitdir: "))
        .ok_or_else(|| format!("{} names no git directory", dot_git.display()))?;

    Ok(dir.join(named.trim()))
}

/// What a worktree is found to be, which decides what is done with it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum State {
    Main,
    Bare,
    Locked {
        reason: String,
    },
    /// A session is open in it.
    Live,
    /// Its directory is gone.
    Prunable {
        reason: String,
    },
    /// Its branch has no commit yet, so there is nothing to rescue onto.
    NoCommit,
    /// Its state could not be read.
    Unreadable {
        error: String,
    },
    /// Its untracked files are too large to commit.
    TooLarge,
    /// Tracked changes, untracked files, or both.
    Dirty,
    CleanMerged,
    CleanUnmerged,
    /// Clean and detached at a commit a branch or tag holds.
    CleanContained,
    /// Clean and detached at a commit no branch or tag holds.
    CleanOrphan,
}

/// What is done with a worktree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Action {
    Keep,
    /// Drop the record of a worktree whose directory is gone.
    Prune,
    /// Move it to the Trash.
    Remove,
    /// Commit what is not on a branch to a new rescue branch, then remove.
    Rescue,
}

impl Action {
    fn word(self) -> &'static str {
        match self {
            Action::Keep => "keeping",
            Action::Prune => "pruning",
            Action::Remove => "removal",
            Action::Rescue => "a rescue",
        }
    }
}

impl State {
    pub fn action(&self) -> Action {
        match self {
            State::Main
            | State::Bare
            | State::Locked { .. }
            | State::Live
            | State::NoCommit
            | State::Unreadable { .. }
            | State::TooLarge => Action::Keep,
            State::Prunable { .. } => Action::Prune,
            State::CleanMerged | State::CleanUnmerged | State::CleanContained => Action::Remove,
            State::Dirty | State::CleanOrphan => Action::Rescue,
        }
    }

    /// The state, unless it takes reading the worktree to tell.
    fn without_probe(listed: &Listed, main: bool, live: bool) -> Option<State> {
        if listed.checkout == Checkout::Bare {
            Some(State::Bare)
        } else if main {
            Some(State::Main)
        } else if let Some(reason) = &listed.locked {
            Some(State::Locked {
                reason: reason.clone(),
            })
        } else if live {
            Some(State::Live)
        } else if let Some(reason) = &listed.prunable {
            Some(State::Prunable {
                reason: reason.clone(),
            })
        } else if listed.head.is_none() {
            Some(State::NoCommit)
        } else {
            None
        }
    }

    fn of_probe(listed: &Listed, probe: &Result<Probe, String>) -> State {
        let probe = match probe {
            Ok(probe) => probe,
            Err(error) => {
                return State::Unreadable {
                    error: error.clone(),
                };
            }
        };
        let untracked = probe.untracked;

        if untracked.files > UNTRACKED_FILES_CAP
            || untracked.bytes > UNTRACKED_BYTES_CAP
            || untracked.largest > UNTRACKED_FILE_CAP
        {
            return State::TooLarge;
        }

        if !untracked.complete {
            return State::Unreadable {
                error: "cannot measure every untracked file".to_owned(),
            };
        }

        if probe.tracked > 0 || untracked.files > 0 {
            return State::Dirty;
        }

        match (&listed.checkout, probe.reachable) {
            (Checkout::Branch(_), true) => State::CleanMerged,
            (Checkout::Branch(_), false) => State::CleanUnmerged,
            (Checkout::Detached, true) => State::CleanContained,
            (Checkout::Detached, false) => State::CleanOrphan,
            (Checkout::Bare, _) => State::Bare,
        }
    }

    /// Why it is kept, or what is done, in words.
    fn reason(&self, untracked: Option<&Tally>, default: Option<&str>) -> String {
        let default = default.map_or("the default branch", short_ref);

        match self {
            State::Main => "the main worktree".to_owned(),
            State::Bare => "the bare repository".to_owned(),
            State::Locked { reason } if reason.is_empty() => "locked".to_owned(),
            State::Locked { reason } => format!("locked: {reason}"),
            State::Live => "a session is open in it".to_owned(),
            State::Prunable { .. } => "its directory is gone".to_owned(),
            State::NoCommit => "its branch has no commit yet".to_owned(),
            State::Unreadable { error } => format!("cannot read its state: {error}"),
            State::TooLarge => {
                let tally = untracked.copied().unwrap_or_default();

                format!(
                    "untracked files too large to commit: {} in {} files, the largest {}",
                    size(tally.bytes),
                    tally.files,
                    size(tally.largest)
                )
            }
            State::Dirty => "uncommitted work, rescued to a branch first".to_owned(),
            State::CleanMerged => format!("clean, and its branch is in {default}"),
            State::CleanUnmerged => format!("clean; its branch is not in {default} and stays"),
            State::CleanContained => "clean, at a commit a branch or tag holds".to_owned(),
            State::CleanOrphan => "clean, at a commit no branch or tag holds".to_owned(),
        }
    }
}

fn short_ref(name: &str) -> &str {
    name.strip_prefix("refs/heads/")
        .or_else(|| name.strip_prefix("refs/remotes/"))
        .unwrap_or(name)
}

fn size(bytes: u64) -> String {
    const MIB: u64 = 1 << 20;

    if bytes >= MIB {
        format!("{:.1} MB", bytes as f64 / MIB as f64)
    } else {
        format!("{} KB", bytes.div_ceil(1024))
    }
}

/// What is uncommitted in a worktree, and what would go to the Trash
/// with it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Uncommitted {
    pub tracked: u64,
    pub untracked: Tally,
    pub ignored: Tally,
}

/// One worktree of a plan.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    /// As git lists it; an apply names the worktree by it.
    pub path: String,
    /// `path` with the home directory written `~`.
    pub folder: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    /// Digest of the status the plan was made from; empty when it was not
    /// read.
    pub status_digest: String,
    pub state: State,
    pub action: Action,
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uncommitted: Option<Uncommitted>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rescue_branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delete_branch: Option<String>,
    /// What applying it runs, in order.
    pub commands: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    /// The main worktree, or the bare repository.
    pub repository: String,
    pub folder: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_branch: Option<String>,
    /// Where removed worktrees go, with `~`.
    pub trash: String,
    /// In git's order, the main worktree first.
    pub entries: Vec<Entry>,
}

/// An entry of a plan the user chose to apply, as the plan gave it.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Chosen {
    pub path: String,
    pub head: Option<String>,
    pub status_digest: String,
    pub action: Action,
}

/// A step of applying an entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Step {
    ReadTree,
    AddAll,
    WriteTree,
    CommitTree,
    CreateRef,
    Trash,
    Prune,
    DeleteBranch,
}

/// Why a chosen entry was not applied.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Skip {
    /// The repository could not be read.
    Unreadable {
        error: String,
    },
    /// The repository no longer lists the worktree.
    Gone,
    /// It is now one to keep.
    Kept {
        reason: String,
    },
    HeadMoved {
        now: Option<String>,
    },
    StatusChanged,
    ActionChanged {
        now: Action,
    },
}

impl Skip {
    fn why(&self) -> String {
        match self {
            Skip::Unreadable { error } => format!("cannot read the repository: {error}"),
            Skip::Gone => "the repository no longer lists it".to_owned(),
            Skip::Kept { reason } => format!("kept: {reason}"),
            Skip::HeadMoved { .. } => "its HEAD moved since the plan".to_owned(),
            Skip::StatusChanged => "what is uncommitted changed since the plan".to_owned(),
            Skip::ActionChanged { now } => format!("it now calls for {}", now.word()),
        }
    }
}

/// What applying an entry did.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Done {
    /// Where its directory went.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trashed_to: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rescue_branch: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub deleted_branch: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(
    tag = "outcome",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Outcome {
    Done(Done),
    Skipped {
        skip: Skip,
        why: String,
    },
    /// A step failed; the steps before it took effect.
    Failed {
        step: Step,
        error: String,
        #[serde(flatten)]
        done: Done,
    },
}

/// The outcome of one chosen entry.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Applied {
    pub path: String,
    #[serde(flatten)]
    pub outcome: Outcome,
}

struct Failure {
    step: Step,
    error: String,
}

impl Failure {
    fn at(step: Step) -> impl FnOnce(String) -> Failure {
        move |error| Failure { step, error }
    }
}

/// What tidying needs from the daemon.
pub struct Tidy<'a> {
    pub git: &'a Path,
    pub home: &'a Path,
    pub trash: &'a Trash,
}

impl Tidy<'_> {
    /// Plans the tidying of the repository `any` is a worktree of. `live`
    /// holds the directories open sessions work in.
    pub async fn plan(&self, any: &Path, live: &[PathBuf]) -> Result<Plan, String> {
        let repo = Repo::read(self.git, any).await?;
        let live = canonical_all(live);
        let gate = Arc::new(Semaphore::new(GIT_AT_ONCE));
        let git: Arc<Path> = Arc::from(self.git);
        let mut states: Vec<Option<State>> = Vec::with_capacity(repo.worktrees.len());
        let mut probes: Vec<Option<Result<Probe, String>>> = vec![None; repo.worktrees.len()];
        let mut reading = JoinSet::new();

        for (index, listed) in repo.worktrees.iter().enumerate() {
            let state = State::without_probe(listed, index == 0, is_live(&listed.path, &live));

            if state.is_none() {
                let gate = Arc::clone(&gate);
                let git = Arc::clone(&git);
                let listed = listed.clone();
                let default = repo.default.clone();
                reading.spawn(async move {
                    let read = match gate.acquire_owned().await {
                        Ok(_permit) => probe(&git, &listed, default.as_deref()).await,
                        Err(closed) => Err(closed.to_string()),
                    };

                    (index, read)
                });
            }

            states.push(state);
        }

        while let Some(joined) = reading.join_next().await {
            let (index, read) = joined.map_err(|err| format!("a worktree read failed: {err}"))?;
            probes[index] = Some(read);
        }

        let mut taken = rescue_branches(self.git, &repo.main).await?;
        let mut entries = Vec::with_capacity(repo.worktrees.len());

        for ((listed, state), read) in repo.worktrees.iter().zip(states).zip(probes) {
            let (state, probe) = match (state, read) {
                (Some(state), _) => (state, None),
                (None, Some(read)) => (State::of_probe(listed, &read), read.ok()),
                (None, None) => unreachable!("every worktree without a state was read"),
            };
            let rescue_branch = match state.action() {
                Action::Rescue => {
                    let name = rescue_name(&listed.path, &taken);
                    taken.insert(name.clone());
                    Some(name)
                }
                Action::Keep | Action::Prune | Action::Remove => None,
            };
            entries.push(self.entry(&repo, listed, state, probe.as_ref(), rescue_branch));
        }

        Ok(Plan {
            repository: repo.main.display().to_string(),
            folder: folder(self.home, &repo.main),
            default_branch: repo
                .default
                .as_deref()
                .map(|name| short_ref(name).to_owned()),
            trash: folder(self.home, &self.trash.items()),
            entries,
        })
    }

    fn entry(
        &self,
        repo: &Repo,
        listed: &Listed,
        state: State,
        probe: Option<&Probe>,
        rescue_branch: Option<String>,
    ) -> Entry {
        let branch = match &listed.checkout {
            Checkout::Branch(name) => Some(name.clone()),
            Checkout::Detached | Checkout::Bare => None,
        };
        let delete_branch = if state == State::CleanMerged {
            branch.clone()
        } else {
            None
        };
        let action = state.action();
        let commands = commands(
            &repo.main,
            listed,
            &state,
            probe,
            rescue_branch.as_deref(),
            delete_branch.as_deref(),
            &self.trash.items(),
        );

        Entry {
            path: listed.path.display().to_string(),
            folder: folder(self.home, &listed.path),
            branch,
            head: listed.head.clone(),
            status_digest: probe.map(|probe| probe.digest.clone()).unwrap_or_default(),
            reason: state.reason(probe.map(|probe| &probe.untracked), repo.default.as_deref()),
            state,
            action,
            uncommitted: probe.map(|probe| Uncommitted {
                tracked: probe.tracked,
                untracked: probe.untracked,
                ignored: probe.ignored,
            }),
            rescue_branch,
            delete_branch,
            commands,
        }
    }

    /// Applies the chosen entries of a plan of the repository `any` is a
    /// worktree of, one at a time, and says what became of each, in the
    /// order given. `live` tells, when asked, the directories open sessions
    /// work in. Each entry is read again first and skipped if it no longer
    /// matches the plan; a skip or a failure stops only its own entry.
    pub async fn apply(
        &self,
        any: &Path,
        chosen: &[Chosen],
        live: impl Fn() -> Vec<PathBuf>,
    ) -> Vec<Applied> {
        let _held = APPLYING.lock().await;
        let mut outcomes: Vec<Option<Outcome>> = vec![None; chosen.len()];
        // Prunes first: one `git worktree prune` serves them all, and a
        // removal's own prune would leave them listed as gone.
        let mut pruning = Vec::new();
        let mut main = None;

        for (index, entry) in chosen.iter().enumerate() {
            if entry.action != Action::Prune {
                continue;
            }

            match self.recheck(any, entry, &live).await {
                Ok(ready) => {
                    pruning.push(index);
                    main = Some(ready.repo.main);
                }
                Err(skip) => outcomes[index] = Some(skipped(skip)),
            }
        }

        if let Some(main) = main {
            let pruned = prune(self.git, &main).await;

            for index in pruning {
                outcomes[index] = Some(match &pruned {
                    Ok(()) => Outcome::Done(Done::default()),
                    Err(error) => Outcome::Failed {
                        step: Step::Prune,
                        error: error.clone(),
                        done: Done::default(),
                    },
                });
            }
        }

        for (index, entry) in chosen.iter().enumerate() {
            outcomes[index] = Some(match entry.action {
                Action::Prune => continue,
                Action::Keep => skipped(Skip::Kept {
                    reason: "it was planned to be kept".to_owned(),
                }),
                Action::Remove | Action::Rescue => match self.recheck(any, entry, &live).await {
                    Ok(ready) => self.carry_out(ready).await,
                    Err(skip) => skipped(skip),
                },
            });
        }

        chosen
            .iter()
            .zip(outcomes)
            .map(|(entry, outcome)| Applied {
                path: entry.path.clone(),
                outcome: outcome
                    .unwrap_or_else(|| unreachable!("every chosen entry has an outcome")),
            })
            .collect()
    }

    /// Reads the worktree of `entry` afresh and holds it to the plan.
    async fn recheck(
        &self,
        any: &Path,
        entry: &Chosen,
        live: &impl Fn() -> Vec<PathBuf>,
    ) -> Result<Ready, Skip> {
        let repo = Repo::read(self.git, any)
            .await
            .map_err(|error| Skip::Unreadable { error })?;
        let listed = repo.find(&entry.path).cloned().ok_or(Skip::Gone)?;
        let main = listed.path == repo.main;
        let live = is_live(&listed.path, &canonical_all(&live()));
        let (state, probe) = match State::without_probe(&listed, main, live) {
            Some(state) => (state, None),
            None => {
                let read = probe(self.git, &listed, repo.default.as_deref()).await;
                (State::of_probe(&listed, &read), read.ok())
            }
        };

        if state.action() != entry.action {
            return Err(changed(&state, probe.as_ref(), repo.default.as_deref()));
        }

        if listed.head != entry.head {
            return Err(Skip::HeadMoved {
                now: listed.head.clone(),
            });
        }

        let digest = probe.as_ref().map_or("", |probe| probe.digest.as_str());

        if digest != entry.status_digest {
            return Err(Skip::StatusChanged);
        }

        Ok(Ready {
            repo,
            listed,
            state,
            probe,
        })
    }

    /// Rescues if the state calls for it, then removes.
    async fn carry_out(&self, ready: Ready) -> Outcome {
        let Ready {
            repo,
            listed,
            state,
            probe,
        } = ready;
        let mut done = Done {
            branch: match &listed.checkout {
                Checkout::Branch(name) => Some(name.clone()),
                Checkout::Detached | Checkout::Bare => None,
            },
            head: listed.head.clone(),
            ..Done::default()
        };
        let failed = |step: Step, error: String, done: Done| Outcome::Failed { step, error, done };

        if state.action() == Action::Rescue {
            let (Some(head), Some(probe)) = (listed.head.as_deref(), probe.as_ref()) else {
                unreachable!("a rescue is planned only for a read worktree with a commit");
            };

            let taken = match rescue_branches(self.git, &repo.main).await {
                Ok(taken) => taken,
                Err(error) => return failed(Step::CreateRef, error, done),
            };
            let name = rescue_name(&listed.path, &taken);
            let rescued = rescue(
                self.git,
                &repo.main,
                &listed.path,
                head,
                (state == State::Dirty).then_some(probe.index.as_path()),
                &name,
            )
            .await;

            if let Err(failure) = rescued {
                return failed(failure.step, failure.error, done);
            }

            done.rescue_branch = Some(name);
        }

        match self.trash.put(&listed.path, crate::engine::unix_seconds()) {
            Ok(target) => done.trashed_to = Some(target.display().to_string()),
            Err(error) => return failed(Step::Trash, error, done),
        }

        if let Err(error) = prune(self.git, &repo.main).await {
            return failed(Step::Prune, error, done);
        }

        if state == State::CleanMerged
            && let Some(branch) = done.branch.clone()
        {
            let deleted = git_in(
                self.git,
                &repo.main,
                &["branch", "-d", &branch],
                &[],
                WRITE_LIMIT,
            )
            .await;

            if let Err(error) = deleted {
                return failed(Step::DeleteBranch, error, done);
            }

            done.deleted_branch = true;
        }

        Outcome::Done(done)
    }
}

/// A chosen entry that still matches its plan, read afresh.
struct Ready {
    repo: Repo,
    listed: Listed,
    state: State,
    /// Read for a worktree to remove or rescue.
    probe: Option<Probe>,
}

fn skipped(skip: Skip) -> Outcome {
    Outcome::Skipped {
        why: skip.why(),
        skip,
    }
}

/// Why an entry whose state is now `state` no longer holds.
fn changed(state: &State, probe: Option<&Probe>, default: Option<&str>) -> Skip {
    match state.action() {
        Action::Keep => Skip::Kept {
            reason: state.reason(probe.map(|probe| &probe.untracked), default),
        },
        now @ (Action::Prune | Action::Remove | Action::Rescue) => Skip::ActionChanged { now },
    }
}

/// Points the new branch `name` at a commit of what is uncommitted in
/// `dir`, built with the scratch index `index`, or at `head` when there is
/// no index because nothing is uncommitted. The update is create-only: it
/// fails if `name` was taken meanwhile.
async fn rescue(
    git: &Path,
    main: &Path,
    dir: &Path,
    head: &str,
    index: Option<&Path>,
    name: &str,
) -> Result<(), Failure> {
    let commit = if let Some(index) = index {
        let env = [("GIT_INDEX_FILE", index.as_os_str())];
        let message = rescue_message(dir);
        let made = async {
            git_in(git, dir, &["read-tree", head], &env, WRITE_LIMIT)
                .await
                .map_err(Failure::at(Step::ReadTree))?;
            git_in(git, dir, &["add", "-A"], &env, WRITE_LIMIT)
                .await
                .map_err(Failure::at(Step::AddAll))?;
            let tree = git_in(git, dir, &["write-tree"], &env, WRITE_LIMIT)
                .await
                .map_err(Failure::at(Step::WriteTree))?;

            git_in(
                git,
                dir,
                &[
                    "commit-tree",
                    "--no-gpg-sign",
                    tree.trim(),
                    "-p",
                    head,
                    "-m",
                    &message,
                ],
                &[],
                WRITE_LIMIT,
            )
            .await
            .map_err(Failure::at(Step::CommitTree))
        }
        .await;

        if let Err(err) = fs::remove_file(index)
            && err.kind() != ErrorKind::NotFound
        {
            // Left in the administrative directory, which pruning removes.
            tracing::warn!(path = %index.display(), error = %err, "cannot remove a rescue index");
        }

        made?.trim().to_owned()
    } else {
        head.to_owned()
    };
    git_in(
        git,
        main,
        &["update-ref", &format!("refs/heads/{name}"), &commit, ""],
        &[],
        WRITE_LIMIT,
    )
    .await
    .map_err(Failure::at(Step::CreateRef))?;

    Ok(())
}

fn rescue_message(dir: &Path) -> String {
    format!("Rescue uncommitted work from {}", dir.display())
}

async fn prune(git: &Path, main: &Path) -> Result<(), String> {
    git_in(
        git,
        main,
        &["worktree", "prune", "--expire", "now"],
        &[],
        WRITE_LIMIT,
    )
    .await
    .map(drop)
}

/// The exact commands applying an entry runs; `<tree>` and `<commit>`
/// stand for what the commands before them print.
fn commands(
    main: &Path,
    listed: &Listed,
    state: &State,
    probe: Option<&Probe>,
    rescue_branch: Option<&str>,
    delete_branch: Option<&str>,
    trash: &Path,
) -> Vec<String> {
    let dir = &listed.path;
    let prune = shown(None, main, &["worktree", "prune", "--expire", "now"]);
    let trash_it = format!(
        "mv {} {}/",
        shell_quote_arg(&dir.display().to_string()),
        shell_quote_arg(&trash.display().to_string())
    );

    match (state.action(), &listed.head, probe) {
        (Action::Keep, _, _) => Vec::new(),
        (Action::Prune, _, _) => vec![prune],
        (Action::Remove, _, _) => {
            let mut out = vec![trash_it, prune];

            if let Some(branch) = delete_branch {
                out.push(shown(None, main, &["branch", "-d", branch]));
            }

            out
        }
        (Action::Rescue, Some(head), Some(probe)) => {
            let name = format!("refs/heads/{}", rescue_branch.unwrap_or("rescue/<name>"));
            let mut out = Vec::new();
            let commit = if *state == State::Dirty {
                let index = Some(probe.index.as_path());
                let message = rescue_message(dir);
                out.push(shown(index, dir, &["read-tree", head]));
                out.push(shown(index, dir, &["add", "-A"]));
                out.push(shown(index, dir, &["write-tree"]));
                out.push(shown(
                    None,
                    dir,
                    &[
                        "commit-tree",
                        "--no-gpg-sign",
                        "<tree>",
                        "-p",
                        head,
                        "-m",
                        &message,
                    ],
                ));

                "<commit>"
            } else {
                head.as_str()
            };
            out.push(shown(None, main, &["update-ref", &name, commit, ""]));
            out.push(trash_it);
            out.push(prune);
            out
        }
        (Action::Rescue, _, _) => {
            unreachable!("a rescue is planned only for a read worktree with a commit")
        }
    }
}

fn shown(index: Option<&Path>, dir: &Path, args: &[&str]) -> String {
    let mut out = String::new();

    if let Some(index) = index {
        out.push_str("GIT_INDEX_FILE=");
        out.push_str(&shell_quote_arg(&index.display().to_string()));
        out.push(' ');
    }

    out.push_str("git -C ");
    out.push_str(&shell_quote_arg(&dir.display().to_string()));

    for arg in args {
        out.push(' ');
        out.push_str(&shell_quote_arg(arg));
    }

    out
}

/// The repository's `rescue/` branches.
async fn rescue_branches(git: &Path, main: &Path) -> Result<BTreeSet<String>, String> {
    let listed = git_in(
        git,
        main,
        &["for-each-ref", "--format=%(refname)", "refs/heads/rescue/"],
        &[],
        READ_LIMIT,
    )
    .await?;

    Ok(listed
        .lines()
        .filter_map(|name| name.strip_prefix("refs/heads/"))
        .map(str::to_owned)
        .collect())
}

/// `rescue/<directory name>`, with a number after it when that is taken.
fn rescue_name(dir: &Path, taken: &BTreeSet<String>) -> String {
    let base = format!(
        "rescue/{}",
        ref_component(dir.file_name().unwrap_or_default())
    );

    if !taken.contains(&base) {
        return base;
    }

    // `taken` is finite, so a free number turns up.
    let mut number = 2_u32;

    loop {
        let name = format!("{base}-{number}");

        if !taken.contains(&name) {
            return name;
        }

        number += 1;
    }
}

/// `name` as one component of a branch name `git check-ref-format`
/// accepts: only letters, digits, `-`, `_` and single dots inside.
fn ref_component(name: &OsStr) -> String {
    let mut out = String::new();

    for ch in name.to_string_lossy().chars() {
        let ch = if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
            ch
        } else {
            '-'
        };

        if ch == '.' && out.ends_with('.') {
            continue;
        }

        out.push(ch);
    }

    let trimmed = out
        .trim_start_matches(['.', '-'])
        .trim_end_matches('.')
        .trim_end_matches(".lock")
        .trim_end_matches('.');

    if trimmed.is_empty() {
        "worktree".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Runs git in `dir`: its output when it succeeds, else what it said, on
/// one line.
async fn git_in(
    git: &Path,
    dir: &Path,
    args: &[&str],
    env: &[(&str, &OsStr)],
    limit: Duration,
) -> Result<String, String> {
    let mut argv: Vec<&OsStr> = Vec::with_capacity(args.len() + 2);
    argv.push(OsStr::new("-C"));
    argv.push(dir.as_os_str());
    argv.extend(args.iter().map(OsStr::new));
    let out = run_env(git, &argv, env, None, None, limit)
        .await
        .map_err(|err| one_line(&err))?;

    if out.success {
        Ok(out.stdout)
    } else if out.stderr.trim().is_empty() {
        Err(format!(
            "git {} failed",
            args.first().copied().unwrap_or_default()
        ))
    } else {
        Err(one_line(&out.stderr))
    }
}

fn one_line(text: &str) -> String {
    clip(
        &text.split_whitespace().collect::<Vec<_>>().join(" "),
        ERROR_CHARS,
    )
}

fn canonical_all(dirs: &[PathBuf]) -> Vec<PathBuf> {
    dirs.iter().map(|dir| canonical(dir)).collect()
}

/// `dir` with links resolved, or as given when it cannot be.
fn canonical(dir: &Path) -> PathBuf {
    fs::canonicalize(dir).unwrap_or_else(|_| dir.to_owned())
}

/// Whether a session works in `dir` or below it.
fn is_live(dir: &Path, live: &[PathBuf]) -> bool {
    let dir = canonical(dir);
    live.iter().any(|open| open.starts_with(&dir))
}

fn folder(home: &Path, path: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(inside) if inside.as_os_str().is_empty() => "~".to_owned(),
        Ok(inside) => format!("~/{}", inside.display()),
        Err(_) => path.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::process::Command;

    use super::*;

    /// A repository on `main` with one commit, its worktrees beside it, and
    /// a Trash of its own.
    struct World {
        dir: tempfile::TempDir,
        trash: Trash,
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );

        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    fn succeeds(dir: &Path, args: &[&str]) -> bool {
        Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap()
            .status
            .success()
    }

    impl World {
        fn new() -> World {
            let dir = tempfile::tempdir().unwrap();
            // Canonical, so the paths git lists match the ones made here.
            let root = fs::canonicalize(dir.path()).unwrap();
            let repo = root.join("repo");
            fs::create_dir(&repo).unwrap();
            git(&repo, &["init", "-q", "-b", "main"]);
            git(&repo, &["config", "user.name", "Test"]);
            git(&repo, &["config", "user.email", "test@example.com"]);
            git(&repo, &["config", "commit.gpgsign", "false"]);
            fs::write(repo.join("README.md"), "hello\n").unwrap();
            fs::write(repo.join(".gitignore"), "*.env\n").unwrap();
            git(&repo, &["add", "."]);
            git(&repo, &["commit", "-q", "-m", "initial"]);
            let trash = Trash::Folder(root.join("trash"));
            World { dir, trash }
        }

        fn root(&self) -> PathBuf {
            fs::canonicalize(self.dir.path()).unwrap()
        }

        fn repo(&self) -> PathBuf {
            self.root().join("repo")
        }

        /// Adds the worktree `name` beside the repository; `how` is what
        /// follows the path in `git worktree add`.
        fn worktree(&self, name: &str, how: &[&str]) -> PathBuf {
            let path = self.root().join(name);
            let mut args = vec!["worktree", "add", "-q", path.to_str().unwrap()];
            args.extend_from_slice(how);
            git(&self.repo(), &args);
            path
        }

        fn tidy(&self) -> Tidy<'_> {
            Tidy {
                git: Path::new("git"),
                home: self.dir.path(),
                trash: &self.trash,
            }
        }

        async fn plan(&self, live: &[PathBuf]) -> Plan {
            self.tidy().plan(&self.repo(), live).await.unwrap()
        }

        async fn apply(&self, chosen: &[Chosen]) -> Vec<Applied> {
            self.tidy().apply(&self.repo(), chosen, Vec::new).await
        }

        fn listed(&self) -> Vec<String> {
            git(&self.repo(), &["worktree", "list", "--porcelain"])
                .lines()
                .filter_map(|line| line.strip_prefix("worktree "))
                .map(str::to_owned)
                .collect()
        }
    }

    fn entry<'a>(plan: &'a Plan, path: &Path) -> &'a Entry {
        plan.entries
            .iter()
            .find(|entry| Path::new(&entry.path) == path)
            .unwrap_or_else(|| panic!("{} is not in {plan:#?}", path.display()))
    }

    fn chosen(entry: &Entry) -> Chosen {
        Chosen {
            path: entry.path.clone(),
            head: entry.head.clone(),
            status_digest: entry.status_digest.clone(),
            action: entry.action,
        }
    }

    fn done(applied: &Applied) -> &Done {
        match &applied.outcome {
            Outcome::Done(done) => done,
            other => panic!("{} was not done: {other:?}", applied.path),
        }
    }

    fn skip(applied: &Applied) -> &Skip {
        match &applied.outcome {
            Outcome::Skipped { skip, .. } => skip,
            other => panic!("{} was not skipped: {other:?}", applied.path),
        }
    }

    #[tokio::test]
    async fn each_worktree_is_classified_by_its_state() {
        let world = World::new();
        let repo = world.repo();
        let locked = world.worktree("locked", &["-b", "locked"]);
        git(
            &repo,
            &[
                "worktree",
                "lock",
                "--reason",
                "on a stick",
                locked.to_str().unwrap(),
            ],
        );
        let live = world.worktree("live", &["-b", "live"]);
        let gone = world.worktree("gone", &["-b", "gone"]);
        fs::rename(&gone, world.root().join("moved-away")).unwrap();
        let merged = world.worktree("merged", &["-b", "merged"]);
        let unmerged = world.worktree("unmerged", &["-b", "unmerged"]);
        git(&unmerged, &["commit", "-q", "--allow-empty", "-m", "ahead"]);
        world.worktree("contained", &["--detach", "main"]);
        let orphan = world.worktree("orphan", &["--detach", "main"]);
        git(&orphan, &["commit", "-q", "--allow-empty", "-m", "loose"]);
        let tracked = world.worktree("tracked", &["-b", "tracked"]);
        fs::write(tracked.join("README.md"), "changed\n").unwrap();
        let untracked = world.worktree("untracked", &["-b", "untracked"]);
        fs::write(untracked.join("notes.txt"), "new\n").unwrap();
        let big = world.worktree("big", &["-b", "big"]);
        // Sparse: its size is what is on record, not what is written.
        fs::File::create(big.join("model.bin"))
            .unwrap()
            .set_len(UNTRACKED_FILE_CAP + 1)
            .unwrap();

        let plan = world.plan(&[live.join("src")]).await;

        let states: BTreeMap<&str, (State, Action)> = plan
            .entries
            .iter()
            .filter(|entry| Path::new(&entry.path) != gone)
            .map(|entry| {
                let name = Path::new(&entry.path)
                    .file_name()
                    .unwrap()
                    .to_str()
                    .unwrap();

                (name, (entry.state.clone(), entry.action))
            })
            .collect();
        let locked_state = State::Locked {
            reason: "on a stick".to_owned(),
        };
        let expected = BTreeMap::from([
            ("repo", (State::Main, Action::Keep)),
            ("locked", (locked_state, Action::Keep)),
            ("live", (State::Live, Action::Keep)),
            ("merged", (State::CleanMerged, Action::Remove)),
            ("unmerged", (State::CleanUnmerged, Action::Remove)),
            ("contained", (State::CleanContained, Action::Remove)),
            ("orphan", (State::CleanOrphan, Action::Rescue)),
            ("tracked", (State::Dirty, Action::Rescue)),
            ("untracked", (State::Dirty, Action::Rescue)),
            ("big", (State::TooLarge, Action::Keep)),
        ]);
        assert_eq!(states, expected);
        let gone_entry = entry(&plan, &gone);
        assert!(
            matches!(gone_entry.state, State::Prunable { .. }),
            "{gone_entry:?}"
        );
        assert_eq!(gone_entry.action, Action::Prune);
        assert_eq!(
            entry(&plan, &merged).delete_branch.as_deref(),
            Some("merged")
        );
        assert_eq!(entry(&plan, &unmerged).delete_branch, None);
        assert_eq!(
            entry(&plan, &tracked).rescue_branch.as_deref(),
            Some("rescue/tracked")
        );
        let untracked_counts = entry(&plan, &untracked).uncommitted.clone().unwrap();
        assert_eq!(
            (untracked_counts.tracked, untracked_counts.untracked.files),
            (0, 1)
        );
        assert_eq!(plan.default_branch.as_deref(), Some("main"));
    }

    #[tokio::test]
    async fn a_bare_repository_is_kept() {
        let world = World::new();
        let bare = world.root().join("bare.git");
        let source = world.repo();
        git(
            &world.root(),
            &[
                "clone",
                "-q",
                "--bare",
                source.to_str().unwrap(),
                bare.to_str().unwrap(),
            ],
        );
        let linked = world.root().join("linked");
        git(
            &bare,
            &["worktree", "add", "-q", linked.to_str().unwrap(), "main"],
        );

        let plan = world.tidy().plan(&linked, &[]).await.unwrap();

        assert_eq!(entry(&plan, &bare).state, State::Bare);
        assert_eq!(entry(&plan, &bare).action, Action::Keep);
    }

    #[tokio::test]
    async fn a_clean_merged_worktree_goes_to_the_trash_with_its_ignored_files_and_its_branch_is_deleted()
     {
        let world = World::new();
        let merged = world.worktree("merged", &["-b", "merged"]);
        fs::write(merged.join("local.env"), "SECRET=1\n").unwrap();
        let plan = world.plan(&[]).await;
        let planned = entry(&plan, &merged);
        assert_eq!(planned.uncommitted.as_ref().unwrap().ignored.files, 1);

        let applied = world.apply(&[chosen(planned)]).await;

        let did = done(&applied[0]);
        let trashed = PathBuf::from(did.trashed_to.as_deref().unwrap());
        assert!(
            trashed.starts_with(world.root().join("trash")),
            "{trashed:?}"
        );
        assert_eq!(
            fs::read_to_string(trashed.join("local.env")).unwrap(),
            "SECRET=1\n"
        );
        assert!(!merged.exists());
        assert!(did.deleted_branch);
        assert!(!succeeds(
            &world.repo(),
            &["rev-parse", "--verify", "refs/heads/merged"]
        ));
        assert_eq!(world.listed(), [world.repo().display().to_string()]);
    }

    #[tokio::test]
    async fn a_dirty_worktree_is_rescued_to_a_branch_before_it_goes_to_the_trash() {
        let world = World::new();
        let dirty = world.worktree("dirty", &["-b", "dirty"]);
        let before = git(&dirty, &["rev-parse", "HEAD"]);
        fs::write(dirty.join("README.md"), "changed\n").unwrap();
        fs::write(dirty.join("notes.txt"), "new\n").unwrap();
        fs::write(dirty.join("local.env"), "SECRET=1\n").unwrap();
        let plan = world.plan(&[]).await;
        let planned = entry(&plan, &dirty);
        assert_eq!(planned.action, Action::Rescue);

        let applied = world.apply(&[chosen(planned)]).await;

        let did = done(&applied[0]);
        assert_eq!(did.rescue_branch.as_deref(), Some("rescue/dirty"));
        let repo = world.repo();
        assert_eq!(git(&repo, &["show", "rescue/dirty:README.md"]), "changed");
        assert_eq!(git(&repo, &["show", "rescue/dirty:notes.txt"]), "new");
        assert!(!succeeds(
            &repo,
            &["cat-file", "-e", "rescue/dirty:local.env"]
        ));
        assert_eq!(git(&repo, &["rev-parse", "rescue/dirty^"]), before);
        assert_eq!(git(&repo, &["rev-parse", "dirty"]), before);
        let trashed = PathBuf::from(did.trashed_to.as_deref().unwrap());
        assert_eq!(
            fs::read_to_string(trashed.join("local.env")).unwrap(),
            "SECRET=1\n"
        );
        assert!(!dirty.exists());
    }

    #[tokio::test]
    async fn a_failed_move_leaves_the_rescued_worktree_with_its_branch_and_index_as_they_were() {
        let mut world = World::new();
        let dirty = world.worktree("dirty", &["-b", "dirty"]);
        fs::write(dirty.join("staged.txt"), "staged\n").unwrap();
        git(&dirty, &["add", "staged.txt"]);
        fs::write(dirty.join("README.md"), "changed\n").unwrap();
        let index = admin_dir(&dirty).unwrap().join("index");
        let index_before = fs::read(&index).unwrap();
        let status_before = git(&dirty, &["status", "--porcelain"]);
        let head_before = git(&dirty, &["rev-parse", "HEAD"]);
        let blocked = world.root().join("not-a-dir");
        fs::write(&blocked, "").unwrap();
        world.trash = Trash::Folder(blocked);
        let plan = world.plan(&[]).await;

        let applied = world.apply(&[chosen(entry(&plan, &dirty))]).await;

        match &applied[0].outcome {
            Outcome::Failed { step, done, .. } => {
                assert_eq!(*step, Step::Trash);
                assert_eq!(done.rescue_branch.as_deref(), Some("rescue/dirty"));
            }
            other => panic!("the move did not fail: {other:?}"),
        }

        assert!(dirty.exists());
        assert_eq!(fs::read(&index).unwrap(), index_before);
        assert_eq!(git(&dirty, &["status", "--porcelain"]), status_before);
        assert_eq!(git(&dirty, &["rev-parse", "HEAD"]), head_before);
        assert_eq!(git(&dirty, &["symbolic-ref", "HEAD"]), "refs/heads/dirty");
        assert_eq!(
            git(&world.repo(), &["show", "rescue/dirty:staged.txt"]),
            "staged"
        );
    }

    #[tokio::test]
    async fn an_entry_whose_head_moved_after_planning_is_skipped() {
        let world = World::new();
        let merged = world.worktree("merged", &["-b", "merged"]);
        let plan = world.plan(&[]).await;
        git(&merged, &["commit", "-q", "--allow-empty", "-m", "later"]);

        let applied = world.apply(&[chosen(entry(&plan, &merged))]).await;

        assert!(
            matches!(skip(&applied[0]), Skip::HeadMoved { .. }),
            "{applied:?}"
        );
        assert!(merged.exists());
    }

    #[tokio::test]
    async fn an_entry_whose_changes_moved_after_planning_is_skipped() {
        let world = World::new();
        let dirty = world.worktree("dirty", &["-b", "dirty"]);
        fs::write(dirty.join("notes.txt"), "new\n").unwrap();
        let plan = world.plan(&[]).await;
        fs::write(dirty.join("more.txt"), "newer\n").unwrap();

        let applied = world.apply(&[chosen(entry(&plan, &dirty))]).await;

        assert_eq!(skip(&applied[0]), &Skip::StatusChanged);
        assert!(dirty.exists());
    }

    #[tokio::test]
    async fn the_main_a_locked_an_oversized_or_a_now_live_worktree_is_never_touched() {
        let world = World::new();
        let repo = world.repo();
        let locked = world.worktree("locked", &["-b", "locked"]);
        git(&repo, &["worktree", "lock", locked.to_str().unwrap()]);
        let big = world.worktree("big", &["-b", "big"]);
        fs::File::create(big.join("model.bin"))
            .unwrap()
            .set_len(UNTRACKED_FILE_CAP + 1)
            .unwrap();
        let busy = world.worktree("busy", &["-b", "busy"]);
        let plan = world.plan(&[]).await;
        // As a page might send them, asking for what the plan kept.
        let forged = |path: &Path, action: Action| {
            let planned = entry(&plan, path);

            Chosen {
                action,
                ..chosen(planned)
            }
        };
        let chosen = [
            forged(&repo, Action::Remove),
            forged(&locked, Action::Remove),
            forged(&big, Action::Rescue),
            chosen(entry(&plan, &busy)),
        ];

        let applied = world
            .tidy()
            .apply(&repo, &chosen, || vec![busy.clone()])
            .await;

        for applied in &applied {
            assert!(matches!(skip(applied), Skip::Kept { .. }), "{applied:?}");
        }

        for dir in [&repo, &locked, &big, &busy] {
            assert!(dir.exists(), "{} was moved", dir.display());
        }
    }

    #[tokio::test]
    async fn a_taken_rescue_name_gets_a_number() {
        let world = World::new();
        let orphan = world.worktree("orphan", &["--detach", "main"]);
        git(&orphan, &["commit", "-q", "--allow-empty", "-m", "loose"]);
        let loose = git(&orphan, &["rev-parse", "HEAD"]);
        git(&world.repo(), &["branch", "rescue/orphan"]);
        let plan = world.plan(&[]).await;
        let planned = entry(&plan, &orphan);
        assert_eq!(planned.rescue_branch.as_deref(), Some("rescue/orphan-2"));

        let applied = world.apply(&[chosen(planned)]).await;

        assert_eq!(
            done(&applied[0]).rescue_branch.as_deref(),
            Some("rescue/orphan-2")
        );
        assert_eq!(git(&world.repo(), &["rev-parse", "rescue/orphan-2"]), loose);
    }

    #[tokio::test]
    async fn a_worktree_whose_directory_is_gone_has_its_record_pruned() {
        let world = World::new();
        let gone = world.worktree("gone", &["-b", "gone"]);
        fs::rename(&gone, world.root().join("moved-away")).unwrap();
        let plan = world.plan(&[]).await;

        let applied = world.apply(&[chosen(entry(&plan, &gone))]).await;

        done(&applied[0]);
        assert_eq!(world.listed(), [world.repo().display().to_string()]);
    }

    #[tokio::test]
    async fn an_xdg_trash_records_where_each_worktree_came_from() {
        let mut world = World::new();
        let trash = world.root().join("xdg-trash");
        world.trash = Trash::Xdg(trash.clone());
        let merged = world.worktree("with space", &["-b", "merged"]);
        let plan = world.plan(&[]).await;

        let applied = world.apply(&[chosen(entry(&plan, &merged))]).await;

        let trashed = PathBuf::from(done(&applied[0]).trashed_to.as_deref().unwrap());
        assert_eq!(trashed.parent(), Some(trash.join("files").as_path()));
        let mut info_name = trashed.file_name().unwrap().to_os_string();
        info_name.push(".trashinfo");
        let info = fs::read_to_string(trash.join("info").join(info_name)).unwrap();
        let origin = merged.display().to_string().replace(' ', "%20");
        assert!(info.contains(&format!("\nPath={origin}\n")), "{info}");
    }
}

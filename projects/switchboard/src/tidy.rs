//! Tidies one repository's git worktrees. [`Tidy::plan`] reads fresh git
//! state and proposes, for each worktree, to keep it, move it to the Trash,
//! or rescue its uncommitted work to a branch and then move it, and for
//! each record of a missing directory, to move that record to the Trash.
//! [`Tidy::apply`] carries out the entries the user chose, each checked
//! again right before it acts.
//!
//! Nothing here deletes work. A worktree's folder, ignored files included,
//! and its administrative directory under `<common dir>/worktrees/` (index,
//! HEAD and its reflog, per-worktree refs, submodule repositories,
//! operation state) each move to the Trash by a single `rename(2)` that
//! never replaces; moving both back restores the worktree. No
//! `git worktree prune` runs, so no other record is touched. Uncommitted
//! work is first committed the way `git stash` does, from a copy of the
//! worktree's index onto a new `rescue/<name>` branch: no hook runs and the
//! worktree's branch and index stay as they were. The only ref deleted is a
//! merged branch, and only at the commit the plan saw.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{ErrorKind, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rustix::fs::{CWD, RenameFlags, renameat_with};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::{Mutex, Semaphore};
use tokio::task::JoinSet;

use crate::calendar::{Civil, utc_civil};
use crate::object::hex;
use crate::run::run_env;
use crate::transcript::{clip, shell_quote_arg};

/// How long a git call that only reads may take, and counting a
/// worktree's files.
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
/// What a worktree's administrative directory is called in the Trash,
/// after the name its folder got there.
const METADATA_SUFFIX: &str = ".git-worktree";
/// Files or directories in an administrative directory that mean an
/// operation is under way, and what each says.
const OPERATIONS: [(&str, &str); 6] = [
    ("rebase-merge", "a rebase"),
    ("rebase-apply", "a rebase or `git am`"),
    ("MERGE_HEAD", "a merge"),
    ("CHERRY_PICK_HEAD", "a cherry-pick"),
    ("REVERT_HEAD", "a revert"),
    ("BISECT_LOG", "a bisect"),
];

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

    /// Makes the directory items land in, and says which device it is on.
    fn prepare(&self) -> Result<u64, String> {
        let items = self.items();
        fs::create_dir_all(&items)
            .map_err(|err| format!("cannot make {}: {err}", items.display()))?;

        device(&items)
    }

    /// Moves the directory `source` into the Trash as `stem`, or `stem N`
    /// when that is taken, and returns where it went. Only a rename that
    /// never replaces: a move to another volume fails rather than copy and
    /// delete.
    fn put(&self, source: &Path, stem: &OsStr, now: i64) -> Result<PathBuf, String> {
        let kind = fs::symlink_metadata(source)
            .map_err(|err| format!("cannot read {}: {err}", source.display()))?
            .file_type();

        if !kind.is_dir() {
            return Err(format!("{} is not a directory", source.display()));
        }

        let items = self.items();

        for attempt in 1..=TRASH_NAMES {
            let mut name = stem.to_os_string();

            if attempt > 1 {
                name.push(format!(" {attempt}"));
            }

            let target = items.join(&name);
            let info = match self {
                Trash::Folder(_) => None,
                Trash::Xdg(trash) => match reserve_info(trash, &name, source, now)? {
                    Some(info) => Some(info),
                    None => continue,
                },
            };

            match renameat_with(CWD, source, CWD, target.as_path(), RenameFlags::NOREPLACE) {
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
                            source.display(),
                            items.display(),
                            std::io::Error::from(err)
                        ));
                    }
                }
            }
        }

        Err(format!(
            "no free name for {} in {}",
            source.display(),
            items.display()
        ))
    }
}

/// `<name> <UTC date and time> UTC`, what a folder is called in the Trash.
fn trash_stem(name: &OsStr, now: i64) -> OsString {
    let at = utc_civil(now);
    let mut stem = name.to_os_string();
    stem.push(format!(
        " {}-{:02}-{:02} {:02}.{:02}.{:02} UTC",
        at.year, at.month, at.day, at.hour, at.minute, at.second
    ));

    stem
}

fn device(path: &Path) -> Result<u64, String> {
    fs::metadata(path)
        .map(|meta| meta.dev())
        .map_err(|err| format!("cannot read {}: {err}", path.display()))
}

/// Writes the `.trashinfo` that names where `name` came from, before the
/// move as the freedesktop.org spec asks. `None` when the name is taken.
fn reserve_info(
    trash: &Path,
    name: &OsStr,
    origin: &Path,
    now: i64,
) -> Result<Option<PathBuf>, String> {
    let at = local_civil(now)?;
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

/// `now` in the system's local time zone, which a `.trashinfo` records.
fn local_civil(now: i64) -> Result<Civil, String> {
    let time: libc::time_t = now;
    let mut tm = std::mem::MaybeUninit::<libc::tm>::uninit();
    // SAFETY: `localtime_r` reads `time` and writes only into `tm`, both
    // valid for the call; it is the reentrant form, so no shared buffer is
    // involved.
    let filled = unsafe { libc::localtime_r(&time, tm.as_mut_ptr()) };

    if filled.is_null() {
        return Err("cannot read the local time".to_owned());
    }

    // SAFETY: `localtime_r` returned non-null, so it filled `tm`.
    let tm = unsafe { tm.assume_init() };

    Ok(Civil {
        year: i64::from(tm.tm_year) + 1900,
        month: i64::from(tm.tm_mon) + 1,
        day: i64::from(tm.tm_mday),
        hour: i64::from(tm.tm_hour),
        minute: i64::from(tm.tm_min),
        second: i64::from(tm.tm_sec),
    })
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

impl Checkout {
    fn branch(&self) -> Option<&str> {
        match self {
            Checkout::Branch(name) => Some(name),
            Checkout::Detached | Checkout::Bare => None,
        }
    }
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
                listed.head = Some(value.to_owned()).filter(|oid| oid.bytes().any(|b| b != b'0'));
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

/// A repository as `git worktree list` and its common directory give it.
struct Repo {
    /// The main worktree, or the bare repository: git's first record.
    main: PathBuf,
    worktrees: Vec<Listed>,
    /// Each worktree's path with links resolved, or as listed when its
    /// directory is gone.
    canonical: Vec<PathBuf>,
    /// Each linked worktree's administrative directory, when found.
    admin: Vec<Option<PathBuf>>,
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
        let common = git_in(
            git,
            &main,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
            &[],
            READ_LIMIT,
        )
        .await?;
        let canonical = worktrees
            .iter()
            .map(|listed| canonical(&listed.path))
            .collect::<Vec<_>>();
        let admin = admin_dirs(Path::new(common.trim()), &worktrees, &canonical);
        let default = default_branch(git, &main).await;

        Ok(Repo {
            main,
            worktrees,
            canonical,
            admin,
            default,
        })
    }

    fn find(&self, path: &str) -> Option<usize> {
        self.worktrees
            .iter()
            .position(|listed| listed.path.as_os_str() == OsStr::new(path))
    }

    /// The default branch's own name: `main` for `refs/remotes/origin/main`.
    fn default_name(&self) -> Option<&str> {
        let full = self.default.as_deref()?;

        Some(match full.strip_prefix("refs/remotes/") {
            Some(remote) => remote.split_once('/').map_or(remote, |(_, name)| name),
            None => full.strip_prefix("refs/heads/").unwrap_or(full),
        })
    }

    /// Another listed worktree inside the one at `index`.
    fn nested_in(&self, index: usize) -> Option<&Path> {
        let outer = &self.canonical[index];

        self.canonical
            .iter()
            .enumerate()
            .find(|(other, inner)| *other != index && *inner != outer && inner.starts_with(outer))
            .map(|(other, _)| self.worktrees[other].path.as_path())
    }

    /// The branch `index` has checked out, and may be deleted with it:
    /// merged, not the default branch, and checked out nowhere else.
    fn deletable_branch(&self, index: usize, state: &State) -> Option<String> {
        let branch = self.worktrees[index].checkout.branch()?;
        let elsewhere = self
            .worktrees
            .iter()
            .enumerate()
            .any(|(other, listed)| other != index && listed.checkout.branch() == Some(branch));

        (*state == State::CleanMerged && self.default_name() != Some(branch) && !elsewhere)
            .then(|| branch.to_owned())
    }
}

/// Finds each linked worktree's administrative directory: the one under
/// `<common>/worktrees/` whose `gitdir` file names the worktree.
fn admin_dirs(common: &Path, worktrees: &[Listed], resolved: &[PathBuf]) -> Vec<Option<PathBuf>> {
    let mut found: Vec<(PathBuf, PathBuf, PathBuf)> = Vec::new();

    if let Ok(entries) = fs::read_dir(common.join("worktrees")) {
        for entry in entries.flatten() {
            let admin = entry.path();

            let Ok(text) = fs::read_to_string(admin.join("gitdir")) else {
                continue;
            };

            let named = Path::new(text.trim());
            let dot_git = if named.is_absolute() {
                named.to_owned()
            } else {
                admin.join(named)
            };
            let dir = match dot_git.file_name() {
                Some(name) if name == ".git" => {
                    dot_git.parent().map_or(dot_git.clone(), Path::to_owned)
                }
                _ => dot_git,
            };
            let dir = lexical(&dir);
            found.push((canonical(&dir), dir, admin));
        }
    }

    worktrees
        .iter()
        .zip(resolved)
        .enumerate()
        .map(|(index, (listed, resolved))| {
            if index == 0 {
                return None;
            }

            let listed = lexical(&listed.path);

            found
                .iter()
                .find(|(canonical, dir, _)| *dir == listed || canonical == resolved)
                .map(|(_, _, admin)| admin.clone())
        })
        .collect()
}

/// `path` with `.` and `..` resolved by name alone.
fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();

    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }

    out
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

impl Tally {
    fn files_text(&self) -> String {
        let files = if self.files == 1 { "file" } else { "files" };

        if self.complete {
            format!("{} {files}", self.files)
        } else {
            format!("at least {} {files}", self.files)
        }
    }
}

/// Counts the files at `paths` under `root`, descending into directories
/// without following links or leaving `root`'s filesystem, up to `most`
/// files and until `deadline`.
fn tally(root: &Path, paths: &[String], most: u64, deadline: Instant) -> Tally {
    let mut tally = Tally {
        complete: true,
        ..Tally::default()
    };

    let Ok(root_device) = device(root) else {
        tally.complete = false;
        return tally;
    };

    let mut stack: Vec<PathBuf> = paths.iter().map(|rel| root.join(rel)).collect();
    let mut seen = 0_u32;

    while let Some(path) = stack.pop() {
        seen = seen.wrapping_add(1);

        if tally.files >= most || (seen.is_multiple_of(256) && Instant::now() >= deadline) {
            tally.complete = false;
            break;
        }

        let Ok(meta) = fs::symlink_metadata(&path) else {
            tally.complete = false;
            continue;
        };

        if meta.dev() != root_device {
            tally.complete = false;
            continue;
        }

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

/// Whether a read counts the ignored files that would go to the Trash.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ignored {
    Count,
    /// Applying needs only what decides the action.
    Skip,
}

/// A linked worktree's state as read from git.
#[derive(Clone, Debug)]
struct Probe {
    /// Digest of the status output: any change to what is uncommitted
    /// changes it.
    digest: String,
    tracked: u64,
    unmerged: bool,
    untracked: Tally,
    ignored: Option<Tally>,
    /// On a branch: HEAD is in the default branch. Detached: a branch or
    /// tag holds HEAD.
    reachable: bool,
}

async fn probe(
    git: &Path,
    listed: &Listed,
    default: Option<&str>,
    ignored: Ignored,
) -> Result<Probe, String> {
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
    let parsed = parse_status(&status);
    let ignored_paths = match ignored {
        Ignored::Skip => None,
        Ignored::Count => {
            let listed = git_in(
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

            Some(
                listed
                    .split('\0')
                    .filter(|rel| !rel.is_empty())
                    .map(|rel| rel.trim_end_matches('/').to_owned())
                    .collect::<Vec<_>>(),
            )
        }
    };
    let reachable = match &listed.checkout {
        Checkout::Branch(_) => match default {
            Some(default) => is_ancestor(git, dir, "HEAD", default).await?,
            None => false,
        },
        Checkout::Detached => held_by_a_ref(git, dir, "HEAD").await?,
        Checkout::Bare => false,
    };
    let root = dir.clone();
    let untracked = parsed.untracked;
    let (untracked, ignored) = tokio::task::spawn_blocking(move || {
        let deadline = Instant::now() + READ_LIMIT;

        (
            tally(&root, &untracked, UNTRACKED_FILES_CAP + 1, deadline),
            ignored_paths.map(|paths| tally(&root, &paths, IGNORED_FILES_COUNTED, deadline)),
        )
    })
    .await
    .map_err(|err| format!("cannot count files: {err}"))?;

    Ok(Probe {
        digest,
        tracked: parsed.tracked,
        unmerged: parsed.unmerged,
        untracked,
        ignored,
        reachable,
    })
}

struct Status {
    tracked: u64,
    unmerged: bool,
    untracked: Vec<String>,
}

/// What `git status --porcelain=v2 -z` output says is uncommitted.
fn parse_status(output: &str) -> Status {
    let mut status = Status {
        tracked: 0,
        unmerged: false,
        untracked: Vec::new(),
    };
    let mut records = output.split('\0');

    while let Some(record) = records.next() {
        if let Some(path) = record.strip_prefix("? ") {
            status.untracked.push(path.to_owned());
        } else if record.starts_with("2 ") {
            // A rename names the path it came from as the next record.
            records.next();
            status.tracked += 1;
        } else if record.starts_with("1 ") {
            status.tracked += 1;
        } else if record.starts_with("u ") {
            status.tracked += 1;
            status.unmerged = true;
        }
    }

    status
}

/// Whether `commit` is in `default`. Exit 1 says it is not; any other
/// failure says something on stderr and is an error.
async fn is_ancestor(git: &Path, dir: &Path, commit: &str, default: &str) -> Result<bool, String> {
    let args = [
        OsStr::new("-C"),
        dir.as_os_str(),
        OsStr::new("merge-base"),
        OsStr::new("--is-ancestor"),
        OsStr::new(commit),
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

/// Whether a branch or tag holds `commit`.
async fn held_by_a_ref(git: &Path, dir: &Path, commit: &str) -> Result<bool, String> {
    let held = git_in(
        git,
        dir,
        &[
            "for-each-ref",
            "--count=1",
            "--contains",
            commit,
            "--format=%(refname)",
            "refs/heads",
            "refs/tags",
        ],
        &[],
        READ_LIMIT,
    )
    .await?;

    Ok(!held.trim().is_empty())
}

/// An operation under way in the administrative directory `admin`, or
/// submodule repositories kept there.
fn metadata_state(admin: &Path) -> Option<State> {
    if let Some((_, operation)) = OPERATIONS
        .iter()
        .find(|(name, _)| admin.join(name).symlink_metadata().is_ok())
    {
        return Some(State::InProgress {
            operation: (*operation).to_owned(),
        });
    }

    let modules = fs::read_dir(admin.join("modules"))
        .map(|mut entries| entries.next().is_some())
        .unwrap_or(false);

    modules.then_some(State::Submodules)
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
    /// A session that may be running works in it.
    Live,
    /// Another listed worktree lives inside its folder.
    Nested {
        inner: String,
    },
    /// A rebase, merge, cherry-pick, revert or bisect is under way.
    InProgress {
        operation: String,
    },
    /// Its submodules' repositories live in its administrative directory.
    Submodules,
    /// It has unresolved conflicts, which a rescue commit cannot hold.
    Unmerged,
    /// Its branch has no commit yet, so there is nothing to rescue onto.
    NoCommit,
    /// Its state could not be read.
    Unreadable {
        error: String,
    },
    /// Its untracked files are too large to commit.
    TooLarge,
    /// Its directory is gone, and a branch or tag holds its HEAD, or it has
    /// none.
    Prunable {
        reason: String,
    },
    /// Its directory is gone, and its HEAD is a commit no branch or tag
    /// holds.
    PrunableOrphan {
        reason: String,
    },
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
    /// Move the record of a missing directory to the Trash.
    Prune,
    /// Move the folder and its record to the Trash.
    Trash,
    /// Point a new rescue branch at what no branch holds, then move to the
    /// Trash what is left.
    Rescue,
}

impl Action {
    fn word(self) -> &'static str {
        match self {
            Action::Keep => "keeping",
            Action::Prune => "pruning",
            Action::Trash => "a move to the Trash",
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
            | State::Nested { .. }
            | State::InProgress { .. }
            | State::Submodules
            | State::Unmerged
            | State::NoCommit
            | State::Unreadable { .. }
            | State::TooLarge => Action::Keep,
            State::Prunable { .. } => Action::Prune,
            State::CleanMerged | State::CleanUnmerged | State::CleanContained => Action::Trash,
            State::PrunableOrphan { .. } | State::Dirty | State::CleanOrphan => Action::Rescue,
        }
    }

    fn of_probe(listed: &Listed, probe: &Probe) -> State {
        let untracked = probe.untracked;

        if untracked.files > UNTRACKED_FILES_CAP
            || untracked.bytes > UNTRACKED_BYTES_CAP
            || untracked.largest > UNTRACKED_FILE_CAP
        {
            return State::TooLarge;
        }

        if !untracked.complete {
            return State::Unreadable {
                error: "cannot count every untracked file".to_owned(),
            };
        }

        if probe.unmerged {
            return State::Unmerged;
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
        let default = default.unwrap_or("the default branch");

        match self {
            State::Main => "the main worktree".to_owned(),
            State::Bare => "the bare repository".to_owned(),
            State::Locked { reason } if reason.is_empty() => "locked".to_owned(),
            State::Locked { reason } => format!("locked: {reason}"),
            State::Live => "a session may be running in it".to_owned(),
            State::Nested { inner } => format!("the worktree {inner} lives inside it"),
            State::InProgress { operation } => format!("{operation} is under way in it"),
            State::Submodules => "its submodules' repositories live in its git metadata".to_owned(),
            State::Unmerged => "it has unresolved conflicts".to_owned(),
            State::NoCommit => "its branch has no commit yet".to_owned(),
            State::Unreadable { error } => format!("cannot read its state: {error}"),
            State::TooLarge => {
                let tally = untracked.copied().unwrap_or_default();

                format!(
                    "untracked files too large to commit: {} in {}, the largest {}",
                    size(tally.bytes),
                    tally.files_text(),
                    size(tally.largest)
                )
            }
            State::Prunable { .. } => "its directory is gone".to_owned(),
            State::PrunableOrphan { .. } => {
                "its directory is gone, and no branch or tag holds its commit".to_owned()
            }
            State::Dirty => "uncommitted work, rescued to a branch first".to_owned(),
            State::CleanMerged => format!("clean, and its commit is in {default}"),
            State::CleanUnmerged => format!("clean; its branch is not in {default} and stays"),
            State::CleanContained => "clean, at a commit a branch or tag holds".to_owned(),
            State::CleanOrphan => "clean, at a commit no branch or tag holds".to_owned(),
        }
    }
}

/// Reads the worktree at `index` and decides its state; the probe is
/// there when its state took reading it with git.
async fn assess(
    git: &Path,
    repo: &Repo,
    index: usize,
    live: bool,
    ignored: Ignored,
) -> (State, Option<Probe>) {
    let listed = &repo.worktrees[index];
    let early = if listed.checkout == Checkout::Bare {
        Some(State::Bare)
    } else if index == 0 {
        Some(State::Main)
    } else if let Some(reason) = &listed.locked {
        Some(State::Locked {
            reason: reason.clone(),
        })
    } else if live {
        Some(State::Live)
    } else {
        repo.nested_in(index).map(|inner| State::Nested {
            inner: inner.display().to_string(),
        })
    };

    if let Some(state) = early {
        return (state, None);
    }

    let Some(admin) = &repo.admin[index] else {
        let error = "cannot find its git metadata".to_owned();
        return (State::Unreadable { error }, None);
    };

    if let Some(reason) = &listed.prunable {
        let reason = reason.clone();
        let state = match (&listed.checkout, &listed.head) {
            (Checkout::Detached, Some(head)) => match held_by_a_ref(git, &repo.main, head).await {
                Ok(true) => State::Prunable { reason },
                Ok(false) => State::PrunableOrphan { reason },
                Err(error) => State::Unreadable { error },
            },
            _ => State::Prunable { reason },
        };
        return (state, None);
    }

    if listed.head.is_none() {
        return (State::NoCommit, None);
    }

    if let Some(state) = metadata_state(admin) {
        return (state, None);
    }

    match probe(git, listed, repo.default.as_deref(), ignored).await {
        Ok(probe) => (State::of_probe(listed, &probe), Some(probe)),
        Err(error) => (State::Unreadable { error }, None),
    }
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
    /// What applying it does, in order.
    pub commands: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    /// The main worktree, or the bare repository; an apply names the
    /// repository by it.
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
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub delete_branch: Option<String>,
    #[serde(default)]
    pub rescue_branch: Option<String>,
}

/// A step of applying an entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Step {
    CopyIndex,
    WriteIndexTree,
    CommitIndex,
    AddAll,
    WriteTree,
    CommitTree,
    CreateRef,
    Trash,
    TrashMetadata,
    DeleteBranch,
}

/// Why a chosen entry was not applied.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Skip {
    /// The repository could not be read.
    Unreadable {
        error: String,
    },
    /// The repository no longer lists the worktree.
    Unlisted,
    /// It is now one to keep.
    Kept {
        reason: String,
    },
    HeadMoved {
        now: Option<String>,
    },
    BranchChanged {
        now: Option<String>,
    },
    StatusChanged,
    ActionChanged {
        now: Action,
    },
    /// Whether its branch is deleted with it changed.
    DeletionChanged {
        now: Option<String>,
    },
    /// The rescue branch named is not one a plan of it makes.
    UnplannedRescueBranch {
        name: Option<String>,
    },
}

impl Skip {
    fn why(&self) -> String {
        match self {
            Skip::Unreadable { error } => format!("cannot read the repository: {error}"),
            Skip::Unlisted => "the repository no longer lists it".to_owned(),
            Skip::Kept { reason } => format!("kept: {reason}"),
            Skip::HeadMoved { .. } => "its HEAD moved since the plan".to_owned(),
            Skip::BranchChanged { .. } => "its branch changed since the plan".to_owned(),
            Skip::StatusChanged => "what is uncommitted changed since the plan".to_owned(),
            Skip::ActionChanged { now } => format!("it now calls for {}", now.word()),
            Skip::DeletionChanged { .. } => {
                "whether its branch is deleted changed since the plan".to_owned()
            }
            Skip::UnplannedRescueBranch { .. } => {
                "the rescue branch is not one the plan names".to_owned()
            }
        }
    }
}

/// What applying an entry did, so far as it went.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Done {
    /// Where its folder went.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trashed_to: Option<String>,
    /// Where its administrative directory went.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata_trashed_to: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rescue_branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rescue_commit: Option<String>,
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
    /// Skipped; what was done before the check that stopped it took
    /// effect.
    Skipped {
        skip: Skip,
        why: String,
        #[serde(flatten)]
        done: Done,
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
    /// holds the directories sessions that may be running work in.
    pub async fn plan(&self, any: &Path, live: &[PathBuf]) -> Result<Plan, String> {
        let repo = Arc::new(Repo::read(self.git, any).await?);
        let live = canonical_all(live);
        let gate = Arc::new(Semaphore::new(GIT_AT_ONCE));
        let git: Arc<Path> = Arc::from(self.git);
        let mut assessed: Vec<Option<(State, Option<Probe>)>> = vec![None; repo.worktrees.len()];
        let mut reading = JoinSet::new();

        for index in 0..repo.worktrees.len() {
            let live = is_live(&repo.canonical[index], &live);
            let gate = Arc::clone(&gate);
            let git = Arc::clone(&git);
            let repo = Arc::clone(&repo);
            reading.spawn(async move {
                let read = match gate.acquire_owned().await {
                    Ok(_permit) => assess(&git, &repo, index, live, Ignored::Count).await,
                    Err(closed) => (
                        State::Unreadable {
                            error: closed.to_string(),
                        },
                        None,
                    ),
                };

                (index, read)
            });
        }

        while let Some(joined) = reading.join_next().await {
            let (index, read) = joined.map_err(|err| format!("a worktree read failed: {err}"))?;
            assessed[index] = Some(read);
        }

        let mut taken = rescue_branches(self.git, &repo.main).await?;
        let mut entries = Vec::with_capacity(repo.worktrees.len());

        for (index, read) in assessed.into_iter().enumerate() {
            let Some((state, probe)) = read else {
                unreachable!("every worktree was read");
            };
            let rescue_branch = match state.action() {
                Action::Rescue => {
                    let name = rescue_name(&repo.worktrees[index].path, &taken);
                    taken.insert(name.clone());
                    Some(name)
                }
                Action::Keep | Action::Prune | Action::Trash => None,
            };
            entries.push(self.entry(&repo, index, state, probe.as_ref(), rescue_branch));
        }

        Ok(Plan {
            repository: repo.main.display().to_string(),
            folder: folder(self.home, &repo.main),
            default_branch: repo.default_name().map(str::to_owned),
            trash: folder(self.home, &self.trash.items()),
            entries,
        })
    }

    fn entry(
        &self,
        repo: &Repo,
        index: usize,
        state: State,
        probe: Option<&Probe>,
        rescue_branch: Option<String>,
    ) -> Entry {
        let listed = &repo.worktrees[index];
        let delete_branch = repo.deletable_branch(index, &state);
        let commands = commands(
            repo,
            index,
            &state,
            rescue_branch.as_deref(),
            delete_branch.as_deref(),
            &self.trash.items(),
        );

        Entry {
            path: listed.path.display().to_string(),
            folder: folder(self.home, &listed.path),
            branch: listed.checkout.branch().map(str::to_owned),
            head: listed.head.clone(),
            status_digest: probe.map(|probe| probe.digest.clone()).unwrap_or_default(),
            reason: state.reason(probe.map(|probe| &probe.untracked), repo.default_name()),
            action: state.action(),
            state,
            uncommitted: probe.map(|probe| Uncommitted {
                tracked: probe.tracked,
                untracked: probe.untracked,
                ignored: probe.ignored.unwrap_or_default(),
            }),
            rescue_branch,
            delete_branch,
            commands,
        }
    }

    /// Applies the chosen entries of a plan of the repository `any` is a
    /// worktree of, one at a time, and says what became of each, in the
    /// order given. `live` tells, when asked, the directories sessions that
    /// may be running work in. Each entry is read again first and skipped
    /// if it no longer matches the plan; a skip or a failure stops only its
    /// own entry.
    pub async fn apply(
        &self,
        any: &Path,
        chosen: &[Chosen],
        live: impl Fn() -> Vec<PathBuf>,
    ) -> Vec<Applied> {
        let _held = APPLYING.lock().await;
        // Read once: `any` may be among the worktrees moved away.
        let main = Repo::read(self.git, any).await.map(|repo| repo.main);
        let mut applied = Vec::with_capacity(chosen.len());

        for entry in chosen {
            let outcome = match &main {
                Err(error) => skipped(
                    Skip::Unreadable {
                        error: error.clone(),
                    },
                    Done::default(),
                ),
                Ok(main) => match entry.action {
                    Action::Keep => skipped(
                        Skip::Kept {
                            reason: "it was planned to be kept".to_owned(),
                        },
                        Done::default(),
                    ),
                    Action::Prune | Action::Trash | Action::Rescue => {
                        match self.recheck(main, entry, &live).await {
                            Ok(ready) => self.carry_out(ready, entry, &live).await,
                            Err(skip) => skipped(skip, Done::default()),
                        }
                    }
                },
            };
            applied.push(Applied {
                path: entry.path.clone(),
                outcome,
            });
        }

        applied
    }

    /// Reads the worktree of `entry` afresh and holds it to the plan.
    async fn recheck(
        &self,
        main: &Path,
        entry: &Chosen,
        live: &impl Fn() -> Vec<PathBuf>,
    ) -> Result<Ready, Skip> {
        let repo = Repo::read(self.git, main)
            .await
            .map_err(|error| Skip::Unreadable { error })?;
        let index = repo.find(&entry.path).ok_or(Skip::Unlisted)?;
        let listed = &repo.worktrees[index];
        let live = is_live(&repo.canonical[index], &canonical_all(&live()));
        let (state, probe) = assess(self.git, &repo, index, live, Ignored::Skip).await;

        if state.action() != entry.action {
            return Err(match state.action() {
                Action::Keep => Skip::Kept {
                    reason: state.reason(
                        probe.as_ref().map(|probe| &probe.untracked),
                        repo.default_name(),
                    ),
                },
                now @ (Action::Prune | Action::Trash | Action::Rescue) => {
                    Skip::ActionChanged { now }
                }
            });
        }

        if listed.head != entry.head {
            return Err(Skip::HeadMoved {
                now: listed.head.clone(),
            });
        }

        let branch = listed.checkout.branch().map(str::to_owned);

        if branch != entry.branch {
            return Err(Skip::BranchChanged { now: branch });
        }

        let digest = probe.as_ref().map_or("", |probe| probe.digest.as_str());

        if digest != entry.status_digest {
            return Err(Skip::StatusChanged);
        }

        let delete_branch = repo.deletable_branch(index, &state);

        if delete_branch != entry.delete_branch {
            return Err(Skip::DeletionChanged { now: delete_branch });
        }

        let rescue_branch = match state.action() {
            Action::Rescue => match planned_rescue(entry.rescue_branch.as_deref(), &listed.path) {
                Some(name) => Some(name.to_owned()),
                None => {
                    return Err(Skip::UnplannedRescueBranch {
                        name: entry.rescue_branch.clone(),
                    });
                }
            },
            Action::Keep | Action::Prune | Action::Trash => None,
        };

        Ok(Ready {
            repo,
            index,
            state,
            rescue_branch,
            delete_branch,
        })
    }

    /// Rescues if the state calls for it, then moves to the Trash the
    /// folder, if it is there, and the administrative directory, then
    /// deletes a merged branch.
    async fn carry_out(
        &self,
        ready: Ready,
        entry: &Chosen,
        live: &impl Fn() -> Vec<PathBuf>,
    ) -> Outcome {
        let Ready {
            repo,
            index,
            state,
            rescue_branch,
            delete_branch,
        } = ready;
        let listed = &repo.worktrees[index];
        let mut done = Done {
            branch: entry.branch.clone(),
            head: listed.head.clone(),
            ..Done::default()
        };
        let failed = |step: Step, error: String, done: Done| Outcome::Failed { step, error, done };

        let Some(admin) = repo.admin[index].as_deref() else {
            let error = "cannot find its git metadata".to_owned();
            return failed(Step::TrashMetadata, error, done);
        };

        let folder_there = listed.prunable.is_none();
        // Checked before anything changes: a move to another volume fails.
        let trash_device = match self.trash.prepare() {
            Ok(device) => device,
            Err(error) => return failed(Step::Trash, error, done),
        };
        let mut sources = vec![(Step::TrashMetadata, admin)];

        if folder_there {
            sources.push((Step::Trash, &listed.path));
        }

        for (step, source) in sources {
            match device(source) {
                Ok(device) if device == trash_device => {}
                Ok(_) => {
                    let error = format!(
                        "{} is on another volume than the Trash; nothing was moved",
                        source.display()
                    );
                    return failed(step, error, done);
                }
                Err(error) => return failed(step, error, done),
            }
        }

        if let Some(name) = &rescue_branch {
            let Some(head) = listed.head.as_deref() else {
                unreachable!("a rescue is planned only for a worktree with a commit");
            };

            let scratch = (state == State::Dirty).then_some(admin);

            match rescue(self.git, &repo.main, &listed.path, head, scratch, name).await {
                Ok(commit) => {
                    tracing::info!(worktree = %listed.path.display(), branch = %name, commit = %commit, "rescued a worktree's work to a branch");
                    done.rescue_branch = Some(name.clone());
                    done.rescue_commit = Some(commit);
                }
                Err(failure) => return failed(failure.step, failure.error, done),
            }
        }

        let now = crate::engine::unix_seconds();
        let mut metadata_stem = if folder_there {
            // A session may have started while the rescue ran.
            if is_live(&repo.canonical[index], &canonical_all(&live())) {
                let skip = Skip::Kept {
                    reason: State::Live.reason(None, None),
                };
                return skipped(skip, done);
            }

            let stem = trash_stem(listed.path.file_name().unwrap_or_default(), now);

            match self.trash.put(&listed.path, &stem, now) {
                Ok(target) => {
                    tracing::info!(from = %listed.path.display(), to = %target.display(), "moved a worktree to the Trash");
                    let name = target.file_name().unwrap_or_default().to_os_string();
                    done.trashed_to = Some(target.display().to_string());
                    name
                }
                Err(error) => return failed(Step::Trash, error, done),
            }
        } else {
            trash_stem(listed.path.file_name().unwrap_or_default(), now)
        };
        metadata_stem.push(METADATA_SUFFIX);

        match self.trash.put(admin, &metadata_stem, now) {
            Ok(target) => {
                tracing::info!(from = %admin.display(), to = %target.display(), "moved a worktree's git metadata to the Trash");
                done.metadata_trashed_to = Some(target.display().to_string());
            }
            Err(error) => return failed(Step::TrashMetadata, error, done),
        }

        if let (Some(branch), Some(head)) = (delete_branch, listed.head.as_deref()) {
            // At the commit the plan saw, which is in the default branch.
            let deleted = git_in(
                self.git,
                &repo.main,
                &["update-ref", "-d", &format!("refs/heads/{branch}"), head],
                &[],
                WRITE_LIMIT,
            )
            .await;

            if let Err(error) = deleted {
                return failed(Step::DeleteBranch, error, done);
            }

            tracing::info!(branch = %branch, commit = %head, "deleted a merged branch");
            done.deleted_branch = true;
        }

        Outcome::Done(done)
    }
}

/// A chosen entry that still matches its plan, read afresh.
struct Ready {
    repo: Repo,
    index: usize,
    state: State,
    rescue_branch: Option<String>,
    delete_branch: Option<String>,
}

fn skipped(skip: Skip, done: Done) -> Outcome {
    Outcome::Skipped {
        why: skip.why(),
        skip,
        done,
    }
}

/// `name` when it is a rescue branch a plan of the worktree at `dir`
/// makes: `rescue/<name>` or `rescue/<name>-<number>`.
fn planned_rescue<'a>(name: Option<&'a str>, dir: &Path) -> Option<&'a str> {
    let name = name?;
    let base = rescue_base(dir);
    let rest = name.strip_prefix(&base)?;
    let numbered = rest
        .strip_prefix('-')
        .is_some_and(|number| !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()));

    (rest.is_empty() || numbered).then_some(name)
}

/// Points the new branch `name` at the commit `git stash` would make of
/// what is uncommitted in `dir`, built from a copy of the index in the
/// administrative directory `admin`, or at `head` when there is no `admin`
/// because nothing is uncommitted, and returns that commit. The update is
/// create-only: it fails if `name` was taken meanwhile.
async fn rescue(
    git: &Path,
    main: &Path,
    dir: &Path,
    head: &str,
    admin: Option<&Path>,
    name: &str,
) -> Result<String, Failure> {
    let commit = match admin {
        Some(admin) => {
            let scratch = scratch_index(admin);
            let made = stash_commit(git, dir, head, admin, &scratch).await;

            for leftover in [scratch.clone(), lock_of(&scratch)] {
                if let Err(err) = fs::remove_file(&leftover)
                    && err.kind() != ErrorKind::NotFound
                {
                    // Left in the administrative directory, which goes
                    // to the Trash next.
                    tracing::warn!(path = %leftover.display(), error = %err, "cannot remove a rescue index");
                }
            }

            made?
        }
        None => head.to_owned(),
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

    Ok(commit)
}

/// The commit of the work tree whose second parent, when the index
/// differs from HEAD, is a commit of the index, as `git stash` makes.
async fn stash_commit(
    git: &Path,
    dir: &Path,
    head: &str,
    admin: &Path,
    scratch: &Path,
) -> Result<String, Failure> {
    let index = admin.join("index");
    let env = [("GIT_INDEX_FILE", scratch.as_os_str())];
    // A copy keeps what is staged and the index's file stamps, so only
    // changed files are hashed again.
    fs::copy(&index, scratch).map_err(|err| Failure {
        step: Step::CopyIndex,
        error: format!("cannot copy {}: {err}", index.display()),
    })?;
    let index_tree = git_in(git, dir, &["write-tree"], &env, WRITE_LIMIT)
        .await
        .map_err(Failure::at(Step::WriteIndexTree))?;
    let index_tree = index_tree.trim();
    let head_tree = git_in(
        git,
        dir,
        &["rev-parse", &format!("{head}^{{tree}}")],
        &[],
        READ_LIMIT,
    )
    .await
    .map_err(Failure::at(Step::WriteIndexTree))?;
    let index_commit = if index_tree == head_tree.trim() {
        None
    } else {
        let commit = git_in(
            git,
            dir,
            &[
                "commit-tree",
                "--no-gpg-sign",
                index_tree,
                "-p",
                head,
                "-m",
                &index_message(dir),
            ],
            &[],
            WRITE_LIMIT,
        )
        .await
        .map_err(Failure::at(Step::CommitIndex))?;

        Some(commit.trim().to_owned())
    };
    git_in(git, dir, &["add", "-A"], &env, WRITE_LIMIT)
        .await
        .map_err(Failure::at(Step::AddAll))?;
    let tree = git_in(git, dir, &["write-tree"], &env, WRITE_LIMIT)
        .await
        .map_err(Failure::at(Step::WriteTree))?;
    let message = rescue_message(dir);
    let mut args = vec!["commit-tree", "--no-gpg-sign", tree.trim(), "-p", head];

    if let Some(index_commit) = &index_commit {
        args.extend(["-p", index_commit.as_str()]);
    }

    args.extend(["-m", message.as_str()]);
    let commit = git_in(git, dir, &args, &[], WRITE_LIMIT)
        .await
        .map_err(Failure::at(Step::CommitTree))?;

    Ok(commit.trim().to_owned())
}

/// A scratch index of its own for each rescue, beside the real one: a
/// split index finds its shared part there, and a lock a killed rescue
/// left behind cannot block the next.
fn scratch_index(admin: &Path) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());

    admin.join(format!(
        "switchboard-rescue-{}-{nanos}.index",
        std::process::id()
    ))
}

fn lock_of(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".lock");
    PathBuf::from(name)
}

fn rescue_message(dir: &Path) -> String {
    format!("Rescue uncommitted work from {}", dir.display())
}

fn index_message(dir: &Path) -> String {
    format!("Index of {}", dir.display())
}

/// What applying an entry does; `<…>` stands for what is only known
/// then.
fn commands(
    repo: &Repo,
    index: usize,
    state: &State,
    rescue_branch: Option<&str>,
    delete_branch: Option<&str>,
    trash: &Path,
) -> Vec<String> {
    let listed = &repo.worktrees[index];
    let dir = &listed.path;

    let Some(admin) = repo.admin[index].as_deref() else {
        return Vec::new();
    };

    let quoted = |path: &Path| shell_quote_arg(&path.display().to_string());
    let name = listed
        .path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy();
    let move_folder = format!(
        "rename without replacing {} {}",
        quoted(dir),
        quoted(&trash.join(format!("{name} <date time> UTC")))
    );
    let move_admin = format!(
        "rename without replacing {} {}",
        quoted(admin),
        quoted(&trash.join(format!("{name} <date time> UTC{METADATA_SUFFIX}")))
    );
    let mut out = Vec::new();

    match (state.action(), &listed.head) {
        (Action::Keep, _) => return out,
        (Action::Prune, _) => {}
        (Action::Trash, _) => out.push(move_folder),
        (Action::Rescue, Some(head)) => {
            let commit = if *state == State::Dirty {
                let scratch = admin.join("switchboard-rescue-<pid>-<time>.index");
                let index = Some(scratch.as_path());
                out.push(format!(
                    "cp {} {}",
                    quoted(&admin.join("index")),
                    quoted(&scratch)
                ));
                out.push(shown(index, dir, &["write-tree"]));
                out.push(
                    shown(
                        None,
                        dir,
                        &[
                            "commit-tree",
                            "--no-gpg-sign",
                            "<index tree>",
                            "-p",
                            head,
                            "-m",
                            &index_message(dir),
                        ],
                    ) + "  # when the index differs from HEAD",
                );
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
                        "-p",
                        "<index commit>",
                        "-m",
                        &rescue_message(dir),
                    ],
                ));

                "<commit>"
            } else {
                head.as_str()
            };
            let name = format!("refs/heads/{}", rescue_branch.unwrap_or("rescue/<name>"));
            out.push(shown(None, &repo.main, &["update-ref", &name, commit, ""]));

            if listed.prunable.is_none() {
                out.push(move_folder);
            }
        }
        (Action::Rescue, None) => {
            unreachable!("a rescue is planned only for a worktree with a commit")
        }
    }

    out.push(move_admin);

    if let (Some(branch), Some(head)) = (delete_branch, &listed.head) {
        out.push(shown(
            None,
            &repo.main,
            &["update-ref", "-d", &format!("refs/heads/{branch}"), head],
        ));
    }

    out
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

fn rescue_base(dir: &Path) -> String {
    format!(
        "rescue/{}",
        ref_component(dir.file_name().unwrap_or_default())
    )
}

/// `rescue/<directory name>`, with a number after it when that is taken.
fn rescue_name(dir: &Path, taken: &BTreeSet<String>) -> String {
    let base = rescue_base(dir);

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
        let ch = if ch.is_alphanumeric() || matches!(ch, '-' | '_' | '.') {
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

/// Whether a session works in the worktree at the canonical `dir` or below
/// it.
fn is_live(dir: &Path, live: &[PathBuf]) -> bool {
    live.iter().any(|open| open.starts_with(dir))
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
    use std::cell::Cell;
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
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .unwrap()
            .status
            .success()
    }

    fn admin_of(worktree: &Path) -> PathBuf {
        PathBuf::from(git(worktree, &["rev-parse", "--absolute-git-dir"]))
    }

    fn make_big(dir: &Path) {
        // Sparse: its size is what is on record, not what is written.
        fs::File::create(dir.join("model.bin"))
            .unwrap()
            .set_len(UNTRACKED_FILE_CAP + 1)
            .unwrap();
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

        /// A worktree whose directory went missing.
        fn gone(&self, name: &str, how: &[&str]) -> PathBuf {
            let path = self.worktree(name, how);
            fs::rename(&path, self.root().join(format!("{name}-moved-away"))).unwrap();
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

        /// What `git worktree list` says, a line per worktree.
        fn listed(&self) -> Vec<String> {
            git(&self.repo(), &["worktree", "list", "--porcelain"])
                .split("\n\n")
                .map(|record| {
                    record
                        .lines()
                        .filter(|line| !line.starts_with("HEAD "))
                        .collect::<Vec<_>>()
                        .join(" ")
                })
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
            branch: entry.branch.clone(),
            delete_branch: entry.delete_branch.clone(),
            rescue_branch: entry.rescue_branch.clone(),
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
        world.gone("gone", &["-b", "gone"]);
        let loose = world.worktree("gone-loose", &["--detach", "main"]);
        git(&loose, &["commit", "-q", "--allow-empty", "-m", "loose"]);
        fs::rename(&loose, world.root().join("gone-loose-moved-away")).unwrap();
        world.worktree("merged", &["-b", "merged"]);
        let unmerged = world.worktree("unmerged", &["-b", "unmerged"]);
        git(&unmerged, &["commit", "-q", "--allow-empty", "-m", "ahead"]);
        world.worktree("contained", &["--detach", "main"]);
        let orphan = world.worktree("orphan", &["--detach", "main"]);
        git(&orphan, &["commit", "-q", "--allow-empty", "-m", "loose"]);
        let tracked = world.worktree("tracked", &["-b", "tracked"]);
        fs::write(tracked.join("README.md"), "changed\n").unwrap();
        let untracked = world.worktree("untracked", &["-b", "untracked"]);
        fs::write(untracked.join("notes.txt"), "new\n").unwrap();
        make_big(&world.worktree("big", &["-b", "big"]));
        let outer = world.worktree("outer", &["-b", "outer"]);
        let inner = outer.join("inner");
        git(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                inner.to_str().unwrap(),
                "-b",
                "inner",
            ],
        );
        let merging = world.worktree("merging", &["-b", "merging"]);
        git(
            &merging,
            &["merge", "-q", "--no-ff", "--no-commit", "unmerged"],
        );
        let conflicted = world.worktree("conflicted", &["-b", "conflicted"]);
        fs::write(conflicted.join("README.md"), "mine\n").unwrap();
        git(&conflicted, &["stash", "-q"]);
        fs::write(conflicted.join("README.md"), "theirs\n").unwrap();
        git(&conflicted, &["commit", "-q", "-am", "theirs"]);
        assert!(
            !succeeds(&conflicted, &["stash", "pop", "-q"]),
            "the stash applies cleanly"
        );

        let plan = world.plan(&[live.join("src")]).await;

        let states: BTreeMap<String, (State, Action)> = plan
            .entries
            .iter()
            .map(|entry| {
                let name = Path::new(&entry.path)
                    .file_name()
                    .unwrap()
                    .to_str()
                    .unwrap();
                let state = match &entry.state {
                    State::Prunable { .. } => State::Prunable {
                        reason: String::new(),
                    },
                    State::PrunableOrphan { .. } => State::PrunableOrphan {
                        reason: String::new(),
                    },
                    other => other.clone(),
                };

                (name.to_owned(), (state, entry.action))
            })
            .collect();
        let expected: BTreeMap<String, (State, Action)> = [
            ("repo", State::Main, Action::Keep),
            (
                "locked",
                State::Locked {
                    reason: "on a stick".to_owned(),
                },
                Action::Keep,
            ),
            ("live", State::Live, Action::Keep),
            (
                "gone",
                State::Prunable {
                    reason: String::new(),
                },
                Action::Prune,
            ),
            (
                "gone-loose",
                State::PrunableOrphan {
                    reason: String::new(),
                },
                Action::Rescue,
            ),
            ("merged", State::CleanMerged, Action::Trash),
            ("unmerged", State::CleanUnmerged, Action::Trash),
            ("contained", State::CleanContained, Action::Trash),
            ("orphan", State::CleanOrphan, Action::Rescue),
            ("tracked", State::Dirty, Action::Rescue),
            ("untracked", State::Dirty, Action::Rescue),
            ("big", State::TooLarge, Action::Keep),
            (
                "outer",
                State::Nested {
                    inner: inner.display().to_string(),
                },
                Action::Keep,
            ),
            ("inner", State::CleanMerged, Action::Trash),
            (
                "merging",
                State::InProgress {
                    operation: "a merge".to_owned(),
                },
                Action::Keep,
            ),
            ("conflicted", State::Unmerged, Action::Keep),
        ]
        .into_iter()
        .map(|(name, state, action)| (name.to_owned(), (state, action)))
        .collect();
        assert_eq!(states, expected);
        let merged = world.root().join("merged");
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
    async fn a_worktree_whose_submodules_live_in_its_git_metadata_is_kept() {
        let world = World::new();
        let source = world.root().join("library");
        fs::create_dir(&source).unwrap();
        git(&source, &["init", "-q", "-b", "main"]);
        git(
            &source,
            &[
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@e",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "lib",
            ],
        );
        let repo = world.repo();
        git(
            &repo,
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                "-q",
                source.to_str().unwrap(),
                "lib",
            ],
        );
        git(&repo, &["commit", "-q", "-m", "add lib"]);
        let linked = world.worktree("linked", &["-b", "linked"]);
        git(
            &linked,
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "update",
                "-q",
                "--init",
            ],
        );
        git(
            &linked.join("lib"),
            &[
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@e",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "only here",
            ],
        );

        let plan = world.plan(&[]).await;

        assert_eq!(entry(&plan, &linked).state, State::Submodules);
        assert_eq!(entry(&plan, &linked).action, Action::Keep);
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
    async fn a_clean_merged_worktree_and_its_metadata_go_to_the_trash_and_only_its_branch_is_deleted()
     {
        let world = World::new();
        let merged = world.worktree("merged", &["-b", "merged"]);
        fs::write(merged.join("local.env"), "SECRET=1\n").unwrap();
        let gone = world.gone("gone", &["-b", "gone"]);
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
        let metadata = PathBuf::from(did.metadata_trashed_to.as_deref().unwrap());
        assert_eq!(
            metadata.file_name().unwrap().to_str().unwrap(),
            format!(
                "{}{METADATA_SUFFIX}",
                trashed.file_name().unwrap().to_str().unwrap()
            )
        );
        assert!(metadata.join("HEAD").exists());
        assert!(!merged.exists());
        assert!(did.deleted_branch);
        assert!(!succeeds(
            &world.repo(),
            &["rev-parse", "--verify", "refs/heads/merged"]
        ));
        let listed = world.listed();
        assert_eq!(listed.len(), 2, "{listed:?}");
        assert!(
            listed[1].starts_with(&format!(
                "worktree {} branch refs/heads/gone prunable",
                gone.display()
            )),
            "an unchosen record was touched: {listed:?}"
        );
    }

    #[tokio::test]
    async fn moving_the_folder_and_its_metadata_back_restores_a_trashed_worktree() {
        let world = World::new();
        let kept = world.worktree("kept", &["-b", "kept"]);
        git(&kept, &["commit", "-q", "--allow-empty", "-m", "ahead"]);
        let admin = admin_of(&kept);
        let plan = world.plan(&[]).await;

        let applied = world.apply(&[chosen(entry(&plan, &kept))]).await;

        let did = done(&applied[0]);
        assert!(!did.deleted_branch);
        fs::rename(did.trashed_to.as_deref().unwrap(), &kept).unwrap();
        fs::rename(did.metadata_trashed_to.as_deref().unwrap(), &admin).unwrap();
        assert_eq!(git(&kept, &["symbolic-ref", "--short", "HEAD"]), "kept");
        assert_eq!(git(&kept, &["status", "--porcelain"]), "");
        let listed = world.listed();
        assert_eq!(
            listed[1],
            format!("worktree {} branch refs/heads/kept", kept.display())
        );
    }

    #[tokio::test]
    async fn a_linked_worktree_on_the_default_branch_goes_without_deleting_it() {
        let world = World::new();
        git(&world.repo(), &["switch", "-q", "-c", "elsewhere"]);
        let on_main = world.worktree("on-main", &["main"]);
        let plan = world.plan(&[]).await;
        let planned = entry(&plan, &on_main);
        assert_eq!(
            (&planned.state, &planned.delete_branch),
            (&State::CleanMerged, &None)
        );

        let applied = world.apply(&[chosen(planned)]).await;

        assert!(!done(&applied[0]).deleted_branch);
        assert!(succeeds(
            &world.repo(),
            &["rev-parse", "--verify", "refs/heads/main"]
        ));
    }

    #[tokio::test]
    async fn a_rescue_commits_the_staged_and_the_working_versions_as_git_stash_does() {
        let world = World::new();
        let dirty = world.worktree("dirty", &["-b", "dirty"]);
        let before = git(&dirty, &["rev-parse", "HEAD"]);
        fs::write(dirty.join("README.md"), "staged\n").unwrap();
        git(&dirty, &["add", "README.md"]);
        fs::write(dirty.join("README.md"), "worktree\n").unwrap();
        fs::write(dirty.join("notes.txt"), "new\n").unwrap();
        fs::write(dirty.join("local.env"), "SECRET=1\n").unwrap();
        let plan = world.plan(&[]).await;
        let planned = entry(&plan, &dirty);
        assert_eq!(planned.action, Action::Rescue);

        let applied = world.apply(&[chosen(planned)]).await;

        let did = done(&applied[0]);
        assert_eq!(did.rescue_branch.as_deref(), Some("rescue/dirty"));
        let repo = world.repo();
        assert_eq!(git(&repo, &["show", "rescue/dirty:README.md"]), "worktree");
        assert_eq!(git(&repo, &["show", "rescue/dirty^2:README.md"]), "staged");
        assert_eq!(git(&repo, &["show", "rescue/dirty:notes.txt"]), "new");
        assert!(!succeeds(
            &repo,
            &["cat-file", "-e", "rescue/dirty:local.env"]
        ));
        assert_eq!(git(&repo, &["rev-parse", "rescue/dirty^1"]), before);
        assert_eq!(git(&repo, &["rev-parse", "dirty"]), before);
        assert_eq!(
            did.rescue_commit.as_deref(),
            Some(git(&repo, &["rev-parse", "rescue/dirty"]).as_str())
        );
        let trashed = PathBuf::from(did.trashed_to.as_deref().unwrap());
        assert_eq!(
            fs::read_to_string(trashed.join("local.env")).unwrap(),
            "SECRET=1\n"
        );
        assert!(!dirty.exists());
    }

    #[tokio::test]
    async fn a_session_that_starts_during_a_rescue_keeps_the_worktree_as_it_was() {
        let world = World::new();
        let dirty = world.worktree("dirty", &["-b", "dirty"]);
        fs::write(dirty.join("staged.txt"), "staged\n").unwrap();
        git(&dirty, &["add", "staged.txt"]);
        fs::write(dirty.join("README.md"), "changed\n").unwrap();
        let index = admin_of(&dirty).join("index");
        let index_before = fs::read(&index).unwrap();
        let status_before = git(&dirty, &["status", "--porcelain"]);
        let head_before = git(&dirty, &["rev-parse", "HEAD"]);
        let plan = world.plan(&[]).await;
        let asked = Cell::new(0);
        // Not live when checked before the rescue, live after it.
        let live = || {
            asked.set(asked.get() + 1);
            if asked.get() > 1 {
                vec![dirty.clone()]
            } else {
                Vec::new()
            }
        };

        let applied = world
            .tidy()
            .apply(&world.repo(), &[chosen(entry(&plan, &dirty))], live)
            .await;

        match &applied[0].outcome {
            Outcome::Skipped {
                skip: Skip::Kept { .. },
                done,
                ..
            } => {
                assert_eq!(done.rescue_branch.as_deref(), Some("rescue/dirty"));
                assert_eq!(done.trashed_to, None);
            }
            other => panic!("the worktree was not kept: {other:?}"),
        }

        assert!(dirty.exists());
        assert_eq!(fs::read(&index).unwrap(), index_before);
        assert_eq!(git(&dirty, &["status", "--porcelain"]), status_before);
        assert_eq!(git(&dirty, &["rev-parse", "HEAD"]), head_before);
        assert_eq!(git(&dirty, &["symbolic-ref", "HEAD"]), "refs/heads/dirty");
        assert_eq!(
            git(&world.repo(), &["show", "rescue/dirty^2:staged.txt"]),
            "staged"
        );
    }

    #[tokio::test]
    async fn a_trash_that_cannot_be_used_stops_the_entry_before_anything_changes() {
        let mut world = World::new();
        let dirty = world.worktree("dirty", &["-b", "dirty"]);
        fs::write(dirty.join("README.md"), "changed\n").unwrap();
        let blocked = world.root().join("not-a-dir");
        fs::write(&blocked, "").unwrap();
        world.trash = Trash::Folder(blocked);
        let plan = world.plan(&[]).await;

        let applied = world.apply(&[chosen(entry(&plan, &dirty))]).await;

        match &applied[0].outcome {
            Outcome::Failed { step, done, .. } => {
                assert_eq!(*step, Step::Trash);
                assert_eq!(done.rescue_branch, None);
            }
            other => panic!("the entry did not fail: {other:?}"),
        }

        assert!(dirty.exists());
        assert!(!succeeds(
            &world.repo(),
            &["rev-parse", "--verify", "refs/heads/rescue/dirty"]
        ));
    }

    #[tokio::test]
    async fn a_lock_a_killed_rescue_left_does_not_block_the_next() {
        let world = World::new();
        let dirty = world.worktree("dirty", &["-b", "dirty"]);
        fs::write(dirty.join("notes.txt"), "new\n").unwrap();
        let admin = admin_of(&dirty);
        fs::write(admin.join("switchboard-rescue-1-1.index"), "").unwrap();
        fs::write(admin.join("switchboard-rescue-1-1.index.lock"), "").unwrap();
        let plan = world.plan(&[]).await;

        let applied = world.apply(&[chosen(entry(&plan, &dirty))]).await;

        assert_eq!(
            done(&applied[0]).rescue_branch.as_deref(),
            Some("rescue/dirty")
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
        make_big(&big);
        let busy = world.worktree("busy", &["-b", "busy"]);
        let plan = world.plan(&[]).await;
        // As a page might send them, asking for what the plan kept.
        let forged = |path: &Path, action: Action| Chosen {
            action,
            rescue_branch: Some("rescue/big".to_owned()),
            ..chosen(entry(&plan, path))
        };
        let chosen = [
            forged(&repo, Action::Trash),
            forged(&locked, Action::Trash),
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
    async fn an_apply_named_by_a_worktree_it_moves_away_still_applies_the_rest() {
        let world = World::new();
        let first = world.worktree("first", &["-b", "first"]);
        let second = world.worktree("second", &["-b", "second"]);
        let plan = world.plan(&[]).await;
        let chosen = [chosen(entry(&plan, &first)), chosen(entry(&plan, &second))];

        let applied = world.tidy().apply(&first, &chosen, Vec::new).await;

        done(&applied[0]);
        done(&applied[1]);
        assert!(!second.exists());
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
    async fn a_missing_directory_has_its_record_moved_to_the_trash_and_a_loose_commit_rescued() {
        let world = World::new();
        let gone = world.gone("gone", &["-b", "gone"]);
        let loose = world.worktree("loose", &["--detach", "main"]);
        git(&loose, &["commit", "-q", "--allow-empty", "-m", "loose"]);
        let commit = git(&loose, &["rev-parse", "HEAD"]);
        fs::rename(&loose, world.root().join("loose-moved-away")).unwrap();
        let plan = world.plan(&[]).await;
        assert_eq!(entry(&plan, &loose).action, Action::Rescue);

        let applied = world
            .apply(&[chosen(entry(&plan, &gone)), chosen(entry(&plan, &loose))])
            .await;

        for applied in &applied {
            let did = done(applied);
            assert!(
                PathBuf::from(did.metadata_trashed_to.as_deref().unwrap())
                    .join("HEAD")
                    .exists()
            );
            assert_eq!(did.trashed_to, None);
        }

        assert_eq!(git(&world.repo(), &["rev-parse", "rescue/loose"]), commit);
        assert_eq!(world.listed().len(), 1);
    }

    #[tokio::test]
    async fn an_xdg_trash_records_where_each_item_came_from() {
        let mut world = World::new();
        let trash = world.root().join("xdg-trash");
        world.trash = Trash::Xdg(trash.clone());
        let merged = world.worktree("with space", &["-b", "merged"]);
        let admin = admin_of(&merged);
        let plan = world.plan(&[]).await;

        let applied = world.apply(&[chosen(entry(&plan, &merged))]).await;

        let did = done(&applied[0]);

        for (item, origin) in [
            (&did.trashed_to, &merged),
            (&did.metadata_trashed_to, &admin),
        ] {
            let item = PathBuf::from(item.as_deref().unwrap());
            assert_eq!(item.parent(), Some(trash.join("files").as_path()));
            let mut info_name = item.file_name().unwrap().to_os_string();
            info_name.push(".trashinfo");
            let info = fs::read_to_string(trash.join("info").join(info_name)).unwrap();
            let origin = origin.display().to_string().replace(' ', "%20");
            assert!(info.contains(&format!("\nPath={origin}\n")), "{info}");
            let date = info
                .lines()
                .find_map(|line| line.strip_prefix("DeletionDate="))
                .unwrap();
            assert_eq!((date.len(), &date[10..11]), (19, "T"), "{date}");
        }
    }
}

//! Probes git working trees: their root directory, `origin` repository,
//! checked-out branch, ahead/behind counts and uncommitted paths.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::object::hex;
use crate::refs;
use crate::run::{End, run, run_prefix, try_run};
use crate::transcript::clip;

/// How long a sampled status of an open session's worktree is reused, and
/// how long such a directory's incomplete identity stands.
const STATUS_TTL: Duration = Duration::from_secs(30);
/// The same for worktrees and directories no open session is in: idle
/// sibling worktrees and the directories of closed sessions.
const IDLE_TTL: Duration = Duration::from_secs(5 * 60);
/// How long the list of an open session's sibling worktrees is reused.
const SIBLINGS_TTL: Duration = Duration::from_secs(5 * 60);
/// Most uncommitted paths kept per worktree, and most shown in [`WorktreeView`].
const MAX_DIRTY_PATHS: usize = 500;
const VIEW_DIRTY_PATHS: usize = 25;
const MAX_DIFF_CHARS: usize = 128_000;
/// The longest path of a file in a working tree: `PATH_MAX` on Linux, four
/// times macOS's.
const PATH_BYTES: usize = 4096;
/// Bytes of `git status --porcelain=v2 --branch -z` that hold its branch
/// headers and its first [`MAX_DIRTY_PATHS`] records, all that is parsed:
/// besides its paths, a header or record is under 256 bytes, and a rename
/// names two paths.
const STATUS_BYTES: usize = 4 * (256 + PATH_BYTES) + MAX_DIRTY_PATHS * (256 + 2 * PATH_BYTES);

pub fn worktree_id(root: &str) -> String {
    format!("wt-{}", hex(&Sha256::digest(root.as_bytes())[..6]))
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sample {
    pub branch: Option<String>,
    pub head_oid: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    /// Absolute paths of tracked modified, added, renamed or conflicted files.
    pub modified_paths: BTreeSet<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Worktree {
    pub root: String,
    pub repository: Option<String>,
    pub sample: Sample,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeView {
    pub id: String,
    pub path: String,
    /// `path` with the home directory written `~`.
    pub folder: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head_oid: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub dirty_count: usize,
    pub modified_files: Vec<String>,
}

/// A first-class git working tree node in the graph, linking all sessions in
/// that checkout and recording which session edited each modified path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeNodeView {
    pub id: String,
    pub path: String,
    pub folder: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head_oid: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub dirty_count: usize,
    pub modified_files: Vec<String>,
    pub sessions: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub file_writers: BTreeMap<String, Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffHunkView {
    pub header: String,
    pub start_line: u32,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffFileView {
    pub path: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub writers: Vec<String>,
    pub hunks: Vec<DiffHunkView>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeDiffView {
    pub id: String,
    pub path: String,
    pub folder: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    pub files: Vec<DiffFileView>,
    pub truncated: bool,
}

impl Worktree {
    pub fn view(&self, home: &Path) -> WorktreeView {
        let root_path = Path::new(&self.root);
        let folder = match root_path.strip_prefix(home) {
            Ok(inside) if inside.as_os_str().is_empty() => "~".to_owned(),
            Ok(inside) => format!("~/{}", inside.display()),
            Err(_) => self.root.clone(),
        };
        let modified_files = self
            .sample
            .modified_paths
            .iter()
            .take(VIEW_DIRTY_PATHS)
            .map(|abs| {
                Path::new(abs)
                    .strip_prefix(root_path)
                    .ok()
                    .and_then(|rel| rel.to_str())
                    .unwrap_or(abs)
                    .to_owned()
            })
            .collect();
        WorktreeView {
            id: worktree_id(&self.root),
            path: self.root.clone(),
            folder,
            head_oid: self.sample.head_oid.clone(),
            ahead: self.sample.ahead,
            behind: self.sample.behind,
            dirty_count: self.sample.modified_paths.len(),
            modified_files,
        }
    }
}

/// What git said about a directory: the worktree it is in and that
/// worktree's `origin` repository.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Identity {
    pub root: Option<String>,
    pub repository: Option<String>,
}

impl Identity {
    /// A directory may become a repository or gain an `origin`, and a probe
    /// may only have failed or timed out, so an identity that lacks either
    /// is asked again; a whole one stands.
    fn whole(&self) -> bool {
        self.root.is_some() && self.repository.is_some()
    }
}

/// Probes of git a cache wants run, in [`probe`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Request {
    /// Directories to identify, each with whether to sample the worktree
    /// found in the same probe.
    pub identify: Vec<(String, bool)>,
    /// Worktree roots to sample.
    pub sample: Vec<String>,
    /// Worktree roots whose sibling worktrees to list.
    pub list: Vec<String>,
}

/// What [`probe`] found.
#[derive(Debug, Default)]
pub struct Reading {
    pub identities: Vec<(String, Identity)>,
    /// Directories git could not be asked about: it did not start, timed
    /// out, or its probe stopped. They stay unidentified.
    pub unanswered: Vec<String>,
    pub samples: Vec<(String, Sample)>,
    pub siblings: Vec<(String, Vec<String>)>,
}

/// What probes of git found, kept between builds. Running git is left to
/// [`probe`]; the cache only says what is due and holds the answers.
#[derive(Default)]
pub struct Cache {
    /// Directory -> its identity, and when it was probed.
    identities: HashMap<String, (Instant, Identity)>,
    /// Directory -> when git last could not be asked about it, which is not
    /// asked again for a while.
    unanswered: HashMap<String, Instant>,
    /// Worktree root -> latest sampled status.
    samples: HashMap<String, (Instant, Sample)>,
    /// Worktree root -> paths of the repository's worktrees.
    siblings: HashMap<String, (Instant, Vec<String>)>,
}

fn due(at: Instant, now: Instant, every: Duration) -> bool {
    now.saturating_duration_since(at) >= every
}

impl Cache {
    /// Whether `cwd`'s identity is due at `now`, asked again after `every`
    /// when it lacks a root or an origin.
    fn identity_due(&self, cwd: &str, now: Instant, every: Duration) -> bool {
        let answered = match self.identities.get(cwd) {
            Some((at, identity)) => identity.whole() || !due(*at, now, every),
            None => false,
        };
        let waiting = self
            .unanswered
            .get(cwd)
            .is_some_and(|at| !due(*at, now, STATUS_TTL));

        !answered && !waiting
    }

    /// The probes due at `now` for the directories of open sessions (`live`)
    /// and of sessions the history shows (`closed`): identities of both,
    /// the status of open sessions' worktrees, and, with `siblings`, their
    /// idle sibling worktrees, which are probed less often and at most
    /// [`IDLE_PROBES`] at a time.
    pub fn due(
        &self,
        now: Instant,
        live: &BTreeSet<String>,
        closed: &BTreeSet<String>,
        siblings: bool,
    ) -> Option<Request> {
        let mut request = Request::default();
        let mut live_roots: BTreeSet<&str> = BTreeSet::new();

        for (cwd, is_live) in live.iter().map(|cwd| (cwd, true)).chain(
            closed
                .iter()
                .filter(|cwd| !live.contains(*cwd))
                .map(|cwd| (cwd, false)),
        ) {
            let every = if is_live { STATUS_TTL } else { IDLE_TTL };

            if self.identity_due(cwd, now, every) {
                request.identify.push((cwd.clone(), is_live));
            } else if is_live
                && let Some((_, identity)) = self.identities.get(cwd)
                && let Some(root) = identity.root.as_deref()
            {
                live_roots.insert(root);
            }
        }

        let mut idle: BTreeSet<&str> = BTreeSet::new();

        for root in &live_roots {
            if self
                .samples
                .get(*root)
                .is_none_or(|(at, _)| due(*at, now, STATUS_TTL))
            {
                request.sample.push((*root).to_owned());
            }

            if !siblings {
                continue;
            }

            match self.siblings.get(*root) {
                Some((at, paths)) => {
                    if due(*at, now, SIBLINGS_TTL) {
                        request.list.push((*root).to_owned());
                    }

                    idle.extend(
                        paths
                            .iter()
                            .map(String::as_str)
                            .filter(|path| !live_roots.contains(path)),
                    );
                }
                None => request.list.push((*root).to_owned()),
            }
        }

        // Many worktrees of one repository would otherwise hold up the
        // probes of new sessions in the same fetch.
        let mut idle_probes = 0;

        for path in idle {
            if idle_probes == IDLE_PROBES {
                break;
            }

            if self.identity_due(path, now, IDLE_TTL) {
                request.identify.push((path.to_owned(), true));
                idle_probes += 1;
            } else if let Some((_, identity)) = self.identities.get(path)
                && let Some(root) = identity.root.as_deref()
                && self
                    .samples
                    .get(root)
                    .is_none_or(|(at, _)| due(*at, now, IDLE_TTL))
                && !request.sample.iter().any(|held| held == root)
            {
                request.sample.push(root.to_owned());
                idle_probes += 1;
            }
        }

        let empty =
            request.identify.is_empty() && request.sample.is_empty() && request.list.is_empty();

        (!empty).then_some(request)
    }

    /// Keeps what `probe` found, as of `now`, and says whether a directory
    /// was identified anew or differently, which lets or makes the sessions
    /// in it be scanned again.
    pub fn apply(&mut self, now: Instant, reading: Reading) -> bool {
        let mut changed = false;

        for (cwd, identity) in reading.identities {
            self.unanswered.remove(&cwd);
            let held = self.identities.insert(cwd, (now, identity.clone()));
            changed |= held.is_none_or(|(_, held)| held != identity);
        }

        for cwd in reading.unanswered {
            self.unanswered.insert(cwd, now);
        }

        for (root, sample) in reading.samples {
            self.samples.insert(root, (now, sample));
        }

        for (root, paths) in reading.siblings {
            self.siblings.insert(root, (now, paths));
        }

        changed
    }

    /// What a probe found about `cwd`; `None` until one has answered.
    pub fn identity(&self, cwd: &str) -> Option<&Identity> {
        self.identities.get(cwd).map(|(_, identity)| identity)
    }

    /// The worktree `cwd` is in, with its latest sample, which is empty
    /// until one is taken.
    pub fn worktree(&self, cwd: &str) -> Option<Worktree> {
        let identity = self.identity(cwd)?;
        let root = identity.root.clone()?;
        let sample = self
            .samples
            .get(&root)
            .map(|(_, sample)| sample.clone())
            .unwrap_or_default();

        Some(Worktree {
            repository: identity.repository.clone(),
            root,
            sample,
        })
    }

    /// The worktrees of the repositories of `roots` that are not among
    /// them, ordered by path, as far as they have been identified.
    pub fn siblings(&self, roots: &BTreeSet<&str>) -> Vec<Worktree> {
        let paths: BTreeSet<&str> = roots
            .iter()
            .filter_map(|root| self.siblings.get(*root))
            .flat_map(|(_, paths)| paths.iter().map(String::as_str))
            .filter(|path| !roots.contains(path))
            .collect();

        paths
            .into_iter()
            .filter_map(|path| self.worktree(path))
            .collect()
    }

    /// Drops what is known of directories no session the engine shows is
    /// in, and of worktrees that are none of theirs nor their siblings.
    pub fn prune(&mut self, active_cwds: &HashSet<&str>) {
        let roots: HashSet<String> = active_cwds
            .iter()
            .filter_map(|cwd| self.identity(cwd)?.root.clone())
            .collect();
        self.siblings.retain(|root, _| roots.contains(root));
        let siblings: HashSet<&str> = self
            .siblings
            .values()
            .flat_map(|(_, paths)| paths.iter().map(String::as_str))
            .collect();
        self.identities
            .retain(|cwd, _| active_cwds.contains(cwd.as_str()) || siblings.contains(cwd.as_str()));
        self.unanswered
            .retain(|cwd, at| active_cwds.contains(cwd.as_str()) && at.elapsed() < STATUS_TTL);
        let kept: HashSet<&str> = self
            .identities
            .values()
            .filter_map(|(_, identity)| identity.root.as_deref())
            .collect();
        self.samples.retain(|root, _| kept.contains(root.as_str()));
    }
}

/// Git processes [`probe`] runs at once.
const PROBES_AT_ONCE: usize = 4;
/// Idle sibling worktrees one request identifies or samples, at most.
const IDLE_PROBES: usize = 16;

/// One piece of a [`Request`].
#[derive(Clone)]
enum Job {
    Identify(String, bool),
    Sample(String),
    List(String),
}

/// What one [`Job`] found.
enum Found {
    Identity(String, Identity, Option<(String, Sample)>),
    Unanswered(String),
    Sample(String, Sample),
    Siblings(String, Vec<String>),
}

impl Job {
    /// What a job whose task stopped stands for: nothing found, so that it
    /// is not run again at once, and a directory not identified.
    fn stopped(self) -> Found {
        match self {
            Job::Identify(cwd, _) => Found::Unanswered(cwd),
            Job::Sample(root) => Found::Sample(root, Sample::default()),
            Job::List(root) => Found::Siblings(root, Vec::new()),
        }
    }
}

/// Runs the probes of `request`, a few git processes at a time.
pub async fn probe(git: &Path, request: Request) -> Reading {
    let permits = Arc::new(Semaphore::new(PROBES_AT_ONCE));
    let jobs = request
        .identify
        .into_iter()
        .map(|(cwd, sample)| Job::Identify(cwd, sample))
        .chain(request.sample.into_iter().map(Job::Sample))
        .chain(request.list.into_iter().map(Job::List));
    let mut tasks = JoinSet::new();
    let mut running = HashMap::new();

    for job in jobs {
        let (git, permits) = (git.to_path_buf(), Arc::clone(&permits));
        let held = job.clone();
        let task = tasks.spawn(async move {
            // The semaphore is never closed.
            let _permit = permits.acquire_owned().await.ok();

            match job {
                Job::Identify(cwd, sample) => {
                    let Some(identity) = identify(&git, &cwd).await else {
                        return Found::Unanswered(cwd);
                    };

                    let sampled = match (&identity.root, sample) {
                        (Some(root), true) => Some((root.clone(), sample_status(&git, root).await)),
                        (Some(_) | None, _) => None,
                    };

                    Found::Identity(cwd, identity, sampled)
                }
                Job::Sample(root) => {
                    let sample = sample_status(&git, &root).await;
                    Found::Sample(root, sample)
                }
                Job::List(root) => {
                    let paths = git_out(&git, &root, &["worktree", "list", "--porcelain"])
                        .await
                        .map(|out| parse_worktree_list(&out))
                        .unwrap_or_default();

                    Found::Siblings(root, paths)
                }
            }
        });
        running.insert(task.id(), held);
    }

    let mut reading = Reading::default();

    while let Some(joined) = tasks.join_next_with_id().await {
        let found = match joined {
            Ok((_, found)) => found,
            Err(err) => {
                tracing::error!(error = %err, "a git probe stopped");

                match running.remove(&err.id()) {
                    Some(job) => job.stopped(),
                    None => continue,
                }
            }
        };

        match found {
            Found::Identity(cwd, identity, sampled) => {
                reading.identities.push((cwd, identity));
                reading.samples.extend(sampled);
            }
            Found::Unanswered(cwd) => reading.unanswered.push(cwd),
            Found::Sample(root, sample) => reading.samples.push((root, sample)),
            Found::Siblings(root, paths) => reading.siblings.push((root, paths)),
        }
    }

    reading
}

/// The worktree root of `cwd` and its `origin` repository; `None` when git
/// could not be asked. That is not "outside a repository": a scan made
/// then would lose the bare `#123` refs it resolves against the
/// repository for good.
async fn identify(git: &Path, cwd: &str) -> Option<Identity> {
    if !Path::new(cwd).is_dir() {
        return Some(Identity::default());
    }

    let root = git_answer(git, cwd, &["rev-parse", "--show-toplevel"])
        .await?
        .map(|out| {
            if Path::new(&out).is_dir() {
                out
            } else {
                cwd.to_owned()
            }
        });
    let repository = match &root {
        Some(root) => git_answer(git, root, &["remote", "get-url", "origin"])
            .await?
            .and_then(|url| refs::repo_of_remote(&url)),
        None => None,
    };

    Some(Identity { root, repository })
}

/// What git printed, `Some(None)` when it said no, and `None` when it
/// could not be asked: it did not start or did not finish.
async fn git_answer(git: &Path, cwd: &str, args: &[&str]) -> Option<Option<String>> {
    let mut command = vec!["-C", cwd];
    command.extend_from_slice(args);
    let output = match try_run(git, &command, None, None, Duration::from_secs(10)).await {
        Ok(output) => output,
        Err(err) => {
            tracing::warn!(
                directory = cwd,
                error = err.to_string().as_str(),
                "cannot ask git"
            );
            return None;
        }
    };

    Some(
        Some(output.stdout.trim_end_matches(['\r', '\n']).to_owned())
            .filter(|text| output.success && !text.is_empty()),
    )
}

/// The branch and uncommitted paths of the worktree at `root`.
async fn sample_status(git: &Path, root: &str) -> Sample {
    let mut sample = git_status(git, root)
        .await
        .map(|out| parse_porcelain_v2(&out, root))
        .unwrap_or_default();

    if sample.branch.is_none() {
        sample.branch = git_out(git, root, &["rev-parse", "--abbrev-ref", "HEAD"]).await;
    }

    sample
}

async fn git_out(git: &Path, cwd: &str, args: &[&str]) -> Option<String> {
    let mut command = vec!["-C", cwd];
    command.extend_from_slice(args);
    run(git, &command, None, None, Duration::from_secs(10))
        .await
        .ok()
        .filter(|output| output.success)
        .map(|output| output.stdout.trim_end_matches(['\r', '\n']).to_owned())
        .filter(|text| !text.is_empty())
}

/// What `git status --porcelain=v2 --branch -uno -z` prints in `root`, up to
/// [`STATUS_BYTES`], or `None` when it fails.
async fn git_status(git: &Path, root: &str) -> Option<String> {
    // Without `--no-optional-locks` git rewrites the index under
    // `index.lock`, and a commit the session runs meanwhile fails.
    let args = [
        "-C",
        root,
        "--no-optional-locks",
        "status",
        "--porcelain=v2",
        "--branch",
        "-uno",
        "-z",
    ];
    let prefix = run_prefix(
        git,
        &args,
        None,
        None,
        Duration::from_secs(10),
        STATUS_BYTES,
    )
    .await
    .ok()?;
    match prefix.end {
        End::Exited { success } => success.then_some(prefix.stdout),
        // The record the cut split is left out: its path would be wrong.
        End::Cut => {
            let mut out = prefix.stdout;
            out.truncate(out.rfind('\0').map_or(0, |at| at + 1));
            Some(out)
        }
    }
}

/// Parses `git status --porcelain=v2 --branch -uno -z` output relative to
/// `root`. With `-z` git separates records by NUL and prints each path as it
/// is on disk; without it, a name that is not plain ASCII comes out quoted.
pub fn parse_porcelain_v2(output: &str, root: &str) -> Sample {
    let mut sample = Sample::default();
    let root_path = Path::new(root);
    let mut records = output.split('\0');
    while let Some(line) = records.next() {
        if let Some(meta) = line.strip_prefix("# ") {
            if let Some(oid) = meta.strip_prefix("branch.oid ") {
                let oid = oid.trim();
                if oid != "(initial)" && !oid.is_empty() {
                    sample.head_oid = Some(oid[..oid.len().min(12)].to_owned());
                }
            } else if let Some(head) = meta.strip_prefix("branch.head ") {
                let head = head.trim();
                if !head.is_empty() {
                    sample.branch = Some(if head == "(detached)" {
                        "HEAD".to_owned()
                    } else {
                        head.to_owned()
                    });
                }
            } else if let Some(ab) = meta.strip_prefix("branch.ab ") {
                for token in ab.split_whitespace() {
                    if let Some(ahead) = token.strip_prefix('+') {
                        sample.ahead = ahead.parse().unwrap_or(0);
                    } else if let Some(behind) = token.strip_prefix('-') {
                        sample.behind = behind.parse().unwrap_or(0);
                    }
                }
            }
            continue;
        }
        let rel = if line.starts_with("1 ") {
            nth_field_rest(line, 8)
        } else if line.starts_with("2 ") {
            // `2 <XY> <sub> <mH> <mI> <mW> <hH> <hI> <Xscore> <path>`, and the
            // path it was renamed or copied from as the record after it.
            records.next();
            nth_field_rest(line, 9)
        } else if line.starts_with("u ") {
            nth_field_rest(line, 10)
        } else {
            None
        };
        if sample.modified_paths.len() >= MAX_DIRTY_PATHS {
            continue;
        }
        if let Some(rel) = rel.filter(|p| !p.is_empty()) {
            let joined: PathBuf = root_path.join(rel);
            if let Some(text) = joined.to_str() {
                sample.modified_paths.insert(text.to_owned());
            }
        }
    }
    sample
}

/// Returns the slice starting at the `skip`-th space-separated field (0-based).
fn nth_field_rest(line: &str, skip: usize) -> Option<&str> {
    let mut rest = line;
    for _ in 0..skip {
        let space = rest.find(' ')?;
        rest = rest[space + 1..].trim_start_matches(' ');
    }
    (!rest.is_empty()).then_some(rest)
}

/// Parses `git worktree list --porcelain` into existing worktree directory paths.
fn parse_worktree_list(output: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in output.lines() {
        if let Some(path) = line.strip_prefix("worktree ") {
            let trimmed = path.trim();
            if !trimmed.is_empty() && Path::new(trimmed).is_dir() {
                let canon = std::fs::canonicalize(trimmed)
                    .ok()
                    .and_then(|p| p.into_os_string().into_string().ok())
                    .unwrap_or_else(|| trimmed.to_owned());
                if !out.contains(&canon) {
                    out.push(canon);
                }
            }
        }
    }
    out
}

/// Reads uncommitted diff hunks of `node` without taking `index.lock`.
pub async fn read_worktree_diff(
    git: &Path,
    node: &WorktreeNodeView,
) -> Result<WorktreeDiffView, String> {
    // Four bytes hold any character, so a prefix this long holds
    // `MAX_DIFF_CHARS` of them unless the diff is shorter.
    let keep = 4 * MAX_DIFF_CHARS;
    let primary = run_prefix(
        git,
        &[
            "-C",
            &node.path,
            "-c",
            "core.quotePath=false",
            "--no-optional-locks",
            "diff",
            "HEAD",
            "--unified=3",
        ],
        None,
        None,
        Duration::from_secs(15),
        keep,
    )
    .await?;
    // A diff cut at `keep` bytes is past `MAX_DIFF_CHARS`; it was printed, so
    // `HEAD` exists and the fallback is not needed.
    let (raw, cut) = match primary.end {
        End::Exited { success: true } => (primary.stdout, false),
        End::Cut => (primary.stdout, true),
        End::Exited { success: false } => {
            let fallback = run_prefix(
                git,
                &[
                    "-C",
                    &node.path,
                    "-c",
                    "core.quotePath=false",
                    "--no-optional-locks",
                    "diff",
                    "--unified=3",
                ],
                None,
                None,
                Duration::from_secs(15),
                keep,
            )
            .await?;
            match fallback.end {
                End::Exited { success: true } => (fallback.stdout, false),
                End::Cut => (fallback.stdout, true),
                End::Exited { success: false } => {
                    return Err(format!("git diff failed: {}", fallback.stderr.trim()));
                }
            }
        }
    };
    let truncated = cut || raw.chars().count() > MAX_DIFF_CHARS;
    let clipped = clip(&raw, MAX_DIFF_CHARS);
    let files = parse_unified_diff(&clipped, &node.file_writers);
    Ok(WorktreeDiffView {
        id: node.id.clone(),
        path: node.path.clone(),
        folder: node.folder.clone(),
        branch: node.branch.clone(),
        files,
        truncated,
    })
}

pub fn parse_unified_diff(
    diff_text: &str,
    writers: &BTreeMap<String, Vec<String>>,
) -> Vec<DiffFileView> {
    let mut files: Vec<DiffFileView> = Vec::new();
    let mut current_file: Option<DiffFileView> = None;
    let mut current_hunk: Option<(String, u32, Vec<String>)> = None;

    let flush_hunk = |file: &mut Option<DiffFileView>,
                      hunk: &mut Option<(String, u32, Vec<String>)>| {
        if let (Some(f), Some((header, start_line, lines))) = (file.as_mut(), hunk.take()) {
            f.hunks.push(DiffHunkView {
                header,
                start_line,
                text: lines.join("\n"),
            });
        }
    };

    for line in diff_text.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            flush_hunk(&mut current_file, &mut current_hunk);
            if let Some(prev) = current_file.take() {
                files.push(prev);
            }
            let path = rest
                .rsplit_once(" b/")
                .map(|(_, b)| b.trim())
                .unwrap_or_else(|| rest.trim());
            let file_writers = writers.get(path).cloned().unwrap_or_default();
            current_file = Some(DiffFileView {
                path: path.to_owned(),
                writers: file_writers,
                hunks: Vec::new(),
            });
            continue;
        }
        if line.starts_with("@@ ") {
            flush_hunk(&mut current_file, &mut current_hunk);
            let start_line = parse_hunk_new_line(line).unwrap_or(1);
            current_hunk = Some((line.to_owned(), start_line, Vec::new()));
            continue;
        }
        // Only treat file headers as metadata BEFORE the first hunk of the file;
        // inside a hunk, lines like `--- ` (deleted `-- ` comments/YAML) are real diff lines!
        if current_hunk.is_none() {
            if let Some(after) = line.strip_prefix("+++ b/")
                && let Some(ref mut f) = current_file
            {
                let clean = after.trim();
                if !clean.is_empty() {
                    f.path = clean.to_owned();
                    f.writers = writers.get(&f.path).cloned().unwrap_or_default();
                }
                continue;
            }
            if line.starts_with("--- ")
                || line.starts_with("index ")
                || line.starts_with("new file mode")
                || line.starts_with("deleted file mode")
            {
                continue;
            }
        }
        if let Some((_, _, ref mut hunk_lines)) = current_hunk {
            hunk_lines.push(line.to_owned());
        }
    }
    flush_hunk(&mut current_file, &mut current_hunk);
    if let Some(prev) = current_file {
        files.push(prev);
    }
    files
}

fn parse_hunk_new_line(header: &str) -> Option<u32> {
    let plus = header.find('+')?;
    let rest = &header[plus + 1..];
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse::<u32>().ok().filter(|n| *n > 0)
}

fn is_valid_branch_name(branch: &str) -> bool {
    let b = branch.trim();
    !b.is_empty()
        && b.len() <= 120
        && !b.starts_with('-')
        && !b.starts_with('/')
        && !b.ends_with('/')
        && !b.contains("..")
        && !b.contains("//")
        && b.bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'-' | b'_' | b'/' | b'.'))
}

/// A sibling worktree created by [`create_sibling_worktree`], carrying enough
/// provenance to roll it back cleanly if downstream session setup fails.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreatedWorktree {
    pub repo_root: String,
    pub path: String,
    pub branch: String,
    pub created_branch: bool,
}

/// Creates a sibling git worktree on `branch` from `source_cwd` and returns
/// the canonical path of the new worktree plus rollback metadata.
pub async fn create_sibling_worktree(
    git: &Path,
    source_cwd: &str,
    branch: &str,
    target_path: Option<&str>,
) -> Result<CreatedWorktree, String> {
    let branch = branch.trim();
    if !is_valid_branch_name(branch) {
        return Err(format!("invalid branch name {branch:?}"));
    }
    if !Path::new(source_cwd).is_dir() {
        return Err(format!("source directory {source_cwd:?} does not exist"));
    }
    let root = git_out(git, source_cwd, &["rev-parse", "--show-toplevel"])
        .await
        .ok_or_else(|| format!("{source_cwd:?} is not inside a git repository"))?;
    let root_path = Path::new(&root);

    let dest = match target_path.map(str::trim).filter(|s| !s.is_empty()) {
        Some(explicit) => {
            let p = Path::new(explicit);
            if !p.is_absolute() {
                return Err("worktree target path must be absolute".into());
            }
            p.to_path_buf()
        }
        None => {
            let parent = root_path
                .parent()
                .ok_or("repository root has no parent directory")?;
            let repo_name = root_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("worktree");
            let slug: String = branch
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                .collect();
            parent.join(format!("{repo_name}-{}", slug.trim_matches('-')))
        }
    };
    if dest.exists() {
        return Err(format!("destination {} already exists", dest.display()));
    }
    let dest_str = dest
        .to_str()
        .ok_or("destination path is not valid UTF-8")?
        .to_owned();

    // Create a new branch `-b <branch>`, falling back to checking out `<branch>`
    // if that local branch already exists and is not checked out elsewhere.
    let created = run(
        git,
        &["-C", &root, "worktree", "add", "-b", branch, &dest_str],
        None,
        None,
        Duration::from_secs(20),
    )
    .await?;
    let created_branch = if created.success {
        true
    } else {
        let existing = run(
            git,
            &["-C", &root, "worktree", "add", &dest_str, branch],
            None,
            None,
            Duration::from_secs(20),
        )
        .await?;
        if !existing.success {
            let reason = existing.stderr.trim();
            let reason = if reason.is_empty() {
                created.stderr.trim()
            } else {
                reason
            };
            return Err(format!("git worktree add failed: {reason}"));
        }
        false
    };
    let path = std::fs::canonicalize(&dest)
        .ok()
        .and_then(|p| p.into_os_string().into_string().ok())
        .unwrap_or(dest_str);
    Ok(CreatedWorktree {
        repo_root: root,
        path,
        branch: branch.to_owned(),
        created_branch,
    })
}

/// Rolls back a worktree created by [`create_sibling_worktree`], deleting the
/// branch only if [`create_sibling_worktree`] created it.
pub async fn remove_sibling_worktree(git: &Path, created: &CreatedWorktree) {
    drop(
        run(
            git,
            &[
                "-C",
                &created.repo_root,
                "worktree",
                "remove",
                "--force",
                &created.path,
            ],
            None,
            None,
            Duration::from_secs(20),
        )
        .await,
    );
    if created.created_branch {
        drop(
            run(
                git,
                &["-C", &created.repo_root, "branch", "-D", &created.branch],
                None,
                None,
                Duration::from_secs(10),
            )
            .await,
        );
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[tokio::test]
    async fn a_directory_that_becomes_a_repository_is_found_on_a_later_probe() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("proj");
        std::fs::create_dir(&cwd).unwrap();
        let cwd = cwd.to_str().unwrap();
        let initialised = dir.path().join("initialised");
        // Stands in for git: it fails, as outside a repository, until the
        // marker exists.
        let git = dir.path().join("git");
        std::fs::write(
            &git,
            format!(
                "#!/bin/sh\n[ -e '{}' ] || exit 128\ncase \"$*\" in\n\
                 *--show-toplevel*) printf '%s\\n' '{cwd}' ;;\n\
                 *status*) printf '# branch.head main\\0' ;;\n\
                 *) exit 1 ;;\nesac\n",
                initialised.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();

        let mut cache = Cache::default();
        let live = BTreeSet::from([cwd.to_owned()]);
        let none = BTreeSet::new();
        let start = Instant::now();
        let request = cache.due(start, &live, &none, true).unwrap();
        assert_eq!(request.identify, [(cwd.to_owned(), true)]);
        assert!(cache.apply(start, probe(&git, request).await));
        assert_eq!(cache.worktree(cwd), None);
        // Probed and found outside a repository: known, so its sessions
        // are scanned without one.
        assert_eq!(cache.identity(cwd), Some(&Identity::default()));

        std::fs::write(&initialised, "").unwrap();
        // Within the reuse window the answer stands, so git is not run again
        // for every session on every build.
        let soon = start + STATUS_TTL - Duration::from_secs(1);
        assert_eq!(cache.due(soon, &live, &none, true), None);

        let later = start + STATUS_TTL;
        let request = cache.due(later, &live, &none, true).unwrap();
        assert!(cache.apply(later, probe(&git, request).await));
        let found = cache.worktree(cwd).unwrap();
        assert_eq!(found.root, cwd);
        assert_eq!(found.sample.branch.as_deref(), Some("main"));

        // Asked again and answered the same: nothing to scan anew.
        let again = later + STATUS_TTL;
        let request = cache.due(again, &live, &none, true).unwrap();
        assert!(!cache.apply(again, probe(&git, request).await));
    }

    #[tokio::test]
    async fn a_directory_git_could_not_be_asked_about_stays_unidentified_for_a_while() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().to_str().unwrap();
        let git = dir.path().join("no-git");

        let mut cache = Cache::default();
        let live = BTreeSet::from([cwd.to_owned()]);
        let none = BTreeSet::new();
        let start = Instant::now();
        let request = cache.due(start, &live, &none, true).unwrap();
        let reading = probe(&git, request).await;
        assert_eq!(reading.unanswered, [cwd.to_owned()]);
        assert!(!cache.apply(start, reading));
        // Not "outside a repository": its sessions are not scanned yet.
        assert_eq!(cache.identity(cwd), None);

        let soon = start + STATUS_TTL - Duration::from_secs(1);
        assert_eq!(cache.due(soon, &live, &none, true), None);
        let request = cache.due(start + STATUS_TTL, &live, &none, true).unwrap();
        assert_eq!(request.identify, [(cwd.to_owned(), true)]);
    }

    #[tokio::test]
    async fn an_idle_sibling_worktree_is_sampled_every_few_minutes_not_with_the_open_ones() {
        let dir = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(dir.path()).unwrap();
        let main = base.join("main");
        let sibling = base.join("sibling");
        std::fs::create_dir(&main).unwrap();
        std::fs::create_dir(&sibling).unwrap();
        let (main, sibling) = (main.to_str().unwrap(), sibling.to_str().unwrap());
        // Stands in for git in a repository with two worktrees; `-C <dir>`
        // comes first.
        let git = base.join("git");
        std::fs::write(
            &git,
            format!(
                "#!/bin/sh\ncase \"$*\" in\n\
                 *--show-toplevel*) printf '%s\\n' \"$2\" ;;\n\
                 *get-url*) echo git@github.com:acme/widgets.git ;;\n\
                 *status*) printf '# branch.head main\\0' ;;\n\
                 *'worktree list'*) printf 'worktree %s\\nworktree %s\\n' '{main}' '{sibling}' ;;\n\
                 *) exit 1 ;;\nesac\n"
            ),
        )
        .unwrap();
        std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();

        let mut cache = Cache::default();
        let live = BTreeSet::from([main.to_owned()]);
        let none = BTreeSet::new();
        let start = Instant::now();

        // Identity and status of the open session's worktree, then its
        // siblings, then the idle sibling's identity and status.
        for _ in 0..3 {
            let request = cache.due(start, &live, &none, true).unwrap();
            cache.apply(start, probe(&git, request).await);
        }

        assert_eq!(cache.due(start, &live, &none, true), None);
        let roots = BTreeSet::from([main]);
        let siblings = cache.siblings(&roots);
        assert_eq!(siblings.len(), 1);
        assert_eq!(siblings[0].root, sibling);
        assert_eq!(siblings[0].repository.as_deref(), Some("acme/widgets"));
        assert_eq!(siblings[0].sample.branch.as_deref(), Some("main"));

        let next_look = start + STATUS_TTL;
        let request = cache.due(next_look, &live, &none, true).unwrap();
        assert_eq!(request.sample, [main.to_owned()]);
        assert!(request.identify.is_empty() && request.list.is_empty());
        cache.apply(next_look, probe(&git, request).await);

        let request = cache.due(start + IDLE_TTL, &live, &none, true).unwrap();
        assert_eq!(request.sample, [main.to_owned(), sibling.to_owned()]);
        assert_eq!(request.list, [main.to_owned()]);
    }

    #[test]
    fn parses_branch_ahead_behind_and_dirty_paths_from_porcelain_v2() {
        let raw = [
            "# branch.oid 0123456789abcdef0123456789abcdef01234567",
            "# branch.head feat/wal-lock",
            "# branch.upstream origin/feat/wal-lock",
            "# branch.ab +3 -1",
            "1 .M N... 100644 100644 100644 aaaaaaa bbbbbbb src/wal.rs",
            "1 M. N... 100644 100644 100644 aaaaaaa bbbbbbb dir with spaces/lib.rs",
            "2 R. N... 100644 100644 100644 aaaaaaa bbbbbbb R100 src/renamed.rs",
            "src/old.rs",
            "u UU N... 100644 100644 100644 100644 a b c src/conflict.rs",
            "",
        ]
        .join("\0");
        let sample = parse_porcelain_v2(&raw, "/work/repo");
        assert_eq!(sample.branch.as_deref(), Some("feat/wal-lock"));
        assert_eq!(sample.head_oid.as_deref(), Some("0123456789ab"));
        assert_eq!((sample.ahead, sample.behind), (3, 1));
        let expected = BTreeSet::from([
            "/work/repo/dir with spaces/lib.rs".to_owned(),
            "/work/repo/src/conflict.rs".to_owned(),
            "/work/repo/src/renamed.rs".to_owned(),
            "/work/repo/src/wal.rs".to_owned(),
        ]);
        assert_eq!(sample.modified_paths, expected);
    }

    #[test]
    fn a_name_git_would_quote_is_read_as_it_is_on_disk() {
        // Without `-z` these print as "src/caf\303\251.rs" and "src/tab\tname.rs".
        let raw = [
            "1 .M N... 100644 100644 100644 aaaaaaa bbbbbbb src/café.rs",
            "1 .M N... 100644 100644 100644 aaaaaaa bbbbbbb src/tab\tname.rs",
            "",
        ]
        .join("\0");
        let sample = parse_porcelain_v2(&raw, "/w");
        let expected = BTreeSet::from([
            "/w/src/café.rs".to_owned(),
            "/w/src/tab\tname.rs".to_owned(),
        ]);
        assert_eq!(sample.modified_paths, expected);
    }

    #[test]
    fn the_name_a_file_was_renamed_from_is_not_read_as_a_record() {
        let raw = [
            "2 R. N... 100644 100644 100644 aaaaaaa bbbbbbb R100 src/new.rs",
            "1 a b c d e f g decoy.rs",
            "1 .M N... 100644 100644 100644 aaaaaaa bbbbbbb src/after.rs",
            "",
        ]
        .join("\0");
        let sample = parse_porcelain_v2(&raw, "/w");
        let expected = BTreeSet::from(["/w/src/after.rs".to_owned(), "/w/src/new.rs".to_owned()]);
        assert_eq!(sample.modified_paths, expected);
    }

    #[test]
    fn detached_and_initial_headers_map_cleanly() {
        let raw = "# branch.oid (initial)\0# branch.head (detached)\0";
        let sample = parse_porcelain_v2(raw, "/w");
        assert_eq!(sample.head_oid, None);
        assert_eq!(sample.branch.as_deref(), Some("HEAD"));
    }

    #[test]
    fn parses_unified_diff_hunks_and_attaches_file_writers() {
        let diff = "\
diff --git a/src/wal.rs b/src/wal.rs
index 1111111..2222222 100644
--- a/src/wal.rs
+++ b/src/wal.rs
@@ -40,3 +42,4 @@ fn open_wal() {
     let header = read();
+    verify_flag(&header)?;
     Ok(())
";
        let writers = BTreeMap::from([("src/wal.rs".to_owned(), vec!["s1".to_owned()])]);
        let parsed = parse_unified_diff(diff, &writers);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].path, "src/wal.rs");
        assert_eq!(parsed[0].writers, ["s1"]);
        assert_eq!(parsed[0].hunks.len(), 1);
        assert_eq!(parsed[0].hunks[0].start_line, 42);
        assert!(
            parsed[0].hunks[0]
                .text
                .contains("+    verify_flag(&header)?;")
        );
        assert!(is_valid_branch_name("feat/wal-handshake"));
        assert!(!is_valid_branch_name("--upload-pack=bad"));
        assert!(!is_valid_branch_name("bad..branch"));
    }

    #[test]
    fn unified_diff_preserves_deleted_double_dash_lines_inside_hunks() {
        let diff = "\
diff --git a/schema.sql b/schema.sql
index 1111111..2222222 100644
--- a/schema.sql
+++ b/schema.sql
@@ -1,3 +1,2 @@
--- old sql comment
+-- new sql comment
 SELECT 1;
";
        let parsed = parse_unified_diff(diff, &BTreeMap::new());
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].path, "schema.sql");
        let text = &parsed[0].hunks[0].text;
        assert!(
            text.contains("--- old sql comment"),
            "missing deleted line in {text:?}"
        );
        assert!(
            text.contains("+-- new sql comment"),
            "missing added line in {text:?}"
        );
    }
}

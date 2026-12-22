//! Probes git working trees: their root directory, `origin` repository,
//! checked-out branch, ahead/behind counts and uncommitted paths.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::object::hex;
use crate::refs;
use crate::run::{PrefixStatus, run, run_prefix};
use crate::transcript::clip;

/// How long a sampled worktree status is reused across builds.
const STATUS_TTL: Duration = Duration::from_secs(30);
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

/// How long a positive root or remote lookup is reused before re-probing.
const LOOKUP_TTL: Duration = Duration::from_secs(300);
/// Retry delay when `git status` fails while a prior sample is still kept.
const STATUS_RETRY: Duration = Duration::from_secs(5);

/// What a lookup found, or when it found nothing. Nothing is asked again once
/// its TTL has passed: the directory may have become a repository, changed its
/// `origin`, or the lookup may only have failed or timed out.
enum Lookup {
    Found(Instant, String),
    Missing(Instant),
}

impl Lookup {
    fn of(found: Option<String>) -> Lookup {
        let now = Instant::now();

        match found {
            Some(value) => Lookup::Found(now, value),
            None => Lookup::Missing(now),
        }
    }

    /// The answer to reuse, or `None` when it is time to ask again.
    fn answer(&self) -> Option<Option<String>> {
        match self {
            Lookup::Found(at, value) if at.elapsed() < LOOKUP_TTL => Some(Some(value.clone())),
            Lookup::Found(_, _) => None,
            Lookup::Missing(at) if at.elapsed() < STATUS_TTL => Some(None),
            Lookup::Missing(_) => None,
        }
    }
}

#[derive(Default)]
pub struct Cache {
    /// Working directory -> canonical git worktree root.
    roots: HashMap<String, Lookup>,
    /// Worktree root -> GitHub `owner/name` of `origin`.
    repos: HashMap<String, Lookup>,
    /// Worktree root -> latest sampled status.
    samples: HashMap<String, (Instant, Sample)>,
    /// Worktree root -> cached list of sibling worktree paths from `git worktree list`.
    sibling_worktrees: HashMap<String, (Instant, Vec<String>)>,
}

impl Cache {
    /// Drops cached roots, repositories, samples, and sibling lists for
    /// directories no longer referenced by any known session.
    pub fn prune(&mut self, active_cwds: &HashSet<&str>) {
        self.roots.retain(|cwd, lookup| {
            active_cwds.contains(cwd.as_str())
                || matches!(lookup, Lookup::Missing(at) if at.elapsed() < STATUS_TTL)
        });
        let mut live_roots: HashSet<String> = self
            .roots
            .values()
            .filter_map(|lookup| match lookup {
                Lookup::Found(_, root) => Some(root.clone()),
                Lookup::Missing(_) => None,
            })
            .collect();
        self.sibling_worktrees
            .retain(|root, (at, _)| live_roots.contains(root) && at.elapsed() < STATUS_TTL);
        for (_, siblings) in self.sibling_worktrees.values() {
            for sib in siblings {
                live_roots.insert(sib.clone());
            }
        }
        self.repos.retain(|root, _| live_roots.contains(root));
        self.samples
            .retain(|root, (at, _)| live_roots.contains(root) || at.elapsed() < STATUS_TTL);
    }

    /// Lists all git worktrees belonging to the repository of `root`, cached
    /// for `STATUS_TTL`. Returns canonical root paths of existing directories.
    pub async fn list_siblings(&mut self, git: &Path, root: &str) -> Vec<String> {
        if let Some((at, paths)) = self.sibling_worktrees.get(root)
            && at.elapsed() < STATUS_TTL
        {
            return paths.clone();
        }

        let raw = git_out(git, root, &["worktree", "list", "--porcelain"]).await;
        let paths = match raw {
            Some(out) => tokio::task::spawn_blocking(move || parse_worktree_list(&out))
                .await
                .unwrap_or_default(),
            None => Vec::new(),
        };
        let now = Instant::now();
        let known_repo = self.repos.get(root).and_then(Lookup::answer).flatten();
        self.sibling_worktrees
            .insert(root.to_owned(), (now, paths.clone()));

        for sib in &paths {
            self.sibling_worktrees
                .insert(sib.clone(), (now, paths.clone()));
            self.roots
                .entry(sib.clone())
                .or_insert_with(|| Lookup::Found(now, sib.clone()));

            if let Some(ref repo) = known_repo {
                self.repos
                    .entry(sib.clone())
                    .or_insert_with(|| Lookup::Found(now, repo.clone()));
            }
        }

        paths
    }

    /// Resolves the worktree root and `origin` repository of `cwd`. When
    /// `live` is true, also refreshes branch and uncommitted file status.
    pub async fn probe(&mut self, git: &Path, cwd: &str, live: bool) -> Option<Worktree> {
        let cwd_path = PathBuf::from(cwd);
        let is_dir = tokio::task::spawn_blocking(move || cwd_path.is_dir())
            .await
            .unwrap_or(false);

        if !is_dir {
            return None;
        }
        let root = match self.roots.get(cwd).and_then(Lookup::answer) {
            Some(known) => known?,
            None => {
                let detected = match git_out(git, cwd, &["rev-parse", "--show-toplevel"]).await {
                    Some(out) => {
                        let out_check = PathBuf::from(&out);
                        let valid = tokio::task::spawn_blocking(move || out_check.is_dir())
                            .await
                            .unwrap_or(false);

                        Some(if valid { out } else { cwd.to_owned() })
                    }
                    None => None,
                };
                self.roots
                    .insert(cwd.to_owned(), Lookup::of(detected.clone()));
                detected?
            }
        };
        let repository = match self.repos.get(&root).and_then(Lookup::answer) {
            Some(known) => known,
            None => {
                let repo = git_out(git, &root, &["remote", "get-url", "origin"])
                    .await
                    .and_then(|url| refs::repo_of_remote(&url));
                self.repos.insert(root.clone(), Lookup::of(repo.clone()));
                repo
            }
        };
        let sample = if !live {
            self.samples
                .get(&root)
                .map(|(_, s)| s.clone())
                .unwrap_or_default()
        } else if let Some((at, sample)) = self.samples.get(&root)
            && at.elapsed() < STATUS_TTL
        {
            sample.clone()
        } else {
            match git_status(git, &root).await {
                Some(out) => {
                    let mut sample = parse_porcelain_v2(&out, &root);

                    if sample.branch.is_none() {
                        sample.branch =
                            git_out(git, &root, &["rev-parse", "--abbrev-ref", "HEAD"]).await;
                    }

                    self.samples
                        .insert(root.clone(), (Instant::now(), sample.clone()));

                    sample
                }
                None => {
                    if let Some((at, prev)) = self.samples.get_mut(&root) {
                        // Keep the last known status across transient git
                        // failures, retrying soon.
                        let retry_stamp = Instant::now()
                            .checked_sub(STATUS_TTL.saturating_sub(STATUS_RETRY))
                            .unwrap_or_else(Instant::now);
                        *at = retry_stamp;
                        prev.clone()
                    } else {
                        let sample = Sample {
                            branch: git_out(git, &root, &["rev-parse", "--abbrev-ref", "HEAD"])
                                .await,
                            ..Sample::default()
                        };
                        self.samples
                            .insert(root.clone(), (Instant::now(), sample.clone()));

                        sample
                    }
                }
            }
        };

        Some(Worktree {
            root,
            repository,
            sample,
        })
    }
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
        PrefixStatus::Exited { success } => success.then_some(prefix.stdout),
        // The record the cut split is left out: its path would be wrong.
        PrefixStatus::Cut => {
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
            break;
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
        rest = &rest[space + 1..];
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
            "--no-color",
            "--no-ext-diff",
            "--src-prefix=a/",
            "--dst-prefix=b/",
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
        PrefixStatus::Exited { success: true } => (primary.stdout, false),
        PrefixStatus::Cut => (primary.stdout, true),
        PrefixStatus::Exited { success: false } => {
            let fallback = run_prefix(
                git,
                &[
                    "-C",
                    &node.path,
                    "-c",
                    "core.quotePath=false",
                    "--no-optional-locks",
                    "diff",
                    "--no-color",
                    "--no-ext-diff",
                    "--src-prefix=a/",
                    "--dst-prefix=b/",
                    "--unified=3",
                ],
                None,
                None,
                Duration::from_secs(15),
                keep,
            )
            .await?;
            match fallback.end {
                PrefixStatus::Exited { success: true } => (fallback.stdout, false),
                PrefixStatus::Cut => (fallback.stdout, true),
                PrefixStatus::Exited { success: false } => {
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
                let clean = after.trim_end_matches('\t');

                if !clean.is_empty() {
                    f.path = clean.to_owned();
                    f.writers = writers.get(&f.path).cloned().unwrap_or_default();
                }

                continue;
            }

            if let Some(after) = line.strip_prefix("--- a/")
                && let Some(ref mut f) = current_file
            {
                let clean = after.trim_end_matches('\t');

                if !clean.is_empty() {
                    f.path = clean.to_owned();
                    f.writers = writers.get(&f.path).cloned().unwrap_or_default();
                }
                continue;
            }
            if line.starts_with("--- ")
                || line.starts_with("+++ ")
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
        assert_eq!(cache.probe(&git, cwd, true).await, None);
        std::fs::write(&initialised, "").unwrap();
        // Within the reuse window the answer stands, so git is not run again
        // for every session on every build.
        assert_eq!(cache.probe(&git, cwd, true).await, None);

        let long_ago = Instant::now().checked_sub(STATUS_TTL).unwrap();
        for lookup in cache.roots.values_mut() {
            *lookup = Lookup::Missing(long_ago);
        }
        let found = cache.probe(&git, cwd, true).await.unwrap();
        assert_eq!(found.root, cwd);
        assert_eq!(found.sample.branch.as_deref(), Some("main"));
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

    #[test]
    fn porcelain_v2_preserves_leading_spaces_in_dirty_filenames() {
        let raw = "1 .M N... 100644 100644 100644 aaaaaaa bbbbbbb  leading.txt\0";
        let sample = parse_porcelain_v2(raw, "/w");
        assert!(
            sample.modified_paths.contains("/w/ leading.txt"),
            "got {:?}",
            sample.modified_paths
        );
    }

    #[test]
    fn unified_diff_recovers_deleted_file_path_containing_b_slash_and_spaces() {
        let diff = "\
diff --git a/dir b/ leading.txt b/dir b/ leading.txt
deleted file mode 100644
index 1111111..0000000
--- a/dir b/ leading.txt\t
+++ /dev/null
@@ -1 +0,0 @@
-gone
";
        let parsed = parse_unified_diff(diff, &BTreeMap::new());
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].path, "dir b/ leading.txt");
    }
}

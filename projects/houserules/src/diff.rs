//! Which lines changed since a base revision, according to git.

use std::{collections::BTreeMap, fmt, ops::RangeInclusive, path::PathBuf, process::Command};

use crate::Language;

/// The lines of one file that a change touched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangedLines {
    /// Every line: the file is untracked, or the caller wants the whole file.
    All,
    /// 1-based new-file line ranges, in ascending order.
    Ranges(Vec<RangeInclusive<u32>>),
}

impl ChangedLines {
    /// Whether any line in `first..=last` changed.
    pub fn touches(&self, first: u32, last: u32) -> bool {
        match self {
            ChangedLines::All => true,
            ChangedLines::Ranges(ranges) => ranges
                .iter()
                .any(|range| *range.start() <= last && first <= *range.end()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitError(String);

impl fmt::Display for GitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for GitError {}

/// Files changed between the merge base of `base` and `HEAD` and the working
/// tree, plus untracked files, keyed by absolute path. Deleted files are
/// left out. Before the first commit every file is new, so every tracked
/// and untracked file counts as wholly changed. `pathspecs` limits the
/// result; empty means every file in the repository whose [`Language`] is
/// known.
pub fn changed_since(
    base: &str,
    pathspecs: &[PathBuf],
) -> Result<BTreeMap<PathBuf, ChangedLines>, GitError> {
    let root = PathBuf::from(git(&["rev-parse", "--show-toplevel"], &[])?.trim_end());
    let whole_repo: Vec<PathBuf> = Language::EXTENSIONS
        .iter()
        .map(|(extension, _)| PathBuf::from(format!(":(top,glob)**/*.{extension}")))
        .collect();

    let pathspecs = if pathspecs.is_empty() {
        &whole_repo[..]
    } else {
        pathspecs
    };

    if !has_commits()? {
        let files = git(
            &[
                "ls-files",
                "-z",
                "--cached",
                "--others",
                "--exclude-standard",
                "--full-name",
            ],
            pathspecs,
        )?;
        return Ok(files
            .split('\0')
            .filter(|path| !path.is_empty())
            .map(|path| (root.join(path), ChangedLines::All))
            .collect());
    }

    let patch = git(
        &[
            "-c",
            "core.quotePath=false",
            "diff",
            "--merge-base",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--no-relative",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--unified=0",
            "--diff-filter=d",
            "--end-of-options",
            base,
        ],
        pathspecs,
    )?;
    let mut changed: BTreeMap<PathBuf, ChangedLines> = parse_patch(&patch)?
        .into_iter()
        .map(|(path, lines)| (root.join(path), lines))
        .collect();

    let untracked = git(
        &[
            "ls-files",
            "-z",
            "--others",
            "--exclude-standard",
            "--full-name",
        ],
        pathspecs,
    )?;

    for path in untracked.split('\0').filter(|path| !path.is_empty()) {
        changed.insert(root.join(path), ChangedLines::All);
    }

    Ok(changed)
}

/// Whether `HEAD` names a commit; false on an unborn branch.
fn has_commits() -> Result<bool, GitError> {
    let status = Command::new("git")
        .args(["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])
        .stdout(std::process::Stdio::null())
        .status()
        .map_err(|err| GitError(format!("cannot run git: {err}")))?;

    Ok(status.success())
}

/// Runs git with `pathspecs` after `--`; an empty slice passes neither.
fn git(args: &[&str], pathspecs: &[PathBuf]) -> Result<String, GitError> {
    let mut command = Command::new("git");
    command.args(args);

    if !pathspecs.is_empty() {
        command.arg("--").args(pathspecs);
    }

    let output = command
        .output()
        .map_err(|err| GitError(format!("cannot run git: {err}")))?;

    if !output.status.success() {
        return Err(GitError(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim_end()
        )));
    }

    // Changed files may hold any bytes. The patch parser reads only headers
    // and the first byte of body lines, so replacement characters are safe.
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Parses `git diff --unified=0` output into new-file line ranges per path.
fn parse_patch(patch: &str) -> Result<BTreeMap<PathBuf, ChangedLines>, GitError> {
    let mut files: BTreeMap<PathBuf, Vec<RangeInclusive<u32>>> = BTreeMap::new();
    let mut current: Option<PathBuf> = None;
    // Body lines left in the current hunk; while nonzero, a line that looks
    // like a header is hunk content.
    let mut old_left = 0u32;
    let mut new_left = 0u32;

    for line in patch.lines() {
        if old_left > 0 || new_left > 0 {
            match line.as_bytes().first() {
                Some(b'-') => old_left = old_left.saturating_sub(1),
                Some(b'+') => new_left = new_left.saturating_sub(1),
                Some(b'\\') => {}
                _ => return Err(GitError(format!("unexpected line inside a hunk: {line:?}"))),
            }

            continue;
        }

        if line.starts_with("diff --git ") {
            current = None;
        } else if let Some(path) = line.strip_prefix("+++ ") {
            let Some(path) = path.strip_prefix("b/") else {
                return Err(GitError(format!("unsupported diff path: {path:?}")));
            };

            current = Some(PathBuf::from(path));
        } else if let Some(header) = line.strip_prefix("@@ ") {
            let Some(path) = &current else {
                return Err(GitError(format!("hunk before file header: {line:?}")));
            };

            let hunk = parse_hunk_header(header)
                .ok_or_else(|| GitError(format!("malformed hunk header: {line:?}")))?;
            old_left = hunk.old_count;
            new_left = hunk.new_count;
            files
                .entry(path.clone())
                .or_default()
                .push(hunk.touched_lines());
        }
    }

    Ok(files
        .into_iter()
        .map(|(path, ranges)| (path, ChangedLines::Ranges(ranges)))
        .collect())
}

struct HunkHeader {
    old_count: u32,
    new_start: u32,
    new_count: u32,
}

impl HunkHeader {
    fn touched_lines(&self) -> RangeInclusive<u32> {
        if self.new_count == 0 {
            // A pure deletion sits between lines `new_start` and
            // `new_start + 1`; removing a blank line there must still count.
            self.new_start.max(1)..=self.new_start + 1
        } else {
            self.new_start..=self.new_start + self.new_count - 1
        }
    }
}

/// Parses `-a[,b] +c[,d] @@…`.
fn parse_hunk_header(header: &str) -> Option<HunkHeader> {
    let mut parts = header.split(' ');
    let old = parts.next()?.strip_prefix('-')?;
    let new = parts.next()?.strip_prefix('+')?;
    let (_, old_count) = parse_range(old)?;
    let (new_start, new_count) = parse_range(new)?;
    Some(HunkHeader {
        old_count,
        new_start,
        new_count,
    })
}

fn parse_range(range: &str) -> Option<(u32, u32)> {
    match range.split_once(',') {
        Some((start, count)) => Some((start.parse().ok()?, count.parse().ok()?)),
        None => Some((range.parse().ok()?, 1)),
    }
}

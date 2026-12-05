//! Probes git working trees: their root directory, `origin` repository,
//! checked-out branch, ahead/behind counts and uncommitted paths.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::refs;
use crate::run::run;

/// How long a sampled worktree status is reused across builds.
const STATUS_TTL: Duration = Duration::from_secs(30);
/// Most uncommitted paths kept per worktree, and most shown in [`WorktreeView`].
const MAX_DIRTY_PATHS: usize = 500;
const VIEW_DIRTY_PATHS: usize = 25;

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

/// What a lookup found, or when it found nothing. Nothing is asked again once
/// [`STATUS_TTL`] has passed: the directory may have become a repository or
/// gained an `origin` since, and the lookup may only have failed or timed out.
enum Lookup {
    Found(String),
    Missing(Instant),
}

impl Lookup {
    fn of(found: Option<String>) -> Lookup {
        match found {
            Some(value) => Lookup::Found(value),
            None => Lookup::Missing(Instant::now()),
        }
    }

    /// The answer to reuse, or `None` when it is time to ask again.
    fn answer(&self) -> Option<Option<String>> {
        match self {
            Lookup::Found(value) => Some(Some(value.clone())),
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
}

impl Cache {
    /// Resolves the worktree root and `origin` repository of `cwd`. When
    /// `live` is true, also refreshes branch and uncommitted file status.
    pub async fn probe(&mut self, git: &Path, cwd: &str, live: bool) -> Option<Worktree> {
        if !Path::new(cwd).is_dir() {
            return None;
        }
        let root = match self.roots.get(cwd).and_then(Lookup::answer) {
            Some(known) => known?,
            None => {
                let detected = git_out(git, cwd, &["rev-parse", "--show-toplevel"])
                    .await
                    .map(|out| {
                        if Path::new(&out).is_dir() {
                            out
                        } else {
                            cwd.to_owned()
                        }
                    });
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
            // Without the flag `git status` rewrites the index under
            // `index.lock`, and a commit the session runs meanwhile fails.
            let mut sample = git_out(
                git,
                &root,
                &[
                    "--no-optional-locks",
                    "status",
                    "--porcelain=v2",
                    "--branch",
                    "-uno",
                    "-z",
                ],
            )
            .await
            .map(|out| parse_porcelain_v2(&out, &root))
            .unwrap_or_default();
            if sample.branch.is_none() {
                sample.branch = git_out(git, &root, &["rev-parse", "--abbrev-ref", "HEAD"]).await;
            }
            self.samples
                .insert(root.clone(), (Instant::now(), sample.clone()));
            sample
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
}

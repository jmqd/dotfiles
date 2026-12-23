//! Finds how sessions relate to each other, and which live sessions overlap
//! on the same pull request, branch, working tree or modified files.

use std::collections::BTreeSet;
use std::path::Path;

use serde::Serialize;

use crate::object::ObjectKey;

/// Smallest share of the smaller session's written files that both wrote.
/// Measured on real sessions: pairs working in one area share 35-40% of the
/// smaller set, while their share of the union stays under 20% because one
/// session is usually much larger.
const FILE_OVERLAP_MIN: f64 = 0.3;
/// Smallest number of written files two sessions must have in common.
const FILE_OVERLAP_MIN_FILES: usize = 3;
/// Files most sessions in a repository touch in passing. On real sessions
/// they alone linked unrelated work: pairs that shared `README.md`,
/// `flake.nix` and one more file were 40% of all file-overlap pairs.
const HOUSEKEEPING: [&str; 21] = [
    ".gitignore",
    "bun.lock",
    "bun.lockb",
    "cargo.lock",
    "cargo.toml",
    "changelog.md",
    "flake.lock",
    "flake.nix",
    "go.mod",
    "go.sum",
    "justfile",
    "makefile",
    "package-lock.json",
    "package.json",
    "pnpm-lock.yaml",
    "poetry.lock",
    "pyproject.toml",
    "readme.md",
    "todo.md",
    "uv.lock",
    "yarn.lock",
];
/// Common files named in a reason.
const FILE_EXAMPLES: usize = 5;
/// Branches that sessions share by default, which says nothing about them.
pub const TRUNKS: [&str; 3] = ["main", "master", "HEAD"];

/// What relating needs to know about a session.
#[derive(Clone)]
pub struct SessionInput<'a> {
    pub id: &'a str,
    pub path: &'a Path,
    pub live: bool,
    /// Header lineage markers; each is a session id or a session file path.
    pub parent: Option<&'a str>,
    pub continuation_of: Option<&'a str>,
    pub repository: Option<&'a str>,
    pub branch: Option<&'a str>,
    pub worktree: Option<&'a str>,
    pub dirty_files: Option<&'a BTreeSet<String>>,
    /// Objects linked at `Viewed` strength or more, sorted.
    pub objects: Vec<&'a ObjectKey>,
    /// Open or active pull requests linked at `Pasted` strength or more, sorted.
    pub active_prs: Vec<&'a ObjectKey>,
    pub files: &'a BTreeSet<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Relation {
    Parent,
    Child,
}

/// Why one session relates to another, from the first session's side.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Reason {
    /// The other session is this one's parent or child (fork, continuation).
    Lineage {
        relation: Relation,
    },
    /// Both sessions link to the object with this id.
    SharedObject {
        object: String,
    },
    SameBranch {
        branch: String,
    },
    #[serde(rename_all = "camelCase")]
    FileOverlap {
        shared: usize,
        files: Vec<String>,
    },
    /// A model put both sessions in the same project with this name.
    Project {
        name: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum OverlapSeverity {
    Medium,
    High,
}

/// Why two live sessions are flagged as overlapping work.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum OverlapDetail {
    /// Both live sessions share one git working tree that has uncommitted
    /// files or that both wrote to.
    #[serde(rename_all = "camelCase")]
    SameWorktree {
        worktree: String,
        /// Files, by their place in the repository, that both sessions
        /// edited and that are uncommitted now.
        both_edited: Vec<String>,
    },
    /// Both live sessions actively work on the same open pull request.
    SharedPullRequest { object: String },
    /// Both live sessions are checked out on the same non-trunk branch.
    SameBranch { branch: String },
    /// Live sessions on separate branches modify overlapping files.
    #[serde(rename_all = "camelCase")]
    CrossBranchFiles { shared: usize, files: Vec<String> },
}

/// An unforced overlap indicator between two live sessions `a` and `b`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Overlap {
    pub a: usize,
    pub b: usize,
    pub severity: OverlapSeverity,
    pub details: Vec<OverlapDetail>,
}

fn is_housekeeping(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or_default();

    HOUSEKEEPING
        .iter()
        .any(|item| item.eq_ignore_ascii_case(name))
}

fn non_housekeeping<'a>(paths: impl Iterator<Item = &'a String>) -> BTreeSet<&'a str> {
    paths
        .filter(|path| !is_housekeeping(path))
        .map(String::as_str)
        .collect()
}

/// For each subject, the indexes of the subjects it relates to and why.
pub fn relate(subjects: &[SessionInput<'_>]) -> Vec<Vec<(usize, Vec<Reason>)>> {
    let mut related = vec![Vec::new(); subjects.len()];
    let files: Vec<BTreeSet<&str>> = subjects
        .iter()
        .map(|subject| non_housekeeping(subject.files.iter()))
        .collect();
    let placed: Vec<BTreeSet<&str>> = subjects
        .iter()
        .zip(&files)
        .map(|(subject, paths)| {
            paths
                .iter()
                .map(|path| in_repository(path, subject.worktree))
                .collect()
        })
        .collect();

    for (i, a) in subjects.iter().enumerate() {
        for (j, b) in subjects.iter().enumerate().skip(i + 1) {
            let (mut for_a, mut for_b) = (Vec::new(), Vec::new());
            if descends_from(a, b) {
                for_a.push(Reason::Lineage {
                    relation: Relation::Parent,
                });
                for_b.push(Reason::Lineage {
                    relation: Relation::Child,
                });
            } else if descends_from(b, a) {
                for_a.push(Reason::Lineage {
                    relation: Relation::Child,
                });
                for_b.push(Reason::Lineage {
                    relation: Relation::Parent,
                });
            }
            let mut shared = Vec::new();
            for key in &a.objects {
                if b.objects.binary_search(key).is_ok() {
                    shared.push(Reason::SharedObject { object: key.id() });
                }
            }

            let same_repo =
                matches!((a.repository, b.repository), (Some(ra), Some(rb)) if ra == rb);

            if let (true, Some(branch)) = (same_repo, a.branch)
                && b.branch == Some(branch)
                && !TRUNKS.contains(&branch)
            {
                shared.push(Reason::SameBranch {
                    branch: branch.to_owned(),
                });
            }

            let (set_a, set_b) = if same_repo {
                (&placed[i], &placed[j])
            } else {
                (&files[i], &files[j])
            };
            let smaller = set_a.len().min(set_b.len());

            if smaller >= FILE_OVERLAP_MIN_FILES {
                let common: Vec<&str> = set_a.intersection(set_b).copied().collect();

                if common.len() >= FILE_OVERLAP_MIN_FILES
                    && common.len() as f64 / smaller as f64 >= FILE_OVERLAP_MIN
                {
                    shared.push(Reason::FileOverlap {
                        shared: common.len(),
                        files: common
                            .into_iter()
                            .take(FILE_EXAMPLES)
                            .map(str::to_owned)
                            .collect(),
                    });
                }
            }
            for_a.extend(shared.iter().cloned());
            for_b.extend(shared);
            if !for_a.is_empty() {
                related[i].push((j, for_a));
                related[j].push((i, for_b));
            }
        }
    }
    related
}

/// A file's place in its repository when it lies in the session's worktree,
/// so that one file checked out in two worktrees compares equal. A path
/// outside the worktree stays as it is.
fn in_repository<'a>(path: &'a str, worktree: Option<&str>) -> &'a str {
    worktree
        .map(|root| root.trim_end_matches('/'))
        .filter(|root| !root.is_empty())
        .and_then(|root| path.strip_prefix(root))
        .and_then(|rest| rest.strip_prefix('/'))
        .unwrap_or(path)
}

/// Finds live session pairs whose work overlaps on a pull request, branch,
/// dirty working tree, or edited file set.
///
/// In one worktree the checkout, its branch, its pull request and its
/// uncommitted files belong to every session in it, so sessions sharing a
/// worktree on purpose would all collide on them. Only files both sessions
/// edited that are uncommitted now show them stepping on each other; that,
/// or a branch or active pull request shared from separate checkouts, makes
/// an overlap high.
pub fn overlaps(subjects: &[SessionInput<'_>]) -> Vec<Overlap> {
    let written: Vec<BTreeSet<&str>> = subjects
        .iter()
        .map(|subject| {
            if subject.live {
                non_housekeeping(subject.files.iter())
            } else {
                BTreeSet::new()
            }
        })
        .collect();
    let touched: Vec<BTreeSet<&str>> = subjects
        .iter()
        .zip(&written)
        .map(|(subject, wrote)| {
            if !subject.live {
                return BTreeSet::new();
            }

            let mut set = wrote.clone();
            if let Some(dirty) = subject.dirty_files {
                set.extend(non_housekeeping(dirty.iter()));
            }
            set
        })
        .collect();
    let placed: Vec<BTreeSet<&str>> = subjects
        .iter()
        .zip(&touched)
        .map(|(subject, paths)| {
            if !subject.live {
                return BTreeSet::new();
            }

            paths
                .iter()
                .map(|path| in_repository(path, subject.worktree))
                .collect()
        })
        .collect();

    let mut found = Vec::new();
    for (i, a) in subjects.iter().enumerate() {
        if !a.live {
            continue;
        }
        for (j, b) in subjects.iter().enumerate().skip(i + 1) {
            if !b.live {
                continue;
            }
            let mut details = Vec::new();
            let mut severity = OverlapSeverity::Medium;
            let same_worktree =
                matches!((a.worktree, b.worktree), (Some(wa), Some(wb)) if wa == wb);

            for key in &a.active_prs {
                if b.active_prs.binary_search(key).is_ok() {
                    if !same_worktree {
                        severity = OverlapSeverity::High;
                    }
                    details.push(OverlapDetail::SharedPullRequest { object: key.id() });
                }
            }

            let same_feature_branch = matches!(
                (a.repository, a.branch, b.repository, b.branch),
                (Some(ra), Some(ba), Some(rb), Some(bb))
                    if ra == rb && ba == bb && !TRUNKS.contains(&ba)
            );
            if same_feature_branch && let Some(branch) = a.branch {
                if !same_worktree {
                    severity = OverlapSeverity::High;
                }
                details.push(OverlapDetail::SameBranch {
                    branch: branch.to_owned(),
                });
            }

            if same_worktree && let Some(wt) = a.worktree {
                let dirty = a.dirty_files;
                let both_edited: Vec<String> = a
                    .files
                    .intersection(b.files)
                    .filter(|path| dirty.is_some_and(|dirty| dirty.contains(*path)))
                    .map(|path| in_repository(path, Some(wt)).to_owned())
                    .collect();
                if !both_edited.is_empty() {
                    severity = OverlapSeverity::High;
                }
                let both_wrote = !written[i].is_empty() && !written[j].is_empty();
                if dirty.is_some_and(|dirty| !dirty.is_empty()) || both_wrote {
                    details.push(OverlapDetail::SameWorktree {
                        worktree: wt.to_owned(),
                        both_edited,
                    });
                }
            }

            // Inside one shared worktree the transcripts say who wrote what.
            // Across worktrees, files left uncommitted count as well, to spot
            // a merge conflict in the making; and across worktrees of one
            // repository a file is the same file by its place in it, not by
            // its full path.
            let one_repository =
                matches!((a.repository, b.repository), (Some(ra), Some(rb)) if ra == rb);
            let (set_a, set_b) = if same_worktree {
                (&written[i], &written[j])
            } else if one_repository {
                (&placed[i], &placed[j])
            } else {
                (&touched[i], &touched[j])
            };
            let smaller = set_a.len().min(set_b.len());

            if smaller >= FILE_OVERLAP_MIN_FILES {
                let common: Vec<&str> = set_a.intersection(set_b).copied().collect();

                if common.len() >= FILE_OVERLAP_MIN_FILES
                    && common.len() as f64 / smaller as f64 >= FILE_OVERLAP_MIN
                {
                    details.push(OverlapDetail::CrossBranchFiles {
                        shared: common.len(),
                        files: common
                            .into_iter()
                            .take(FILE_EXAMPLES)
                            .map(str::to_owned)
                            .collect(),
                    });
                }
            }

            if !details.is_empty() {
                found.push(Overlap {
                    a: i,
                    b: j,
                    severity,
                    details,
                });
            }
        }
    }
    found
}

fn descends_from(child: &SessionInput<'_>, parent: &SessionInput<'_>) -> bool {
    [child.parent, child.continuation_of]
        .into_iter()
        .flatten()
        .any(|marker| marker == parent.id || Path::new(marker) == parent.path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sessions_in_one_worktree_collide_only_on_files_both_left_uncommitted() {
        let pr = ObjectKey::GitHub {
            repo: "acme/widgets".into(),
            number: 42,
        };
        let empty = BTreeSet::new();
        let dirty = BTreeSet::from(["/w/src/lib.rs".to_owned(), "/w/src/main.rs".to_owned()]);
        let lib = BTreeSet::from(["/w/src/lib.rs".to_owned()]);
        let main = BTreeSet::from(["/w/src/main.rs".to_owned()]);

        let clean = [
            SessionInput {
                id: "s1",
                path: Path::new("/t/1.jsonl"),
                live: true,
                parent: None,
                continuation_of: None,
                repository: Some("acme/widgets"),
                branch: Some("main"),
                worktree: Some("/w"),
                dirty_files: Some(&empty),
                objects: vec![&pr],
                active_prs: vec![],
                files: &empty,
            },
            SessionInput {
                id: "s2",
                path: Path::new("/t/2.jsonl"),
                live: true,
                parent: None,
                continuation_of: None,
                repository: Some("acme/widgets"),
                branch: Some("main"),
                worktree: Some("/w"),
                dirty_files: Some(&empty),
                objects: vec![&pr],
                active_prs: vec![],
                files: &empty,
            },
        ];
        // Both merely viewed PR #42 on clean `main`: related, not overlapping.
        assert_eq!(relate(&clean)[0].len(), 1);
        assert_eq!(overlaps(&clean), []);

        // The worktree's uncommitted files and its pull request belong to
        // both sessions; each edited a file of its own.
        let apart = [
            SessionInput {
                dirty_files: Some(&dirty),
                active_prs: vec![&pr],
                files: &lib,
                ..clean[0].clone()
            },
            SessionInput {
                dirty_files: Some(&dirty),
                active_prs: vec![&pr],
                files: &main,
                ..clean[1].clone()
            },
        ];
        assert_eq!(
            overlaps(&apart),
            [Overlap {
                a: 0,
                b: 1,
                severity: OverlapSeverity::Medium,
                details: vec![
                    OverlapDetail::SharedPullRequest { object: pr.id() },
                    OverlapDetail::SameWorktree {
                        worktree: "/w".into(),
                        both_edited: vec![],
                    },
                ],
            }]
        );

        // Both edited `src/lib.rs`, and it is still uncommitted.
        let colliding = [
            apart[0].clone(),
            SessionInput {
                files: &dirty,
                ..apart[1].clone()
            },
        ];
        let found = overlaps(&colliding);
        assert_eq!(found[0].severity, OverlapSeverity::High);
        assert_eq!(
            found[0].details[1],
            OverlapDetail::SameWorktree {
                worktree: "/w".into(),
                both_edited: vec!["src/lib.rs".into()],
            }
        );

        // Once `src/lib.rs` is committed, what both edited is settled.
        let committed = [
            SessionInput {
                dirty_files: Some(&main),
                ..colliding[0].clone()
            },
            SessionInput {
                dirty_files: Some(&main),
                ..colliding[1].clone()
            },
        ];
        assert_eq!(overlaps(&committed)[0].severity, OverlapSeverity::Medium);

        // From separate checkouts, one active pull request is still a collision.
        let checkouts = [
            SessionInput {
                worktree: Some("/w2"),
                ..apart[0].clone()
            },
            apart[1].clone(),
        ];
        assert_eq!(overlaps(&checkouts)[0].severity, OverlapSeverity::High);
    }

    #[test]
    fn the_same_files_changed_in_two_worktrees_of_one_repository_overlap() {
        let none = BTreeSet::new();
        let under = |root: &str| -> BTreeSet<String> {
            ["src/wal.rs", "src/lock.rs", "src/db.rs"]
                .iter()
                .map(|file| format!("{root}/{file}"))
                .collect()
        };
        let (in_one, in_two) = (under("/src/wt1"), under("/src/wt2"));
        let wrote = [
            SessionInput {
                id: "s1",
                path: Path::new("/t/1.jsonl"),
                live: true,
                parent: None,
                continuation_of: None,
                repository: Some("acme/widgets"),
                branch: Some("feat/a"),
                worktree: Some("/src/wt1"),
                dirty_files: Some(&none),
                objects: vec![],
                active_prs: vec![],
                files: &in_one,
            },
            SessionInput {
                id: "s2",
                path: Path::new("/t/2.jsonl"),
                live: true,
                parent: None,
                continuation_of: None,
                repository: Some("acme/widgets"),
                branch: Some("feat/b"),
                worktree: Some("/src/wt2"),
                dirty_files: Some(&none),
                objects: vec![],
                active_prs: vec![],
                files: &in_two,
            },
        ];
        let expected = [Overlap {
            a: 0,
            b: 1,
            severity: OverlapSeverity::Medium,
            details: vec![OverlapDetail::CrossBranchFiles {
                shared: 3,
                files: vec![
                    "src/db.rs".into(),
                    "src/lock.rs".into(),
                    "src/wal.rs".into(),
                ],
            }],
        }];
        assert_eq!(overlaps(&wrote), expected);

        // Left uncommitted counts as much as written by the session.
        let left_dirty = [
            SessionInput {
                dirty_files: Some(&in_one),
                files: &none,
                ..wrote[0].clone()
            },
            SessionInput {
                dirty_files: Some(&in_two),
                files: &none,
                ..wrote[1].clone()
            },
        ];
        assert_eq!(overlaps(&left_dirty), expected);

        // The same names in two repositories are different files.
        let two_repositories = [
            wrote[0].clone(),
            SessionInput {
                repository: Some("acme/gadgets"),
                ..wrote[1].clone()
            },
        ];
        assert_eq!(overlaps(&two_repositories), []);

        // A file outside both worktrees is the same file by its full path.
        let outside = under("/tmp/shared");
        let both_outside = [
            SessionInput {
                files: &outside,
                ..wrote[0].clone()
            },
            SessionInput {
                files: &outside,
                ..wrote[1].clone()
            },
        ];
        let found = overlaps(&both_outside);
        assert_eq!(
            found[0].details,
            [OverlapDetail::CrossBranchFiles {
                shared: 3,
                files: outside.iter().cloned().collect(),
            }]
        );

        // `relate()` also normalizes paths across sibling worktrees (even with
        // trailing `/`).
        let trailing = [
            SessionInput {
                worktree: Some("/src/wt1/"),
                ..wrote[0].clone()
            },
            SessionInput {
                worktree: Some("/src/wt2/"),
                ..wrote[1].clone()
            },
        ];
        let rel = relate(&trailing);
        assert_eq!(
            rel[0],
            [(
                1,
                vec![Reason::FileOverlap {
                    shared: 3,
                    files: vec![
                        "src/db.rs".into(),
                        "src/lock.rs".into(),
                        "src/wal.rs".into(),
                    ],
                }]
            )]
        );
    }
}

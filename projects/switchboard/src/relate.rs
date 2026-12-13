//! Finds how sessions relate to each other, and which live sessions overlap
//! on the same pull request, branch, working tree or modified files.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::links;
use crate::object::{ObjectKey, hex};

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
pub struct Subject<'a> {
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
    /// A model put both sessions in the group with this name.
    Initiative {
        name: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum OverlapSeverity {
    Medium,
    High,
}

/// Why live sessions are flagged as overlapping work.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum OverlapDetail {
    /// Live sessions sharing one git working tree edited the same files,
    /// which are uncommitted now.
    SameWorktree {
        worktree: String,
        files: CollidingFiles,
    },
    /// Both live sessions actively work on the same open pull request.
    SharedPullRequest { object: String },
    /// Both live sessions are checked out on the same non-trunk branch.
    SameBranch { branch: String },
    /// Live sessions on separate branches modify overlapping files.
    #[serde(rename_all = "camelCase")]
    CrossBranchFiles { shared: usize, files: Vec<String> },
}

impl OverlapDetail {
    /// What this says of the sessions `keep` keeps, or `None` when that is
    /// nothing: in one worktree, no file is left that two of them edited.
    pub fn retain(&self, keep: impl Fn(&str) -> bool) -> Option<OverlapDetail> {
        match self {
            OverlapDetail::SameWorktree { worktree, files } => {
                files.retain(keep).map(|files| OverlapDetail::SameWorktree {
                    worktree: worktree.clone(),
                    files,
                })
            }
            OverlapDetail::SharedPullRequest { .. }
            | OverlapDetail::SameBranch { .. }
            | OverlapDetail::CrossBranchFiles { .. } => Some(self.clone()),
        }
    }

    /// Whether `session` takes part in what this says: in one worktree, by
    /// editing a colliding file; the other details are about both sessions
    /// of a pair.
    pub fn involves(&self, session: &str) -> bool {
        match self {
            OverlapDetail::SameWorktree { files, .. } => {
                files.iter().any(|file| file.sessions.contains(session))
            }
            OverlapDetail::SharedPullRequest { .. }
            | OverlapDetail::SameBranch { .. }
            | OverlapDetail::CrossBranchFiles { .. } => true,
        }
    }
}

/// A file that two or more sessions in one worktree edited and that is
/// uncommitted now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CollidingFile {
    /// Its place in the repository.
    pub path: String,
    /// The sessions that edited it.
    pub sessions: OverlapSessions,
}

/// The colliding files of one worktree: one or more, sorted by path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CollidingFiles(Vec<CollidingFile>);

impl CollidingFiles {
    pub fn iter(&self) -> std::slice::Iter<'_, CollidingFile> {
        self.0.iter()
    }

    /// The sessions that edited any of them.
    pub fn editors(&self) -> BTreeSet<&str> {
        self.0
            .iter()
            .flat_map(|file| &file.sessions)
            .map(String::as_str)
            .collect()
    }

    /// These files as edited by the sessions `keep` keeps, or `None` when
    /// no file is left that two of them edited.
    pub fn retain(&self, keep: impl Fn(&str) -> bool) -> Option<CollidingFiles> {
        let files: Vec<CollidingFile> = self
            .0
            .iter()
            .filter_map(|file| {
                file.sessions.retain(&keep).map(|sessions| CollidingFile {
                    path: file.path.clone(),
                    sessions,
                })
            })
            .collect();

        (!files.is_empty()).then_some(CollidingFiles(files))
    }
}

impl TryFrom<Vec<CollidingFile>> for CollidingFiles {
    type Error = String;

    fn try_from(mut files: Vec<CollidingFile>) -> Result<Self, String> {
        if files.is_empty() {
            return Err("expected one or more colliding files".into());
        }

        files.sort_unstable_by(|a, b| a.path.cmp(&b.path));

        Ok(CollidingFiles(files))
    }
}

impl<'a> IntoIterator for &'a CollidingFiles {
    type Item = &'a CollidingFile;
    type IntoIter = std::slice::Iter<'a, CollidingFile>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

/// The sessions of one overlap, or the editors of one colliding file: two
/// or more distinct session ids, sorted. A session works in one worktree,
/// so at any time the sessions of an overlap name at most one; a session
/// joining or leaving makes it another.
///
/// Ids parsed from outside are also well-formed session ids
/// ([`links::valid_id`]), as everything that stores or posts them expects.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "Vec<String>")]
pub struct OverlapSessions(Vec<String>);

impl OverlapSessions {
    /// Sessions found together, sorted and without repeats.
    fn found(ids: BTreeSet<&str>) -> OverlapSessions {
        OverlapSessions(ids.into_iter().map(str::to_owned).collect())
    }

    pub fn as_slice(&self) -> &[String] {
        &self.0
    }

    pub fn iter(&self) -> std::slice::Iter<'_, String> {
        self.0.iter()
    }

    pub fn contains(&self, session: &str) -> bool {
        self.0
            .binary_search_by(|id| id.as_str().cmp(session))
            .is_ok()
    }

    /// The ones `keep` keeps, when two or more are left.
    pub fn retain(&self, keep: impl Fn(&str) -> bool) -> Option<OverlapSessions> {
        let kept: Vec<String> = self.0.iter().filter(|id| keep(id)).cloned().collect();

        (kept.len() >= 2).then_some(OverlapSessions(kept))
    }

    /// Every two of them, each pair in order.
    pub fn pairs(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0.iter().enumerate().flat_map(|(i, a)| {
            self.0[i + 1..]
                .iter()
                .map(move |b| (a.as_str(), b.as_str()))
        })
    }
}

impl TryFrom<Vec<String>> for OverlapSessions {
    type Error = String;

    fn try_from(mut sessions: Vec<String>) -> Result<Self, String> {
        if let Some(bad) = sessions.iter().find(|id| !links::valid_id(id)) {
            return Err(format!("malformed session id {bad:?}"));
        }

        sessions.sort_unstable();
        let distinct = sessions.windows(2).all(|pair| pair[0] != pair[1]);

        if sessions.len() < 2 || !distinct {
            return Err("expected two or more distinct session ids".into());
        }

        Ok(OverlapSessions(sessions))
    }
}

impl<'a> IntoIterator for &'a OverlapSessions {
    type Item = &'a String;
    type IntoIter = std::slice::Iter<'a, String>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

/// Live sessions whose work overlaps: the sessions of one worktree that
/// edited the same uncommitted files, or two sessions in separate checkouts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Overlap {
    /// Derived from the worktree for sessions in one, so it stays while its
    /// sessions change; from the two sessions otherwise.
    pub id: String,
    pub sessions: OverlapSessions,
    pub severity: OverlapSeverity,
    pub details: Vec<OverlapDetail>,
}

impl Overlap {
    fn new(
        identity: &str,
        ids: BTreeSet<&str>,
        severity: OverlapSeverity,
        details: Vec<OverlapDetail>,
    ) -> Overlap {
        Overlap {
            id: hex(&Sha256::digest(identity.as_bytes())[..6]),
            sessions: OverlapSessions::found(ids),
            severity,
            details,
        }
    }
}

fn non_housekeeping<'a>(paths: impl Iterator<Item = &'a String>) -> BTreeSet<&'a String> {
    paths
        .filter(|path| {
            let name = path.rsplit('/').next().unwrap_or_default().to_lowercase();
            !HOUSEKEEPING.contains(&name.as_str())
        })
        .collect()
}

/// For each subject, the indexes of the subjects it relates to and why.
pub fn relate(subjects: &[Subject<'_>]) -> Vec<Vec<(usize, Vec<Reason>)>> {
    let mut related = vec![Vec::new(); subjects.len()];
    let files: Vec<BTreeSet<&String>> = subjects
        .iter()
        .map(|subject| non_housekeeping(subject.files.iter()))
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
            if let (Some(repo), Some(branch)) = (a.repository, a.branch)
                && b.repository == Some(repo)
                && b.branch == Some(branch)
                && !TRUNKS.contains(&branch)
            {
                shared.push(Reason::SameBranch {
                    branch: branch.to_owned(),
                });
            }
            let common: Vec<&String> = files[i].intersection(&files[j]).copied().collect();
            let smaller = files[i].len().min(files[j].len());
            if common.len() >= FILE_OVERLAP_MIN_FILES
                && common.len() as f64 / smaller as f64 >= FILE_OVERLAP_MIN
            {
                shared.push(Reason::FileOverlap {
                    shared: common.len(),
                    files: common.into_iter().take(FILE_EXAMPLES).cloned().collect(),
                });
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
        .and_then(|root| path.strip_prefix(root))
        .and_then(|rest| rest.strip_prefix('/'))
        .unwrap_or(path)
}

/// Finds live sessions whose work overlaps.
///
/// In one worktree the checkout, its branch, its pull request, its history
/// and its uncommitted files belong to every session in it, so sessions
/// sharing a worktree on purpose would all collide on them. Only files two
/// of them edited that are uncommitted now show them stepping on each
/// other: one high overlap for the worktree, of the sessions that did.
///
/// Sessions in separate checkouts overlap in pairs: on an active pull
/// request or a feature branch both work on (high), or on much the same
/// edited or uncommitted files (medium).
pub fn overlaps(subjects: &[Subject<'_>]) -> Vec<Overlap> {
    let mut found = Vec::new();

    let mut by_worktree: BTreeMap<&str, Vec<usize>> = BTreeMap::new();

    for (index, subject) in subjects.iter().enumerate() {
        if subject.live
            && let Some(worktree) = subject.worktree
        {
            by_worktree.entry(worktree).or_default().push(index);
        }
    }

    for (worktree, indexes) in by_worktree {
        // Every session in a worktree has the same sample of it.
        let Some(dirty) = subjects[indexes[0]].dirty_files else {
            continue;
        };

        let mut editors_by_path: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();

        for &index in &indexes {
            for path in subjects[index].files.intersection(dirty) {
                editors_by_path
                    .entry(path.as_str())
                    .or_default()
                    .insert(subjects[index].id);
            }
        }

        let mut ids = BTreeSet::new();
        let mut files = Vec::new();

        for (path, editors) in editors_by_path {
            if editors.len() < 2 {
                continue;
            }

            ids.extend(editors.iter().copied());
            files.push(CollidingFile {
                path: in_repository(path, Some(worktree)).to_owned(),
                sessions: OverlapSessions::found(editors),
            });
        }

        if let Ok(files) = CollidingFiles::try_from(files) {
            found.push(Overlap::new(
                &format!("worktree:{worktree}"),
                ids,
                OverlapSeverity::High,
                vec![OverlapDetail::SameWorktree {
                    worktree: worktree.to_owned(),
                    files,
                }],
            ));
        }
    }

    let touched: Vec<BTreeSet<&str>> = subjects
        .iter()
        .map(|subject| {
            let mut set: BTreeSet<&str> = non_housekeeping(subject.files.iter())
                .into_iter()
                .map(String::as_str)
                .collect();

            if let Some(dirty) = subject.dirty_files {
                set.extend(
                    non_housekeeping(dirty.iter())
                        .into_iter()
                        .map(String::as_str),
                );
            }
            set
        })
        .collect();
    let placed: Vec<BTreeSet<&str>> = subjects
        .iter()
        .zip(&touched)
        .map(|(subject, paths)| {
            paths
                .iter()
                .map(|path| in_repository(path, subject.worktree))
                .collect()
        })
        .collect();

    for (i, a) in subjects.iter().enumerate() {
        if !a.live {
            continue;
        }
        for (j, b) in subjects.iter().enumerate().skip(i + 1) {
            let same_worktree =
                matches!((a.worktree, b.worktree), (Some(wa), Some(wb)) if wa == wb);

            if !b.live || same_worktree {
                continue;
            }
            let mut details = Vec::new();
            let mut severity = OverlapSeverity::Medium;

            for key in &a.active_prs {
                if b.active_prs.binary_search(key).is_ok() {
                    severity = OverlapSeverity::High;
                    details.push(OverlapDetail::SharedPullRequest { object: key.id() });
                }
            }

            let same_feature_branch = matches!(
                (a.repository, a.branch, b.repository, b.branch),
                (Some(ra), Some(ba), Some(rb), Some(bb))
                    if ra == rb && ba == bb && !TRUNKS.contains(&ba)
            );
            if same_feature_branch && let Some(branch) = a.branch {
                severity = OverlapSeverity::High;
                details.push(OverlapDetail::SameBranch {
                    branch: branch.to_owned(),
                });
            }

            // Files left uncommitted count as much as written ones, to spot a
            // merge conflict in the making; and across worktrees of one
            // repository a file is the same file by its place in it, not by
            // its full path.
            let one_repository =
                matches!((a.repository, b.repository), (Some(ra), Some(rb)) if ra == rb);
            let (set_a, set_b) = if one_repository {
                (&placed[i], &placed[j])
            } else {
                (&touched[i], &touched[j])
            };
            let common: Vec<&str> = set_a.intersection(set_b).copied().collect();
            let smaller = set_a.len().min(set_b.len());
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

            if !details.is_empty() {
                found.push(Overlap::new(
                    &format!("pair:{}\n{}", a.id.min(b.id), a.id.max(b.id)),
                    BTreeSet::from([a.id, b.id]),
                    severity,
                    details,
                ));
            }
        }
    }
    found
}

fn descends_from(child: &Subject<'_>, parent: &Subject<'_>) -> bool {
    [child.parent, child.continuation_of]
        .into_iter()
        .flatten()
        .any(|marker| marker == parent.id || Path::new(marker) == parent.path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What each overlap says: its sessions, how severe, and why.
    fn said(found: &[Overlap]) -> Vec<(Vec<&str>, OverlapSeverity, &[OverlapDetail])> {
        found
            .iter()
            .map(|overlap| {
                (
                    overlap.sessions.iter().map(String::as_str).collect(),
                    overlap.severity,
                    overlap.details.as_slice(),
                )
            })
            .collect()
    }

    /// The colliding files of one worktree, each by its path and editors.
    fn colliding(files: &[(&str, &[&str])]) -> CollidingFiles {
        files
            .iter()
            .map(|&(path, sessions)| CollidingFile {
                path: path.into(),
                sessions: sessions
                    .iter()
                    .map(|&id| id.to_owned())
                    .collect::<Vec<_>>()
                    .try_into()
                    .unwrap(),
            })
            .collect::<Vec<_>>()
            .try_into()
            .unwrap()
    }

    #[test]
    fn sessions_in_one_worktree_overlap_only_on_files_they_both_left_uncommitted() {
        let pr = ObjectKey::GitHub {
            repo: "acme/widgets".into(),
            number: 42,
        };
        let empty = BTreeSet::new();
        let dirty = BTreeSet::from(["/w/src/lib.rs".to_owned(), "/w/src/main.rs".to_owned()]);
        let lib = BTreeSet::from(["/w/src/lib.rs".to_owned()]);
        let main = BTreeSet::from(["/w/src/main.rs".to_owned()]);
        let session = |id: &'static str, path: &'static str| Subject {
            id,
            path: Path::new(path),
            live: true,
            parent: None,
            continuation_of: None,
            repository: Some("acme/widgets"),
            branch: Some("feat/widgets"),
            worktree: Some("/w"),
            dirty_files: Some(&empty),
            objects: vec![&pr],
            active_prs: vec![],
            files: &empty,
        };

        let clean = [session("s1", "/t/1.jsonl"), session("s2", "/t/2.jsonl")];
        // Both merely viewed PR #42 on a clean checkout: related, not
        // overlapping.
        assert_eq!(relate(&clean)[0].len(), 1);
        assert_eq!(overlaps(&clean), []);

        // The worktree's branch, pull request and uncommitted files belong to
        // all three sessions; each edited a file of its own, or none.
        let apart = [
            Subject {
                dirty_files: Some(&dirty),
                active_prs: vec![&pr],
                files: &lib,
                ..clean[0].clone()
            },
            Subject {
                dirty_files: Some(&dirty),
                active_prs: vec![&pr],
                files: &main,
                ..clean[1].clone()
            },
            Subject {
                dirty_files: Some(&dirty),
                active_prs: vec![&pr],
                ..session("s3", "/t/3.jsonl")
            },
        ];
        assert_eq!(overlaps(&apart), []);

        // `s3` edited `src/lib.rs` too, and it is still uncommitted: one
        // overlap, of the two sessions that edited it.
        let one_file = [
            apart[0].clone(),
            apart[1].clone(),
            Subject {
                files: &lib,
                ..apart[2].clone()
            },
        ];
        let found = overlaps(&one_file);
        assert_eq!(
            said(&found),
            [(
                vec!["s1", "s3"],
                OverlapSeverity::High,
                [OverlapDetail::SameWorktree {
                    worktree: "/w".into(),
                    files: colliding(&[("src/lib.rs", &["s1", "s3"])]),
                }]
                .as_slice(),
            )]
        );

        // When `s3` edits `src/main.rs` as well, `s2` joins the same overlap.
        let two_files = [
            apart[0].clone(),
            apart[1].clone(),
            Subject {
                files: &dirty,
                ..apart[2].clone()
            },
        ];
        let grown = overlaps(&two_files);
        assert_eq!(
            said(&grown),
            [(
                vec!["s1", "s2", "s3"],
                OverlapSeverity::High,
                [OverlapDetail::SameWorktree {
                    worktree: "/w".into(),
                    files: colliding(&[
                        ("src/lib.rs", &["s1", "s3"]),
                        ("src/main.rs", &["s2", "s3"]),
                    ]),
                }]
                .as_slice(),
            )]
        );
        // Named by the worktree, it keeps its id while sessions join it.
        assert_eq!(found[0].id, "6d717c7d6585");
        assert_eq!(grown[0].id, found[0].id);

        // Once `src/lib.rs` is committed, what `s1` and `s3` edited is settled.
        let committed = one_file.clone().map(|subject| Subject {
            dirty_files: Some(&main),
            ..subject
        });
        assert_eq!(overlaps(&committed), []);

        // From separate checkouts, one active pull request is a collision.
        let checkouts = [
            Subject {
                worktree: Some("/w2"),
                ..apart[0].clone()
            },
            apart[1].clone(),
        ];
        assert_eq!(
            said(&overlaps(&checkouts)),
            [(
                vec!["s1", "s2"],
                OverlapSeverity::High,
                [
                    OverlapDetail::SharedPullRequest { object: pr.id() },
                    OverlapDetail::SameBranch {
                        branch: "feat/widgets".into()
                    },
                ]
                .as_slice(),
            )]
        );

        // A pair is named by its two sessions, whichever was found first.
        let pair_id = |subjects: &[Subject<'_>]| overlaps(subjects)[0].id.clone();
        assert_eq!(pair_id(&checkouts), "dfac4b0938b1");
        let [first, second] = checkouts.clone();
        assert_eq!(pair_id(&[second, first]), "dfac4b0938b1");

        // A worktree's overlap and the pairs from another checkout each
        // have an id of their own.
        let both = [
            one_file[0].clone(),
            one_file[1].clone(),
            one_file[2].clone(),
            Subject {
                worktree: Some("/w2"),
                ..session("s4", "/t/4.jsonl")
            },
        ]
        .map(|subject| Subject {
            active_prs: vec![&pr],
            ..subject
        });
        let found = overlaps(&both);
        let ids: BTreeSet<&str> = found.iter().map(|overlap| overlap.id.as_str()).collect();
        assert_eq!((found.len(), ids.len()), (4, 4));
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
            Subject {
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
            Subject {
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
        let details = [OverlapDetail::CrossBranchFiles {
            shared: 3,
            files: vec![
                "src/db.rs".into(),
                "src/lock.rs".into(),
                "src/wal.rs".into(),
            ],
        }];
        let expected = [(
            vec!["s1", "s2"],
            OverlapSeverity::Medium,
            details.as_slice(),
        )];
        assert_eq!(said(&overlaps(&wrote)), expected);

        // Left uncommitted counts as much as written by the session.
        let left_dirty = [
            Subject {
                dirty_files: Some(&in_one),
                files: &none,
                ..wrote[0].clone()
            },
            Subject {
                dirty_files: Some(&in_two),
                files: &none,
                ..wrote[1].clone()
            },
        ];
        assert_eq!(said(&overlaps(&left_dirty)), expected);

        // The same names in two repositories are different files.
        let two_repositories = [
            wrote[0].clone(),
            Subject {
                repository: Some("acme/gadgets"),
                ..wrote[1].clone()
            },
        ];
        assert_eq!(overlaps(&two_repositories), []);

        // A file outside both worktrees is the same file by its full path.
        let outside = under("/tmp/shared");
        let both_outside = [
            Subject {
                files: &outside,
                ..wrote[0].clone()
            },
            Subject {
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
    }
}

//! Finds how sessions relate to each other.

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
pub struct Subject<'a> {
    pub id: &'a str,
    pub path: &'a Path,
    /// Header lineage markers; each is a session id or a session file path.
    pub parent: Option<&'a str>,
    pub continuation_of: Option<&'a str>,
    pub repository: Option<&'a str>,
    pub branch: Option<&'a str>,
    /// Objects linked at `Viewed` strength or more, sorted.
    pub objects: Vec<&'a ObjectKey>,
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

/// For each subject, the indexes of the subjects it relates to and why.
pub fn relate(subjects: &[Subject<'_>]) -> Vec<Vec<(usize, Vec<Reason>)>> {
    let mut related = vec![Vec::new(); subjects.len()];
    // The files that say what a session worked on.
    let files: Vec<BTreeSet<&String>> = subjects
        .iter()
        .map(|subject| {
            subject
                .files
                .iter()
                .filter(|path| {
                    let name = path.rsplit('/').next().unwrap_or_default().to_lowercase();
                    !HOUSEKEEPING.contains(&name.as_str())
                })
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

fn descends_from(child: &Subject<'_>, parent: &Subject<'_>) -> bool {
    [child.parent, child.continuation_of]
        .into_iter()
        .flatten()
        .any(|marker| marker == parent.id || Path::new(marker) == parent.path)
}

//! Plan files and the quest maps they hold: the steps of a project, which
//! are done, and what backs each tick.
//!
//! A plan is a Markdown file with a task list under `## Quest map`. The file
//! is the authority on the steps; nothing here writes to it. What a tick is
//! worth comes from elsewhere: the plan's own git history, the commits and
//! pull requests a step names, and GitHub's word on those.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::OsStr;
use std::fmt;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, SystemTime};

use regex::Regex;
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::artifact::{display_path, open_regular_nofollow};
use crate::engine::{ObjectDetail, ProjectPhase, ProjectView, SessionView, StateView};
use crate::github::{CiState, RecordKind, Resolution, ReviewDecision, State};
use crate::object::{KindHint, ObjectKey, ellipsize, hex};
use crate::refs;
use crate::run::{PrefixStatus, run, run_prefix};
use crate::think::{ProjectContext, ProjectMeta, build_project_view};
use crate::transcript::clip;
use crate::worktree;

/// Past this many bytes a file is not read as a plan.
const PLAN_BYTES: u64 = 512 * 1024;
/// Plan files read in one directory.
const DIR_PLANS: usize = 200;
/// Branches a plan's history is read down, through the merges that joined
/// them.
const BRANCHES: usize = 16;
/// More steps than this is a backlog, not a map.
const MAX_STEPS: usize = 60;
const GOAL_CHARS: usize = 400;
/// Bytes of a plan's history that are read, newest revision first.
const HISTORY_BYTES: usize = 8 << 20;
const GIT_LIMIT: Duration = Duration::from_secs(20);
const SHORT_OID: usize = 8;

/// Where a step stands, by its checkbox.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// `[x]`
    Done,
    /// `[/]`
    Now,
    /// `[ ]`
    Ahead,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub mark: Mark,
    /// Inline Markdown.
    pub text: String,
    pub done_when: Option<String>,
    pub checked_by: Option<String>,
    pub waits_on: Option<String>,
    /// Lines under the step that carry none of the labels above.
    pub notes: Vec<String>,
    /// Counted from one.
    pub line: u32,
}

/// Why the list under `## Quest map` is not a map.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MapError {
    /// Counted from one.
    pub line: u32,
    pub kind: MapErrorKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MapErrorKind {
    NoCheckbox,
    UnknownMark(char),
    EmptyStep,
    NestedStep,
    /// The line that already holds a step with the same text.
    Repeated(u32),
    NoSteps,
    TooManySteps,
    SecondMap,
}

impl fmt::Display for MapErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MapErrorKind::NoCheckbox => {
                write!(f, "a step needs a checkbox: `[x]`, `[/]` or `[ ]`")
            }
            MapErrorKind::UnknownMark(mark) => write!(
                f,
                "`[{mark}]` is not a mark; use `[x]` for done, `[/]` for now or `[ ]` for ahead"
            ),
            MapErrorKind::EmptyStep => write!(f, "the step has no text"),
            MapErrorKind::NestedStep => {
                write!(
                    f,
                    "a step cannot sit under another; move it to the top level"
                )
            }
            MapErrorKind::Repeated(line) => {
                write!(f, "line {line} already has a step with this text")
            }
            MapErrorKind::NoSteps => write!(f, "the quest map has no steps"),
            MapErrorKind::TooManySteps => {
                write!(f, "a quest map holds at most {MAX_STEPS} steps")
            }
            MapErrorKind::SecondMap => write!(f, "the file already has a quest map"),
        }
    }
}

/// The lines of `text` outside code fences, numbered from one.
fn unfenced(text: &str) -> Vec<(u32, &str)> {
    let mut fence: Option<(char, usize)> = None;
    let mut out = Vec::new();

    for (index, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        let run = trimmed.chars().next().and_then(|first| {
            let length = trimmed.chars().take_while(|c| *c == first).count();
            (matches!(first, '`' | '~') && length >= 3).then_some((first, length))
        });

        match (fence, run) {
            (None, Some(opened)) => fence = Some(opened),
            (Some((mark, length)), Some((found, run_length)))
                if found == mark && run_length >= length && trimmed.len() == run_length =>
            {
                fence = None;
            }
            (Some(_), _) => {}
            (None, None) => out.push((index as u32 + 1, line)),
        }
    }

    out
}

/// The level and text of an ATX heading.
fn heading(line: &str) -> Option<(usize, &str)> {
    let level = line.chars().take_while(|c| *c == '#').count();
    let rest = line.get(level..)?;

    ((1..=6).contains(&level) && rest.starts_with([' ', '\t'])).then(|| (level, rest.trim()))
}

/// What follows the bullet or number of a list item.
fn list_item(trimmed: &str) -> Option<&str> {
    let rest = match trimmed.strip_prefix(['-', '*', '+']) {
        Some(rest) => rest,
        None => {
            let digits = trimmed.bytes().take_while(u8::is_ascii_digit).count();

            if digits == 0 {
                return None;
            }

            trimmed[digits..].strip_prefix(['.', ')'])?
        }
    };

    (rest.is_empty() || rest.starts_with([' ', '\t'])).then(|| rest.trim())
}

/// The mark and text of an item that starts with a checkbox.
fn checkbox(item: &str) -> Option<(char, &str)> {
    let mut chars = item.strip_prefix('[')?.chars();
    let mark = chars.next()?;
    let rest = chars.as_str().strip_prefix(']')?;

    (rest.is_empty() || rest.starts_with([' ', '\t'])).then(|| (mark, rest.trim()))
}

/// The part of a step that a wrapped line continues.
#[derive(Clone, Copy)]
enum Slot {
    Text,
    DoneWhen,
    CheckedBy,
    WaitsOn,
    Note,
}

const LABELS: [(&str, Slot); 3] = [
    ("done when:", Slot::DoneWhen),
    ("checked by:", Slot::CheckedBy),
    ("waits on:", Slot::WaitsOn),
];

impl Step {
    fn add(&mut self, slot: Slot, text: &str) {
        let held = match slot {
            Slot::Text => &mut self.text,
            Slot::DoneWhen => self.done_when.get_or_insert_default(),
            Slot::CheckedBy => self.checked_by.get_or_insert_default(),
            Slot::WaitsOn => self.waits_on.get_or_insert_default(),
            Slot::Note => {
                if self.notes.is_empty() {
                    self.notes.push(String::new());
                }

                self.notes.last_mut().expect("a note was just pushed")
            }
        };

        if !held.is_empty() && !text.is_empty() {
            held.push(' ');
        }

        held.push_str(text);
    }
}

/// The steps under `## Quest map`; `None` when the file has no such heading.
pub fn parse(text: &str) -> Result<Option<Vec<Step>>, MapError> {
    let mut steps: Vec<Step> = Vec::new();
    let mut heading_line: Option<u32> = None;
    let mut inside = false;
    // The part an indented or unindented wrapped line belongs to; a blank
    // line ends it.
    let mut open: Option<Slot> = None;
    // Whether indented lines still belong to the last step.
    let mut attached = false;

    for (line, raw) in unfenced(text) {
        if let Some((level, title)) = heading(raw) {
            if level == 2 && title.eq_ignore_ascii_case("quest map") {
                if heading_line.is_some() {
                    return Err(MapError {
                        line,
                        kind: MapErrorKind::SecondMap,
                    });
                }

                heading_line = Some(line);
                inside = true;
            } else if level <= 2 {
                inside = false;
            }

            open = None;
            attached = false;
            continue;
        }

        if !inside {
            continue;
        }

        let trimmed = raw.trim();

        if trimmed.is_empty() {
            open = None;
            continue;
        }

        let nested = raw.starts_with('\t') || raw.starts_with("  ");

        match (list_item(trimmed), nested) {
            (Some(item), false) => {
                let fail = |kind| Err(MapError { line, kind });

                let Some((mark, text)) = checkbox(item) else {
                    return fail(MapErrorKind::NoCheckbox);
                };

                let mark = match mark {
                    'x' | 'X' => Mark::Done,
                    '/' => Mark::Now,
                    ' ' => Mark::Ahead,
                    other => return fail(MapErrorKind::UnknownMark(other)),
                };

                if text.is_empty() {
                    return fail(MapErrorKind::EmptyStep);
                }

                if steps.len() == MAX_STEPS {
                    return fail(MapErrorKind::TooManySteps);
                }

                steps.push(Step {
                    mark,
                    text: text.to_owned(),
                    done_when: None,
                    checked_by: None,
                    waits_on: None,
                    notes: Vec::new(),
                    line,
                });
                open = Some(Slot::Text);
                attached = true;
            }
            (Some(item), true) => {
                if checkbox(item).is_some() {
                    return Err(MapError {
                        line,
                        kind: MapErrorKind::NestedStep,
                    });
                }

                let Some(step) = steps.last_mut().filter(|_| attached) else {
                    continue;
                };

                let labelled = LABELS.iter().find_map(|(label, slot)| {
                    item.get(..label.len())
                        .filter(|head| head.eq_ignore_ascii_case(label))
                        .map(|_| (*slot, item[label.len()..].trim()))
                });
                let (slot, text) = labelled.unwrap_or((Slot::Note, item));

                if matches!(slot, Slot::Note) {
                    step.notes.push(String::new());
                }

                step.add(slot, text);
                open = Some(slot);
            }
            (None, _) => match (steps.last_mut().filter(|_| attached), open) {
                (Some(step), Some(slot)) => step.add(slot, trimmed),
                (Some(step), None) if nested => {
                    step.notes.push(trimmed.to_owned());
                    open = Some(Slot::Note);
                }
                // Prose around the list.
                _ => attached = false,
            },
        }
    }

    let Some(heading_line) = heading_line else {
        return Ok(None);
    };

    if steps.is_empty() {
        return Err(MapError {
            line: heading_line,
            kind: MapErrorKind::NoSteps,
        });
    }

    // Checked last, since a wrapped line can still change a step's text.
    let mut seen: HashMap<&str, u32> = HashMap::new();

    for step in &steps {
        if let Some(first) = seen.insert(&step.text, step.line) {
            return Err(MapError {
                line: step.line,
                kind: MapErrorKind::Repeated(first),
            });
        }
    }

    Ok(Some(steps))
}

/// What a plan file says.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Doc {
    title: Option<String>,
    /// The first paragraph under `## Goal`.
    goal: Option<String>,
    map: Result<Vec<Step>, MapError>,
}

impl Doc {
    /// `None` when the file has no quest map.
    fn read(text: &str) -> Option<Doc> {
        let map = match parse(text) {
            Ok(None) => return None,
            Ok(Some(steps)) => Ok(steps),
            Err(err) => Err(err),
        };
        let mut title = None;
        let mut goal = String::new();
        let mut in_goal = false;

        for (_, line) in unfenced(text) {
            if let Some((level, text)) = heading(line) {
                if level == 1 && title.is_none() && !text.is_empty() {
                    title = Some(text.to_owned());
                }

                in_goal = level == 2 && goal.is_empty() && text.eq_ignore_ascii_case("goal");
            } else if in_goal {
                match line.trim() {
                    "" if goal.is_empty() => {}
                    "" => in_goal = false,
                    text => {
                        if !goal.is_empty() {
                            goal.push(' ');
                        }

                        goal.push_str(text);
                    }
                }
            }
        }

        Some(Doc {
            title,
            goal: (!goal.is_empty()).then(|| clip(&goal, GOAL_CHARS)),
            map,
        })
    }

    /// A map that cannot be read may hold anything, so it is not finished.
    fn finished(&self) -> bool {
        self.map
            .as_ref()
            .is_ok_and(|steps| steps.iter().all(|step| step.mark == Mark::Done))
    }

    fn done(&self) -> usize {
        self.map.as_ref().map_or(0, |steps| {
            steps.iter().filter(|step| step.mark == Mark::Done).count()
        })
    }
}

static COMMIT_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"`([0-9a-f]{7,40})`").expect("static pattern"));

static THREAD_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|[\s(\[,;])(?:([A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+))?#([0-9]{1,9})\b")
        .expect("static pattern")
});

/// The commits and the pull requests or issues a step names.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Named {
    commits: Vec<String>,
    threads: Vec<ObjectKey>,
}

impl Named {
    fn of(step: &Step, repository: Option<&str>) -> Named {
        let mut named = Named::default();
        let mut thread = |key: ObjectKey| {
            if !named.threads.contains(&key) {
                named.threads.push(key);
            }
        };

        for text in std::iter::once(&step.text).chain(&step.notes) {
            for found in refs::find(text) {
                if matches!(found.key, ObjectKey::GitHub { .. })
                    && found.hint == Some(KindHint::PullRequest)
                {
                    thread(found.key);
                }
            }

            for name in THREAD_NAME.captures_iter(text) {
                let repo = name.get(1).map(|m| m.as_str()).or(repository);
                let number = name[2].parse().ok().filter(|number| *number > 0);

                if let (Some(repo), Some(number)) = (repo, number) {
                    thread(ObjectKey::GitHub {
                        repo: repo.to_lowercase(),
                        number,
                    });
                }
            }

            for name in COMMIT_NAME.captures_iter(text) {
                // Seven letters from a to f are more likely a word.
                if name[1].bytes().any(|b| b.is_ascii_digit()) {
                    named.commits.push(name[1].to_owned());
                }
            }
        }

        named
    }
}

/// Pairs each step of `newer` with the step of `older` it was, by position.
/// Steps with the same text are the same step; what is left is paired by the
/// words they share, so that a reworded step keeps its history.
fn pair(newer: &[Step], older: &[Step]) -> Vec<Option<usize>> {
    let by_text: HashMap<&str, usize> = older
        .iter()
        .enumerate()
        .map(|(index, step)| (step.text.as_str(), index))
        .collect();
    let mut pairs: Vec<Option<usize>> = newer
        .iter()
        .map(|step| by_text.get(step.text.as_str()).copied())
        .collect();
    let mut taken: HashSet<usize> = pairs.iter().flatten().copied().collect();
    let words = |step: &Step| -> HashSet<String> {
        step.text
            .split(|c: char| !c.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .map(str::to_lowercase)
            .collect()
    };
    let old_words: Vec<HashSet<String>> = older.iter().map(words).collect();

    for (index, step) in newer.iter().enumerate() {
        if pairs[index].is_some() {
            continue;
        }

        let new_words = words(step);
        let best = old_words
            .iter()
            .enumerate()
            .filter(|(old, _)| !taken.contains(old))
            .filter_map(|(old, held)| {
                let shared = held.intersection(&new_words).count();
                let least = held.len().min(new_words.len());

                (shared * 2 >= least && shared > 0)
                    .then(|| (shared, std::cmp::Reverse(old.abs_diff(index)), old))
            })
            .max();

        if let Some((_, _, old)) = best {
            taken.insert(old);
            pairs[index] = Some(old);
        }
    }

    pairs
}

/// One commit's change to a plan file, with the whole file before and after.
/// Before is as the commit's first parent has it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Revision {
    commit: String,
    parents: Vec<String>,
    /// The plan's path in this commit, as git printed it.
    path: String,
    before: String,
    after: String,
}

/// Reads what [`plan_log`] printed. The patches carry the whole file as
/// context, so each holds one hunk and both versions can be put back.
fn revisions(log: &str) -> Vec<Revision> {
    let mut out = Vec::new();

    for record in log.split('\0').skip(1) {
        let mut lines = record.lines();

        let mut names = lines.next().unwrap_or_default().split(' ');

        let Some(commit) = names.next().filter(|commit| !commit.is_empty()) else {
            continue;
        };

        let parents = names
            .filter(|parent| !parent.is_empty())
            .map(str::to_owned)
            .collect();

        let mut path = String::new();

        for line in lines.by_ref() {
            if let Some(name) = line.strip_prefix("+++ ") {
                path = name
                    .strip_prefix("b/")
                    .unwrap_or(name)
                    .trim_end()
                    .to_owned();
            }

            if line.starts_with("@@ ") {
                break;
            }
        }

        let (mut before, mut after) = (String::new(), String::new());

        for line in lines {
            let (mark, text) = match line.chars().next() {
                Some(mark @ (' ' | '-' | '+')) => (mark, &line[1..]),
                // `\ No newline at end of file`
                Some(_) => continue,
                // `diff.suppressBlankEmpty` prints a blank line without its
                // mark.
                None => (' ', ""),
            };

            if mark != '+' {
                before.push_str(text);
                before.push('\n');
            }

            if mark != '-' {
                after.push_str(text);
                after.push('\n');
            }
        }

        // A commit that only renamed the file has no hunk.
        if before.is_empty() && after.is_empty() {
            continue;
        }

        out.push(Revision {
            commit: commit.to_owned(),
            parents,
            path,
            before,
            after,
        });
    }

    out
}

/// For each text in `wanted`, a done step of the newest revision, the
/// position of the revision that ticked it and the step's text there. `None`
/// when that cannot be told: the history read does not reach back that far,
/// or the map could not be read at the time of the tick.
fn ticked_at(history: &[Revision], wanted: &[&str]) -> Vec<Option<(usize, String)>> {
    let mut found = vec![None; wanted.len()];

    let Some(Ok(Some(mut current))) = history.first().map(|revision| parse(&revision.after)) else {
        return found;
    };

    // Where each step still being traced sits in `current`.
    let mut traced: Vec<Option<usize>> = wanted
        .iter()
        .map(|text| current.iter().position(|step| step.text == *text))
        .collect();
    // Whether an unreadable map lies between `current` and the next one.
    let mut gap = false;

    for (at, revision) in history.iter().enumerate() {
        let Ok(older) = parse(&revision.before) else {
            gap = true;
            continue;
        };

        let older = older.unwrap_or_default();
        let pairs = pair(&current, &older);

        for (place, found) in traced.iter_mut().zip(&mut found) {
            let Some(held) = *place else { continue };
            *place = pairs[held].filter(|old| older[*old].mark == Mark::Done);

            if place.is_none() && !gap {
                *found = Some((at, current[held].text.clone()));
            }
        }

        if traced.iter().all(Option::is_none) {
            break;
        }

        gap = false;
        current = older;
    }

    found
}

/// A tick traced to the commit that made it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Tick {
    commit: String,
    /// The commit changed files other than the plan.
    with_work: bool,
}

/// What git says of one done step.
#[derive(Clone, Debug, PartialEq, Eq)]
enum GitWord {
    Ticked(Tick),
    /// The tick is in the file and not in the branch.
    Uncommitted,
    /// Each commit the step names, and whether the branch holds it: `None`
    /// when git failed.
    Commits(Vec<(String, Option<bool>)>),
    /// The plan is outside a repository, or its repository has no commits.
    NoHistory,
    /// Git failed, or the commit that ticked the step cannot be told.
    Untraced,
}

/// Where a directory of plans sits in git.
#[derive(Clone, Debug)]
struct Place {
    root: PathBuf,
    /// Shared by every working tree of one clone.
    common: PathBuf,
    head: String,
    repository: Option<String>,
}

/// What a git command came to.
enum GitReply {
    /// It succeeded, and printed this.
    Said(String),
    /// Exit 1, which is how `merge-base --is-ancestor` and `rev-parse
    /// --quiet` say no.
    No,
    /// It stopped with another error.
    Refused,
    /// It did not start, or was killed.
    Silent,
}

async fn git_says(git: &Path, root: &Path, args: &[&str]) -> GitReply {
    let mut command: Vec<&OsStr> = vec![OsStr::new("-C"), root.as_os_str()];
    command.extend(args.iter().map(OsStr::new));

    match run(git, &command, None, None, GIT_LIMIT).await {
        Ok(output) => match output.code {
            Some(0) => GitReply::Said(output.stdout),
            Some(1) => GitReply::No,
            Some(_) => GitReply::Refused,
            None => GitReply::Silent,
        },
        Err(_) => GitReply::Silent,
    }
}

/// What git says of a directory.
#[derive(Clone)]
enum Located {
    Inside(Place),
    /// It is in no repository, or in one without commits.
    Outside,
    Unknown,
}

async fn locate(git: &Path, cache: &mut worktree::Cache, dir: &Path) -> Located {
    let args = [
        "rev-parse",
        "--path-format=absolute",
        "--show-toplevel",
        "--git-common-dir",
        "HEAD",
    ];
    let said = match git_says(git, dir, &args).await {
        GitReply::Said(said) => said,
        GitReply::No | GitReply::Refused => return Located::Outside,
        GitReply::Silent => return Located::Unknown,
    };
    let mut lines = said.lines();

    let (Some(root), Some(common), Some(head)) = (lines.next(), lines.next(), lines.next()) else {
        return Located::Unknown;
    };

    let repository = cache
        .probe(git, root, false)
        .await
        .and_then(|found| found.repository);

    Located::Inside(Place {
        root: PathBuf::from(root),
        common: PathBuf::from(common),
        head: head.to_owned(),
        repository,
    })
}

/// Every commit on the first-parent line of `from` that changed the plan at
/// `rel`, newest first, with the whole file as context. `None` when git
/// failed.
///
/// Without `--first-parent` git leaves merges out and mixes the lines they
/// join, so one revision would not be the one before the next.
async fn plan_log(git: &Path, root: &Path, from: &str, rel: &str) -> Option<Vec<Revision>> {
    let args = [
        OsStr::new("-C"),
        root.as_os_str(),
        OsStr::new("--no-optional-locks"),
        OsStr::new("-c"),
        OsStr::new("core.quotePath=false"),
        OsStr::new("log"),
        OsStr::new("--follow"),
        OsStr::new("--first-parent"),
        OsStr::new("--diff-merges=first-parent"),
        OsStr::new("--no-color"),
        OsStr::new("--no-show-signature"),
        OsStr::new("--no-ext-diff"),
        OsStr::new("--no-textconv"),
        OsStr::new("--src-prefix=a/"),
        OsStr::new("--dst-prefix=b/"),
        OsStr::new("--unified=1000000"),
        OsStr::new("--format=%x00%H %P"),
        OsStr::new("--patch"),
        OsStr::new(from),
        OsStr::new("--"),
        OsStr::new(rel),
    ];
    let said = run_prefix(git, &args, None, None, GIT_LIMIT, HISTORY_BYTES)
        .await
        .ok()?;

    match said.end {
        PrefixStatus::Exited { success } => success.then(|| revisions(&said.stdout)),
        PrefixStatus::Cut => {
            // The last record is cut short, so neither version in it is whole.
            let whole = said.stdout.rfind('\0').unwrap_or(0);
            Some(revisions(&said.stdout[..whole]))
        }
    }
}

/// The committed steps of a plan and the commits that ticked them.
#[derive(Clone, Debug, PartialEq, Eq)]
struct History {
    /// The last commit that changed the plan.
    touched: String,
    /// `None` when the committed map cannot be read. A done step without a
    /// tick has one that cannot be told.
    steps: Option<Vec<(Step, Option<Tick>)>>,
}

/// Whether `revision` changed files other than the plan; `None` when git
/// failed. A merge changed what it brought to its first parent.
async fn with_work(git: &Path, root: &Path, revision: &Revision) -> Option<bool> {
    let mut args = vec![
        "diff-tree",
        "--no-commit-id",
        "--name-only",
        "--find-renames",
        "-r",
        "-z",
    ];

    match revision.parents.first() {
        Some(parent) => args.push(parent),
        None => args.push("--root"),
    }

    args.push(&revision.commit);

    match git_says(git, root, &args).await {
        GitReply::Said(changed) => Some(
            changed
                .split('\0')
                .any(|name| !name.is_empty() && name != revision.path),
        ),
        GitReply::No | GitReply::Refused | GitReply::Silent => None,
    }
}

/// Finds the commit that ticked each done step of the plan at `rel`, as
/// `touched` has it. `None` when git failed, so that it is asked again.
///
/// A tick that a merge brought in belongs to the commit that made it, so the
/// branch that was merged is read too.
async fn trace(git: &Path, root: &Path, rel: &str, touched: &str) -> Option<History> {
    /// Steps, by position in the newest map, to trace down one branch.
    struct Branch {
        from: String,
        path: String,
        wanted: Vec<(usize, String)>,
    }

    let mut log = plan_log(git, root, touched, rel).await?;

    let Some(Ok(newest)) = log.first().map(|revision| parse(&revision.after)) else {
        return Some(History {
            touched: touched.to_owned(),
            steps: None,
        });
    };

    let mut steps: Vec<(Step, Option<Tick>)> = newest
        .unwrap_or_default()
        .into_iter()
        .map(|step| (step, None))
        .collect();
    let mut branch = Branch {
        from: touched.to_owned(),
        path: rel.to_owned(),
        wanted: steps
            .iter()
            .enumerate()
            .filter(|(_, (step, _))| step.mark == Mark::Done)
            .map(|(index, (step, _))| (index, step.text.clone()))
            .collect(),
    };
    let mut branches: Vec<Branch> = Vec::new();

    for read in 1..=BRANCHES {
        let history = std::mem::take(&mut log);
        let texts: Vec<&str> = branch
            .wanted
            .iter()
            .map(|(_, text)| text.as_str())
            .collect();
        let mut by_revision: BTreeMap<usize, Vec<(usize, String)>> = BTreeMap::new();

        for ((index, _), found) in branch.wanted.iter().zip(ticked_at(&history, &texts)) {
            if let Some((at, text)) = found {
                by_revision.entry(at).or_default().push((*index, text));
            }
        }

        for (at, mut ticked) in by_revision {
            let revision = &history[at];

            for parent in revision.parents.iter().skip(1) {
                let object = format!("{parent}:{}", revision.path);
                let theirs = match git_says(git, root, &["cat-file", "blob", &object]).await {
                    GitReply::Said(text) => parse(&text),
                    GitReply::No | GitReply::Refused | GitReply::Silent => {
                        let args = ["rev-parse", "--verify", "--quiet", &object];

                        match git_says(git, root, &args).await {
                            // That branch has no such file.
                            GitReply::No => continue,
                            GitReply::Said(_) | GitReply::Refused | GitReply::Silent => {
                                return None;
                            }
                        }
                    }
                };

                let (Ok(Some(merged)), Ok(theirs)) = (parse(&revision.after), theirs) else {
                    // The tick may be on that branch, where it cannot be read.
                    ticked.clear();
                    break;
                };

                let theirs = theirs.unwrap_or_default();
                let pairs = pair(&merged, &theirs);
                let mut wanted = Vec::new();
                ticked.retain(|(index, text)| {
                    let was = merged
                        .iter()
                        .position(|step| step.text == *text)
                        .and_then(|place| pairs[place])
                        .map(|old| &theirs[old])
                        .filter(|step| step.mark == Mark::Done);

                    if let Some(step) = was {
                        wanted.push((*index, step.text.clone()));
                    }

                    was.is_none()
                });

                if !wanted.is_empty() {
                    branches.push(Branch {
                        from: parent.clone(),
                        path: revision.path.clone(),
                        wanted,
                    });
                }
            }

            if ticked.is_empty() {
                continue;
            }

            let tick = Tick {
                commit: revision.commit.clone(),
                with_work: with_work(git, root, revision).await?,
            };

            for (index, _) in ticked {
                steps[index].1 = Some(tick.clone());
            }
        }

        let Some(next) = branches.pop().filter(|_| read < BRANCHES) else {
            break;
        };

        log = plan_log(git, root, &next.from, &next.path).await?;
        branch = next;
    }

    Some(History {
        touched: touched.to_owned(),
        steps: Some(steps),
    })
}

/// A plan file as last read, by when and how long it was.
#[derive(Clone)]
struct Reading {
    modified: SystemTime,
    size: u64,
    doc: Option<Arc<Doc>>,
}

/// What git last said of a plan, and what that rests on.
#[derive(Clone)]
struct Consulted {
    head: String,
    doc: Arc<Doc>,
    history: Option<Arc<History>>,
    words: Vec<Option<GitWord>>,
    /// Whether git answered everything it was asked. If not, it is asked
    /// again at the next refresh.
    settled: bool,
}

/// A plan file with a quest map.
struct Plan {
    id: String,
    path: PathBuf,
    root: Option<PathBuf>,
    repository: Option<String>,
    modified: SystemTime,
    doc: Arc<Doc>,
    /// By step: what it names.
    named: Vec<Named>,
    /// By step: what git says of it, when it is done.
    words: Vec<Option<GitWord>>,
    /// Live sessions whose edit tools wrote the file.
    writers: BTreeSet<String>,
}

impl Plan {
    fn steps(&self) -> &[Step] {
        self.doc.map.as_deref().unwrap_or_default()
    }

    fn title(&self) -> String {
        match &self.doc.title {
            Some(title) => clip(title, 90),
            None => self
                .path
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_default(),
        }
    }
}

/// The files to remember and to forget, so that a plan is still found when
/// no session is open in its repository.
#[derive(Debug, Default)]
pub struct Changes {
    pub remember: Vec<PathBuf>,
    pub forget: Vec<PathBuf>,
}

/// Every plan Switchboard knows of.
#[derive(Default)]
pub struct Shelf {
    /// Plans kept outside every repository.
    dir: PathBuf,
    home: PathBuf,
    remembered: BTreeSet<PathBuf>,
    readings: HashMap<PathBuf, Reading>,
    /// By directory: where git last said it is.
    places: HashMap<PathBuf, Located>,
    consulted: HashMap<PathBuf, Consulted>,
    plans: Vec<Plan>,
}

/// The Markdown files directly in `dir`, by name.
fn markdown_in(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };

    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension() == Some(OsStr::new("md")))
        .collect();
    files.sort();
    files.truncate(DIR_PLANS);
    files
}

fn read_plan(path: &Path, held: Option<&Reading>) -> Option<Reading> {
    let meta = fs::symlink_metadata(path).ok()?;

    if !meta.file_type().is_file() {
        return None;
    }

    let modified = meta.modified().ok()?;
    let size = meta.len();

    if let Some(held) = held.filter(|held| held.modified == modified && held.size == size) {
        return Some(held.clone());
    }

    let doc = (size <= PLAN_BYTES)
        .then(|| {
            let mut bytes = Vec::new();
            open_regular_nofollow(path)
                .ok()?
                .take(PLAN_BYTES)
                .read_to_end(&mut bytes)
                .ok()?;

            Doc::read(&String::from_utf8_lossy(&bytes)).map(Arc::new)
        })
        .flatten();

    Some(Reading {
        modified,
        size,
        doc,
    })
}

/// Whether a session's written file may be a plan: resolving every file a
/// session wrote would touch the disk for thousands.
fn may_be_plan(path: &Path, dir: &Path) -> bool {
    path.extension() == Some(OsStr::new("md"))
        && (path.starts_with(dir)
            || path.parent().and_then(Path::file_name) == Some(OsStr::new("plans")))
}

impl Shelf {
    pub fn new(dir: PathBuf, home: PathBuf, remembered: BTreeSet<PathBuf>) -> Shelf {
        Shelf {
            dir,
            home,
            remembered,
            ..Shelf::default()
        }
    }

    /// Finds the plans in the `plans/` directory of each working tree in
    /// `roots`, in the private directory, and at every remembered path, and
    /// asks git what backs their ticks. `written` holds, by session, the
    /// files its edit tools wrote.
    pub async fn refresh(
        &mut self,
        git: &Path,
        cache: &mut worktree::Cache,
        roots: BTreeSet<PathBuf>,
        written: Vec<(String, Vec<PathBuf>)>,
    ) -> Changes {
        let dir = self.dir.clone();
        let remembered = self.remembered.clone();
        let held = std::mem::take(&mut self.readings);
        let scanned = tokio::task::spawn_blocking(move || {
            let mut paths: BTreeSet<PathBuf> = roots
                .iter()
                .map(|root| root.join("plans"))
                .chain([dir.clone()])
                .flat_map(|dir| markdown_in(&dir))
                .chain(remembered)
                .filter_map(|path| fs::canonicalize(path).ok())
                .collect();
            let mut readings = HashMap::new();
            paths.retain(|path| match read_plan(path, held.get(path)) {
                Some(reading) => {
                    let is_plan = reading.doc.is_some();
                    readings.insert(path.clone(), reading);
                    is_plan
                }
                None => false,
            });
            let mut writers: HashMap<PathBuf, BTreeSet<String>> = HashMap::new();

            for (session, files) in written {
                for file in files.iter().filter(|file| may_be_plan(file, &dir)) {
                    if let Ok(path) = fs::canonicalize(file)
                        && paths.contains(&path)
                    {
                        writers.entry(path).or_default().insert(session.clone());
                    }
                }
            }

            (readings, paths, writers)
        })
        .await;

        let Ok((readings, paths, mut writers)) = scanned else {
            return Changes::default();
        };

        let mut places: HashMap<PathBuf, Located> = HashMap::new();
        let mut copies: BTreeMap<String, Vec<(Plan, Located)>> = BTreeMap::new();

        for path in paths {
            let (Some(reading), Some(parent)) = (readings.get(&path), path.parent()) else {
                continue;
            };

            let Some(doc) = reading.doc.clone() else {
                continue;
            };

            if !places.contains_key(parent) {
                let located = match locate(git, cache, parent).await {
                    // A plan keeps its identity while git does not answer.
                    Located::Unknown => self.places.remove(parent).unwrap_or(Located::Unknown),
                    located => located,
                };
                places.insert(parent.to_owned(), located);
            }

            let located = match &places[parent] {
                Located::Inside(place) if !path.starts_with(&place.root) => Located::Outside,
                located => located.clone(),
            };
            let place = match &located {
                Located::Inside(place) => Some(place),
                Located::Outside | Located::Unknown => None,
            };
            let identity = match place {
                Some(place) => {
                    let rel = path.strip_prefix(&place.root).unwrap_or(&path);
                    let base = match &place.repository {
                        Some(repository) => repository.clone(),
                        None => place.common.display().to_string(),
                    };

                    format!("{base}\0{}", rel.display())
                }
                None => path.display().to_string(),
            };
            let id = format!("plan-{}", hex(&Sha256::digest(identity.as_bytes())[..6]));
            let repository = place.and_then(|place| place.repository.clone());
            let named = doc
                .map
                .iter()
                .flatten()
                .map(|step| Named::of(step, repository.as_deref()))
                .collect();
            let plan = Plan {
                id: id.clone(),
                root: place.map(|place| place.root.clone()),
                repository,
                modified: reading.modified,
                doc,
                named,
                words: Vec::new(),
                writers: writers.remove(&path).unwrap_or_default(),
                path,
            };
            copies.entry(id).or_default().push((plan, located));
        }

        self.readings = readings;
        self.places = places;
        let mut plans = Vec::new();
        let mut consulted = HashMap::new();

        for (_, held) in copies {
            // Several working trees hold a copy of one plan. The one a live
            // session writes to is current; else the one furthest along.
            let best = held.into_iter().max_by(|(a, _), (b, _)| {
                (!a.writers.is_empty(), a.doc.done(), a.modified, &b.path).cmp(&(
                    !b.writers.is_empty(),
                    b.doc.done(),
                    b.modified,
                    &a.path,
                ))
            });

            let Some((mut plan, located)) = best else {
                continue;
            };

            let every_tick = |word: GitWord| -> Vec<Option<GitWord>> {
                plan.steps()
                    .iter()
                    .map(|step| (step.mark == Mark::Done).then(|| word.clone()))
                    .collect()
            };
            let words = match &located {
                Located::Inside(place) => {
                    let held = self.consulted.remove(&plan.path);
                    let answer = consult(git, place, &plan, held).await;
                    let words = answer.words.clone();
                    consulted.insert(plan.path.clone(), answer);
                    words
                }
                Located::Outside => every_tick(GitWord::NoHistory),
                Located::Unknown => every_tick(GitWord::Untraced),
            };
            plan.words = words;
            plans.push(plan);
        }

        self.consulted = consulted;
        let keep: BTreeSet<PathBuf> = plans
            .iter()
            .filter(|plan| !plan.doc.finished())
            .map(|plan| plan.path.clone())
            .collect();
        let changes = Changes {
            remember: keep.difference(&self.remembered).cloned().collect(),
            forget: self.remembered.difference(&keep).cloned().collect(),
        };
        self.remembered = keep;
        self.plans = plans;
        changes
    }

    /// The pull requests and issues the plans name, which GitHub is asked
    /// about.
    pub fn threads(&self) -> impl Iterator<Item = &ObjectKey> {
        self.plans
            .iter()
            .flat_map(|plan| &plan.named)
            .flat_map(|named| &named.threads)
    }

    /// Gives each project the quest map of its plan. A project belongs to a
    /// plan when one of its sessions wrote the file, or a step names one of
    /// its pull requests; projects that belong to one plan become one. An
    /// unfinished plan that no project belongs to is listed by itself, and a
    /// project with pull requests and no plan gets a map from their state.
    pub fn anchor<'a>(
        &self,
        projects: Vec<ProjectView>,
        sessions: &HashMap<&str, &SessionView>,
        ctx: &ProjectContext<'_>,
        resolved: impl Fn(&ObjectKey) -> Option<&'a Resolution>,
    ) -> Vec<ProjectView> {
        let mut out: Vec<Option<ProjectView>> = projects.into_iter().map(Some).collect();
        let mut plans: Vec<(&Plan, HashSet<String>)> = self
            .plans
            .iter()
            .map(|plan| {
                let threads = plan.named.iter().flat_map(|named| &named.threads);
                (plan, threads.map(ObjectKey::id).collect())
            })
            .collect();
        // The plan with the best claim chooses first.
        plans.sort_by(|(a, a_prs), (b, b_prs)| {
            let rank = |plan: &Plan, prs: &HashSet<String>| {
                (
                    plan.doc.finished(),
                    std::cmp::Reverse(plan.writers.len() + prs.len()),
                    std::cmp::Reverse(plan.modified),
                )
            };

            rank(a, a_prs)
                .cmp(&rank(b, b_prs))
                .then_with(|| a.id.cmp(&b.id))
        });

        for (plan, prs) in plans {
            let mut members: Vec<usize> = out
                .iter()
                .enumerate()
                .filter(|(_, slot)| {
                    slot.as_ref().is_some_and(|project| {
                        project.quest_map.is_none()
                            && (project.sessions.iter().any(|id| plan.writers.contains(id))
                                || project.prs.iter().any(|id| prs.contains(id)))
                    })
                })
                .map(|(index, _)| index)
                .collect();
            let is_durable = |index: &usize| out[*index].as_ref().is_some_and(|p| p.durable);

            // The user made a durable project: it keeps its name and members.
            if let Some(durable) = members.iter().copied().find(is_durable) {
                members = vec![durable];
            }

            let taken: Vec<ProjectView> = members
                .iter()
                .filter_map(|index| out[*index].take())
                .collect();

            if taken.is_empty() && plan.doc.finished() {
                continue;
            }

            let mut project = plan.gather(taken, sessions, ctx);
            project.quest_map = Some(plan.view(&self.home, &resolved));

            match members.first() {
                Some(first) => out[*first] = Some(project),
                None => out.push(Some(project)),
            }
        }

        let mut out: Vec<ProjectView> = out.into_iter().flatten().collect();

        for project in &mut out {
            if project.quest_map.is_none() {
                project.quest_map = facts(project, ctx.details);
            }
        }

        out
    }
}

/// Asks git what backs the ticks of `plan`, reusing `held` where nothing it
/// rests on has changed.
async fn consult(git: &Path, place: &Place, plan: &Plan, held: Option<Consulted>) -> Consulted {
    if let Some(held) = &held
        && held.settled
        && held.head == place.head
        && Arc::ptr_eq(&held.doc, &plan.doc)
    {
        return held.clone();
    }

    let mut settled = true;

    let rel = plan
        .path
        .strip_prefix(&place.root)
        .ok()
        .and_then(Path::to_str);
    // `None` when git failed, and `Some(None)` when the plan is not committed.
    let history: Option<Option<Arc<History>>> = match rel {
        Some(rel) => {
            let args = ["log", "-1", "--first-parent", "--format=%H", "--", rel];

            match git_says(git, &place.root, &args).await {
                GitReply::Said(said) if said.trim().is_empty() => Some(None),
                GitReply::Said(said) => {
                    let touched = said.trim();
                    let kept = held
                        .and_then(|held| held.history)
                        .filter(|history| history.touched == touched);

                    match kept {
                        Some(history) => Some(Some(history)),
                        None => trace(git, &place.root, rel, touched)
                            .await
                            .map(|history| Some(Arc::new(history))),
                    }
                }
                GitReply::No | GitReply::Refused | GitReply::Silent => None,
            }
        }
        // The path is not UTF-8.
        None => None,
    };
    settled &= history.is_some();
    let committed: Vec<Step> = history
        .iter()
        .flatten()
        .filter_map(|history| history.steps.as_ref())
        .flatten()
        .map(|(step, _)| step.clone())
        .collect();
    let pairs = pair(plan.steps(), &committed);
    let mut words = Vec::with_capacity(plan.steps().len());

    for ((step, named), paired) in plan.steps().iter().zip(&plan.named).zip(pairs) {
        if step.mark != Mark::Done {
            words.push(None);
            continue;
        }

        if !named.commits.is_empty() {
            let mut held = Vec::with_capacity(named.commits.len());

            for commit in &named.commits {
                let on_branch = holds(git, &place.root, commit).await;
                settled &= on_branch.is_some();
                held.push((commit.clone(), on_branch));
            }

            words.push(Some(GitWord::Commits(held)));
            continue;
        }

        let word = match &history {
            None => GitWord::Untraced,
            Some(None) => GitWord::Uncommitted,
            Some(Some(history)) => match &history.steps {
                None => GitWord::Untraced,
                Some(steps) => match paired.map(|index| &steps[index]) {
                    Some((step, tick)) if step.mark == Mark::Done => {
                        tick.clone().map_or(GitWord::Untraced, GitWord::Ticked)
                    }
                    _ => GitWord::Uncommitted,
                },
            },
        };
        words.push(Some(word));
    }

    Consulted {
        head: place.head.clone(),
        doc: Arc::clone(&plan.doc),
        history: history.flatten(),
        words,
        settled,
    }
}

/// Whether the branch at `root` holds the commit that `name` starts; `None`
/// when git failed, or the name fits several commits.
async fn holds(git: &Path, root: &Path, name: &str) -> Option<bool> {
    let object = format!("{name}^{{commit}}");

    match git_says(git, root, &["rev-parse", "--verify", "--quiet", &object]).await {
        GitReply::Said(_) => {}
        GitReply::No => return Some(false),
        GitReply::Refused | GitReply::Silent => return None,
    }

    match git_says(git, root, &["merge-base", "--is-ancestor", name, "HEAD"]).await {
        GitReply::Said(_) => Some(true),
        GitReply::No => Some(false),
        GitReply::Refused | GitReply::Silent => None,
    }
}

/// How far a tick is backed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum BackingLabel {
    /// The step is ticked, and nothing more is known.
    Marked,
    /// The work is in the branch's history, or its pull request merged.
    Landed,
    /// The step names a commit the branch does not hold.
    Broken,
    /// Git or GitHub has not answered.
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Backing {
    pub label: BackingLabel,
    /// What the label rests on, as a sentence.
    pub why: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

impl Backing {
    fn of(label: BackingLabel, why: impl Into<String>) -> Backing {
        Backing {
            label,
            why: why.into(),
            url: None,
        }
    }

    /// What a done step rests on. A commit or pull request it names decides,
    /// and the weakest of several does; an issue proves nothing.
    fn weigh<'a>(
        named: &Named,
        word: &GitWord,
        repository: Option<&str>,
        resolved: &impl Fn(&ObjectKey) -> Option<&'a Resolution>,
    ) -> Backing {
        let mut proofs: Vec<Backing> = Vec::new();

        if let GitWord::Commits(commits) = word {
            for (commit, held) in commits {
                proofs.push(match held {
                    Some(true) => {
                        Backing::of(BackingLabel::Landed, format!("{commit} is in this branch"))
                    }
                    Some(false) => Backing::of(
                        BackingLabel::Broken,
                        format!("{commit} is not in this branch"),
                    ),
                    None => Backing::of(
                        BackingLabel::Unknown,
                        format!("Git could not say whether {commit} is in this branch"),
                    ),
                });
            }
        } else if !named.commits.is_empty() {
            proofs.push(Backing::of(
                BackingLabel::Unknown,
                format!(
                    "{} cannot be checked: this plan is outside a repository",
                    named.commits.join(", ")
                ),
            ));
        }

        for key in &named.threads {
            let ObjectKey::GitHub { repo, number } = key else {
                continue;
            };

            let name = if repository == Some(repo.as_str()) {
                format!("#{number}")
            } else {
                format!("{repo}#{number}")
            };
            let mut proof = match resolved(key) {
                Some(Resolution::Resolved(record)) if record.kind != RecordKind::PullRequest => {
                    continue;
                }
                Some(Resolution::Resolved(record)) => match record.state {
                    Some(State::Merged) => {
                        Backing::of(BackingLabel::Landed, format!("{name} merged"))
                    }
                    Some(State::Closed) => Backing::of(
                        BackingLabel::Broken,
                        format!("{name} was closed without merging"),
                    ),
                    Some(State::Open | State::Draft) | None => {
                        Backing::of(BackingLabel::Marked, format!("{name} has not merged"))
                    }
                },
                Some(Resolution::Unresolved { .. }) | None => Backing::of(
                    BackingLabel::Unknown,
                    format!("GitHub has not said whether {name} merged"),
                ),
            };
            proof.url = key.url_with_hint(Some(KindHint::PullRequest));
            proofs.push(proof);
        }

        let weakest = proofs.into_iter().min_by_key(|proof| match proof.label {
            BackingLabel::Broken => 0,
            BackingLabel::Unknown => 1,
            BackingLabel::Marked => 2,
            BackingLabel::Landed => 3,
        });

        if let Some(weakest) = weakest {
            return weakest;
        }

        match word {
            GitWord::Ticked(tick) => {
                let commit = &tick.commit[..tick.commit.len().min(SHORT_OID)];

                if tick.with_work {
                    Backing::of(BackingLabel::Landed, format!("Finished in {commit}"))
                } else {
                    Backing::of(
                        BackingLabel::Marked,
                        format!("Ticked in {commit}, which changed only this plan"),
                    )
                }
            }
            GitWord::Uncommitted => {
                Backing::of(BackingLabel::Marked, "Ticked, and not committed yet")
            }
            GitWord::NoHistory => Backing::of(
                BackingLabel::Marked,
                "This plan has no git history, so only a pull request can back it",
            ),
            GitWord::Commits(_) | GitWord::Untraced => Backing::of(
                BackingLabel::Unknown,
                "Git could not trace the commit that ticked this step",
            ),
        }
    }
}

/// Where a step stands on the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum StepState {
    Done,
    Now,
    Ahead,
    /// GitHub reports nothing to tell by.
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StepView {
    pub state: StepState,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backing: Option<Backing>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub done_when: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checked_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waits_on: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(
    tag = "source",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum QuestMapView {
    Plan {
        path: String,
        display_path: String,
        /// The working tree that holds the plan.
        #[serde(skip_serializing_if = "Option::is_none")]
        root: Option<String>,
        steps: Vec<StepView>,
    },
    /// The plan's list is not a map.
    Unreadable {
        path: String,
        display_path: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        root: Option<String>,
        line: u32,
        why: String,
    },
    /// There is no plan; the steps are read off the pull requests.
    PullRequests { steps: Vec<StepView> },
}

impl Plan {
    fn view<'a>(
        &self,
        home: &Path,
        resolved: &impl Fn(&ObjectKey) -> Option<&'a Resolution>,
    ) -> QuestMapView {
        let path = self.path.display().to_string();
        let display_path = display_path(&self.path, home);
        let root = self.root.as_ref().map(|root| root.display().to_string());
        let steps = match &self.doc.map {
            Ok(steps) => steps,
            Err(err) => {
                return QuestMapView::Unreadable {
                    path,
                    display_path,
                    root,
                    line: err.line,
                    why: err.kind.to_string(),
                };
            }
        };
        let steps = steps
            .iter()
            .zip(&self.named)
            .zip(&self.words)
            .map(|((step, named), word)| StepView {
                state: match step.mark {
                    Mark::Done => StepState::Done,
                    Mark::Now => StepState::Now,
                    Mark::Ahead => StepState::Ahead,
                },
                text: step.text.clone(),
                backing: word
                    .as_ref()
                    .map(|word| Backing::weigh(named, word, self.repository.as_deref(), resolved)),
                done_when: step.done_when.clone(),
                checked_by: step.checked_by.clone(),
                waits_on: step.waits_on.clone(),
                notes: step.notes.clone(),
            })
            .collect();

        QuestMapView::Plan {
            path,
            display_path,
            root,
            steps,
        }
    }

    /// The one project of this plan, made of the projects that belong to it.
    fn gather(
        &self,
        mut members: Vec<ProjectView>,
        sessions: &HashMap<&str, &SessionView>,
        ctx: &ProjectContext<'_>,
    ) -> ProjectView {
        let mut project = if members.len() == 1 {
            let mut only = members.remove(0);

            if only.summary.is_none() {
                only.summary.clone_from(&self.doc.goal);
            }

            only
        } else {
            let views: Vec<&SessionView> = members
                .iter()
                .flat_map(|member| &member.sessions)
                .filter_map(|id| sessions.get(id.as_str()).copied())
                .collect();
            let prs: Vec<&ObjectDetail> = members
                .iter()
                .flat_map(|member| &member.prs)
                .filter_map(|id| ctx.details.get(id))
                .collect();

            build_project_view(
                ProjectMeta {
                    id: self.id.clone(),
                    name: self.title(),
                    // Each member's summary covers only its own part.
                    summary: self
                        .doc
                        .goal
                        .clone()
                        .or_else(|| members.iter().find_map(|member| member.summary.clone())),
                    hue: members.iter().find_map(|member| member.hue.clone()),
                    durable: false,
                    inferred: members.iter().any(|member| member.inferred),
                    status_hint: None,
                    llm_next_step: None,
                    created_at: None,
                    updated_at: None,
                },
                &views,
                &prs,
                ctx,
            )
        };

        if !project.durable {
            project.id.clone_from(&self.id);
            project.name = self.title();
        }

        if let Some(repository) = &self.repository
            && !project.repositories.contains(repository)
        {
            project.repositories.push(repository.clone());
            project.repositories.sort();
        }

        let unattended = project.sessions.is_empty() && project.prs.is_empty();

        // Finished sessions do not finish a plan that has steps ahead.
        if !self.doc.finished() && (unattended || project.phase == ProjectPhase::LikelyDone) {
            let (reason, next) = match &self.doc.map {
                Ok(steps) => {
                    let current = steps
                        .iter()
                        .find(|step| step.mark == Mark::Now)
                        .or_else(|| steps.iter().find(|step| step.mark == Mark::Ahead));

                    (
                        format!("Plan at {} of {}", self.doc.done(), steps.len()),
                        current.map(|step| format!("Continue: {}", ellipsize(&step.text, 90))),
                    )
                }
                Err(err) => (
                    "Quest map cannot be read".to_owned(),
                    Some(format!("Fix line {} of the plan", err.line)),
                ),
            };
            project.phase = ProjectPhase::Stalled;
            project.phase_reason = Some(if unattended {
                format!("{reason} · no open session")
            } else {
                reason
            });
            project.next_step = next;
        }

        project
    }
}

/// The map of a project that has pull requests and no plan: written, checked,
/// reviewed, merged. Only what GitHub reports counts.
fn facts(project: &ProjectView, details: &BTreeMap<String, ObjectDetail>) -> Option<QuestMapView> {
    let prs: Vec<&ObjectDetail> = project
        .prs
        .iter()
        .chain(&project.merged_prs)
        .filter_map(|id| details.get(id))
        .filter(|pr| pr.view.state != StateView::Closed)
        .collect();

    if prs.is_empty() {
        return None;
    }

    let merged = |pr: &ObjectDetail| pr.view.state == StateView::Merged;
    // Whether each pull request is past a step; `None` when GitHub reports
    // nothing to tell by.
    let step = |text: &str, silent: &str, past: &dyn Fn(&ObjectDetail) -> Option<bool>| {
        let answers: Vec<Option<bool>> = prs
            .iter()
            .map(|pr| if merged(pr) { Some(true) } else { past(pr) })
            .collect();
        let done = answers.iter().filter(|a| **a == Some(true)).count();
        let state = if done == prs.len() {
            StepState::Done
        } else if answers.contains(&Some(false)) {
            StepState::Ahead
        } else {
            StepState::Unknown
        };
        let note = match state {
            StepState::Unknown => Some(silent.to_owned()),
            _ if prs.len() > 1 => Some(format!("{done} of {} pull requests", prs.len())),
            _ => None,
        };

        StepView {
            state,
            text: text.to_owned(),
            backing: None,
            done_when: None,
            checked_by: None,
            waits_on: None,
            notes: note.into_iter().collect(),
        }
    };
    let mut steps = vec![
        step("Written", "GitHub has not been asked yet", &|pr| {
            (pr.view.state != StateView::Unknown).then_some(pr.view.state != StateView::Draft)
        }),
        step("Checks green", "No checks reported", &|pr| {
            pr.view.ci_state.map(|ci| ci == CiState::Success)
        }),
        step("Reviewed", "No review requested or given", &|pr| {
            pr.view
                .review_decision
                .map(|decision| decision == ReviewDecision::Approved)
        }),
        step("Merged", "GitHub has not been asked yet", &|pr| {
            (pr.view.state != StateView::Unknown).then_some(false)
        }),
    ];

    if let Some(current) = steps.iter_mut().find(|step| step.state == StepState::Ahead) {
        current.state = StepState::Now;
    }

    Some(QuestMapView::PullRequests { steps })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Seeded xorshift.
    struct Rng(u64);

    impl Rng {
        fn below(&mut self, n: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % n as u64) as usize
        }

        fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
            from[self.below(from.len())]
        }
    }

    #[test]
    fn any_text_is_no_map_a_map_or_an_error_at_one_of_its_lines() {
        let pieces = [
            "## Quest map",
            "## quest MAP  ",
            "# Title",
            "### Part",
            "## Goal",
            "\n",
            "\n",
            "- ",
            "* ",
            "12. ",
            "[x] ",
            "[/] ",
            "[ ] ",
            "[?] ",
            "[",
            "]",
            "[é] ",
            "  ",
            "\t",
            "Done when: ",
            "checked BY: ",
            "Waits on:",
            "漢字",
            "é",
            "word",
            "`abc1234`",
            "```",
            "~~~~",
            "#12",
            "\r\n",
            "\u{0}",
        ];
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        let (mut maps, mut errors) = (0, 0);

        for _ in 0..20_000 {
            let mut text = String::new();

            if rng.below(2) == 0 {
                text.push_str("## Quest map\n");
            }

            for _ in 0..rng.below(30) {
                text.push_str(rng.pick(&pieces));
            }

            let lines = text.lines().count() as u32;

            match parse(&text) {
                Ok(None) => {}
                Ok(Some(steps)) => {
                    maps += 1;
                    assert!(!steps.is_empty(), "{text:?}");
                    assert!(steps.iter().all(|step| !step.text.is_empty()), "{text:?}");
                    assert!(
                        steps.windows(2).all(|pair| pair[0].line < pair[1].line)
                            && steps.iter().all(|step| (1..=lines).contains(&step.line)),
                        "{text:?}"
                    );
                }
                Err(err) => {
                    errors += 1;
                    assert!((1..=lines).contains(&err.line), "{text:?}: {err:?}");
                }
            }
        }

        assert!(maps > 100 && errors > 100, "{maps} maps, {errors} errors");
    }

    #[test]
    fn a_map_written_out_reads_back_the_same() {
        let words = [
            "draw",
            "the",
            "page",
            "漢字",
            "`src/a.rs`",
            "(#12)",
            "x:",
            "é",
            "*",
        ];
        let mut rng = Rng(0x2545_f491_4f6c_dd1d);

        for _ in 0..2_000 {
            let sentence = |rng: &mut Rng| -> String {
                let length = 1 + rng.below(8);
                let mut said: Vec<&str> = (0..length).map(|_| rng.pick(&words)).collect();
                // A wrapped line may not start with a bullet.
                said.insert(0, "Go");
                said.join(" ")
            };
            let mut text = String::from("# Plan\n\n## Quest map\n\n");
            let mut expected = Vec::new();

            for index in 0..1 + rng.below(6) {
                let (mark, sign) =
                    [(Mark::Done, "x"), (Mark::Now, "/"), (Mark::Ahead, " ")][rng.below(3)];
                let mut step = Step {
                    mark,
                    text: format!("{index} {}", sentence(&mut rng)),
                    done_when: None,
                    checked_by: None,
                    waits_on: None,
                    notes: Vec::new(),
                    line: text.lines().count() as u32 + 1,
                };
                text.push_str(&format!("- [{sign}] {}\n", step.text));

                if rng.below(2) == 0 {
                    let more = sentence(&mut rng);
                    text.push_str(&format!("  {more}\n"));
                    step.text = format!("{} {more}", step.text);
                }

                for (label, slot) in LABELS {
                    if rng.below(3) == 0 {
                        let said = sentence(&mut rng);
                        text.push_str(&format!("  - {label} {said}\n"));
                        step.add(slot, &said);
                    }
                }

                if rng.below(3) == 0 {
                    let note = sentence(&mut rng);
                    text.push_str(&format!("  - {note}\n"));
                    step.notes.push(note);
                }

                if rng.below(3) == 0 {
                    text.push('\n');
                }

                expected.push(step);
            }

            text.push_str("\n## After\n\n- [ ] not a step\n");
            assert_eq!(parse(&text), Ok(Some(expected)), "{text}");
        }
    }
}

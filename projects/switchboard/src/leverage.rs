//! The leverage reading of a change: models read it alone, and an editor
//! merges what they return into the few decisions a human should judge,
//! with a bottom-up map of the code to read them against.
//!
//! The method is the `leverage-review` skill's `brief.md`, read from disk
//! for every reading, so that the skill and the daemon say one thing. A
//! reader runs in the repository with tools that read and search and none
//! that write. What a model returns is untrusted text: a reader's reply is
//! only shown and handed to the editor, and the editor's reply is parsed
//! into a [`Report`]. A reply that does not fit is no report.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::llm::{self, LlmRunner};
use crate::object::hex;
use crate::review::{Oid, Plan, Range, Scope, TreePath, Verdict};
use crate::run::{run, run_measured};
use crate::transcript::clip;

/// Past this many bytes a change is too large to judge whole. The skill's
/// `readers.sh` draws the same line.
pub const CHANGE_BYTES: usize = 600_000;
/// The longest a reader may take.
const READER_LIMIT: Duration = Duration::from_secs(600);
const EDITOR_LIMIT: Duration = Duration::from_secs(300);
const GIT_LIMIT: Duration = Duration::from_secs(30);
/// Commits a reader is shown the subjects of.
const COMMITS_SHOWN: usize = 60;
/// Characters of one reader's reply the editor is shown.
const REPLY_CHARS: usize = 60_000;
const FLAGS_MAX: usize = 7;
const CALLS_MAX: usize = 24;
const NAMES_MAX: usize = 24;
const STORY_MAX: usize = 12;
/// Characters of a function's or a type's name.
const NAME_CHARS: usize = 120;
/// Characters of one line of a report.
const LINE_CHARS: usize = 400;
/// Characters of one part of a flag.
const PART_CHARS: usize = 900;
/// Characters of a path in a report.
const PATH_CHARS: usize = 512;
/// Earlier answers the editor is shown.
const ANSWERED_MAX: usize = 30;

/// The change a reading is of: the commits of a working tree after `base`
/// up to `head`, narrowed to `paths` when any are named.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewTarget {
    pub worktree: String,
    /// Absent when no commit is older than the work: the change is then
    /// all that `head` holds.
    pub base: Option<Oid>,
    pub head: Oid,
    /// Files and folders, sorted.
    pub paths: Vec<TreePath>,
}

/// Why a review has no reading: it reads something other than commits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum NotCommits {
    Uncommitted,
    Everything,
}

impl ReviewTarget {
    /// What a review of `plan` in the working tree of `scope` reads.
    pub fn of(scope: &Scope, plan: &Plan) -> Result<ReviewTarget, NotCommits> {
        let base = match &plan.range {
            Range::Session => scope.base().cloned(),
            Range::Since { commit } => Some(commit.clone()),
            Range::Uncommitted => return Err(NotCommits::Uncommitted),
            Range::Everything => return Err(NotCommits::Everything),
        };
        let mut paths: Vec<TreePath> = plan.files.iter().chain(&plan.dirs).cloned().collect();
        paths.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        paths.dedup();

        Ok(ReviewTarget {
            worktree: scope.worktree.clone(),
            base,
            head: scope.head.clone(),
            paths,
        })
    }

    /// Names the change. Two readings of one change are one reading.
    pub fn id(&self) -> String {
        let mut hasher = Sha256::new();
        let base = self.base.as_ref().map_or("", Oid::as_str);
        let parts = [self.worktree.as_str(), base, self.head.as_str()];
        for part in parts
            .into_iter()
            .chain(self.paths.iter().map(TreePath::as_str))
        {
            hasher.update(part.as_bytes());
            hasher.update([0]);
        }
        hex(&hasher.finalize())
    }

    /// Whether the change holds no commit.
    pub fn empty(&self) -> bool {
        self.base.as_ref() == Some(&self.head)
    }
}

/// A line of a file, as a reader cites it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeLocation {
    pub path: TreePath,
    /// Counted from one.
    pub line: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Call {
    pub from: String,
    pub to: String,
}

/// A name others will use, with the shape that goes by it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Name {
    pub name: String,
    /// Its fields or parameters; empty when no reader gave them.
    pub shape: String,
    pub place: Option<CodeLocation>,
    /// Why a reader doubts the name or the shape.
    pub doubt: Option<String>,
}

/// A decision the human should judge: one that things rest on and that
/// could have gone otherwise.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Flag {
    /// The decision in a few words.
    pub title: String,
    pub place: Option<CodeLocation>,
    pub symbol: Option<String>,
    /// The heading of the brief it falls under.
    pub kind: Option<String>,
    pub decided: String,
    pub rests_on: String,
    pub instead: String,
    /// The one question for the human.
    pub ask: String,
    /// The readers that raised it, by their place among
    /// [`LeverageRun::readers`].
    pub raised_by: Vec<usize>,
}

/// What the readers returned, merged.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    /// The layers of the code, bottom first, one line each.
    pub story: Vec<String>,
    pub calls: Vec<Call>,
    pub names: Vec<Name>,
    /// Most leverage first. None is a result.
    pub flags: Vec<Flag>,
    /// What was treated as a black box.
    pub left_closed: Option<String>,
}

/// What a reader came to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum ReaderReply {
    /// Its map and its queue, in its own words.
    Answered {
        reply: String,
    },
    Failed {
        why: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reader {
    pub model: String,
    /// How long it took.
    pub seconds: u64,
    #[serde(flatten)]
    pub said: ReaderReply,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum Outcome {
    Ready {
        report: Report,
    },
    /// The commits change nothing, or nothing under the paths named.
    Empty,
    /// The change is more than a reader is given whole.
    TooLarge {
        bytes: usize,
        limit: usize,
    },
    /// No report came of it. `why` says what failed; each reader says its
    /// own part.
    Failed {
        why: String,
    },
}

/// What came of reading a change once.
#[derive(Debug, PartialEq, Eq)]
pub struct LeverageRun {
    pub readers: Vec<Reader>,
    pub outcome: Outcome,
}

/// What the human said of a flag.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlagVerdict {
    /// Approved: the decision stands. Rejected: it is to change, as the
    /// note says.
    pub verdict: Verdict,
    pub note: Option<String>,
    /// Seconds since 1970.
    pub at: i64,
}

/// A flag of an earlier reading of the same work, with the human's answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettledFlag {
    pub title: String,
    pub decided: String,
    pub verdict: Verdict,
    pub note: Option<String>,
}

/// A later reading of the same change that came to no report, so that the
/// report before it stands.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailedRetry {
    /// Seconds since 1970.
    pub at: i64,
    pub why: String,
}

/// A reading as it is kept: what was read, for whom, what came of it, and
/// what the human has said of its flags since.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeverageRecord {
    pub subject: ReviewTarget,
    /// The session whose review it was read for.
    pub session: String,
    /// Seconds since 1970.
    pub started_at: i64,
    pub finished_at: i64,
    pub readers: Vec<Reader>,
    pub outcome: Outcome,
    /// By each flag's place in the report.
    #[serde(default)]
    pub answers: BTreeMap<usize, FlagVerdict>,
    /// What the human said of the flags of earlier readings of the same
    /// work, the latest first. A reading takes the place of the one before
    /// it, and what was answered there is kept here: it is not asked again,
    /// and not forgotten.
    #[serde(default)]
    pub settled: Vec<SettledFlag>,
    /// The last time the change was read again and no report came of it.
    #[serde(default)]
    pub again: Option<FailedRetry>,
}

impl Outcome {
    /// Why no report came of a reading; none when one did.
    pub fn why_not(&self) -> Option<String> {
        match self {
            Outcome::Ready { .. } => None,
            Outcome::Empty => Some("these commits contain no readable changes".to_owned()),
            Outcome::TooLarge { bytes, limit } => Some(format!(
                "change size is {bytes} bytes, exceeding the {limit}-byte limit"
            )),
            Outcome::Failed { why } => Some(why.clone()),
        }
    }
}

impl LeverageRecord {
    pub fn flags(&self) -> &[Flag] {
        match &self.outcome {
            Outcome::Ready { report } => &report.flags,
            Outcome::Empty | Outcome::TooLarge { .. } | Outcome::Failed { .. } => &[],
        }
    }

    /// Flags the human has yet to answer.
    pub fn open(&self) -> usize {
        (0..self.flags().len())
            .filter(|at| !self.answers.contains_key(at))
            .count()
    }

    /// What the human has said of this work: the answers to this reading's
    /// flags, the latest first, then those to the flags of the readings
    /// before it. Past [`ANSWERED_MAX`] the oldest are left out.
    pub fn answered(&self) -> Vec<SettledFlag> {
        let mut own: Vec<(i64, SettledFlag)> = self
            .answers
            .iter()
            .filter_map(|(at, answer)| {
                let flag = self.flags().get(*at)?;
                Some((
                    answer.at,
                    SettledFlag {
                        title: flag.title.clone(),
                        decided: flag.decided.clone(),
                        verdict: answer.verdict,
                        note: answer.note.clone(),
                    },
                ))
            })
            .collect();
        own.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
        own.into_iter()
            .map(|(_, answered)| answered)
            .chain(self.settled.iter().cloned())
            .take(ANSWERED_MAX)
            .collect()
    }
}

impl Flag {
    /// What a session is sent about the flag once the human has answered
    /// it at `head`. It does not say whose the decision is, since it may go
    /// to a session the human picked. An approval says nothing.
    pub fn feedback(&self, answer: &FlagVerdict, head: &Oid) -> Option<String> {
        let (verdict, note) = match answer.verdict {
            Verdict::Approved => return None,
            Verdict::Rejected => ("Verdict: change it", answer.note.as_deref()?),
            Verdict::Comment => ("Verdict: comment", answer.note.as_deref()?),
        };
        let commit = &head.as_str()[..12];
        let place = match (&self.place, &self.symbol) {
            (Some(place), symbol) => {
                let line = place.line.map(|line| format!(", line {line}"));
                let symbol = symbol.as_ref().map(|symbol| format!(" ({symbol})"));
                format!(
                    "`{}`{}{}, as of commit {commit}",
                    place.path.as_str(),
                    line.unwrap_or_default(),
                    symbol.unwrap_or_default()
                )
            }
            (None, Some(symbol)) => format!("{symbol}, as of commit {commit}"),
            (None, None) => format!("As of commit {commit}"),
        };
        Some(format!(
            "Review feedback on a design decision via Switchboard.\n\n\
             {}\n{place}\nDecided: {}\nInstead: {}\n{verdict}\n\n{note}",
            self.title, self.decided, self.instead
        ))
    }
}

/// Who reads, and what with.
#[derive(Clone, Debug)]
pub struct Readers {
    pub git: PathBuf,
    pub omp: PathBuf,
    /// Holds the settings a model process runs under.
    pub state_dir: PathBuf,
    /// The skill's brief: the method every reader is given.
    pub brief: PathBuf,
    /// The models that read, each alone. The first that answers also
    /// edits.
    pub models: Vec<String>,
}

/// The change as a reader is given it.
struct Change {
    /// What it is, in one line.
    about: String,
    /// The subjects of its commits, newest first.
    commits: String,
    diff: String,
}

/// What git prints when asked `args` in `worktree`; that it fails is an
/// error.
pub(crate) async fn git(bin: &Path, worktree: &str, args: &[&str]) -> Result<String, String> {
    let mut command = vec!["-C", worktree];
    command.extend_from_slice(args);
    let output = run(bin, &command, None, None, GIT_LIMIT).await?;
    if output.success {
        Ok(output.stdout)
    } else {
        Err(git_failed(&output.stderr))
    }
}

fn git_failed(stderr: &str) -> String {
    let reason = stderr.trim().lines().last().unwrap_or_default();
    format!("git failed: {}", clip(reason, 200))
}

/// The diff git prints when asked `args` in `worktree`, kept while it is no
/// larger than a reader is given, and its size in bytes.
async fn git_diff(bin: &Path, worktree: &str, args: &[&str]) -> Result<(String, usize), String> {
    let mut command = vec!["-C", worktree];
    command.extend_from_slice(args);
    let output = run_measured(bin, &command, None, None, GIT_LIMIT, CHANGE_BYTES).await?;
    if output.success {
        Ok((output.stdout, output.bytes))
    } else {
        Err(git_failed(&output.stderr))
    }
}

async fn change(bin: &Path, subject: &ReviewTarget) -> Result<Change, Outcome> {
    let failed = |why: String| Outcome::Failed { why };
    let worktree = subject.worktree.as_str();
    let head = subject.head.as_str();
    let short = |id: &str| id[..12].to_owned();
    let (from, log_range, mut about) = match &subject.base {
        Some(base) => (
            base.as_str().to_owned(),
            format!("{}..{head}", base.as_str()),
            format!(
                "Change: commits after {} through {}",
                short(base.as_str()),
                short(head)
            ),
        ),
        // Compared with an empty tree, a commit's diff lists all files it
        // contains.
        None => (
            git(bin, worktree, &["hash-object", "-t", "tree", "/dev/null"])
                .await
                .map_err(failed)?
                .trim()
                .to_owned(),
            head.to_owned(),
            format!(
                "Change: all files in commit {} (new repository)",
                short(head)
            ),
        ),
    };
    let paths: Vec<&str> = subject.paths.iter().map(TreePath::as_str).collect();
    if !paths.is_empty() {
        about.push_str(&format!(", under {}", paths.join(", ")));
    }
    about.push('.');
    let limit = format!("-n{COMMITS_SHOWN}");
    let mut log = vec![
        "log",
        "--no-color",
        "--no-decorate",
        "--format=%h %s",
        limit.as_str(),
        log_range.as_str(),
        "--",
    ];
    log.extend_from_slice(&paths);
    let mut diff = vec![
        "diff",
        "--no-ext-diff",
        "--no-color",
        from.as_str(),
        head,
        "--",
    ];
    diff.extend_from_slice(&paths);
    let (commits, diff) = tokio::join!(git(bin, worktree, &log), git_diff(bin, worktree, &diff));
    let (commits, (diff, bytes)) = (commits.map_err(failed)?, diff.map_err(failed)?);
    if diff.trim().is_empty() {
        return Err(Outcome::Empty);
    }
    if bytes > CHANGE_BYTES {
        return Err(Outcome::TooLarge {
            bytes,
            limit: CHANGE_BYTES,
        });
    }
    Ok(Change {
        about,
        commits: commits.trim().to_owned(),
        diff,
    })
}

/// What a reader is asked: the brief, then the change.
fn reader_prompt(brief: &str, change: &Change) -> String {
    format!(
        "Task: leverage-read\n\n{}\n\n## Under review\n\n\
         You are in the repository under review with read-only search and file tools.\n\
         Inspect callers, stored data, and neighboring modules before judging the change.\n\
         Cite only lines you have read. Write in clear, declarative plain English.\n\n\
         {}\n\nCommits, newest first:\n{}\n\n{}",
        brief.trim(),
        change.about,
        change.commits,
        change.diff
    )
}

/// The brief asks for a queue section, so a reply without one is no answer:
/// omp prints why its provider refused (which may itself mention a request
/// queue), or that its time ran out, where the answer would be.
fn answered(reply: &str) -> ReaderReply {
    let has_queue = reply.lines().any(|line| {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();

        (trimmed.starts_with('#') && lower.contains("queue"))
            || lower.starts_with("queue:")
            || lower.starts_with("**queue")
    });

    if has_queue {
        return ReaderReply::Answered {
            reply: reply.trim().to_owned(),
        };
    }
    let first = reply.lines().map(str::trim).find(|line| !line.is_empty());

    ReaderReply::Failed {
        why: first.map_or_else(
            || "reader returned an empty reply".to_owned(),
            |line| clip(line, 200),
        ),
    }
}

const EDITOR_RULES: &str = "\
You merge independent code review reports into one queue for a human reviewer. \
Each reader below reviewed the same change using the brief and returned a code \
map and a list of flagged decisions. Merge their reports without adding new \
flags or stating facts no reader reported. You cannot read the repository \
directly, so rely on what the readers quote and cite.

Rules:
- Merge flags that address the same decision, regardless of wording. Keep the \
clearest phrasing and list every reader that raised it.
- Keep any flag raised by multiple readers. Keep a flag raised by one reader \
only if it passes the brief's test: it names what depends on the decision and \
states a concrete alternative.
- Drop any flag that can be changed locally without callers noticing, that \
offers no alternative, or that duplicates another flag.
- Order flags by impact, placing decisions that are costliest to get wrong or \
hardest to reverse first. Keep at most 7 flags. An empty list is valid.
- Merge the architecture stories into one bottom-up list, one line per layer.
- Merge the call lists into at most 24 key calls that explain the design.
- Merge the public names and shapes into at most 24 items, each with its \
fields or parameters and any reader doubts.
- Write every field in clear, declarative plain English.";

const EDITOR_FORMAT: &str = r#"Reply with one JSON object and nothing else:
{"story": ["<layer description, bottom first>"],
 "calls": [{"from": "<caller>", "to": "<callee>"}],
 "names": [{"name": "<type, function, module, key, or command>", "shape": "<fields or parameters>", "path": "<file path relative to repository root, or null>", "line": <line number, or null>, "doubt": "<reader concern, or null>"}],
 "flags": [{"title": "<decision summary in a few words>", "path": "<file path relative to repository root, or null>", "line": <line number, or null>, "symbol": "<function or type, or null>", "kind": "<brief category heading>", "decided": "<one-sentence statement of the choice made>", "restsOn": "<what depends on it>", "instead": "<concrete alternative>", "ask": "<one question for the human reviewer>", "readers": [<1-based reader numbers that raised it>]}],
 "leftClosed": "<black-box areas left unreviewed, in one line, or null>"}"#;

fn word(verdict: Verdict) -> &'static str {
    match verdict {
        Verdict::Approved => "approved",
        Verdict::Rejected => "change requested",
        Verdict::Comment => "comment",
    }
}

/// Builds the merge prompt for the editor model. Failed readers are omitted.
fn editor_prompt(brief: &str, readers: &[Reader], earlier: &[SettledFlag]) -> String {
    let mut prompt = format!("Task: leverage-merge\n\n{EDITOR_RULES}\n");
    if !earlier.is_empty() {
        prompt.push_str(
            "- The human already answered the flags listed at the end on an earlier review \
             of this work. Omit any flag that repeats an answered decision unless a reader \
             provides new grounds not covered by the answer; if so, state what is new in \
             `decided`.\n",
        );
    }
    prompt.push_str(&format!(
        "\n{EDITOR_FORMAT}\n\n# Review brief\n\n{}\n",
        brief.trim()
    ));
    for (at, reader) in readers.iter().enumerate() {
        if let ReaderReply::Answered { reply } = &reader.said {
            prompt.push_str(&format!(
                "\n# Reader {} ({})\n\n{}\n",
                at + 1,
                reader.model,
                clip(reply, REPLY_CHARS)
            ));
        }
    }
    if !earlier.is_empty() {
        prompt.push_str("\n# Previously answered flags\n\n");

        for flag in earlier.iter().take(ANSWERED_MAX) {
            let note = flag.note.as_deref().map(|note| clip(note, LINE_CHARS));
            prompt.push_str(&format!(
                "- {}: {} Verdict: {}{}\n",
                clip(&flag.title, NAME_CHARS),
                clip(&flag.decided, LINE_CHARS),
                word(flag.verdict),
                note.map(|note| format!(": {note}")).unwrap_or_default()
            ));
        }
    }
    prompt
}

#[derive(Deserialize)]
struct StatedCall {
    #[serde(default)]
    from: Option<String>,
    #[serde(default)]
    to: Option<String>,
}

#[derive(Deserialize)]
struct StatedName {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    shape: Option<String>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    line: Value,
    #[serde(default)]
    doubt: Option<String>,
}

fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StatedFlag {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    line: Value,
    #[serde(default)]
    symbol: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    decided: Option<String>,
    #[serde(default)]
    rests_on: Option<String>,
    #[serde(default)]
    instead: Option<String>,
    #[serde(default)]
    ask: Option<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    readers: Vec<Value>,
}

/// A report as the editor writes it. Nothing in it is taken as given.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StatedReport {
    #[serde(default, deserialize_with = "null_as_default")]
    story: Vec<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    calls: Vec<StatedCall>,
    #[serde(default, deserialize_with = "null_as_default")]
    names: Vec<StatedName>,
    /// Not defaulted: a reply that names no queue, not even an empty one,
    /// is not a report.
    flags: Vec<StatedFlag>,
    #[serde(default)]
    left_closed: Option<String>,
}

/// `text` when it says something, cut to `chars`. Models write `null` and
/// `none` where they have nothing to say.
fn stated(text: Option<String>, chars: usize) -> Option<String> {
    let text = text?;
    let text = text.trim();
    let nothing = text.is_empty()
        || text.eq_ignore_ascii_case("null")
        || text.eq_ignore_ascii_case("none")
        || text.eq_ignore_ascii_case("n/a");
    (!nothing).then(|| clip(text, chars))
}

/// A number a model wrote as one, or in quotes (including `"reader 1"` /
/// `"#1"`).
fn number(value: &Value) -> Option<u64> {
    match value {
        Value::Number(number) => number.as_u64(),
        Value::String(text) => {
            let trimmed = text.trim();

            if let Ok(n) = trimmed.parse() {
                return Some(n);
            }

            let lower = trimmed.to_ascii_lowercase();
            let rest = lower
                .strip_prefix("reader")
                .map(str::trim)
                .unwrap_or(lower.as_str());
            let rest = rest.strip_prefix('#').map(str::trim).unwrap_or(rest);
            rest.parse().ok()
        }
        Value::Null | Value::Bool(_) | Value::Array(_) | Value::Object(_) => None,
    }
}

/// Where a model says something is. A path that leaves the working tree,
/// or a line no file has, is no place.
fn place(path: Option<String>, line: &Value) -> Option<CodeLocation> {
    let path = stated(path, PATH_CHARS)?;
    // A model may cite `path:line` or `path:start-end` in one string.
    let (path, cited) = match path.rsplit_once(':') {
        Some((before, after)) => {
            let start = after.trim().split('-').next().unwrap_or_default().trim();

            if let Ok(parsed) = start.parse::<u32>() {
                (before, (parsed > 0).then_some(parsed))
            } else {
                (path.as_str(), None)
            }
        }
        None => (path.as_str(), None),
    };
    let line = number(line)
        .and_then(|line| u32::try_from(line).ok())
        .filter(|line| *line > 0)
        .or(cited);

    Some(CodeLocation {
        path: TreePath::parse(path.trim())?,
        line,
    })
}

/// The report in the editor's `reply`, about readers of which `readers`
/// answered. Each list is cut to its limit. A flag that does not say what
/// was decided, what rests on it, what could be done instead and what to
/// ask fails the brief's test and is dropped.
fn report(reply: &str, readers: &[Reader]) -> Option<Report> {
    let said: StatedReport = llm::extract_json(reply)?;
    let story = said
        .story
        .into_iter()
        .filter_map(|line| stated(Some(line), LINE_CHARS))
        .take(STORY_MAX)
        .collect();
    let mut calls: Vec<Call> = Vec::new();
    for call in said.calls {
        let (Some(from), Some(to)) = (stated(call.from, NAME_CHARS), stated(call.to, NAME_CHARS))
        else {
            continue;
        };
        let call = Call { from, to };
        if calls.len() < CALLS_MAX && !calls.contains(&call) {
            calls.push(call);
        }
    }
    let names = said
        .names
        .into_iter()
        .filter_map(|name| {
            Some(Name {
                name: stated(name.name, NAME_CHARS)?,
                shape: stated(name.shape, LINE_CHARS).unwrap_or_default(),
                place: place(name.path, &name.line),
                doubt: stated(name.doubt, LINE_CHARS),
            })
        })
        .take(NAMES_MAX)
        .collect();
    let flags = said
        .flags
        .into_iter()
        .filter_map(|flag| {
            let mut raised_by: Vec<usize> = flag
                .readers
                .iter()
                .filter_map(number)
                .filter_map(|reader| usize::try_from(reader).ok()?.checked_sub(1))
                .filter(|at| {
                    matches!(
                        readers.get(*at),
                        Some(Reader {
                            said: ReaderReply::Answered { .. },
                            ..
                        })
                    )
                })
                .collect();
            raised_by.sort_unstable();
            raised_by.dedup();
            Some(Flag {
                title: stated(flag.title, NAME_CHARS)?,
                place: place(flag.path, &flag.line),
                symbol: stated(flag.symbol, NAME_CHARS),
                kind: stated(flag.kind, NAME_CHARS),
                decided: stated(flag.decided, PART_CHARS)?,
                rests_on: stated(flag.rests_on, PART_CHARS)?,
                instead: stated(flag.instead, PART_CHARS)?,
                ask: stated(flag.ask, PART_CHARS)?,
                raised_by,
            })
        })
        .take(FLAGS_MAX)
        .collect();
    Some(Report {
        story,
        calls,
        names,
        flags,
        left_closed: stated(said.left_closed, LINE_CHARS),
    })
}

impl Readers {
    fn runner(&self, model: &str) -> LlmRunner {
        LlmRunner {
            omp: self.omp.clone(),
            model: model.to_owned(),
            cwd: self.state_dir.clone(),
        }
    }

    /// Reads `subject` once: every model alone and at the same time, then
    /// the merge. `earlier` are the flags of earlier readings of the same
    /// work that the human has answered. Each reader is a model call that
    /// may take minutes; nothing is written anywhere.
    pub async fn read(&self, subject: &ReviewTarget, earlier: &[SettledFlag]) -> LeverageRun {
        let failed = |why: String| LeverageRun {
            readers: Vec::new(),
            outcome: Outcome::Failed { why },
        };
        let brief = match std::fs::read_to_string(&self.brief) {
            Ok(brief) => brief,
            Err(err) => {
                return failed(format!(
                    "cannot read review brief {}: {err}",
                    self.brief.display()
                ));
            }
        };
        let change = match change(&self.git, subject).await {
            Ok(change) => change,
            Err(outcome) => {
                return LeverageRun {
                    readers: Vec::new(),
                    outcome,
                };
            }
        };
        let prompt: Arc<str> = reader_prompt(&brief, &change).into();
        let mut set = tokio::task::JoinSet::new();

        for (idx, model) in self.models.iter().enumerate() {
            let (runner, prompt) = (self.runner(model), Arc::clone(&prompt));
            let repository = PathBuf::from(&subject.worktree);
            set.spawn(async move {
                let started = Instant::now();
                let said = match llm::read(&runner, &prompt, &repository, READER_LIMIT).await {
                    Ok(reply) => answered(&reply),
                    Err(why) => ReaderReply::Failed { why },
                };

                (idx, started.elapsed().as_secs(), said)
            });
        }

        let mut slots: Vec<Option<(u64, ReaderReply)>> = vec![None; self.models.len()];

        while let Some(res) = set.join_next().await {
            if let Ok((idx, seconds, said)) = res
                && let Some(slot) = slots.get_mut(idx)
            {
                *slot = Some((seconds, said));
            }
        }

        let readers: Vec<Reader> = self
            .models
            .iter()
            .zip(slots)
            .map(|(model, slot)| {
                let (seconds, said) = slot.unwrap_or_else(|| {
                    (
                        0,
                        ReaderReply::Failed {
                            why: "reader exited without returning an answer".to_owned(),
                        },
                    )
                });

                Reader {
                    model: model.clone(),
                    seconds,
                    said,
                }
            })
            .collect();
        let editors: Vec<&Reader> = readers
            .iter()
            .filter(|reader| matches!(reader.said, ReaderReply::Answered { .. }))
            .collect();

        if editors.is_empty() {
            return LeverageRun {
                readers,
                outcome: Outcome::Failed {
                    why: "no reader returned a valid review".to_owned(),
                },
            };
        }

        let prompt = editor_prompt(&brief, &readers, earlier);
        let mut last_failure = String::from("merge reply did not match the report schema");

        for editor in editors {
            match llm::ask_within(&self.runner(&editor.model), &prompt, EDITOR_LIMIT).await {
                Ok(reply) => match report(&reply, &readers) {
                    Some(report) => {
                        return LeverageRun {
                            readers,
                            outcome: Outcome::Ready { report },
                        };
                    }
                    None => {
                        last_failure = "merge reply did not match the report schema".to_owned();
                    }
                },
                Err(why) => {
                    last_failure = format!("merge failed: {why}");
                }
            }
        }

        LeverageRun {
            readers,
            outcome: Outcome::Failed { why: last_failure },
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn answered_requires_queue_structure_and_place_parses_ranges_and_null_strings() {
        assert!(matches!(
            answered("HTTP 429: request queue full, retry later"),
            ReaderReply::Failed { .. }
        ));
        assert!(matches!(
            answered("## Queue\n1. Foo"),
            ReaderReply::Answered { .. }
        ));
        assert!(matches!(
            answered("Queue: none."),
            ReaderReply::Answered { .. }
        ));

        assert_eq!(place(Some("none".into()), &json!(12)), None);
        assert_eq!(
            place(Some("src/lib.rs:42-55".into()), &json!(0)),
            Some(CodeLocation {
                path: TreePath::parse("src/lib.rs").unwrap(),
                line: Some(42),
            })
        );
        assert_eq!(number(&json!("reader 2")), Some(2));
        assert_eq!(number(&json!("#1")), Some(1));
    }

    #[test]
    fn report_accepts_null_optional_arrays() {
        let readers = vec![Reader {
            model: "m1".into(),
            seconds: 1,
            said: ReaderReply::Answered {
                reply: "## Queue\n".into(),
            },
        }];
        let parsed = report(
            r#"{"story": null, "calls": null, "names": null, "flags": []}"#,
            &readers,
        )
        .unwrap();
        assert!(parsed.flags.is_empty());
        assert!(parsed.story.is_empty());
    }
}

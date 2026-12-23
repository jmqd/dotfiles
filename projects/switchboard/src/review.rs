//! Reviews of what a session changed, asked of `trueflow`.
//!
//! trueflow owns a review: the blocks a change is made of, the order they
//! are read in, and what was said of each. This module decides which commits
//! are a session's work, asks trueflow for the blocks in them that have no
//! approval, and records a verdict through it. No verdict is stored here.
//!
//! A reviewer may narrow what is listed with a [`Plan`], which holds what
//! `trueflow review` can be told: which changes, which files and kinds of
//! block, and whether to list all of them or the few most worth reading.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::time::Duration;

use serde::de::IgnoredAny;
use serde::{Deserialize, Serialize};

use crate::relate::TRUNKS;
use crate::run::{Output, run};
use crate::transcript::clip;

/// Blocks sent to the page at most; a longer queue is cut and says so.
const BLOCKS_MAX: usize = 400;
/// Bytes of one block's text sent to the page.
const TEXT_BYTES: usize = 32 * 1024;
/// Characters in a note. A rejection or comment goes on to the session as
/// a message, which has its own limit above this one.
const NOTE_CHARS: usize = 8_000;
const PATH_BYTES: usize = 4_096;
/// Files a plan names at most, and as many folders and kinds of block.
const PLAN_NAMES: usize = 40;
/// The reading time trueflow takes for a focused pass, in seconds.
const BUDGET_SECONDS: std::ops::RangeInclusive<u32> = 1..=3_600;
const REVISION_BYTES: usize = 200;
/// Files a brief lists at most: the most changed.
const BRIEF_FILES: usize = 60;
const GIT_LIMIT: Duration = Duration::from_secs(10);
const TRUEFLOW_LIMIT: Duration = Duration::from_secs(60);
/// Branches a session's own branch is measured against.
const TRUNK_REFS: [&str; 4] = [
    "refs/heads/main",
    "refs/heads/master",
    "refs/remotes/origin/main",
    "refs/remotes/origin/master",
];
/// Leads every trueflow command. Without it trueflow keeps a log file in
/// the working tree, which git then lists as untracked in the session's
/// folder.
const NO_LOG_FILE: [&str; 2] = ["--logging-mode", "stderr"];
/// A time git reads as seconds since 1970 only when it has nine digits or
/// more; a shorter number is taken for something else.
const GIT_EPOCH_MIN: i64 = 100_000_000;

fn is_lower_hex(text: &str) -> bool {
    text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// A commit id, written out in full.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct Oid(String);

impl Oid {
    pub fn parse(text: &str) -> Option<Oid> {
        (matches!(text.len(), 40 | 64) && is_lower_hex(text)).then(|| Oid(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A stored commit id is read back as strictly as one git prints.
impl<'de> Deserialize<'de> for Oid {
    fn deserialize<D: serde::Deserializer<'de>>(from: D) -> Result<Oid, D::Error> {
        let text = String::deserialize(from)?;
        Oid::parse(&text).ok_or_else(|| serde::de::Error::custom("not a full commit id"))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    Approved,
    Rejected,
    Comment,
}

impl Verdict {
    fn word(self) -> &'static str {
        match self {
            Verdict::Approved => "approved",
            Verdict::Rejected => "rejected",
            Verdict::Comment => "comment",
        }
    }
}

/// What of a block is under review: its text, or its removal.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BlockChange {
    #[default]
    Content,
    Deleted,
}

/// A file or a folder named as trueflow names it: by its path from the
/// root of the working tree, with no step out of the tree.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct TreePath(String);

impl TreePath {
    pub fn parse(text: &str) -> Option<TreePath> {
        if text.len() > PATH_BYTES || text.chars().any(char::is_control) {
            return None;
        }
        let mut steps = Vec::new();
        for part in Path::new(text).components() {
            match part {
                std::path::Component::Normal(step) => steps.push(step.to_str()?),
                std::path::Component::CurDir => {}
                std::path::Component::ParentDir
                | std::path::Component::RootDir
                | std::path::Component::Prefix(_) => return None,
            }
        }
        (!steps.is_empty()).then(|| TreePath(steps.join("/")))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A stored path is read back as strictly as one a model or the page names.
impl<'de> Deserialize<'de> for TreePath {
    fn deserialize<D: serde::Deserializer<'de>>(from: D) -> Result<TreePath, D::Error> {
        let text = String::deserialize(from)?;
        TreePath::parse(&text)
            .ok_or_else(|| serde::de::Error::custom("not a path inside the working tree"))
    }
}

/// A kind of block as trueflow names it, such as `function`: one word.
/// Which words name a kind is trueflow's to say.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct BlockKind(String);

impl BlockKind {
    pub fn parse(text: &str) -> Option<BlockKind> {
        let word =
            (1..=40).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_alphanumeric());

        word.then(|| BlockKind(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Which changes a review reads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Range {
    /// The commits that are the session's work.
    Session,
    /// The commits after `commit`, up to the one checked out.
    Since { commit: Oid },
    /// The files that hold changes not yet committed.
    Uncommitted,
    /// All the working tree holds, changed or not.
    Everything,
}

impl Range {
    /// Whether the range is the reviewed session's own work, as far as
    /// its branch is its own.
    fn own(&self) -> bool {
        match self {
            Range::Session | Range::Uncommitted => true,
            Range::Since { .. } | Range::Everything => false,
        }
    }
}

/// How much of what has no approval a review lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Pass {
    /// Every block.
    Full,
    /// The blocks trueflow picks as most worth reading in about
    /// `budget_seconds`, or in its own default when none is given.
    #[serde(rename_all = "camelCase")]
    Focused { budget_seconds: Option<u32> },
}

/// What a review is narrowed to: a reviewer's intent, in the terms
/// `trueflow review` takes. Every part of it has been checked against the
/// working tree.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub range: Range,
    /// Only these files, when any are named.
    pub files: Vec<TreePath>,
    /// Only what lies under these folders, when any are named.
    pub dirs: Vec<TreePath>,
    /// Only these kinds of block, when any are named.
    pub only: Vec<BlockKind>,
    pub exclude: Vec<BlockKind>,
    pub pass: Pass,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
enum StatedRange {
    #[default]
    Session,
    /// `commit` is any one revision git can name, such as `HEAD~2`.
    Since {
        commit: String,
    },
    Uncommitted,
    Everything,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
enum StatedPass {
    #[default]
    Full,
    #[serde(rename_all = "camelCase")]
    Focused {
        #[serde(default)]
        budget_seconds: Option<u32>,
    },
}

fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// A plan as a model or the page writes it, in the shape a [`Plan`] is
/// sent in. Nothing in it is taken as given: a model may name a file that
/// is not there, and the page may send anything.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StatedPlan {
    #[serde(default, deserialize_with = "null_as_default")]
    range: StatedRange,
    #[serde(default, deserialize_with = "null_as_default")]
    files: Vec<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    dirs: Vec<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    only: Vec<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    exclude: Vec<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    pass: StatedPass,
}

impl StatedPlan {
    /// Whether the plan reads the reviewed session's own work, as
    /// [`Range::own`] says of the plan it becomes.
    pub fn own(&self) -> bool {
        match self.range {
            StatedRange::Session | StatedRange::Uncommitted => true,
            StatedRange::Since { .. } | StatedRange::Everything => false,
        }
    }
}

/// Which commits are taken as the session's work, and why those.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "basis", rename_all = "camelCase")]
pub enum Basis {
    /// The session's branch has commits no trunk has: those, after `base`.
    Branch { trunk: String, base: Oid },
    /// Commits made on the checked-out branch since the session started,
    /// after `base`. Another session that commits there is in them too.
    SessionStart { base: Oid },
    /// No commit is older than the session: all the working tree holds.
    NewRepository,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Scope {
    /// Root of the working tree the session runs in.
    pub worktree: String,
    /// The branch checked out there now; absent when none is.
    pub branch: Option<String>,
    pub head: Oid,
    #[serde(flatten)]
    pub basis: Basis,
}

impl Scope {
    /// The commit the session's work comes after; none when no commit is
    /// older than the session.
    pub fn base(&self) -> Option<&Oid> {
        match &self.basis {
            Basis::Branch { base, .. } | Basis::SessionStart { base } => Some(base),
            Basis::NewRepository => None,
        }
    }

    /// Whether the session's commits may hold other sessions' work as well
    /// as its own.
    pub fn mixed(&self) -> bool {
        mixed(&self.basis, true)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Program {
    Git,
    Trueflow,
}

/// Why there is no review to show: a state of the session's folder or of
/// the tools, or a plan that cannot be followed there.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "reason", rename_all = "camelCase")]
pub enum Unavailable {
    /// The session's folder is not in a git working tree that has a commit.
    NoRepository,
    /// The session has no branch of its own, and when it started is not
    /// recorded, so nothing says where its work begins.
    NoStart,
    /// `program` could not be run, failed, or printed what is not read here.
    Failed { program: Program, detail: String },
    /// The plan the review was asked with names what the working tree does
    /// not have or trueflow cannot be told; `detail` says which.
    Plan { detail: String },
}

/// What a program printed about its failure: the first line that names an
/// error, since warnings and log lines can come before it, else the first
/// line of all.
fn reason(printed: &str) -> String {
    let lines = || {
        printed
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
    };
    let names_error = |line: &&str| {
        ["Error:", "error:", "fatal:"]
            .iter()
            .any(|word| line.starts_with(word))
    };
    let line = lines()
        .find(names_error)
        .or_else(|| lines().next())
        .unwrap_or("it gave no reason");
    clip(line, 300)
}

impl Unavailable {
    fn failed(program: Program, printed: &str) -> Unavailable {
        Unavailable::Failed {
            program,
            detail: reason(printed),
        }
    }
}

/// What was last said of a block, when it was not an approval.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BlockVerdict {
    pub verdict: Verdict,
    pub note: Option<String>,
    /// Seconds since 1970.
    pub at: i64,
}

/// Why a focused pass picked a block, and how long trueflow takes it to
/// read, in seconds.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadEstimate {
    pub seconds: u64,
    pub why: Vec<String>,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BlockView {
    pub hash: String,
    pub kind: String,
    /// The first line, counted from zero, and the line after the last. For
    /// a deleted block these are lines of the file before the change.
    pub start_line: usize,
    pub end_line: usize,
    pub change: BlockChange,
    pub text: String,
    /// `text` is only the start of the block.
    pub cut: bool,
    pub said: Option<BlockVerdict>,
    /// Present in a focused pass.
    pub reading: Option<ReadEstimate>,
}

/// Who is taken to have written a file of a review. What is known is which
/// session's edit tools wrote a file, not which wrote a block of it, and a
/// command a session ran writes files that no tool call names.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Owner {
    /// One session: the only one whose edit tools wrote the file, or the
    /// session under review when the commits are its own branch's and no
    /// tool is known to have written the file.
    Session { session: String },
    /// The edit tools of several sessions wrote the file; which of them
    /// wrote a block is not known.
    Shared { sessions: Vec<String> },
    /// The commits may hold any session's work, and no session's edit tools
    /// wrote the file.
    Unknown,
}

impl Owner {
    fn is(&self, candidate: &str) -> bool {
        matches!(self, Owner::Session { session } if session == candidate)
    }
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileView {
    pub path: String,
    pub language: String,
    pub owner: Owner,
    pub blocks: Vec<BlockView>,
}

/// What a focused pass comes to.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Focus {
    /// The reading time the pass was given: the plan's, or trueflow's own.
    pub budget_seconds: u64,
    /// The reading time of the blocks it picked.
    pub estimated_seconds: u64,
    /// Blocks without an approval that it does not list.
    pub left_out: usize,
}

/// The blocks of a session's work that have no approval, in the order
/// trueflow reads them.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BlockReview {
    pub scope: Scope,
    pub plan: Plan,
    /// What `trueflow review` was told in order to list this, after the
    /// words that only shape its output.
    pub asked: Vec<String>,
    /// The blocks may be other sessions' work as well as this one's.
    pub mixed: bool,
    /// Present when the plan asks for a focused pass.
    pub focus: Option<Focus>,
    /// Blocks listed, those left out of `files` included.
    pub pending: usize,
    /// Blocks left out of `files`, which holds the first [`BLOCKS_MAX`].
    pub omitted: usize,
    pub files: Vec<FileView>,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum Review {
    Ready(Box<BlockReview>),
    /// The session has made no commit.
    NoChanges {
        scope: Scope,
    },
    Unavailable(Unavailable),
}

pub struct Tools<'a> {
    pub git: &'a Path,
    pub trueflow: &'a Path,
}

/// The session whose work is under review.
pub struct Reviewed<'a> {
    pub session: &'a str,
    /// Root of the working tree it runs in.
    pub worktree: &'a str,
    /// When it started, as its transcript says.
    pub started: Option<&'a str>,
}

/// A session and the files its edit tools wrote, as absolute paths.
pub struct Writer<'a> {
    pub session: &'a str,
    /// It runs in the working tree under review, so a file it names
    /// through a symlink may still lie there.
    pub here: bool,
    pub files: &'a BTreeSet<String>,
}

struct Git<'a> {
    bin: &'a Path,
    root: &'a str,
}

impl Git<'_> {
    async fn run(&self, args: &[&str]) -> Result<Output, Unavailable> {
        let mut command = vec!["-C", self.root];
        command.extend_from_slice(args);
        run(self.bin, &command, None, None, GIT_LIMIT)
            .await
            .map_err(|why| Unavailable::failed(Program::Git, &why))
    }

    /// What a command printed, or `None` when it exited unsuccessfully,
    /// which is how the commands asked this way say no.
    async fn ask(&self, args: &[&str]) -> Result<Option<String>, Unavailable> {
        let output = self.run(args).await?;
        Ok(output.success.then(|| output.stdout.trim().to_owned()))
    }

    /// What a command printed; that it fails is a fault.
    async fn out(&self, args: &[&str]) -> Result<String, Unavailable> {
        let output = self.run(args).await?;
        if output.success {
            Ok(output.stdout.trim().to_owned())
        } else {
            Err(Unavailable::failed(Program::Git, &output.stderr))
        }
    }
}

/// Seconds since 1970 of an RFC 3339 time such as `2026-01-01T00:00:00.000Z`.
pub(crate) fn unix_seconds(time: &str) -> Option<i64> {
    let bytes = time.as_bytes();
    let shaped = bytes.len() >= 20
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && matches!(bytes[10], b'T' | b't' | b' ')
        && bytes[13] == b':'
        && bytes[16] == b':';
    if !shaped {
        return None;
    }
    let number = |from: usize, len: usize| -> Option<i64> {
        let digits = bytes.get(from..from + len)?;
        digits.iter().try_fold(0_i64, |sum, digit| {
            digit
                .is_ascii_digit()
                .then(|| sum * 10 + i64::from(digit - b'0'))
        })
    };
    let (year, month, day) = (number(0, 4)?, number(5, 2)?, number(8, 2)?);
    let (hour, minute, second) = (number(11, 2)?, number(14, 2)?, number(17, 2)?);
    let in_range = (1..=12).contains(&month)
        && (1..=31).contains(&day)
        && hour <= 23
        && minute <= 59
        && second <= 60;
    if !in_range {
        return None;
    }
    let mut zone = &bytes[19..];
    if let Some(fraction) = zone.strip_prefix(b".") {
        let digits = fraction.iter().take_while(|b| b.is_ascii_digit()).count();
        if digits == 0 {
            return None;
        }
        zone = &fraction[digits..];
    }
    let offset = match zone {
        b"Z" | b"z" => 0,
        [sign @ (b'+' | b'-'), _, _, b':', _, _] => {
            let from = bytes.len() - 5;
            let seconds = number(from, 2)? * 3_600 + number(from + 3, 2)? * 60;
            if *sign == b'+' { seconds } else { -seconds }
        }
        _ => return None,
    };
    // Days-from-civil, after Howard Hinnant's `days_from_civil`.
    let shifted_year = if month <= 2 { year - 1 } else { year };
    let era = shifted_year.div_euclid(400);
    let year_of_era = shifted_year.rem_euclid(400);
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    Some(days * 86_400 + hour * 3_600 + minute * 60 + second - offset)
}

/// The commits the session's branch has and no trunk has, when there are any.
async fn branch_basis(
    git: &Git<'_>,
    branch: Option<&str>,
    head: &Oid,
) -> Result<Option<Basis>, Unavailable> {
    if branch.is_none_or(|branch| TRUNKS.contains(&branch)) {
        return Ok(None);
    }
    let mut listing = vec!["for-each-ref", "--format=%(refname)"];
    listing.extend(TRUNK_REFS);
    let listed = git.out(&listing).await?;
    let trunks: Vec<&str> = listed.lines().filter(|line| !line.is_empty()).collect();
    let Some(first) = trunks.first() else {
        return Ok(None);
    };
    // Against all the trunks at once git answers with the newest commit
    // the branch shares with any of them, wherever it was branched from.
    let mut merge = vec!["merge-base", "HEAD"];
    merge.extend(&trunks);
    let base = git.ask(&merge).await?.as_deref().and_then(Oid::parse);
    let trunk = first
        .strip_prefix("refs/heads/")
        .or_else(|| first.strip_prefix("refs/remotes/"))
        .unwrap_or(first);
    // A branch that is merged has nothing of its own left: its work is
    // then told from the trunk's by when the session started.
    Ok(base.filter(|base| base != head).map(|base| Basis::Branch {
        trunk: trunk.to_owned(),
        base,
    }))
}

/// The commits made since the session started.
async fn start_basis(git: &Git<'_>, started: Option<&str>) -> Result<Basis, Unavailable> {
    let started = started
        .and_then(unix_seconds)
        .filter(|seconds| *seconds >= GIT_EPOCH_MIN)
        .ok_or(Unavailable::NoStart)?;
    let before = format!("--before={started}");
    let newest = git.out(&["rev-list", "-1", &before, "HEAD"]).await?;
    if newest.is_empty() {
        return Ok(Basis::NewRepository);
    }
    match Oid::parse(&newest) {
        Some(base) => Ok(Basis::SessionStart { base }),
        None => Err(Unavailable::failed(
            Program::Git,
            "rev-list did not print a commit id",
        )),
    }
}

/// Which commits of the working tree `git` is asked about are the work of
/// a session that started at `started`.
async fn scope(git: &Git<'_>, started: Option<&str>) -> Result<Scope, Unavailable> {
    let head = git
        .ask(&["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])
        .await?
        .as_deref()
        .and_then(Oid::parse)
        .ok_or(Unavailable::NoRepository)?;
    // Exits unsuccessfully when no branch is checked out.
    let branch = git
        .ask(&["symbolic-ref", "--quiet", "--short", "HEAD"])
        .await?
        .filter(|branch| !branch.is_empty());
    let basis = match branch_basis(git, branch.as_deref(), &head).await? {
        Some(basis) => basis,
        None => start_basis(git, started).await?,
    };
    Ok(Scope {
        worktree: git.root.to_owned(),
        branch,
        head,
        basis,
    })
}

fn unplanned(detail: String) -> Unavailable {
    Unavailable::Plan { detail }
}

/// The commit that `revision`, such as `HEAD~2`, names now.
async fn commit_named(git: &Git<'_>, revision: &str) -> Result<Oid, Unavailable> {
    // One revision, and nothing git would read as an option or a range.
    let plain = !revision.is_empty()
        && revision.len() <= REVISION_BYTES
        && !revision.starts_with('-')
        && !revision.contains("..")
        && revision
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_./~^@{}-".contains(&b));
    if !plain {
        return Err(unplanned(format!(
            "`{}` is not one git revision",
            clip(revision, 80)
        )));
    }
    let commit = format!("{revision}^{{commit}}");
    git.ask(&["rev-parse", "--verify", "--quiet", &commit])
        .await?
        .as_deref()
        .and_then(Oid::parse)
        .ok_or_else(|| unplanned(format!("`{revision}` names no commit here")))
}

#[derive(Clone, Copy)]
enum Entry {
    File,
    Folder,
}

/// The files or folders a plan names, each one the working tree has, or
/// had in the commit `before` that the plan's range starts from. A review
/// narrowed to a path that was never there lists nothing, and would look
/// as if all of it had been approved.
async fn named_paths(
    git: &Git<'_>,
    before: Option<&Oid>,
    stated: Vec<String>,
    entry: Entry,
) -> Result<Vec<TreePath>, Unavailable> {
    if stated.len() > PLAN_NAMES {
        return Err(unplanned(format!(
            "a plan names at most {PLAN_NAMES} files and as many folders"
        )));
    }
    let noun = match entry {
        Entry::File => "file",
        Entry::Folder => "folder",
    };
    let mut named: Vec<TreePath> = Vec::with_capacity(stated.len());
    for text in stated {
        let Some(path) = TreePath::parse(&text) else {
            return Err(unplanned(format!(
                "`{}` is not a path inside the working tree",
                clip(&text, 120)
            )));
        };
        let there =
            std::fs::metadata(Path::new(git.root).join(path.as_str())).is_ok_and(
                |found| match entry {
                    Entry::File => found.is_file(),
                    Entry::Folder => found.is_dir(),
                },
            );
        let known = there
            || match before {
                Some(commit) => {
                    let at = format!("{}:{}", commit.as_str(), path.as_str());
                    git.ask(&["cat-file", "-e", &at]).await?.is_some()
                }
                None => false,
            };
        if !known {
            return Err(unplanned(format!(
                "`{}` is not a {noun} in this working tree",
                path.as_str()
            )));
        }
        if !named.contains(&path) {
            named.push(path);
        }
    }
    Ok(named)
}

fn named_kinds(stated: Vec<String>) -> Result<Vec<BlockKind>, Unavailable> {
    if stated.len() > PLAN_NAMES {
        return Err(unplanned(format!(
            "a plan names at most {PLAN_NAMES} kinds of block"
        )));
    }

    let mut named: Vec<BlockKind> = Vec::with_capacity(stated.len());

    for text in stated {
        let kind = BlockKind::parse(&text)
            .ok_or_else(|| unplanned(format!("`{}` is not a kind of block", clip(&text, 60))))?;
        if !named.contains(&kind) {
            named.push(kind);
        }
    }
    Ok(named)
}

/// The plan that `stated` describes for the working tree of `scope`.
async fn resolve(git: &Git<'_>, scope: &Scope, stated: StatedPlan) -> Result<Plan, Unavailable> {
    let range = match stated.range {
        StatedRange::Session => Range::Session,
        StatedRange::Uncommitted => Range::Uncommitted,
        StatedRange::Everything => Range::Everything,
        StatedRange::Since { commit } => Range::Since {
            commit: commit_named(git, &commit).await?,
        },
    };
    // A file gone from the working tree may be one the range removes: it
    // is then in the commit the range starts from (or HEAD for uncommitted
    // deletions).
    let before = match (&range, &scope.basis) {
        (Range::Session, Basis::Branch { base, .. } | Basis::SessionStart { base }) => Some(base),
        (Range::Since { commit }, _) => Some(commit),
        (Range::Uncommitted, _) => Some(&scope.head),
        (Range::Session, Basis::NewRepository) | (Range::Everything, _) => None,
    };
    let files = named_paths(git, before, stated.files, Entry::File).await?;
    let dirs = named_paths(git, before, stated.dirs, Entry::Folder).await?;
    let only = named_kinds(stated.only)?;
    let exclude = named_kinds(stated.exclude)?;
    let pass = match stated.pass {
        StatedPass::Full => Pass::Full,
        StatedPass::Focused { budget_seconds } => {
            if budget_seconds.is_some_and(|seconds| !BUDGET_SECONDS.contains(&seconds)) {
                return Err(unplanned(
                    "a focused pass is given from 1 second to 60 minutes of reading".to_owned(),
                ));
            }
            Pass::Focused { budget_seconds }
        }
    };
    Ok(Plan {
        range,
        files,
        dirs,
        only,
        exclude,
        pass,
    })
}

/// What `trueflow review` is told, after the words that shape its output,
/// in order to list every block `plan` asks for of `scope`.
fn listing(scope: &Scope, plan: &Plan) -> Vec<String> {
    let head = scope.head.as_str();
    let range = match (&plan.range, &scope.basis) {
        (Range::Session, Basis::Branch { base, .. } | Basis::SessionStart { base }) => {
            Some(format!("rev:{}..{head}", base.as_str()))
        }
        (Range::Since { commit }, _) => Some(format!("rev:{}..{head}", commit.as_str())),
        (Range::Uncommitted, _) => Some("dirty".to_owned()),
        // All the working tree holds.
        (Range::Session, Basis::NewRepository) | (Range::Everything, _) => None,
    };
    let files = plan
        .files
        .iter()
        .map(|file| format!("file:{}", file.as_str()));
    let dirs = plan.dirs.iter().map(|dir| format!("dir:{}", dir.as_str()));
    let targets: Vec<String> = range.into_iter().chain(files).chain(dirs).collect();
    let mut told = Vec::new();
    if targets.is_empty() {
        // trueflow takes no target beside this; a file or a folder alone
        // already means the whole of it.
        told.push("--all".to_owned());
    }
    for target in targets {
        told.extend(["--target".to_owned(), target]);
    }
    for kind in &plan.only {
        told.extend(["--only".to_owned(), kind.as_str().to_owned()]);
    }
    for kind in &plan.exclude {
        told.extend(["--exclude".to_owned(), kind.as_str().to_owned()]);
    }
    told
}

/// What `trueflow review` is told besides, for the pass `plan` asks for.
fn pass_flags(plan: &Plan) -> Vec<String> {
    match plan.pass {
        Pass::Full => Vec::new(),
        Pass::Focused { budget_seconds } => {
            let mut told = vec!["--pass".to_owned(), "focused".to_owned()];
            if let Some(seconds) = budget_seconds {
                told.extend(["--budget".to_owned(), format!("{seconds}s")]);
            }
            told
        }
    }
}

/// Whether what a plan lists may be other sessions' work as well as the
/// reviewed session's: anything but its own work on a branch of its own.
fn mixed(basis: &Basis, own: bool) -> bool {
    match basis {
        Basis::Branch { .. } | Basis::NewRepository => !own,
        Basis::SessionStart { .. } => true,
    }
}

#[derive(Deserialize)]
struct WireBlock {
    hash: String,
    content: String,
    kind: String,
    start_line: usize,
    end_line: usize,
    #[serde(default)]
    change: BlockChange,
    /// Not printed with the block: a focused pass says it of its cards.
    #[serde(skip)]
    reading: Option<ReadEstimate>,
}

#[derive(Deserialize)]
struct WireFile {
    path: String,
    language: String,
    blocks: Vec<WireBlock>,
}

/// A block of a focused pass as `trueflow review --json --pass focused`
/// prints it.
#[derive(Deserialize)]
struct WireCard {
    path: String,
    fingerprint: String,
    kind: String,
    start_line: usize,
    end_line: usize,
    estimated_seconds: u64,
    why: Vec<String>,
    content: String,
}

#[derive(Deserialize)]
struct WireFocused {
    budget_seconds: u64,
    estimated_seconds: u64,
    remainder: usize,
    cards: Vec<WireCard>,
}

/// The blocks a focused pass picked, as files in the order the pass first
/// reads each, and what the pass comes to.
///
/// A card does not say whether it is a block's text or its removal that
/// is under review, and a verdict on the wrong one is recorded without
/// complaint. `full` is every block of the same listing, which does say;
/// a card it cannot place is a fault.
fn picked(full: Vec<WireFile>, pass: WireFocused) -> Result<(Vec<WireFile>, Focus), String> {
    let mut language: HashMap<String, String> = HashMap::new();
    let mut changes: HashMap<(String, String, usize, usize), Vec<BlockChange>> = HashMap::new();

    for file in full {
        for block in file.blocks {
            changes
                .entry((
                    file.path.clone(),
                    block.hash,
                    block.start_line,
                    block.end_line,
                ))
                .or_default()
                .push(block.change);
        }
        language.insert(file.path, file.language);
    }
    let focus = Focus {
        budget_seconds: pass.budget_seconds,
        estimated_seconds: pass.estimated_seconds,
        left_out: pass.remainder,
    };
    let mut files: Vec<WireFile> = Vec::new();
    for card in pass.cards {
        let place = (card.path, card.fingerprint, card.start_line, card.end_line);
        let change = match changes.get(&place).map(Vec::as_slice) {
            Some([change]) => *change,
            Some(_) => {
                return Err(format!(
                    "its focused pass does not say which block of `{}` it means",
                    place.0
                ));
            }
            None => {
                return Err(format!(
                    "its focused pass lists a block of `{}` that its full pass does not",
                    place.0
                ));
            }
        };
        let (path, hash, start_line, end_line) = place;
        let block = WireBlock {
            hash,
            content: card.content,
            kind: card.kind,
            start_line,
            end_line,
            change,
            reading: Some(ReadEstimate {
                seconds: card.estimated_seconds,
                why: card.why,
            }),
        };
        match files.iter_mut().find(|file| file.path == path) {
            Some(file) => file.blocks.push(block),
            None => files.push(WireFile {
                language: language.get(&path).cloned().unwrap_or_default(),
                path,
                blocks: vec![block],
            }),
        }
    }
    Ok((files, focus))
}

#[derive(Deserialize)]
struct WireTarget {
    kind: String,
    #[serde(default)]
    hash: Option<String>,
}

#[derive(Deserialize)]
struct WireRecord {
    target: WireTarget,
    check: String,
    verdict: Verdict,
    timestamp: i64,
    path_hint: Option<String>,
    note: Option<String>,
    /// Present when the record is about the block's removal.
    #[serde(default)]
    block_deletion: Option<IgnoredAny>,
}

/// What was last said of one block in one file, of its text or its removal.
struct Heard {
    path: String,
    change: BlockChange,
    said: BlockVerdict,
}

/// What was last said in review of each block, by the block's hash. `log`
/// is what `trueflow log --json --all` prints.
fn last_said(log: &str) -> Result<HashMap<String, Vec<Heard>>, serde_json::Error> {
    let records: Vec<WireRecord> = serde_json::from_str(log)?;
    let mut latest: HashMap<String, Vec<Heard>> = HashMap::new();
    for record in records {
        if record.check != "review" || record.target.kind != "block" {
            continue;
        }
        let (Some(hash), Some(path)) = (record.target.hash, record.path_hint) else {
            continue;
        };
        let change = match record.block_deletion {
            Some(_) => BlockChange::Deleted,
            None => BlockChange::Content,
        };
        let said = BlockVerdict {
            verdict: record.verdict,
            note: record.note.filter(|note| !note.trim().is_empty()),
            at: record.timestamp,
        };
        let heard = latest.entry(hash).or_default();
        match heard
            .iter_mut()
            .find(|held| held.path == path && held.change == change)
        {
            // The log is printed newest first, so of two records made in
            // one second the one met first is the later and stands.
            Some(held) if held.said.at < said.at => held.said = said,
            Some(_) => {}
            None => heard.push(Heard { path, change, said }),
        }
    }
    Ok(latest)
}

/// Each session's files that lie in the working tree `root`, as trueflow
/// names them, by session id so that the order sessions are listed in does
/// not decide who is named first.
fn written_here<'a>(root: &Path, writers: &[Writer<'a>]) -> Vec<(&'a str, BTreeSet<String>)> {
    let real_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let mut wrote: Vec<(&str, BTreeSet<String>)> = writers
        .iter()
        .map(|writer| {
            let files = writer
                .files
                .iter()
                .filter_map(|path| {
                    let path = Path::new(path);
                    if writer.here {
                        inside(root, &real_root, path)
                    } else {
                        path.strip_prefix(root).ok()?.to_str().map(str::to_owned)
                    }
                })
                .collect();
            (writer.session, files)
        })
        .filter(|(_, files): &(&str, BTreeSet<String>)| !files.is_empty())
        .collect();
    wrote.sort_by_key(|(session, _)| *session);
    wrote
}

/// Who wrote the file `path` of a review of `reviewed`. `mixed` says
/// whether the review may hold other sessions' work as well as its own.
fn owner_of(mixed: bool, reviewed: &str, wrote: &[(&str, BTreeSet<String>)], path: &str) -> Owner {
    let by: Vec<&str> = wrote
        .iter()
        .filter(|(_, files)| files.contains(path))
        .map(|(session, _)| *session)
        .collect();
    match by.as_slice() {
        [one] => Owner::Session {
            session: (*one).to_owned(),
        },
        // The work is the session's own, so what no tool is known to have
        // written, a command the session ran did.
        [] if !mixed => Owner::Session {
            session: reviewed.to_owned(),
        },
        [] => Owner::Unknown,
        several => Owner::Shared {
            sessions: several
                .iter()
                .map(|session| (*session).to_owned())
                .collect(),
        },
    }
}

/// What trueflow printed for one listing.
struct Printed<'a> {
    /// `review --json`: every block of the listing.
    full: &'a str,
    /// `review --json --pass focused`, when the plan asks for that pass.
    focused: Option<&'a str>,
    /// `log --json --all`.
    log: &'a str,
}

/// The queue trueflow printed when told `asked`, which is what `plan`
/// comes to for `scope`. `wrote` is what [`written_here`] gives. The error
/// says what of the output could not be read.
fn queue_of(
    scope: Scope,
    plan: Plan,
    asked: Vec<String>,
    reviewed: &str,
    printed: &Printed<'_>,
    wrote: &[(&str, BTreeSet<String>)],
) -> Result<BlockReview, String> {
    let unread = |err: serde_json::Error| format!("it printed what is not a review: {err}");
    let full: Vec<WireFile> = serde_json::from_str(printed.full).map_err(unread)?;
    let (listed, focus) = match printed.focused {
        Some(pass) => {
            let (files, focus) = picked(full, serde_json::from_str(pass).map_err(unread)?)?;
            (files, Some(focus))
        }
        None => (full, None),
    };
    let mixed = mixed(&scope.basis, plan.range.own());
    let mut listed: Vec<(Owner, WireFile)> = listed
        .into_iter()
        .map(|file| (owner_of(mixed, reviewed, wrote, &file.path), file))
        .collect();
    // Where other sessions' work may be listed too, the files that are the
    // session's are read first, each group in trueflow's order, so that a
    // cut queue keeps what is surely its own.
    if mixed {
        listed.sort_by_key(|(owner, _)| !owner.is(reviewed));
    }
    let heard = last_said(printed.log).map_err(unread)?;
    let pending: usize = listed.iter().map(|(_, file)| file.blocks.len()).sum();
    let mut room = BLOCKS_MAX;
    let mut files = Vec::new();
    for (owner, file) in listed {
        if room == 0 {
            break;
        }
        let mut blocks = Vec::new();
        for block in file.blocks.into_iter().take(room) {
            let cut = block.content.len() > TEXT_BYTES;
            let mut text = block.content;
            if cut {
                let mut end = TEXT_BYTES;
                while !text.is_char_boundary(end) {
                    end -= 1;
                }
                text.truncate(end);
            }
            // What the reviewer is waiting on is a rejection or a comment;
            // an approval of a block that is still listed is not shown.
            let said = heard
                .get(&block.hash)
                .and_then(|held| {
                    held.iter()
                        .find(|h| h.path == file.path && h.change == block.change)
                        .map(|h| h.said.clone())
                })
                .filter(|said| said.verdict != Verdict::Approved);
            blocks.push(BlockView {
                said,
                hash: block.hash,
                kind: block.kind,
                start_line: block.start_line,
                end_line: block.end_line,
                change: block.change,
                text,
                cut,
                reading: block.reading,
            });
        }
        room -= blocks.len();
        if !blocks.is_empty() {
            files.push(FileView {
                owner,
                path: file.path,
                language: file.language,
                blocks,
            });
        }
    }

    Ok(BlockReview {
        scope,
        plan,
        asked,
        mixed,
        focus,
        pending,
        omitted: pending - (BLOCKS_MAX - room),
        files,
    })
}

/// What a trueflow command printed, or why it did not finish.
async fn trueflow_out(trueflow: &Path, worktree: &str, args: &[&str]) -> Result<String, String> {
    let mut command = NO_LOG_FILE.to_vec();
    command.extend_from_slice(args);
    let output = run(
        trueflow,
        &command,
        None,
        Some(Path::new(worktree)),
        TRUEFLOW_LIMIT,
    )
    .await?;
    if output.success {
        Ok(output.stdout)
    } else {
        Err(reason(&output.stderr))
    }
}

async fn queue(
    trueflow: &Path,
    scope: Scope,
    plan: Plan,
    reviewed: &str,
    wrote: &[(&str, BTreeSet<String>)],
) -> Result<BlockReview, Unavailable> {
    let told = listing(&scope, &plan);
    let pass = pass_flags(&plan);
    let full: Vec<&str> = ["review", "--json"]
        .into_iter()
        .chain(told.iter().map(String::as_str))
        .collect();
    let focused: Option<Vec<&str>> = match plan.pass {
        Pass::Full => None,
        Pass::Focused { .. } => Some(
            full.iter()
                .copied()
                .chain(pass.iter().map(String::as_str))
                .collect(),
        ),
    };
    let root = scope.worktree.as_str();
    let (review, log, picked) = tokio::join!(
        trueflow_out(trueflow, root, &full),
        trueflow_out(trueflow, root, &["log", "--json", "--all"]),
        async {
            match &focused {
                Some(args) => trueflow_out(trueflow, root, args).await.map(Some),
                None => Ok(None),
            }
        },
    );
    let failed = |detail: String| Unavailable::Failed {
        program: Program::Trueflow,
        detail,
    };
    let (review, log, picked) = (
        review.map_err(failed)?,
        log.map_err(failed)?,
        picked.map_err(failed)?,
    );
    let printed = Printed {
        full: &review,
        focused: picked.as_deref(),
        log: &log,
    };
    let asked = told.into_iter().chain(pass).collect();
    queue_of(scope, plan, asked, reviewed, &printed, wrote).map_err(failed)
}

/// `path` as trueflow names it, relative to the working tree `root`, when
/// it lies inside. A tool may name a file through a symlink that git's name
/// for the root does not go through, so a path that does not start with
/// the root is resolved, against `real_root`, before it is given up.
fn inside(root: &Path, real_root: &Path, path: &Path) -> Option<String> {
    if let Ok(within) = path.strip_prefix(root) {
        return within.to_str().map(str::to_owned);
    }
    let real = std::fs::canonicalize(path).ok().or_else(|| {
        // A file that is gone still has a folder that can be resolved.
        let folder = std::fs::canonicalize(path.parent()?).ok()?;
        Some(folder.join(path.file_name()?))
    })?;
    real.strip_prefix(real_root)
        .ok()?
        .to_str()
        .map(str::to_owned)
}

/// The review of the work of `reviewed`, narrowed as `stated` asks.
/// `writers` are the sessions whose edit tools may have written the files
/// it lists.
pub async fn review(
    tools: &Tools<'_>,
    reviewed: &Reviewed<'_>,
    writers: &[Writer<'_>],
    stated: StatedPlan,
) -> Review {
    let git = Git {
        bin: tools.git,
        root: reviewed.worktree,
    };
    let scope = match scope(&git, reviewed.started).await {
        Ok(scope) => scope,
        Err(why) => return Review::Unavailable(why),
    };
    let plan = match resolve(&git, &scope, stated).await {
        Ok(plan) => plan,
        Err(why) => return Review::Unavailable(why),
    };
    if plan.range == Range::Session
        && let Basis::SessionStart { base } = &scope.basis
        && *base == scope.head
    {
        return Review::NoChanges { scope };
    }
    let wrote = written_here(Path::new(reviewed.worktree), writers);
    match queue(tools.trueflow, scope, plan, reviewed.session, &wrote).await {
        Ok(queue) => Review::Ready(Box::new(queue)),
        Err(why) => Review::Unavailable(why),
    }
}

/// Pending block count for the background review queue, without running
/// `trueflow log` or resolving per-file session ownership.
pub struct BlockCount {
    pub scope: Scope,
    pub pending: usize,
    pub lines: u64,
}

/// Outcome of counting pending review blocks for one session.
pub enum CountOutcome {
    Ready(BlockCount),
    NoChanges,
    TrueflowFailed { scope: Scope, detail: String },
    Unavailable,
}

/// Counts pending blocks of `reviewed`'s default session review using only
/// `git` scope resolution and `trueflow review --json`.
pub async fn count_blocks(tools: &Tools<'_>, reviewed: &Reviewed<'_>) -> CountOutcome {
    let git = Git {
        bin: tools.git,
        root: reviewed.worktree,
    };

    let Ok(scope) = scope(&git, reviewed.started).await else {
        return CountOutcome::Unavailable;
    };

    if let Basis::SessionStart { base } = &scope.basis
        && *base == scope.head
    {
        return CountOutcome::NoChanges;
    }

    let plan = Plan {
        range: Range::Session,
        files: Vec::new(),
        dirs: Vec::new(),
        only: Vec::new(),
        exclude: Vec::new(),
        pass: Pass::Full,
    };
    let told = listing(&scope, &plan);
    let args: Vec<&str> = ["review", "--json"]
        .into_iter()
        .chain(told.iter().map(String::as_str))
        .collect();
    let stdout = match trueflow_out(tools.trueflow, scope.worktree.as_str(), &args).await {
        Ok(out) => out,
        Err(detail) => return CountOutcome::TrueflowFailed { scope, detail },
    };
    let files: Vec<WireFile> = match serde_json::from_str(&stdout) {
        Ok(files) => files,
        Err(err) => {
            return CountOutcome::TrueflowFailed {
                scope,
                detail: format!("it printed what is not a review: {err}"),
            };
        }
    };
    let (pending, lines) = files.iter().flat_map(|file| &file.blocks).fold(
        (0usize, 0u64),
        |(count, total_lines), block| {
            let block_lines = block.end_line.saturating_sub(block.start_line).max(1) as u64;
            (count + 1, total_lines.saturating_add(block_lines))
        },
    );

    CountOutcome::Ready(BlockCount {
        scope,
        pending,
        lines,
    })
}

/// Which commits of the working tree `reviewed` runs in are its work.
pub async fn scope_of(git: &Path, reviewed: &Reviewed<'_>) -> Result<Scope, Unavailable> {
    let git = Git {
        bin: git,
        root: reviewed.worktree,
    };
    scope(&git, reviewed.started).await
}

/// Who wrote the file `path` of the working tree `reviewed` runs in, as a
/// review of it would say now; without a `path`, who wrote what no file
/// names. `own` is whether that review reads the session's own work, as
/// [`StatedPlan::own`] says of its plan. When the commits that are its
/// work cannot be told, neither can the owner.
pub async fn owner(
    git: &Path,
    reviewed: &Reviewed<'_>,
    writers: &[Writer<'_>],
    own: bool,
    path: Option<&str>,
) -> Owner {
    let git = Git {
        bin: git,
        root: reviewed.worktree,
    };
    let Ok(scope) = scope(&git, reviewed.started).await else {
        return Owner::Unknown;
    };
    let mixed = mixed(&scope.basis, own);
    match path {
        Some(path) => {
            let wrote = written_here(Path::new(reviewed.worktree), writers);
            owner_of(mixed, reviewed.session, &wrote, path)
        }
        // No tool call names what has no file, so only work that is the
        // session's own has an owner.
        None if mixed => Owner::Unknown,
        None => Owner::Session {
            session: reviewed.session.to_owned(),
        },
    }
}

/// A file the session's commits change.
#[derive(Debug, PartialEq, Eq)]
pub struct ChangedFile {
    pub path: String,
    /// Lines added and removed, where git counts them: it does not for a
    /// file that is not text.
    pub lines: Option<(u64, u64)>,
    pub owner: Owner,
}

/// What a model is told of a session's work, so that it can read a
/// reviewer's words against it.
#[derive(Debug, PartialEq, Eq)]
pub struct Brief {
    pub scope: Scope,
    /// The files the session's commits change, the most changed first, at
    /// most [`BRIEF_FILES`] of them.
    pub changed: Vec<ChangedFile>,
    /// Changed files left out of `changed`.
    pub more: usize,
    /// Tracked files with changes not yet committed.
    pub uncommitted: usize,
}

/// The brief of the work of `reviewed`. `uncommitted` is taken as given:
/// the daemon counts it when it samples the working tree, and asking git
/// again here would only contend with the session for the index.
pub async fn brief(
    git: &Path,
    reviewed: &Reviewed<'_>,
    writers: &[Writer<'_>],
    uncommitted: usize,
) -> Result<Brief, Unavailable> {
    let git = Git {
        bin: git,
        root: reviewed.worktree,
    };
    let scope = scope(&git, reviewed.started).await?;
    // Each record ends in a NUL, so that a path is printed as it is.
    let (records, counted) = match &scope.basis {
        Basis::Branch { base, .. } | Basis::SessionStart { base } => {
            let diff = [
                "diff",
                "--numstat",
                "-z",
                "--no-renames",
                base.as_str(),
                scope.head.as_str(),
            ];
            (git.out(&diff).await?, true)
        }
        // No commit is older than the session: every file is its work.
        Basis::NewRepository => (git.out(&["ls-files", "-z"]).await?, false),
    };
    let wrote = written_here(Path::new(reviewed.worktree), writers);
    let mixed = mixed(&scope.basis, true);
    let mut changed: Vec<ChangedFile> = records
        .split('\0')
        .map(|record| record.trim_matches('\n'))
        .filter(|record| !record.is_empty())
        .filter_map(|record| {
            let (lines, path) = if counted {
                // `added<TAB>removed<TAB>path`, with `-` for a count
                // git does not make.
                let mut parts = record.splitn(3, '\t');
                let (added, removed) = (parts.next()?, parts.next()?);
                (added.parse().ok().zip(removed.parse().ok()), parts.next()?)
            } else {
                (None, record)
            };

            Some(ChangedFile {
                owner: owner_of(mixed, reviewed.session, &wrote, path),
                path: path.to_owned(),
                lines,
            })
        })
        .collect();
    let all = changed.len();
    // Stable, so files that changed as much stay in git's order, by path.
    changed.sort_by_key(|file| {
        std::cmp::Reverse(file.lines.map_or(0, |(added, removed)| added + removed))
    });
    changed.truncate(BRIEF_FILES);
    Ok(Brief {
        more: all - changed.len(),
        changed,
        uncommitted,
        scope,
    })
}

/// The plan that `stated` describes for the working tree of `scope`, each
/// part checked against it. A plan that cannot be followed there is
/// [`Unavailable::Plan`].
pub async fn plan(git: &Path, scope: &Scope, stated: StatedPlan) -> Result<Plan, Unavailable> {
    let git = Git {
        bin: git,
        root: &scope.worktree,
    };
    resolve(&git, scope, stated).await
}

/// A verdict on one block as the page states it: the block's place as the
/// review that listed it gave it, and what the reviewer says.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarkRequest {
    pub fingerprint: String,
    pub path: String,
    pub start_line: usize,
    pub end_line: usize,
    pub kind: String,
    #[serde(default)]
    pub change: BlockChange,
    /// The commit the review was made against.
    pub head: String,
    pub verdict: Verdict,
    #[serde(default)]
    pub note: Option<String>,
}

/// The note of a verdict as it is kept: trimmed, and absent when it says
/// nothing. A rejection or a comment needs one, since it is what the
/// session is told.
pub fn stated_note(verdict: Verdict, note: Option<String>) -> Result<Option<String>, &'static str> {
    let note = note
        .map(|note| note.trim().to_owned())
        .filter(|note| !note.is_empty());
    if note
        .as_ref()
        .is_some_and(|note| note.chars().count() > NOTE_CHARS)
    {
        return Err("a note holds at most 8000 characters");
    }
    if verdict != Verdict::Approved && note.is_none() {
        return Err("a rejection or a comment says why in a note");
    }
    Ok(note)
}

/// A [`MarkRequest`] whose parts are each what `trueflow mark` and a
/// message to the session can be given.
#[derive(Debug, PartialEq, Eq)]
pub struct Mark {
    fingerprint: String,
    path: String,
    start_line: usize,
    end_line: usize,
    kind: String,
    change: BlockChange,
    head: Oid,
    verdict: Verdict,
    note: Option<String>,
}

impl Mark {
    pub fn parse(request: MarkRequest) -> Result<Mark, &'static str> {
        if request.fingerprint.len() != 64 || !is_lower_hex(&request.fingerprint) {
            return Err("a block is named by 64 hex digits");
        }
        let path = TreePath::parse(&request.path)
            .ok_or("a block's file is a path inside the working tree")?;
        if request.end_line < request.start_line {
            return Err("a block ends at or after the line it starts on");
        }

        let kind = BlockKind::parse(&request.kind).ok_or("a block's kind is one word")?;
        let head = Oid::parse(&request.head).ok_or("the reviewed commit is a full commit id")?;
        let note = stated_note(request.verdict, request.note)?;
        Ok(Mark {
            fingerprint: request.fingerprint,
            path: path.0,
            start_line: request.start_line,
            end_line: request.end_line,
            kind: kind.0,
            change: request.change,
            head,
            verdict: request.verdict,
            note,
        })
    }

    /// The file the block is in, as trueflow names it.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// What a session is sent about the block: where it is and what was
    /// said. It does not say whose the block is, since it may go to a
    /// session the reviewer picked. An approval says nothing.
    pub fn feedback(&self) -> Option<String> {
        let note = match self.verdict {
            Verdict::Approved => return None,
            Verdict::Rejected | Verdict::Comment => self.note.as_deref()?,
        };
        // trueflow counts lines from zero and names the line after the last.
        let first_line = self.start_line.saturating_add(1);
        let lines = if self.end_line <= first_line {
            format!("line {first_line}")
        } else {
            format!("lines {first_line}-{}", self.end_line)
        };
        let commit = &self.head.as_str()[..12];
        let (place, verdict) = match self.change {
            BlockChange::Content => (
                format!(
                    "`{}`, {lines} ({}), as of commit {commit}",
                    self.path, self.kind
                ),
                format!("Verdict: {}", self.verdict.word()),
            ),
            BlockChange::Deleted => (
                format!(
                    "`{}`, {lines} ({}) before commit {commit}, which removes them",
                    self.path, self.kind
                ),
                format!("Verdict on the removal: {}", self.verdict.word()),
            ),
        };
        Some(format!(
            "Review feedback from trueflow, by way of Switchboard.\n\n\
             {place}\n{verdict}\n\n{note}"
        ))
    }
}

/// Records `mark` in the review store of `worktree`.
pub async fn mark(trueflow: &Path, worktree: &str, mark: &Mark) -> Result<(), String> {
    // Each value rides in its flag's own argument, so a note or a path that
    // starts with a dash is not read as a flag.
    let mut args = vec![
        "mark".to_owned(),
        format!("--fingerprint={}", mark.fingerprint),
        format!("--verdict={}", mark.verdict.word()),
        format!("--path={}", mark.path),
        format!("--line={}", mark.start_line),
        "--quiet".to_owned(),
    ];
    if let Some(note) = &mark.note {
        args.push(format!("--note={note}"));
    }

    if mark.change == BlockChange::Deleted {
        args.push(format!("--deleted-in={}", mark.head.as_str()));
    }
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    trueflow_out(trueflow, worktree, &args)
        .await
        .map(drop)
        .map_err(|why| format!("trueflow did not record it: {why}"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn queue_of_preserves_prior_verdict_across_duplicate_identical_blocks() {
        let head = Oid::parse(&"c".repeat(40)).unwrap();
        let dup_hash = "1".repeat(64);
        let ok_hash = "2".repeat(64);
        let full = json!([{
            "path": "src/lib.rs",
            "language": "rust",
            "blocks": [
                {
                    "hash": dup_hash,
                    "content": "fn guard() { return; }",
                    "kind": "function",
                    "start_line": 10,
                    "end_line": 11,
                    "change": "content"
                },
                {
                    "hash": dup_hash,
                    "content": "fn guard() { return; }",
                    "kind": "function",
                    "start_line": 40,
                    "end_line": 41,
                    "change": "content"
                },
                {
                    "hash": ok_hash,
                    "content": "fn helper() {}",
                    "kind": "function",
                    "start_line": 50,
                    "end_line": 51,
                    "change": "content"
                }
            ]
        }])
        .to_string();
        let log = json!([
            {
                "target": { "kind": "block", "hash": dup_hash },
                "check": "review",
                "verdict": "rejected",
                "timestamp": 1_700_000_000,
                "path_hint": "src/lib.rs",
                "note": "fix duplicated guard"
            },
            {
                "target": { "kind": "block", "hash": ok_hash },
                "check": "review",
                "verdict": "approved",
                "timestamp": 1_700_000_001,
                "path_hint": "src/lib.rs",
                "note": null
            }
        ])
        .to_string();
        let scope = Scope {
            worktree: "/wt/repo".into(),
            branch: Some("feat/dup".into()),
            head: head.clone(),
            basis: Basis::Branch {
                trunk: "main".into(),
                base: head,
            },
        };
        let plan = Plan {
            range: Range::Session,
            files: Vec::new(),
            dirs: Vec::new(),
            only: Vec::new(),
            exclude: Vec::new(),
            pass: Pass::Full,
        };
        let printed = Printed {
            full: &full,
            focused: None,
            log: &log,
        };

        let queue = queue_of(scope, plan, Vec::new(), "s1", &printed, &[]).unwrap();
        assert_eq!(queue.files.len(), 1);
        let blocks = &queue.files[0].blocks;
        assert_eq!(blocks.len(), 3);
        let expected = Some(BlockVerdict {
            verdict: Verdict::Rejected,
            note: Some("fix duplicated guard".into()),
            at: 1_700_000_000,
        });
        assert_eq!(blocks[0].said, expected);
        assert_eq!(blocks[1].said, expected);
        assert_eq!(blocks[2].said, None);
    }
}

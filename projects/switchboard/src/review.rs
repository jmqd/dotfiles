//! Reviews of what a session changed, asked of `trueflow`.
//!
//! trueflow owns a review: the blocks a change is made of, the order they
//! are read in, and what was said of each. This module decides which commits
//! are a session's work, asks trueflow for the blocks in them that have no
//! approval, and records a verdict through it. No verdict is stored here.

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
pub enum Change {
    #[default]
    Content,
    Deleted,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Program {
    Git,
    Trueflow,
}

/// Why there is no review to show. Each is a state of the session's folder
/// or of the tools, not a fault in the request.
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
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Said {
    pub verdict: Verdict,
    pub note: Option<String>,
    /// Seconds since 1970.
    pub at: i64,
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
    pub change: Change,
    pub text: String,
    /// `text` is only the start of the block.
    pub cut: bool,
    pub said: Option<Said>,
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

/// The blocks of a session's work that have no approval, in the order
/// trueflow reads them.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Queue {
    pub scope: Scope,
    /// Blocks without an approval, those left out of `files` included.
    pub pending: usize,
    /// Blocks left out of `files`, which holds the first [`BLOCKS_MAX`].
    pub omitted: usize,
    pub files: Vec<FileView>,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum Review {
    Ready(Queue),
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
fn unix_seconds(time: &str) -> Option<i64> {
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

/// Which commits of `worktree` are the work of a session that started at
/// `started`.
async fn scope(git: &Path, worktree: &str, started: Option<&str>) -> Result<Scope, Unavailable> {
    let git = Git {
        bin: git,
        root: worktree,
    };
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
    let basis = match branch_basis(&git, branch.as_deref(), &head).await? {
        Some(basis) => basis,
        None => start_basis(&git, started).await?,
    };
    Ok(Scope {
        worktree: worktree.to_owned(),
        branch,
        head,
        basis,
    })
}

#[derive(Deserialize)]
struct WireBlock {
    hash: String,
    content: String,
    kind: String,
    start_line: usize,
    end_line: usize,
    #[serde(default)]
    change: Change,
}

#[derive(Deserialize)]
struct WireFile {
    path: String,
    language: String,
    blocks: Vec<WireBlock>,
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
    change: Change,
    said: Said,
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
            Some(_) => Change::Deleted,
            None => Change::Content,
        };
        let said = Said {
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

/// Who wrote the file `path` of a review of `reviewed` made on `basis`.
fn owner_of(
    basis: &Basis,
    reviewed: &str,
    wrote: &[(&str, BTreeSet<String>)],
    path: &str,
) -> Owner {
    let by: Vec<&str> = wrote
        .iter()
        .filter(|(_, files)| files.contains(path))
        .map(|(session, _)| *session)
        .collect();
    match (by.as_slice(), basis) {
        ([one], _) => Owner::Session {
            session: (*one).to_owned(),
        },
        // The commits are the session's own, so what no tool is known to
        // have written, a command the session ran did.
        ([], Basis::Branch { .. } | Basis::NewRepository) => Owner::Session {
            session: reviewed.to_owned(),
        },
        ([], Basis::SessionStart { .. }) => Owner::Unknown,
        (several, _) => Owner::Shared {
            sessions: several
                .iter()
                .map(|session| (*session).to_owned())
                .collect(),
        },
    }
}

/// The queue trueflow printed for `scope`. `review` is the output of
/// `trueflow review --json`, `log` that of `trueflow log --json --all`, and
/// `wrote` what [`written_here`] gives.
fn queue_of(
    scope: Scope,
    reviewed: &str,
    review: &str,
    log: &str,
    wrote: &[(&str, BTreeSet<String>)],
) -> Result<Queue, serde_json::Error> {
    let listed: Vec<WireFile> = serde_json::from_str(review)?;
    let mut listed: Vec<(Owner, WireFile)> = listed
        .into_iter()
        .map(|file| (owner_of(&scope.basis, reviewed, wrote, &file.path), file))
        .collect();
    // Commits taken only because they were made since the session started
    // may hold another session's work. The files that are the session's
    // are read first, each group in trueflow's order, so that a cut queue
    // keeps what is surely its own.
    if matches!(scope.basis, Basis::SessionStart { .. }) {
        listed.sort_by_key(|(owner, _)| !owner.is(reviewed));
    }
    let mut heard = last_said(log)?;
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
                .get_mut(&block.hash)
                .and_then(|held| {
                    let at = held
                        .iter()
                        .position(|h| h.path == file.path && h.change == block.change)?;
                    Some(held.swap_remove(at).said)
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
    Ok(Queue {
        scope,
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
    reviewed: &str,
    wrote: &[(&str, BTreeSet<String>)],
) -> Result<Queue, Unavailable> {
    let range = match &scope.basis {
        Basis::Branch { base, .. } | Basis::SessionStart { base } => {
            Some(format!("rev:{}..{}", base.as_str(), scope.head.as_str()))
        }
        Basis::NewRepository => None,
    };
    let listing: Vec<&str> = match &range {
        Some(range) => vec!["review", "--json", "--target", range],
        None => vec!["review", "--json", "--all"],
    };
    let (review, log) = tokio::join!(
        trueflow_out(trueflow, &scope.worktree, &listing),
        trueflow_out(trueflow, &scope.worktree, &["log", "--json", "--all"]),
    );
    let failed = |detail: String| Unavailable::Failed {
        program: Program::Trueflow,
        detail,
    };
    let (review, log) = (review.map_err(failed)?, log.map_err(failed)?);
    queue_of(scope, reviewed, &review, &log, wrote)
        .map_err(|err| failed(format!("it printed what is not a review: {err}")))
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

/// The review of the work of `reviewed`. `writers` are the sessions whose
/// edit tools may have written the files of its commits.
pub async fn review(tools: &Tools<'_>, reviewed: &Reviewed<'_>, writers: &[Writer<'_>]) -> Review {
    let scope = match scope(tools.git, reviewed.worktree, reviewed.started).await {
        Ok(scope) => scope,
        Err(why) => return Review::Unavailable(why),
    };
    if let Basis::SessionStart { base } = &scope.basis
        && *base == scope.head
    {
        return Review::NoChanges { scope };
    }
    let wrote = written_here(Path::new(reviewed.worktree), writers);
    match queue(tools.trueflow, scope, reviewed.session, &wrote).await {
        Ok(queue) => Review::Ready(queue),
        Err(why) => Review::Unavailable(why),
    }
}

/// Who wrote the file `path` of the working tree `reviewed` runs in, as its
/// review would say now. When the commits that are its work cannot be
/// told, neither can the owner.
pub async fn owner(
    git: &Path,
    reviewed: &Reviewed<'_>,
    writers: &[Writer<'_>],
    path: &str,
) -> Owner {
    let Ok(scope) = scope(git, reviewed.worktree, reviewed.started).await else {
        return Owner::Unknown;
    };
    let wrote = written_here(Path::new(reviewed.worktree), writers);
    owner_of(&scope.basis, reviewed.session, &wrote, path)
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
    pub change: Change,
    /// The commit the review was made against.
    pub head: String,
    pub verdict: Verdict,
    #[serde(default)]
    pub note: Option<String>,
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
    change: Change,
    head: Oid,
    verdict: Verdict,
    note: Option<String>,
}

impl Mark {
    pub fn parse(request: MarkRequest) -> Result<Mark, &'static str> {
        if request.fingerprint.len() != 64 || !is_lower_hex(&request.fingerprint) {
            return Err("a block is named by 64 hex digits");
        }
        let path = Path::new(&request.path);
        let plain = !request.path.is_empty()
            && request.path.len() <= PATH_BYTES
            && !request.path.chars().any(char::is_control)
            && path
                .components()
                .all(|part| matches!(part, std::path::Component::Normal(_)));
        if !plain {
            return Err("a block's file is a path inside the working tree");
        }
        if request.end_line < request.start_line {
            return Err("a block ends at or after the line it starts on");
        }
        let named = (1..=40).contains(&request.kind.len())
            && request.kind.bytes().all(|b| b.is_ascii_alphanumeric());
        if !named {
            return Err("a block's kind is one word");
        }
        let head = Oid::parse(&request.head).ok_or("the reviewed commit is a full commit id")?;
        let note = request
            .note
            .map(|note| note.trim().to_owned())
            .filter(|note| !note.is_empty());
        if note
            .as_ref()
            .is_some_and(|note| note.chars().count() > NOTE_CHARS)
        {
            return Err("a note holds at most 8000 characters");
        }
        if request.verdict != Verdict::Approved && note.is_none() {
            return Err("a rejection or a comment says why in a note");
        }
        Ok(Mark {
            fingerprint: request.fingerprint,
            path: request.path,
            start_line: request.start_line,
            end_line: request.end_line,
            kind: request.kind,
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
        let lines = if self.end_line <= self.start_line + 1 {
            format!("line {}", self.start_line + 1)
        } else {
            format!("lines {}-{}", self.start_line + 1, self.end_line)
        };
        let commit = &self.head.as_str()[..12];
        let (place, verdict) = match self.change {
            Change::Content => (
                format!(
                    "`{}`, {lines} ({}), as of commit {commit}",
                    self.path, self.kind
                ),
                format!("Verdict: {}", self.verdict.word()),
            ),
            Change::Deleted => (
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
    if mark.change == Change::Deleted {
        args.push(format!("--deleted-in={}", mark.head.as_str()));
    }
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    trueflow_out(trueflow, worktree, &args)
        .await
        .map(drop)
        .map_err(|why| format!("trueflow did not record it: {why}"))
}

//! The review queue: what of each open session's work waits to be read,
//! and the leverage readings of it.
//!
//! Two things are worked out in the background, never while a request
//! waits. A scan says what a session's commits come to: git and trueflow
//! are asked, no model is. A reading has models pick the decisions in them
//! that a human should judge; see [`crate::leverage`]. The daemon's loop
//! hands out both kinds of work from here and brings back what came of
//! them, so all of it is one task's to change. Readings are kept in the
//! store, by the change they are of. Scans are not: they are made again.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::engine::{Activity, Liveness, SessionView, Snapshot, unix_seconds};
use crate::leverage::{
    self, FailedRetry, FlagVerdict, LeverageRecord, LeverageRun, Outcome, ReaderReply, Readers,
    ReviewTarget, SettledFlag,
};
use crate::review::{self, BlockCount, CountOutcome, Reviewed, Tools};
use crate::store::{self, Store};

/// Scans under way at most, so that a daemon with many sessions does not
/// start as many trueflow processes at once.
const SCANS_AT_ONCE: usize = 3;
/// How long a count of blocks is trusted. A verdict given outside the
/// page, in trueflow's own interface, shows up once this has passed.
const SCAN_TTL: Duration = Duration::from_secs(5 * 60);
/// How long a session must have been quiet before its work is read without
/// being asked: a session that is answered at once makes its reading moot.
const QUIET_MILLIS: u64 = 3 * 60 * 1000;
/// How long after work was read it is left alone, unless a reading is
/// asked for. A session that commits before every pause would otherwise be
/// read at each of them, and every reading is paid for.
const READ_SPACING_SECONDS: i64 = 30 * 60;
/// trueflow's own measure of a block: a look, and each of its lines.
const SECONDS_A_BLOCK: u64 = 10;
const SECONDS_A_LINE: u64 = 2;

/// How the queue is kept, as the daemon was started.
#[derive(Clone, Debug)]
pub struct Settings {
    /// Look at open sessions' commits in the background. Without it the
    /// queue stays empty, and a reading is made only when asked for.
    pub scan: bool,
    /// Who reads. None turns readings off.
    pub readers: Option<Arc<Readers>>,
    /// Read a session's own work once it has gone quiet, without being
    /// asked.
    pub auto: bool,
}

/// What trueflow says is left to read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum Blocks {
    /// Blocks without an approval, and about how long they take to read.
    Counted { pending: usize, seconds: u64 },
    /// trueflow did not say; `why` is what it printed.
    Unknown { why: String },
}

/// The size of a change, as git counts it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffStat {
    pub files: u64,
    pub added: u64,
    pub removed: u64,
}

/// What a session's commits come to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionWork {
    /// The commits, as a reading of all of them names them.
    pub subject: ReviewTarget,
    pub branch: Option<String>,
    /// The commits may hold other sessions' work as well: the session has
    /// no branch of its own.
    pub mixed: bool,
    /// Absent when git did not say.
    pub commits: Option<u64>,
    pub changed: Option<DiffStat>,
    pub blocks: Blocks,
}

/// The reading of a session's work, at a glance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum ReviewBadge {
    /// The daemon was started without models that read.
    Off,
    Unread,
    Waiting,
    Reading,
    /// `open` of its `flags` have no answer.
    Ready {
        flags: usize,
        open: usize,
    },
    Empty,
    TooLarge,
    Failed,
}

/// A session with work that waits to be read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub session: String,
    #[serde(flatten)]
    pub work: SessionWork,
    pub reading: ReviewBadge,
}

impl Entry {
    /// Whether the work is the session's own and the session has stopped:
    /// the moment to say that there is something to read.
    pub fn due(&self, session: &SessionView) -> bool {
        !self.work.mixed && matches!(session.activity, Activity::Idle | Activity::WaitingOnUser)
    }

    /// What waits, in one line.
    pub fn summary(&self) -> String {
        let count = |n: u64, one: &str| format!("{n} {one}{}", if n == 1 { "" } else { "s" });
        let mut parts = Vec::new();

        if let ReviewBadge::Ready { open, .. } = self.reading
            && open > 0
        {
            parts.push(format!("{} to answer", count(open as u64, "decision")));
        }
        match &self.work.blocks {
            Blocks::Counted { pending, seconds } if *pending > 0 => {
                let time = match *seconds {
                    seconds if seconds < 90 => format!("{seconds} s"),
                    seconds if seconds < 90 * 60 => format!("{} min", (seconds + 30) / 60),
                    seconds if seconds < 48 * 3600 => format!("{} h", (seconds + 1800) / 3600),
                    seconds => format!("{} days", (seconds + 43_200) / 86_400),
                };
                parts.push(format!("{}, about {time}", count(*pending as u64, "block")));
            }
            Blocks::Counted { .. } => {}
            // trueflow gave no count, so git's is all there is.
            Blocks::Unknown { .. } => {
                let commits = self.work.commits.map(|n| count(n, "commit"));
                let files = self
                    .work
                    .changed
                    .map(|changed| count(changed.files, "file"));
                let size: Vec<String> = commits.into_iter().chain(files).collect();
                parts.push(if size.is_empty() {
                    "commits to review".to_owned()
                } else {
                    size.join(", ")
                });
            }
        }
        parts.join(" · ")
    }
}

/// What decides when a session's commits are looked at again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanKey {
    worktree: String,
    branch: Option<String>,
    head: Option<String>,
    started: Option<String>,
}

struct Scanned {
    key: ScanKey,
    at: Instant,
    /// A verdict was recorded since: the count of blocks is out of date.
    /// The scan stays on show until the next one takes its place, so that
    /// a session does not leave the queue and come back.
    stale: bool,
    /// None when the session has no commits that are its work, or nothing
    /// says which are.
    work: Option<SessionWork>,
}

/// A reading to make.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Job {
    pub subject: ReviewTarget,
    /// The session whose review it is read for.
    pub session: String,
}

/// A reading that was taken as started: what to read, who reads it, the
/// answers to earlier readings of the same work, and when it started, in
/// seconds since 1970.
pub struct StartedJob {
    pub job: Job,
    pub readers: Arc<Readers>,
    pub earlier: Vec<SettledFlag>,
    pub at: i64,
}

/// What became of asking for a reading.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum EnqueueOutcome {
    /// It will start once the reading under way is over.
    Waiting,
    /// It is under way.
    Reading,
    /// The change was read before and that reading stands.
    Kept,
    /// The daemon was started without models that read.
    Off,
}

/// The state of the reading of one change.
#[derive(Debug, Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum ReviewState<'a> {
    Off,
    Unread,
    Waiting,
    /// `since` is when it started, in seconds since 1970.
    Reading {
        since: i64,
    },
    Read {
        record: &'a LeverageRecord,
    },
}

/// The readings as requests look them up: what is kept, and what is under
/// way.
#[derive(Debug, Default)]
pub struct ReviewSnapshot {
    records: BTreeMap<String, Arc<LeverageRecord>>,
    waiting: Vec<String>,
    reading: Option<(String, i64)>,
    /// The models that read. Empty when readings are off.
    pub models: Vec<String>,
    /// Grows whenever a reading is asked for, starts, ends or is answered.
    pub seq: u64,
}

impl ReviewSnapshot {
    pub fn state(&self, subject: &ReviewTarget) -> ReviewState<'_> {
        let id = subject.id();
        if let Some((reading, since)) = &self.reading
            && *reading == id
        {
            return ReviewState::Reading { since: *since };
        }
        if self.waiting.contains(&id) {
            return ReviewState::Waiting;
        }
        match self.records.get(&id) {
            Some(record) => ReviewState::Read { record },
            None if self.models.is_empty() => ReviewState::Off,
            None => ReviewState::Unread,
        }
    }

    pub fn record(&self, id: &str) -> Option<&Arc<LeverageRecord>> {
        self.records.get(id)
    }

    fn glance(&self, subject: &ReviewTarget) -> ReviewBadge {
        match self.state(subject) {
            ReviewState::Off => ReviewBadge::Off,
            ReviewState::Unread => ReviewBadge::Unread,
            ReviewState::Waiting => ReviewBadge::Waiting,
            ReviewState::Reading { .. } => ReviewBadge::Reading,
            ReviewState::Read { record } => match &record.outcome {
                Outcome::Ready { report } => ReviewBadge::Ready {
                    flags: report.flags.len(),
                    open: record.open(),
                },
                Outcome::Empty => ReviewBadge::Empty,
                Outcome::TooLarge { .. } => ReviewBadge::TooLarge,
                Outcome::Failed { .. } => ReviewBadge::Failed,
            },
        }
    }
}

pub struct ReviewQueue {
    settings: Settings,
    /// By session.
    scans: HashMap<String, Scanned>,
    scanning: HashSet<String>,
    /// Sessions whose scan under way began before a verdict was recorded:
    /// what it finds is out of date when it ends.
    overtaken: HashSet<String>,
    /// Readings asked for and not started, the oldest first.
    asked: VecDeque<Job>,
    reading: Option<Job>,
    published: Arc<ReviewSnapshot>,
}

/// Whether something of `work` waits on the human, given its reading.
fn waits(work: &SessionWork, reading: ReviewBadge) -> bool {
    let answered = matches!(
        reading,
        ReviewBadge::Ready { open: 0, .. } | ReviewBadge::Empty
    );

    match work.blocks {
        Blocks::Counted { pending, .. } => {
            pending > 0 || matches!(reading, ReviewBadge::Ready { open, .. } if open > 0)
        }
        // With no count of blocks, the reading's flags are all there is to
        // go by: answered or empty, the work is settled.
        Blocks::Unknown { .. } => !answered,
    }
}

fn shown(session: &SessionView) -> bool {
    session.liveness == Liveness::Live && session.superseded_by.is_none()
}

/// Whether two changes are the same work at whatever head: the commits of
/// one working tree after one commit, narrowed alike.
fn same_work(a: &ReviewTarget, b: &ReviewTarget) -> bool {
    a.worktree == b.worktree && a.base == b.base && a.paths == b.paths
}

impl ReviewQueue {
    pub fn new(settings: Settings) -> ReviewQueue {
        let models = settings
            .readers
            .as_ref()
            .map(|readers| readers.models.clone())
            .unwrap_or_default();
        ReviewQueue {
            settings,
            scans: HashMap::new(),
            scanning: HashSet::new(),
            overtaken: HashSet::new(),
            asked: VecDeque::new(),
            reading: None,
            published: Arc::new(ReviewSnapshot {
                models,
                ..ReviewSnapshot::default()
            }),
        }
    }

    /// Takes the readings the store keeps as the ones known. A row that
    /// does not read as a record was written by another version of the
    /// daemon: it is left where it is and not shown.
    pub async fn load(&mut self, store: &Store) -> Result<(), store::Error> {
        let mut records = BTreeMap::new();
        for (id, text) in store.raw_readings().await? {
            match serde_json::from_str::<LeverageRecord>(&text) {
                Ok(record) => {
                    records.insert(id, Arc::new(record));
                }
                Err(err) => eprintln!("cannot read the leverage reading {id}: {err}"),
            }
        }
        self.publish(|published| published.records = records);
        Ok(())
    }

    /// Changes what requests see. Every change moves `seq`, which is how
    /// the page learns that a reading it shows is not the latest.
    fn publish(&mut self, change: impl FnOnce(&mut ReviewSnapshot)) {
        let held = &*self.published;
        let mut next = ReviewSnapshot {
            records: held.records.clone(),
            waiting: self.asked.iter().map(|job| job.subject.id()).collect(),
            reading: held.reading.clone(),
            models: held.models.clone(),
            seq: held.seq + 1,
        };
        change(&mut next);
        self.published = Arc::new(next);
    }

    pub fn published(&self) -> Arc<ReviewSnapshot> {
        Arc::clone(&self.published)
    }

    /// The sessions among `sessions` whose commits are to be looked at:
    /// never yet, or since their head moved, or long enough ago that
    /// blocks may have been approved since or a transient failure cleared.
    /// Each is taken as started.
    pub fn due_scans(&mut self, sessions: &[SessionView]) -> Vec<(String, ScanKey)> {
        self.due_scans_at(sessions, Instant::now())
    }

    fn due_scans_at(&mut self, sessions: &[SessionView], now: Instant) -> Vec<(String, ScanKey)> {
        if !self.settings.scan {
            return Vec::new();
        }
        let open: HashSet<&str> = sessions
            .iter()
            .filter(|session| shown(session))
            .map(|session| session.id.as_str())
            .collect();
        self.scans
            .retain(|session, _| open.contains(session.as_str()));
        let mut due = Vec::new();
        for session in sessions.iter().filter(|session| shown(session)) {
            if self.scanning.len() >= SCANS_AT_ONCE {
                break;
            }
            let Some(worktree) = &session.worktree else {
                continue;
            };
            if self.scanning.contains(&session.id) {
                continue;
            }
            let key = ScanKey {
                worktree: worktree.path.clone(),
                branch: session.branch.clone(),
                head: worktree.head_oid.clone(),
                started: session.created.clone(),
            };
            let fresh = self.scans.get(&session.id).is_some_and(|scanned| {
                let can_change = match &scanned.work {
                    None => true,
                    Some(work) => match work.blocks {
                        Blocks::Counted { pending, .. } => pending > 0,
                        Blocks::Unknown { .. } => true,
                    },
                };
                let old = can_change && now.saturating_duration_since(scanned.at) > SCAN_TTL;
                scanned.key == key && !scanned.stale && !old
            });
            if !fresh {
                self.scanning.insert(session.id.clone());
                due.push((session.id.clone(), key));
            }
        }
        due
    }

    /// Takes in what a scan of `session` found. Returns whether that
    /// changes what the queue shows.
    pub fn scanned(&mut self, session: String, key: ScanKey, work: Option<SessionWork>) -> bool {
        self.scanning.remove(&session);
        let stale = self.overtaken.remove(&session);
        let changed = self
            .scans
            .get(&session)
            .is_none_or(|held| held.work != work);
        self.scans.insert(
            session,
            Scanned {
                key,
                at: Instant::now(),
                stale,
                work,
            },
        );
        changed
    }

    /// Marks what is known of the commits in `worktree`, where a verdict
    /// was just recorded, as out of date, so that they are looked at
    /// again.
    pub fn touch(&mut self, worktree: &str) {
        for scanned in self.scans.values_mut() {
            scanned.stale |= scanned.key.worktree == worktree;
        }
        // Which working tree a scan under way is of is not kept; one scan
        // too many costs little.
        self.overtaken.extend(self.scanning.iter().cloned());
    }

    /// The sessions among `sessions` with work that waits to be read, in
    /// the order they are read in: by working tree, the fewest commits
    /// first, since sessions on one branch hold each other's work and the
    /// one that started last holds the least.
    pub fn entries(&self, sessions: &[SessionView]) -> Vec<Entry> {
        let mut entries: Vec<Entry> = sessions
            .iter()
            .filter(|session| shown(session))
            .filter_map(|session| {
                let work = self.scans.get(&session.id)?.work.as_ref()?;
                let reading = self.published.glance(&work.subject);
                waits(work, reading).then(|| Entry {
                    session: session.id.clone(),
                    work: work.clone(),
                    reading,
                })
            })
            .collect();
        fn entry_key(entry: &Entry) -> (&str, u64, &str) {
            (
                entry.work.subject.worktree.as_str(),
                entry.work.commits.unwrap_or(u64::MAX),
                entry.session.as_str(),
            )
        }
        entries.sort_by(|a, b| entry_key(a).cmp(&entry_key(b)));
        entries
    }

    /// Asks for a reading of `subject` for the review of `session`. A
    /// change that was read is read `again` only when asked to.
    pub fn ask(&mut self, subject: ReviewTarget, session: String, again: bool) -> EnqueueOutcome {
        if self.settings.readers.is_none() {
            return EnqueueOutcome::Off;
        }
        let id = subject.id();
        if self
            .reading
            .as_ref()
            .is_some_and(|job| job.subject.id() == id)
        {
            return EnqueueOutcome::Reading;
        }
        if self.asked.iter().any(|job| job.subject.id() == id) {
            return EnqueueOutcome::Waiting;
        }
        if !again && self.published.records.contains_key(&id) {
            return EnqueueOutcome::Kept;
        }
        self.asked.push_back(Job { subject, session });
        self.publish(|_| {});
        EnqueueOutcome::Waiting
    }

    /// What the human has said of the same work as `subject`: the answers
    /// kept with the reading of `subject` itself, when it was read before,
    /// else with the latest reading of the same work at another head. A
    /// reading holds the answers of those before it, so one is enough.
    fn earlier(&self, subject: &ReviewTarget) -> Vec<SettledFlag> {
        if let Some(held) = self.published.records.get(&subject.id()) {
            return held.answered();
        }
        self.published
            .records
            .iter()
            .filter(|(_, record)| same_work(&record.subject, subject))
            .map(|(id, record)| (record.finished_at, record.answered(), id))
            // Two readings that ended in one second are told apart by how
            // much they hold, since the later one holds what the earlier
            // held, and past that by their ids, so that the choice is the
            // same every time.
            .max_by_key(|(at, answered, id)| (*at, answered.len(), *id))
            .map(|(_, answered, _)| answered)
            .unwrap_or_default()
    }

    /// Whether the same work as `subject` was read, at whatever head, in
    /// the [`READ_SPACING_SECONDS`] before `now`, in seconds since 1970.
    fn read_lately(&self, subject: &ReviewTarget, now: i64) -> bool {
        self.published.records.values().any(|record| {
            same_work(&record.subject, subject)
                && now.saturating_sub(record.finished_at) < READ_SPACING_SECONDS
        })
    }

    /// The reading to start now, if any: one at a time, what was asked for
    /// first. Then, when readings start by themselves, the work of a
    /// session of `sessions` that is its own, has not been read at this
    /// head nor at any other lately, and whose session has been quiet
    /// since before `now`, in milliseconds since 1970. It is taken as
    /// started.
    pub fn next_reading(&mut self, sessions: &[SessionView], now: u64) -> Option<StartedJob> {
        let readers = Arc::clone(self.settings.readers.as_ref()?);
        if self.reading.is_some() {
            return None;
        }
        let job = self.asked.pop_front().or_else(|| {
            if !self.settings.auto {
                return None;
            }
            let by_id: HashMap<&str, &SessionView> = sessions
                .iter()
                .map(|session| (session.id.as_str(), session))
                .collect();
            let seconds = i64::try_from(now / 1000).unwrap_or(i64::MAX);
            let entry = self.entries(sessions).into_iter().find(|entry| {
                entry.reading == ReviewBadge::Unread
                    && by_id.get(entry.session.as_str()).is_some_and(|session| {
                        entry.due(session) && now.saturating_sub(session.modified) >= QUIET_MILLIS
                    })
                    && !self.read_lately(&entry.work.subject, seconds)
            })?;
            Some(Job {
                subject: entry.work.subject,
                session: entry.session,
            })
        })?;
        let earlier = self.earlier(&job.subject);
        let at = unix_seconds();
        self.reading = Some(job.clone());
        let started = (job.subject.id(), at);
        self.publish(|published| published.reading = Some(started));

        Some(StartedJob {
            job,
            readers,
            earlier,
            at,
        })
    }

    /// Keeps what came of the reading `job`, which started at `started_at`
    /// and ended at `now`, in seconds since 1970. It takes the place of an
    /// earlier reading of the same change, and holds what was answered
    /// there. A reading that came to no report does not take the place of
    /// one that did: the report stands, with its answers, and says that
    /// reading it again came to nothing.
    pub async fn finished(
        &mut self,
        store: &Store,
        job: Job,
        started_at: i64,
        reading: LeverageRun,
        now: i64,
    ) -> Result<(), store::Error> {
        self.reading = None;
        let id = job.subject.id();
        // As it stands now: an answer given while the models read counts.
        let settled = self.earlier(&job.subject);
        let report = self
            .published
            .records
            .get(&id)
            .filter(|held| matches!(held.outcome, Outcome::Ready { .. }));
        let record = match (report, reading.outcome.why_not()) {
            (Some(report), Some(why)) => {
                let lost: Vec<String> = reading
                    .readers
                    .iter()
                    .filter_map(|reader| match &reader.said {
                        ReaderReply::Failed { why } => Some(format!("{}: {why}", reader.model)),
                        ReaderReply::Answered { .. } => None,
                    })
                    .collect();
                let why = match lost.as_slice() {
                    [] => why,
                    lost => format!("{why} ({})", lost.join("; ")),
                };

                LeverageRecord {
                    again: Some(FailedRetry { at: now, why }),
                    ..LeverageRecord::clone(report)
                }
            }
            (Some(_) | None, Some(_) | None) => LeverageRecord {
                subject: job.subject,
                session: job.session,
                started_at,
                finished_at: now,
                readers: reading.readers,
                outcome: reading.outcome,
                answers: BTreeMap::new(),
                settled,
                again: None,
            },
        };
        // A struct of strings, numbers and enums cannot fail to encode.
        let text = serde_json::to_string(&record).unwrap_or_default();
        let stored = store.put_raw_reading(&id, &text, now).await;
        // Shown even when it could not be stored: the models were paid for.
        self.publish(|published| {
            published.reading = None;
            published.records.insert(id, Arc::new(record));
        });
        stored
    }

    /// Records what the human said of the flag at `flag` of the reading
    /// `id`, as that reading stood when it ended at `read_at`. A change
    /// that was read again since has other flags, so an answer to the
    /// reading before it is refused.
    pub async fn answer(
        &mut self,
        store: &Store,
        id: &str,
        read_at: i64,
        flag: usize,
        answer: FlagVerdict,
    ) -> Result<(), String> {
        let held = self
            .published
            .records
            .get(id)
            .filter(|held| held.finished_at == read_at)
            .ok_or("the change was read again: answer the flags it has now")?;
        if flag >= held.flags().len() {
            return Err("the reading has no such flag".to_owned());
        }

        let mut record = LeverageRecord::clone(held);
        let at = answer.at;
        record.answers.insert(flag, answer);
        let text = serde_json::to_string(&record).unwrap_or_default();
        store
            .put_raw_reading(id, &text, at)
            .await
            .map_err(|err| format!("cannot store the answer: {err}"))?;
        let id = id.to_owned();
        self.publish(|published| {
            published.records.insert(id, Arc::new(record));
        });
        Ok(())
    }
}

/// What trueflow lists of a review, as a count and a reading time.
fn counted(count: &BlockCount) -> Blocks {
    let seconds = SECONDS_A_BLOCK
        .saturating_mul(count.pending as u64)
        .saturating_add(SECONDS_A_LINE.saturating_mul(count.lines));

    Blocks::Counted {
        pending: count.pending,
        seconds,
    }
}

/// How many commits `subject` holds and how much they change, each absent
/// when git does not say.
async fn size(git: &Path, subject: &ReviewTarget) -> (Option<u64>, Option<DiffStat>) {
    let worktree = subject.worktree.as_str();
    let head = subject.head.as_str();
    let Some(base) = &subject.base else {
        // No commit is older than the work: every commit is part of it, and
        // there is nothing to count the change against.
        let commits = leverage::git(git, worktree, &["rev-list", "--count", head]).await;
        return (commits.ok().and_then(|n| n.trim().parse().ok()), None);
    };
    let range = format!("{}..{head}", base.as_str());
    let count = ["rev-list", "--count", range.as_str()];
    let numstat = [
        "diff",
        "--numstat",
        "-z",
        "--no-renames",
        base.as_str(),
        head,
    ];
    let (commits, records) = tokio::join!(
        leverage::git(git, worktree, &count),
        leverage::git(git, worktree, &numstat),
    );
    // Each record is `added<TAB>removed<TAB>path` and ends in a NUL; a
    // count git does not make, for a file that is not text, is `-`.
    let changed = records.ok().map(|records| {
        let mut changed = DiffStat {
            files: 0,
            added: 0,
            removed: 0,
        };
        for record in records.split('\0').map(|record| record.trim_matches('\n')) {
            let mut parts = record.splitn(3, '\t');
            let (Some(added), Some(removed), Some(_)) = (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            changed.files += 1;
            changed.added += added.parse::<u64>().unwrap_or(0);
            changed.removed += removed.parse::<u64>().unwrap_or(0);
        }
        changed
    });
    (commits.ok().and_then(|n| n.trim().parse().ok()), changed)
}

/// What the commits of the session `session` of `snapshot` come to. `None`
/// when it has made none, or nothing says which are its own: it is not in
/// a repository, or has no branch of its own and no recorded start.
pub async fn scan(tools: &Tools<'_>, snapshot: &Snapshot, session: &str) -> Option<SessionWork> {
    let view = snapshot.graph.sessions.iter().find(|s| s.id == session)?;
    let worktree = view.worktree.as_ref()?;
    let reviewed = Reviewed {
        session: &view.id,
        worktree: &worktree.path,
        started: view.created.as_deref(),
    };
    let (scope, blocks) = match review::count_blocks(tools, &reviewed).await {
        CountOutcome::Ready(count) => {
            let blocks = counted(&count);
            (count.scope, blocks)
        }
        CountOutcome::NoChanges | CountOutcome::Unavailable => return None,
        // git still said which commits are the session's.
        CountOutcome::TrueflowFailed { scope, detail } => (scope, Blocks::Unknown { why: detail }),
    };
    let subject = ReviewTarget {
        worktree: scope.worktree.clone(),
        base: scope.base().cloned(),
        head: scope.head.clone(),
        paths: Vec::new(),
    };
    let (commits, changed) = size(tools.git, &subject).await;

    Some(SessionWork {
        mixed: scope.mixed(),
        branch: scope.branch,
        subject,
        commits,
        changed,
        blocks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::TitleOrigin;
    use crate::harness::{ControlMode, HarnessKind};
    use crate::review::Oid;
    use crate::worktree::WorktreeView;

    fn live_session(id: &str, worktree: &str, head: &str) -> SessionView {
        SessionView {
            id: id.to_owned(),
            harness: HarnessKind::Omp,
            root: "/tmp/sessions".into(),
            control_mode: ControlMode::BridgeAttached,
            resume_command: None,
            cwd: worktree.to_owned(),
            folder: worktree.to_owned(),
            repository: Some("acme/widgets".into()),
            branch: Some("feat/test".into()),
            worktree: Some(WorktreeView {
                id: format!("wt-{worktree}"),
                path: worktree.to_owned(),
                folder: worktree.to_owned(),
                head_oid: Some(head.to_owned()),
                ahead: 1,
                behind: 0,
                dirty_count: 0,
                modified_files: Vec::new(),
            }),
            title: id.to_owned(),
            title_origin: TitleOrigin::Prompt,
            topic: None,
            short_summary: None,
            summary: None,
            project_id: None,
            project: None,
            workstream_id: None,
            unread: false,
            liveness: Liveness::Live,
            activity: Activity::Idle,
            last_stop_reason: None,
            tty: None,
            subagents: 0,
            created: Some("2026-12-05T00:00:00Z".into()),
            modified: 1_700_000_000_000,
            unsupported: false,
            superseded_by: None,
            objects: Vec::new(),
            related: Vec::new(),
        }
    }

    fn sample_work(
        worktree: &str,
        head_hex: &str,
        commits: Option<u64>,
        blocks: Blocks,
    ) -> SessionWork {
        SessionWork {
            subject: ReviewTarget {
                worktree: worktree.to_owned(),
                base: None,
                head: Oid::parse(head_hex).unwrap(),
                paths: Vec::new(),
            },
            branch: Some("feat/test".into()),
            mixed: false,
            commits,
            changed: None,
            blocks,
        }
    }

    #[test]
    fn due_scans_retries_unknown_blocks_and_empty_scans_after_ttl() {
        let head = "a".repeat(40);
        let sessions = vec![
            live_session("s-unknown", "/wt/a", &head),
            live_session("s-none", "/wt/b", &head),
            live_session("s-pending", "/wt/c", &head),
            live_session("s-done", "/wt/d", &head),
        ];
        let mut queue = ReviewQueue::new(Settings {
            scan: true,
            readers: None,
            auto: false,
        });

        // Initial pass picks up all 4 sessions (capped by SCANS_AT_ONCE = 3 at a time).
        let first_batch = queue.due_scans(&sessions);
        assert_eq!(first_batch.len(), 3);
        for (sid, key) in first_batch {
            let work = match sid.as_str() {
                "s-unknown" => Some(sample_work(
                    "/wt/a",
                    &head,
                    Some(1),
                    Blocks::Unknown {
                        why: "trueflow crashed".into(),
                    },
                )),
                "s-none" => None,
                "s-pending" => Some(sample_work(
                    "/wt/c",
                    &head,
                    Some(2),
                    Blocks::Counted {
                        pending: 2,
                        seconds: 40,
                    },
                )),
                other => panic!("unexpected session {other}"),
            };
            queue.scanned(sid, key, work);
        }
        let second_batch = queue.due_scans(&sessions);
        assert_eq!(second_batch.len(), 1);
        let (sid, key) = second_batch.into_iter().next().unwrap();
        assert_eq!(sid, "s-done");
        queue.scanned(
            sid,
            key,
            Some(sample_work(
                "/wt/d",
                &head,
                Some(1),
                Blocks::Counted {
                    pending: 0,
                    seconds: 0,
                },
            )),
        );

        // Immediately after scanning, nothing is due.
        assert!(queue.due_scans_at(&sessions, Instant::now()).is_empty());

        // Past SCAN_TTL, Unknown, None, and pending>0 retry, while pending==0 stays fresh.
        let expired_now = Instant::now() + SCAN_TTL + Duration::from_secs(1);
        let due_ids: Vec<String> = queue
            .due_scans_at(&sessions, expired_now)
            .into_iter()
            .map(|(sid, _)| sid)
            .collect();
        assert_eq!(due_ids, ["s-unknown", "s-none", "s-pending"]);
    }

    #[test]
    fn entries_sort_by_worktree_commits_then_session() {
        let head = "b".repeat(40);
        let sessions = vec![
            live_session("s-z", "/wt/b", &head),
            live_session("s-none", "/wt/a", &head),
            live_session("s-b", "/wt/a", &head),
            live_session("s-a", "/wt/a", &head),
        ];
        let mut queue = ReviewQueue::new(Settings {
            scan: true,
            readers: None,
            auto: false,
        });
        let blocks = || Blocks::Counted {
            pending: 1,
            seconds: 20,
        };
        for (sid, wt, commits) in [
            ("s-z", "/wt/b", Some(1)),
            ("s-none", "/wt/a", None),
            ("s-b", "/wt/a", Some(2)),
            ("s-a", "/wt/a", Some(2)),
        ] {
            let key = ScanKey {
                worktree: wt.to_owned(),
                branch: Some("feat/test".into()),
                head: Some(head.clone()),
                started: Some("2026-12-05T00:00:00Z".into()),
            };
            queue.scanned(
                sid.to_owned(),
                key,
                Some(sample_work(wt, &head, commits, blocks())),
            );
        }

        let ordered: Vec<String> = queue
            .entries(&sessions)
            .into_iter()
            .map(|e| e.session)
            .collect();
        assert_eq!(ordered, ["s-a", "s-b", "s-none", "s-z"]);
    }

    #[test]
    fn switching_branch_at_same_head_triggers_rescan_and_empty_reading_settles_unknown_blocks() {
        let head = "c".repeat(40);
        let mut sessions = vec![live_session("s1", "/wt/a", &head)];
        let mut queue = ReviewQueue::new(Settings {
            scan: true,
            readers: None,
            auto: false,
        });
        let due = queue.due_scans(&sessions);
        assert_eq!(due.len(), 1);
        let (sid, key) = due.into_iter().next().unwrap();
        let work = sample_work(
            "/wt/a",
            &head,
            Some(1),
            Blocks::Unknown {
                why: "trueflow unavailable".into(),
            },
        );
        queue.scanned(sid, key, Some(work.clone()));
        assert!(queue.due_scans(&sessions).is_empty());

        // Switching branch at the exact same HEAD OID invalidates the scan key.
        sessions[0].branch = Some("feat/renamed".into());
        assert_eq!(queue.due_scans(&sessions).len(), 1);

        // An empty leverage reading settles unknown-block work so it leaves the
        // queue.
        assert!(!waits(&work, ReviewBadge::Empty));
    }
}

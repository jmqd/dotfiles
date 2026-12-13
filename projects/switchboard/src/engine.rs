//! Builds the graph: finds sessions, scans them, looks up the objects they
//! touch, and relates the sessions to each other. The model-backed parts
//! (summaries, initiatives, Slack inference) live in `think.rs`.
//!
//! A build gathers what local disk and the database hold, then derives the
//! graph from it without waiting on anything. Asking the harnesses which
//! sessions are open, probing git and looking objects up on GitHub are
//! fetches (`fetch.rs`) that run outside the engine; what they find is
//! applied to the engine and shows in the next build.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::acp::{self, AcpHub};
use crate::actions;
use crate::artifact::{self, ArtifactView};
use crate::calendar::rfc3339_millis;
use crate::discover::{self, Head, Root, SessionFile};
use crate::fetch::{
    self, Fetch, FetchKind, Fetched, GitHubCall, GitHubHealth, GitHubReading, GitHubRequest,
    LivenessReading, LivenessRequest, Tools,
};
use crate::github::{CiState, Lookup, Resolution, ReviewDecision, SourceKind, State};
use crate::harness::{self, ControlMode, HarnessKind, RootIndex};
use crate::keymap::KeymapConfig;
use crate::links::Links;
use crate::object::{EdgeKind, KindHint, ObjectAnchor, ObjectKey, hex, label};
use crate::relate::{
    self, Overlap, OverlapDetail, OverlapSessions, OverlapSeverity, Reason, Subject,
};
use crate::review::Writer;
use crate::review_queue::{self, ReviewQueue};
use crate::store::{
    self, About, DurableWorkstream, NodeEdgeRecord, PinnedEdge, ProjectRecord, Store,
    StoredResolution, TriageDisposition, TriageRecord, Used, WorkstreamStatus,
};
use crate::think::{Ask, Inference, Linked, Narration, PasteFacts, often_named};
use crate::transcript::{
    Context, EntryRef, Facts, Header, Last, Sighting, Spend, Tail, Tally, TurnFailure, clip,
};
use crate::transform::TransformConfig;
use crate::watch::{
    self, DueWatchEval, EventTrigger, Watch, WatchEvalFinished, WatchEvalResult, WatchEvent,
    WatchEventKind, WatchRepeat, WatchStatus,
};
use crate::worktree::{self, Worktree, WorktreeNodeView, WorktreeView};

pub struct Config {
    pub roots: Vec<Root>,
    pub state_dir: PathBuf,
    pub omp: PathBuf,
    pub agy: PathBuf,
    pub gemini: PathBuf,
    pub claude: PathBuf,
    pub claude_acp: PathBuf,
    pub lsof: PathBuf,
    pub gh: PathBuf,
    pub git: PathBuf,
    pub trueflow: PathBuf,
    pub open: PathBuf,
    pub editor: PathBuf,
    pub keymap: KeymapConfig,
    pub transforms: TransformConfig,
    /// Look objects up on GitHub.
    pub network: bool,
    /// How far back the history list reaches.
    pub history: Duration,
    /// Model asked for summaries, groupings and Slack inference; none disables them.
    pub model: Option<String>,
    /// Model asked what might be typed into a box, where someone waits on
    /// the answer; none asks `model`. Not asked when `model` is none.
    pub suggest_model: Option<String>,
    /// How leverage readings of a session's work are made.
    pub reviews: review_queue::Settings,
    /// The user's home directory, shown as `~` in folder names.
    pub home: PathBuf,
}

/// Seconds before a looked-up object is looked up again.
const OPEN_TTL: i64 = 10 * 60;
const SETTLED_TTL: i64 = 24 * 60 * 60;
const UNRESOLVED_TTL: i64 = 30 * 60;
/// How long a branch's pull request lookup is trusted.
const BRANCH_PR_TTL: Duration = Duration::from_secs(600);
/// How often GitHub is polled for open PRs authored by or awaiting review from the user.
const PR_DISCOVERY_TTL: Duration = Duration::from_secs(180);
/// Builds a settle runs fetches between, at most: liveness, then worktree
/// identities, then lookups of what the scans found, then branches, then
/// discovered pull requests, with room for lookups that take more than one
/// fetch.
const SETTLE_ROUNDS: usize = 8;
/// How long a kind of local fetch whose task stopped waits to run again.
const STOPPED_PAUSE: Duration = Duration::from_secs(30);
/// Seconds between two marks of one stored row as used. Cleaning counts in
/// days, so a row is not written on every build.
const MARK_EVERY: i64 = 24 * 60 * 60;
/// How often stored rows that nothing needs are removed, and how long past
/// the history window an unused row is kept.
const PRUNE_EVERY: Duration = Duration::from_secs(24 * 60 * 60);
const RETENTION: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// How long an alert no graph lists is remembered: one that comes back
/// within it keeps its first time, and so does not alert again.
const ALERT_RETENTION: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const TITLE_CHARS: usize = 80;
type NormalizedEndpoint = (String, Option<(ObjectKey, Option<KindHint>)>);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Liveness {
    /// A running omp holds the session's lease.
    Live,
    /// The lease was queried and nobody holds it.
    NotLive,
    /// The session's root has no lease, or the query failed.
    Unknown,
}

/// What a session is doing, most urgent first: the order sorts sessions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Activity {
    WaitingOnUser,
    /// Open, and its latest turn ended in an error nothing recovered from.
    Failed,
    Working,
    Idle,
    Unknown,
    Interrupted,
    Closed,
}

/// What an open session waits on the user for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum Waiting {
    /// A permission request of a session the daemon runs.
    Permission,
    /// A tool call waits for the user's approval.
    Approval {
        #[serde(skip)]
        call: String,
        tool: Option<String>,
    },
    /// The agent asked with its `ask` tool.
    Ask {
        #[serde(skip)]
        call: String,
    },
    /// The final reply ends in a question, asked in plain text.
    Question {
        text: String,
        #[serde(skip)]
        entry: EntryRef,
    },
}

/// Where a session's latest turn stands, with what it rests on.
enum Turn<'t> {
    Waiting(Waiting),
    Failed(&'t TurnFailure),
    Working,
    Idle,
    Unknown,
    /// Ended, with the error its last turn ended in, if any.
    Closed {
        failure: Option<&'t TurnFailure>,
    },
    Interrupted {
        failure: Option<&'t TurnFailure>,
    },
}

impl Turn<'_> {
    fn activity(&self) -> Activity {
        match self {
            Turn::Waiting(_) => Activity::WaitingOnUser,
            Turn::Failed(_) => Activity::Failed,
            Turn::Working => Activity::Working,
            Turn::Idle => Activity::Idle,
            Turn::Unknown => Activity::Unknown,
            Turn::Closed { .. } => Activity::Closed,
            Turn::Interrupted { .. } => Activity::Interrupted,
        }
    }
}

/// The error a session's latest turn ended in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FailureView {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// HTTP status, when the transcript recorded one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    pub message: String,
    /// Unix milliseconds, when the transcript dated it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<u64>,
}

/// Where the turn stands, by the transcript tail alone. What blocks the
/// session comes first: an approval or an `ask`, then a failure, then work
/// under way, then a question the turn ended on.
fn turn(liveness: Liveness, tail: &Tail) -> Turn<'_> {
    let mid_turn =
        !tail.pending_tools.is_empty() || matches!(tail.last, Last::User | Last::ToolResult);
    match liveness {
        Liveness::Live => {
            let ask = tail.pending_tools.iter().find(|(_, tool)| *tool == "ask");

            if let Some(call) = tail.approvals.iter().next() {
                Turn::Waiting(Waiting::Approval {
                    call: call.clone(),
                    tool: tail.pending_tools.get(call).cloned(),
                })
            } else if let Some((call, _)) = ask {
                Turn::Waiting(Waiting::Ask { call: call.clone() })
            } else if let Some(failure) = &tail.failure {
                Turn::Failed(failure)
            } else if mid_turn || tail.retrying {
                Turn::Working
            } else if let Some(question) = &tail.question {
                Turn::Waiting(Waiting::Question {
                    text: question.text.clone(),
                    entry: question.entry.clone(),
                })
            } else {
                match &tail.last {
                    // An aborted turn hands control back to the user.
                    Last::Assistant { stop_reason }
                        if stop_reason == "stop" || stop_reason == "aborted" =>
                    {
                        Turn::Idle
                    }
                    _ => Turn::Unknown,
                }
            }
        }
        Liveness::NotLive => {
            let failure = tail.failure.as_ref();

            match tail.exit.as_deref() {
                Some("normal") => Turn::Closed { failure },
                Some(_) => Turn::Interrupted { failure },
                None if mid_turn => Turn::Interrupted { failure },
                None => Turn::Closed { failure },
            }
        }
        Liveness::Unknown => Turn::Unknown,
    }
}

impl SessionView {
    /// Whether its latest turn is over and the next move is the user's: it
    /// finished, failed, or ended on a question. An approval or an `ask`
    /// waits in the middle of a turn.
    pub fn turn_over(&self) -> bool {
        match self.activity {
            Activity::Idle | Activity::Failed => true,
            Activity::WaitingOnUser => matches!(self.waiting, Some(Waiting::Question { .. })),
            Activity::Working | Activity::Unknown | Activity::Closed | Activity::Interrupted => {
                false
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TitleOrigin {
    /// omp's own session title.
    Omp,
    /// Explicit title recorded by a non-omp harness.
    Session,
    /// Written by the model.
    Model,
    /// First line of the first prompt.
    Prompt,
    /// Nothing to name the session by.
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SummaryOrigin {
    /// omp's idle recap.
    Recap,
    /// Written by the model.
    Model,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub text: String,
    pub origin: SummaryOrigin,
    /// The recap was written before the latest user message.
    pub stale: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionEdge {
    /// Object id.
    pub object: String,
    pub kind: EdgeKind,
    /// The strongest kind the session's transcripts gave the link, before
    /// a pin or the session's branch raised `kind`; absent when only those
    /// link it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evidence: Option<EdgeKind>,
    /// The session is about this object, rather than having only come by it.
    pub main: bool,
    pub count: u32,
    pub anchors: Vec<String>,
    pub anchor_details: Vec<ObjectAnchor>,
    /// Deep link to the latest reply, comment or check this session touched.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deep_url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Related {
    pub session: String,
    pub title: String,
    /// The other session is open now.
    pub live: bool,
    pub reasons: Vec<Reason>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionView {
    pub id: String,
    pub harness: HarnessKind,
    pub root: String,
    pub control_mode: ControlMode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resume_command: Option<String>,
    pub cwd: String,
    /// `cwd` as shown on the page, with the home directory written `~`.
    pub folder: String,
    pub repository: Option<String>,
    /// Git branch last seen while the session was open.
    pub branch: Option<String>,
    /// Git working tree and its uncommitted state, when in a repository.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worktree: Option<WorktreeView>,
    pub title: String,
    pub title_origin: TitleOrigin,
    /// Optional auto-category tag stripped from a `TAG: Title` prefix.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub topic: Option<String>,
    /// Concise model-generated short summary prominently shown in session lists.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub short_summary: Option<String>,
    pub summary: Option<Summary>,
    /// Name of the model-assigned group the session belongs to.
    pub initiative: Option<String>,
    /// Workstream id this session belongs to, when grouped or explicitly assigned.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workstream_id: Option<String>,
    /// True when the session's latest finished or waiting state has not been marked seen.
    #[serde(default)]
    pub unread: bool,
    pub liveness: Liveness,
    pub activity: Activity,
    /// What it waits on the user for, while `activity` is `WaitingOnUser`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting: Option<Waiting>,
    /// The error its latest turn ended in, while `activity` is `Failed`,
    /// or once it closed or was interrupted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure: Option<FailureView>,
    /// Why it needs the user, in a line: what it waits for, or how it failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// What keys the session's inbox item, triage mark and alert: its
    /// activity and the transcript entry its state stands at (the failure,
    /// the question, the end of the turn). A side record appended after a
    /// turn moves the file's mtime but not this, so a dismissed item stays
    /// dismissed.
    pub state_digest: String,
    /// When the state began in Unix milliseconds: the entry's time, else the
    /// file's last write.
    #[serde(skip)]
    pub state_since: u64,
    pub tty: Option<String>,
    pub subagents: usize,
    pub created: Option<String>,
    ///Unix milliseconds of the transcript's last write.
    pub modified: u64,
    /// The session's format is newer than this reader; only the title is known.
    pub unsupported: bool,
    /// Survivor session id when this session was consolidated into another.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<String>,
    pub objects: Vec<SessionEdge>,
    pub related: Vec<Related>,
    /// What the model calls of the session and its subagents spent; absent
    /// when its transcripts record none and every one of them was read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spend: Option<SpendView>,
}

/// Spend of a session and its subagents: the total, and one row per UTC
/// hour, provider and model, sorted by them, so the page can group hours
/// into the user's local days.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpendView {
    pub total: SpendTally,
    pub rows: Vec<SpendRowView>,
    /// Transcripts of the session or its subagents whose facts are not
    /// held (a scan failed, or has not run yet), so their calls are not
    /// counted and the spend is a lower bound whenever this is not zero.
    pub unread_transcripts: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpendRowView {
    /// Start of the UTC hour in Unix seconds; null when the calls had no
    /// time with a zone.
    pub hour_start: Option<i64>,
    /// Null when the transcript does not name it.
    pub provider: Option<String>,
    pub model: Option<String>,
    #[serde(flatten)]
    pub tally: SpendTally,
}

/// [`Tally`] as the graph writes it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpendTally {
    pub calls: u32,
    /// Calls whose cost the transcript does not record, so `cost_micros`
    /// is a lower bound whenever this is not zero.
    pub uncosted: u32,
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub cost_micros: u64,
}

impl From<&Tally> for SpendTally {
    fn from(tally: &Tally) -> SpendTally {
        SpendTally {
            calls: tally.calls,
            uncosted: tally.uncosted,
            input: tally.input,
            output: tally.output,
            cache_read: tally.cache_read,
            cache_write: tally.cache_write,
            cost_micros: tally.cost_micros,
        }
    }
}

impl SpendView {
    fn of(spend: &Spend, unread_transcripts: usize) -> Option<SpendView> {
        if spend.rows.is_empty() && unread_transcripts == 0 {
            return None;
        }

        let mut total = Tally::default();
        let rows = spend
            .rows
            .iter()
            .map(|row| {
                total.add(&row.tally);

                SpendRowView {
                    hour_start: row.hour_start,
                    provider: row.provider.clone(),
                    model: row.model.clone(),
                    tally: SpendTally::from(&row.tally),
                }
            })
            .collect();

        Some(SpendView {
            total: SpendTally::from(&total),
            rows,
            unread_transcripts,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ObjectKind {
    PullRequest,
    Issue,
    /// A GitHub number not yet looked up; it is one of the two.
    IssueOrPullRequest,
    Commit,
    SlackThread,
    Link,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum StateView {
    Open,
    Draft,
    Merged,
    Closed,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TitleSource {
    /// Read from the system that owns the object.
    Source,
    /// Written by the model from session text.
    Inferred,
    /// Built from the object's key.
    Fallback,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum InferredField {
    Identity,
    Title,
}

fn is_zero(value: &u32) -> bool {
    *value == 0
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Typed relation connecting any two cataloged nodes in the Switchboard graph.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum RelationKind {
    Pinned,
    Created,
    Branch,
    Acted,
    Pasted,
    Viewed,
    Mentioned,
    StackedOn,
    Closes,
    CheckedOutIn,
    DiscussedIn,
    RunsIn,
    Contains,
    Produced,
    BelongsTo,
    Lineage,
    Supersedes,
    Overlap,
    Linked,
}

/// A first-class bidirectional edge between two canonical node URIs
/// (`session:<id>`, `object:<id>`, `worktree:<id>`, `artifact:<id>`, `workstream:<id>`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphEdge {
    pub from: String,
    pub to: String,
    pub kind: RelationKind,
    #[serde(skip_serializing_if = "is_false")]
    pub main: bool,
    pub weight: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "is_false")]
    pub manual: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectView {
    pub id: String,
    pub kind: ObjectKind,
    /// At most 50 characters.
    pub label: String,
    /// Absent for an object known only from pasted text.
    pub url: Option<String>,
    /// GitHub `owner/name` repository when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    pub state: StateView,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ci_state: Option<CiState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_decision: Option<ReviewDecision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub merge_state: Option<String>,
    #[serde(skip_serializing_if = "is_zero")]
    pub unresolved_threads: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head_branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_branch: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub anchors: Vec<ObjectAnchor>,
    /// True when discovered via GitHub `is:pr is:open author:@me`.
    #[serde(skip_serializing_if = "is_false")]
    pub authored: bool,
    /// True when discovered via GitHub `is:pr is:open review-requested:@me`.
    #[serde(skip_serializing_if = "is_false")]
    pub review_requested: bool,
    /// A model produced the object's identity or title.
    pub inferred: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SightingView {
    /// Position in the object's sighting list, for the evidence endpoint.
    pub index: usize,
    pub kind: EdgeKind,
    /// The session's own transcript, or a subagent's file name.
    pub transcript: String,
    pub entry_id: String,
    pub at: Option<String>,
    pub needle: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectSession {
    pub session: String,
    pub title: String,
    pub kind: EdgeKind,
    pub count: u32,
    pub anchors: Vec<String>,
    pub anchor_details: Vec<ObjectAnchor>,
    /// Evidence that is not a transcript entry, such as the checked-out branch.
    pub note: Option<String>,
    pub sightings: Vec<SightingView>,
}

/// What the model inferred about an object, and from what.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InferenceView {
    pub fields: Vec<InferredField>,
    pub basis: String,
    pub participants: Vec<String>,
    pub channel: Option<String>,
    pub model: String,
}

/// Everything known about one object.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectDetail {
    #[serde(flatten)]
    pub view: ObjectView,
    pub key: String,
    pub title: String,
    pub title_source: TitleSource,
    pub inference: Option<InferenceView>,
    /// Unix seconds of the last lookup; absent when never looked up.
    pub fetched_at: Option<i64>,
    pub resolution: Option<Resolution>,
    pub sessions: Vec<ObjectSession>,
}

/// Where the text behind a sighting lives.
#[derive(Clone, Debug)]
pub struct SightingRef {
    pub harness: HarnessKind,
    pub transcript: PathBuf,
    pub kind: EdgeKind,
    pub sighting: Sighting,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InitiativeView {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// Session ids.
    pub sessions: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkstreamView {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub name: String,
    pub status: WorkstreamStatus,
    pub durable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decisions: Option<String>,
    pub inferred: bool,
    pub sessions: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub closed_sessions: Vec<String>,
    pub objects: Vec<String>,
    pub overlaps: usize,
}

/// What an inbox item asks of the user, in the order the inbox lists them:
/// what blocks a session, then work to read or review, then overlaps to
/// look into.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum InboxKind {
    Permission,
    AgentWaiting,
    /// An open session's latest turn ended in an error.
    TurnFailed,
    PrAttention,
    WatchFired,
    TurnUnread,
    /// A session stopped with work of its own that waits to be read.
    ReviewDue,
    CriticalOverlap,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InboxItemView {
    pub key: String,
    pub kind: InboxKind,
    pub state_digest: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub target_uri: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub object_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<acp::PermissionOptionView>,
    pub at: u64,
}

/// Something that newly needs the user, for notifications. `key` names the
/// reason and stays while it stands. `at` (Unix milliseconds, daemon clock)
/// is when the daemon first listed it, kept across restarts: a client shows
/// the alerts whose `at` is later than the newest graph it saw.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AlertView {
    pub key: String,
    pub session: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub at: u64,
}

/// Open sessions whose latest turns failed on one provider the same way:
/// the provider is out of quota, or down.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StallView {
    pub provider: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    /// The newest of their errors.
    pub message: String,
    pub sessions: Vec<String>,
    /// The earliest of their failures, Unix milliseconds, when dated.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<u64>,
}

/// When an alert was first listed, and when it was last written down as
/// listed; `None` until it is.
#[derive(Clone, Debug)]
struct AlertMemo {
    /// Unix milliseconds.
    first_at_ms: u64,
    /// Unix seconds.
    listed_at: Option<i64>,
}

/// A part of the daemon that keeps failing, as the page says it. Times are
/// Unix milliseconds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Trouble {
    /// The first failure of this run of failures.
    pub since: u64,
    /// Failures in a row.
    pub failures: u32,
    /// What the latest failure said, on one line.
    pub error: String,
    /// When it is tried again, when the daemon waits before trying.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_at: Option<u64>,
    /// The latest success since the daemon started.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_ok: Option<u64>,
}

/// What is failing. A part that works is absent.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Health {
    /// GitHub lookups: titles, states, checks and reviews go stale.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub github: Option<Trouble>,
    /// Reading sessions and the database: the graph shown is the last good
    /// one, made again from what was held.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh: Option<Trouble>,
    /// Model calls: names, summaries and groups wait.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<Trouble>,
}

impl Health {
    fn is_ok(&self) -> bool {
        self.github.is_none() && self.refresh.is_none() && self.model.is_none()
    }
}

/// A run of failures of one part of the daemon, kept until it next works.
#[derive(Clone, Debug)]
pub(crate) struct Failing {
    since: SystemTime,
    failures: u32,
    error: String,
}

impl Failing {
    /// Adds a failure to the run in `slot`, starting one when it was empty.
    pub(crate) fn note(slot: &mut Option<Failing>, error: String) {
        match slot {
            Some(failing) => {
                failing.failures = failing.failures.saturating_add(1);
                failing.error = error;
            }
            None => {
                *slot = Some(Failing {
                    since: SystemTime::now(),
                    failures: 1,
                    error,
                });
            }
        }
    }

    fn trouble(&self, retry_at: Option<SystemTime>, last_ok: Option<SystemTime>) -> Trouble {
        Trouble {
            since: unix_millis(self.since),
            failures: self.failures,
            error: crate::transcript::clip(&self.error, 300),
            retry_at: retry_at.map(unix_millis),
            last_ok: last_ok.map(unix_millis),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Graph {
    /// Grows by one whenever the graph of open sessions changes.
    pub version: u64,
    /// Unix milliseconds.
    pub generated_at: u64,
    /// Why liveness is unknown, when the lease query failed.
    pub lease_error: Option<String>,
    /// The parts of the daemon that are failing.
    #[serde(skip_serializing_if = "Health::is_ok")]
    pub health: Health,
    /// What needs the user, for notifications; always present, so a client
    /// can tell an empty list from a daemon that does not list alerts.
    pub alerts: Vec<AlertView>,
    /// Failed open sessions grouped by provider and status.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub stalls: Vec<StallView>,
    /// Sessions that are not open and were written within the history window.
    pub history_count: usize,
    /// Changes whenever a session enters or leaves the history window or
    /// a closed one in it is written, so a client can tell whether the
    /// history it holds is the one this graph counts.
    pub history_digest: String,
    /// Days the history window reaches back.
    pub history_days: u64,
    /// Durable top-level projects grouping workstreams.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub projects: Vec<ProjectRecord>,
    /// Model-assigned groups of sessions.
    pub initiatives: Vec<InitiativeView>,
    /// Groups of related sessions (durable workstreams merged with model & PR/branch clusters).
    pub workstreams: Vec<WorkstreamView>,
    /// Live sessions stepping on each other: those of one worktree that
    /// edited the same uncommitted files, and pairs in separate checkouts
    /// on one pull request, branch or set of files.
    pub overlaps: Vec<Overlap>,
    /// The sessions of each muted overlap whose sessions are all listed.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub overlap_mutes: Vec<OverlapSessions>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pending_permissions: Vec<acp::PermissionView>,
    /// Unified actionable triage items awaiting disposition.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub inbox: Vec<InboxItemView>,
    /// First-class git working tree nodes referenced by shown sessions.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub worktrees: Vec<WorktreeNodeView>,
    /// First-class plans, docs, data files and mockups written by shown sessions.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<ArtifactView>,
    /// Scheduled agent-native event watches and reactions.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub watches: Vec<Watch>,
    /// Recent fired watch reactions, newest first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub watch_events: Vec<WatchEvent>,
    /// Sessions with work that waits to be read, in reading order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub review_queue: Vec<review_queue::Entry>,
    /// Grows whenever a leverage reading is asked for, starts, ends or is
    /// answered: the page asks for the reading it shows again.
    pub review_seq: u64,
    pub sessions: Vec<SessionView>,
    pub objects: Vec<ObjectView>,
    /// Unified bidirectional edges across all cataloged nodes.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub edges: Vec<GraphEdge>,
}

pub struct Snapshot {
    pub graph: Graph,
    pub details: BTreeMap<String, ObjectDetail>,
    pub sightings: BTreeMap<String, Vec<SightingRef>>,
    pub worktrees: BTreeMap<String, WorktreeNodeView>,
    pub artifacts: BTreeMap<String, ArtifactView>,
    /// Each session's own harness and transcript, by session id.
    pub transcripts: BTreeMap<String, (HarnessKind, PathBuf)>,
    /// The files each session's edit tools wrote, by session id, as
    /// absolute paths.
    pub written: BTreeMap<String, BTreeSet<String>>,
    /// The leverage readings kept and under way.
    pub reviews: Arc<review_queue::Published>,
    /// `graph` as JSON, encoded the first time it is served and shared by
    /// every request for this snapshot.
    pub graph_json: OnceLock<Arc<[u8]>>,
}

struct CachedHead {
    modified: SystemTime,
    size: u64,
    head: Option<Head>,
}

struct Loaded {
    /// The modification time and size of the file when it was scanned;
    /// `None` for facts read back from the store and not yet checked
    /// against the file.
    stamp: Option<(SystemTime, u64)>,
    facts: Facts,
}

#[derive(Clone)]
pub(crate) struct Discovered {
    pub(crate) file: SessionFile,
    pub(crate) head: Head,
    pub(crate) liveness: Liveness,
}

/// What a gather read from local disk and the database for a derive,
/// besides what the engine keeps in its caches.
#[derive(Default)]
struct World {
    /// Breadcrumbs of each root, mapping a transcript to its terminal.
    terminals: Vec<HashMap<PathBuf, String>>,
    /// Subagent transcripts of each gathered session, by session id.
    subagents: HashMap<String, Vec<PathBuf>>,
    /// The files of each gathered session that may be artifacts, by
    /// session id.
    candidates: HashMap<String, Vec<artifact::Candidate>>,
    /// What each candidate's file holds, by path.
    files: HashMap<String, artifact::ArtifactFile>,
    /// The canonical path of each worktree, artifact and written file.
    canon: HashMap<String, PathBuf>,
}

/// Which sessions a graph shows.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    /// Open sessions.
    Live,
    /// Sessions in the history window that are not open; open ones take
    /// part as relation targets.
    History,
}

/// Directories whose worktrees are probed.
#[derive(Default)]
struct Dirs {
    /// Those of open sessions.
    live: BTreeSet<String>,
    /// Those of sessions the history shows.
    closed: BTreeSet<String>,
}

/// What a derive wanted looked up on GitHub.
#[derive(Default)]
struct LookupWants {
    keys: Vec<ObjectKey>,
    branches: Vec<(String, String)>,
}

/// What an applied fetch calls for before the page sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Republish {
    /// Gather again: a session opened, or one can be scanned.
    Gather,
    /// Derive from what is held.
    Derive,
    /// Nothing the page shows changed.
    Nothing,
}

pub(crate) struct MergedEdge {
    pub(crate) kind: EdgeKind,
    /// The strongest kind transcript text gave, whatever raised `kind`.
    pub(crate) evidence: Option<EdgeKind>,
    /// The session is about the object. Decided once all its edges are known.
    pub(crate) main: bool,
    pub(crate) hint: Option<KindHint>,
    pub(crate) count: u32,
    pub(crate) anchors: Vec<String>,
    pub(crate) anchor_details: Vec<ObjectAnchor>,
    pub(crate) note: Option<String>,
    pub(crate) sightings: Vec<SightingRef>,
}

impl MergedEdge {
    pub(crate) fn of(kind: EdgeKind) -> MergedEdge {
        MergedEdge {
            kind,
            evidence: None,
            main: false,
            hint: None,
            count: 0,
            anchors: Vec::new(),
            anchor_details: Vec::new(),
            note: None,
            sightings: Vec::new(),
        }
    }
}

/// One session's scanned facts, merged across its transcripts.
pub(crate) struct Assembled {
    pub(crate) repository: Option<String>,
    pub(crate) branch: Option<String>,
    pub(crate) worktree: Option<Worktree>,
    pub(crate) subagents: usize,
    pub(crate) edges: BTreeMap<ObjectKey, MergedEdge>,
    pub(crate) files: BTreeSet<String>,
    pub(crate) spend: Spend,
    /// Transcripts whose facts are not held, so `spend` leaves them out.
    pub(crate) unread_transcripts: usize,
}

/// Which model-backed work a build may ask for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Thinking {
    /// Queue questions whose answers are missing, and group the sessions.
    Ask,
    /// Use the answers already stored; ask nothing.
    StoredOnly,
}

pub struct Engine {
    pub(crate) cfg: Config,
    pub(crate) store: Store,
    heads: HashMap<PathBuf, CachedHead>,
    transcripts: HashMap<PathBuf, Loaded>,
    resolutions: HashMap<ObjectKey, (i64, Resolution)>,
    worktrees: worktree::Cache,
    /// Branch each session was last seen on, by session id.
    branches: HashMap<String, String>,
    /// Pull request of each (repository, branch), and when it was looked up.
    branch_prs: HashMap<(String, String), (Instant, Option<ObjectKey>)>,
    /// When GitHub open PR discovery (`author:@me` & `review-requested:@me`) last ran.
    pr_discovery_at: Option<Instant>,
    authored_prs: BTreeSet<ObjectKey>,
    review_requested_prs: BTreeSet<ObjectKey>,
    /// Model replies by question digest.
    pub(crate) replies: HashMap<String, String>,
    /// Questions the latest build of open sessions wants answered.
    pub(crate) wanted: BTreeMap<String, (About, Ask)>,
    /// Questions being asked, with what each is about.
    pub(crate) in_flight: HashMap<String, About>,
    /// Questions whose transcript entry is gone.
    pub(crate) unanswerable: HashSet<String>,
    pub(crate) model_after: Option<Instant>,
    /// `model_after` as a wall-clock time, for the page.
    pub(crate) model_retry_at: Option<SystemTime>,
    /// Model calls failing since the latest that worked, and when one last
    /// worked.
    pub(crate) model_failing: Option<Failing>,
    pub(crate) model_ok: Option<SystemTime>,
    /// Refreshes failing since the latest that worked, and when one last
    /// worked.
    refresh_failing: Option<Failing>,
    refresh_ok: Option<SystemTime>,
    /// Every alert listed lately, by key, with when it was first listed.
    alert_memos: HashMap<String, AlertMemo>,
    /// The keys of the latest live graph's alerts.
    listed_alert_keys: Vec<String>,
    /// `generated_at` of the latest graph handed out, kept across restarts.
    last_published: Option<u64>,
    /// Pasted threads by question digest; `None` when the reply found none.
    pub(crate) pastes: HashMap<String, Option<PasteFacts>>,
    /// The latest grouping, as (name, session ids), shown to the model so
    /// names stay stable.
    pub(crate) last_initiatives: Vec<InitiativeView>,
    /// The objects the model last said each session is about, by session id.
    /// They stand while it is asked again.
    pub(crate) last_main: HashMap<String, Vec<ObjectKey>>,
    pinned: Vec<PinnedEdge>,
    node_edges: Vec<NodeEdgeRecord>,
    overlap_mutes: BTreeSet<OverlapSessions>,
    superseded: BTreeMap<String, String>,
    pub(crate) projects: BTreeMap<String, ProjectRecord>,
    pub(crate) durable_workstreams: BTreeMap<String, DurableWorkstream>,
    pub(crate) workstream_sessions: BTreeMap<String, String>,
    pub(crate) triage_states: BTreeMap<String, TriageRecord>,
    pub(crate) watches: BTreeMap<String, Watch>,
    pub(crate) watch_events: Vec<WatchEvent>,
    watches_in_flight: HashSet<String>,
    watched_open_ttl: i64,
    last_workstreams: Vec<WorkstreamView>,
    links: Option<Arc<Links>>,
    acp: Option<Arc<AcpHub>>,
    /// What the hub hosted when the refresh under way began. A graph is made
    /// from this one reading, so that its sessions, their activity and its
    /// permission requests agree with one another: a request that arrives
    /// while the graph is made is in the next one, with the session that
    /// waits for it.
    hosted: Arc<acp::AcpStateView>,
    version: u64,
    fingerprint: String,
    marked: Marked,
    /// Replies the build under way needed and has yet to mark as used.
    replies_used: Vec<String>,
    pub(crate) reviews: ReviewQueue,
    pruned: Option<Instant>,
    tools: Arc<Tools>,
    /// Every session listed by the latest gather, with liveness from the
    /// latest reading; hosting is applied when a graph is derived.
    listed: Vec<Discovered>,
    /// What the latest gather of open sessions read.
    world: World,
    /// Directories of open sessions and of those the history shows, as of
    /// the latest gather: the ones whose worktrees are probed.
    dirs: Dirs,
    fetching: HashSet<FetchKind>,
    /// What the harnesses last said about which sessions are open.
    liveness: Option<LivenessReading>,
    /// The poll asked for a new liveness reading.
    liveness_asked: bool,
    /// Whether a worktree reading has landed: lookups wait for the first.
    worktrees_read: bool,
    /// Kinds of fetch whose task stopped, and when they may run again.
    stopped_until: HashMap<FetchKind, Instant>,
    /// What the latest derive of open sessions, and of the history, wanted
    /// looked up.
    lookup_wants: LookupWants,
    history_lookup_wants: LookupWants,
    /// Discovered pull requests whose held lookup is missing or older than
    /// the discovery says they are.
    hydrate: BTreeSet<ObjectKey>,
    /// How GitHub lookups have been going.
    pub github_health: GitHubHealth,
}

/// When each stored row was last marked as used, in Unix seconds.
#[derive(Default)]
struct Marked {
    transcripts: HashMap<PathBuf, i64>,
    objects: HashMap<ObjectKey, i64>,
    branches: HashMap<String, i64>,
    replies: HashMap<String, i64>,
}

fn mark_due(marked: Option<&i64>, now: i64) -> bool {
    marked.is_none_or(|at| now - at >= MARK_EVERY)
}

pub(crate) fn unix_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

pub(crate) fn unix_millis(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// The closed sessions written within the history window: how many, and a
/// digest of which and when each was last written.
struct HistoryWindow {
    count: usize,
    digest: String,
}

/// Feeds what is written to it into a SHA-256 digest, so that a value can
/// be fingerprinted without its encoding being held.
struct HashWriter(Sha256);

impl std::io::Write for HashWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Engine {
    pub async fn open(cfg: Config) -> Result<Engine, store::Error> {
        let store = Store::open(&cfg.state_dir.join("switchboard.db"), unix_seconds()).await?;
        // Every model process runs under the settings kept there.
        if cfg.model.is_some() || cfg.reviews.readers.is_some() {
            crate::model::settle(&cfg.state_dir)?;
        }
        let reviews = ReviewQueue::new(cfg.reviews.clone());
        let tools = Arc::new(Tools {
            omp: cfg.omp.clone(),
            claude: cfg.claude.clone(),
            lsof: cfg.lsof.clone(),
            git: cfg.git.clone(),
            gh: cfg.gh.clone(),
        });
        let mut engine = Engine {
            cfg,
            store,
            heads: HashMap::new(),
            transcripts: HashMap::new(),
            resolutions: HashMap::new(),
            worktrees: worktree::Cache::default(),
            branches: HashMap::new(),
            branch_prs: HashMap::new(),
            pr_discovery_at: None,
            authored_prs: BTreeSet::new(),
            review_requested_prs: BTreeSet::new(),
            replies: HashMap::new(),
            wanted: BTreeMap::new(),
            in_flight: HashMap::new(),
            unanswerable: HashSet::new(),
            model_after: None,
            model_retry_at: None,
            model_failing: None,
            model_ok: None,
            refresh_failing: None,
            refresh_ok: None,
            alert_memos: HashMap::new(),
            listed_alert_keys: Vec::new(),
            last_published: None,
            pastes: HashMap::new(),
            last_initiatives: Vec::new(),
            last_main: HashMap::new(),
            pinned: Vec::new(),
            node_edges: Vec::new(),
            overlap_mutes: BTreeSet::new(),
            superseded: BTreeMap::new(),
            projects: BTreeMap::new(),
            durable_workstreams: BTreeMap::new(),
            workstream_sessions: BTreeMap::new(),
            triage_states: BTreeMap::new(),
            watches: BTreeMap::new(),
            watch_events: Vec::new(),
            watches_in_flight: HashSet::new(),
            watched_open_ttl: 30,
            last_workstreams: Vec::new(),
            links: None,
            acp: None,
            hosted: Arc::default(),
            version: 0,
            fingerprint: String::new(),
            marked: Marked::default(),
            replies_used: Vec::new(),
            reviews,
            pruned: None,
            tools,
            listed: Vec::new(),
            world: World::default(),
            dirs: Dirs::default(),
            fetching: HashSet::new(),
            liveness: None,
            liveness_asked: false,
            worktrees_read: false,
            stopped_until: HashMap::new(),
            lookup_wants: LookupWants::default(),
            history_lookup_wants: LookupWants::default(),
            hydrate: BTreeSet::new(),
            github_health: GitHubHealth::default(),
        };
        engine.load().await?;
        Ok(engine)
    }

    pub fn attach_runtime(&mut self, links: Arc<Links>, acp: Arc<AcpHub>) {
        self.links = Some(links);
        self.acp = Some(acp);
    }

    pub fn set_watched_open_ttl(&mut self, secs: i64) {
        self.watched_open_ttl = secs.clamp(1, OPEN_TTL);
    }

    /// Reads the stored lookups, branches and replies that builds work from.
    async fn load(&mut self) -> Result<(), store::Error> {
        self.resolutions = self
            .store
            .resolutions()
            .await?
            .into_iter()
            .map(|stored| (stored.key, (stored.fetched_at, stored.resolution)))
            .collect();
        self.branches = self.store.branches().await?.into_iter().collect();
        self.replies = self.store.replies().await?.into_iter().collect();
        self.pinned = self.store.pinned_edges().await?;
        self.node_edges = self.store.node_edges().await?;
        self.overlap_mutes = self.store.overlap_mutes().await?.into_iter().collect();
        self.superseded = self
            .store
            .superseded_sessions()
            .await?
            .into_iter()
            .collect();
        self.projects = self
            .store
            .projects()
            .await?
            .into_iter()
            .map(|p| (p.id.clone(), p))
            .collect();
        self.durable_workstreams = self
            .store
            .durable_workstreams()
            .await?
            .into_iter()
            .map(|w| (w.id.clone(), w))
            .collect();
        self.workstream_sessions = self
            .store
            .workstream_sessions()
            .await?
            .into_iter()
            .collect();
        self.triage_states = self
            .store
            .triage_states()
            .await?
            .into_iter()
            .map(|t| (t.item_key.clone(), t))
            .collect();
        self.watches = self
            .store
            .raw_watches()
            .await?
            .into_iter()
            .filter_map(|(_, raw)| serde_json::from_str::<Watch>(&raw).ok())
            .map(|w| (w.id.clone(), w))
            .collect();
        self.watch_events = self
            .store
            .raw_watch_events(50)
            .await?
            .into_iter()
            .filter_map(|(_, raw)| serde_json::from_str::<WatchEvent>(&raw).ok())
            .collect();
        self.reviews.load(&self.store).await?;

        for stored in self.store.alerts().await? {
            self.alert_memos.entry(stored.key).or_insert(AlertMemo {
                first_at_ms: stored.first_at_ms,
                listed_at: Some(stored.listed_at),
            });
        }

        // A reload during the run must not take the floor back.
        self.last_published = self.last_published.max(self.store.published().await?);

        Ok(())
    }

    pub async fn pin_object(
        &mut self,
        session_id: &str,
        target: &str,
        note: Option<String>,
    ) -> Result<String, String> {
        let (key, hint) = actions::parse_pin_target(target)?;
        let id = key.id();
        let edge = PinnedEdge {
            session_id: session_id.to_owned(),
            key,
            hint,
            note: note.map(|n| n.trim().to_owned()).filter(|n| !n.is_empty()),
        };
        self.store
            .put_pinned_edge(&edge, unix_seconds())
            .await
            .map_err(|e| e.to_string())?;
        self.pinned
            .retain(|p| !(p.session_id == edge.session_id && p.key == edge.key));
        self.pinned.push(edge);
        Ok(id)
    }

    /// Pins several `(session_id, target, note)` pairs in one engine mutation.
    pub async fn pin_objects(
        &mut self,
        pins: &[(String, String, Option<String>)],
    ) -> Result<Vec<String>, String> {
        let mut ids = Vec::with_capacity(pins.len());
        let now = unix_seconds();
        for (session_id, target, note) in pins {
            let Ok((key, hint)) = actions::parse_pin_target(target) else {
                continue;
            };
            let id = key.id();
            let edge = PinnedEdge {
                session_id: session_id.clone(),
                key,
                hint,
                note: note
                    .as_deref()
                    .map(|n| n.trim().to_owned())
                    .filter(|n| !n.is_empty()),
            };
            self.store
                .put_pinned_edge(&edge, now)
                .await
                .map_err(|e| e.to_string())?;
            self.pinned
                .retain(|p| !(p.session_id == edge.session_id && p.key == edge.key));
            self.pinned.push(edge);
            ids.push(id);
        }
        Ok(ids)
    }

    /// Creates a bidirectional manual link between any two graph nodes (or a
    /// node URI and a GitHub/Slack/https URL target).
    pub async fn link_nodes(
        &mut self,
        a: &str,
        b: &str,
        note: Option<String>,
    ) -> Result<(String, String), String> {
        let norm_note = note.map(|n| n.trim().to_owned()).filter(|n| !n.is_empty());
        let (a_uri, a_pin) = self.normalize_link_endpoint(a)?;
        let (b_uri, b_pin) = self.normalize_link_endpoint(b)?;
        if a_uri == b_uri {
            return Err("cannot link a node to itself".into());
        }
        // If linking a session to an object (by URL, owner/repo#N, or object:<id>),
        // also record a `pinned_edges` row so it behaves as a first-class Pinned edge.
        if let Some(sid) = a_uri.strip_prefix("session:") {
            if let Some((key, hint)) = b_pin.clone() {
                let edge = PinnedEdge {
                    session_id: sid.to_owned(),
                    key,
                    hint,
                    note: norm_note.clone(),
                };
                self.store
                    .put_pinned_edge(&edge, unix_seconds())
                    .await
                    .map_err(|e| e.to_string())?;
                self.pinned
                    .retain(|p| !(p.session_id == edge.session_id && p.key == edge.key));
                self.pinned.push(edge);
            }
        } else if let Some(sid) = b_uri.strip_prefix("session:")
            && let Some((key, hint)) = a_pin.clone()
        {
            let edge = PinnedEdge {
                session_id: sid.to_owned(),
                key,
                hint,
                note: norm_note.clone(),
            };
            self.store
                .put_pinned_edge(&edge, unix_seconds())
                .await
                .map_err(|e| e.to_string())?;
            self.pinned
                .retain(|p| !(p.session_id == edge.session_id && p.key == edge.key));
            self.pinned.push(edge);
        }

        let now = unix_seconds();
        let (first, second) = if a_uri <= b_uri {
            (a_uri.clone(), b_uri.clone())
        } else {
            (b_uri.clone(), a_uri.clone())
        };
        self.store
            .put_node_edge(&first, &second, "linked", norm_note.as_deref(), now)
            .await
            .map_err(|e| e.to_string())?;
        self.node_edges
            .retain(|e| !(e.a_uri == first && e.b_uri == second && e.kind == "linked"));
        self.node_edges.push(NodeEdgeRecord {
            a_uri: first,
            b_uri: second,
            kind: "linked".to_owned(),
            note: norm_note,
            created_at: now,
        });
        Ok((a_uri, b_uri))
    }

    pub async fn unlink_nodes(&mut self, a: &str, b: &str) -> Result<bool, String> {
        let a_trimmed = a.trim();
        let b_trimmed = b.trim();
        let mut removed = self
            .store
            .delete_node_edge(a_trimmed, b_trimmed)
            .await
            .map_err(|e| e.to_string())?;
        self.node_edges.retain(|e| {
            !((e.a_uri == a_trimmed && e.b_uri == b_trimmed)
                || (e.a_uri == b_trimmed && e.b_uri == a_trimmed))
        });
        if let (Some(sid), Some(oid)) = (
            a_trimmed.strip_prefix("session:"),
            b_trimmed.strip_prefix("object:"),
        ) {
            removed |= self.unpin_object(sid, oid).await?;
        } else if let (Some(sid), Some(oid)) = (
            b_trimmed.strip_prefix("session:"),
            a_trimmed.strip_prefix("object:"),
        ) {
            removed |= self.unpin_object(sid, oid).await?;
        }
        Ok(removed)
    }

    fn normalize_link_endpoint(&self, raw: &str) -> Result<NormalizedEndpoint, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.len() > 2_048 {
            return Err("link endpoint cannot be empty or overly long".into());
        }
        if let Some(oid) = trimmed.strip_prefix("object:") {
            let key = self
                .resolutions
                .keys()
                .find(|k| k.id() == oid)
                .cloned()
                .or_else(|| {
                    self.pinned
                        .iter()
                        .find(|p| p.key.id() == oid)
                        .map(|p| p.key.clone())
                })
                .or_else(|| self.authored_prs.iter().find(|k| k.id() == oid).cloned())
                .or_else(|| {
                    self.review_requested_prs
                        .iter()
                        .find(|k| k.id() == oid)
                        .cloned()
                });
            let hint = key
                .as_ref()
                .filter(|k| {
                    self.authored_prs.contains(*k) || self.review_requested_prs.contains(*k)
                })
                .map(|_| KindHint::PullRequest);
            return Ok((trimmed.to_owned(), key.map(|k| (k, hint))));
        }
        if trimmed.starts_with("session:")
            || trimmed.starts_with("worktree:")
            || trimmed.starts_with("artifact:")
            || trimmed.starts_with("workstream:")
        {
            return Ok((trimmed.to_owned(), None));
        }
        let (key, hint) = actions::parse_pin_target(trimmed)?;
        let uri = format!("object:{}", key.id());
        Ok((uri, Some((key, hint))))
    }

    pub async fn unpin_object(&mut self, session_id: &str, object: &str) -> Result<bool, String> {
        let parsed = actions::parse_pin_target(object).ok().map(|(k, _)| k);
        let found = self
            .pinned
            .iter()
            .find(|p| {
                p.session_id == session_id
                    && (p.key.id() == object
                        || p.key.canonical() == object
                        || p.key.url().as_deref() == Some(object)
                        || parsed.as_ref() == Some(&p.key))
            })
            .map(|p| p.key.clone());
        let Some(key) = found else {
            return Ok(false);
        };
        let removed = self
            .store
            .delete_pinned_edge(session_id, &key)
            .await
            .map_err(|e| e.to_string())?;
        self.pinned
            .retain(|p| !(p.session_id == session_id && p.key == key));
        Ok(removed)
    }

    /// Hides the overlap of exactly these sessions until one joins or leaves
    /// it.
    pub async fn mute_overlap(&mut self, sessions: OverlapSessions) -> Result<(), String> {
        self.store
            .put_overlap_mute(&sessions, unix_seconds())
            .await
            .map_err(|e| e.to_string())?;
        self.overlap_mutes.insert(sessions);
        Ok(())
    }

    pub async fn unmute_overlap(&mut self, sessions: &OverlapSessions) -> Result<bool, String> {
        let removed = self
            .store
            .delete_overlap_mute(sessions)
            .await
            .map_err(|e| e.to_string())?;
        self.overlap_mutes.remove(sessions);
        Ok(removed)
    }

    pub async fn mark_superseded(&mut self, donor: &str, survivor: &str) -> Result<(), String> {
        if donor == survivor || donor.is_empty() || survivor.is_empty() {
            return Err("donor and survivor must be distinct session ids".into());
        }
        self.store
            .put_superseded_session(donor, survivor, unix_seconds())
            .await
            .map_err(|e| e.to_string())?;
        self.superseded
            .insert(donor.to_owned(), survivor.to_owned());
        Ok(())
    }

    pub async fn unmark_superseded(&mut self, donor: &str) -> Result<bool, String> {
        let removed = self
            .store
            .delete_superseded_session(donor)
            .await
            .map_err(|e| e.to_string())?;
        self.superseded.remove(donor);
        Ok(removed)
    }

    pub async fn upsert_project(
        &mut self,
        id: Option<String>,
        name: String,
        hue: Option<String>,
    ) -> Result<String, String> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err("project name cannot be empty".into());
        }
        let now = unix_seconds();
        let pid = id
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                format!(
                    "proj-{}",
                    hex(&Sha256::digest(format!("{trimmed}:{now}").as_bytes())[..4])
                )
            });
        let created_at = self.projects.get(&pid).map_or(now, |p| p.created_at);
        let record = ProjectRecord {
            id: pid.clone(),
            name: clip(trimmed, 80),
            hue: hue.map(|h| h.trim().to_owned()).filter(|h| !h.is_empty()),
            created_at,
            updated_at: now,
        };
        self.store
            .put_project(&record)
            .await
            .map_err(|e| e.to_string())?;
        self.projects.insert(pid.clone(), record);
        Ok(pid)
    }

    pub async fn delete_project(&mut self, id: &str) -> Result<bool, String> {
        let removed = self
            .store
            .delete_project(id)
            .await
            .map_err(|e| e.to_string())?;
        self.projects.remove(id);
        for ws in self.durable_workstreams.values_mut() {
            if ws.project_id.as_deref() == Some(id) {
                ws.project_id = None;
            }
        }
        Ok(removed)
    }

    /// Creates or updates a durable workstream. Passing the `id` of an inferred
    /// workstream promotes it in place and records its current members.
    pub async fn upsert_workstream(
        &mut self,
        id: Option<String>,
        name: Option<String>,
        project_id: Option<String>,
        status: Option<WorkstreamStatus>,
        summary: Option<String>,
        decisions: Option<String>,
    ) -> Result<String, String> {
        let now = unix_seconds();
        let clean_opt = |s: &str, max: usize| {
            let trimmed = clip(s.trim(), max);
            (!trimmed.is_empty()).then_some(trimmed)
        };
        let requested_id = id.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
        let existing = requested_id
            .as_deref()
            .and_then(|wid| self.durable_workstreams.get(wid).cloned());
        let inferred = requested_id
            .as_deref()
            .and_then(|wid| self.last_workstreams.iter().find(|w| w.id == wid).cloned());

        let wid = requested_id.unwrap_or_else(|| {
            let seed = name.as_deref().unwrap_or("workstream");
            format!(
                "ws-{}",
                hex(&Sha256::digest(format!("{seed}:{now}").as_bytes())[..4])
            )
        });

        let final_name = name
            .map(|n| n.trim().to_owned())
            .filter(|n| !n.is_empty())
            .or_else(|| existing.as_ref().map(|e| e.name.clone()))
            .or_else(|| inferred.as_ref().map(|i| i.name.clone()))
            .ok_or_else(|| "workstream name cannot be empty".to_owned())?;

        let record = DurableWorkstream {
            id: wid.clone(),
            project_id: match project_id {
                Some(pid) => clean_opt(&pid, 64),
                None => existing.as_ref().and_then(|e| e.project_id.clone()),
            },
            name: clip(&final_name, 100),
            status: status
                .or_else(|| existing.as_ref().map(|e| e.status))
                .unwrap_or(WorkstreamStatus::Active),
            summary: match summary {
                Some(sum) => clean_opt(&sum, 800),
                None => existing
                    .as_ref()
                    .and_then(|e| e.summary.clone())
                    .or_else(|| inferred.as_ref().and_then(|i| i.summary.clone())),
            },
            decisions: match decisions {
                Some(dec) => clean_opt(&dec, 4000),
                None => existing.as_ref().and_then(|e| e.decisions.clone()),
            },
            created_at: existing.as_ref().map_or(now, |e| e.created_at),
            updated_at: now,
        };

        self.store
            .put_durable_workstream(&record)
            .await
            .map_err(|e| e.to_string())?;
        self.durable_workstreams.insert(wid.clone(), record);

        // When promoting an inferred workstream for the first time, persist its
        // current member sessions so they remain attached across restarts.
        if existing.is_none()
            && let Some(inf) = inferred
        {
            for sid in inf.sessions {
                if !self.workstream_sessions.contains_key(&sid) {
                    self.store
                        .put_workstream_session(&sid, Some(&wid), now)
                        .await
                        .map_err(|e| e.to_string())?;
                    self.workstream_sessions.insert(sid, wid.clone());
                }
            }
        }
        Ok(wid)
    }

    pub async fn delete_workstream(&mut self, id: &str) -> Result<bool, String> {
        let removed = self
            .store
            .delete_durable_workstream(id)
            .await
            .map_err(|e| e.to_string())?;
        self.durable_workstreams.remove(id);
        self.workstream_sessions.retain(|_, wid| wid != id);
        Ok(removed)
    }

    pub async fn move_sessions_to_workstream(
        &mut self,
        sessions: &[String],
        workstream_id: Option<String>,
    ) -> Result<(), String> {
        let target = workstream_id
            .map(|w| w.trim().to_owned())
            .filter(|w| !w.is_empty());
        if let Some(ref wid) = target
            && !self.durable_workstreams.contains_key(wid)
        {
            // Promote an inferred workstream if targeted by id, else error cleanly.
            if self.last_workstreams.iter().any(|w| w.id == *wid) {
                let _ = self
                    .upsert_workstream(Some(wid.clone()), None, None, None, None, None)
                    .await?;
            } else {
                return Err(format!("unknown workstream {wid}"));
            }
        }
        let now = unix_seconds();
        for sid in sessions {
            let sid = sid.trim();
            if sid.is_empty() {
                continue;
            }
            self.store
                .put_workstream_session(sid, target.as_deref(), now)
                .await
                .map_err(|e| e.to_string())?;
            match &target {
                Some(wid) => {
                    self.workstream_sessions.insert(sid.to_owned(), wid.clone());
                }
                None => {
                    self.workstream_sessions.remove(sid);
                }
            }
        }
        Ok(())
    }

    pub async fn mark_triage(
        &mut self,
        items: &[(String, String)],
        disposition: Option<TriageDisposition>,
    ) -> Result<(), String> {
        let now = unix_seconds();
        for (item_key, state_digest) in items {
            if item_key.trim().is_empty() {
                continue;
            }
            match disposition {
                Some(disp) => {
                    let rec = TriageRecord {
                        item_key: item_key.clone(),
                        disposition: disp,
                        state_digest: state_digest.clone(),
                        updated_at: now,
                    };
                    self.store
                        .put_triage_state(&rec)
                        .await
                        .map_err(|e| e.to_string())?;
                    self.triage_states.insert(item_key.clone(), rec);
                }
                None => {
                    self.store
                        .delete_triage_state(item_key)
                        .await
                        .map_err(|e| e.to_string())?;
                    self.triage_states.remove(item_key);
                }
            }
        }
        Ok(())
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "watch creation carries compiled trigger and baseline state"
    )]
    pub async fn create_watch(
        &mut self,
        id: Option<String>,
        target_session: String,
        raw_text: String,
        trigger: EventTrigger,
        repeat: WatchRepeat,
        baseline_fingerprint: Option<String>,
        evaluate_now: bool,
    ) -> Result<Watch, String> {
        let now = unix_seconds();
        let wid = id
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                format!(
                    "watch-{}",
                    hex(&Sha256::digest(
                        format!("{target_session}:{raw_text}:{now}:{}", self.watches.len())
                            .as_bytes()
                    )[..4])
                )
            });
        let last_eval = if evaluate_now {
            None
        } else {
            baseline_fingerprint.clone()
        };
        if evaluate_now {
            self.invalidate_watched_object(trigger.subject_uri.as_deref());
        }
        let watch = Watch {
            id: wid.clone(),
            target_session,
            raw_text,
            trigger,
            repeat,
            status: WatchStatus::Active,
            created_at: now,
            updated_at: now,
            baseline_fingerprint,
            last_evaluated_fingerprint: last_eval,
            last_fired_fingerprint: None,
            last_reason: None,
            fire_count: 0,
        };
        let raw = serde_json::to_string(&watch).map_err(|e| e.to_string())?;
        self.store
            .put_raw_watch(&wid, &raw, watch.created_at, watch.updated_at)
            .await
            .map_err(|e| e.to_string())?;
        self.watches.insert(wid, watch.clone());
        Ok(watch)
    }

    pub async fn patch_watch(
        &mut self,
        id: &str,
        status: Option<WatchStatus>,
        repeat: Option<WatchRepeat>,
        recompiled: Option<(String, EventTrigger)>,
        current_fingerprint: Option<String>,
        evaluate_now: bool,
    ) -> Result<Watch, String> {
        let Some(mut watch) = self.watches.get(id).cloned() else {
            return Err(format!("unknown watch {id}"));
        };
        let now = unix_seconds();
        if let Some((raw_text, trigger)) = recompiled {
            watch.raw_text = raw_text;
            watch.trigger = trigger;
        }
        if let Some(rep) = repeat {
            watch.repeat = rep;
        }
        if let Some(st) = status {
            if st == WatchStatus::Active && watch.status != WatchStatus::Active && !evaluate_now {
                watch.last_evaluated_fingerprint = current_fingerprint;
                watch.last_fired_fingerprint = None;
            }
            watch.status = st;
        }
        if evaluate_now {
            watch.status = WatchStatus::Active;
            watch.last_evaluated_fingerprint = None;
            watch.last_fired_fingerprint = None;
            self.invalidate_watched_object(watch.trigger.subject_uri.as_deref());
        }
        watch.updated_at = now;
        let raw = serde_json::to_string(&watch).map_err(|e| e.to_string())?;
        self.store
            .put_raw_watch(&watch.id, &raw, watch.created_at, watch.updated_at)
            .await
            .map_err(|e| e.to_string())?;
        self.watches.insert(watch.id.clone(), watch.clone());
        Ok(watch)
    }

    pub async fn delete_watch(&mut self, id: &str) -> Result<bool, String> {
        let removed = self
            .store
            .delete_raw_watch(id)
            .await
            .map_err(|e| e.to_string())?;
        self.watches.remove(id);
        self.watches_in_flight.remove(id);
        self.watch_events.retain(|ev| ev.watch_id != id);
        Ok(removed)
    }

    fn invalidate_watched_object(&mut self, subject_uri: Option<&str>) {
        // Age cached resolutions (`fetched_at = 0`) instead of deleting them,
        // so existing titles/CI stay visible while the next GitHub fetch runs.
        if let Some(oid) = subject_uri.and_then(|u| u.strip_prefix("object:")) {
            for (k, (fetched_at, _)) in &mut self.resolutions {
                if k.id() == oid {
                    *fetched_at = 0;
                }
            }
        } else {
            for (fetched_at, res) in self.resolutions.values_mut() {
                if matches!(
                    res,
                    Resolution::Resolved(s)
                        if s.kind == SourceKind::PullRequest
                            && matches!(s.state, Some(State::Open | State::Draft))
                ) {
                    *fetched_at = 0;
                }
            }
        }
    }

    pub fn due_watch_evaluations(
        &mut self,
        snapshot: &Snapshot,
        max_in_flight: usize,
    ) -> Vec<DueWatchEval> {
        let limit = max_in_flight.saturating_sub(self.watches_in_flight.len());
        if limit == 0 {
            return Vec::new();
        }
        let mut due = Vec::new();
        for watch in self.watches.values() {
            if due.len() >= limit {
                break;
            }
            if watch.status != WatchStatus::Active || self.watches_in_flight.contains(&watch.id) {
                continue;
            }
            let (state_text, fp) = watch::scope_snapshot_and_fingerprint(watch, snapshot);
            if watch.last_evaluated_fingerprint.as_deref() == Some(fp.as_str()) {
                continue;
            }
            if watch.repeat == WatchRepeat::Standing
                && watch.last_fired_fingerprint.as_deref() == Some(fp.as_str())
            {
                continue;
            }
            self.watches_in_flight.insert(watch.id.clone());
            due.push(DueWatchEval {
                watch: watch.clone(),
                fingerprint: fp,
                state_text,
            });
        }
        due
    }

    pub async fn complete_watch_eval(
        &mut self,
        finished: WatchEvalFinished,
    ) -> Result<bool, String> {
        self.watches_in_flight.remove(&finished.watch_id);
        let WatchEvalResult::Evaluated { outcome, delivery } = finished.result else {
            return Ok(false);
        };
        let Some(mut watch) = self.watches.get(&finished.watch_id).cloned() else {
            return Ok(false);
        };
        // If the watch was paused while evaluation was in flight, discard the stale result.
        if watch.status != WatchStatus::Active {
            return Ok(false);
        }
        // If the watch triggered while paused/inactive, delivery was skipped (`None`).
        // Discard the stale undelivered result so a paused-then-resumed `Once` watch
        // is neither disarmed nor falsely marked evaluated/fired.
        if outcome.triggered && delivery.is_none() {
            return Ok(false);
        }
        let now = unix_seconds();
        watch.last_evaluated_fingerprint = Some(finished.fingerprint.clone());
        watch.last_reason = Some(outcome.reason.clone());
        watch.updated_at = now;

        if outcome.triggered
            && let Some(delivery_result) = delivery
        {
            let delivered_ok = delivery_result.is_ok();
            watch.fire_count += 1;
            watch.last_fired_fingerprint = Some(finished.fingerprint);
            // Only disarm a one-shot watch when delivery succeeded.
            if watch.repeat == WatchRepeat::Once && delivered_ok {
                watch.status = WatchStatus::Triggered;
            }
            if let Ok(ref delivered_sid) = delivery_result
                && delivered_sid != &watch.target_session
            {
                watch.target_session.clone_from(delivered_sid);
            }
            let ev_id = format!(
                "wev-{}",
                hex(&Sha256::digest(
                    format!("{}:{}:{}", watch.id, watch.fire_count, now).as_bytes()
                )[..4])
            );
            let delivery_status = match &delivery_result {
                Ok(_) => "delivered".to_owned(),
                Err(why) => format!("failed: {why}"),
            };
            let event = WatchEvent {
                id: ev_id.clone(),
                watch_id: watch.id.clone(),
                target_session: watch.target_session.clone(),
                delivered_session: delivery_result.ok(),
                reason: outcome.reason,
                prompt_sent: outcome.prompt,
                delivery_status,
                fired_at: now,
            };
            let raw_ev = serde_json::to_string(&event).map_err(|e| e.to_string())?;
            self.store
                .put_raw_watch_event(&ev_id, &watch.id, now, &raw_ev)
                .await
                .map_err(|e| e.to_string())?;
            self.watch_events.insert(0, event);
            self.watch_events.truncate(50);
        }

        let raw_watch = serde_json::to_string(&watch).map_err(|e| e.to_string())?;
        self.store
            .put_raw_watch(&watch.id, &raw_watch, watch.created_at, watch.updated_at)
            .await
            .map_err(|e| e.to_string())?;
        self.watches.insert(watch.id.clone(), watch);
        Ok(true)
    }

    /// Notes that the build under way needed the reply to `digest`.
    pub(crate) fn uses_reply(&mut self, digest: &str) {
        if mark_due(self.marked.replies.get(digest), unix_seconds()) {
            self.replies_used.push(digest.to_owned());
        }
    }

    /// Marks the replies a build needed. Reading them happens in code that
    /// cannot wait for the database, so they are marked after it.
    async fn mark_replies(&mut self) -> Result<(), store::Error> {
        let now = unix_seconds();
        for digest in std::mem::take(&mut self.replies_used) {
            self.store.mark_used(Used::Reply(&digest), now).await?;
            self.marked.replies.insert(digest, now);
        }
        Ok(())
    }

    /// Once a day, removes stored rows that nothing needs any more: rows no
    /// build has used for the retention, and rows of sessions that are gone.
    async fn prune(&mut self, sessions: &[Discovered]) -> Result<(), store::Error> {
        if self.pruned.is_some_and(|at| at.elapsed() < PRUNE_EVERY) {
            return Ok(());
        }
        self.pruned = Some(Instant::now());
        // History shows a closed session for its whole window without
        // marking anything until the list is opened.
        let kept = (RETENTION + self.cfg.history).as_secs() as i64;
        let existing: HashSet<&str> = sessions
            .iter()
            .map(|session| session.head.header.id.as_str())
            .collect();
        let pruned = self.store.prune(unix_seconds() - kept, &existing).await?;

        if pruned.total() > 0 {
            tracing::info!(
                transcripts = pruned.transcripts,
                objects = pruned.objects,
                branches = pruned.branches,
                model_replies = pruned.model_replies,
                "removed stale rows"
            );
            // What was read at start may name rows that are now gone.
            self.load().await?;
        }

        let alert_cutoff = unix_seconds() - ALERT_RETENTION.as_secs() as i64;
        let forgotten = self.store.prune_alerts(alert_cutoff).await?;
        let listed: HashSet<&str> = self.listed_alert_keys.iter().map(String::as_str).collect();
        self.alert_memos.retain(|key, memo| {
            listed.contains(key.as_str()) || memo.listed_at.is_some_and(|at| at >= alert_cutoff)
        });

        if forgotten > 0 {
            tracing::info!(
                alerts = forgotten,
                "forgot alerts no graph listed for a week"
            );
        }

        // Trim in-memory caches so long-running daemons do not grow without bound.
        let mark_cutoff = unix_seconds() - kept;
        self.pastes
            .retain(|digest, _| self.replies.contains_key(digest));
        self.marked
            .transcripts
            .retain(|path, _| self.transcripts.contains_key(path) || self.heads.contains_key(path));
        self.marked
            .objects
            .retain(|key, &mut at| at >= mark_cutoff || self.resolutions.contains_key(key));
        self.marked
            .branches
            .retain(|id, _| existing.contains(id.as_str()) || self.branches.contains_key(id));
        self.marked
            .replies
            .retain(|digest, _| self.replies.contains_key(digest));
        self.branch_prs
            .retain(|_, (at, _)| at.elapsed() < BRANCH_PR_TTL);
        // Every session ever written is listed; only those a build can show
        // keep their directories' lookups.
        let active_cwds: HashSet<&str> = sessions
            .iter()
            .filter(|session| session.liveness == Liveness::Live || self.in_history(session))
            .map(|session| session.head.header.cwd.as_str())
            .collect();
        self.worktrees.prune(&active_cwds);
        Ok(())
    }

    fn finalize_live_snapshot(
        &mut self,
        mut snapshot: Snapshot,
        history: HistoryWindow,
        lease_error: Option<String>,
    ) -> Arc<Snapshot> {
        snapshot.graph.lease_error = lease_error;
        snapshot.graph.history_count = history.count;
        snapshot.graph.history_digest = history.digest;
        snapshot.graph.health = self.health();
        snapshot.graph.stalls = stalls(&snapshot.graph.sessions);
        // Later than every graph handed out, even when the clock stepped
        // back, so a client marking the latest one it saw sees new alerts.
        let generated_at =
            unix_millis(SystemTime::now()).max(self.last_published.map_or(0, |at| at + 1));
        snapshot.graph.alerts = self.list_alerts(&snapshot.graph.inbox, generated_at);

        // A struct of strings, numbers and enums cannot fail to encode, and
        // the digest takes every byte written to it.
        let mut digest = HashWriter(Sha256::new());
        serde_json::to_writer(&mut digest, &snapshot.graph)
            .expect("a graph of strings, numbers and enums encodes");
        let fingerprint = hex(&digest.0.finalize());
        if fingerprint != self.fingerprint {
            self.fingerprint = fingerprint;
            self.version += 1;
        }
        snapshot.graph.version = self.version;
        snapshot.graph.generated_at = generated_at;
        Arc::new(snapshot)
    }

    /// Brings the graph of open sessions up to date from local disk and the
    /// database, and returns it. A failure is kept for the page; the caller
    /// shows it by deriving again from what is held.
    pub async fn refresh(&mut self) -> Result<Arc<Snapshot>, store::Error> {
        let refreshed = self.refresh_once().await;

        if let Err(err) = &refreshed {
            Failing::note(&mut self.refresh_failing, err.to_string());
        }

        refreshed
    }

    /// Writes down that the graph made at `generated_at` is about to be
    /// handed out, with the alerts first listed since the last write and,
    /// once a day, that the standing ones are still listed. Called before
    /// the graph goes out, so no client sees an alert time a restart could
    /// change. An alert first listed after this graph is new to a client
    /// that saw it.
    pub async fn mark_published(&mut self, generated_at: u64) -> Result<(), store::Error> {
        self.last_published = Some(generated_at);
        let now = unix_seconds();
        let due: Vec<(&str, u64)> = self
            .listed_alert_keys
            .iter()
            .filter_map(|key| {
                let memo = self.alert_memos.get(key)?;
                mark_due(memo.listed_at.as_ref(), now).then_some((key.as_str(), memo.first_at_ms))
            })
            .collect();
        self.store.save_alerts(generated_at, &due, now).await?;

        for (key, _) in due {
            if let Some(memo) = self.alert_memos.get_mut(key) {
                memo.listed_at = Some(now);
            }
        }

        Ok(())
    }

    /// The alerts the inbox raises: a session that needs the user now, not
    /// pull requests, watches, reviews or overlaps. Each keeps the time it
    /// was first listed. One not listed before is dated when its state
    /// began, as the transcript says, but after the latest graph handed out
    /// and no later than `generated_at`, the graph that lists it: a client
    /// that saw an earlier graph shows it, and one that sees this graph
    /// does not show it twice.
    fn list_alerts(&mut self, inbox: &[InboxItemView], generated_at: u64) -> Vec<AlertView> {
        let floor = self.last_published.map_or(0, |at| at + 1);
        let mut alerts = Vec::new();

        for item in inbox {
            let Some(session) = item.session_id.as_deref() else {
                continue;
            };

            match item.kind {
                InboxKind::Permission
                | InboxKind::AgentWaiting
                | InboxKind::TurnFailed
                | InboxKind::TurnUnread => {}
                InboxKind::PrAttention
                | InboxKind::WatchFired
                | InboxKind::ReviewDue
                | InboxKind::CriticalOverlap => continue,
            }

            let key = format!("{}:{}", item.key, item.state_digest);
            let memo = self
                .alert_memos
                .entry(key.clone())
                .or_insert_with(|| AlertMemo {
                    first_at_ms: item.at.max(floor).min(generated_at),
                    listed_at: None,
                });
            alerts.push(AlertView {
                key,
                session: session.to_owned(),
                title: item.title.clone(),
                detail: item.detail.clone(),
                at: memo.first_at_ms,
            });
        }

        self.listed_alert_keys = alerts.iter().map(|alert| alert.key.clone()).collect();
        alerts
    }

    /// What the page is told is failing.
    fn health(&self) -> Health {
        Health {
            github: self.github_health.trouble(),
            refresh: self
                .refresh_failing
                .as_ref()
                .map(|failing| failing.trouble(None, self.refresh_ok)),
            model: self
                .model_failing
                .as_ref()
                .map(|failing| failing.trouble(self.model_retry_at, self.model_ok)),
        }
    }

    async fn refresh_once(&mut self) -> Result<Arc<Snapshot>, store::Error> {
        let started = Instant::now();
        self.world = self.gather(Scope::Live).await?;
        // Before deriving, so the graph this refresh makes says it worked; a
        // step after it that fails notes the failure again.
        self.refresh_failing = None;
        self.refresh_ok = Some(SystemTime::now());
        let gathered = started.elapsed();
        let snapshot = self.derive_live();
        let derived = started.elapsed();
        self.mark_used(Scope::Live).await?;
        let marked = started.elapsed();
        let sessions = std::mem::take(&mut self.listed);
        let pruned = self.prune(&sessions).await;
        self.listed = sessions;
        pruned?;
        self.forget_closed_sessions();
        tracing::debug!(
            gather_ms = gathered.as_millis() as u64,
            derive_ms = (derived - gathered).as_millis() as u64,
            mark_ms = (marked - derived).as_millis() as u64,
            prune_ms = (started.elapsed() - marked).as_millis() as u64,
            "refreshed"
        );

        Ok(snapshot)
    }

    /// Derives the graph of open sessions again from what is held, with
    /// what the hub hosts now: after a change made on the page, or a fetch
    /// that changed no session's facts.
    pub fn rederive(&mut self) -> Arc<Snapshot> {
        self.hosted = self.hosted_now();
        self.derive_live()
    }

    /// Sessions that are not open and were written within the history window,
    /// newest first. Open sessions take part only as relation targets.
    pub async fn history(&mut self) -> Result<Arc<Snapshot>, store::Error> {
        let world = self.gather(Scope::History).await?;
        let (participants, shown, window) = self.participants(Scope::History);
        let participants: Vec<&Discovered> = participants.iter().collect();
        let mut snapshot = self.derive(&world, &participants, &shown, Scope::History);
        snapshot.graph.history_digest = window.digest;
        self.mark_used(Scope::History).await?;
        self.forget_closed_sessions();
        snapshot.graph.sessions.sort_by(|a, b| {
            (std::cmp::Reverse(a.modified), &a.id).cmp(&(std::cmp::Reverse(b.modified), &b.id))
        });
        snapshot.graph.lease_error = self.lease_error();
        snapshot.graph.history_count = snapshot.graph.sessions.len();
        snapshot.graph.version = self.version;
        snapshot.graph.generated_at = unix_millis(SystemTime::now());
        Ok(Arc::new(snapshot))
    }

    /// The graph of open sessions once every fetch it waits on has run, for
    /// commands that have no daemon to fetch in the background.
    pub async fn settle(&mut self) -> Result<Arc<Snapshot>, store::Error> {
        self.settle_in(Scope::Live).await
    }

    /// As [`Engine::settle`], for the history.
    pub async fn settle_history(&mut self) -> Result<Arc<Snapshot>, store::Error> {
        self.settle_in(Scope::History).await
    }

    async fn settle_in(&mut self, scope: Scope) -> Result<Arc<Snapshot>, store::Error> {
        let mut snapshot = self.build(scope).await?;

        for _ in 0..SETTLE_ROUNDS {
            let now = Instant::now();
            // Which sessions are open and which branches they are on decide
            // what is looked up, so GitHub waits until nothing local is due:
            // one request then holds what the graph wants.
            let mut fetches = self.due(now, false);

            if fetches.is_empty() {
                fetches = self.due(now, true);
            }

            if fetches.is_empty() {
                break;
            }

            self.run_inline(fetches).await?;
            snapshot = self.build(scope).await?;
        }

        Ok(snapshot)
    }

    /// The graph of open sessions once the harnesses have said which are
    /// open and their directories are identified and scanned, so that a
    /// daemon's first graph shows what is open, scanned. The history's
    /// directories, idle sibling worktrees and GitHub are left to the
    /// background; GitHub may not answer.
    pub async fn settle_local(&mut self) -> Result<Arc<Snapshot>, store::Error> {
        let mut snapshot = self.refresh().await?;
        let closed = BTreeSet::new();

        for _ in 0..SETTLE_ROUNDS {
            let mut fetches = Vec::new();

            if let Some(request) = self.take_liveness_request() {
                fetches.push(Fetch::Liveness(request));
            }

            if let Some(request) =
                self.worktrees
                    .due(Instant::now(), &self.dirs.live, &closed, false)
            {
                fetches.push(Fetch::Worktrees(request));
            }

            if fetches.is_empty() {
                break;
            }

            self.run_inline(fetches).await?;
            snapshot = self.refresh().await?;
        }

        Ok(snapshot)
    }

    /// Runs `fetches` side by side and applies what they came to.
    async fn run_inline(&mut self, fetches: Vec<Fetch>) -> Result<(), store::Error> {
        let running: Vec<_> = fetches
            .into_iter()
            .map(|fetch| {
                let (kind, tools) = (fetch.kind(), Arc::clone(&self.tools));
                (
                    kind,
                    tokio::spawn(async move { fetch::run(&tools, fetch).await }),
                )
            })
            .collect();

        for (kind, task) in running {
            let found = task.await.unwrap_or_else(|err| {
                tracing::error!(?kind, error = %err, "a fetch stopped");
                Fetched::Stopped(kind)
            });
            self.fetched(found).await?;
        }

        Ok(())
    }

    async fn build(&mut self, scope: Scope) -> Result<Arc<Snapshot>, store::Error> {
        match scope {
            Scope::Live => self.refresh().await,
            Scope::History => self.history().await,
        }
    }

    /// The programs fetches run.
    pub fn tools(&self) -> Arc<Tools> {
        Arc::clone(&self.tools)
    }

    /// Asks for a new liveness reading: the daemon looks again each poll,
    /// and when a session's link or hosting changed, as sessions open and
    /// close then.
    pub fn poll(&mut self) {
        self.liveness_asked = true;
    }

    /// Fetches that are due and not under way, marked under way.
    pub fn due_fetches(&mut self) -> Vec<Fetch> {
        self.due(Instant::now(), true)
    }

    /// As [`Engine::due_fetches`], as of `now`; GitHub only when `github`.
    fn due(&mut self, now: Instant, github: bool) -> Vec<Fetch> {
        let mut fetches = Vec::new();
        let ready = |engine: &Engine, kind: FetchKind| {
            !engine.fetching.contains(&kind)
                && engine
                    .stopped_until
                    .get(&kind)
                    .is_none_or(|until| now >= *until)
        };

        if ready(self, FetchKind::Liveness)
            && let Some(request) = self.take_liveness_request()
        {
            fetches.push(Fetch::Liveness(request));
        }

        if ready(self, FetchKind::Worktrees)
            && let Some(request) = self
                .worktrees
                .due(now, &self.dirs.live, &self.dirs.closed, true)
        {
            fetches.push(Fetch::Worktrees(request));
        }

        self.fetching.extend(fetches.iter().map(Fetch::kind));
        // Which sessions are open and which branches they are on decide
        // what is wanted, so lookups wait for the first liveness reading
        // and the first worktree reading under way. Not for later ones:
        // liveness may be asked with every event of a hosted session, and
        // probes of many worktrees take a while; lookups would starve.
        let waiting_on_local = self.liveness.is_none()
            || (!self.worktrees_read && self.fetching.contains(&FetchKind::Worktrees));

        if github
            && !waiting_on_local
            && ready(self, FetchKind::GitHub)
            && let Some(request) = self.take_github_request(now)
        {
            self.fetching.insert(FetchKind::GitHub);
            fetches.push(Fetch::GitHub(request));
        }

        fetches
    }

    /// A liveness request when the poll asked for one, when none has been
    /// made, or when a session was listed that the latest reading does not
    /// cover: a new session then shows within one reading.
    fn take_liveness_request(&mut self) -> Option<LivenessRequest> {
        let uncovered = |reading: &LivenessReading| {
            self.listed
                .iter()
                .any(|session| !reading.covered.contains(&session.head.header.id))
        };

        if !self.liveness_asked && self.liveness.as_ref().is_some_and(|r| !uncovered(r)) {
            return None;
        }

        self.liveness_asked = false;
        let mut request = LivenessRequest::default();

        for session in &self.listed {
            let root = &self.cfg.roots[session.file.root];
            let id = &session.head.header.id;
            request.ids.insert(id.clone());

            if root.leased {
                request.leased.push(id.clone());
            }

            match root.harness {
                HarnessKind::Claude => request.claude = true,
                HarnessKind::Antigravity => {
                    let presence = root.base.join("presence");

                    if !request.presence.contains(&presence) {
                        request.presence.push(presence);
                    }
                }
                HarnessKind::Codex | HarnessKind::Gemini => {
                    if !request
                        .transcripts
                        .iter()
                        .any(|(r, _)| *r == session.file.root)
                    {
                        request
                            .transcripts
                            .push((session.file.root, root.sessions.clone()));
                    }
                }
                HarnessKind::Omp | HarnessKind::Pi => {}
            }
        }

        Some(request)
    }

    /// Applies what a fetch came to, and says what the page needs then.
    pub async fn fetched(&mut self, fetched: Fetched) -> Result<Republish, store::Error> {
        match fetched {
            Fetched::Liveness(reading) => {
                self.fetching.remove(&FetchKind::Liveness);
                Ok(self.apply_liveness(reading))
            }
            Fetched::Worktrees(reading) => {
                self.fetching.remove(&FetchKind::Worktrees);
                self.worktrees_read = true;

                // An identity new or changed lets or makes the sessions in
                // that directory be scanned.
                Ok(if self.worktrees.apply(Instant::now(), reading) {
                    Republish::Gather
                } else {
                    Republish::Derive
                })
            }
            Fetched::GitHub(reading) => {
                self.fetching.remove(&FetchKind::GitHub);
                self.apply_github(reading).await?;
                Ok(Republish::Derive)
            }
            Fetched::Stopped(kind) => {
                self.fetching.remove(&kind);

                match kind {
                    FetchKind::GitHub => self.github_health.failed(
                        Instant::now(),
                        GitHubCall::Lookup { items: 0 },
                        &crate::github::LookupError::Failed(
                            "the lookup stopped before it ended".to_owned(),
                        ),
                    ),
                    // A fetch that stopped would most likely stop again.
                    FetchKind::Liveness | FetchKind::Worktrees => {
                        self.stopped_until
                            .insert(kind, Instant::now() + STOPPED_PAUSE);
                    }
                }

                Ok(Republish::Nothing)
            }
        }
    }

    /// Keeps a liveness reading and applies it to the sessions listed.
    /// A session that opened needs a gather, to be scanned; one that
    /// closed, or a lease error that came or went, needs a derive.
    fn apply_liveness(&mut self, reading: LivenessReading) -> Republish {
        let lease_error = self.lease_error();
        self.liveness = Some(reading);
        let now: Vec<Liveness> = self
            .listed
            .iter()
            .map(|session| self.liveness_of(&session.head.header.id, &session.file))
            .collect();
        let mut republish = if self.lease_error() == lease_error {
            Republish::Nothing
        } else {
            Republish::Derive
        };

        for (session, liveness) in self.listed.iter_mut().zip(now) {
            if session.liveness == liveness {
                continue;
            }

            session.liveness = liveness;
            republish = match (republish, liveness) {
                (_, Liveness::Live) | (Republish::Gather, _) => Republish::Gather,
                (Republish::Derive | Republish::Nothing, Liveness::NotLive | Liveness::Unknown) => {
                    Republish::Derive
                }
            };
        }

        republish
    }

    fn hosted_now(&self) -> Arc<acp::AcpStateView> {
        self.acp
            .as_ref()
            .map(|hub| hub.snapshot())
            .unwrap_or_default()
    }

    fn lease_error(&self) -> Option<String> {
        self.liveness
            .as_ref()
            .and_then(|reading| reading.leases.as_ref().err().cloned())
    }

    /// Derives the graph of open sessions from the latest gather.
    fn derive_live(&mut self) -> Arc<Snapshot> {
        let world = std::mem::take(&mut self.world);
        let (participants, shown, history) = self.participants(Scope::Live);
        let participants: Vec<&Discovered> = participants.iter().collect();
        self.wanted.clear();
        let snapshot = self.derive(&world, &participants, &shown, Scope::Live);
        self.world = world;
        let lease_error = self.lease_error();
        self.finalize_live_snapshot(snapshot, history, lease_error)
    }

    /// The sessions a graph of `scope` takes part in, with hosting applied,
    /// which of them it shows, and what the history holds.
    fn participants(&self, scope: Scope) -> (Vec<Discovered>, Vec<bool>, HistoryWindow) {
        let hosted: HashSet<&str> = self
            .hosted
            .sessions
            .iter()
            .map(|s| s.session.as_str())
            .collect();
        let mut history_count = 0;
        let mut history_digest = Sha256::new();
        let mut participants = Vec::new();

        for session in &self.listed {
            let live = session.liveness == Liveness::Live
                || hosted.contains(session.head.header.id.as_str());
            let in_history = !live && self.recent(session);
            history_count += usize::from(in_history);

            if in_history {
                history_digest.update(session.head.header.id.as_bytes());
                history_digest.update(b"\0");
                history_digest.update(unix_millis(session.file.modified).to_le_bytes());
            }

            let taking_part = match scope {
                Scope::Live => live,
                Scope::History => live || in_history,
            };

            if taking_part {
                let mut session = session.clone();

                if live {
                    session.liveness = Liveness::Live;
                }

                participants.push(session);
            }
        }

        participants.extend(self.unlisted_hosted_sessions());
        let shown = participants
            .iter()
            .map(|session| match scope {
                Scope::Live => true,
                Scope::History => session.liveness != Liveness::Live,
            })
            .collect();

        let window = HistoryWindow {
            count: history_count,
            // Eight bytes tell windows apart; the graph stays small.
            digest: hex(&history_digest.finalize()[..8]),
        };

        (participants, shown, window)
    }

    /// Written within the history window.
    fn recent(&self, session: &Discovered) -> bool {
        SystemTime::now()
            .duration_since(session.file.modified)
            .is_ok_and(|age| age <= self.cfg.history)
    }

    fn in_history(&self, session: &Discovered) -> bool {
        session.liveness != Liveness::Live && self.recent(session)
    }

    /// Marks the rows the latest derive of `scope` used: replies, and the
    /// objects it wanted looked up.
    async fn mark_used(&mut self, scope: Scope) -> Result<(), store::Error> {
        self.mark_replies().await?;
        let now = unix_seconds();
        let wants = match scope {
            Scope::Live => &self.lookup_wants,
            Scope::History => &self.history_lookup_wants,
        };
        let discovered = match scope {
            Scope::Live => Some(self.authored_prs.iter().chain(&self.review_requested_prs)),
            Scope::History => None,
        };
        let due: Vec<ObjectKey> = wants
            .keys
            .iter()
            .chain(discovered.into_iter().flatten())
            .filter(|key| {
                matches!(key, ObjectKey::GitHub { .. } | ObjectKey::Commit { .. })
                    && mark_due(self.marked.objects.get(*key), now)
            })
            .cloned()
            .collect();

        for key in due {
            self.store.mark_used(Used::Object(&key), now).await?;
            self.marked.objects.insert(key, now);
        }

        Ok(())
    }

    /// Drops what builds keep of sessions that are not open: the facts of
    /// their transcripts. The store keeps the facts, and a history build
    /// reads them back; held in memory, they grew with every session the
    /// history list showed.
    fn forget_closed_sessions(&mut self) {
        let (open, _, _) = self.participants(Scope::Live);
        let ids: HashSet<&str> = open.iter().map(|s| s.head.header.id.as_str()).collect();
        self.world
            .subagents
            .retain(|id, _| ids.contains(id.as_str()));
        let mut paths: HashSet<&Path> = open.iter().map(|s| s.file.path.as_path()).collect();

        for subagents in self.world.subagents.values() {
            paths.extend(subagents.iter().map(PathBuf::as_path));
        }
        self.transcripts
            .retain(|path, _| paths.contains(path.as_path()));
    }

    /// Relates `participants` and renders those marked in `shown`, from
    /// what `world` and the engine hold. It waits on nothing: no store, no
    /// file, no program. What it wants looked up is kept for the fetches.
    fn derive(
        &mut self,
        world: &World,
        participants: &[&Discovered],
        shown: &[bool],
        scope: Scope,
    ) -> Snapshot {
        let thinking = match scope {
            Scope::Live => Thinking::Ask,
            Scope::History => Thinking::StoredOnly,
        };
        let mut assembled: Vec<Assembled> = participants
            .iter()
            .map(|session| self.assemble(world, session))
            .collect();

        for (session, parts) in participants.iter().zip(&mut assembled) {
            for pin in self
                .pinned
                .iter()
                .filter(|p| p.session_id == session.head.header.id)
            {
                let edge = parts
                    .edges
                    .entry(pin.key.clone())
                    .or_insert_with(|| MergedEdge::of(EdgeKind::Pinned));
                edge.kind = EdgeKind::Pinned;
                edge.hint = edge.hint.max(pin.hint);
                edge.count = edge.count.max(1);
                edge.note = Some(
                    pin.note
                        .clone()
                        .unwrap_or_else(|| "Pinned to this session.".to_owned()),
                );
            }
        }
        let inferences = self.infer_slack(participants, shown, &mut assembled, thinking);
        // An object a session keeps naming may be what it is about, so it is
        // looked up beside the ones the session links strongly.
        let named: Vec<Vec<ObjectKey>> = assembled.iter().map(often_named).collect();
        let mut wanted: Vec<ObjectKey> = assembled
            .iter()
            .zip(&named)
            .zip(shown)
            .filter(|(_, shown)| **shown)
            .flat_map(|((parts, named), _)| {
                parts
                    .edges
                    .iter()
                    .filter(|(_, edge)| edge.kind >= EdgeKind::Viewed)
                    .map(|(key, _)| key)
                    .chain(named)
            })
            .cloned()
            .collect();
        let mut wanted_branches: Vec<(String, String)> = Vec::new();
        for (parts, is_shown) in assembled.iter().zip(shown) {
            if !*is_shown {
                continue;
            }
            if let (Some(repo), Some(branch)) = (&parts.repository, &parts.branch)
                && !relate::TRUNKS.contains(&branch.as_str())
            {
                let pair = (repo.clone(), branch.clone());
                if let Some((at, Some(key))) = self.branch_prs.get(&pair)
                    && (at.elapsed() < BRANCH_PR_TTL || !self.may_resolve())
                {
                    wanted.push(key.clone());
                } else {
                    wanted_branches.push(pair);
                }
            }
        }

        let wants = LookupWants {
            keys: wanted,
            branches: wanted_branches,
        };

        match scope {
            Scope::Live => self.lookup_wants = wants,
            Scope::History => self.history_lookup_wants = wants,
        }

        for (session, parts) in participants.iter().zip(&mut assembled) {
            if let (Some(repo), Some(branch)) = (&parts.repository, &parts.branch)
                && !relate::TRUNKS.contains(&branch.as_str())
                && let Some((_, Some(key))) = self
                    .branch_prs
                    .get(&(repo.clone(), branch.clone()))
                    .cloned()
                && self.concerns(&key, session.head.header.created.as_deref())
            {
                let edge = parts
                    .edges
                    .entry(key)
                    .or_insert_with(|| MergedEdge::of(EdgeKind::Branch));
                let was_pinned = edge.kind == EdgeKind::Pinned;
                edge.kind = edge.kind.max(EdgeKind::Branch);
                edge.hint = Some(KindHint::PullRequest);
                if !was_pinned || edge.note.is_none() {
                    edge.note = Some(format!(
                        "The session works on branch {branch}, the head of this pull request."
                    ));
                }
            }
        }

        let mut hints: BTreeMap<ObjectKey, KindHint> = BTreeMap::new();
        for parts in &assembled {
            for (key, edge) in &parts.edges {
                if let Some(hint) = edge.hint {
                    hints
                        .entry(key.clone())
                        .and_modify(|held| *held = (*held).max(hint))
                        .or_insert(hint);
                }
            }
        }

        // Names, topic tags, and Opus-low short summaries; and which of the
        // objects each session links strongly it is about.
        let mut narrations = Vec::new();
        for (index, (session, parts)) in participants.iter().zip(&mut assembled).enumerate() {
            let mut strong = Vec::new();
            let mut linked = Vec::new();
            for (key, edge) in &parts.edges {
                let strongly = edge.kind >= EdgeKind::Viewed;
                if strongly || named[index].contains(key) {
                    let detail = self.object_detail(
                        key,
                        hints.get(key).copied().or(edge.hint),
                        inferences.get(key),
                    );
                    linked.push(Linked::of(key, edge, &detail));
                    if strongly {
                        strong.push(detail.view.label);
                    }
                }
            }
            let asking = if shown[index] {
                thinking
            } else {
                Thinking::StoredOnly
            };
            narrations.push(self.narrate(session, &strong, asking));
            let main = self.main_objects(session, linked, asking);
            for (key, edge) in &mut parts.edges {
                edge.main = main.contains(key);
            }
        }
        if thinking == Thinking::Ask {
            // Kept for the sessions that are still here.
            self.last_main.retain(|id, _| {
                participants
                    .iter()
                    .any(|session| session.head.header.id == *id)
            });
        }

        let is_active_pr = |key: &ObjectKey, edge_hint: Option<KindHint>| -> bool {
            if !matches!(key, ObjectKey::GitHub { .. }) {
                return false;
            }
            match self.resolutions.get(key) {
                Some((_, Resolution::Resolved(source))) => {
                    source.kind == SourceKind::PullRequest
                        && matches!(source.state, Some(State::Open | State::Draft) | None)
                }
                _ => hints.get(key).copied().or(edge_hint) == Some(KindHint::PullRequest),
            }
        };

        let subjects: Vec<Subject<'_>> = participants
            .iter()
            .zip(&assembled)
            .map(|(session, parts)| Subject {
                id: &session.head.header.id,
                path: &session.file.path,
                live: session.liveness == Liveness::Live,
                parent: session.head.header.parent_session.as_deref(),
                continuation_of: session.head.header.continuation_of.as_deref(),
                repository: parts.repository.as_deref(),
                branch: parts.branch.as_deref(),
                worktree: parts.worktree.as_ref().map(|wt| wt.root.as_str()),
                dirty_files: parts.worktree.as_ref().map(|wt| &wt.sample.modified_paths),
                objects: parts
                    .edges
                    .iter()
                    .filter(|(_, edge)| edge.kind >= EdgeKind::Viewed)
                    .map(|(key, _)| key)
                    .collect(),
                active_prs: parts
                    .edges
                    .iter()
                    .filter(|(key, edge)| {
                        edge.kind >= EdgeKind::Pasted && is_active_pr(key, edge.hint)
                    })
                    .map(|(key, _)| key)
                    .collect(),
                files: &parts.files,
            })
            .collect();
        let mut relations = relate::relate(&subjects);
        let raw_overlaps = relate::overlaps(&subjects);
        drop(subjects);

        let initiatives = match thinking {
            Thinking::Ask => self.group(participants, &assembled, &narrations, &inferences),
            Thinking::StoredOnly => Vec::new(),
        };
        let mut initiative_of: Vec<Option<&str>> = vec![None; participants.len()];
        for initiative in &initiatives {
            for &member in &initiative.members {
                initiative_of[member] = Some(&initiative.name);
                for &other in initiative.members.iter().filter(|other| **other != member) {
                    let reason = Reason::Initiative {
                        name: initiative.name.clone(),
                    };
                    match relations[member]
                        .iter_mut()
                        .find(|(index, _)| *index == other)
                    {
                        Some((_, reasons)) => reasons.push(reason),
                        None => relations[member].push((other, vec![reason])),
                    }
                }
            }
        }
        for related in &mut relations {
            related.sort_by_key(|(index, _)| *index);
        }

        let mut views = Vec::new();
        let mut details: BTreeMap<String, ObjectDetail> = BTreeMap::new();
        let mut sightings: BTreeMap<String, Vec<SightingRef>> = BTreeMap::new();
        let mut transcripts = BTreeMap::new();
        let mut written = BTreeMap::new();
        for (index, (session, parts)) in participants.iter().zip(assembled).enumerate() {
            if !shown[index] {
                continue;
            }
            let related = relations[index]
                .iter()
                .map(|(other, reasons)| Related {
                    session: participants[*other].head.header.id.clone(),
                    title: narrations[*other].title.clone(),
                    live: participants[*other].liveness == Liveness::Live,
                    reasons: reasons.clone(),
                })
                .collect();
            // A breadcrumb outlives its session; only an open one has a terminal.
            let tty = (session.liveness == Liveness::Live)
                .then(|| {
                    world
                        .terminals
                        .get(session.file.root)
                        .and_then(|map| map.get(&session.file.path))
                        .cloned()
                })
                .flatten();
            let view = self.session_view(
                session,
                &parts,
                narrations[index].clone(),
                initiative_of[index].map(str::to_owned),
                tty,
                related,
            );
            for (key, edge) in parts.edges {
                let id = key.id();
                let hint = hints.get(&key).copied().or(edge.hint);
                let detail = details
                    .entry(id.clone())
                    .or_insert_with(|| self.object_detail(&key, hint, inferences.get(&key)));
                let refs = sightings.entry(id).or_default();
                detail.sessions.push(ObjectSession {
                    session: view.id.clone(),
                    title: view.title.clone(),
                    kind: edge.kind,
                    count: edge.count,
                    anchors: edge.anchors,
                    anchor_details: edge.anchor_details,
                    note: edge.note,
                    sightings: edge
                        .sightings
                        .iter()
                        .enumerate()
                        .map(|(offset, r)| SightingView {
                            index: refs.len() + offset,
                            kind: r.kind,
                            transcript: if r.transcript == session.file.path {
                                "session".to_owned()
                            } else {
                                r.transcript
                                    .file_stem()
                                    .map(|n| n.to_string_lossy().into_owned())
                                    .unwrap_or_default()
                            },
                            entry_id: r.sighting.entry_id.clone(),
                            at: r.sighting.at.clone(),
                            needle: r.sighting.needle.clone(),
                        })
                        .collect(),
                });
                refs.extend(edge.sightings);
            }
            transcripts.insert(
                view.id.clone(),
                (
                    self.cfg.roots[session.file.root].harness,
                    session.file.path.clone(),
                ),
            );
            written.insert(view.id.clone(), parts.files);
            views.push(view);
        }
        // Materialize open PRs discovered via GitHub (`author:@me` & `review-requested:@me`)
        // plus objects referenced by manual `node_edges`, even if 0 live sessions touch them.
        if thinking == Thinking::Ask {
            for key in self
                .authored_prs
                .iter()
                .chain(self.review_requested_prs.iter())
            {
                let id = key.id();
                details.entry(id).or_insert_with(|| {
                    self.object_detail(key, Some(KindHint::PullRequest), inferences.get(key))
                });
            }
            for edge in &self.node_edges {
                for uri in [&edge.a_uri, &edge.b_uri] {
                    if let Some(oid) = uri.strip_prefix("object:")
                        && !details.contains_key(oid)
                        && let Some(key) = self.resolutions.keys().find(|k| k.id() == oid)
                    {
                        details.insert(
                            oid.to_owned(),
                            self.object_detail(key, hints.get(key).copied(), inferences.get(key)),
                        );
                    }
                }
            }
        }
        let initiative_views: Vec<InitiativeView> = initiatives
            .iter()
            .map(|initiative| InitiativeView {
                name: initiative.name.clone(),
                summary: initiative.summary.clone(),
                sessions: initiative
                    .members
                    .iter()
                    .map(|member| participants[*member].head.header.id.clone())
                    .collect(),
            })
            .collect();
        if thinking == Thinking::Ask {
            self.last_initiatives.clone_from(&initiative_views);
        }

        let shown_ids: HashSet<&str> = views.iter().map(|v| v.id.as_str()).collect();
        let all_shown_overlaps: Vec<Overlap> = raw_overlaps
            .into_iter()
            .filter(|ov| ov.sessions.iter().all(|id| shown_ids.contains(id.as_str())))
            .collect();
        let overlaps: Vec<Overlap> = all_shown_overlaps
            .iter()
            .filter(|ov| !self.overlap_mutes.contains(&ov.sessions))
            .cloned()
            .collect();
        let overlap_mutes: Vec<OverlapSessions> = self
            .overlap_mutes
            .iter()
            .filter(|sessions| sessions.iter().all(|id| shown_ids.contains(id.as_str())))
            .cloned()
            .collect();

        // Keep muted overlaps when clustering deterministic workstreams so muting a
        // noisy warning between intentionally paired sessions does not split them apart.
        let workstreams = build_workstreams(
            &views,
            &details,
            &initiative_views,
            &all_shown_overlaps,
            &self.durable_workstreams,
            &self.workstream_sessions,
        );
        let mut group_slot: HashMap<String, String> = HashMap::new();
        for ws in &workstreams {
            for sid in &ws.sessions {
                group_slot.insert(sid.clone(), format!("0:{}", ws.id));
            }
        }
        // Populate `workstream_id` and `unread` on each session view.
        let ws_of_session: HashMap<String, String> = workstreams
            .iter()
            .flat_map(|ws| {
                ws.sessions
                    .iter()
                    .map(move |sid| (sid.clone(), ws.id.clone()))
            })
            .collect();
        for v in &mut views {
            v.workstream_id = ws_of_session
                .get(&v.id)
                .cloned()
                .or_else(|| self.workstream_sessions.get(&v.id).cloned());
            if v.liveness == Liveness::Live
                && v.superseded_by.is_none()
                && matches!(
                    v.activity,
                    Activity::WaitingOnUser | Activity::Failed | Activity::Idle
                )
            {
                let item_key = format!("session:{}", v.id);
                let dismissed = self
                    .triage_states
                    .get(&item_key)
                    .is_some_and(|t| t.state_digest == v.state_digest);
                v.unread = !dismissed;
            }
        }

        for v in &views {
            group_slot
                .entry(v.id.clone())
                .or_insert_with(|| format!("1:{}", v.id));
        }
        let mut group_urgency: HashMap<&str, (Activity, std::cmp::Reverse<u64>)> = HashMap::new();
        for v in &views {
            let slot = group_slot.get(&v.id).map(String::as_str).unwrap_or("");
            let rank = (v.activity, std::cmp::Reverse(v.modified));
            group_urgency
                .entry(slot)
                .and_modify(|held| {
                    if rank < *held {
                        *held = rank;
                    }
                })
                .or_insert(rank);
        }
        // Sessions that need the user first; members of one group stay adjacent.
        views.sort_by(|a, b| {
            let slot_a = group_slot.get(&a.id).map(String::as_str).unwrap_or("");
            let slot_b = group_slot.get(&b.id).map(String::as_str).unwrap_or("");
            let urgency_a = group_urgency
                .get(slot_a)
                .copied()
                .unwrap_or((a.activity, std::cmp::Reverse(a.modified)));
            let urgency_b = group_urgency
                .get(slot_b)
                .copied()
                .unwrap_or((b.activity, std::cmp::Reverse(b.modified)));
            (
                urgency_a,
                slot_a,
                a.activity,
                std::cmp::Reverse(a.modified),
                a.id.as_str(),
            )
                .cmp(&(
                    urgency_b,
                    slot_b,
                    b.activity,
                    std::cmp::Reverse(b.modified),
                    b.id.as_str(),
                ))
        });
        // Keep each workstream's session list in the same display order.
        let order: HashMap<&str, usize> = views
            .iter()
            .enumerate()
            .map(|(i, v)| (v.id.as_str(), i))
            .collect();
        let mut workstreams = workstreams;
        for ws in &mut workstreams {
            ws.sessions
                .sort_by_key(|sid| order.get(sid.as_str()).copied().unwrap_or(usize::MAX));
        }
        let ws_rank = |ws: &WorkstreamView| -> (usize, usize) {
            let status_rank = match ws.status {
                WorkstreamStatus::Active => 0usize,
                WorkstreamStatus::Parked => 1,
                WorkstreamStatus::Done => 2,
            };
            let first_order = ws
                .sessions
                .first()
                .and_then(|sid| order.get(sid.as_str()).copied())
                .unwrap_or(usize::MAX);
            (status_rank, first_order)
        };
        workstreams
            .sort_by(|a, b| (ws_rank(a), a.name.as_str()).cmp(&(ws_rank(b), b.name.as_str())));
        if thinking == Thinking::Ask {
            self.last_workstreams.clone_from(&workstreams);
        }

        let mut objects: Vec<ObjectView> = details.values().map(|d| d.view.clone()).collect();
        objects.sort_by(|a, b| (&a.label, &a.id).cmp(&(&b.label, &b.id)));
        // Idle sibling worktrees of active repos, so discovered PRs link to
        // their checked-out local worktrees via `CheckedOutIn`.
        let extra_worktrees = match thinking {
            Thinking::Ask => {
                let roots: BTreeSet<&str> = views
                    .iter()
                    .filter_map(|v| v.worktree.as_ref().map(|wt| wt.path.as_str()))
                    .collect();

                self.worktrees.siblings(&roots)
            }
            Thinking::StoredOnly => Vec::new(),
        };
        let artifact_nodes =
            artifact::artifacts(&views, &world.candidates, &world.files, &self.cfg.home);
        let canon = &world.canon;
        let worktree_nodes =
            build_worktree_nodes(&views, &extra_worktrees, &written, &self.cfg.home, canon);
        let mut worktree_list: Vec<WorktreeNodeView> = worktree_nodes.values().cloned().collect();
        worktree_list.sort_by(|a, b| {
            (std::cmp::Reverse(a.dirty_count), &a.folder, &a.id).cmp(&(
                std::cmp::Reverse(b.dirty_count),
                &b.folder,
                &b.id,
            ))
        });
        let mut artifact_list: Vec<ArtifactView> = artifact_nodes.values().cloned().collect();
        artifact_list.sort_by(|a, b| {
            (std::cmp::Reverse(a.modified), &a.title, &a.id).cmp(&(
                std::cmp::Reverse(b.modified),
                &b.title,
                &b.id,
            ))
        });
        let pending_permissions = if thinking == Thinking::Ask {
            self.hosted.permissions.clone()
        } else {
            Vec::new()
        };
        let projects: Vec<ProjectRecord> = if thinking == Thinking::Ask {
            self.projects.values().cloned().collect()
        } else {
            Vec::new()
        };
        let (watches, watch_events) = if thinking == Thinking::Ask {
            let mut ws: Vec<Watch> = self.watches.values().cloned().collect();
            ws.sort_by(|a, b| {
                (std::cmp::Reverse(a.created_at), &a.id)
                    .cmp(&(std::cmp::Reverse(b.created_at), &b.id))
            });
            (ws, self.watch_events.iter().take(30).cloned().collect())
        } else {
            (Vec::new(), Vec::new())
        };
        let reviews = self.reviews.published();
        let review_queue = if thinking == Thinking::Ask {
            self.reviews.entries(&views)
        } else {
            Vec::new()
        };
        let inbox = if thinking == Thinking::Ask {
            build_inbox(
                &views,
                &details,
                &overlaps,
                &pending_permissions,
                &watch_events,
                &review_queue,
                &self.triage_states,
            )
        } else {
            Vec::new()
        };
        let edges = build_graph_edges(
            &views,
            &details,
            &worktree_list,
            &artifact_list,
            &workstreams,
            &overlaps,
            &self.node_edges,
            canon,
        );

        Snapshot {
            graph: Graph {
                version: 0,
                generated_at: 0,
                lease_error: None,
                health: Default::default(),
                alerts: Vec::new(),
                stalls: Vec::new(),
                history_count: 0,
                history_digest: String::new(),
                history_days: self.cfg.history.as_secs() / (24 * 60 * 60),
                projects,
                initiatives: initiative_views,
                workstreams,
                overlaps,
                overlap_mutes,
                pending_permissions,
                inbox,
                worktrees: worktree_list,
                artifacts: artifact_list,
                watches,
                watch_events,
                review_queue,
                review_seq: reviews.seq,
                sessions: views,
                objects,
                edges,
            },
            details,
            sightings,
            worktrees: worktree_nodes,
            artifacts: artifact_nodes,
            transcripts,
            written,
            reviews,
            graph_json: OnceLock::new(),
        }
    }

    /// ACP-hosted sessions whose transcript files have not yet been flushed
    /// to disk, as open sessions.
    fn unlisted_hosted_sessions(&self) -> Vec<Discovered> {
        let listed: HashSet<&str> = self
            .listed
            .iter()
            .map(|s| s.head.header.id.as_str())
            .collect();
        let mut sessions = Vec::new();

        for hosted in &self.hosted.sessions {
            if listed.contains(hosted.session.as_str()) {
                continue;
            }

            let id = hosted.session.clone();

            let Some(root_idx) = self
                .cfg
                .roots
                .iter()
                .position(|r| r.harness == hosted.harness)
                .or((!self.cfg.roots.is_empty()).then_some(0))
            else {
                continue;
            };
            let modified = if hosted.created_at > 0 {
                UNIX_EPOCH + Duration::from_millis(hosted.created_at)
            } else {
                UNIX_EPOCH
            };
            sessions.push(Discovered {
                file: SessionFile {
                    root: root_idx,
                    path: self
                        .cfg
                        .state_dir
                        .join(format!("acp-{}.virtual", id.replace(':', "_"))),
                    modified,
                    size: 0,
                },
                head: Head {
                    header: Header {
                        id,
                        version: 1,
                        cwd: hosted.cwd.clone(),
                        created: None,
                        parent_session: None,
                        continuation_of: None,
                    },
                    title: None,
                },
                liveness: Liveness::Live,
            });
        }

        sessions
    }

    /// Reads what a derive of `scope` needs from local disk and the
    /// database: the sessions listed, with liveness from the latest
    /// reading, and the transcripts, terminals and files of those taking
    /// part. Programs are left to fetches.
    async fn gather(&mut self, scope: Scope) -> Result<World, store::Error> {
        self.hosted = self.hosted_now();
        self.listed = self.list().await;
        let (participants, shown, _) = self.participants(scope);
        self.dirs = Dirs {
            live: participants
                .iter()
                .filter(|s| s.liveness == Liveness::Live)
                .map(|s| s.head.header.cwd.clone())
                .collect(),
            closed: self
                .listed
                .iter()
                .filter(|s| self.in_history(s))
                .map(|s| s.head.header.cwd.clone())
                .collect(),
        };
        let roots = self.cfg.roots.clone();
        let transcripts: Vec<(String, HarnessKind, PathBuf)> = participants
            .iter()
            .map(|s| {
                let harness = self.cfg.roots[s.file.root].harness;
                (s.head.header.id.clone(), harness, s.file.path.clone())
            })
            .collect();
        let (terminals, subagents) = tokio::task::spawn_blocking(move || {
            let terminals: Vec<_> = roots.iter().map(discover::terminals).collect();
            let subagents: HashMap<String, Vec<PathBuf>> = transcripts
                .into_iter()
                .map(|(id, harness, path)| {
                    let found = match harness {
                        HarnessKind::Omp | HarnessKind::Pi | HarnessKind::Claude => {
                            discover::subagent_transcripts(&path)
                        }
                        HarnessKind::Antigravity | HarnessKind::Gemini | HarnessKind::Codex => {
                            Vec::new()
                        }
                    };

                    (id, found)
                })
                .collect();

            (terminals, subagents)
        })
        .await
        .unwrap_or_default();

        for session in &participants {
            let harness = self.cfg.roots[session.file.root].harness;
            let header = &session.head.header;
            let subagent_paths = subagents.get(&header.id).map_or(&[][..], Vec::as_slice);

            // A scan resolves bare `#123` refs against the session's
            // repository and keeps its facts by byte cursor, so one made
            // before the directory is identified would lose those refs for
            // good. Until then the session shows the facts already held.
            match self
                .worktrees
                .identity(&header.cwd)
                .map(|identity| identity.repository.clone())
            {
                Some(repository) => {
                    let repository = repository.as_deref();
                    self.scan(
                        harness,
                        &session.file.path,
                        &header.id,
                        repository,
                        &header.cwd,
                        true,
                    )
                    .await?;

                    for path in subagent_paths {
                        self.scan(harness, path, &header.id, repository, &header.cwd, false)
                            .await?;
                    }
                }
                None => {
                    for path in std::iter::once(&session.file.path).chain(subagent_paths) {
                        self.hold_stored_facts(path).await?;
                    }
                }
            }

            let sampled = self
                .worktrees
                .worktree(&header.cwd)
                .and_then(|wt| wt.sample.branch);
            self.record_branch(session, sampled.as_deref()).await?;
        }

        // Files of shown sessions that may be artifacts, and the canonical
        // paths of worktrees, artifacts and written files.
        let mut written: Vec<(String, Vec<PathBuf>, Option<PathBuf>)> = Vec::new();
        let mut canon_paths: HashSet<String> = HashSet::new();
        let mut live_roots: BTreeSet<&str> = BTreeSet::new();
        let worktrees: Vec<Option<Worktree>> = participants
            .iter()
            .map(|s| self.worktrees.worktree(&s.head.header.cwd))
            .collect();

        for ((session, is_shown), worktree) in participants.iter().zip(&shown).zip(&worktrees) {
            if let Some(wt) = worktree {
                canon_paths.insert(wt.root.clone());

                if session.liveness == Liveness::Live {
                    live_roots.insert(&wt.root);
                }
            }

            let id = &session.head.header.id;
            let files: BTreeSet<&str> = std::iter::once(&session.file.path)
                .chain(subagents.get(id).into_iter().flatten())
                .filter_map(|path| self.transcripts.get(path))
                .flat_map(|loaded| loaded.facts.files_written.iter().map(String::as_str))
                .collect();
            canon_paths.extend(files.iter().map(|path| (*path).to_owned()));

            if *is_shown {
                let harness = self.cfg.roots[session.file.root].harness;
                written.push((
                    id.clone(),
                    files.into_iter().map(PathBuf::from).collect(),
                    artifact::brain_dir(harness, &session.file.path).map(Path::to_path_buf),
                ));
            }
        }

        if scope == Scope::Live {
            for wt in self.worktrees.siblings(&live_roots) {
                canon_paths.insert(wt.root);
            }
        }

        let (candidates, files, canon) = tokio::task::spawn_blocking(move || {
            let mut candidates = HashMap::new();
            let mut files = HashMap::new();

            for (id, mut paths, brain) in written {
                if let Some(entries) = brain.and_then(|dir| std::fs::read_dir(dir).ok()) {
                    paths.extend(entries.flatten().map(|entry| entry.path()));
                }

                let found = artifact::candidates(paths.iter().map(PathBuf::as_path));

                for candidate in &found {
                    if !files.contains_key(&candidate.path)
                        && let Some(facts) = artifact::stat_candidate(candidate)
                    {
                        files.insert(candidate.path.clone(), facts);
                    }
                }

                candidates.insert(id, found);
            }

            canon_paths.extend(files.keys().cloned());
            let canon: HashMap<String, PathBuf> = canon_paths
                .into_iter()
                .filter_map(|raw| {
                    let resolved = std::fs::canonicalize(&raw).ok()?;
                    Some((raw, resolved))
                })
                .collect();

            (candidates, files, canon)
        })
        .await
        .unwrap_or_default();

        Ok(World {
            terminals,
            subagents,
            candidates,
            files,
            canon,
        })
    }

    /// Lists the sessions of every root, one file per session id, with
    /// liveness from the latest reading.
    async fn list(&mut self) -> Vec<Discovered> {
        let roots = self.cfg.roots.clone();
        let (indices, files) = tokio::task::spawn_blocking(move || {
            let indices: Vec<RootIndex> = roots
                .iter()
                .map(|r| RootIndex::load(r.harness, &r.base))
                .collect();
            let files = discover::session_files(&roots);
            (indices, files)
        })
        .await
        .unwrap_or_default();
        let present: HashSet<&PathBuf> = files.iter().map(|f| &f.path).collect();
        self.heads.retain(|path, _| present.contains(path));
        // A transcript whose file is gone is dropped by `scan`.

        // Read any uncached or modified session headers off the Tokio worker thread.
        let mut to_read: Vec<(usize, HarnessKind, PathBuf, SystemTime, u64)> = Vec::new();
        for file in &files {
            let harness = self.cfg.roots[file.root].harness;
            let cached = self.heads.get(&file.path);
            let missing_sidecar_cwd =
                matches!(harness, HarnessKind::Antigravity | HarnessKind::Gemini)
                    && cached.is_some_and(|c| {
                        c.head
                            .as_ref()
                            .is_some_and(|h| h.header.cwd.trim().is_empty())
                    });
            if cached.is_none_or(|c| c.modified != file.modified || c.size != file.size)
                || missing_sidecar_cwd
            {
                to_read.push((
                    file.root,
                    harness,
                    file.path.clone(),
                    file.modified,
                    file.size,
                ));
            }
        }
        if !to_read.is_empty() {
            let loaded_heads = tokio::task::spawn_blocking(move || {
                to_read
                    .into_iter()
                    .map(|(root_idx, harness, path, modified, size)| {
                        let head = match discover::read_head_for(harness, &path, &indices[root_idx])
                        {
                            Ok(head) => head,
                            Err(err) => {
                                tracing::warn!(path = %path.display(), error = %err, "cannot read a session header");
                                None
                            }
                        };
                        (
                            path,
                            CachedHead {
                                modified,
                                size,
                                head,
                            },
                        )
                    })
                    .collect::<Vec<_>>()
            })
            .await
            .unwrap_or_default();
            for (path, cached) in loaded_heads {
                self.heads.insert(path, cached);
            }
        }

        // One file per session id; a copied file keeps its id, so the newest wins.
        let mut by_id: BTreeMap<String, (SessionFile, Head)> = BTreeMap::new();
        for file in files {
            let Some(head) = self.heads.get(&file.path).and_then(|c| c.head.clone()) else {
                continue;
            };
            match by_id.get(&head.header.id) {
                Some((held, _)) if held.modified >= file.modified => {}
                _ => {
                    by_id.insert(head.header.id.clone(), (file, head));
                }
            }
        }

        by_id
            .into_iter()
            .map(|(id, (file, head))| Discovered {
                liveness: self.liveness_of(&id, &file),
                file,
                head,
            })
            .collect()
    }

    /// What the latest liveness reading says of a session: `Unknown` until
    /// one covers it, and when its harness could not tell.
    fn liveness_of(&self, id: &str, file: &SessionFile) -> Liveness {
        let Some(reading) = self.liveness.as_ref().filter(|r| r.covered.contains(id)) else {
            return Liveness::Unknown;
        };

        let told = |answer: Option<&Result<HashSet<String>, String>>| match answer {
            Some(Ok(live)) if live.contains(id) => Liveness::Live,
            Some(Ok(_)) => Liveness::NotLive,
            Some(Err(_)) | None => Liveness::Unknown,
        };
        let root = &self.cfg.roots[file.root];

        match root.harness {
            HarnessKind::Omp | HarnessKind::Pi if root.leased => told(Some(&reading.leases)),
            HarnessKind::Omp | HarnessKind::Pi => Liveness::Unknown,
            HarnessKind::Claude => told(reading.claude.as_ref()),
            HarnessKind::Antigravity => told(reading.antigravity.as_ref()),
            HarnessKind::Codex | HarnessKind::Gemini => match reading.transcripts.get(&file.root) {
                Some(Ok(open)) if open.contains(&file.path) => Liveness::Live,
                Some(Ok(_)) => Liveness::NotLive,
                Some(Err(_)) | None => Liveness::Unknown,
            },
        }
    }

    /// Merges the facts held of a session's transcripts, with its worktree.
    fn assemble(&self, world: &World, session: &Discovered) -> Assembled {
        let harness = self.cfg.roots[session.file.root].harness;
        let header = &session.head.header;
        let id = &header.id;
        let worktree = self.worktrees.worktree(&header.cwd);
        let repository = worktree.as_ref().and_then(|wt| wt.repository.clone());
        let subagents = world.subagents.get(id).map_or(&[][..], Vec::as_slice);

        let mut edges: BTreeMap<ObjectKey, MergedEdge> = BTreeMap::new();
        let mut files = BTreeSet::new();
        let mut spend = Spend::default();
        let mut unread_transcripts = 0;

        for path in std::iter::once(&session.file.path).chain(subagents) {
            let Some(loaded) = self.transcripts.get(path) else {
                unread_transcripts += 1;
                continue;
            };
            files.extend(loaded.facts.files_written.iter().cloned());
            spend.merge(&loaded.facts.spend);

            for facts in &loaded.facts.edges {
                let merged = edges
                    .entry(facts.key.clone())
                    .or_insert_with(|| MergedEdge::of(facts.kind));
                merged.kind = merged.kind.max(facts.kind);
                merged.evidence = merged.evidence.max(Some(facts.kind));
                merged.hint = merged.hint.max(facts.hint);
                merged.count += facts.count;
                for anchor in &facts.anchors {
                    if !merged.anchors.contains(anchor) {
                        merged.anchors.push(anchor.clone());
                    }
                }
                for detail in &facts.anchor_details {
                    if !merged.anchor_details.iter().any(|d| d.url == detail.url) {
                        merged.anchor_details.push(detail.clone());
                    }
                }
                merged
                    .sightings
                    .extend(facts.sightings.iter().map(|sighting| SightingRef {
                        harness,
                        transcript: path.clone(),
                        kind: facts.kind,
                        sighting: sighting.clone(),
                    }));
            }
        }
        for edge in edges.values_mut() {
            // Strongest evidence first, then oldest.
            edge.sightings.sort_by(|a, b| {
                (std::cmp::Reverse(a.kind), &a.sighting.at)
                    .cmp(&(std::cmp::Reverse(b.kind), &b.sighting.at))
            });
        }

        // Sampled from its worktree while the session is open, remembered
        // afterwards.
        let sampled = worktree
            .as_ref()
            .and_then(|wt| wt.sample.branch.clone())
            .filter(|_| session.liveness == Liveness::Live);
        let branch = sampled.or_else(|| self.branches.get(id).cloned());

        Assembled {
            repository,
            branch,
            worktree,
            subagents: subagents.len(),
            edges,
            files,
            spend,
            unread_transcripts,
        }
    }

    /// Holds the stored facts of a transcript that is not to be scanned
    /// yet, unless facts of it are already held.
    async fn hold_stored_facts(&mut self, path: &Path) -> Result<(), store::Error> {
        if self.transcripts.contains_key(path) {
            return Ok(());
        }

        if let Some(stored_path) = path.to_str()
            && let Some(facts) = self.store.facts(stored_path).await?
        {
            self.transcripts
                .insert(path.to_owned(), Loaded { stamp: None, facts });
        }

        Ok(())
    }

    /// Brings one transcript's facts up to date, reading only what was
    /// appended. `session_id` is the session the transcript belongs to.
    async fn scan(
        &mut self,
        harness: HarnessKind,
        path: &Path,
        session_id: &str,
        default_repo: Option<&str>,
        cwd: &str,
        human: bool,
    ) -> Result<(), store::Error> {
        let meta_path = path.to_path_buf();
        let Ok(Ok(meta)) = tokio::task::spawn_blocking(move || std::fs::metadata(&meta_path)).await
        else {
            self.transcripts.remove(path);
            return Ok(());
        };
        let stored_path = path.to_str();
        let now = unix_seconds();
        if let Some(stored_path) = stored_path
            && mark_due(self.marked.transcripts.get(path), now)
        {
            let used = Used::Transcript {
                path: stored_path,
                session_id,
            };
            self.store.mark_used(used, now).await?;
            self.marked.transcripts.insert(path.to_owned(), now);
        }

        let stamp = (meta.modified().unwrap_or(UNIX_EPOCH), meta.len());

        if self
            .transcripts
            .get(path)
            .is_some_and(|l| l.stamp == Some(stamp))
        {
            return Ok(());
        }
        let previous = match self.transcripts.remove(path) {
            Some(loaded) => Some(loaded.facts),
            None => match stored_path {
                Some(stored_path) => self.store.facts(stored_path).await?,
                None => None,
            },
        };
        let before = previous.as_ref().map(|facts| facts.cursor.clone());
        let scan_path = path.to_path_buf();
        let scan_repo = default_repo.map(str::to_owned);
        let scan_cwd = cwd.to_owned();
        let facts = match tokio::task::spawn_blocking(move || {
            let context = Context {
                default_repo: scan_repo.as_deref(),
                human,
                cwd: &scan_cwd,
            };
            harness::scan(harness, &scan_path, previous, &context)
        })
        .await
        {
            Ok(Ok(facts)) => facts,
            Ok(Err(err)) => {
                tracing::warn!(path = %path.display(), error = %err, "cannot scan a transcript");
                return Ok(());
            }
            Err(err) => {
                tracing::error!(path = %path.display(), error = %err, "the scan of a transcript stopped");
                return Ok(());
            }
        };
        if before.as_ref() != Some(&facts.cursor)
            && let Some(stored_path) = stored_path
        {
            self.store
                .put_facts(stored_path, session_id, &facts, now)
                .await?;
        }
        self.transcripts.insert(
            path.to_owned(),
            Loaded {
                stamp: Some(stamp),
                facts,
            },
        );
        Ok(())
    }

    /// Marks a session's branch row used and, while the session is open,
    /// records the branch sampled from its worktree.
    async fn record_branch(
        &mut self,
        session: &Discovered,
        sampled: Option<&str>,
    ) -> Result<(), store::Error> {
        let id = &session.head.header.id;
        let now = unix_seconds();
        if mark_due(self.marked.branches.get(id), now) {
            self.store.mark_used(Used::Branch(id), now).await?;
            self.marked.branches.insert(id.clone(), now);
        }

        if session.liveness == Liveness::Live
            && let Some(branch) = sampled
            && self.branches.get(id).map(String::as_str) != Some(branch)
        {
            self.store.put_branch(id, branch, now).await?;
            self.branches.insert(id.clone(), branch.to_owned());
        }

        Ok(())
    }

    /// Whether a branch's pull request belongs to a session that began at
    /// `session_created`. Branch names are reused, so a settled pull request
    /// counts only when it changed after the session began.
    fn concerns(&self, key: &ObjectKey, session_created: Option<&str>) -> bool {
        let Some((_, Resolution::Resolved(source))) = self.resolutions.get(key) else {
            return false;
        };
        match source.state {
            Some(State::Open | State::Draft) => true,
            // ISO-8601 UTC timestamps order as text.
            Some(State::Merged | State::Closed) | None => {
                match (source.updated_at.as_deref(), session_created) {
                    (Some(updated), Some(created)) => updated >= created,
                    _ => false,
                }
            }
        }
    }

    fn may_resolve(&self) -> bool {
        self.cfg.network && self.github_health.lookups.ready(Instant::now())
    }

    /// The GitHub requests due at `now`: the discovery of the user's open
    /// pull requests every few minutes, then lookups of discovered pull
    /// requests that changed, of objects whose held answer has aged, and of
    /// branches' pull requests, as many as one fetch sends. What the latest
    /// history wanted is taken: one history build causes one round.
    fn take_github_request(&mut self, now: Instant) -> Option<GitHubRequest> {
        if !self.cfg.network {
            return None;
        }

        let discover = self.github_health.discovery.ready(now)
            && self
                .pr_discovery_at
                .is_none_or(|at| now.saturating_duration_since(at) >= PR_DISCOVERY_TTL);
        let mut lookups: Vec<Lookup> = Vec::new();

        if self.github_health.lookups.ready(now) {
            let history = std::mem::take(&mut self.history_lookup_wants);
            lookups.extend(self.hydrate.iter().cloned().map(Lookup::Object));
            // Discovered pull requests no session links age as linked ones
            // do: checks and mergeability change without `updatedAt`.
            let mut keys = self.due_keys(
                self.lookup_wants
                    .keys
                    .iter()
                    .chain(&history.keys)
                    .chain(&self.authored_prs)
                    .chain(&self.review_requested_prs)
                    .filter(|key| !self.hydrate.contains(*key)),
            );
            keys.sort();
            keys.dedup();
            lookups.extend(keys.into_iter().map(Lookup::Object));
            let mut branches: Vec<(String, String)> = self
                .lookup_wants
                .branches
                .iter()
                .chain(&history.branches)
                .filter(|pair| {
                    self.branch_prs
                        .get(*pair)
                        .is_none_or(|(at, _)| now.saturating_duration_since(*at) >= BRANCH_PR_TTL)
                })
                .cloned()
                .collect();
            branches.sort();
            branches.dedup();
            lookups.extend(
                branches
                    .into_iter()
                    .map(|(repo, branch)| Lookup::Branch(repo, branch)),
            );
            lookups.truncate(self.github_health.batch * fetch::GITHUB_REQUESTS);
        }

        if !discover && lookups.is_empty() {
            return None;
        }

        // Stamped when asked rather than when answered, so a discovery that
        // fails is not sent again on every pass.
        if discover {
            self.pr_discovery_at = Some(now);
        }

        Some(GitHubRequest {
            discover,
            lookups,
            batch: self.github_health.batch,
        })
    }

    /// The GitHub objects and commits among `wanted` never looked up or
    /// whose held answer has aged.
    fn due_keys<'a>(&self, wanted: impl Iterator<Item = &'a ObjectKey>) -> Vec<ObjectKey> {
        let now = unix_seconds();
        // Only accelerate polling globally when an active PR watch has NO
        // specific subject_uri.
        let has_untargeted_pr_watch = self.watches.values().any(|w| {
            w.status == WatchStatus::Active
                && w.trigger.subject_uri.is_none()
                && (w.trigger.on.contains(&WatchEventKind::PrStateChanged)
                    || w.trigger.on.contains(&WatchEventKind::AnyGraphChange))
        });
        let watched_object_ids: HashSet<String> = self
            .watches
            .values()
            .filter(|w| w.status == WatchStatus::Active)
            .filter_map(|w| {
                w.trigger
                    .subject_uri
                    .as_deref()
                    .and_then(|u| u.strip_prefix("object:"))
                    .map(str::to_owned)
            })
            .collect();
        let watched_ttl = self.watched_open_ttl;

        wanted
            .filter(|key| matches!(key, ObjectKey::GitHub { .. } | ObjectKey::Commit { .. }))
            .filter(|key| match self.resolutions.get(key) {
                None => true,
                Some((fetched_at, resolution)) => {
                    let is_watched = watched_object_ids.contains(&key.id())
                        || (has_untargeted_pr_watch
                            && matches!(
                                resolution,
                                Resolution::Resolved(s) if s.kind == SourceKind::PullRequest
                            ));
                    let ttl = match resolution {
                        Resolution::Unresolved { .. } => UNRESOLVED_TTL,
                        Resolution::Resolved(source) => match source.state {
                            Some(State::Open | State::Draft) if is_watched => watched_ttl,
                            Some(State::Open | State::Draft) => OPEN_TTL,
                            Some(State::Merged | State::Closed) | None => SETTLED_TTL,
                        },
                    };
                    now - fetched_at >= ttl
                }
            })
            .cloned()
            .collect()
    }

    /// Keeps what GitHub said: every request that succeeded is applied,
    /// whatever came of the others.
    async fn apply_github(&mut self, reading: GitHubReading) -> Result<(), store::Error> {
        let now = unix_seconds();
        let at = Instant::now();

        match reading.discovery {
            Some(Ok(discovery)) => {
                for listed in discovery.authored.iter().chain(&discovery.review_requested) {
                    let held = match self.resolutions.get(&listed.key) {
                        Some((_, Resolution::Resolved(source))) => Some(&source.updated_at),
                        Some((_, Resolution::Unresolved { .. })) | None => None,
                    };

                    if held != Some(&listed.updated_at) {
                        self.hydrate.insert(listed.key.clone());
                    }
                }

                self.authored_prs = discovery.authored.into_iter().map(|l| l.key).collect();
                self.review_requested_prs = discovery
                    .review_requested
                    .into_iter()
                    .map(|l| l.key)
                    .collect();
                self.github_health.succeeded(GitHubCall::Discovery);
            }
            Some(Err(error)) => self.github_health.failed(at, GitHubCall::Discovery, &error),
            None => {}
        }

        for lookup in reading.lookups {
            let batch = match lookup {
                Ok(batch) => batch,
                Err(failure) => {
                    let call = GitHubCall::Lookup {
                        items: failure.items,
                    };
                    self.github_health.failed(at, call, &failure.error);
                    continue;
                }
            };
            let items = batch.objects.len() + batch.branches.len();

            for (key, resolution) in batch.objects {
                self.hydrate.remove(&key);
                self.keep_resolution(key, resolution, now).await?;
            }

            for (pair, found) in batch.branches {
                let key = match found {
                    Some((key, source)) => {
                        let resolution = Resolution::Resolved(Arc::new(source));
                        self.keep_resolution(key.clone(), resolution, now).await?;
                        Some(key)
                    }
                    None => None,
                };
                self.branch_prs.insert(pair, (at, key));
            }

            self.github_health.succeeded(GitHubCall::Lookup { items });
        }

        Ok(())
    }

    async fn keep_resolution(
        &mut self,
        key: ObjectKey,
        resolution: Resolution,
        now: i64,
    ) -> Result<(), store::Error> {
        let stored = StoredResolution {
            key,
            fetched_at: now,
            resolution,
        };
        self.store.put_resolution(&stored).await?;
        self.marked.objects.insert(stored.key.clone(), now);
        self.resolutions
            .insert(stored.key, (stored.fetched_at, stored.resolution));

        Ok(())
    }

    pub(crate) fn facts(&self, session: &Discovered) -> Option<&Facts> {
        self.transcripts
            .get(&session.file.path)
            .map(|loaded| &loaded.facts)
    }

    /// Native session title (with any leading `TAG:` prefix split out), or else
    /// the first line of the first prompt.
    pub(crate) fn base_title(&self, session: &Discovered) -> (String, TitleOrigin, Option<String>) {
        let harness = self.cfg.roots[session.file.root].harness;
        let prompt_title = self
            .facts(session)
            .and_then(|facts| facts.first_prompt.as_deref())
            .and_then(|prompt| prompt.lines().find(|line| !line.trim().is_empty()))
            .map(|line| clip(line.trim(), TITLE_CHARS));
        let scanned_title = self.facts(session).and_then(|facts| facts.title.as_ref());
        match (scanned_title.or(session.head.title.as_ref()), prompt_title) {
            (Some(title), _) => {
                let origin = match harness {
                    HarnessKind::Omp | HarnessKind::Pi => TitleOrigin::Omp,
                    _ => TitleOrigin::Session,
                };
                let (topic, clean) = crate::model::split_title_tag(title);
                (clean, origin, topic)
            }
            (None, Some(prompt)) => {
                let (topic, clean) = crate::model::split_title_tag(&prompt);
                (clean, TitleOrigin::Prompt, topic)
            }
            (None, None) => ("Untitled".to_owned(), TitleOrigin::None, None),
        }
    }

    fn session_view(
        &self,
        session: &Discovered,
        parts: &Assembled,
        narration: Narration,
        initiative: Option<String>,
        tty: Option<String>,
        related: Vec<Related>,
    ) -> SessionView {
        let empty = Facts::default();
        let facts = self.facts(session).unwrap_or(&empty);
        let mut objects: Vec<(&ObjectKey, SessionEdge)> = parts
            .edges
            .iter()
            .map(|(key, edge)| {
                (
                    key,
                    SessionEdge {
                        object: key.id(),
                        kind: edge.kind,
                        evidence: edge.evidence,
                        main: edge.main,
                        count: edge.count,
                        deep_url: edge
                            .anchor_details
                            .last()
                            .map(|anchor| anchor.url.clone())
                            .or_else(|| edge.anchors.last().cloned()),
                        anchors: edge.anchors.clone(),
                        anchor_details: edge.anchor_details.clone(),
                    },
                )
            })
            .collect();
        // The objects the session is about come first, then the strongest
        // evidence and the most touched.
        objects.sort_by(|(a_key, a), (b_key, b)| {
            (
                std::cmp::Reverse(a.main),
                std::cmp::Reverse(a.kind),
                std::cmp::Reverse(a.count),
                a_key,
            )
                .cmp(&(
                    std::cmp::Reverse(b.main),
                    std::cmp::Reverse(b.kind),
                    std::cmp::Reverse(b.count),
                    b_key,
                ))
        });
        let root = &self.cfg.roots[session.file.root];
        let id = session.head.header.id.clone();
        let hosted_entry = self
            .hosted
            .sessions
            .iter()
            .find(|hosted| hosted.session == id);
        let harness = hosted_entry.map_or(root.harness, |h| h.harness);
        let acp_state = hosted_entry.map(|hosted| {
            let waits = self.hosted.permissions.iter().any(|p| p.session == id);
            (hosted.working, waits)
        });
        let bridge_attached = self.links.as_ref().is_some_and(|l| l.is_connected(&id));
        let control_mode = ControlMode::classify(
            harness,
            session.liveness == Liveness::Live,
            acp_state.is_some(),
            bridge_attached,
            facts.unsupported,
        );
        let retrying = self.links.as_ref().is_some_and(|l| l.retrying(&id));
        let turn = match acp_state {
            Some((_, true)) => Turn::Waiting(Waiting::Permission),
            Some((true, false)) => Turn::Working,
            Some((false, false)) if facts.tail.last == Last::Nothing => Turn::Idle,
            _ => match turn(session.liveness, &facts.tail) {
                // omp marks an error it retries only once the retries end;
                // until then its extension says so.
                Turn::Failed(_) if retrying => Turn::Working,
                turn => turn,
            },
        };
        let derived_activity = turn.activity();
        let modified = unix_millis(session.file.modified);
        // The entry the state stands at, and its time. An approval or an
        // `ask` is keyed by its call, which the transcript does not date.
        let entry = |entry: &EntryRef| (entry.entry_id.clone(), entry_millis(entry));
        let state_entry = match &turn {
            Turn::Waiting(Waiting::Approval { call, .. }) => {
                Some((format!("approval:{call}"), None))
            }
            Turn::Waiting(Waiting::Ask { call }) => Some((format!("ask:{call}"), None)),
            Turn::Waiting(Waiting::Question { entry: at, .. }) => Some(entry(at)),
            Turn::Waiting(Waiting::Permission) => None,
            Turn::Failed(failure) => Some(entry(&failure.entry)),
            Turn::Working
            | Turn::Idle
            | Turn::Unknown
            | Turn::Closed { .. }
            | Turn::Interrupted { .. } => facts.tail.turn_end.as_ref().map(entry),
        };
        let (state_digest, state_since) = match state_entry {
            Some((id, at)) => (format!("{derived_activity:?}:{id}"), at.unwrap_or(modified)),
            None => (format!("{derived_activity:?}:{modified}"), modified),
        };
        let failure_view = |failure: &TurnFailure| FailureView {
            provider: failure.provider.clone(),
            model: failure.model.clone(),
            status: failure.status,
            message: failure.message.clone(),
            at: entry_millis(&failure.entry),
        };
        let (waiting, failure, reason) = match turn {
            Turn::Waiting(waiting) => {
                let reason = waiting_reason(&waiting);
                (Some(waiting), None, Some(reason))
            }
            Turn::Failed(failure) => {
                let failure = failure_view(failure);
                let reason = failure_reason(&failure);
                (None, Some(failure), Some(reason))
            }
            // A session that is over needs nothing of the user, so its
            // failure is told but gives no reason.
            Turn::Closed { failure } | Turn::Interrupted { failure } => {
                (None, failure.map(failure_view), None)
            }
            Turn::Working | Turn::Idle | Turn::Unknown => (None, None, None),
        };

        SessionView {
            resume_command: harness.resume_command(&id),
            id,
            harness,
            root: root.name.clone(),
            control_mode,
            cwd: session.head.header.cwd.clone(),
            folder: match Path::new(&session.head.header.cwd).strip_prefix(&self.cfg.home) {
                Ok(inside) if inside.as_os_str().is_empty() => "~".to_owned(),
                Ok(inside) => format!("~/{}", inside.display()),
                Err(_) => session.head.header.cwd.clone(),
            },
            repository: parts.repository.clone(),
            branch: parts.branch.clone(),
            worktree: parts.worktree.as_ref().map(|wt| wt.view(&self.cfg.home)),
            title: narration.title,
            title_origin: narration.title_origin,
            topic: narration.topic,
            short_summary: narration.short_summary,
            summary: narration.summary,
            initiative,
            workstream_id: None,
            unread: false,
            liveness: session.liveness,
            activity: derived_activity,
            waiting,
            failure,
            reason,
            state_digest,
            state_since,
            tty,
            subagents: parts.subagents,
            created: session.head.header.created.clone(),
            modified,
            unsupported: facts.unsupported,
            superseded_by: self.superseded.get(&session.head.header.id).cloned(),
            objects: objects.into_iter().map(|(_, edge)| edge).collect(),
            related,
            spend: SpendView::of(&parts.spend, parts.unread_transcripts),
        }
    }

    pub(crate) fn object_detail(
        &self,
        key: &ObjectKey,
        hint: Option<KindHint>,
        inference: Option<&Inference>,
    ) -> ObjectDetail {
        let cached = self.resolutions.get(key);
        let source = match cached {
            Some((_, Resolution::Resolved(source))) => Some(source.as_ref()),
            _ => None,
        };
        let kind = match (key, source.map(|s| s.kind), hint) {
            (_, Some(SourceKind::PullRequest), _)
            | (ObjectKey::GitHub { .. }, None, Some(KindHint::PullRequest)) => {
                ObjectKind::PullRequest
            }
            (_, Some(SourceKind::Issue), _)
            | (ObjectKey::GitHub { .. }, None, Some(KindHint::Issue)) => ObjectKind::Issue,
            (ObjectKey::Commit { .. }, _, _) | (_, Some(SourceKind::Commit), _) => {
                ObjectKind::Commit
            }
            (ObjectKey::GitHub { .. }, None, None) => ObjectKind::IssueOrPullRequest,
            (ObjectKey::Slack { .. } | ObjectKey::SlackPaste { .. }, None, _) => {
                ObjectKind::SlackThread
            }
            (ObjectKey::Link { .. }, _, _) => ObjectKind::Link,
        };
        let (title, title_source) = match (key, source, inference) {
            (ObjectKey::GitHub { number, .. }, Some(source), _) => {
                (format!("#{number} {}", source.title), TitleSource::Source)
            }
            (ObjectKey::Commit { sha, .. }, Some(source), _) => (
                format!("{} {}", &sha[..sha.len().min(7)], source.title),
                TitleSource::Source,
            ),
            (_, _, Some(inference)) => (inference.title.clone(), TitleSource::Inferred),
            _ => (key.fallback_title(), TitleSource::Fallback),
        };
        let state = match source.and_then(|s| s.state) {
            Some(State::Open) => StateView::Open,
            Some(State::Draft) => StateView::Draft,
            Some(State::Merged) => StateView::Merged,
            Some(State::Closed) => StateView::Closed,
            None => StateView::Unknown,
        };
        let inference = inference
            .filter(|_| title_source == TitleSource::Inferred)
            .map(|inference| InferenceView {
                fields: if matches!(key, ObjectKey::SlackPaste { .. }) {
                    vec![InferredField::Identity, InferredField::Title]
                } else {
                    vec![InferredField::Title]
                },
                basis: inference.basis.to_owned(),
                participants: inference.participants.clone(),
                channel: inference.channel.clone(),
                model: self.cfg.model.clone().unwrap_or_default(),
            });
        let repository = match key {
            ObjectKey::GitHub { repo, .. } | ObjectKey::Commit { repo, .. } => Some(repo.clone()),
            ObjectKey::Slack { .. } | ObjectKey::SlackPaste { .. } | ObjectKey::Link { .. } => None,
        };
        ObjectDetail {
            view: ObjectView {
                id: key.id(),
                kind,
                label: label(&title),
                url: source
                    .map(|s| s.url.clone())
                    .or_else(|| key.url_with_hint(hint)),
                repository,
                author: source.and_then(|s| s.author.clone()),
                updated_at: source.and_then(|s| s.updated_at.clone()),
                state,
                ci_state: source.and_then(|s| s.ci_state),
                review_decision: source.and_then(|s| s.review_decision),
                merge_state: source.and_then(|s| s.merge_state.clone()),
                unresolved_threads: source.map_or(0, |s| s.unresolved_threads),
                head_branch: source.and_then(|s| s.head_branch.clone()),
                base_branch: source.and_then(|s| s.base_branch.clone()),
                anchors: source.map(|s| s.anchors.clone()).unwrap_or_default(),
                authored: self.authored_prs.contains(key),
                review_requested: self.review_requested_prs.contains(key),
                inferred: inference.is_some(),
            },
            key: key.canonical(),
            title,
            title_source,
            inference,
            fetched_at: cached.map(|(fetched_at, _)| *fetched_at),
            resolution: cached.map(|(_, resolution)| resolution.clone()),
            sessions: Vec::new(),
        }
    }
}

impl Snapshot {
    /// The sessions whose edit tools wrote files, as the review of a
    /// session that runs in `worktree` takes them.
    pub fn writers(&self, worktree: &str) -> Vec<Writer<'_>> {
        self.graph
            .sessions
            .iter()
            .filter_map(|view| {
                Some(Writer {
                    session: &view.id,
                    here: view
                        .worktree
                        .as_ref()
                        .is_some_and(|theirs| theirs.path == worktree),
                    files: self.written.get(&view.id)?,
                })
            })
            .collect()
    }

    /// Builds an inherited context prefix and default working directory when
    /// spawning a new ACP session inside an existing workstream.
    pub fn workstream_spawn_context(&self, ws_id: &str) -> Option<(String, Option<String>)> {
        let ws = self.graph.workstreams.iter().find(|w| w.id == ws_id)?;
        let by_id: HashMap<&str, &SessionView> = self
            .graph
            .sessions
            .iter()
            .map(|s| (s.id.as_str(), s))
            .collect();
        let default_cwd = ws
            .sessions
            .iter()
            .find_map(|sid| by_id.get(sid.as_str()).map(|s| s.cwd.clone()));
        let mut lines = vec![format!("Workstream context: {}", ws.name)];
        if let Some(summary) = ws.summary.as_deref().filter(|s| !s.is_empty()) {
            lines.push(format!("Summary: {summary}"));
        }
        if let Some(decisions) = ws.decisions.as_deref().filter(|s| !s.is_empty()) {
            lines.push(format!("Pinned decisions / invariants:\n{decisions}"));
        }
        let mut linked = Vec::new();
        for oid in ws.objects.iter().take(8) {
            if let Some(detail) = self.details.get(oid) {
                let url = detail.view.url.as_deref().unwrap_or(&detail.key);
                linked.push(format!("- {} ({url})", detail.view.label));
            }
        }
        if !linked.is_empty() {
            lines.push(format!("Linked objects:\n{}", linked.join("\n")));
        }
        Some((lines.join("\n"), default_cwd))
    }
}

/// Combines durable stored workstreams, explicit session assignments,
/// model-assigned initiatives, and deterministic overlap/lineage clusters.
fn build_workstreams(
    views: &[SessionView],
    details: &BTreeMap<String, ObjectDetail>,
    initiatives: &[InitiativeView],
    overlaps: &[Overlap],
    durable: &BTreeMap<String, DurableWorkstream>,
    explicit_sessions: &BTreeMap<String, String>,
) -> Vec<WorkstreamView> {
    let by_id: HashMap<&str, &SessionView> = views.iter().map(|v| (v.id.as_str(), v)).collect();
    let collect_objects = |members: &[String]| -> Vec<String> {
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        for sid in members {
            if let Some(session) = by_id.get(sid.as_str()) {
                for edge in &session.objects {
                    if edge.main && seen.insert(edge.object.clone()) {
                        out.push(edge.object.clone());
                    }
                }
            }
        }
        out
    };
    let count_overlaps = |members: &[String]| -> usize {
        overlaps
            .iter()
            .filter(|ov| ov.sessions.iter().all(|id| members.contains(id)))
            .count()
    };

    let mut assigned: HashSet<String> = HashSet::new();
    let mut workstreams = Vec::new();
    let mut claimed_initiatives: HashSet<usize> = HashSet::new();

    // 1. Durable workstreams first (preserving explicit session assignments,
    // closed session history, lifecycle status, project, and decisions).
    for (wid, dws) in durable {
        let mut live_members = Vec::new();
        let mut closed_members = Vec::new();
        for (sid, target_wid) in explicit_sessions {
            if target_wid != wid {
                continue;
            }
            if let Some(sv) = by_id.get(sid.as_str()) {
                if sv.liveness == Liveness::Live {
                    live_members.push(sid.clone());
                } else {
                    closed_members.push(sid.clone());
                }
                assigned.insert(sid.clone());
            } else {
                closed_members.push(sid.clone());
            }
        }
        let mut inferred_summary = None;
        for (idx, init) in initiatives.iter().enumerate() {
            let init_id = hex(&Sha256::digest(format!("init:{}", init.name).as_bytes())[..6]);
            if init_id == *wid || init.name.eq_ignore_ascii_case(&dws.name) {
                claimed_initiatives.insert(idx);
                inferred_summary = init.summary.clone();
                for sid in &init.sessions {
                    if !explicit_sessions.contains_key(sid) && assigned.insert(sid.clone()) {
                        live_members.push(sid.clone());
                    }
                }
            }
        }
        workstreams.push(WorkstreamView {
            id: wid.clone(),
            project_id: dws.project_id.clone(),
            name: dws.name.clone(),
            status: dws.status,
            durable: true,
            summary: dws.summary.clone().or(inferred_summary),
            decisions: dws.decisions.clone(),
            inferred: false,
            objects: collect_objects(&live_members),
            overlaps: count_overlaps(&live_members),
            sessions: live_members,
            closed_sessions: closed_members,
        });
    }

    // Reserve any remaining explicit session overrides before inferred grouping.
    for sid in explicit_sessions.keys() {
        assigned.insert(sid.clone());
    }

    // 2. Remaining model-assigned initiatives.
    for (idx, init) in initiatives.iter().enumerate() {
        if claimed_initiatives.contains(&idx) {
            continue;
        }
        let members: Vec<String> = init
            .sessions
            .iter()
            .filter(|sid| assigned.insert((*sid).clone()))
            .cloned()
            .collect();
        if members.len() < 2 {
            for sid in members {
                assigned.remove(&sid);
            }
            continue;
        }
        let id = hex(&Sha256::digest(format!("init:{}", init.name).as_bytes())[..6]);
        workstreams.push(WorkstreamView {
            id,
            project_id: None,
            name: init.name.clone(),
            status: WorkstreamStatus::Active,
            durable: false,
            summary: init.summary.clone(),
            decisions: None,
            inferred: true,
            objects: collect_objects(&members),
            overlaps: count_overlaps(&members),
            sessions: members,
            closed_sessions: Vec::new(),
        });
    }

    // 3. Group remaining live sessions connected by an overlap, by lineage,
    // or by working in one checkout on one feature branch. A trunk is where
    // unrelated work starts, so sessions on it in one checkout stay apart.
    let unassigned: Vec<&SessionView> = views
        .iter()
        .filter(|v| v.liveness == Liveness::Live && !assigned.contains(&v.id))
        .collect();
    if unassigned.len() < 2 {
        return workstreams;
    }
    let idx_of: HashMap<&str, usize> = unassigned
        .iter()
        .enumerate()
        .map(|(i, v)| (v.id.as_str(), i))
        .collect();
    let mut parent: Vec<usize> = (0..unassigned.len()).collect();
    fn find(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }

    fn union(parent: &mut [usize], a: usize, b: usize) {
        let (ra, rb) = (find(parent, a), find(parent, b));
        parent[ra.max(rb)] = ra.min(rb);
    }

    for ov in overlaps {
        let mut members = ov.sessions.iter().filter_map(|id| idx_of.get(id.as_str()));

        if let Some(&first) = members.next() {
            for &other in members {
                union(&mut parent, first, other);
            }
        }
    }

    let mut on_feature_branch: HashMap<(&str, &str), usize> = HashMap::new();

    for (i, v) in unassigned.iter().enumerate() {
        if let (Some(worktree), Some(branch)) = (&v.worktree, &v.branch)
            && !relate::TRUNKS.contains(&branch.as_str())
        {
            let checkout = (worktree.path.as_str(), branch.as_str());

            match on_feature_branch.get(&checkout) {
                Some(&first) => union(&mut parent, first, i),
                None => {
                    on_feature_branch.insert(checkout, i);
                }
            }
        }
    }
    for (i, v) in unassigned.iter().enumerate() {
        for rel in &v.related {
            let has_lineage = rel
                .reasons
                .iter()
                .any(|r| matches!(r, Reason::Lineage { .. }));
            if has_lineage && let Some(&j) = idx_of.get(rel.session.as_str()) {
                let (ra, rb) = (find(&mut parent, i), find(&mut parent, j));
                parent[ra.max(rb)] = ra.min(rb);
            }
        }
    }
    let mut clusters: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    for (i, v) in unassigned.iter().enumerate() {
        clusters
            .entry(find(&mut parent, i))
            .or_default()
            .push(v.id.clone());
    }
    for members in clusters.into_values() {
        if members.len() < 2 {
            continue;
        }
        let objects = collect_objects(&members);
        let name = objects
            .first()
            .and_then(|oid| details.get(oid))
            .map(|d| d.view.label.clone())
            .or_else(|| {
                by_id
                    .get(members[0].as_str())
                    .and_then(|v| v.branch.clone())
                    .filter(|b| !relate::TRUNKS.contains(&b.as_str()))
            })
            .unwrap_or_else(|| {
                by_id
                    .get(members[0].as_str())
                    .map_or_else(|| "Related sessions".to_owned(), |v| label(&v.title))
            });
        let id = hex(&Sha256::digest(format!("det:{}", members.join(",")).as_bytes())[..6]);
        workstreams.push(WorkstreamView {
            id,
            project_id: None,
            name,
            status: WorkstreamStatus::Active,
            durable: false,
            summary: None,
            decisions: None,
            inferred: false,
            overlaps: count_overlaps(&members),
            objects,
            sessions: members,
            closed_sessions: Vec::new(),
        });
    }
    workstreams
}

/// Colliding files an overlap's reason names before it counts the rest.
const REASON_FILES: usize = 3;

/// Why sessions overlap, in the words the page uses for it.
fn overlap_reason(detail: &OverlapDetail) -> String {
    match detail {
        OverlapDetail::SameWorktree { files, .. } => {
            let who = match files.editors().len() {
                2 => "both".to_owned(),
                n => format!("{n} sessions"),
            };
            let paths: Vec<&str> = files.iter().map(|file| file.path.as_str()).collect();

            match paths.as_slice() {
                [path] => format!("{who} edited {path} (uncommitted)"),
                paths => {
                    let named = paths[..paths.len().min(REASON_FILES)].join(", ");
                    let more = paths.len().saturating_sub(REASON_FILES);
                    let listed = if more == 0 {
                        named
                    } else {
                        format!("{named} and {more} more")
                    };

                    format!("{who} edited {} uncommitted files: {listed}", paths.len())
                }
            }
        }
        OverlapDetail::SharedPullRequest { .. } => "same active PR".into(),
        OverlapDetail::SameBranch { branch } => format!("branch {branch}"),
        OverlapDetail::CrossBranchFiles { shared, .. } => format!("{shared} shared edited files"),
    }
}

/// Synthesizes the unified triage / inbox queue sorted by urgency and filtered
/// against seen/snoozed `triage_states`.
fn build_inbox(
    views: &[SessionView],
    details: &BTreeMap<String, ObjectDetail>,
    overlaps: &[Overlap],
    permissions: &[acp::PermissionView],
    watch_events: &[WatchEvent],
    review_queue: &[review_queue::Entry],
    triage_states: &BTreeMap<String, TriageRecord>,
) -> Vec<InboxItemView> {
    let by_id: HashMap<&str, &SessionView> = views.iter().map(|v| (v.id.as_str(), v)).collect();
    let is_dismissed = |key: &str, digest: &str| {
        triage_states
            .get(key)
            .is_some_and(|rec| rec.state_digest == digest)
    };
    let mut items = Vec::new();
    let mut perm_sessions = HashSet::new();

    // 1. Pending ACP permissions
    for perm in permissions {
        perm_sessions.insert(perm.session.as_str());
        let sess = by_id.get(perm.session.as_str());
        let key = format!("perm:{}", perm.request_id);
        let digest = perm.request_id.clone();
        if is_dismissed(&key, &digest) {
            continue;
        }
        items.push(InboxItemView {
            key,
            kind: InboxKind::Permission,
            state_digest: digest,
            title: perm.title.clone(),
            detail: sess.map(|s| s.title.clone()),
            target_uri: format!("session:{}", perm.session),
            session_id: Some(perm.session.clone()),
            object_id: None,
            request_id: Some(perm.request_id.clone()),
            options: perm.options.clone(),
            at: sess.map_or(0, |s| s.modified),
        });
    }

    // 2. Sessions waiting on user (tool approval or ask)
    for v in views {
        if v.liveness != Liveness::Live || v.superseded_by.is_some() {
            continue;
        }

        let waiting =
            v.activity == Activity::WaitingOnUser && !perm_sessions.contains(v.id.as_str());

        if waiting || v.activity == Activity::Failed {
            let key = format!("session:{}", v.id);

            if !is_dismissed(&key, &v.state_digest) {
                let kind = if waiting {
                    InboxKind::AgentWaiting
                } else {
                    InboxKind::TurnFailed
                };
                items.push(InboxItemView {
                    key,
                    kind,
                    state_digest: v.state_digest.clone(),
                    title: v.title.clone(),
                    detail: v.reason.clone(),
                    target_uri: format!("session:{}", v.id),
                    session_id: Some(v.id.clone()),
                    object_id: None,
                    request_id: None,
                    options: Vec::new(),
                    at: v.state_since,
                });
            }
        }
    }

    // 3. High-severity overlaps, as far as they hold among open, current
    // sessions: a superseded session's edits collide with nothing it still
    // works on. A dismissed one comes back once its sessions or what they
    // collide on change.
    let current = |id: &str| by_id.get(id).is_some_and(|s| s.superseded_by.is_none());

    for ov in overlaps {
        if ov.severity != OverlapSeverity::High {
            continue;
        }

        let details: Vec<OverlapDetail> = ov
            .details
            .iter()
            .filter_map(|detail| detail.retain(current))
            .collect();

        if details.is_empty() {
            continue;
        }

        let Some(sessions) = ov
            .sessions
            .retain(|id| current(id) && details.iter().all(|detail| detail.involves(id)))
        else {
            continue;
        };

        let mut members: Vec<&SessionView> = sessions
            .iter()
            .filter_map(|id| by_id.get(id.as_str()).copied())
            .collect();
        let key = format!("overlap:{}", ov.id);
        let digest = serde_json::to_string(&(&sessions, &details)).unwrap_or_default();

        if is_dismissed(&key, &digest) {
            continue;
        }

        members.sort_unstable_by(|a, b| (&a.title, &a.id).cmp(&(&b.title, &b.id)));
        items.push(InboxItemView {
            key,
            kind: InboxKind::CriticalOverlap,
            state_digest: digest,
            title: members
                .iter()
                .map(|s| s.title.as_str())
                .collect::<Vec<_>>()
                .join(" ↔ "),
            detail: Some(
                details
                    .iter()
                    .map(overlap_reason)
                    .collect::<Vec<_>>()
                    .join(" · "),
            ),
            target_uri: format!("overlap:{}", ov.id),
            session_id: Some(members[0].id.clone()),
            object_id: None,
            request_id: None,
            options: Vec::new(),
            at: members.iter().map(|s| s.modified).max().unwrap_or_default(),
        });
    }

    // 4. Open PRs with failing CI, changes requested, or unresolved review threads
    for detail in details.values() {
        let obj = &detail.view;
        if obj.kind != ObjectKind::PullRequest
            || !matches!(obj.state, StateView::Open | StateView::Draft)
        {
            continue;
        }
        // Only raise inbox attention for PRs authored by the user, awaiting review,
        // or strongly linked (`>= Viewed`) by a live session — never incidental mentions.
        let strongly_linked = detail.sessions.iter().any(|s| s.kind >= EdgeKind::Viewed);
        if !obj.authored && !obj.review_requested && !strongly_linked {
            continue;
        }
        let mut reasons = Vec::new();
        if obj.ci_state == Some(CiState::Failure) {
            reasons.push("CI failing".to_owned());
        }
        if obj.review_decision == Some(ReviewDecision::ChangesRequested) {
            reasons.push("changes requested".to_owned());
        }
        if obj.unresolved_threads > 0 {
            reasons.push(format!(
                "{} unresolved review threads",
                obj.unresolved_threads
            ));
        }
        if reasons.is_empty() {
            continue;
        }
        let key = format!("pr:{}", obj.id);
        let anchor_sig: Vec<&str> = obj.anchors.iter().map(|a| a.url.as_str()).collect();
        let digest = format!("{}#{}", reasons.join("|"), anchor_sig.join(","));
        if is_dismissed(&key, &digest) {
            continue;
        }
        let owner_session = detail
            .sessions
            .iter()
            .max_by_key(|s| s.kind)
            .map(|s| s.session.clone());
        items.push(InboxItemView {
            key,
            kind: InboxKind::PrAttention,
            state_digest: digest,
            title: obj.label.clone(),
            detail: Some(reasons.join(" · ")),
            target_uri: format!("object:{}", obj.id),
            session_id: owner_session,
            object_id: Some(obj.id.clone()),
            request_id: None,
            options: Vec::new(),
            at: detail
                .fetched_at
                .and_then(|s| u64::try_from(s).ok())
                .map_or(0, |s| s.saturating_mul(1000)),
        });
    }

    // 4b. Fired agent-native watches awaiting acknowledgment
    for ev in watch_events {
        let key = format!("watch:{}", ev.id);
        let digest = ev.id.clone();
        if is_dismissed(&key, &digest) {
            continue;
        }
        let target_sid = ev
            .delivered_session
            .clone()
            .unwrap_or_else(|| ev.target_session.clone());
        items.push(InboxItemView {
            key,
            kind: InboxKind::WatchFired,
            state_digest: digest,
            title: format!("Watch fired: {}", clip(&ev.reason, 80)),
            detail: Some(clip(&ev.prompt_sent, 120)),
            target_uri: format!("session:{target_sid}"),
            session_id: Some(target_sid),
            object_id: None,
            request_id: None,
            options: Vec::new(),
            at: u64::try_from(ev.fired_at)
                .ok()
                .map_or(0, |s| s.saturating_mul(1000)),
        });
    }

    // 5. Unread idle sessions (finished turn not yet marked seen)
    for v in views {
        if v.liveness == Liveness::Live
            && v.superseded_by.is_none()
            && v.activity == Activity::Idle
            && v.unread
        {
            let key = format!("session:{}", v.id);
            items.push(InboxItemView {
                key,
                kind: InboxKind::TurnUnread,
                state_digest: v.state_digest.clone(),
                title: v.title.clone(),
                detail: v
                    .short_summary
                    .clone()
                    .or_else(|| v.summary.as_ref().map(|s| s.text.clone())),
                target_uri: format!("session:{}", v.id),
                session_id: Some(v.id.clone()),
                object_id: None,
                request_id: None,
                options: Vec::new(),
                at: v.state_since,
            });
        }
    }

    // 6. Work a session stopped with that waits to be read
    for entry in review_queue {
        let Some(v) = by_id.get(entry.session.as_str()) else {
            continue;
        };
        if !entry.due(v) {
            continue;
        }
        let key = format!("review:{}", v.id);
        // The commit the work stood at: new commits bring the item back.
        let digest = entry.work.subject.head.as_str().to_owned();
        if is_dismissed(&key, &digest) {
            continue;
        }
        items.push(InboxItemView {
            key,
            kind: InboxKind::ReviewDue,
            state_digest: digest,
            title: v.title.clone(),
            detail: Some(entry.summary()),
            target_uri: format!("session:{}", v.id),
            session_id: Some(v.id.clone()),
            object_id: None,
            request_id: None,
            options: Vec::new(),
            at: v.modified,
        });
    }

    // Newest first within a kind; the key breaks ties, so an inbox that did
    // not change keeps its order.
    items.sort_by(|a, b| {
        (a.kind, std::cmp::Reverse(a.at), &a.key).cmp(&(b.kind, std::cmp::Reverse(b.at), &b.key))
    });
    items
}

fn build_worktree_nodes(
    views: &[SessionView],
    extra_worktrees: &[Worktree],
    written: &BTreeMap<String, BTreeSet<String>>,
    home: &Path,
    canon: &HashMap<String, PathBuf>,
) -> BTreeMap<String, WorktreeNodeView> {
    let mut nodes: BTreeMap<String, WorktreeNodeView> = BTreeMap::new();
    for v in views {
        let Some(ref wt) = v.worktree else {
            continue;
        };
        let node = nodes
            .entry(wt.id.clone())
            .or_insert_with(|| WorktreeNodeView {
                id: wt.id.clone(),
                path: wt.path.clone(),
                folder: wt.folder.clone(),
                repository: v.repository.clone(),
                branch: v.branch.clone(),
                head_oid: wt.head_oid.clone(),
                ahead: wt.ahead,
                behind: wt.behind,
                dirty_count: wt.dirty_count,
                modified_files: wt.modified_files.clone(),
                sessions: Vec::new(),
                file_writers: BTreeMap::new(),
            });
        if node.repository.is_none() {
            node.repository.clone_from(&v.repository);
        }
        if node.branch.is_none() {
            node.branch.clone_from(&v.branch);
        }
        if !node.sessions.contains(&v.id) {
            node.sessions.push(v.id.clone());
        }
    }
    for wt in extra_worktrees {
        let wv = wt.view(home);
        nodes
            .entry(wv.id.clone())
            .or_insert_with(|| WorktreeNodeView {
                id: wv.id,
                path: wv.path,
                folder: wv.folder,
                repository: wt.repository.clone(),
                branch: wt.sample.branch.clone(),
                head_oid: wv.head_oid,
                ahead: wv.ahead,
                behind: wv.behind,
                dirty_count: wv.dirty_count,
                modified_files: wv.modified_files,
                sessions: Vec::new(),
                file_writers: BTreeMap::new(),
            });
    }

    for node in nodes.values_mut() {
        let root_path = Path::new(&node.path);
        let canon_root = canon.get(&node.path).map(PathBuf::as_path);
        for v in views {
            let Some(files) = written.get(&v.id) else {
                continue;
            };
            for abs in files {
                let p = Path::new(abs);
                let owned_rel = p
                    .strip_prefix(root_path)
                    .ok()
                    .and_then(|r| r.to_str().map(str::to_owned))
                    .or_else(|| {
                        let cr = canon_root?;
                        let cp = canon.get(abs)?;
                        cp.strip_prefix(cr).ok()?.to_str().map(str::to_owned)
                    });
                let Some(rel_str) = owned_rel.filter(|s| !s.is_empty()) else {
                    continue;
                };
                if node.file_writers.len() >= 200 && !node.file_writers.contains_key(&rel_str) {
                    continue;
                }
                let entry = node.file_writers.entry(rel_str).or_default();
                if !entry.contains(&v.id) {
                    entry.push(v.id.clone());
                }
            }
        }
    }
    nodes
}

/// Open sessions that failed on one provider the same way, two or more of
/// them, the most sessions first: a provider out of quota or down stops
/// every session on it. A lone failure is the session's own business, and
/// failures with no provider named share no known cause.
fn stalls(views: &[SessionView]) -> Vec<StallView> {
    /// A stall and the time of its newest failure, whose message it shows.
    struct Group {
        stall: StallView,
        newest: Option<u64>,
    }
    let mut groups: BTreeMap<(&str, Option<u16>), Group> = BTreeMap::new();

    for view in views {
        // A closed session keeps the failure it ended on; only an open one
        // is stopped by it.
        let (Activity::Failed, Some(failure)) = (view.activity, view.failure.as_ref()) else {
            continue;
        };

        let Some(provider) = failure.provider.as_deref() else {
            continue;
        };

        if view.superseded_by.is_some() {
            continue;
        }

        let Group { stall, newest } =
            groups
                .entry((provider, failure.status))
                .or_insert_with(|| Group {
                    stall: StallView {
                        provider: provider.to_owned(),
                        status: failure.status,
                        message: failure.message.clone(),
                        sessions: Vec::new(),
                        since: failure.at,
                    },
                    newest: failure.at,
                });
        stall.sessions.push(view.id.clone());

        if failure.at > *newest {
            *newest = failure.at;
            stall.message.clone_from(&failure.message);
        }

        stall.since = match (stall.since, failure.at) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
    }

    let mut stalls: Vec<StallView> = groups
        .into_values()
        .map(|group| group.stall)
        .filter(|stall| stall.sessions.len() > 1)
        .collect();
    stalls.sort_by_key(|stall| std::cmp::Reverse(stall.sessions.len()));
    stalls
}

/// What a waiting session waits for, in the inbox's words.
fn waiting_reason(waiting: &Waiting) -> String {
    match waiting {
        Waiting::Question { text, .. } => format!("Asks: {text}"),
        Waiting::Approval {
            tool: Some(tool), ..
        } => format!("Waits for approval to run {tool}"),
        Waiting::Approval { tool: None, .. } => "Waits for a tool call's approval".to_owned(),
        Waiting::Ask { .. } => "Asks a question".to_owned(),
        Waiting::Permission => "Waits for a permission".to_owned(),
    }
}

/// A turn failure on one line: status, message, and who answered.
fn failure_reason(failure: &FailureView) -> String {
    let status = failure.status.map(|s| format!("{s} ")).unwrap_or_default();
    let by = match (&failure.provider, &failure.model) {
        (Some(provider), Some(model)) => format!(" ({provider}/{model})"),
        (Some(name), None) | (None, Some(name)) => format!(" ({name})"),
        (None, None) => String::new(),
    };

    format!("Failed: {status}{}{by}", failure.message)
}

/// The message that asks a session whose latest turn failed to try again;
/// `None` when it has no failed turn.
pub fn retry_prompt(view: &SessionView) -> Option<String> {
    let failure = view.failure.as_ref()?;

    if view.activity != Activity::Failed {
        return None;
    }

    let error = match failure.status {
        Some(status) => format!("{status} {}", failure.message),
        None => failure.message.clone(),
    };

    Some(format!(
        "Your last request failed ({error}). Please try again."
    ))
}

/// When a transcript entry was written, in Unix milliseconds.
fn entry_millis(entry: &EntryRef) -> Option<u64> {
    entry
        .at
        .as_deref()
        .and_then(rfc3339_millis)
        .and_then(|millis| u64::try_from(millis).ok())
}

fn edge_relation_and_weight(kind: EdgeKind) -> (RelationKind, u8) {
    match kind {
        EdgeKind::Pinned => (RelationKind::Pinned, 7),
        EdgeKind::Created => (RelationKind::Created, 6),
        EdgeKind::Branch => (RelationKind::Branch, 6),
        EdgeKind::Acted => (RelationKind::Acted, 5),
        EdgeKind::Pasted => (RelationKind::Pasted, 4),
        EdgeKind::Viewed => (RelationKind::Viewed, 3),
        EdgeKind::Mentioned => (RelationKind::Mentioned, 1),
    }
}

/// Builds the unified bidirectional edge list across every node type in `Graph`.
#[allow(clippy::too_many_arguments)]
fn build_graph_edges(
    sessions: &[SessionView],
    details: &BTreeMap<String, ObjectDetail>,
    worktrees: &[WorktreeNodeView],
    artifacts: &[ArtifactView],
    workstreams: &[WorkstreamView],
    overlaps: &[Overlap],
    manual_edges: &[NodeEdgeRecord],
    canon: &HashMap<String, PathBuf>,
) -> Vec<GraphEdge> {
    let mut edges: Vec<GraphEdge> = Vec::new();
    let mut seen: HashSet<(String, String, RelationKind)> = HashSet::new();
    let mut push = |edge: GraphEdge| {
        if edge.from == edge.to {
            return;
        }
        let key = (edge.from.clone(), edge.to.clone(), edge.kind);
        if seen.insert(key) {
            edges.push(edge);
        }
    };

    // 1. Session -> Object, Worktree, Session (Lineage/Supersedes), Workstream
    for s in sessions {
        let s_uri = format!("session:{}", s.id);
        for se in &s.objects {
            let (kind, weight) = edge_relation_and_weight(se.kind);
            push(GraphEdge {
                from: s_uri.clone(),
                to: format!("object:{}", se.object),
                kind,
                main: se.main,
                weight,
                label: None,
                manual: se.kind == EdgeKind::Pinned,
            });
        }
        if let Some(ref wt) = s.worktree {
            push(GraphEdge {
                from: s_uri.clone(),
                to: format!("worktree:{}", wt.id),
                kind: RelationKind::RunsIn,
                main: true,
                weight: 5,
                label: s.branch.clone(),
                manual: false,
            });
        }
        if let Some(ref survivor) = s.superseded_by {
            push(GraphEdge {
                from: s_uri.clone(),
                to: format!("session:{survivor}"),
                kind: RelationKind::Supersedes,
                main: false,
                weight: 4,
                label: Some("superseded by".into()),
                manual: true,
            });
        }
        for rel in &s.related {
            for reason in &rel.reasons {
                if let Reason::Lineage { relation } = reason {
                    push(GraphEdge {
                        from: s_uri.clone(),
                        to: format!("session:{}", rel.session),
                        kind: RelationKind::Lineage,
                        main: true,
                        weight: 5,
                        label: Some(format!("{relation:?}").to_lowercase()),
                        manual: false,
                    });
                }
            }
        }
    }

    // 2. Session <-> Session Overlaps: between the two sessions of a pair,
    // and in one worktree between every two sessions that edited one file.
    for ov in overlaps {
        let mut pairs: BTreeSet<(&str, &str)> = BTreeSet::new();

        for detail in &ov.details {
            match detail {
                OverlapDetail::SameWorktree { files, .. } => {
                    pairs.extend(files.iter().flat_map(|file| file.sessions.pairs()));
                }
                OverlapDetail::SharedPullRequest { .. }
                | OverlapDetail::SameBranch { .. }
                | OverlapDetail::CrossBranchFiles { .. } => pairs.extend(ov.sessions.pairs()),
            }
        }

        for (a, b) in pairs {
            push(GraphEdge {
                from: format!("session:{a}"),
                to: format!("session:{b}"),
                kind: RelationKind::Overlap,
                main: ov.severity == OverlapSeverity::High,
                weight: if ov.severity == OverlapSeverity::High {
                    5
                } else {
                    3
                },
                label: Some(format!("{:?} overlap", ov.severity).to_lowercase()),
                manual: false,
            });
        }
    }

    // 3. PR <-> PR (StackedOn within the SAME repo), PR <-> Issue (Closes), PR <-> Worktree (CheckedOutIn)
    let mut by_repo_branch: HashMap<(&str, &str), Vec<&str>> = HashMap::new();
    let mut by_canonical: HashMap<&str, &str> = HashMap::new();
    for (oid, detail) in details {
        by_canonical.insert(detail.key.as_str(), oid.as_str());
        if detail.view.kind == ObjectKind::PullRequest
            && let (Some(repo), Some(head)) = (
                detail.view.repository.as_deref(),
                detail.view.head_branch.as_deref(),
            )
        {
            by_repo_branch
                .entry((repo, head))
                .or_default()
                .push(oid.as_str());
        }
    }
    for (oid, detail) in details {
        let obj = &detail.view;
        let obj_uri = format!("object:{oid}");
        if obj.kind == ObjectKind::PullRequest {
            if let (Some(repo), Some(base)) =
                (obj.repository.as_deref(), obj.base_branch.as_deref())
                && let Some(base_prs) = by_repo_branch.get(&(repo, base))
            {
                for base_oid in base_prs {
                    if *base_oid != oid.as_str() {
                        push(GraphEdge {
                            from: obj_uri.clone(),
                            to: format!("object:{base_oid}"),
                            kind: RelationKind::StackedOn,
                            main: true,
                            weight: 6,
                            label: Some(format!("base: {base}")),
                            manual: false,
                        });
                    }
                }
            }
            if let Some(Resolution::Resolved(source)) = &detail.resolution {
                for (issue_repo, issue_num) in &source.closing_issues {
                    let key = format!("{issue_repo}#{issue_num}");
                    if let Some(issue_oid) = by_canonical.get(key.as_str()) {
                        push(GraphEdge {
                            from: obj_uri.clone(),
                            to: format!("object:{issue_oid}"),
                            kind: RelationKind::Closes,
                            main: true,
                            weight: 6,
                            label: Some("closes".into()),
                            manual: false,
                        });
                    }
                }
            }
            if let (Some(repo), Some(head)) =
                (obj.repository.as_deref(), obj.head_branch.as_deref())
            {
                for wt in worktrees {
                    if wt.repository.as_deref() == Some(repo) && wt.branch.as_deref() == Some(head)
                    {
                        push(GraphEdge {
                            from: obj_uri.clone(),
                            to: format!("worktree:{}", wt.id),
                            kind: RelationKind::CheckedOutIn,
                            main: true,
                            weight: 6,
                            label: Some(head.to_owned()),
                            manual: false,
                        });
                    }
                }
            }
        }
    }

    // 4. Slack <-> GitHub PR/Issue (`DiscussedIn`): co-mentioned in the same transcript entry
    let mut by_entry: HashMap<(&str, &str), Vec<(&str, ObjectKind)>> = HashMap::new();
    for (oid, detail) in details {
        for os in &detail.sessions {
            for sighting in &os.sightings {
                by_entry
                    .entry((os.session.as_str(), sighting.entry_id.as_str()))
                    .or_default()
                    .push((oid.as_str(), detail.view.kind));
            }
        }
    }
    for group in by_entry.values() {
        let slacks: Vec<&str> = group
            .iter()
            .filter(|(_, k)| *k == ObjectKind::SlackThread)
            .map(|(id, _)| *id)
            .collect();
        if slacks.is_empty() {
            continue;
        }
        for (gh_id, kind) in group {
            if matches!(
                kind,
                ObjectKind::PullRequest | ObjectKind::Issue | ObjectKind::IssueOrPullRequest
            ) {
                for slack_id in &slacks {
                    push(GraphEdge {
                        from: format!("object:{slack_id}"),
                        to: format!("object:{gh_id}"),
                        kind: RelationKind::DiscussedIn,
                        main: true,
                        weight: 5,
                        label: Some("discussed".into()),
                        manual: false,
                    });
                }
            }
        }
    }

    // 5. Worktree -> Artifact (`Contains`) and Session -> Artifact (`Produced`)
    for art in artifacts {
        let art_uri = format!("artifact:{}", art.id);
        let art_path = Path::new(&art.path);
        let canon_art = canon.get(&art.path).map(PathBuf::as_path);
        for wt in worktrees {
            let wt_path = Path::new(&wt.path);
            let inside = art_path.starts_with(wt_path)
                || canon_art
                    .zip(canon.get(&wt.path).map(PathBuf::as_path))
                    .is_some_and(|(ca, cw)| ca.starts_with(cw));
            if inside {
                push(GraphEdge {
                    from: format!("worktree:{}", wt.id),
                    to: art_uri.clone(),
                    kind: RelationKind::Contains,
                    main: false,
                    weight: 4,
                    label: None,
                    manual: false,
                });
            }
        }
        for sid in &art.sessions {
            push(GraphEdge {
                from: format!("session:{sid}"),
                to: art_uri.clone(),
                kind: RelationKind::Produced,
                main: true,
                weight: 5,
                label: None,
                manual: false,
            });
        }
    }

    // 6. Workstream -> Session & Main Objects (`BelongsTo`)
    for ws in workstreams {
        let ws_uri = format!("workstream:{}", ws.id);
        for sid in &ws.sessions {
            push(GraphEdge {
                from: format!("session:{sid}"),
                to: ws_uri.clone(),
                kind: RelationKind::BelongsTo,
                main: false,
                weight: 3,
                label: None,
                manual: false,
            });
        }
        for oid in &ws.objects {
            push(GraphEdge {
                from: format!("object:{oid}"),
                to: ws_uri.clone(),
                kind: RelationKind::BelongsTo,
                main: false,
                weight: 3,
                label: None,
                manual: false,
            });
        }
    }

    // 7. Persisted manual bidirectional links (`node_edges`)
    let mut known_uris: HashSet<String> = HashSet::new();
    for s in sessions {
        known_uris.insert(format!("session:{}", s.id));
    }
    for oid in details.keys() {
        known_uris.insert(format!("object:{oid}"));
    }
    for wt in worktrees {
        known_uris.insert(format!("worktree:{}", wt.id));
    }
    for art in artifacts {
        known_uris.insert(format!("artifact:{}", art.id));
    }
    for ws in workstreams {
        known_uris.insert(format!("workstream:{}", ws.id));
    }
    for me in manual_edges {
        if known_uris.contains(&me.a_uri) && known_uris.contains(&me.b_uri) {
            push(GraphEdge {
                from: me.a_uri.clone(),
                to: me.b_uri.clone(),
                kind: RelationKind::Linked,
                main: true,
                weight: 7,
                label: me.note.clone(),
                manual: true,
            });
        }
    }

    edges
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::watch::{WatchEvalOutcome, WatchPredicate};

    async fn test_engine() -> (tempfile::TempDir, Engine) {
        let dir = tempfile::tempdir().unwrap();
        let cfg = Config {
            roots: Vec::new(),
            state_dir: dir.path().to_path_buf(),
            omp: PathBuf::from("omp"),
            agy: PathBuf::from("agy"),
            gemini: PathBuf::from("gemini"),
            claude: PathBuf::from("claude"),
            claude_acp: PathBuf::from("claude-agent-acp"),
            lsof: PathBuf::from("lsof"),
            gh: PathBuf::from("gh"),
            git: PathBuf::from("git"),
            trueflow: PathBuf::from("trueflow"),
            open: PathBuf::from("open"),
            editor: PathBuf::from("code"),
            keymap: KeymapConfig::from_preset(crate::keymap::KeymapPreset::default()),
            transforms: TransformConfig::default(),
            network: false,
            history: Duration::from_secs(7 * 86_400),
            model: None,
            suggest_model: None,
            reviews: review_queue::Settings {
                scan: false,
                readers: None,
                auto: false,
            },
            home: dir.path().to_path_buf(),
        };
        let engine = Engine::open(cfg).await.unwrap();
        (dir, engine)
    }

    /// The GitHub fetch among those due at `at`.
    fn github_fetch(engine: &mut Engine, at: Instant) -> Option<GitHubRequest> {
        engine
            .due(at, true)
            .into_iter()
            .find_map(|fetch| match fetch {
                Fetch::GitHub(request) => Some(request),
                Fetch::Liveness(_) | Fetch::Worktrees(_) => None,
            })
    }

    #[tokio::test]
    async fn a_lookup_github_cuts_short_is_sent_again_smaller_after_a_pause() {
        let (dir, mut engine) = test_engine().await;
        // Discovery lists twelve pull requests; a lookup of more than eight
        // items runs out of time at GitHub's gateway.
        let listed: Vec<String> = (1..=12)
            .map(|n| {
                format!(
                    r#"{{"number": {n}, "updatedAt": "2026-06-01T00:00:00Z", "repository": {{"nameWithOwner": "acme/widgets"}}}}"#
                )
            })
            .collect();
        let discovery = dir.path().join("discovery.json");
        std::fs::write(
            &discovery,
            format!(
                r#"{{"data": {{"authored": {{"nodes": [{}]}}, "reviewRequested": {{"nodes": []}}}}}}"#,
                listed.join(",")
            ),
        )
        .unwrap();
        stand_in_gh(
            dir.path(),
            &mut engine,
            &format!(
                "#!/bin/sh\ncase \"$*\" in\n*'search('*) exec cat '{}' ;;\nesac\n\
                 n=$(printf '%s' \"$*\" | grep -o issueOrPullRequest | wc -l | tr -d ' ')\n\
                 [ \"$n\" -le 8 ] || {{ echo 'HTTP 504: Gateway Timeout' >&2; exit 1; }}\n\
                 echo '{{\"data\": {{}}}}'\n",
                discovery.display()
            ),
        );
        let tools = engine.tools();
        read_locally(&mut engine).await;

        let start = Instant::now();
        let request = github_fetch(&mut engine, start).unwrap();
        assert!(request.discover && request.lookups.is_empty());
        let found = fetch::run(&tools, Fetch::GitHub(request)).await;
        engine.fetched(found).await.unwrap();

        let request = github_fetch(&mut engine, start).unwrap();
        assert!(!request.discover);
        assert_eq!((request.lookups.len(), request.batch), (12, 16));
        let found = fetch::run(&tools, Fetch::GitHub(request)).await;
        engine.fetched(found).await.unwrap();
        assert_eq!(engine.github_health.lookups.failures, 1);
        assert!(github_fetch(&mut engine, start + Duration::from_secs(1)).is_none());
        // The page is told lookups fail, with what GitHub said and when the
        // next try is.
        let failing = engine.rederive().graph.health.github.clone().unwrap();
        assert_eq!(failing.failures, 1);
        assert!(failing.error.contains("504"), "{}", failing.error);
        assert!(failing.retry_at.is_some_and(|at| at > failing.since));

        // Half of what failed goes at a time, once the pause is over.
        let request = github_fetch(&mut engine, start + Duration::from_secs(30)).unwrap();
        assert_eq!((request.lookups.len(), request.batch), (12, 6));
        let found = fetch::run(&tools, Fetch::GitHub(request)).await;
        engine.fetched(found).await.unwrap();
        assert_eq!(engine.github_health.lookups.failures, 0);
        assert!(engine.github_health.batch > 6);
        assert_eq!(engine.rederive().graph.health, Health::default());

        for number in 1..=12 {
            let key = ObjectKey::GitHub {
                repo: "acme/widgets".into(),
                number,
            };
            assert!(engine.resolutions.contains_key(&key), "#{number}");
        }

        assert!(github_fetch(&mut engine, start + Duration::from_secs(30)).is_none());
    }

    /// A liveness reading that holds the leases of `held`, covering `ids`.
    fn leases(ids: &[&str], held: &[&str]) -> LivenessReading {
        LivenessReading {
            covered: ids.iter().map(|id| (*id).to_owned()).collect(),
            leases: Ok(held.iter().map(|id| (*id).to_owned()).collect()),
            claude: None,
            antigravity: None,
            transcripts: HashMap::new(),
        }
    }

    /// Applies a first liveness and worktree reading, which lookups wait on.
    async fn read_locally(engine: &mut Engine) {
        let liveness = Fetched::Liveness(leases(&[], &[]));
        engine.fetched(liveness).await.unwrap();
        let worktrees = Fetched::Worktrees(worktree::Reading::default());
        engine.fetched(worktrees).await.unwrap();
    }

    /// Points `engine` at a stand-in `gh` that runs `script`.
    fn stand_in_gh(dir: &Path, engine: &mut Engine, script: &str) {
        use std::os::unix::fs::PermissionsExt;

        let gh = dir.join("gh");
        std::fs::write(&gh, script).unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
        engine.cfg.network = true;
        engine.tools = Arc::new(Tools {
            omp: engine.cfg.omp.clone(),
            claude: engine.cfg.claude.clone(),
            lsof: engine.cfg.lsof.clone(),
            git: engine.cfg.git.clone(),
            gh,
        });
    }

    /// Gives `engine` an omp root holding one session, `s1`, in `proj`,
    /// whose user names pull request acme/widgets#5.
    fn one_session(dir: &Path, engine: &mut Engine) -> PathBuf {
        session_in(dir, engine, "s1", "proj")
    }

    /// Adds session `id`, in directory `folder` of `dir`, to the omp root
    /// of `engine`, and returns that directory. Its user names pull request
    /// acme/widgets#5.
    fn session_in(dir: &Path, engine: &mut Engine, id: &str, folder: &str) -> PathBuf {
        let agent = dir.join("agent");
        let sessions = agent.join("sessions/-proj");
        let cwd = dir.join(folder);
        std::fs::create_dir_all(&sessions).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let lines = [
            r#"{"type": "title", "v": 1, "title": "Five", "source": "auto", "pad": "    "}"#.to_owned(),
            format!(
                r#"{{"type": "session", "version": 3, "id": "{id}", "timestamp": "2026-01-01T00:00:00.000Z", "cwd": "{}"}}"#,
                cwd.display()
            ),
            r#"{"type": "message", "id": "u1", "timestamp": "2026-01-01T00:01:00.000Z", "message": {"role": "user", "content": "see https://github.com/acme/widgets/pull/5"}}"#.to_owned(),
        ];
        std::fs::write(
            sessions.join(format!("2026-01-01T00-00-00-000Z_{id}.jsonl")),
            lines.join("\n") + "\n",
        )
        .unwrap();
        engine.cfg.roots = vec![Root::of_agent_dir("omp".into(), &agent, true)];

        cwd
    }

    /// The fetch of `kind` among `fetches`.
    fn fetch_of(fetches: Vec<Fetch>, kind: FetchKind) -> Option<Fetch> {
        fetches.into_iter().find(|fetch| fetch.kind() == kind)
    }

    #[tokio::test]
    async fn an_open_sessions_worktree_is_sampled_again_soon_and_a_closed_ones_is_not() {
        let (dir, mut engine) = test_engine().await;
        let open = session_in(dir.path(), &mut engine, "s1", "open");
        let closed = session_in(dir.path(), &mut engine, "s2", "closed");
        engine.refresh().await.unwrap();
        let reading = leases(&["s1", "s2"], &["s1"]);
        engine.fetched(Fetched::Liveness(reading)).await.unwrap();
        engine.refresh().await.unwrap();
        let (open, closed) = (open.to_str().unwrap(), closed.to_str().unwrap());
        let identity = |root: &str| worktree::Identity {
            root: Some(root.to_owned()),
            repository: Some("acme/widgets".into()),
        };
        let probed = worktree::Reading {
            identities: vec![
                (open.to_owned(), identity(open)),
                (closed.to_owned(), identity(closed)),
            ],
            samples: vec![(open.to_owned(), worktree::Sample::default())],
            siblings: vec![(open.to_owned(), Vec::new())],
            ..Default::default()
        };
        engine.fetched(Fetched::Worktrees(probed)).await.unwrap();
        assert!(fetch_of(engine.due(Instant::now(), false), FetchKind::Worktrees).is_none());

        let later = Instant::now() + Duration::from_secs(30);

        let Some(Fetch::Worktrees(request)) =
            fetch_of(engine.due(later, false), FetchKind::Worktrees)
        else {
            panic!("the open session's worktree is not sampled again");
        };

        assert_eq!(request.sample, [open.to_owned()]);
        assert!(request.identify.is_empty() && request.list.is_empty());
    }

    #[tokio::test]
    async fn a_session_the_latest_reading_does_not_cover_is_asked_about_at_once() {
        let (dir, mut engine) = test_engine().await;
        one_session(dir.path(), &mut engine);
        engine.refresh().await.unwrap();
        engine
            .fetched(Fetched::Liveness(leases(&[], &[])))
            .await
            .unwrap();

        let Some(Fetch::Liveness(request)) =
            fetch_of(engine.due(Instant::now(), false), FetchKind::Liveness)
        else {
            panic!("a session no reading covers is not asked about");
        };

        assert_eq!(request.leased, ["s1"]);

        engine
            .fetched(Fetched::Liveness(leases(&["s1"], &[])))
            .await
            .unwrap();
        assert!(fetch_of(engine.due(Instant::now(), false), FetchKind::Liveness).is_none());
    }

    #[tokio::test]
    async fn a_github_fetch_that_stopped_runs_again_after_a_pause() {
        let (dir, mut engine) = test_engine().await;
        stand_in_gh(
            dir.path(),
            &mut engine,
            "#!/bin/sh\necho '{\"data\": {\"authored\": {\"nodes\": [{\"number\": 7, \
             \"updatedAt\": \"2026-06-01T00:00:00Z\", \"repository\": {\"nameWithOwner\": \
             \"acme/widgets\"}}]}}}'\n",
        );
        read_locally(&mut engine).await;
        let start = Instant::now();
        let request = github_fetch(&mut engine, start).unwrap();
        let found = fetch::run(&engine.tools(), Fetch::GitHub(request)).await;
        engine.fetched(found).await.unwrap();
        let request = github_fetch(&mut engine, start).unwrap();
        assert_eq!(request.lookups.len(), 1);

        // Its task stopped before it reported back.
        let stopped = engine.fetched(Fetched::Stopped(FetchKind::GitHub));
        assert_eq!(stopped.await.unwrap(), Republish::Nothing);
        assert!(github_fetch(&mut engine, Instant::now()).is_none());
        let later = Instant::now() + Duration::from_secs(5);
        assert_eq!(github_fetch(&mut engine, later).unwrap().lookups.len(), 1);
    }

    #[tokio::test]
    async fn a_lookup_pass_stops_at_the_first_failed_request_and_keeps_the_earlier_ones() {
        let (dir, mut engine) = test_engine().await;
        let listed: Vec<String> = (1..=12)
            .map(|n| {
                format!(
                    r#"{{"number": {n}, "updatedAt": "2026-06-01T00:00:00Z", "repository": {{"nameWithOwner": "acme/widgets"}}}}"#
                )
            })
            .collect();
        let discovery = dir.path().join("discovery.json");
        std::fs::write(
            &discovery,
            format!(
                r#"{{"data": {{"authored": {{"nodes": [{}]}}, "reviewRequested": {{"nodes": []}}}}}}"#,
                listed.join(",")
            ),
        )
        .unwrap();
        let calls = dir.path().join("calls");
        // The second lookup request meets a gateway error.
        stand_in_gh(
            dir.path(),
            &mut engine,
            &format!(
                "#!/bin/sh\ncase \"$*\" in\n*'search('*) exec cat '{}' ;;\nesac\n\
                 echo call >>'{calls}'\n\
                 [ \"$(wc -l <'{calls}' | tr -d ' ')\" != 2 ] || \
                 {{ echo 'HTTP 502: Bad Gateway' >&2; exit 1; }}\n\
                 echo '{{\"data\": {{}}}}'\n",
                discovery.display(),
                calls = calls.display()
            ),
        );
        read_locally(&mut engine).await;
        let start = Instant::now();
        let request = github_fetch(&mut engine, start).unwrap();
        let found = fetch::run(&engine.tools(), Fetch::GitHub(request)).await;
        engine.fetched(found).await.unwrap();

        engine.github_health.batch = 4;
        let request = github_fetch(&mut engine, start).unwrap();
        assert_eq!(request.lookups.len(), 12);
        let found = fetch::run(&engine.tools(), Fetch::GitHub(request)).await;
        engine.fetched(found).await.unwrap();

        let calls = std::fs::read_to_string(&calls).unwrap();
        assert_eq!(calls.lines().count(), 2);
        assert_eq!(engine.resolutions.len(), 4);
        let health = &engine.github_health;
        assert_eq!((health.lookups.failures, health.batch), (1, 2));
    }

    #[tokio::test]
    async fn a_liveness_reading_asks_for_a_gather_only_when_a_session_opened() {
        let (dir, mut engine) = test_engine().await;
        one_session(dir.path(), &mut engine);
        engine.refresh().await.unwrap();

        let opened = engine.fetched(Fetched::Liveness(leases(&["s1"], &["s1"])));
        assert_eq!(opened.await.unwrap(), Republish::Gather);
        engine.refresh().await.unwrap();
        let same = engine.fetched(Fetched::Liveness(leases(&["s1"], &["s1"])));
        assert_eq!(same.await.unwrap(), Republish::Nothing);
        let closed = engine.fetched(Fetched::Liveness(leases(&["s1"], &[])));
        assert_eq!(closed.await.unwrap(), Republish::Derive);
        assert!(engine.rederive().graph.sessions.is_empty());
    }

    #[tokio::test]
    async fn the_history_asks_for_its_lookups_once() {
        let (dir, mut engine) = test_engine().await;
        let proj = one_session(dir.path(), &mut engine);
        stand_in_gh(
            dir.path(),
            &mut engine,
            "#!/bin/sh\ncase \"$*\" in\n*'search('*) echo '{\"data\": {}}' ;;\n\
             *) echo '{\"data\": {}}' ;;\nesac\n",
        );
        read_locally(&mut engine).await;
        // `s1` is not open; its directory is known to be outside a
        // repository, so the history scans it.
        let identified = worktree::Reading {
            identities: vec![(proj.to_str().unwrap().to_owned(), Default::default())],
            ..Default::default()
        };
        engine
            .fetched(Fetched::Worktrees(identified))
            .await
            .unwrap();
        let history = engine.history().await.unwrap();
        assert_eq!(history.graph.sessions.len(), 1);

        let key = ObjectKey::GitHub {
            repo: "acme/widgets".into(),
            number: 5,
        };
        let start = Instant::now();
        let request = github_fetch(&mut engine, start).unwrap();
        assert_eq!(request.lookups, [Lookup::Object(key.clone())]);
        let found = fetch::run(&engine.tools(), Fetch::GitHub(request)).await;
        engine.fetched(found).await.unwrap();

        // Long after the answer aged, nothing asks for it again until the
        // history is built again.
        engine.resolutions.get_mut(&key).unwrap().0 -= UNRESOLVED_TTL;
        assert!(github_fetch(&mut engine, start).is_none());
        engine.history().await.unwrap();
        let request = github_fetch(&mut engine, start).unwrap();
        assert_eq!(request.lookups, [Lookup::Object(key)]);
    }

    #[tokio::test]
    async fn a_discovered_pull_request_is_looked_up_again_once_its_answer_ages() {
        let (dir, mut engine) = test_engine().await;
        let pull_request = r#"{"__typename": "PullRequest", "number": 7, "title": "Seven", "prState": "OPEN", "isDraft": false, "url": "https://github.com/acme/widgets/pull/7", "updatedAt": "2026-06-01T00:00:00Z"}"#;
        stand_in_gh(
            dir.path(),
            &mut engine,
            &format!(
                "#!/bin/sh\ncase \"$*\" in\n*'search('*) cat <<'EOF'\n\
                 {{\"data\": {{\"authored\": {{\"nodes\": [{{\"number\": 7, \"updatedAt\": \"2026-06-01T00:00:00Z\", \"repository\": {{\"nameWithOwner\": \"acme/widgets\"}}}}]}}, \"reviewRequested\": {{\"nodes\": []}}}}}}\n\
                 EOF\n;;\n*) cat <<'EOF'\n{{\"data\": {{\"r0\": {{\"t7\": {pull_request}}}}}}}\nEOF\n;;\nesac\n"
            ),
        );
        read_locally(&mut engine).await;
        let key = ObjectKey::GitHub {
            repo: "acme/widgets".into(),
            number: 7,
        };

        // Discovered, then looked up because it was not held.
        let start = Instant::now();

        for _ in 0..2 {
            let request = github_fetch(&mut engine, start).unwrap();
            let found = fetch::run(&engine.tools(), Fetch::GitHub(request)).await;
            engine.fetched(found).await.unwrap();
        }

        assert!(matches!(
            engine.resolutions.get(&key),
            Some((_, Resolution::Resolved(_)))
        ));
        assert!(github_fetch(&mut engine, start).is_none());

        // Its `updatedAt` has not moved, but its checks may have.
        engine.resolutions.get_mut(&key).unwrap().0 -= OPEN_TTL;
        let request = github_fetch(&mut engine, start).unwrap();
        assert!(!request.discover);
        assert_eq!(request.lookups, [Lookup::Object(key)]);
    }

    fn empty_snapshot() -> Snapshot {
        Snapshot {
            graph: Graph {
                version: 1,
                generated_at: 1,
                lease_error: None,
                health: Default::default(),
                alerts: Vec::new(),
                stalls: Vec::new(),
                history_count: 0,
                history_digest: String::new(),
                history_days: 7,
                projects: Vec::new(),
                initiatives: Vec::new(),
                workstreams: Vec::new(),
                overlaps: Vec::new(),
                overlap_mutes: Vec::new(),
                pending_permissions: Vec::new(),
                inbox: Vec::new(),
                worktrees: Vec::new(),
                artifacts: Vec::new(),
                watches: Vec::new(),
                watch_events: Vec::new(),
                review_queue: Vec::new(),
                review_seq: 0,
                sessions: Vec::new(),
                objects: Vec::new(),
                edges: Vec::new(),
            },
            details: BTreeMap::new(),
            sightings: BTreeMap::new(),
            worktrees: BTreeMap::new(),
            artifacts: BTreeMap::new(),
            transcripts: BTreeMap::new(),
            written: BTreeMap::new(),
            reviews: Arc::default(),
            graph_json: OnceLock::new(),
        }
    }

    fn sample_trigger(label: &str) -> EventTrigger {
        EventTrigger {
            on: vec![WatchEventKind::PrStateChanged],
            subject_uri: Some(format!("object:{label}")),
            subject_label: Some(label.into()),
            predicate: Some(WatchPredicate::CiFailed),
            condition: "CI fails".into(),
            prompt_template: "fix CI".into(),
            compiled_by_model: true,
        }
    }

    #[tokio::test]
    async fn due_watch_evaluations_bounds_in_flight_without_stranding_overflow() {
        let (_dir, mut engine) = test_engine().await;
        let snap = empty_snapshot();

        for i in 0..6 {
            let w = engine
                .create_watch(
                    None,
                    "s1".into(),
                    format!("watch #{i}"),
                    sample_trigger(&format!("obj-{i}")),
                    WatchRepeat::Once,
                    Some("stale-baseline".into()),
                    false,
                )
                .await
                .unwrap();
            assert_eq!(w.status, WatchStatus::Active);
        }

        // First batch respects concurrency cap of 4 without stranding watches 5..6.
        let batch1 = engine.due_watch_evaluations(&snap, 4);
        assert_eq!(batch1.len(), 4);
        assert!(engine.due_watch_evaluations(&snap, 4).is_empty());

        // Completing 2 frees 2 slots so the remaining 2 watches are returned.
        for due in batch1.iter().take(2) {
            let recorded = engine
                .complete_watch_eval(WatchEvalFinished {
                    watch_id: due.watch.id.clone(),
                    fingerprint: due.fingerprint.clone(),
                    result: WatchEvalResult::Evaluated {
                        outcome: WatchEvalOutcome {
                            triggered: false,
                            reason: "not yet".into(),
                            prompt: String::new(),
                        },
                        delivery: None,
                    },
                })
                .await
                .unwrap();
            assert!(recorded);
        }

        let batch2 = engine.due_watch_evaluations(&snap, 4);
        assert_eq!(batch2.len(), 2);
        let ids1: HashSet<_> = batch1.iter().map(|d| d.watch.id.as_str()).collect();
        let ids2: HashSet<_> = batch2.iter().map(|d| d.watch.id.as_str()).collect();
        assert!(ids1.is_disjoint(&ids2));
        assert_eq!(ids1.len() + ids2.len(), 6);
    }

    #[tokio::test]
    async fn aborted_and_undelivered_watch_evals_preserve_once_watch_and_clear_in_flight() {
        let (_dir, mut engine) = test_engine().await;
        let snap = empty_snapshot();

        let created = engine
            .create_watch(
                None,
                "s1".into(),
                "when CI fails, fix it".into(),
                sample_trigger("obj-1"),
                WatchRepeat::Once,
                Some("stale-baseline".into()),
                false,
            )
            .await
            .unwrap();

        // 1. Aborted/panicked eval clears in-flight without marking evaluated.
        let due = engine.due_watch_evaluations(&snap, 4);
        assert_eq!(due.len(), 1);
        let changed = engine
            .complete_watch_eval(WatchEvalFinished {
                watch_id: created.id.clone(),
                fingerprint: due[0].fingerprint.clone(),
                result: WatchEvalResult::Aborted,
            })
            .await
            .unwrap();
        assert!(!changed);
        assert_eq!(engine.watches[&created.id].status, WatchStatus::Active);
        assert_eq!(
            engine.watches[&created.id]
                .last_evaluated_fingerprint
                .as_deref(),
            Some("stale-baseline")
        );

        // 2. `(triggered: true, delivery: None)` (e.g. paused then resumed mid-flight)
        // must NOT disarm a `Once` watch or record a spurious fired event.
        let due = engine.due_watch_evaluations(&snap, 4);
        assert_eq!(due.len(), 1);
        let changed = engine
            .complete_watch_eval(WatchEvalFinished {
                watch_id: created.id.clone(),
                fingerprint: due[0].fingerprint.clone(),
                result: WatchEvalResult::Evaluated {
                    outcome: WatchEvalOutcome {
                        triggered: true,
                        reason: "CI failed".into(),
                        prompt: "fix CI".into(),
                    },
                    delivery: None,
                },
            })
            .await
            .unwrap();
        assert!(!changed);
        assert_eq!(engine.watches[&created.id].status, WatchStatus::Active);
        assert_eq!(engine.watches[&created.id].fire_count, 0);
        assert!(engine.watch_events.is_empty());

        // 3. Failed delivery keeps `Once` watch armed.
        let due = engine.due_watch_evaluations(&snap, 4);
        assert_eq!(due.len(), 1);
        let changed = engine
            .complete_watch_eval(WatchEvalFinished {
                watch_id: created.id.clone(),
                fingerprint: due[0].fingerprint.clone(),
                result: WatchEvalResult::Evaluated {
                    outcome: WatchEvalOutcome {
                        triggered: true,
                        reason: "CI failed".into(),
                        prompt: "fix CI".into(),
                    },
                    delivery: Some(Err("bridge offline".into())),
                },
            })
            .await
            .unwrap();
        assert!(changed);
        assert_eq!(engine.watches[&created.id].status, WatchStatus::Active);
        assert_eq!(engine.watches[&created.id].fire_count, 1);

        // 4. Successful delivery disarms `Once` watch to `Triggered`.
        let changed = engine
            .complete_watch_eval(WatchEvalFinished {
                watch_id: created.id.clone(),
                fingerprint: "next-fp".into(),
                result: WatchEvalResult::Evaluated {
                    outcome: WatchEvalOutcome {
                        triggered: true,
                        reason: "CI failed".into(),
                        prompt: "fix CI".into(),
                    },
                    delivery: Some(Ok("s1".into())),
                },
            })
            .await
            .unwrap();
        assert!(changed);
        assert_eq!(engine.watches[&created.id].status, WatchStatus::Triggered);
        assert_eq!(engine.watches[&created.id].fire_count, 2);
    }

    fn live_view(id: &str, title: &str) -> SessionView {
        SessionView {
            id: id.to_owned(),
            harness: HarnessKind::Omp,
            root: "/tmp/sessions".into(),
            control_mode: ControlMode::BridgeAttached,
            resume_command: None,
            cwd: "/work/repo".into(),
            folder: "~/work/repo".into(),
            repository: Some("acme/widgets".into()),
            branch: Some("feat/x".into()),
            worktree: None,
            title: title.to_owned(),
            title_origin: TitleOrigin::Prompt,
            topic: None,
            short_summary: None,
            summary: None,
            initiative: None,
            workstream_id: None,
            unread: false,
            liveness: Liveness::Live,
            activity: Activity::Working,
            waiting: None,
            failure: None,
            reason: None,
            state_digest: String::new(),
            state_since: 0,
            tty: None,
            subagents: 0,
            created: None,
            modified: 1,
            unsupported: false,
            superseded_by: None,
            objects: Vec::new(),
            related: Vec::new(),
            spend: None,
        }
    }

    #[test]
    fn inbox_lists_a_worktree_overlap_once_by_its_current_sessions() {
        let mut old_b = live_view("s0", "Bravo");
        old_b.superseded_by = Some("s2".into());
        let views = vec![
            live_view("s1", "Charlie"),
            live_view("s2", "Bravo"),
            live_view("s3", "Alpha"),
            old_b,
        ];
        let sessions = |ids: &[&str]| -> OverlapSessions {
            ids.iter()
                .map(|&id| id.to_owned())
                .collect::<Vec<_>>()
                .try_into()
                .unwrap()
        };
        let overlap = |id: &str, files: &[(&str, &[&str])]| {
            let files: Vec<relate::CollidingFile> = files
                .iter()
                .map(|&(path, editors)| relate::CollidingFile {
                    path: path.into(),
                    sessions: sessions(editors),
                })
                .collect();
            let mut members: Vec<&str> = files
                .iter()
                .flat_map(|file| file.sessions.iter().map(String::as_str))
                .collect();
            members.sort_unstable();
            members.dedup();

            Overlap {
                id: id.into(),
                sessions: sessions(&members),
                severity: OverlapSeverity::High,
                details: vec![OverlapDetail::SameWorktree {
                    worktree: "/work/repo".into(),
                    files: files.try_into().unwrap(),
                }],
            }
        };
        let pair = overlap("wt1", &[("src/lib.rs", &["s1", "s2"])]);
        // `s0` was consolidated into `s2`: what it edited no longer collides.
        let group = overlap(
            "wt1",
            &[
                ("src/lib.rs", &["s0", "s1"]),
                ("src/main.rs", &["s2", "s3"]),
                ("src/wal.rs", &["s1", "s2", "s3"]),
            ],
        );
        let apart = overlap(
            "wt2",
            &[
                ("src/lib.rs", &["s0", "s1"]),
                ("src/main.rs", &["s0", "s2"]),
            ],
        );
        let rows = |overlaps: &[Overlap], triage: &BTreeMap<String, TriageRecord>| {
            build_inbox(&views, &BTreeMap::new(), overlaps, &[], &[], &[], triage)
        };

        let listed = rows(&[group.clone(), apart], &BTreeMap::new());
        let said: Vec<(&str, Option<&str>, &str)> = listed
            .iter()
            .map(|item| {
                (
                    item.title.as_str(),
                    item.detail.as_deref(),
                    item.target_uri.as_str(),
                )
            })
            .collect();
        assert_eq!(
            said,
            [(
                "Alpha ↔ Bravo ↔ Charlie",
                Some("3 sessions edited 2 uncommitted files: src/main.rs, src/wal.rs"),
                "overlap:wt1",
            )]
        );

        // Dismissed, it stays away until its sessions change.
        let dismissed = |item: &InboxItemView| {
            BTreeMap::from([(
                item.key.clone(),
                TriageRecord {
                    item_key: item.key.clone(),
                    disposition: TriageDisposition::Seen,
                    state_digest: item.state_digest.clone(),
                    updated_at: 0,
                },
            )])
        };
        let seen = rows(std::slice::from_ref(&pair), &BTreeMap::new());
        assert_eq!(
            seen[0].detail.as_deref(),
            Some("both edited src/lib.rs (uncommitted)")
        );
        assert_eq!(rows(std::slice::from_ref(&pair), &dismissed(&seen[0])), []);
        let again = rows(std::slice::from_ref(&group), &dismissed(&seen[0]));
        assert_eq!(again.len(), 1);
    }

    #[test]
    fn inbox_puts_what_blocks_a_session_and_work_to_read_before_overlaps() {
        let at = |id: &str, title: &str, activity: Activity, modified: u64| SessionView {
            activity,
            modified,
            state_since: modified,
            unread: activity == Activity::Idle,
            ..live_view(id, title)
        };
        let views = vec![
            at("s1", "Asking", Activity::Working, 2),
            at("s2", "Waiting", Activity::WaitingOnUser, 1),
            at("s3", "Older reply", Activity::Idle, 3),
            at("s4", "Newer reply", Activity::Idle, 4),
            at("s5", "Delta", Activity::Working, 9),
            at("s6", "Echo", Activity::Working, 9),
        ];
        let permission = acp::PermissionView {
            request_id: "r1".into(),
            session: "s1".into(),
            tool_call_id: None,
            title: "Run the tests?".into(),
            options: Vec::new(),
        };
        let sessions: OverlapSessions = vec!["s5".to_owned(), "s6".to_owned()].try_into().unwrap();
        let overlap = Overlap {
            id: "wt1".into(),
            sessions: sessions.clone(),
            severity: OverlapSeverity::High,
            details: vec![OverlapDetail::SameWorktree {
                worktree: "/work/repo".into(),
                files: vec![relate::CollidingFile {
                    path: "src/lib.rs".into(),
                    sessions,
                }]
                .try_into()
                .unwrap(),
            }],
        };
        let inbox = build_inbox(
            &views,
            &BTreeMap::new(),
            &[overlap],
            &[permission],
            &[],
            &[],
            &BTreeMap::new(),
        );
        let rows: Vec<(InboxKind, &str)> = inbox
            .iter()
            .map(|item| (item.kind, item.title.as_str()))
            .collect();
        assert_eq!(
            rows,
            [
                (InboxKind::Permission, "Run the tests?"),
                (InboxKind::AgentWaiting, "Waiting"),
                (InboxKind::TurnUnread, "Newer reply"),
                (InboxKind::TurnUnread, "Older reply"),
                (InboxKind::CriticalOverlap, "Delta ↔ Echo"),
            ]
        );
    }
}

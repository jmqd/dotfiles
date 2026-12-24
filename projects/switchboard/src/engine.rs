//! Builds the graph: finds sessions, scans them, looks up the objects they
//! touch, and relates the sessions to each other. The model-backed parts
//! (summaries, initiatives, Slack inference) live in `think.rs`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::acp::{self, AcpHub};
use crate::actions::{self, CacheTarget};
use crate::artifact::{self, ArtifactView};
use crate::bridge::Bridge;
use crate::diagram::ProjectDiagram;
use crate::discover::{self, Root, SessionFile, SessionHead};
use crate::github::{self, CiState, RecordKind, Resolution, ReviewDecision, State};
use crate::harness::{self, ControlMode, HarnessKind, RootIndex};
use crate::keymap::KeymapConfig;
use crate::object::{EdgeKind, KindHint, ObjectAnchor, ObjectKey, hex, label};
use crate::plan::{QuestMapView, Shelf};
use crate::relate::{self, OverlapDetail, OverlapSeverity, Reason, SessionInput};
use crate::review::{self, Writer};
use crate::review_queue::{self, ReviewQueue};
use crate::store::{
    self, CacheKey, DurableWorkstream, EntityOverride, NodeEdgeRecord, OrchestratorSessionRecord,
    PinnedEdge, ProjectDashboardOverride, ProjectRecord, ReplyMeta, Store, StoredResolution,
    SuggestionBucket, SuggestionKind, SuggestionRecord, SuggestionStatus, TriageDisposition,
    TriageRecord, WorkstreamStatus,
};
use crate::think::{
    Ask, Inference, Linked, ModelSlot, Narration, PasteFacts, ProjectContext, ProjectMeta,
    build_project_view, often_named, pr_is_ready_to_ship,
};
use crate::transcript::{Context, Facts, Header, LastEvent, Sighting, Tail, clip};
use crate::transform::TransformConfig;
use crate::watch::{
    self, DueWatchEval, EventTrigger, Watch, WatchEvalFinished, WatchEvalResult, WatchEvent,
    WatchEventKind, WatchRepeat, WatchStatus,
};
use crate::worktree::{self, Worktree, WorktreeNodeView, WorktreeView};

pub struct Config {
    pub roots: Vec<Root>,
    pub state_dir: PathBuf,
    /// Plans kept outside every repository.
    pub plans_dir: PathBuf,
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
    /// Model asked for summaries, object selection and Slack inference; none
    /// disables all models.
    pub model: Option<String>,
    /// Model asked to compile sessions and PRs into projects and write project
    /// dashboards; none asks `model`. Not asked when `model` is none.
    pub project_model: Option<String>,
    /// Model asked what might be typed into a box, where someone waits on
    /// the answer; none asks `model`. Not asked when `model` is none.
    pub suggest_model: Option<String>,
    /// Harness running the dedicated Switchboard orchestrator session.
    pub orchestrator_harness: HarnessKind,
    /// Optional model override for the dedicated orchestrator session; none
    /// lets the harness pick its default model.
    pub orchestrator_model: Option<String>,
    /// Optional working directory override for the orchestrator session; none
    /// uses `<state_dir>/orchestrator`.
    pub orchestrator_cwd: Option<PathBuf>,
    /// How leverage readings of a session's work are made.
    pub reviews: review_queue::Settings,
    /// The user's home directory, shown as `~` in folder names.
    pub home: PathBuf,
}

/// Seconds before a looked-up object is looked up again.
const OPEN_TTL: i64 = 10 * 60;
const SETTLED_TTL: i64 = 24 * 60 * 60;
const UNRESOLVED_TTL: i64 = 30 * 60;
/// Pause after a lookup request fails outright.
const RESOLVE_BACKOFF: Duration = Duration::from_secs(120);
/// Lookup requests per refresh, so one refresh stays short.
const RESOLVE_BATCHES: usize = 3;
/// How long a branch's pull request lookup is trusted.
const BRANCH_PR_TTL: Duration = Duration::from_secs(600);
/// How often GitHub is polled for open PRs authored by or awaiting review from the user.
const PR_DISCOVERY_TTL: Duration = Duration::from_secs(180);
/// Seconds between two marks of one stored row as used. Cleaning counts in
/// days, so a row is not written on every build.
const MARK_EVERY: i64 = 24 * 60 * 60;
/// How often stored rows that nothing needs are removed, and how long past
/// the history window an unused row is kept.
const PRUNE_EVERY: Duration = Duration::from_secs(24 * 60 * 60);
const RETENTION: Duration = Duration::from_secs(30 * 24 * 60 * 60);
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Activity {
    WaitingOnUser,
    Working,
    Idle,
    Unknown,
    Interrupted,
    Closed,
}

fn activity(liveness: Liveness, tail: &Tail) -> Activity {
    let mid_turn = !tail.pending_tools.is_empty()
        || matches!(tail.last, LastEvent::User | LastEvent::ToolResult);

    match liveness {
        Liveness::Live => {
            if !tail.approvals.is_empty() || tail.pending_tools.values().any(|tool| tool == "ask") {
                Activity::WaitingOnUser
            } else if mid_turn {
                Activity::Working
            } else {
                match &tail.last {
                    // An aborted turn hands control back to the user.
                    LastEvent::Assistant { stop_reason }
                        if stop_reason == "stop" || stop_reason == "aborted" =>
                    {
                        Activity::Idle
                    }
                    _ => Activity::Unknown,
                }
            }
        }
        Liveness::NotLive => match tail.exit.as_deref() {
            Some("normal") => Activity::Closed,
            Some(_) => Activity::Interrupted,
            None if mid_turn => Activity::Interrupted,
            None => Activity::Closed,
        },
        Liveness::Unknown => Activity::Unknown,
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
    /// Explicitly curated by the user or orchestrator.
    Override,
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
    /// Explicitly curated by the user or orchestrator.
    Override,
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
    /// Compiled or durable project id this session belongs to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    /// Compiled or durable project name this session belongs to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// Workstream id this session belongs to, when grouped or explicitly assigned.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workstream_id: Option<String>,
    /// True when the session's latest finished or waiting state has not been marked seen.
    #[serde(default)]
    pub unread: bool,
    pub liveness: Liveness,
    pub activity: Activity,
    /// Last assistant stop reason when the turn did not end normally (e.g.
    /// `"aborted"` or `"error"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_stop_reason: Option<String>,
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

fn is_zero_usize(value: &usize) -> bool {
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

/// Operational status bucket of a project, ordered from most urgent to calmest
/// so project views surface blockers, quick wins, and finishable work first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ProjectPhase {
    NeedsYou,
    ReadyToShip,
    Stalled,
    LikelyDone,
    InFlight,
}

/// A compiled or durable project unifying related live sessions and open PRs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectView {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hue: Option<String>,
    pub durable: bool,
    pub inferred: bool,
    pub phase: ProjectPhase,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_step: Option<String>,
    /// The steps of the project's plan, or of its pull requests.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quest_map: Option<QuestMapView>,
    pub sessions: Vec<String>,
    pub prs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub merged_prs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub objects: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repositories: Vec<String>,
    pub attention: usize,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub review_blocks: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub review_minutes: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub leverage_flags: u32,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub dirty_files: usize,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub commits_ahead: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub commits_behind: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlapView {
    pub sessions: [String; 2],
    pub severity: OverlapSeverity,
    pub details: Vec<OverlapDetail>,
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

/// Category of an item surfaced in the Projects Catch-Up panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum CatchUpKind {
    // Quick wins
    PermissionWaiting,
    SessionWaiting,
    ReadyToMergePr,
    // Ready to close out
    MergedPrSession,
    SupersededSession,
    LikelyDoneProject,
    // Things missed & hygiene
    CriticalOverlap,
    UnworkedPrIssue,
    AbortedSession,
    ReviewDue,
    UnshippedChanges,
    StaleReviewRequest,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatchUpItem {
    /// Stable key for persistent dismissal via `triage_states` (`catchup:...`).
    pub key: String,
    pub kind: CatchUpKind,
    pub state_digest: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub target_uri: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_tab: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub object_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub safe_to_close: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub safety_note: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub close_session_ids: Vec<String>,
}

/// Actionable digest shown at the top of the Projects view: quick wins to
/// unblock or ship now, finished sessions safe to close out, and things that
/// look dropped or missed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatchUpView {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quick_wins: Vec<CatchUpItem>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ready_to_close: Vec<CatchUpItem>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missed: Vec<CatchUpItem>,
}

impl CatchUpView {
    pub fn is_empty(&self) -> bool {
        self.quick_wins.is_empty() && self.ready_to_close.is_empty() && self.missed.is_empty()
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
    /// Sessions that are not open and were written within the history window.
    pub history_count: usize,
    /// Days the history window reaches back.
    pub history_days: u64,
    /// Durable and LLM-compiled projects uniting open sessions and open PRs.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub projects: Vec<ProjectView>,
    /// True while the project model is still compiling projects for this
    /// snapshot.
    #[serde(default, skip_serializing_if = "is_false")]
    pub projects_pending: bool,
    /// Digest of quick wins, closable sessions, and missed/dropped work.
    #[serde(default, skip_serializing_if = "CatchUpView::is_empty")]
    pub catch_up: CatchUpView,
    /// Groups of related sessions (durable workstreams merged with project &
    /// overlap clusters).
    pub workstreams: Vec<WorkstreamView>,
    /// Live session pairs working on overlapping pull requests, branches, worktrees or files.
    pub overlaps: Vec<OverlapView>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub muted_overlaps: Vec<[String; 2]>,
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
    /// Grows whenever a project dashboard or diagram override changes or cache
    /// is invalidated: open project dashboards re-fetch automatically.
    pub dashboard_seq: u64,
    /// Durable recommendations surfaced by the orchestrator or MCP clients.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub suggestions: Vec<SuggestionRecord>,
    /// Active entity-level overrides keyed by Switchboard URI.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub entity_overrides: BTreeMap<String, EntityOverride>,
    /// Project ids carrying explicit dashboard brief or diagram overrides.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dashboard_overridden: Vec<String>,
    pub sessions: Vec<SessionView>,
    pub objects: Vec<ObjectView>,
    /// Unified bidirectional edges across all cataloged nodes.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub edges: Vec<GraphEdge>,
}

/// Patch applied to an entity's durable override record.
#[derive(Clone, Debug, Default)]
pub struct EntityOverridePatch {
    pub uri: String,
    pub title: Option<String>,
    pub clear_title: bool,
    pub topic: Option<String>,
    pub clear_topic: bool,
    pub short_summary: Option<String>,
    pub clear_short_summary: bool,
    pub summary: Option<String>,
    pub clear_summary: bool,
    pub phase: Option<ProjectPhase>,
    pub clear_phase: bool,
    pub phase_reason: Option<String>,
    pub clear_phase_reason: bool,
    pub next_step: Option<String>,
    pub clear_next_step: bool,
    pub hue: Option<String>,
    pub clear_hue: bool,
    pub note: Option<String>,
    pub clear_note: bool,
    pub source: Option<String>,
}

/// Patch applied to a project's dashboard brief override.
#[derive(Clone, Debug, Default)]
pub struct ProjectDashboardPatch {
    pub project_id: String,
    pub overview: Option<String>,
    pub clear_overview: bool,
    pub next_action: Option<String>,
    pub clear_next_action: bool,
    pub status_points: Option<Vec<String>>,
    pub clear_status_points: bool,
    pub risks_or_missed: Option<Vec<String>>,
    pub clear_risks_or_missed: bool,
    pub source: Option<String>,
}

/// Input for creating a durable suggestion.
#[derive(Clone, Debug)]
pub struct SuggestionInput {
    pub id: Option<String>,
    pub target_uri: Option<String>,
    pub bucket: Option<SuggestionBucket>,
    pub kind: Option<SuggestionKind>,
    pub title: String,
    pub detail: Option<String>,
    pub action: Option<serde_json::Value>,
    pub action_label: Option<String>,
    pub source: Option<String>,
}

/// Patch applied to an existing durable suggestion.
#[derive(Clone, Debug, Default)]
pub struct SuggestionPatch {
    pub id: String,
    pub title: Option<String>,
    pub detail: Option<String>,
    pub bucket: Option<SuggestionBucket>,
    pub kind: Option<SuggestionKind>,
    pub status: Option<SuggestionStatus>,
    pub action: Option<serde_json::Value>,
    pub clear_action: bool,
    pub action_label: Option<String>,
}

/// Validates and normalizes a canonical Switchboard entity URI
/// (`session:*`, `project:*`, `object:*`, `workstream:*`, `worktree:*`,
/// `artifact:*`).
pub fn normalize_entity_uri(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();

    let Some((kind, id)) = trimmed.split_once(':') else {
        return Err(format!(
            "expected a Switchboard entity URI (<kind>:<id>), got {trimmed:?}"
        ));
    };

    let valid_kind = matches!(
        kind,
        "session" | "project" | "object" | "workstream" | "worktree" | "artifact"
    );

    if !valid_kind || !crate::object::is_valid_id(id) {
        return Err(format!("malformed Switchboard entity URI {trimmed:?}"));
    }

    Ok(trimmed.to_owned())
}

pub struct Snapshot {
    pub graph: Graph,
    pub details: BTreeMap<String, ObjectDetail>,
    pub sightings: BTreeMap<String, Vec<SightingRef>>,
    pub worktrees: BTreeMap<String, WorktreeNodeView>,
    pub artifacts: BTreeMap<String, ArtifactView>,
    /// Each session's own harness and transcript, by session id.
    pub transcripts: BTreeMap<String, (HarnessKind, PathBuf)>,
    /// Latest user prompts per session, used when generating a project
    /// dashboard.
    pub session_prompts: BTreeMap<String, Vec<String>>,
    /// The files each session's edit tools wrote, by session id, as
    /// absolute paths.
    pub written: BTreeMap<String, BTreeSet<String>>,
    /// The leverage readings kept and under way.
    pub reviews: Arc<review_queue::ReviewSnapshot>,
    /// Durable per-project dashboard brief and diagram overrides.
    pub dashboard_overrides: BTreeMap<String, ProjectDashboardOverride>,
    /// All persisted suggestions across all statuses (`open`, `applied`,
    /// `dismissed`).
    pub all_suggestions: Vec<SuggestionRecord>,
    /// `graph` as JSON, encoded the first time it is served and shared by
    /// every request for this snapshot.
    pub graph_json: OnceLock<Arc<[u8]>>,
}

struct CachedHead {
    modified: SystemTime,
    size: u64,
    sidecar: Option<(SystemTime, u64)>,
    head: Option<SessionHead>,
}

struct CachedFacts {
    modified: SystemTime,
    size: u64,
    facts: Facts,
}

#[derive(Clone)]
pub(crate) struct DiscoveredSession {
    pub(crate) file: SessionFile,
    pub(crate) head: SessionHead,
    pub(crate) liveness: Liveness,
}

#[derive(Clone)]
struct CachedSessionMeta {
    repository: Option<String>,
    worktree: Option<Worktree>,
    subagents: Vec<PathBuf>,
}

/// Whether a build performs full subprocess/filesystem/network discovery or
/// rebuilds the graph immediately from cached discovery and in-memory state.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RefreshMode {
    Full,
    Cached,
}

pub(crate) struct MergedEdge {
    pub(crate) kind: EdgeKind,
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
pub(crate) struct MergedSession {
    pub(crate) repository: Option<String>,
    pub(crate) branch: Option<String>,
    pub(crate) worktree: Option<Worktree>,
    pub(crate) subagents: usize,
    pub(crate) edges: BTreeMap<ObjectKey, MergedEdge>,
    pub(crate) files: BTreeSet<String>,
}

/// Which model-backed work a build may ask for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum LlmPolicy {
    /// Queue questions whose answers are missing, and group the sessions.
    Ask,
    /// Use the answers already stored; ask nothing.
    StoredOnly,
}

pub struct Engine {
    pub(crate) cfg: Config,
    pub(crate) store: Store,
    heads: HashMap<PathBuf, CachedHead>,
    transcripts: HashMap<PathBuf, CachedFacts>,
    resolutions: HashMap<ObjectKey, (i64, Resolution)>,
    /// Opaque `ObjectKey::id()` -> `ObjectKey` index for O(1) resolution
    /// lookups.
    resolution_ids: HashMap<String, ObjectKey>,
    worktrees: worktree::Cache,
    plans: Shelf,
    /// Branch each session was last seen on, by session id.
    branches: HashMap<String, String>,
    /// Pull request of each (repository, branch), and when it was looked up.
    branch_prs: HashMap<(String, String), (Instant, Option<ObjectKey>)>,
    /// When GitHub open PR discovery (`author:@me` & `review-requested:@me`) last ran.
    pr_discovery_at: Option<Instant>,
    authored_prs: BTreeSet<ObjectKey>,
    review_requested_prs: BTreeSet<ObjectKey>,
    resolve_after: Option<Instant>,
    /// Model replies by question digest.
    pub(crate) replies: HashMap<String, String>,
    /// Questions the latest build of open sessions wants answered.
    pub(crate) wanted: BTreeMap<String, (ReplyMeta, ModelSlot, Ask)>,
    /// Questions being asked, with what each is about.
    pub(crate) in_flight: HashMap<String, ReplyMeta>,
    /// Questions whose transcript entry is gone.
    pub(crate) unanswerable: HashSet<String>,
    pub(crate) model_after: Option<Instant>,
    /// Pasted threads by question digest; `None` when the reply found none.
    pub(crate) pastes: HashMap<String, Option<PasteFacts>>,
    /// Latest model-compiled projects, kept so titles and IDs stay stable
    /// across refreshes and while a fresh compile is in flight.
    pub(crate) last_compiled_projects: Vec<ProjectView>,
    /// Incremented on manual project recompile so the next prompt bypasses
    /// the prior cache digest.
    pub(crate) project_refresh_epoch: u64,
    /// The objects the model last said each session is about, by session id.
    /// They stand while it is asked again.
    pub(crate) last_main: HashMap<String, Vec<ObjectKey>>,
    pinned: Vec<PinnedEdge>,
    node_edges: Vec<NodeEdgeRecord>,
    muted_overlaps: BTreeSet<[String; 2]>,
    superseded: BTreeMap<String, String>,
    pub(crate) projects: BTreeMap<String, ProjectRecord>,
    pub(crate) durable_workstreams: BTreeMap<String, DurableWorkstream>,
    pub(crate) workstream_sessions: BTreeMap<String, String>,
    pub(crate) triage_states: BTreeMap<String, TriageRecord>,
    pub(crate) watches: BTreeMap<String, Watch>,
    pub(crate) watch_events: Vec<WatchEvent>,
    pub(crate) entity_overrides: BTreeMap<String, EntityOverride>,
    pub(crate) project_dashboard_overrides: BTreeMap<String, ProjectDashboardOverride>,
    pub(crate) suggestions: BTreeMap<String, SuggestionRecord>,
    pub(crate) orchestrator_sessions: BTreeMap<String, OrchestratorSessionRecord>,
    dashboard_seq: u64,
    /// Watch id -> generation of its in-flight evaluation task.
    watches_in_flight: HashMap<String, u64>,
    /// Watch id -> monotonic generation bumped on create/patch/delete.
    watch_generations: HashMap<String, u64>,
    next_watch_gen: u64,
    watched_open_ttl: i64,
    last_workstreams: Vec<WorkstreamView>,
    bridge: Option<Arc<Bridge>>,
    acp: Option<Arc<AcpHub>>,
    /// What the hub hosted when the refresh under way began. A graph is made
    /// from this one reading, so that its sessions, their activity and its
    /// permission requests agree with one another: a request that arrives
    /// while the graph is made is in the next one, with the session that
    /// waits for it.
    hosted: Arc<acp::AcpStateView>,
    version: u64,
    fingerprint: String,
    marked: UsageMarks,
    /// Replies the build under way needed and has yet to mark as used.
    replies_used: HashSet<String>,
    pub(crate) reviews: ReviewQueue,
    pruned: Option<Instant>,
    /// Cached raw OS discovery of the last full refresh (before overlaying
    /// ACP-hosted sessions) so `refresh_cached` can re-apply current hosted
    /// state without turning closed ACP sessions into phantom live sessions.
    last_discovered: Option<(Vec<DiscoveredSession>, Option<String>)>,
    last_terminals: Vec<HashMap<PathBuf, String>>,
    last_assembled_meta: HashMap<String, CachedSessionMeta>,
    last_extra_worktrees: Vec<Worktree>,
    last_artifacts: BTreeMap<String, ArtifactView>,
    artifact_titles: artifact::TitleCache,
    last_canon: HashMap<String, PathBuf>,
}

/// When each stored row was last marked as used, in Unix seconds.
#[derive(Default)]
struct UsageMarks {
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

fn unix_millis(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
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
            crate::llm::write_config(&cfg.state_dir)?;
        }
        let reviews = ReviewQueue::new(cfg.reviews.clone());
        let remembered = store.plan_files().await?;
        let plans = Shelf::new(
            cfg.plans_dir.clone(),
            cfg.home.clone(),
            remembered.into_iter().map(PathBuf::from).collect(),
        );
        let mut engine = Engine {
            cfg,
            store,
            heads: HashMap::new(),
            transcripts: HashMap::new(),
            resolutions: HashMap::new(),
            resolution_ids: HashMap::new(),
            worktrees: worktree::Cache::default(),
            plans,
            branches: HashMap::new(),
            branch_prs: HashMap::new(),
            pr_discovery_at: None,
            authored_prs: BTreeSet::new(),
            review_requested_prs: BTreeSet::new(),
            resolve_after: None,
            replies: HashMap::new(),
            wanted: BTreeMap::new(),
            in_flight: HashMap::new(),
            unanswerable: HashSet::new(),
            model_after: None,
            pastes: HashMap::new(),
            last_compiled_projects: Vec::new(),
            project_refresh_epoch: 0,
            last_main: HashMap::new(),
            pinned: Vec::new(),
            node_edges: Vec::new(),
            muted_overlaps: BTreeSet::new(),
            superseded: BTreeMap::new(),
            projects: BTreeMap::new(),
            durable_workstreams: BTreeMap::new(),
            workstream_sessions: BTreeMap::new(),
            triage_states: BTreeMap::new(),
            watches: BTreeMap::new(),
            watch_events: Vec::new(),
            entity_overrides: BTreeMap::new(),
            project_dashboard_overrides: BTreeMap::new(),
            suggestions: BTreeMap::new(),
            orchestrator_sessions: BTreeMap::new(),
            dashboard_seq: 0,
            watches_in_flight: HashMap::new(),
            watch_generations: HashMap::new(),
            next_watch_gen: 0,
            watched_open_ttl: 30,
            last_workstreams: Vec::new(),
            bridge: None,
            acp: None,
            hosted: Arc::default(),
            version: 0,
            fingerprint: String::new(),
            marked: UsageMarks::default(),
            replies_used: HashSet::new(),
            reviews,
            pruned: None,
            last_discovered: None,
            last_terminals: Vec::new(),
            last_assembled_meta: HashMap::new(),
            last_extra_worktrees: Vec::new(),
            last_artifacts: BTreeMap::new(),
            artifact_titles: artifact::TitleCache::new(),
            last_canon: HashMap::new(),
        };
        engine.load().await?;
        Ok(engine)
    }

    pub fn attach_runtime(&mut self, bridge: Arc<Bridge>, acp: Arc<AcpHub>) {
        self.bridge = Some(bridge);
        self.acp = Some(acp);
    }

    pub fn set_watched_open_ttl(&mut self, secs: i64) {
        self.watched_open_ttl = secs.clamp(1, OPEN_TTL);
    }

    fn insert_resolution(&mut self, key: ObjectKey, fetched_at: i64, resolution: Resolution) {
        self.resolution_ids.insert(key.id(), key.clone());
        self.resolutions.insert(key, (fetched_at, resolution));
    }

    fn bump_watch_generation(&mut self, watch_id: &str) -> u64 {
        self.next_watch_gen += 1;
        let generation = self.next_watch_gen;
        self.watch_generations
            .insert(watch_id.to_owned(), generation);
        self.watches_in_flight.remove(watch_id);
        generation
    }

    /// Reads the stored lookups, branches and replies that builds work from.
    async fn load(&mut self) -> Result<(), store::Error> {
        self.resolutions.clear();
        self.resolution_ids.clear();

        for stored in self.store.resolutions().await? {
            self.insert_resolution(stored.key, stored.fetched_at, stored.resolution);
        }

        self.branches = self.store.branches().await?.into_iter().collect();
        self.replies = self.store.replies().await?.into_iter().collect();
        self.pinned = self.store.pinned_edges().await?;
        self.node_edges = self.store.node_edges().await?;
        self.muted_overlaps = self.store.muted_overlaps().await?.into_iter().collect();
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
        self.entity_overrides = self
            .store
            .entity_overrides()
            .await?
            .into_iter()
            .map(|rec| (rec.uri.clone(), rec))
            .collect();
        self.project_dashboard_overrides = self
            .store
            .project_dashboard_overrides()
            .await?
            .into_iter()
            .map(|rec| (rec.project_id.clone(), rec))
            .collect();
        self.suggestions = self
            .store
            .suggestions()
            .await?
            .into_iter()
            .map(|rec| (rec.id.clone(), rec))
            .collect();
        self.orchestrator_sessions = self
            .store
            .orchestrator_sessions()
            .await?
            .into_iter()
            .map(|rec| (rec.session_id.clone(), rec))
            .collect();
        self.reviews.load(&self.store).await?;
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
        let mut edges = Vec::with_capacity(pins.len());
        let now = unix_seconds();
        for (session_id, target, note) in pins {
            let Ok((key, hint)) = actions::parse_pin_target(target) else {
                continue;
            };

            ids.push(key.id());
            edges.push(PinnedEdge {
                session_id: session_id.clone(),
                key,
                hint,
                note: note
                    .as_deref()
                    .map(|n| n.trim().to_owned())
                    .filter(|n| !n.is_empty()),
            });
        }

        self.store
            .put_pinned_edges(&edges, now)
            .await
            .map_err(|e| e.to_string())?;

        for edge in edges {
            self.pinned
                .retain(|p| !(p.session_id == edge.session_id && p.key == edge.key));
            self.pinned.push(edge);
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
        let pin_edge = if let Some(sid) = a_uri.strip_prefix("session:") {
            b_pin.map(|(key, hint)| PinnedEdge {
                session_id: sid.to_owned(),
                key,
                hint,
                note: norm_note.clone(),
            })
        } else if let Some(sid) = b_uri.strip_prefix("session:") {
            a_pin.map(|(key, hint)| PinnedEdge {
                session_id: sid.to_owned(),
                key,
                hint,
                note: norm_note.clone(),
            })
        } else {
            None
        };

        let now = unix_seconds();
        let (first, second) = if a_uri <= b_uri {
            (a_uri.clone(), b_uri.clone())
        } else {
            (b_uri.clone(), a_uri.clone())
        };
        self.store
            .put_node_edge_and_pin(
                &first,
                &second,
                "linked",
                norm_note.as_deref(),
                pin_edge.as_ref(),
                now,
            )
            .await
            .map_err(|e| e.to_string())?;

        if let Some(mut edge) = pin_edge {
            let prev_note = self
                .pinned
                .iter()
                .find(|p| p.session_id == edge.session_id && p.key == edge.key)
                .and_then(|p| p.note.clone());

            if edge.note.is_none() {
                edge.note = prev_note;
            }

            self.pinned
                .retain(|p| !(p.session_id == edge.session_id && p.key == edge.key));
            self.pinned.push(edge);
        }

        let prev_edge_note = self
            .node_edges
            .iter()
            .find(|e| e.a_uri == first && e.b_uri == second && e.kind == "linked")
            .and_then(|e| e.note.clone());
        let effective_note = norm_note.or(prev_edge_note);
        self.node_edges
            .retain(|e| !(e.a_uri == first && e.b_uri == second && e.kind == "linked"));
        self.node_edges.push(NodeEdgeRecord {
            a_uri: first,
            b_uri: second,
            kind: "linked".to_owned(),
            note: effective_note,
            created_at: now,
        });
        Ok((a_uri, b_uri))
    }

    pub async fn unlink_nodes(&mut self, a: &str, b: &str) -> Result<bool, String> {
        let a_norm = self
            .normalize_link_endpoint(a)
            .map(|(uri, _)| uri)
            .unwrap_or_else(|_| a.trim().to_owned());
        let b_norm = self
            .normalize_link_endpoint(b)
            .map(|(uri, _)| uri)
            .unwrap_or_else(|_| b.trim().to_owned());
        let mut removed = self
            .store
            .delete_node_edge(&a_norm, &b_norm)
            .await
            .map_err(|e| e.to_string())?;
        self.node_edges.retain(|e| {
            !((e.a_uri == a_norm && e.b_uri == b_norm) || (e.a_uri == b_norm && e.b_uri == a_norm))
        });
        if let (Some(sid), Some(oid)) = (
            a_norm.strip_prefix("session:"),
            b_norm.strip_prefix("object:"),
        ) {
            removed |= self.unpin_object(sid, oid).await?;
        } else if let (Some(sid), Some(oid)) = (
            b_norm.strip_prefix("session:"),
            a_norm.strip_prefix("object:"),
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
                .resolution_ids
                .get(oid)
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
            || trimmed.starts_with("project:")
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
            .delete_pinned_edge_and_link(session_id, &key)
            .await
            .map_err(|e| e.to_string())?;
        self.pinned
            .retain(|p| !(p.session_id == session_id && p.key == key));
        let session_uri = format!("session:{session_id}");
        let object_uri = format!("object:{}", key.id());
        self.node_edges.retain(|e| {
            !((e.a_uri == session_uri && e.b_uri == object_uri)
                || (e.a_uri == object_uri && e.b_uri == session_uri))
        });

        Ok(removed)
    }

    pub async fn mute_overlap(&mut self, a: &str, b: &str) -> Result<(), String> {
        if a == b || a.is_empty() || b.is_empty() {
            return Err("expected two distinct session ids".into());
        }
        let pair = if a <= b {
            [a.to_owned(), b.to_owned()]
        } else {
            [b.to_owned(), a.to_owned()]
        };
        self.store
            .put_muted_overlap(&pair[0], &pair[1], unix_seconds())
            .await
            .map_err(|e| e.to_string())?;
        self.muted_overlaps.insert(pair);
        Ok(())
    }

    pub async fn unmute_overlap(&mut self, a: &str, b: &str) -> Result<bool, String> {
        let pair = if a <= b {
            [a.to_owned(), b.to_owned()]
        } else {
            [b.to_owned(), a.to_owned()]
        };
        let removed = self
            .store
            .delete_muted_overlap(&pair[0], &pair[1])
            .await
            .map_err(|e| e.to_string())?;
        self.muted_overlaps.remove(&pair);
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
                let mut nonce = 0u64;

                loop {
                    let seed = if nonce == 0 {
                        format!("{trimmed}:{now}")
                    } else {
                        format!("{trimmed}:{now}:{nonce}")
                    };
                    let candidate = format!("proj-{}", hex(&Sha256::digest(seed.as_bytes())[..4]));

                    if !self.projects.contains_key(&candidate) {
                        break candidate;
                    }

                    nonce += 1;
                }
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

    /// Bumps the project compilation refresh epoch so the next build re-runs
    /// the project model instead of reusing the prior cached digest.
    pub fn bump_project_refresh(&mut self) {
        self.project_refresh_epoch = self.project_refresh_epoch.saturating_add(1);
    }

    /// Reads a cached model reply by digest, marking it used when present.
    pub fn cached_reply(&mut self, digest: &str) -> Option<String> {
        let reply = self.replies.get(digest).cloned()?;
        self.uses_reply(digest);
        Some(reply)
    }

    /// Stores a model reply produced outside the background ask loop (such as
    /// a lazy per-project dashboard) in both memory and Turso.
    pub async fn store_model_reply(
        &mut self,
        digest: String,
        task: &'static str,
        reply: String,
    ) -> Result<(), store::Error> {
        let about = ReplyMeta {
            task,
            session_id: None,
        };
        let now = unix_seconds();
        self.store.put_reply(&digest, &about, &reply, now).await?;
        self.replies.insert(digest, reply);
        Ok(())
    }

    /// Patches or sets durable overrides on a Switchboard entity URI
    /// (`session:*`, `project:*`, `object:*`, `workstream:*`, `worktree:*`).
    pub async fn set_entity_override(
        &mut self,
        patch: EntityOverridePatch,
    ) -> Result<Option<EntityOverride>, String> {
        let uri = normalize_entity_uri(&patch.uri)?;
        let now = unix_seconds();
        let mut record = self
            .entity_overrides
            .get(&uri)
            .cloned()
            .unwrap_or(EntityOverride {
                uri: uri.clone(),
                ..EntityOverride::default()
            });

        let apply_text =
            |slot: &mut Option<String>, val: Option<String>, clear: bool, max_chars: usize| {
                if clear {
                    *slot = None;
                } else if let Some(raw) = val {
                    let cleaned = clip(raw.trim(), max_chars);
                    *slot = (!cleaned.is_empty()).then_some(cleaned);
                }
            };

        apply_text(&mut record.title, patch.title, patch.clear_title, 120);
        apply_text(&mut record.topic, patch.topic, patch.clear_topic, 40);
        apply_text(
            &mut record.short_summary,
            patch.short_summary,
            patch.clear_short_summary,
            240,
        );
        apply_text(
            &mut record.summary,
            patch.summary,
            patch.clear_summary,
            1600,
        );

        if patch.clear_phase {
            record.phase = None;
        } else if let Some(phase) = patch.phase {
            record.phase = Some(phase);
        }

        apply_text(
            &mut record.phase_reason,
            patch.phase_reason,
            patch.clear_phase_reason,
            200,
        );
        apply_text(
            &mut record.next_step,
            patch.next_step,
            patch.clear_next_step,
            240,
        );
        apply_text(&mut record.hue, patch.hue, patch.clear_hue, 32);
        apply_text(&mut record.note, patch.note, patch.clear_note, 1000);

        if let Some(src) = patch.source {
            let cleaned = clip(src.trim(), 40);

            if !cleaned.is_empty() {
                record.source = Some(cleaned);
            }
        } else if record.source.is_none() {
            record.source = Some("orchestrator".to_owned());
        }

        record.updated_at = now;

        if record.is_empty() {
            self.store
                .delete_entity_override(&uri)
                .await
                .map_err(|e| e.to_string())?;
            self.entity_overrides.remove(&uri);
            return Ok(None);
        }

        self.store
            .put_entity_override(&record)
            .await
            .map_err(|e| e.to_string())?;
        self.entity_overrides.insert(uri, record.clone());
        Ok(Some(record))
    }

    pub async fn clear_entity_override(&mut self, uri: &str) -> Result<bool, String> {
        let uri = normalize_entity_uri(uri)?;
        let removed = self
            .store
            .delete_entity_override(&uri)
            .await
            .map_err(|e| e.to_string())?;
        self.entity_overrides.remove(&uri);
        Ok(removed)
    }

    pub async fn update_project_dashboard_override(
        &mut self,
        patch: ProjectDashboardPatch,
    ) -> Result<Option<ProjectDashboardOverride>, String> {
        let project_id = patch.project_id.trim().to_owned();

        if !crate::object::is_valid_id(&project_id) {
            return Err("malformed project id".into());
        }

        let now = unix_seconds();
        let mut record = self
            .project_dashboard_overrides
            .get(&project_id)
            .cloned()
            .unwrap_or(ProjectDashboardOverride {
                project_id: project_id.clone(),
                ..ProjectDashboardOverride::default()
            });

        if patch.clear_overview {
            record.overview = None;
        } else if let Some(raw) = patch.overview {
            let cleaned = clip(raw.trim(), 1600);
            record.overview = (!cleaned.is_empty()).then_some(cleaned);
        }

        if patch.clear_next_action {
            record.next_action = None;
            record.clear_next_action = true;
        } else if let Some(raw) = patch.next_action {
            let cleaned = clip(raw.trim(), 240);

            if cleaned.is_empty() {
                record.next_action = None;
                record.clear_next_action = true;
            } else {
                record.next_action = Some(cleaned);
                record.clear_next_action = false;
            }
        }

        if patch.clear_status_points {
            record.status_points = None;
        } else if let Some(points) = patch.status_points {
            let cleaned: Vec<String> = points
                .into_iter()
                .map(|p| clip(p.trim(), 240))
                .filter(|p| !p.is_empty())
                .take(8)
                .collect();
            record.status_points = Some(cleaned);
        }

        if patch.clear_risks_or_missed {
            record.risks_or_missed = None;
        } else if let Some(risks) = patch.risks_or_missed {
            let cleaned: Vec<String> = risks
                .into_iter()
                .map(|r| clip(r.trim(), 220))
                .filter(|r| !r.is_empty())
                .take(5)
                .collect();
            record.risks_or_missed = Some(cleaned);
        }

        if let Some(src) = patch.source {
            let cleaned = clip(src.trim(), 40);

            if !cleaned.is_empty() {
                record.source = Some(cleaned);
            }
        } else if record.source.is_none() {
            record.source = Some("orchestrator".to_owned());
        }

        record.updated_at = now;
        self.dashboard_seq = self.dashboard_seq.saturating_add(1);

        if record.is_empty() {
            self.store
                .delete_project_dashboard_override(&project_id)
                .await
                .map_err(|e| e.to_string())?;
            self.project_dashboard_overrides.remove(&project_id);
            return Ok(None);
        }

        self.store
            .put_project_dashboard_override(&record)
            .await
            .map_err(|e| e.to_string())?;
        self.project_dashboard_overrides
            .insert(project_id, record.clone());

        Ok(Some(record))
    }

    pub async fn clear_project_dashboard_override(
        &mut self,
        project_id: &str,
    ) -> Result<bool, String> {
        let project_id = project_id.trim();

        if !crate::object::is_valid_id(project_id) {
            return Err("malformed project id".into());
        }

        let removed = self
            .store
            .delete_project_dashboard_override(project_id)
            .await
            .map_err(|e| e.to_string())?;
        self.project_dashboard_overrides.remove(project_id);
        self.dashboard_seq = self.dashboard_seq.saturating_add(1);
        Ok(removed)
    }

    /// Replaces or appends a validated [`ProjectDiagram`] in a project's
    /// dashboard override, starting from `base_diagrams` when no diagram
    /// override exists yet so sibling diagrams are preserved.
    pub async fn upsert_project_diagram(
        &mut self,
        project_id: &str,
        index: Option<usize>,
        match_title: Option<&str>,
        diagram: ProjectDiagram,
        base_diagrams: Vec<ProjectDiagram>,
        source: Option<String>,
    ) -> Result<ProjectDashboardOverride, String> {
        let project_id = project_id.trim().to_owned();

        if !crate::object::is_valid_id(&project_id) {
            return Err("malformed project id".into());
        }

        let now = unix_seconds();
        let mut record = self
            .project_dashboard_overrides
            .get(&project_id)
            .cloned()
            .unwrap_or(ProjectDashboardOverride {
                project_id: project_id.clone(),
                ..ProjectDashboardOverride::default()
            });
        let mut diagrams = record.diagrams.unwrap_or(base_diagrams);

        let target_idx = index.or_else(|| {
            match_title
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .and_then(|wanted| {
                    diagrams
                        .iter()
                        .position(|d| d.title.eq_ignore_ascii_case(wanted))
                })
                .or_else(|| {
                    diagrams
                        .iter()
                        .position(|d| d.title.eq_ignore_ascii_case(&diagram.title))
                })
        });

        match target_idx {
            Some(idx) if idx < diagrams.len() => diagrams[idx] = diagram,
            Some(_) => {
                return Err(format!(
                    "diagram index out of range (project has {} diagrams)",
                    diagrams.len()
                ));
            }
            None => {
                if diagrams.len() >= 6 {
                    return Err("a project dashboard may hold at most 6 diagrams".into());
                }

                diagrams.push(diagram);
            }
        }

        record.diagrams = Some(diagrams);

        if let Some(src) = source {
            let cleaned = clip(src.trim(), 40);

            if !cleaned.is_empty() {
                record.source = Some(cleaned);
            }
        } else if record.source.is_none() {
            record.source = Some("orchestrator".to_owned());
        }

        record.updated_at = now;
        self.dashboard_seq = self.dashboard_seq.saturating_add(1);
        self.store
            .put_project_dashboard_override(&record)
            .await
            .map_err(|e| e.to_string())?;
        self.project_dashboard_overrides
            .insert(project_id, record.clone());

        Ok(record)
    }

    pub async fn delete_project_diagram(
        &mut self,
        project_id: &str,
        index: Option<usize>,
        title: Option<&str>,
        base_diagrams: Vec<ProjectDiagram>,
    ) -> Result<bool, String> {
        let project_id = project_id.trim().to_owned();

        if !crate::object::is_valid_id(&project_id) {
            return Err("malformed project id".into());
        }

        let now = unix_seconds();
        let mut record = self
            .project_dashboard_overrides
            .get(&project_id)
            .cloned()
            .unwrap_or(ProjectDashboardOverride {
                project_id: project_id.clone(),
                ..ProjectDashboardOverride::default()
            });
        let mut diagrams = record.diagrams.unwrap_or(base_diagrams);
        let removed_idx = index.or_else(|| {
            title
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .and_then(|wanted| {
                    diagrams
                        .iter()
                        .position(|d| d.title.eq_ignore_ascii_case(wanted))
                })
        });

        let Some(idx) = removed_idx else {
            return Ok(false);
        };

        if idx >= diagrams.len() {
            return Ok(false);
        }

        diagrams.remove(idx);
        record.diagrams = Some(diagrams);
        record.updated_at = now;
        self.dashboard_seq = self.dashboard_seq.saturating_add(1);
        self.store
            .put_project_dashboard_override(&record)
            .await
            .map_err(|e| e.to_string())?;
        self.project_dashboard_overrides.insert(project_id, record);
        Ok(true)
    }

    pub async fn create_suggestion(
        &mut self,
        input: SuggestionInput,
    ) -> Result<SuggestionRecord, String> {
        let title = clip(input.title.trim(), 160);

        if title.is_empty() {
            return Err("suggestion title cannot be empty".into());
        }

        let target_uri = match input.target_uri {
            Some(raw) if !raw.trim().is_empty() => Some(normalize_entity_uri(&raw)?),
            _ => None,
        };

        if let Some(ref action_val) = input.action {
            serde_json::from_value::<actions::DaemonAction>(action_val.clone())
                .map_err(|err| format!("invalid suggestion action: {err}"))?;
        }

        let now = unix_seconds();
        let id = match input
            .id
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
        {
            Some(explicit) => {
                if !crate::object::is_valid_id(&explicit) {
                    return Err("malformed suggestion id".into());
                }

                explicit
            }
            None => {
                let mut nonce = 0u64;

                loop {
                    let seed = format!("sug:{title}:{now}:{nonce}");
                    let candidate = format!("sug-{}", hex(&Sha256::digest(seed.as_bytes())[..5]));

                    if !self.suggestions.contains_key(&candidate) {
                        break candidate;
                    }

                    nonce += 1;
                }
            }
        };
        let created_at = self.suggestions.get(&id).map_or(now, |s| s.created_at);
        let record = SuggestionRecord {
            id: id.clone(),
            target_uri,
            bucket: input.bucket.unwrap_or_default(),
            kind: input.kind.unwrap_or_default(),
            title,
            detail: input
                .detail
                .map(|d| clip(d.trim(), 800))
                .filter(|d| !d.is_empty()),
            action: input.action,
            action_label: input
                .action_label
                .map(|l| clip(l.trim(), 48))
                .filter(|l| !l.is_empty()),
            source: input
                .source
                .map(|s| clip(s.trim(), 40))
                .filter(|s| !s.is_empty())
                .or_else(|| Some("orchestrator".to_owned())),
            status: SuggestionStatus::Open,
            created_at,
            updated_at: now,
        };
        self.store
            .put_suggestion(&record)
            .await
            .map_err(|e| e.to_string())?;
        self.suggestions.insert(id, record.clone());
        Ok(record)
    }

    pub async fn update_suggestion(
        &mut self,
        patch: SuggestionPatch,
    ) -> Result<SuggestionRecord, String> {
        let Some(mut record) = self.suggestions.get(&patch.id).cloned() else {
            return Err(format!("unknown suggestion {}", patch.id));
        };

        if let Some(title) = patch.title {
            let cleaned = clip(title.trim(), 160);

            if cleaned.is_empty() {
                return Err("suggestion title cannot be empty".into());
            }

            record.title = cleaned;
        }

        if let Some(detail) = patch.detail {
            let cleaned = clip(detail.trim(), 800);
            record.detail = (!cleaned.is_empty()).then_some(cleaned);
        }

        if let Some(bucket) = patch.bucket {
            record.bucket = bucket;
        }

        if let Some(kind) = patch.kind {
            record.kind = kind;
        }

        if let Some(status) = patch.status {
            record.status = status;
        }

        if patch.clear_action {
            record.action = None;
            record.action_label = None;
        } else if let Some(action_val) = patch.action {
            serde_json::from_value::<actions::DaemonAction>(action_val.clone())
                .map_err(|err| format!("invalid suggestion action: {err}"))?;
            record.action = Some(action_val);
        }

        if let Some(label) = patch.action_label {
            let cleaned = clip(label.trim(), 48);
            record.action_label = (!cleaned.is_empty()).then_some(cleaned);
        }

        record.updated_at = unix_seconds();
        self.store
            .put_suggestion(&record)
            .await
            .map_err(|e| e.to_string())?;
        self.suggestions.insert(record.id.clone(), record.clone());
        Ok(record)
    }

    pub async fn delete_suggestion(&mut self, id: &str) -> Result<bool, String> {
        let removed = self
            .store
            .delete_suggestion(id)
            .await
            .map_err(|e| e.to_string())?;
        self.suggestions.remove(id);
        Ok(removed)
    }

    pub async fn invalidate_cache(&mut self, target: CacheTarget) -> Result<usize, String> {
        let mut cleared = 0usize;

        match target {
            CacheTarget::AllProjects => {
                self.bump_project_refresh();
                let digests = self
                    .store
                    .delete_replies_by_task("project-compile")
                    .await
                    .map_err(|e| e.to_string())?;

                for d in &digests {
                    self.replies.remove(d);
                }

                cleared = digests.len();
            }
            CacheTarget::ProjectDashboard { project_id } => {
                if !crate::object::is_valid_id(&project_id) {
                    return Err("malformed project id".into());
                }

                let digests = self
                    .store
                    .delete_replies_by_task("project-dashboard")
                    .await
                    .map_err(|e| e.to_string())?;

                for d in &digests {
                    self.replies.remove(d);
                }

                self.dashboard_seq = self.dashboard_seq.saturating_add(1);
                cleared = digests.len();
            }
            CacheTarget::SessionSummary { session_id } => {
                if !crate::object::is_valid_id(&session_id) {
                    return Err("malformed session id".into());
                }

                let digests = self
                    .store
                    .delete_replies_for_session(&session_id)
                    .await
                    .map_err(|e| e.to_string())?;

                for d in &digests {
                    self.replies.remove(d);
                }

                cleared = digests.len();
            }
            CacheTarget::AllSummaries => {
                for task in [
                    "session-summary",
                    "session-name",
                    "project-compile",
                    "project-dashboard",
                ] {
                    let digests = self
                        .store
                        .delete_replies_by_task(task)
                        .await
                        .map_err(|e| e.to_string())?;

                    for d in &digests {
                        self.replies.remove(d);
                    }

                    cleared += digests.len();
                }

                self.bump_project_refresh();
                self.dashboard_seq = self.dashboard_seq.saturating_add(1);
            }
        }

        Ok(cleared)
    }

    pub async fn record_orchestrator_session(
        &mut self,
        record: OrchestratorSessionRecord,
    ) -> Result<(), String> {
        if record.active {
            for existing in self.orchestrator_sessions.values_mut() {
                existing.active = false;
            }
        }

        self.store
            .put_orchestrator_session(&record)
            .await
            .map_err(|e| e.to_string())?;
        self.orchestrator_sessions
            .insert(record.session_id.clone(), record);

        Ok(())
    }

    pub async fn set_active_orchestrator_session(
        &mut self,
        session_id: Option<&str>,
    ) -> Result<(), String> {
        let now = unix_seconds();
        self.store
            .set_active_orchestrator_session(session_id, now)
            .await
            .map_err(|e| e.to_string())?;

        for existing in self.orchestrator_sessions.values_mut() {
            existing.active = session_id.is_some_and(|sid| sid == existing.session_id);

            if existing.active {
                existing.updated_at = now;
            }
        }

        Ok(())
    }

    pub fn orchestrator_sessions_list(&self) -> Vec<OrchestratorSessionRecord> {
        let mut list: Vec<OrchestratorSessionRecord> =
            self.orchestrator_sessions.values().cloned().collect();
        list.sort_by(|a, b| {
            b.active
                .cmp(&a.active)
                .then_with(|| b.updated_at.cmp(&a.updated_at))
                .then_with(|| a.session_id.cmp(&b.session_id))
        });

        list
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
            let seed_name = name.as_deref().unwrap_or("workstream");
            let mut nonce = 0u64;

            loop {
                let seed = if nonce == 0 {
                    format!("{seed_name}:{now}")
                } else {
                    format!("{seed_name}:{now}:{nonce}")
                };
                let candidate = format!("ws-{}", hex(&Sha256::digest(seed.as_bytes())[..4]));

                if !self.durable_workstreams.contains_key(&candidate) {
                    break candidate;
                }

                nonce += 1;
            }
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
            let to_add: Vec<String> = inf
                .sessions
                .into_iter()
                .filter(|sid| !self.workstream_sessions.contains_key(sid))
                .collect();
            let refs: Vec<&str> = to_add.iter().map(String::as_str).collect();
            self.store
                .put_workstream_sessions(&refs, Some(&wid), now)
                .await
                .map_err(|e| e.to_string())?;

            for sid in to_add {
                self.workstream_sessions.insert(sid, wid.clone());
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
        let trimmed: Vec<&str> = sessions
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect();
        self.store
            .put_workstream_sessions(&trimmed, target.as_deref(), now)
            .await
            .map_err(|e| e.to_string())?;

        for sid in trimmed {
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
        let mut puts = Vec::new();
        let mut deletes = Vec::new();

        for (item_key, state_digest) in items {
            if item_key.trim().is_empty() {
                continue;
            }
            match disposition {
                Some(disp) => puts.push(TriageRecord {
                    item_key: item_key.clone(),
                    disposition: disp,
                    state_digest: state_digest.clone(),
                    updated_at: now,
                }),
                None => deletes.push(item_key.as_str()),
            }
        }

        self.store
            .put_triage_states_batch(&puts, &deletes)
            .await
            .map_err(|e| e.to_string())?;

        for rec in puts {
            self.triage_states.insert(rec.item_key.clone(), rec);
        }

        for key in deletes {
            self.triage_states.remove(key);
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
                let mut nonce = self.watches.len() as u64;

                loop {
                    let seed = format!("{target_session}:{raw_text}:{now}:{nonce}");
                    let candidate = format!("watch-{}", hex(&Sha256::digest(seed.as_bytes())[..4]));

                    if !self.watches.contains_key(&candidate) {
                        break candidate;
                    }

                    nonce += 1;
                }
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
        self.bump_watch_generation(&wid);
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
        let was_recompiled = recompiled.is_some();

        if let Some((raw_text, trigger)) = recompiled {
            watch.raw_text = raw_text;
            watch.trigger = trigger;

            if !evaluate_now {
                watch.baseline_fingerprint = current_fingerprint.clone();
                watch.last_evaluated_fingerprint = current_fingerprint.clone();
                watch.last_fired_fingerprint = None;
            }
        }
        if let Some(rep) = repeat {
            watch.repeat = rep;
        }
        if let Some(st) = status {
            if st == WatchStatus::Active
                && watch.status != WatchStatus::Active
                && !evaluate_now
                && !was_recompiled
            {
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
        self.bump_watch_generation(&watch.id);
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
        self.bump_watch_generation(id);
        self.watch_generations.remove(id);
        self.watch_events.retain(|ev| ev.watch_id != id);
        Ok(removed)
    }

    fn invalidate_watched_object(&mut self, subject_uri: Option<&str>) {
        // Age cached resolutions (`fetched_at = 0`) instead of deleting them,
        // so existing titles/CI stay visible while the next GitHub fetch runs.
        if let Some(oid) = subject_uri.and_then(|u| u.strip_prefix("object:")) {
            if let Some(key) = self.resolution_ids.get(oid).cloned()
                && let Some((fetched_at, _)) = self.resolutions.get_mut(&key)
            {
                *fetched_at = 0;
            }
        } else {
            for (fetched_at, res) in self.resolutions.values_mut() {
                if matches!(
                    res,
                    Resolution::Resolved(s)
                        if s.kind == RecordKind::PullRequest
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

            if watch.status != WatchStatus::Active || self.watches_in_flight.contains_key(&watch.id)
            {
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

            let generation = self.watch_generations.get(&watch.id).copied().unwrap_or(0);
            self.watches_in_flight.insert(watch.id.clone(), generation);
            due.push(DueWatchEval {
                watch: watch.clone(),
                fingerprint: fp,
                state_text,
                generation,
            });
        }
        due
    }

    pub async fn complete_watch_eval(
        &mut self,
        finished: WatchEvalFinished,
    ) -> Result<bool, String> {
        if self.watches_in_flight.get(&finished.watch_id).copied() == Some(finished.generation) {
            self.watches_in_flight.remove(&finished.watch_id);
        }

        let current_gen = self
            .watch_generations
            .get(&finished.watch_id)
            .copied()
            .unwrap_or(0);

        if finished.generation != current_gen {
            return Ok(false);
        }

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

        let mut new_event: Option<(WatchEvent, String)> = None;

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
                id: ev_id,
                watch_id: watch.id.clone(),
                target_session: watch.target_session.clone(),
                delivered_session: delivery_result.ok(),
                reason: outcome.reason,
                prompt_sent: outcome.prompt,
                delivery_status,
                fired_at: now,
            };
            let raw_ev = serde_json::to_string(&event).map_err(|e| e.to_string())?;
            new_event = Some((event, raw_ev));
        }

        let raw_watch = serde_json::to_string(&watch).map_err(|e| e.to_string())?;
        let ev_param = new_event
            .as_ref()
            .map(|(ev, raw_ev)| (ev.id.as_str(), ev.fired_at, raw_ev.as_str()));
        self.store
            .put_raw_watch_and_event(
                &watch.id,
                &raw_watch,
                watch.created_at,
                watch.updated_at,
                ev_param,
            )
            .await
            .map_err(|e| e.to_string())?;

        if let Some((event, _)) = new_event {
            self.watch_events.insert(0, event);
            self.watch_events.truncate(50);
        }

        self.watches.insert(watch.id.clone(), watch);
        Ok(true)
    }

    /// Notes that the build under way needed the reply to `digest`.
    pub(crate) fn uses_reply(&mut self, digest: &str) {
        if self.replies.contains_key(digest)
            && mark_due(self.marked.replies.get(digest), unix_seconds())
        {
            self.replies_used.insert(digest.to_owned());
        }
    }

    /// Marks the replies a build needed. Reading them happens in code that
    /// cannot wait for the database, so they are marked after it.
    async fn mark_replies(&mut self) -> Result<(), store::Error> {
        let digests = std::mem::take(&mut self.replies_used);

        if digests.is_empty() {
            return Ok(());
        }

        let now = unix_seconds();
        let batch: Vec<CacheKey<'_>> = digests
            .iter()
            .map(|d| CacheKey::Reply(d.as_str()))
            .collect();
        self.store.mark_used_batch(&batch, now).await?;

        for digest in digests {
            self.marked.replies.insert(digest, now);
        }
        Ok(())
    }

    /// Once a day, removes stored rows that nothing needs any more: rows no
    /// build has used for the retention, and rows of sessions that are gone.
    async fn prune(&mut self, sessions: &[DiscoveredSession]) -> Result<(), store::Error> {
        if self.pruned.is_some_and(|at| at.elapsed() < PRUNE_EVERY) {
            return Ok(());
        }

        // History shows a closed session for its whole window without
        // marking anything until the list is opened.
        let kept = (RETENTION + self.cfg.history).as_secs() as i64;
        let existing: HashSet<&str> = sessions
            .iter()
            .map(|session| session.head.header.id.as_str())
            .collect();
        let pruned = self.store.prune(unix_seconds() - kept, &existing).await?;
        self.pruned = Some(Instant::now());

        if pruned.total() > 0 {
            eprintln!(
                "removed stale rows: {} transcripts, {} objects, {} branches, {} model replies",
                pruned.transcripts, pruned.objects, pruned.branches, pruned.model_replies
            );

            // Reload only the tables that actually lost rows.
            if pruned.objects > 0 {
                self.resolutions.clear();
                self.resolution_ids.clear();

                for stored in self.store.resolutions().await? {
                    self.insert_resolution(stored.key, stored.fetched_at, stored.resolution);
                }
            }

            if pruned.branches > 0 {
                self.branches = self.store.branches().await?.into_iter().collect();
            }

            if pruned.model_replies > 0 {
                self.replies = self.store.replies().await?.into_iter().collect();
                self.pastes
                    .retain(|digest, _| self.replies.contains_key(digest));
                self.unanswerable.clear();
            }

            if pruned.transcripts > 0 {
                self.pinned = self.store.pinned_edges().await?;
                self.node_edges = self.store.node_edges().await?;
                self.muted_overlaps = self.store.muted_overlaps().await?.into_iter().collect();
                self.superseded = self
                    .store
                    .superseded_sessions()
                    .await?
                    .into_iter()
                    .collect();
                self.workstream_sessions = self
                    .store
                    .workstream_sessions()
                    .await?
                    .into_iter()
                    .collect();
            }

            if pruned.triage_states > 0 {
                self.triage_states = self
                    .store
                    .triage_states()
                    .await?
                    .into_iter()
                    .map(|t| (t.item_key.clone(), t))
                    .collect();
            }

            if pruned.watch_events > 0 {
                self.watch_events = self
                    .store
                    .raw_watch_events(50)
                    .await?
                    .into_iter()
                    .filter_map(|(_, raw)| serde_json::from_str::<WatchEvent>(&raw).ok())
                    .collect();
            }

            if pruned.readings > 0 {
                self.reviews.load(&self.store).await?;
            }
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
        history_count: usize,
        lease_error: Option<String>,
    ) -> Arc<Snapshot> {
        snapshot.graph.lease_error = lease_error;
        snapshot.graph.history_count = history_count;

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
        snapshot.graph.generated_at = unix_millis(SystemTime::now());
        Arc::new(snapshot)
    }

    /// Brings the graph of open sessions up to date and returns it.
    pub async fn refresh(&mut self) -> Result<Arc<Snapshot>, store::Error> {
        let (raw_sessions, lease_error) = self.discover_raw().await;
        self.last_discovered = Some((raw_sessions.clone(), lease_error.clone()));
        let mut sessions = raw_sessions;
        self.apply_hosted_sessions(&mut sessions);
        let history_count = sessions.iter().filter(|s| self.in_history(s)).count();
        let live: Vec<&DiscoveredSession> = sessions
            .iter()
            .filter(|s| s.liveness == Liveness::Live)
            .collect();
        let shown = vec![true; live.len()];
        self.wanted.clear();
        let snapshot = self
            .build(&live, &shown, LlmPolicy::Ask, RefreshMode::Full)
            .await?;
        self.mark_replies().await?;
        self.prune(&sessions).await?;
        self.forget_closed_sessions();
        Ok(self.finalize_live_snapshot(snapshot, history_count, lease_error))
    }

    /// Rebuilds the live graph immediately from cached discovery and in-memory
    /// curation state without spawning subprocesses, network requests, or disk
    /// scans. Falls back to [`Self::refresh`] if no discovery has run yet.
    pub async fn refresh_cached(&mut self) -> Result<Arc<Snapshot>, store::Error> {
        let Some((mut sessions, lease_error)) = self.last_discovered.clone() else {
            return self.refresh().await;
        };
        self.hosted = self
            .acp
            .as_ref()
            .map(|hub| hub.snapshot())
            .unwrap_or_default();
        self.apply_hosted_sessions(&mut sessions);
        let history_count = sessions.iter().filter(|s| self.in_history(s)).count();
        let live: Vec<&DiscoveredSession> = sessions
            .iter()
            .filter(|s| s.liveness == Liveness::Live)
            .collect();
        let shown = vec![true; live.len()];
        self.wanted.clear();
        let snapshot = self
            .build(&live, &shown, LlmPolicy::Ask, RefreshMode::Cached)
            .await?;
        self.replies_used.clear();
        Ok(self.finalize_live_snapshot(snapshot, history_count, lease_error))
    }

    /// Sessions that are not open and were written within the history window,
    /// newest first. Open sessions take part only as relation targets.
    pub async fn history(&mut self) -> Result<Arc<Snapshot>, store::Error> {
        let (mut sessions, lease_error) = self.discover_raw().await;
        self.apply_hosted_sessions(&mut sessions);
        let participants: Vec<&DiscoveredSession> = sessions
            .iter()
            .filter(|s| s.liveness == Liveness::Live || self.in_history(s))
            .collect();
        let shown: Vec<bool> = participants
            .iter()
            .map(|s| s.liveness != Liveness::Live)
            .collect();
        let mut snapshot = self
            .build(
                &participants,
                &shown,
                LlmPolicy::StoredOnly,
                RefreshMode::Full,
            )
            .await?;
        self.mark_replies().await?;
        self.forget_closed_sessions();
        snapshot.graph.sessions.sort_by(|a, b| {
            (std::cmp::Reverse(a.modified), &a.id).cmp(&(std::cmp::Reverse(b.modified), &b.id))
        });
        snapshot.graph.lease_error = lease_error;
        snapshot.graph.history_count = snapshot.graph.sessions.len();
        snapshot.graph.version = self.version;
        snapshot.graph.generated_at = unix_millis(SystemTime::now());
        Ok(Arc::new(snapshot))
    }

    fn in_history(&self, session: &DiscoveredSession) -> bool {
        session.liveness != Liveness::Live
            && SystemTime::now()
                .duration_since(session.file.modified)
                .is_ok_and(|age| age <= self.cfg.history)
    }

    /// Drops what builds keep of sessions that are not open: the facts of
    /// their transcripts and their assembled metadata. The store keeps the
    /// facts, and a history build reads them back; held in memory, they grew
    /// with every session the history list showed.
    fn forget_closed_sessions(&mut self) {
        let Some((sessions, _)) = &self.last_discovered else {
            return;
        };

        let hosted_ids: HashSet<&str> = self
            .hosted
            .sessions
            .iter()
            .map(|s| s.session.as_str())
            .collect();
        let open: Vec<&DiscoveredSession> = sessions
            .iter()
            .filter(|s| {
                s.liveness == Liveness::Live || hosted_ids.contains(s.head.header.id.as_str())
            })
            .collect();
        let mut ids: HashSet<&str> = open.iter().map(|s| s.head.header.id.as_str()).collect();
        ids.extend(hosted_ids);
        self.last_assembled_meta
            .retain(|id, _| ids.contains(id.as_str()));
        let mut paths: HashSet<&Path> = open.iter().map(|s| s.file.path.as_path()).collect();
        for meta in self.last_assembled_meta.values() {
            paths.extend(meta.subagents.iter().map(PathBuf::as_path));
        }
        self.transcripts
            .retain(|path, _| paths.contains(path.as_path()));
    }

    /// Reads the plans in the open sessions' working trees again, and stores
    /// where the unfinished ones are.
    async fn refresh_plans(
        &mut self,
        participants: &[&DiscoveredSession],
        assembled: &[MergedSession],
    ) -> Result<(), store::Error> {
        let roots: BTreeSet<PathBuf> = assembled
            .iter()
            .filter_map(|parts| parts.worktree.as_ref())
            .map(|worktree| PathBuf::from(&worktree.root))
            .collect();
        let written: Vec<(String, Vec<PathBuf>)> = participants
            .iter()
            .zip(assembled)
            .map(|(session, parts)| {
                (
                    session.head.header.id.clone(),
                    parts.files.iter().map(PathBuf::from).collect(),
                )
            })
            .collect();
        let changes = self
            .plans
            .refresh(&self.cfg.git, &mut self.worktrees, roots, written)
            .await;

        self.store
            .update_plan_files(&changes.remember, &changes.forget, unix_seconds())
            .await
    }

    /// Scans `participants`, relates them, and renders those marked in `shown`.
    async fn build(
        &mut self,
        participants: &[&DiscoveredSession],
        shown: &[bool],
        thinking: LlmPolicy,
        mode: RefreshMode,
    ) -> Result<Snapshot, store::Error> {
        let terminals: Vec<HashMap<PathBuf, String>> = match mode {
            RefreshMode::Full => {
                let roots = self.cfg.roots.clone();
                let loaded = tokio::task::spawn_blocking(move || {
                    roots.iter().map(discover::terminals).collect::<Vec<_>>()
                })
                .await
                .unwrap_or_default();

                if thinking == LlmPolicy::Ask {
                    self.last_terminals.clone_from(&loaded);
                }
                loaded
            }
            RefreshMode::Cached => self.last_terminals.clone(),
        };
        let mut assembled = Vec::new();
        for session in participants {
            assembled.push(self.assemble(session, mode).await?);
        }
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

        if thinking == LlmPolicy::Ask && mode == RefreshMode::Full {
            self.refresh_plans(participants, &assembled).await?;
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

        let discover_prs = thinking == LlmPolicy::Ask;

        if discover_prs {
            wanted.extend(self.plans.threads().cloned());
            // Ensure active watches targeting discovered or manually linked PRs
            // (and forced `evaluate_now` invalidations) are actually polled.
            let has_untargeted_pr_watch = self.watches.values().any(|w| {
                w.status == WatchStatus::Active
                    && w.trigger.subject_uri.is_none()
                    && (w.trigger.on.contains(&WatchEventKind::PrStateChanged)
                        || w.trigger.on.contains(&WatchEventKind::AnyGraphChange))
            });

            for watch in self.watches.values() {
                if watch.status != WatchStatus::Active {
                    continue;
                }

                if let Some(oid) = watch
                    .trigger
                    .subject_uri
                    .as_deref()
                    .and_then(|u| u.strip_prefix("object:"))
                    && let Some(key) = self.resolution_ids.get(oid)
                {
                    wanted.push(key.clone());
                }
            }

            for key in self
                .authored_prs
                .iter()
                .chain(self.review_requested_prs.iter())
            {
                let invalidated = self
                    .resolutions
                    .get(key)
                    .is_some_and(|(fetched_at, _)| *fetched_at == 0);

                if has_untargeted_pr_watch || invalidated {
                    wanted.push(key.clone());
                }
            }

            for edge in &self.node_edges {
                for uri in [&edge.a_uri, &edge.b_uri] {
                    if let Some(oid) = uri.strip_prefix("object:")
                        && let Some(key) = self.resolution_ids.get(oid)
                    {
                        let invalidated = self
                            .resolutions
                            .get(key)
                            .is_some_and(|(fetched_at, _)| *fetched_at == 0);

                        if has_untargeted_pr_watch || invalidated {
                            wanted.push(key.clone());
                        }
                    }
                }
            }
        }

        if mode == RefreshMode::Full {
            self.resolve(wanted, wanted_branches, discover_prs).await?;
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
        let mut detail_cache: HashMap<ObjectKey, ObjectDetail> = HashMap::new();
        let mut narrations = Vec::new();
        for (index, (session, parts)) in participants.iter().zip(&mut assembled).enumerate() {
            let mut strong = Vec::new();
            let mut linked = Vec::new();
            for (key, edge) in &parts.edges {
                let strongly = edge.kind >= EdgeKind::Viewed;
                if strongly || named[index].contains(key) {
                    let hint = hints.get(key).copied().or(edge.hint);
                    let detail = detail_cache
                        .entry(key.clone())
                        .or_insert_with(|| self.object_detail(key, hint, inferences.get(key)));
                    linked.push(Linked::of(key, edge, detail));

                    if strongly {
                        strong.push((key.canonical(), detail.view.label.clone()));
                    }
                }
            }
            let asking = if shown[index] {
                thinking
            } else {
                LlmPolicy::StoredOnly
            };
            narrations.push(self.narrate(session, &strong, asking));
            let main = self.main_objects(session, linked, asking);
            for (key, edge) in &mut parts.edges {
                edge.main = main.contains(key);
            }
        }

        if thinking == LlmPolicy::Ask {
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
                    source.kind == RecordKind::PullRequest
                        && matches!(source.state, Some(State::Open | State::Draft) | None)
                }
                _ => hints.get(key).copied().or(edge_hint) == Some(KindHint::PullRequest),
            }
        };

        let subjects: Vec<SessionInput<'_>> = participants
            .iter()
            .zip(&assembled)
            .map(|(session, parts)| SessionInput {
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
        let narrations_pending = narrations.iter().any(|n| n.pending);

        for related in &mut relations {
            related.sort_by_key(|(index, _)| *index);
        }

        let mut views = Vec::new();
        let mut details: BTreeMap<String, ObjectDetail> = BTreeMap::new();
        let mut sightings: BTreeMap<String, Vec<SightingRef>> = BTreeMap::new();
        let mut transcripts = BTreeMap::new();
        let mut session_prompts: BTreeMap<String, Vec<String>> = BTreeMap::new();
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
                    terminals
                        .get(session.file.root)
                        .and_then(|map| map.get(&session.file.path))
                        .cloned()
                })
                .flatten();
            let view = self.session_view(session, &parts, narrations[index].clone(), tty, related);

            if let Some(facts) = self.facts(session)
                && !facts.recent_prompts.is_empty()
            {
                session_prompts.insert(view.id.clone(), facts.recent_prompts.clone());
            }

            for (key, edge) in parts.edges {
                let id = key.id();
                let hint = hints.get(&key).copied().or(edge.hint);
                let detail = details.entry(id.clone()).or_insert_with(|| {
                    detail_cache
                        .remove(&key)
                        .unwrap_or_else(|| self.object_detail(&key, hint, inferences.get(&key)))
                });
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
        if thinking == LlmPolicy::Ask {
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
                        && let Some(key) = self.resolution_ids.get(oid)
                    {
                        details.insert(
                            oid.to_owned(),
                            self.object_detail(key, hints.get(key).copied(), inferences.get(key)),
                        );
                    }
                }
            }
        }

        let all_shown_overlaps: Vec<OverlapView> = raw_overlaps
            .iter()
            .filter(|ov| shown[ov.a] && shown[ov.b])
            .map(|ov| OverlapView {
                sessions: [
                    participants[ov.a].head.header.id.clone(),
                    participants[ov.b].head.header.id.clone(),
                ],
                severity: ov.severity,
                details: ov.details.clone(),
            })
            .collect();
        let overlaps: Vec<OverlapView> = all_shown_overlaps
            .iter()
            .filter(|ov| {
                let pair = if ov.sessions[0] <= ov.sessions[1] {
                    [ov.sessions[0].clone(), ov.sessions[1].clone()]
                } else {
                    [ov.sessions[1].clone(), ov.sessions[0].clone()]
                };
                !self.muted_overlaps.contains(&pair)
            })
            .cloned()
            .collect();
        let shown_ids: HashSet<&str> = views.iter().map(|v| v.id.as_str()).collect();
        let muted_overlaps: Vec<[String; 2]> = self
            .muted_overlaps
            .iter()
            .filter(|pair| {
                shown_ids.contains(pair[0].as_str()) && shown_ids.contains(pair[1].as_str())
            })
            .cloned()
            .collect();
        let pending_permissions = if thinking == LlmPolicy::Ask {
            self.hosted
                .permissions
                .iter()
                .filter(|p| !self.orchestrator_sessions.contains_key(&p.session))
                .cloned()
                .collect()
        } else {
            Vec::new()
        };
        let reviews = self.reviews.published();
        let review_queue = if thinking == LlmPolicy::Ask {
            self.reviews.entries(&views)
        } else {
            Vec::new()
        };
        let now_ms = unix_millis(SystemTime::now());
        let project_ctx = ProjectContext {
            details: &details,
            overlaps: &overlaps,
            review_queue: &review_queue,
            pending_permissions: &pending_permissions,
            now_ms,
        };

        // Build durable projects first, then compile all remaining live
        // sessions and eligible open PRs into a smaller set of projects.
        let (mut projects, projects_pending) = if thinking == LlmPolicy::Ask {
            let mut claimed_sessions: HashSet<String> = HashSet::new();
            let mut claimed_prs: HashSet<String> = HashSet::new();
            let mut out: Vec<ProjectView> = Vec::new();
            let view_by_id: HashMap<&str, &SessionView> =
                views.iter().map(|v| (v.id.as_str(), v)).collect();

            for record in self.projects.values() {
                let mut member_sessions: Vec<&SessionView> = Vec::new();
                let mut member_prs: Vec<&ObjectDetail> = Vec::new();
                let mut ws_summaries: Vec<&str> = Vec::new();

                for (wid, dws) in &self.durable_workstreams {
                    if dws.project_id.as_deref() != Some(record.id.as_str()) {
                        continue;
                    }

                    if let Some(ref s) = dws.summary {
                        ws_summaries.push(s.as_str());
                    }

                    for (sid, assigned_wid) in &self.workstream_sessions {
                        if assigned_wid == wid
                            && let Some(&sv) = view_by_id.get(sid.as_str())
                            && sv.liveness == Liveness::Live
                            && sv.superseded_by.is_none()
                            && claimed_sessions.insert(sv.id.clone())
                        {
                            member_sessions.push(sv);

                            for edge in &sv.objects {
                                if edge.kind >= EdgeKind::Viewed
                                    && let Some(detail) = details.get(&edge.object)
                                    && detail.view.kind == ObjectKind::PullRequest
                                    && matches!(
                                        detail.view.state,
                                        StateView::Open | StateView::Draft | StateView::Unknown
                                    )
                                    && claimed_prs.insert(detail.view.id.clone())
                                {
                                    member_prs.push(detail);
                                }
                            }
                        }
                    }
                }

                let summary = (!ws_summaries.is_empty()).then(|| ws_summaries.join(" "));
                out.push(build_project_view(
                    ProjectMeta {
                        id: record.id.clone(),
                        name: record.name.clone(),
                        summary,
                        hue: record.hue.clone(),
                        durable: true,
                        inferred: false,
                        status_hint: None,
                        llm_next_step: None,
                        created_at: Some(record.created_at),
                        updated_at: Some(record.updated_at),
                    },
                    &member_sessions,
                    &member_prs,
                    &project_ctx,
                ));
            }

            let mut eligible_sessions: Vec<&SessionView> = views
                .iter()
                .filter(|v| {
                    v.liveness == Liveness::Live
                        && v.superseded_by.is_none()
                        && !claimed_sessions.contains(&v.id)
                })
                .collect();
            eligible_sessions.sort_by(|a, b| a.id.cmp(&b.id));
            let eligible_session_ids: HashSet<&str> =
                eligible_sessions.iter().map(|s| s.id.as_str()).collect();

            let mut eligible_prs: Vec<&ObjectDetail> = details
                .values()
                .filter(|d| {
                    if d.view.kind != ObjectKind::PullRequest
                        || !matches!(
                            d.view.state,
                            StateView::Open | StateView::Draft | StateView::Unknown
                        )
                        || claimed_prs.contains(&d.view.id)
                    {
                        return false;
                    }

                    let linked_by_live = d.sessions.iter().any(|os| {
                        os.kind >= EdgeKind::Viewed
                            && eligible_session_ids.contains(os.session.as_str())
                    });

                    d.view.authored || linked_by_live
                })
                .collect();
            eligible_prs.sort_by(|a, b| a.key.cmp(&b.key));

            let (compiled, pending) = self.compile_projects(
                &eligible_sessions,
                &eligible_prs,
                &all_shown_overlaps,
                &project_ctx,
                narrations_pending,
            );

            if eligible_sessions.is_empty() && eligible_prs.is_empty() {
                self.last_compiled_projects.clear();
            } else if !pending {
                self.last_compiled_projects =
                    compiled.iter().filter(|p| p.inferred).cloned().collect();
            }

            out.extend(compiled);
            let mut out = self.plans.anchor(out, &view_by_id, &project_ctx, |key| {
                self.resolutions.get(key).map(|(_, resolution)| resolution)
            });

            for proj in &mut out {
                if let Some(ov) = self.entity_overrides.get(&format!("project:{}", proj.id)) {
                    if let Some(ref title) = ov.title {
                        proj.name.clone_from(title);
                        proj.inferred = false;
                    }

                    if let Some(ref summary) = ov.summary {
                        proj.summary = Some(summary.clone());
                    }

                    if let Some(phase) = ov.phase {
                        proj.phase = phase;
                    }

                    if let Some(ref reason) = ov.phase_reason {
                        proj.phase_reason = Some(reason.clone());
                    }

                    if let Some(ref next_step) = ov.next_step {
                        proj.next_step = Some(next_step.clone());
                    }

                    if let Some(ref hue) = ov.hue {
                        proj.hue = Some(hue.clone());
                    }
                }
            }

            (out, pending)
        } else {
            (Vec::new(), false)
        };

        // Add model-inferred project membership to session relations &
        // metadata.
        let view_idx: HashMap<String, usize> = views
            .iter()
            .enumerate()
            .map(|(i, v)| (v.id.clone(), i))
            .collect();

        for proj in &projects {
            for sid in &proj.sessions {
                if let Some(&i) = view_idx.get(sid) {
                    views[i].project_id = Some(proj.id.clone());
                    views[i].project = Some(proj.name.clone());
                }
            }

            if proj.inferred && proj.sessions.len() >= 2 {
                for sid in &proj.sessions {
                    let Some(&i) = view_idx.get(sid) else {
                        continue;
                    };

                    for other_id in &proj.sessions {
                        if other_id == sid {
                            continue;
                        }

                        let Some(&j) = view_idx.get(other_id) else {
                            continue;
                        };

                        let other_title = views[j].title.clone();
                        let other_live = views[j].liveness == Liveness::Live;
                        let reason = Reason::Project {
                            name: proj.name.clone(),
                        };

                        match views[i]
                            .related
                            .iter_mut()
                            .find(|rel| rel.session == *other_id)
                        {
                            Some(rel) => {
                                if !rel.reasons.contains(&reason) {
                                    rel.reasons.push(reason);
                                }
                            }
                            None => views[i].related.push(Related {
                                session: other_id.clone(),
                                title: other_title,
                                live: other_live,
                                reasons: vec![reason],
                            }),
                        }
                    }

                    views[i].related.sort_by(|a, b| a.session.cmp(&b.session));
                }
            }
        }

        // Keep muted overlaps when clustering deterministic workstreams so muting a
        // noisy warning between intentionally paired sessions does not split them apart.
        let mut workstreams = build_workstreams(
            &views,
            &details,
            &projects,
            &all_shown_overlaps,
            &self.durable_workstreams,
            &self.workstream_sessions,
        );

        for ws in &mut workstreams {
            if let Some(ov) = self.entity_overrides.get(&format!("workstream:{}", ws.id)) {
                if let Some(ref title) = ov.title {
                    ws.name.clone_from(title);
                }

                if let Some(ref summary) = ov.summary {
                    ws.summary = Some(summary.clone());
                }

                if let Some(ref note) = ov.note {
                    ws.decisions = Some(note.clone());
                }
            }
        }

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
                && matches!(v.activity, Activity::WaitingOnUser | Activity::Idle)
            {
                let item_key = format!("session:{}", v.id);
                let digest = format!("{:?}:{}", v.activity, v.modified);
                let dismissed = self
                    .triage_states
                    .get(&item_key)
                    .is_some_and(|t| t.state_digest == digest);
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
        // Keep each workstream's and project's session list in the same display
        // order.
        let order: HashMap<&str, usize> = views
            .iter()
            .enumerate()
            .map(|(i, v)| (v.id.as_str(), i))
            .collect();
        let modified_of: HashMap<&str, u64> =
            views.iter().map(|v| (v.id.as_str(), v.modified)).collect();

        for ws in &mut workstreams {
            ws.sessions
                .sort_by_key(|sid| order.get(sid.as_str()).copied().unwrap_or(usize::MAX));
        }

        for proj in &mut projects {
            proj.sessions
                .sort_by_key(|sid| order.get(sid.as_str()).copied().unwrap_or(usize::MAX));
        }

        projects.sort_by(|a, b| {
            let proj_recency = |p: &ProjectView| -> u64 {
                p.sessions
                    .iter()
                    .filter_map(|sid| modified_of.get(sid.as_str()).copied())
                    .max()
                    .unwrap_or(0)
            };
            let rank = |p: &ProjectView| {
                (
                    !p.durable,
                    if p.durable {
                        ProjectPhase::NeedsYou
                    } else {
                        p.phase
                    },
                    if p.durable {
                        0usize
                    } else {
                        usize::MAX - p.attention
                    },
                    if p.durable {
                        0u64
                    } else {
                        u64::MAX - proj_recency(p)
                    },
                )
            };

            rank(a)
                .cmp(&rank(b))
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.id.cmp(&b.id))
        });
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

        if thinking == LlmPolicy::Ask {
            self.last_workstreams.clone_from(&workstreams);
        }

        let mut objects: Vec<ObjectView> = details.values().map(|d| d.view.clone()).collect();
        objects.sort_by(|a, b| (&a.label, &a.id).cmp(&(&b.label, &b.id)));
        // Also discover idle sibling worktrees of active repos so discovered PRs
        // immediately link to their checked-out local worktrees via `CheckedOutIn`.
        let mut extra_worktrees = Vec::new();

        if thinking == LlmPolicy::Ask {
            match mode {
                RefreshMode::Full => {
                    let mut seen_roots: HashSet<String> = HashSet::new();
                    let mut probe_roots: Vec<String> = Vec::new();
                    for v in &views {
                        if let Some(ref wt) = v.worktree
                            && seen_roots.insert(wt.path.clone())
                        {
                            probe_roots.push(wt.path.clone());
                        }
                    }
                    let mut sibling_paths: BTreeSet<String> = BTreeSet::new();
                    for root in &probe_roots {
                        for sib in self.worktrees.list_siblings(&self.cfg.git, root).await {
                            if !seen_roots.contains(&sib) {
                                sibling_paths.insert(sib);
                            }
                        }
                    }
                    for sib in sibling_paths {
                        if let Some(wt) = self.worktrees.probe(&self.cfg.git, &sib, true).await {
                            extra_worktrees.push(wt);
                        }
                    }
                    self.last_extra_worktrees.clone_from(&extra_worktrees);
                }
                RefreshMode::Cached => {
                    extra_worktrees.clone_from(&self.last_extra_worktrees);
                }
            }
        }
        let artifact_nodes = match mode {
            RefreshMode::Full => {
                let views_cloned = views.clone();
                let transcripts_cloned = transcripts.clone();
                let written_cloned = written.clone();
                let home_cloned = self.cfg.home.clone();
                let mut title_cache = if thinking == LlmPolicy::Ask {
                    std::mem::take(&mut self.artifact_titles)
                } else {
                    self.artifact_titles.clone()
                };
                let (collected, updated_titles) = tokio::task::spawn_blocking(move || {
                    let collected = artifact::collect_artifacts(
                        &views_cloned,
                        &transcripts_cloned,
                        &written_cloned,
                        &home_cloned,
                        &mut title_cache,
                    );

                    (collected, title_cache)
                })
                .await
                .unwrap_or_default();

                if thinking == LlmPolicy::Ask {
                    self.artifact_titles = updated_titles;
                    self.last_artifacts.clone_from(&collected);
                }
                collected
            }
            RefreshMode::Cached => {
                let session_ws: HashMap<&str, Option<&str>> = views
                    .iter()
                    .map(|v| (v.id.as_str(), v.workstream_id.as_deref()))
                    .collect();
                let mut cached = self.last_artifacts.clone();
                for art in cached.values_mut() {
                    art.workstream_id = art
                        .sessions
                        .iter()
                        .find_map(|sid| session_ws.get(sid.as_str()).copied().flatten())
                        .map(str::to_owned);
                }
                cached
            }
        };
        let canon = match mode {
            RefreshMode::Full => {
                let mut wt_roots: Vec<PathBuf> = Vec::new();
                let mut needed: HashSet<String> = HashSet::new();

                for v in &views {
                    if let Some(ref wt) = v.worktree {
                        wt_roots.push(PathBuf::from(&wt.path));
                        needed.insert(wt.path.clone());
                    }
                }
                for wt in &extra_worktrees {
                    wt_roots.push(PathBuf::from(&wt.root));
                    needed.insert(wt.root.clone());
                }
                for art in artifact_nodes.values() {
                    let p = Path::new(&art.path);

                    if !wt_roots.iter().any(|r| p.starts_with(r)) {
                        needed.insert(art.path.clone());
                    }
                }
                for files in written.values() {
                    for abs in files {
                        let p = Path::new(abs);

                        if !wt_roots.iter().any(|r| p.starts_with(r)) {
                            needed.insert(abs.clone());
                        }
                    }
                }

                let mut map: HashMap<String, PathBuf> = HashMap::with_capacity(needed.len());
                let mut missing: Vec<String> = Vec::new();

                for raw in needed {
                    if let Some(cached) = self.last_canon.get(&raw) {
                        map.insert(raw, cached.clone());
                    } else {
                        missing.push(raw);
                    }
                }

                if !missing.is_empty() {
                    let resolved = tokio::task::spawn_blocking(move || {
                        let mut out = Vec::with_capacity(missing.len());

                        for raw in missing {
                            if let Ok(canon_path) = std::fs::canonicalize(&raw) {
                                out.push((raw, canon_path));
                            }
                        }

                        out
                    })
                    .await
                    .unwrap_or_default();

                    for (raw, canon_path) in resolved {
                        map.insert(raw, canon_path);
                    }
                }

                if thinking == LlmPolicy::Ask {
                    self.last_canon.clone_from(&map);
                }

                map
            }
            RefreshMode::Cached => self.last_canon.clone(),
        };
        let worktree_nodes =
            build_worktree_nodes(&views, &extra_worktrees, &written, &self.cfg.home, &canon);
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
        let (watches, watch_events) = if thinking == LlmPolicy::Ask {
            let mut ws: Vec<Watch> = self.watches.values().cloned().collect();
            ws.sort_by(|a, b| {
                (std::cmp::Reverse(a.created_at), &a.id)
                    .cmp(&(std::cmp::Reverse(b.created_at), &b.id))
            });
            (ws, self.watch_events.iter().take(30).cloned().collect())
        } else {
            (Vec::new(), Vec::new())
        };
        let inbox = if thinking == LlmPolicy::Ask {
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
        let catch_up = if thinking == LlmPolicy::Ask {
            build_catch_up(
                &views,
                &details,
                &projects,
                &overlaps,
                &pending_permissions,
                &review_queue,
                &self.triage_states,
                now_ms,
            )
        } else {
            CatchUpView::default()
        };
        let edges = build_graph_edges(
            &views,
            &details,
            &worktree_list,
            &artifact_list,
            &workstreams,
            &projects,
            &overlaps,
            &self.node_edges,
            &canon,
        );
        let mut all_suggestions: Vec<SuggestionRecord> =
            self.suggestions.values().cloned().collect();
        all_suggestions.sort_by(|a, b| {
            a.bucket
                .cmp(&b.bucket)
                .then_with(|| b.updated_at.cmp(&a.updated_at))
                .then_with(|| a.id.cmp(&b.id))
        });
        let open_suggestions: Vec<SuggestionRecord> = if thinking == LlmPolicy::Ask {
            all_suggestions
                .iter()
                .filter(|s| s.status == SuggestionStatus::Open)
                .cloned()
                .collect()
        } else {
            Vec::new()
        };
        let entity_overrides = if thinking == LlmPolicy::Ask {
            self.entity_overrides.clone()
        } else {
            BTreeMap::new()
        };
        let dashboard_overridden: Vec<String> = if thinking == LlmPolicy::Ask {
            self.project_dashboard_overrides.keys().cloned().collect()
        } else {
            Vec::new()
        };

        Ok(Snapshot {
            graph: Graph {
                version: 0,
                generated_at: 0,
                lease_error: None,
                history_count: 0,
                history_days: self.cfg.history.as_secs() / (24 * 60 * 60),
                projects,
                projects_pending,
                catch_up,
                workstreams,
                overlaps,
                muted_overlaps,
                pending_permissions,
                inbox,
                worktrees: worktree_list,
                artifacts: artifact_list,
                watches,
                watch_events,
                review_queue,
                review_seq: reviews.seq,
                dashboard_seq: self.dashboard_seq,
                suggestions: open_suggestions,
                entity_overrides,
                dashboard_overridden,
                sessions: views,
                objects,
                edges,
            },
            details,
            sightings,
            worktrees: worktree_nodes,
            artifacts: artifact_nodes,
            transcripts,
            session_prompts,
            written,
            reviews,
            dashboard_overrides: self.project_dashboard_overrides.clone(),
            all_suggestions,
            graph_json: OnceLock::new(),
        })
    }

    /// Marks ACP-hosted sessions live and adds newly spawned ACP sessions whose
    /// transcript files have not yet been flushed to disk.
    fn apply_hosted_sessions(&self, sessions: &mut Vec<DiscoveredSession>) {
        // Dedicated orchestrator threads stay isolated from regular coding
        // sessions so they never pollute Projects, Overlaps, or Close-Out.
        sessions.retain(|s| !self.orchestrator_sessions.contains_key(&s.head.header.id));
        let acp_hosted: BTreeMap<String, acp::AcpSessionView> = self
            .hosted
            .sessions
            .iter()
            .filter(|s| !s.orchestrator && !self.orchestrator_sessions.contains_key(&s.session))
            .map(|s| (s.session.clone(), s.clone()))
            .collect();
        for sess in sessions.iter_mut() {
            if acp_hosted.contains_key(&sess.head.header.id) {
                sess.liveness = Liveness::Live;
            }
        }
        // Include brand-new ACP sessions before their first transcript flush.
        for (id, hosted) in acp_hosted {
            if sessions.iter().any(|s| s.head.header.id == id) {
                continue;
            }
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
            sessions.push(DiscoveredSession {
                file: SessionFile {
                    root: root_idx,
                    path: self
                        .cfg
                        .state_dir
                        .join(format!("acp-{}.virtual", id.replace(':', "_"))),
                    modified,
                    size: 0,
                },
                head: SessionHead {
                    header: Header {
                        id,
                        version: 1,
                        cwd: hosted.cwd,
                        created: None,
                        parent_session: None,
                        continuation_of: None,
                    },
                    title: None,
                },
                liveness: Liveness::Live,
            });
        }
    }

    /// Lists sessions across all configured roots and queries each harness for
    /// open sessions, without overlaying ACP-hosted sessions. A failed omp
    /// lease query leaves leased sessions with unknown liveness and returns the
    /// reason.
    async fn discover_raw(&mut self) -> (Vec<DiscoveredSession>, Option<String>) {
        self.hosted = self
            .acp
            .as_ref()
            .map(|hub| hub.snapshot())
            .unwrap_or_default();
        let roots = self.cfg.roots.clone();
        let (sidecar_stamps, files) = tokio::task::spawn_blocking(move || {
            let stamps: Vec<Option<(SystemTime, u64)>> = roots
                .iter()
                .map(|r| {
                    let path = match r.harness {
                        HarnessKind::Antigravity => Some(r.base.join("history.jsonl")),
                        HarnessKind::Gemini => Some(r.base.join("projects.json")),
                        _ => None,
                    }?;
                    let meta = std::fs::metadata(path).ok()?;
                    Some((meta.modified().unwrap_or(UNIX_EPOCH), meta.len()))
                })
                .collect();
            let files = discover::session_files(&roots);
            (stamps, files)
        })
        .await
        .unwrap_or_default();
        let present: HashSet<&PathBuf> = files.iter().map(|f| &f.path).collect();
        self.heads.retain(|path, _| present.contains(path));
        // A transcript whose file is gone is dropped by `scan`.

        struct HeadToRead {
            root_idx: usize,
            harness: HarnessKind,
            path: PathBuf,
            modified: SystemTime,
            size: u64,
            sidecar: Option<(SystemTime, u64)>,
        }
        // Read any uncached or modified session headers off the Tokio worker thread.
        let mut to_read: Vec<HeadToRead> = Vec::new();

        for file in &files {
            let harness = self.cfg.roots[file.root].harness;
            let sidecar = sidecar_stamps.get(file.root).copied().flatten();
            let cached = self.heads.get(&file.path);
            let sidecar_changed = matches!(harness, HarnessKind::Antigravity | HarnessKind::Gemini)
                && cached.is_some_and(|c| {
                    c.sidecar != sidecar
                        && c.head
                            .as_ref()
                            .is_some_and(|h| h.header.cwd.trim().is_empty())
                });

            if cached.is_none_or(|c| c.modified != file.modified || c.size != file.size)
                || sidecar_changed
            {
                to_read.push(HeadToRead {
                    root_idx: file.root,
                    harness,
                    path: file.path.clone(),
                    modified: file.modified,
                    size: file.size,
                    sidecar,
                });
            }
        }
        if !to_read.is_empty() {
            let needed_roots: HashSet<usize> = to_read
                .iter()
                .filter(|item| {
                    matches!(item.harness, HarnessKind::Antigravity | HarnessKind::Gemini)
                })
                .map(|item| item.root_idx)
                .collect();
            let roots_for_index = self.cfg.roots.clone();
            let loaded_heads = tokio::task::spawn_blocking(move || {
                let mut indices: HashMap<usize, RootIndex> = HashMap::new();

                for root_idx in needed_roots {
                    if let Some(root) = roots_for_index.get(root_idx) {
                        indices.insert(root_idx, RootIndex::load(root.harness, &root.base));
                    }
                }

                let empty_index = RootIndex::default();

                to_read
                    .into_iter()
                    .filter_map(|item| {
                        let index = indices.get(&item.root_idx).unwrap_or(&empty_index);

                        match discover::read_head_for(item.harness, &item.path, index) {
                            Ok(head) => Some((
                                item.path,
                                CachedHead {
                                    modified: item.modified,
                                    size: item.size,
                                    sidecar: item.sidecar,
                                    head,
                                },
                            )),
                            Err(err) => {
                                eprintln!("cannot read {}: {err}", item.path.display());
                                None
                            }
                        }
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
        let mut by_id: BTreeMap<String, (SessionFile, SessionHead)> = BTreeMap::new();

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

        let leased: Vec<&str> = by_id
            .iter()
            .filter(|(_, (file, _))| self.cfg.roots[file.root].leased)
            .map(|(id, _)| id.as_str())
            .collect();
        let has_harness = |wanted: HarnessKind| {
            by_id
                .values()
                .any(|(file, _)| self.cfg.roots[file.root].harness == wanted)
        };
        let check_claude = has_harness(HarnessKind::Claude);
        let agy_dirs: Vec<PathBuf> = if has_harness(HarnessKind::Antigravity) {
            self.cfg
                .roots
                .iter()
                .filter(|r| r.harness == HarnessKind::Antigravity)
                .map(|r| r.base.join("presence"))
                .collect()
        } else {
            Vec::new()
        };
        let transcript_lsof_roots: Vec<(usize, PathBuf)> = self
            .cfg
            .roots
            .iter()
            .enumerate()
            .filter(|(root_idx, root)| {
                matches!(root.harness, HarnessKind::Codex | HarnessKind::Gemini)
                    && by_id.values().any(|(f, _)| f.root == *root_idx)
            })
            .map(|(root_idx, root)| (root_idx, root.sessions.clone()))
            .collect();
        let omp_bin = self.cfg.omp.clone();
        let claude_bin = self.cfg.claude.clone();
        let lsof_bin = self.cfg.lsof.clone();

        let omp_fut = async {
            if leased.is_empty() {
                Ok(HashSet::new())
            } else {
                discover::held_leases(&omp_bin, &leased).await
            }
        };
        let claude_fut = async {
            if check_claude {
                Some(harness::active_claude_sessions(&claude_bin).await)
            } else {
                None
            }
        };
        let agy_fut = async {
            if agy_dirs.is_empty() {
                return None;
            }
            let mut set = tokio::task::JoinSet::new();
            for dir in agy_dirs {
                let lsof = lsof_bin.clone();
                set.spawn(async move { harness::open_files_in_dir(&lsof, &dir, false).await });
            }
            let mut ids = HashSet::new();
            let mut err_out = None;
            while let Some(joined) = set.join_next().await {
                match joined {
                    Ok(Ok(paths)) => {
                        for path in paths {
                            if path.extension().is_some_and(|e| e == "lock")
                                && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
                            {
                                ids.insert(HarnessKind::Antigravity.format_id(stem));
                            }
                        }
                    }
                    Ok(Err(err)) => err_out = Some(err),
                    Err(err) => err_out = Some(err.to_string()),
                }
            }
            Some(match err_out {
                Some(err) if ids.is_empty() => Err(err),
                _ => Ok(ids),
            })
        };
        let transcript_lsof_fut = async {
            let mut set = tokio::task::JoinSet::new();
            for (root_idx, dir) in transcript_lsof_roots {
                let lsof = lsof_bin.clone();
                set.spawn(async move {
                    let res = harness::open_files_in_dir(&lsof, &dir, true).await;
                    (root_idx, res)
                });
            }
            let mut out = HashMap::new();
            while let Some(joined) = set.join_next().await {
                if let Ok((root_idx, res)) = joined {
                    out.insert(root_idx, res);
                }
            }
            out
        };

        let (held, claude_live, agy_live_ids, open_transcript_paths) =
            tokio::join!(omp_fut, claude_fut, agy_fut, transcript_lsof_fut);
        let lease_error = held.as_ref().err().cloned();

        let sessions: Vec<DiscoveredSession> = by_id
            .into_iter()
            .map(|(id, (file, head))| {
                let root = &self.cfg.roots[file.root];
                let liveness = match root.harness {
                    HarnessKind::Omp | HarnessKind::Pi => match (&held, root.leased) {
                        (Ok(held), true) if held.contains(&id) => Liveness::Live,
                        (Ok(_), true) => Liveness::NotLive,
                        (Err(_), true) | (_, false) => Liveness::Unknown,
                    },
                    HarnessKind::Claude => match &claude_live {
                        Some(Ok(live)) if live.contains(&id) => Liveness::Live,
                        Some(Ok(_)) => Liveness::NotLive,
                        Some(Err(_)) | None => Liveness::Unknown,
                    },
                    HarnessKind::Antigravity => match &agy_live_ids {
                        Some(Ok(live)) if live.contains(&id) => Liveness::Live,
                        Some(Ok(_)) => Liveness::NotLive,
                        Some(Err(_)) | None => Liveness::Unknown,
                    },
                    HarnessKind::Codex | HarnessKind::Gemini => {
                        match open_transcript_paths.get(&file.root) {
                            Some(Ok(open)) if open.contains(&file.path) => Liveness::Live,
                            Some(Ok(_)) => Liveness::NotLive,
                            Some(Err(_)) | None => Liveness::Unknown,
                        }
                    }
                };

                DiscoveredSession {
                    file,
                    head,
                    liveness,
                }
            })
            .collect();

        (sessions, lease_error)
    }

    /// Scans a session's transcripts and merges their facts.
    async fn assemble(
        &mut self,
        session: &DiscoveredSession,
        mode: RefreshMode,
    ) -> Result<MergedSession, store::Error> {
        let harness = self.cfg.roots[session.file.root].harness;
        let header = &session.head.header;
        let id = &header.id;
        let (worktree, repository, subagents) = match mode {
            RefreshMode::Full => {
                let is_live = session.liveness == Liveness::Live;
                let worktree = self
                    .worktrees
                    .probe(&self.cfg.git, &header.cwd, is_live)
                    .await;
                let repository = worktree.as_ref().and_then(|wt| wt.repository.clone());
                let subagents = match harness {
                    HarnessKind::Omp | HarnessKind::Pi | HarnessKind::Claude => {
                        let path = session.file.path.clone();
                        tokio::task::spawn_blocking(move || discover::subagent_transcripts(&path))
                            .await
                            .unwrap_or_default()
                    }
                    HarnessKind::Antigravity | HarnessKind::Gemini | HarnessKind::Codex => {
                        Vec::new()
                    }
                };
                self.scan(
                    harness,
                    &session.file.path,
                    id,
                    repository.as_deref(),
                    &header.cwd,
                    true,
                    Some((session.file.modified, session.file.size)),
                )
                .await?;
                for path in &subagents {
                    self.scan(
                        harness,
                        path,
                        id,
                        repository.as_deref(),
                        &header.cwd,
                        false,
                        None,
                    )
                    .await?;
                }
                self.last_assembled_meta.insert(
                    id.clone(),
                    CachedSessionMeta {
                        repository: repository.clone(),
                        worktree: worktree.clone(),
                        subagents: subagents.clone(),
                    },
                );
                (worktree, repository, subagents)
            }
            RefreshMode::Cached => match self.last_assembled_meta.get(id).cloned() {
                Some(meta) => (meta.worktree, meta.repository, meta.subagents),
                None => (None, None, Vec::new()),
            },
        };

        let mut edges: BTreeMap<ObjectKey, MergedEdge> = BTreeMap::new();
        let mut files = BTreeSet::new();
        for path in std::iter::once(&session.file.path).chain(&subagents) {
            let Some(loaded) = self.transcripts.get(path) else {
                continue;
            };
            files.extend(loaded.facts.files_written.iter().cloned());
            for facts in &loaded.facts.edges {
                let merged = edges
                    .entry(facts.key.clone())
                    .or_insert_with(|| MergedEdge::of(facts.kind));
                merged.kind = merged.kind.max(facts.kind);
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

        let branch = match mode {
            RefreshMode::Full => {
                self.record_branch(
                    session,
                    worktree.as_ref().and_then(|wt| wt.sample.branch.as_deref()),
                )
                .await?
            }
            RefreshMode::Cached => worktree
                .as_ref()
                .and_then(|wt| wt.sample.branch.clone())
                .or_else(|| self.branches.get(id).cloned()),
        };

        Ok(MergedSession {
            repository,
            branch,
            worktree,
            subagents: subagents.len(),
            edges,
            files,
        })
    }

    /// Brings one transcript's facts up to date, reading only what was
    /// appended. `session_id` is the session the transcript belongs to.
    #[expect(
        clippy::too_many_arguments,
        reason = "scan accepts optional pre-stat metadata from discovery to avoid redundant syscalls"
    )]
    async fn scan(
        &mut self,
        harness: HarnessKind,
        path: &Path,
        session_id: &str,
        default_repo: Option<&str>,
        cwd: &str,
        human: bool,
        known_meta: Option<(SystemTime, u64)>,
    ) -> Result<(), store::Error> {
        let (modified, size) = match known_meta {
            Some((m, s)) => {
                // Virtual ACP sessions have size 0 and no file on disk yet.
                if s == 0
                    && path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.ends_with(".virtual"))
                {
                    self.transcripts.remove(path);
                    return Ok(());
                }

                (m, s)
            }
            None => {
                let meta_path = path.to_path_buf();

                let Ok(Ok(meta)) =
                    tokio::task::spawn_blocking(move || std::fs::metadata(&meta_path)).await
                else {
                    self.transcripts.remove(path);
                    return Ok(());
                };

                (meta.modified().unwrap_or(UNIX_EPOCH), meta.len())
            }
        };
        let stored_path = path.to_str();
        let now = unix_seconds();

        if self
            .transcripts
            .get(path)
            .is_some_and(|l| l.modified == modified && l.size == size)
        {
            if let Some(stored_path) = stored_path
                && mark_due(self.marked.transcripts.get(path), now)
            {
                let used = CacheKey::Transcript {
                    path: stored_path,
                    session_id,
                };
                self.store.mark_used(used, now).await?;
                self.marked.transcripts.insert(path.to_owned(), now);
            }

            return Ok(());
        }

        let had_in_memory = self.transcripts.remove(path);
        let (previous, had_stored) = match had_in_memory {
            Some(loaded) => (Some(loaded), true),
            None => match stored_path {
                Some(stored_path) => match self.store.facts(stored_path).await? {
                    Some(facts) => (
                        Some(CachedFacts {
                            modified,
                            size,
                            facts,
                        }),
                        true,
                    ),
                    None => (None, false),
                },
                None => (None, false),
            },
        };
        let before = previous.as_ref().map(|loaded| loaded.facts.cursor.clone());
        let scan_path = path.to_path_buf();
        let scan_repo = default_repo.map(str::to_owned);
        let scan_cwd = cwd.to_owned();
        let prev_facts = previous.as_ref().map(|loaded| loaded.facts.clone());
        let facts = match tokio::task::spawn_blocking(move || {
            let context = Context {
                default_repo: scan_repo.as_deref(),
                human,
                cwd: &scan_cwd,
            };

            harness::scan(harness, &scan_path, prev_facts, &context)
        })
        .await
        {
            Ok(Ok(facts)) => facts,
            Ok(Err(err)) => {
                eprintln!("cannot scan {}: {err}", path.display());

                if let Some(loaded) = previous {
                    self.transcripts.insert(path.to_owned(), loaded);
                }

                return Ok(());
            }
            Err(err) => {
                eprintln!("cannot scan {}: {err}", path.display());

                if let Some(loaded) = previous {
                    self.transcripts.insert(path.to_owned(), loaded);
                }

                return Ok(());
            }
        };
        if before.as_ref() != Some(&facts.cursor)
            && let Some(stored_path) = stored_path
        {
            self.store
                .put_facts(stored_path, session_id, &facts, now)
                .await?;
            self.marked.transcripts.insert(path.to_owned(), now);
        } else if had_stored
            && let Some(stored_path) = stored_path
            && mark_due(self.marked.transcripts.get(path), now)
        {
            let used = CacheKey::Transcript {
                path: stored_path,
                session_id,
            };
            self.store.mark_used(used, now).await?;
            self.marked.transcripts.insert(path.to_owned(), now);
        }
        self.transcripts.insert(
            path.to_owned(),
            CachedFacts {
                modified,
                size,
                facts,
            },
        );
        Ok(())
    }

    /// The branch a session works on: sampled from its worktree while it is
    /// open, remembered afterwards.
    async fn record_branch(
        &mut self,
        session: &DiscoveredSession,
        sampled: Option<&str>,
    ) -> Result<Option<String>, store::Error> {
        let id = &session.head.header.id;
        let now = unix_seconds();

        if session.liveness == Liveness::Live
            && let Some(branch) = sampled
            && self.branches.get(id).map(String::as_str) != Some(branch)
        {
            self.store.put_branch(id, branch, now).await?;
            self.branches.insert(id.clone(), branch.to_owned());
            self.marked.branches.insert(id.clone(), now);
        } else if self.branches.contains_key(id) && mark_due(self.marked.branches.get(id), now) {
            self.store.mark_used(CacheKey::Branch(id), now).await?;
            self.marked.branches.insert(id.clone(), now);
        }
        if session.liveness != Liveness::Live {
            return Ok(self.branches.get(id).cloned());
        }

        Ok(sampled
            .map(str::to_owned)
            .or_else(|| self.branches.get(id).cloned()))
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
        self.cfg.network
            && self
                .resolve_after
                .is_none_or(|until| Instant::now() >= until)
    }

    /// Looks up objects and branch pull requests that were never looked up or
    /// whose cached answer has aged, batching both into one GraphQL query per
    /// chunk.
    async fn resolve(
        &mut self,
        wanted: Vec<ObjectKey>,
        wanted_branches: Vec<(String, String)>,
        allow_pr_discovery: bool,
    ) -> Result<(), store::Error> {
        let now = unix_seconds();
        let mut to_mark: Vec<ObjectKey> = Vec::new();
        let mut seen_mark: HashSet<&ObjectKey> = HashSet::new();

        for key in &wanted {
            if matches!(key, ObjectKey::GitHub { .. } | ObjectKey::Commit { .. })
                && self.resolutions.contains_key(key)
                && mark_due(self.marked.objects.get(key), now)
                && seen_mark.insert(key)
            {
                to_mark.push(key.clone());
            }
        }

        if !to_mark.is_empty() {
            let batch: Vec<CacheKey<'_>> = to_mark.iter().map(CacheKey::Object).collect();
            self.store.mark_used_batch(&batch, now).await?;

            for key in to_mark {
                self.marked.objects.insert(key, now);
            }
        }
        if !self.may_resolve() {
            return Ok(());
        }
        // Only accelerate polling globally when an active PR watch has NO specific subject_uri.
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
        let mut due_keys: Vec<ObjectKey> = wanted
            .into_iter()
            .filter(|key| matches!(key, ObjectKey::GitHub { .. } | ObjectKey::Commit { .. }))
            .filter(|key| match self.resolutions.get(key) {
                None => true,
                Some((fetched_at, resolution)) => {
                    let is_watched = watched_object_ids.contains(&key.id())
                        || (has_untargeted_pr_watch
                            && matches!(
                                resolution,
                                Resolution::Resolved(s) if s.kind == RecordKind::PullRequest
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
            .collect();
        due_keys.sort();
        due_keys.dedup();

        let mut due_branches: Vec<(String, String)> = wanted_branches
            .into_iter()
            .filter(|pair| {
                self.branch_prs
                    .get(pair)
                    .is_none_or(|(at, _)| at.elapsed() >= BRANCH_PR_TTL)
            })
            .collect();
        due_branches.sort();
        due_branches.dedup();

        let mut discover_due = allow_pr_discovery
            && self
                .pr_discovery_at
                .is_none_or(|at| at.elapsed() >= PR_DISCOVERY_TTL);

        let mut key_at = 0;
        let mut branch_at = 0;
        for _ in 0..RESOLVE_BATCHES {
            if key_at >= due_keys.len() && branch_at >= due_branches.len() && !discover_due {
                break;
            }
            let take_keys = (due_keys.len() - key_at).min(github::BATCH);
            let room = github::BATCH - take_keys;
            let take_branches = (due_branches.len() - branch_at).min(room);
            let keys_slice = &due_keys[key_at..key_at + take_keys];
            let branches_slice = &due_branches[branch_at..branch_at + take_branches];
            key_at += take_keys;
            branch_at += take_branches;
            let run_discovery = discover_due;
            discover_due = false;

            match github::resolve_batch(&self.cfg.gh, keys_slice, branches_slice, run_discovery)
                .await
            {
                Ok(batch) => {
                    let mut to_store: Vec<StoredResolution> = Vec::new();

                    for (key, resolution) in batch.objects {
                        to_store.push(StoredResolution {
                            key,
                            fetched_at: now,
                            resolution,
                        });
                    }
                    let stamped = Instant::now();
                    let mut branch_updates: Vec<((String, String), Option<ObjectKey>)> =
                        Vec::with_capacity(batch.branches.len());

                    for (pair, found) in batch.branches {
                        let key = match found {
                            Some((key, source)) => {
                                let stored_key = key.clone();
                                to_store.push(StoredResolution {
                                    key,
                                    fetched_at: now,
                                    resolution: Resolution::Resolved(Arc::new(source)),
                                });

                                Some(stored_key)
                            }
                            None => None,
                        };
                        branch_updates.push((pair, key));
                    }

                    let mut authored = None;
                    let mut review_req = None;

                    if run_discovery {
                        if let Some(prs) = batch.authored_prs {
                            let mut set = BTreeSet::new();

                            for (key, source) in prs {
                                set.insert(key.clone());
                                to_store.push(StoredResolution {
                                    key,
                                    fetched_at: now,
                                    resolution: Resolution::Resolved(Arc::new(source)),
                                });
                            }

                            authored = Some(set);
                        }

                        if let Some(prs) = batch.review_requested_prs {
                            let mut set = BTreeSet::new();

                            for (key, source) in prs {
                                set.insert(key.clone());
                                to_store.push(StoredResolution {
                                    key,
                                    fetched_at: now,
                                    resolution: Resolution::Resolved(Arc::new(source)),
                                });
                            }

                            review_req = Some(set);
                        }
                    }

                    self.store.put_resolutions(&to_store).await?;

                    for stored in to_store {
                        self.marked.objects.insert(stored.key.clone(), now);
                        self.insert_resolution(stored.key, stored.fetched_at, stored.resolution);
                    }

                    for (pair, key) in branch_updates {
                        self.branch_prs.insert(pair, (stamped, key));
                    }
                    if run_discovery {
                        self.pr_discovery_at = Some(stamped);

                        if let Some(set) = authored {
                            self.authored_prs = set;
                        }

                        if let Some(set) = review_req {
                            self.review_requested_prs = set;
                        }
                    }
                }
                Err(err) => {
                    eprintln!("GitHub lookup failed, pausing lookups: {err}");
                    self.resolve_after = Some(Instant::now() + RESOLVE_BACKOFF);
                    break;
                }
            }
        }
        Ok(())
    }

    pub(crate) fn facts(&self, session: &DiscoveredSession) -> Option<&Facts> {
        self.transcripts
            .get(&session.file.path)
            .map(|loaded| &loaded.facts)
    }

    /// Native session title (with any leading `TAG:` prefix split out), or else
    /// the first line of the first prompt.
    pub(crate) fn base_title(
        &self,
        session: &DiscoveredSession,
    ) -> (String, TitleOrigin, Option<String>) {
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
                let (topic, clean) = crate::llm::split_title_tag(title);
                (clean, origin, topic)
            }
            (None, Some(prompt)) => {
                let (topic, clean) = crate::llm::split_title_tag(&prompt);
                (clean, TitleOrigin::Prompt, topic)
            }
            (None, None) => ("Untitled".to_owned(), TitleOrigin::None, None),
        }
    }

    fn session_view(
        &self,
        session: &DiscoveredSession,
        parts: &MergedSession,
        narration: Narration,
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
        let bridge_attached = self.bridge.as_ref().is_some_and(|b| b.is_connected(&id));
        let control_mode = ControlMode::classify(
            harness,
            session.liveness == Liveness::Live,
            acp_state.is_some(),
            bridge_attached,
            facts.unsupported,
        );
        let derived_activity = match acp_state {
            Some((_, true)) => Activity::WaitingOnUser,
            Some((true, false)) => Activity::Working,
            Some((false, false)) if facts.tail.last == LastEvent::Nothing => Activity::Idle,
            _ => activity(session.liveness, &facts.tail),
        };
        let last_stop_reason = match &facts.tail.last {
            LastEvent::Assistant { stop_reason }
                if !stop_reason.is_empty()
                    && stop_reason != "stop"
                    && stop_reason != "toolUse"
                    && stop_reason != "end_turn" =>
            {
                Some(stop_reason.clone())
            }
            _ => None,
        };

        let session_override = self.entity_overrides.get(&format!("session:{id}"));
        let (title, title_origin) = match session_override.and_then(|ov| ov.title.as_ref()) {
            Some(ov_title) => (ov_title.clone(), TitleOrigin::Override),
            None => (narration.title, narration.title_origin),
        };
        let topic = session_override
            .and_then(|ov| ov.topic.clone())
            .or(narration.topic);
        let short_summary = session_override
            .and_then(|ov| ov.short_summary.clone())
            .or(narration.short_summary);
        let summary = match session_override.and_then(|ov| ov.summary.as_ref()) {
            Some(ov_summary) => Some(Summary {
                text: ov_summary.clone(),
                origin: SummaryOrigin::Override,
                stale: false,
            }),
            None => narration.summary,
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
            title,
            title_origin,
            topic,
            short_summary,
            summary,
            project_id: None,
            project: None,
            workstream_id: None,
            unread: false,
            liveness: session.liveness,
            activity: derived_activity,
            last_stop_reason,
            tty,
            subagents: parts.subagents,
            created: session.head.header.created.clone(),
            modified: unix_millis(session.file.modified),
            unsupported: facts.unsupported,
            superseded_by: self.superseded.get(&session.head.header.id).cloned(),
            objects: objects.into_iter().map(|(_, edge)| edge).collect(),
            related,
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
            (_, Some(RecordKind::PullRequest), _)
            | (ObjectKey::GitHub { .. }, None, Some(KindHint::PullRequest)) => {
                ObjectKind::PullRequest
            }
            (_, Some(RecordKind::Issue), _)
            | (ObjectKey::GitHub { .. }, None, Some(KindHint::Issue)) => ObjectKind::Issue,
            (ObjectKey::Commit { .. }, _, _) | (_, Some(RecordKind::Commit), _) => {
                ObjectKind::Commit
            }
            (ObjectKey::GitHub { .. }, None, None) => ObjectKind::IssueOrPullRequest,
            (ObjectKey::Slack { .. } | ObjectKey::SlackPaste { .. }, None, _) => {
                ObjectKind::SlackThread
            }
            (ObjectKey::Link { .. }, _, _) => ObjectKind::Link,
        };
        let (mut title, mut title_source) = match (key, source, inference) {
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

        if let Some(ov_title) = self
            .entity_overrides
            .get(&format!("object:{}", key.id()))
            .and_then(|ov| ov.title.as_ref())
        {
            title.clone_from(ov_title);
            title_source = TitleSource::Source;
        }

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
            lines.push(format!("Pinned decisions and invariants:\n{decisions}"));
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
/// model-compiled multi-session projects, and deterministic overlap/lineage
/// clusters.
fn build_workstreams(
    views: &[SessionView],
    details: &BTreeMap<String, ObjectDetail>,
    projects: &[ProjectView],
    overlaps: &[OverlapView],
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
        if members.len() < 2 || overlaps.is_empty() {
            return 0;
        }

        let member_set: HashSet<&str> = members.iter().map(String::as_str).collect();

        overlaps
            .iter()
            .filter(|ov| {
                member_set.contains(ov.sessions[0].as_str())
                    && member_set.contains(ov.sessions[1].as_str())
            })
            .count()
    };

    let mut assigned: HashSet<String> = HashSet::new();
    let mut workstreams = Vec::new();
    let mut claimed_projects: HashSet<usize> = HashSet::new();
    let mut explicit_by_ws: HashMap<&str, Vec<&str>> = HashMap::new();

    for (sid, target_wid) in explicit_sessions {
        explicit_by_ws
            .entry(target_wid.as_str())
            .or_default()
            .push(sid.as_str());
    }

    // 1. Durable workstreams first (preserving explicit session assignments,
    // closed session history, lifecycle status, project, and decisions).
    for (wid, dws) in durable {
        let mut live_members = Vec::new();
        let mut closed_members = Vec::new();

        if let Some(sids) = explicit_by_ws.get(wid.as_str()) {
            for &sid in sids {
                if let Some(sv) = by_id.get(sid) {
                    if sv.liveness == Liveness::Live {
                        live_members.push(sid.to_owned());
                    } else {
                        closed_members.push(sid.to_owned());
                    }

                    assigned.insert(sid.to_owned());
                } else {
                    closed_members.push(sid.to_owned());
                }
            }
        }
        let mut inferred_summary = None;

        for (idx, proj) in projects.iter().enumerate() {
            if !proj.inferred {
                continue;
            }

            if proj.id == *wid || proj.name.eq_ignore_ascii_case(&dws.name) {
                claimed_projects.insert(idx);
                inferred_summary = proj.summary.clone();

                for sid in &proj.sessions {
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

    // 2. Remaining model-compiled projects with at least two sessions.
    for (idx, proj) in projects.iter().enumerate() {
        if !proj.inferred || claimed_projects.contains(&idx) {
            continue;
        }

        let members: Vec<String> = proj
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

        let id = hex(&Sha256::digest(format!("proj-ws:{}", proj.id).as_bytes())[..6]);
        workstreams.push(WorkstreamView {
            id,
            project_id: Some(proj.id.clone()),
            name: proj.name.clone(),
            status: WorkstreamStatus::Active,
            durable: false,
            summary: proj.summary.clone(),
            decisions: None,
            inferred: true,
            objects: collect_objects(&members),
            overlaps: count_overlaps(&members),
            sessions: members,
            closed_sessions: Vec::new(),
        });
    }

    // 3. Group remaining live sessions connected by an overlap or lineage.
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
    for ov in overlaps {
        if let (Some(&a), Some(&b)) = (
            idx_of.get(ov.sessions[0].as_str()),
            idx_of.get(ov.sessions[1].as_str()),
        ) {
            let (ra, rb) = (find(&mut parent, a), find(&mut parent, b));
            parent[ra.max(rb)] = ra.min(rb);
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

/// Why two sessions overlap, in the words the page uses for it.
fn overlap_reason(detail: &OverlapDetail) -> String {
    match detail {
        OverlapDetail::SameWorktree { both_edited, .. } => match both_edited.as_slice() {
            [] => "same worktree".into(),
            [file] => format!("both edited {file} (uncommitted)"),
            [file, rest @ ..] => {
                format!("both edited {file} and {} more (uncommitted)", rest.len())
            }
        },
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
    overlaps: &[OverlapView],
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
        if v.activity == Activity::WaitingOnUser && !perm_sessions.contains(v.id.as_str()) {
            let key = format!("session:{}", v.id);
            let digest = format!("{:?}:{}", v.activity, v.modified);
            if !is_dismissed(&key, &digest) {
                items.push(InboxItemView {
                    key,
                    kind: InboxKind::AgentWaiting,
                    state_digest: digest,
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
                    at: v.modified,
                });
            }
        }
    }

    // 3. High-severity worktree overlaps, once per pair of open, current sessions
    let mut overlap_keys = HashSet::new();
    for ov in overlaps {
        if ov.severity != OverlapSeverity::High {
            continue;
        }
        let (Some(a), Some(b)) = (
            by_id.get(ov.sessions[0].as_str()),
            by_id.get(ov.sessions[1].as_str()),
        ) else {
            continue;
        };
        if a.superseded_by.is_some() || b.superseded_by.is_some() {
            continue;
        }
        let (sa, sb) = if a.id <= b.id { (a, b) } else { (b, a) };
        let key = format!("overlap:{}:{}", sa.id, sb.id);
        let digest = serde_json::to_string(&ov.details).unwrap_or_default();
        if is_dismissed(&key, &digest) || !overlap_keys.insert(key.clone()) {
            continue;
        }
        // Titles in a fixed order, so one pair reads the same however it was found.
        let (first, second) = if (&a.title, &a.id) <= (&b.title, &b.id) {
            (a, b)
        } else {
            (b, a)
        };
        items.push(InboxItemView {
            key,
            kind: InboxKind::CriticalOverlap,
            state_digest: digest,
            title: format!("{} ↔ {}", first.title, second.title),
            detail: Some(
                ov.details
                    .iter()
                    .map(overlap_reason)
                    .collect::<Vec<_>>()
                    .join(" · "),
            ),
            target_uri: format!("overlap:{}:{}", sa.id, sb.id),
            session_id: Some(sa.id.clone()),
            object_id: None,
            request_id: None,
            options: Vec::new(),
            at: a.modified.max(b.modified),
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
            let digest = format!("{:?}:{}", v.activity, v.modified);
            items.push(InboxItemView {
                key,
                kind: InboxKind::TurnUnread,
                state_digest: digest,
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
                at: v.modified,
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

const STALE_REVIEW_REQUEST_SECS: i64 = 24 * 60 * 60;

fn tree_safety(session: &SessionView) -> (bool, String) {
    let dirty = session.worktree.as_ref().map_or(0, |wt| wt.dirty_count);
    let ahead = session.worktree.as_ref().map_or(0, |wt| wt.ahead);

    if dirty == 0 && ahead == 0 {
        let host = if session.control_mode == ControlMode::AcpHosted {
            "Clean tree · safe to close"
        } else {
            "Clean tree · external terminal"
        };
        return (true, host.to_owned());
    }

    let mut parts = Vec::new();

    if dirty > 0 {
        let noun = if dirty == 1 { "file" } else { "files" };
        parts.push(format!("{dirty} uncommitted {noun}"));
    }

    if ahead > 0 {
        let noun = if ahead == 1 { "commit" } else { "commits" };
        parts.push(format!("{ahead} unpushed {noun}"));
    }

    (
        false,
        format!("{} — inspect before closing", parts.join(", ")),
    )
}

/// Builds the three-column Catch-Up digest for the Projects page, filtered
/// against dismissed `triage_states` (`catchup:*` keys).
#[allow(clippy::too_many_arguments)]
fn build_catch_up(
    views: &[SessionView],
    details: &BTreeMap<String, ObjectDetail>,
    projects: &[ProjectView],
    overlaps: &[OverlapView],
    permissions: &[acp::PermissionView],
    review_queue: &[review_queue::Entry],
    triage_states: &BTreeMap<String, TriageRecord>,
    now_ms: u64,
) -> CatchUpView {
    let by_id: HashMap<&str, &SessionView> = views.iter().map(|v| (v.id.as_str(), v)).collect();
    let project_by_pr: HashMap<&str, &str> = projects
        .iter()
        .flat_map(|p| p.prs.iter().map(move |oid| (oid.as_str(), p.id.as_str())))
        .collect();
    let is_dismissed = |key: &str, digest: &str| {
        triage_states
            .get(key)
            .is_some_and(|rec| rec.state_digest == digest)
    };

    let mut out = CatchUpView::default();
    let mut perm_sessions: HashSet<&str> = HashSet::new();

    // --- 1. Unblock & Quick Wins ---
    for perm in permissions {
        perm_sessions.insert(perm.session.as_str());
        let sess = by_id.get(perm.session.as_str()).copied();
        let key = format!("catchup:perm:{}", perm.request_id);
        let digest = perm.request_id.clone();

        if is_dismissed(&key, &digest) {
            continue;
        }

        out.quick_wins.push(CatchUpItem {
            key,
            kind: CatchUpKind::PermissionWaiting,
            state_digest: digest,
            title: perm.title.clone(),
            detail: sess.map(|s| format!("Permission needed in {}", s.title)),
            target_uri: format!("session:{}", perm.session),
            target_tab: Some("chat".into()),
            project_id: sess.and_then(|s| s.project_id.clone()),
            session_id: Some(perm.session.clone()),
            object_id: None,
            url: None,
            safe_to_close: false,
            safety_note: None,
            close_session_ids: Vec::new(),
        });
    }

    for v in views {
        if v.liveness != Liveness::Live
            || v.superseded_by.is_some()
            || v.activity != Activity::WaitingOnUser
            || perm_sessions.contains(v.id.as_str())
        {
            continue;
        }

        let key = format!("catchup:wait:{}", v.id);
        let digest = format!("wait:{}", v.modified);

        if is_dismissed(&key, &digest) {
            continue;
        }

        out.quick_wins.push(CatchUpItem {
            key,
            kind: CatchUpKind::SessionWaiting,
            state_digest: digest,
            title: v.title.clone(),
            detail: v
                .short_summary
                .clone()
                .or_else(|| {
                    v.project
                        .as_ref()
                        .filter(|p| p.as_str() != v.title.as_str())
                        .map(|p| format!("Waiting on you · {p}"))
                })
                .or_else(|| Some("Waiting on your reply".into())),
            target_uri: format!("session:{}", v.id),
            target_tab: Some("chat".into()),
            project_id: v.project_id.clone(),
            session_id: Some(v.id.clone()),
            object_id: None,
            url: None,
            safe_to_close: false,
            safety_note: None,
            close_session_ids: Vec::new(),
        });
    }

    let live_ids: HashSet<&str> = views
        .iter()
        .filter(|v| v.liveness == Liveness::Live && v.superseded_by.is_none())
        .map(|v| v.id.as_str())
        .collect();

    for detail in details.values() {
        if detail.view.kind != ObjectKind::PullRequest || !pr_is_ready_to_ship(detail) {
            continue;
        }

        let linked_by_live = detail
            .sessions
            .iter()
            .any(|os| os.kind >= EdgeKind::Viewed && live_ids.contains(os.session.as_str()));

        if !detail.view.authored && !linked_by_live {
            continue;
        }

        let key = format!("catchup:merge:{}", detail.view.id);
        let digest = format!(
            "merge:{:?}:{:?}:{:?}:{}",
            detail.view.state,
            detail.view.ci_state,
            detail.view.review_decision,
            detail.view.merge_state.as_deref().unwrap_or(""),
        );

        if is_dismissed(&key, &digest) {
            continue;
        }

        out.quick_wins.push(CatchUpItem {
            key,
            kind: CatchUpKind::ReadyToMergePr,
            state_digest: digest,
            title: detail.view.label.clone(),
            detail: Some("Approved · CI green · ready to merge".into()),
            target_uri: format!("object:{}", detail.view.id),
            target_tab: None,
            project_id: project_by_pr
                .get(detail.view.id.as_str())
                .map(|id| (*id).to_owned()),
            session_id: None,
            object_id: Some(detail.view.id.clone()),
            url: detail.view.url.clone(),
            safe_to_close: false,
            safety_note: None,
            close_session_ids: Vec::new(),
        });
    }

    // --- 2. Ready to Close Out ---
    let mut covered_close_sessions: HashSet<&str> = HashSet::new();

    for v in views {
        if v.liveness != Liveness::Live || v.activity == Activity::Working {
            continue;
        }

        if let Some(ref survivor_id) = v.superseded_by {
            let (safe, safety_note) = tree_safety(v);
            let dirty = v.worktree.as_ref().map_or(0, |wt| wt.dirty_count);
            let ahead = v.worktree.as_ref().map_or(0, |wt| wt.ahead);
            let key = format!("catchup:close-superseded:{}", v.id);
            let digest = format!("{survivor_id}:{dirty}:{ahead}");

            if is_dismissed(&key, &digest) {
                covered_close_sessions.insert(v.id.as_str());
                continue;
            }

            let survivor_title = by_id
                .get(survivor_id.as_str())
                .map(|s| s.title.as_str())
                .unwrap_or(survivor_id.as_str());
            let close_session_ids = if safe && v.control_mode == ControlMode::AcpHosted {
                vec![v.id.clone()]
            } else {
                Vec::new()
            };
            let target_uri = if !safe && let Some(ref wt) = v.worktree {
                format!("worktree:{}", wt.id)
            } else {
                format!("session:{}", v.id)
            };
            covered_close_sessions.insert(v.id.as_str());
            out.ready_to_close.push(CatchUpItem {
                key,
                kind: CatchUpKind::SupersededSession,
                state_digest: digest,
                title: v.title.clone(),
                detail: Some(format!("Consolidated into {survivor_title}")),
                target_uri,
                target_tab: Some("chat".into()),
                project_id: v.project_id.clone(),
                session_id: Some(v.id.clone()),
                object_id: None,
                url: None,
                safe_to_close: safe,
                safety_note: Some(safety_note),
                close_session_ids,
            });
            continue;
        }

        let mut open_pr = false;
        let mut shipped_prs: Vec<&ObjectDetail> = Vec::new();

        for edge in &v.objects {
            if edge.kind < EdgeKind::Viewed {
                continue;
            }

            let Some(detail) = details.get(&edge.object) else {
                continue;
            };

            if detail.view.kind != ObjectKind::PullRequest {
                continue;
            }

            match detail.view.state {
                StateView::Open | StateView::Draft | StateView::Unknown => open_pr = true,
                StateView::Merged | StateView::Closed => shipped_prs.push(detail),
            }
        }

        if !open_pr && !shipped_prs.is_empty() {
            shipped_prs.sort_by(|a, b| a.view.id.cmp(&b.view.id));
            let (safe, safety_note) = tree_safety(v);
            let dirty = v.worktree.as_ref().map_or(0, |wt| wt.dirty_count);
            let ahead = v.worktree.as_ref().map_or(0, |wt| wt.ahead);
            let shipped_ids: Vec<&str> = shipped_prs.iter().map(|p| p.view.id.as_str()).collect();
            let key = format!("catchup:close-merged:{}", v.id);
            let digest = format!("{}:{dirty}:{ahead}", shipped_ids.join(","));
            covered_close_sessions.insert(v.id.as_str());

            if is_dismissed(&key, &digest) {
                continue;
            }

            let first = shipped_prs[0];
            let verb = if first.view.state == StateView::Merged {
                "merged"
            } else {
                "closed"
            };
            let detail_text = if shipped_prs.len() == 1 {
                format!("{} {verb}", first.view.label)
            } else {
                format!("{} linked PRs merged/closed", shipped_prs.len())
            };
            let close_session_ids = if safe && v.control_mode == ControlMode::AcpHosted {
                vec![v.id.clone()]
            } else {
                Vec::new()
            };
            let target_uri = if !safe && let Some(ref wt) = v.worktree {
                format!("worktree:{}", wt.id)
            } else {
                format!("session:{}", v.id)
            };
            out.ready_to_close.push(CatchUpItem {
                key,
                kind: CatchUpKind::MergedPrSession,
                state_digest: digest,
                title: v.title.clone(),
                detail: Some(detail_text),
                target_uri,
                target_tab: Some("chat".into()),
                project_id: v.project_id.clone(),
                session_id: Some(v.id.clone()),
                object_id: Some(first.view.id.clone()),
                url: first.view.url.clone(),
                safe_to_close: safe,
                safety_note: Some(safety_note),
                close_session_ids,
            });
        }
    }

    for proj in projects {
        if proj.phase != ProjectPhase::LikelyDone || proj.sessions.is_empty() {
            continue;
        }

        let uncovered: Vec<&SessionView> = proj
            .sessions
            .iter()
            .filter(|sid| !covered_close_sessions.contains(sid.as_str()))
            .filter_map(|sid| by_id.get(sid.as_str()).copied())
            .collect();

        if uncovered.is_empty() {
            continue;
        }

        let safe = proj.dirty_files == 0 && proj.commits_ahead == 0;
        let close_session_ids: Vec<String> = if safe {
            uncovered
                .iter()
                .filter(|s| s.control_mode == ControlMode::AcpHosted)
                .map(|s| s.id.clone())
                .collect()
        } else {
            Vec::new()
        };
        let key = format!("catchup:close-project:{}", proj.id);
        let digest = format!(
            "{}:{}:{}",
            proj.sessions.join(","),
            proj.merged_prs.join(","),
            proj.dirty_files,
        );

        if is_dismissed(&key, &digest) {
            continue;
        }

        let safety_note = if !safe {
            "Uncommitted or unpushed work — inspect before closing".to_owned()
        } else if close_session_ids.is_empty() {
            "Clean tree · external terminal".to_owned()
        } else if close_session_ids.len() == uncovered.len() {
            "Clean tree · safe to close".to_owned()
        } else {
            format!(
                "Clean tree · {}/{} closable here",
                close_session_ids.len(),
                uncovered.len()
            )
        };
        out.ready_to_close.push(CatchUpItem {
            key,
            kind: CatchUpKind::LikelyDoneProject,
            state_digest: digest,
            title: proj.name.clone(),
            detail: proj
                .phase_reason
                .clone()
                .or_else(|| Some("Idle & clean · looks finished".into())),
            target_uri: format!("project:{}", proj.id),
            target_tab: None,
            project_id: Some(proj.id.clone()),
            session_id: (uncovered.len() == 1).then(|| uncovered[0].id.clone()),
            object_id: None,
            url: None,
            safe_to_close: safe,
            safety_note: Some(safety_note),
            close_session_ids,
        });
    }

    // --- 3. Things Missed & Hygiene ---
    let mut overlap_keys = HashSet::new();

    for ov in overlaps {
        if ov.severity != OverlapSeverity::High {
            continue;
        }

        let (Some(a), Some(b)) = (
            by_id.get(ov.sessions[0].as_str()).copied(),
            by_id.get(ov.sessions[1].as_str()).copied(),
        ) else {
            continue;
        };

        if a.superseded_by.is_some() || b.superseded_by.is_some() {
            continue;
        }

        let (sa, sb) = if a.id <= b.id { (a, b) } else { (b, a) };
        let key = format!("catchup:overlap:{}:{}", sa.id, sb.id);
        let digest = serde_json::to_string(&ov.details).unwrap_or_default();

        if !overlap_keys.insert(key.clone()) || is_dismissed(&key, &digest) {
            continue;
        }

        let (first, second) = if (&a.title, &a.id) <= (&b.title, &b.id) {
            (a, b)
        } else {
            (b, a)
        };
        out.missed.push(CatchUpItem {
            key,
            kind: CatchUpKind::CriticalOverlap,
            state_digest: digest,
            title: format!("{} ↔ {}", first.title, second.title),
            detail: Some(
                ov.details
                    .iter()
                    .map(overlap_reason)
                    .collect::<Vec<_>>()
                    .join(" · "),
            ),
            target_uri: format!("overlap:{}:{}", sa.id, sb.id),
            target_tab: None,
            project_id: sa.project_id.clone().or_else(|| sb.project_id.clone()),
            session_id: Some(sa.id.clone()),
            object_id: None,
            url: None,
            safe_to_close: false,
            safety_note: None,
            close_session_ids: Vec::new(),
        });
    }

    for detail in details.values() {
        let obj = &detail.view;

        if obj.kind != ObjectKind::PullRequest
            || !matches!(obj.state, StateView::Open | StateView::Draft)
        {
            continue;
        }

        let live_touching: Vec<&SessionView> = detail
            .sessions
            .iter()
            .filter(|os| os.kind >= EdgeKind::Viewed)
            .filter_map(|os| by_id.get(os.session.as_str()).copied())
            .filter(|s| s.liveness == Liveness::Live && s.superseded_by.is_none())
            .collect();
        let has_working = live_touching
            .iter()
            .any(|s| s.activity == Activity::Working);

        if obj.authored || !live_touching.is_empty() {
            let mut reasons = Vec::new();

            if obj.ci_state == Some(CiState::Failure) {
                reasons.push("CI failing".to_owned());
            }

            if obj.review_decision == Some(ReviewDecision::ChangesRequested) {
                reasons.push("changes requested".to_owned());
            }

            if obj.merge_state.as_deref() == Some("dirty") {
                reasons.push("merge conflict".to_owned());
            }

            if obj.unresolved_threads > 0 {
                let n = obj.unresolved_threads;
                let noun = if n == 1 { "thread" } else { "threads" };
                reasons.push(format!("{n} unresolved {noun}"));
            }

            if !reasons.is_empty() && !has_working {
                let key = format!("catchup:pr-missed:{}", obj.id);
                let digest = format!(
                    "{}:{}",
                    reasons.join("|"),
                    obj.anchors
                        .iter()
                        .map(|a| a.url.as_str())
                        .collect::<Vec<_>>()
                        .join(",")
                );

                if !is_dismissed(&key, &digest) {
                    out.missed.push(CatchUpItem {
                        key,
                        kind: CatchUpKind::UnworkedPrIssue,
                        state_digest: digest,
                        title: obj.label.clone(),
                        detail: Some(format!("{} · no active session", reasons.join(" · "))),
                        target_uri: format!("object:{}", obj.id),
                        target_tab: None,
                        project_id: project_by_pr
                            .get(obj.id.as_str())
                            .map(|id| (*id).to_owned()),
                        session_id: live_touching.first().map(|s| s.id.clone()),
                        object_id: Some(obj.id.clone()),
                        url: obj.url.clone(),
                        safe_to_close: false,
                        safety_note: None,
                        close_session_ids: Vec::new(),
                    });
                }
            }
        } else if obj.review_requested
            && let Some(updated_secs) = obj.updated_at.as_deref().and_then(review::unix_seconds)
            && now_ms > 0
        {
            let now_secs = (now_ms / 1000) as i64;

            if now_secs.saturating_sub(updated_secs) >= STALE_REVIEW_REQUEST_SECS {
                let key = format!("catchup:stale-review:{}", obj.id);
                let digest = obj.updated_at.clone().unwrap_or_default();

                if !is_dismissed(&key, &digest) {
                    let days = now_secs.saturating_sub(updated_secs) / 86_400;
                    let age = if days <= 1 {
                        "untouched >24h".to_owned()
                    } else {
                        format!("untouched {days}d")
                    };
                    out.missed.push(CatchUpItem {
                        key,
                        kind: CatchUpKind::StaleReviewRequest,
                        state_digest: digest,
                        title: obj.label.clone(),
                        detail: Some(format!("Review requested · {age}")),
                        target_uri: format!("object:{}", obj.id),
                        target_tab: None,
                        project_id: None,
                        session_id: None,
                        object_id: Some(obj.id.clone()),
                        url: obj.url.clone(),
                        safe_to_close: false,
                        safety_note: None,
                        close_session_ids: Vec::new(),
                    });
                }
            }
        }
    }

    for v in views {
        if v.liveness != Liveness::Live
            || v.superseded_by.is_some()
            || v.activity == Activity::Working
        {
            continue;
        }

        if let Some(ref stop) = v.last_stop_reason {
            let key = format!("catchup:aborted:{}", v.id);
            let digest = format!("{stop}:{}", v.modified);

            if !is_dismissed(&key, &digest) {
                out.missed.push(CatchUpItem {
                    key,
                    kind: CatchUpKind::AbortedSession,
                    state_digest: digest,
                    title: v.title.clone(),
                    detail: Some(format!("Turn stopped ({stop})")),
                    target_uri: format!("session:{}", v.id),
                    target_tab: Some("chat".into()),
                    project_id: v.project_id.clone(),
                    session_id: Some(v.id.clone()),
                    object_id: None,
                    url: None,
                    safe_to_close: false,
                    safety_note: None,
                    close_session_ids: Vec::new(),
                });
            }
        }
    }

    let mut reviewed_sessions: HashSet<&str> = HashSet::new();

    for entry in review_queue {
        let Some(v) = by_id.get(entry.session.as_str()).copied() else {
            continue;
        };

        if !entry.due(v) {
            continue;
        }

        let summary = entry.summary();

        if summary.is_empty() {
            continue;
        }

        let key = format!("catchup:review:{}", v.id);
        let digest = format!("{}#{}", entry.work.subject.id(), summary);
        reviewed_sessions.insert(v.id.as_str());

        if is_dismissed(&key, &digest) {
            continue;
        }

        out.missed.push(CatchUpItem {
            key,
            kind: CatchUpKind::ReviewDue,
            state_digest: digest,
            title: v.title.clone(),
            detail: Some(summary),
            target_uri: format!("session:{}", v.id),
            target_tab: Some("review".into()),
            project_id: v.project_id.clone(),
            session_id: Some(v.id.clone()),
            object_id: None,
            url: None,
            safe_to_close: false,
            safety_note: None,
            close_session_ids: Vec::new(),
        });
    }

    for v in views {
        if v.liveness != Liveness::Live
            || v.superseded_by.is_some()
            || v.activity != Activity::Idle
            || covered_close_sessions.contains(v.id.as_str())
            || reviewed_sessions.contains(v.id.as_str())
        {
            continue;
        }

        let Some(ref wt) = v.worktree else {
            continue;
        };

        if wt.dirty_count == 0 && wt.ahead == 0 {
            continue;
        }

        let has_open_pr = v.objects.iter().any(|edge| {
            edge.kind >= EdgeKind::Viewed
                && details.get(&edge.object).is_some_and(|d| {
                    d.view.kind == ObjectKind::PullRequest
                        && matches!(
                            d.view.state,
                            StateView::Open | StateView::Draft | StateView::Unknown
                        )
                })
        });

        if has_open_pr {
            continue;
        }

        let key = format!("catchup:unshipped:{}", v.id);
        let digest = format!("{}:{}:{}", wt.id, wt.dirty_count, wt.ahead);

        if is_dismissed(&key, &digest) {
            continue;
        }

        let mut parts = Vec::new();

        if wt.dirty_count > 0 {
            let noun = if wt.dirty_count == 1 { "file" } else { "files" };
            parts.push(format!("{} uncommitted {noun}", wt.dirty_count));
        }

        if wt.ahead > 0 {
            let noun = if wt.ahead == 1 { "commit" } else { "commits" };
            parts.push(format!("{} unpushed {noun}", wt.ahead));
        }

        out.missed.push(CatchUpItem {
            key,
            kind: CatchUpKind::UnshippedChanges,
            state_digest: digest,
            title: v.title.clone(),
            detail: Some(format!("{} · no open PR", parts.join(", "))),
            target_uri: format!("worktree:{}", wt.id),
            target_tab: None,
            project_id: v.project_id.clone(),
            session_id: Some(v.id.clone()),
            object_id: None,
            url: None,
            safe_to_close: false,
            safety_note: None,
            close_session_ids: Vec::new(),
        });
    }

    out.quick_wins
        .sort_by(|a, b| (a.kind, &a.title, &a.key).cmp(&(b.kind, &b.title, &b.key)));
    out.ready_to_close.sort_by(|a, b| {
        (a.kind, !a.safe_to_close, &a.title, &a.key).cmp(&(
            b.kind,
            !b.safe_to_close,
            &b.title,
            &b.key,
        ))
    });
    out.missed
        .sort_by(|a, b| (a.kind, &a.title, &a.key).cmp(&(b.kind, &b.title, &b.key)));

    out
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
                let rel_str = p
                    .strip_prefix(root_path)
                    .ok()
                    .and_then(|r| r.to_str())
                    .or_else(|| {
                        let cr = canon_root?;
                        let cp = canon.get(abs)?;
                        cp.strip_prefix(cr).ok()?.to_str()
                    });

                let Some(rel_str) = rel_str.filter(|s| !s.is_empty()) else {
                    continue;
                };

                if let Some(entry) = node.file_writers.get_mut(rel_str) {
                    if !entry.contains(&v.id) {
                        entry.push(v.id.clone());
                    }
                } else if node.file_writers.len() < 200 {
                    node.file_writers
                        .insert(rel_str.to_owned(), vec![v.id.clone()]);
                }
            }
        }
    }
    nodes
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
    projects: &[ProjectView],
    overlaps: &[OverlapView],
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

    // 2. Session <-> Session Overlaps
    for ov in overlaps {
        push(GraphEdge {
            from: format!("session:{}", ov.sessions[0]),
            to: format!("session:{}", ov.sessions[1]),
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

    let mut wt_by_repo_branch: BTreeMap<(&str, &str), Vec<&WorktreeNodeView>> = BTreeMap::new();

    for wt in worktrees {
        if let (Some(repo), Some(branch)) = (wt.repository.as_deref(), wt.branch.as_deref()) {
            wt_by_repo_branch
                .entry((repo, branch))
                .or_default()
                .push(wt);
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
                && let Some(matching_wts) = wt_by_repo_branch.get(&(repo, head))
            {
                for wt in matching_wts {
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

    // 4. Slack <-> GitHub PR/Issue (`DiscussedIn`): co-mentioned in the same transcript entry
    let mut by_entry: BTreeMap<(&str, &str), Vec<(&str, ObjectKind)>> = BTreeMap::new();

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

    // 6b. Project -> Session, PRs & Related Objects (`BelongsTo`)
    for proj in projects {
        let proj_uri = format!("project:{}", proj.id);

        for sid in &proj.sessions {
            push(GraphEdge {
                from: format!("session:{sid}"),
                to: proj_uri.clone(),
                kind: RelationKind::BelongsTo,
                main: false,
                weight: 4,
                label: Some("in project".into()),
                manual: false,
            });
        }

        for pr_id in &proj.prs {
            push(GraphEdge {
                from: format!("object:{pr_id}"),
                to: proj_uri.clone(),
                kind: RelationKind::BelongsTo,
                main: false,
                weight: 4,
                label: Some("in project".into()),
                manual: false,
            });
        }

        for pr_id in &proj.merged_prs {
            push(GraphEdge {
                from: format!("object:{pr_id}"),
                to: proj_uri.clone(),
                kind: RelationKind::BelongsTo,
                main: false,
                weight: 3,
                label: Some("shipped in project".into()),
                manual: false,
            });
        }

        for oid in &proj.objects {
            push(GraphEdge {
                from: format!("object:{oid}"),
                to: proj_uri.clone(),
                kind: RelationKind::BelongsTo,
                main: false,
                weight: 3,
                label: Some("in project".into()),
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

    for proj in projects {
        known_uris.insert(format!("project:{}", proj.id));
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
            plans_dir: dir.path().join("plans"),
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
            project_model: None,
            suggest_model: None,
            orchestrator_harness: HarnessKind::Omp,
            orchestrator_model: None,
            orchestrator_cwd: None,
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

    fn empty_snapshot() -> Snapshot {
        Snapshot {
            graph: Graph {
                version: 1,
                generated_at: 1,
                lease_error: None,
                history_count: 0,
                history_days: 7,
                projects: Vec::new(),
                projects_pending: false,
                catch_up: CatchUpView::default(),
                workstreams: Vec::new(),
                overlaps: Vec::new(),
                muted_overlaps: Vec::new(),
                pending_permissions: Vec::new(),
                inbox: Vec::new(),
                worktrees: Vec::new(),
                artifacts: Vec::new(),
                watches: Vec::new(),
                watch_events: Vec::new(),
                review_queue: Vec::new(),
                review_seq: 0,
                dashboard_seq: 0,
                suggestions: Vec::new(),
                entity_overrides: BTreeMap::new(),
                dashboard_overridden: Vec::new(),
                sessions: Vec::new(),
                objects: Vec::new(),
                edges: Vec::new(),
            },
            details: BTreeMap::new(),
            sightings: BTreeMap::new(),
            worktrees: BTreeMap::new(),
            artifacts: BTreeMap::new(),
            transcripts: BTreeMap::new(),
            session_prompts: BTreeMap::new(),
            written: BTreeMap::new(),
            reviews: Arc::default(),
            dashboard_overrides: BTreeMap::new(),
            all_suggestions: Vec::new(),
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
                    generation: due.generation,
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
                generation: due[0].generation,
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
                generation: due[0].generation,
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
                generation: due[0].generation,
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
                generation: due[0].generation,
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

    #[tokio::test]
    async fn patched_watch_discards_stale_in_flight_eval_and_updates_baseline() {
        let (_dir, mut engine) = test_engine().await;
        let snap = empty_snapshot();
        let created = engine
            .create_watch(
                None,
                "s1".into(),
                "watch pr 1".into(),
                sample_trigger("obj-1"),
                WatchRepeat::Once,
                Some("stale-baseline".into()),
                false,
            )
            .await
            .unwrap();
        let due = engine.due_watch_evaluations(&snap, 4);
        assert_eq!(due.len(), 1);

        // Recompiling while eval is in flight sets the new baseline and bumps
        // generation.
        let patched = engine
            .patch_watch(
                &created.id,
                None,
                None,
                Some(("watch pr 2".into(), sample_trigger("obj-2"))),
                Some("new-baseline".into()),
                false,
            )
            .await
            .unwrap();
        assert_eq!(
            patched.baseline_fingerprint.as_deref(),
            Some("new-baseline")
        );
        assert_eq!(
            patched.last_evaluated_fingerprint.as_deref(),
            Some("new-baseline")
        );

        // The stale in-flight completion from the pre-patch generation is
        // discarded.
        let recorded = engine
            .complete_watch_eval(WatchEvalFinished {
                watch_id: created.id.clone(),
                fingerprint: due[0].fingerprint.clone(),
                generation: due[0].generation,
                result: WatchEvalResult::Evaluated {
                    outcome: WatchEvalOutcome {
                        triggered: true,
                        reason: "old PR failed".into(),
                        prompt: "fix old".into(),
                    },
                    delivery: Some(Ok("s1".into())),
                },
            })
            .await
            .unwrap();
        assert!(!recorded);
        assert_eq!(engine.watches[&created.id].status, WatchStatus::Active);
        assert_eq!(engine.watches[&created.id].fire_count, 0);
        assert!(engine.watch_events.is_empty());
    }

    #[tokio::test]
    async fn unlink_nodes_normalizes_urls_and_unpin_clears_node_edges() {
        let (_dir, mut engine) = test_engine().await;
        let url = "https://github.com/acme/widgets/pull/19";
        let (a_uri, b_uri) = engine
            .link_nodes("session:s1", url, Some("initial".into()))
            .await
            .unwrap();
        assert_eq!(a_uri, "session:s1");
        assert!(b_uri.starts_with("object:"));
        // Re-linking without a note preserves the existing note in memory,
        // matching SQL COALESCE.
        engine.link_nodes("session:s1", url, None).await.unwrap();
        assert_eq!(engine.node_edges[0].note.as_deref(), Some("initial"));
        assert_eq!(engine.pinned[0].note.as_deref(), Some("initial"));

        // Unpinning by canonical key also clears the matching manual node_edge.
        assert!(engine.unpin_object("s1", "acme/widgets#19").await.unwrap());
        assert!(engine.pinned.is_empty());
        assert!(engine.node_edges.is_empty());

        // Linking again and unlinking by raw URL normalizes the endpoint and
        // removes both rows.
        engine.link_nodes("session:s1", url, None).await.unwrap();
        assert!(engine.unlink_nodes("session:s1", url).await.unwrap());
        assert!(engine.pinned.is_empty());
        assert!(engine.node_edges.is_empty());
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
            project_id: None,
            project: None,
            workstream_id: None,
            unread: false,
            liveness: Liveness::Live,
            activity: Activity::Working,
            last_stop_reason: None,
            tty: None,
            subagents: 0,
            created: None,
            modified: 1,
            unsupported: false,
            superseded_by: None,
            objects: Vec::new(),
            related: Vec::new(),
        }
    }

    #[test]
    fn inbox_lists_an_overlapping_pair_once_with_its_reason() {
        let mut old_b = live_view("s0", "Bravo");
        old_b.superseded_by = Some("s2".into());
        let views = vec![live_view("s1", "Alpha"), live_view("s2", "Bravo"), old_b];
        let overlap = |a: &str, b: &str| OverlapView {
            sessions: [a.to_owned(), b.to_owned()],
            severity: OverlapSeverity::High,
            details: vec![OverlapDetail::SameWorktree {
                worktree: "/work/repo".into(),
                both_edited: vec!["src/lib.rs".into()],
            }],
        };
        let overlaps = [
            overlap("s2", "s1"),
            overlap("s1", "s2"),
            overlap("s1", "s0"),
        ];
        let inbox = build_inbox(
            &views,
            &BTreeMap::new(),
            &overlaps,
            &[],
            &[],
            &[],
            &BTreeMap::new(),
        );
        let rows: Vec<(&str, Option<&str>)> = inbox
            .iter()
            .map(|item| (item.title.as_str(), item.detail.as_deref()))
            .collect();
        assert_eq!(
            rows,
            [(
                "Alpha ↔ Bravo",
                Some("both edited src/lib.rs (uncommitted)")
            )]
        );
    }

    #[test]
    fn inbox_puts_what_blocks_a_session_and_work_to_read_before_overlaps() {
        let at = |id: &str, title: &str, activity: Activity, modified: u64| SessionView {
            activity,
            modified,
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
        let overlap = OverlapView {
            sessions: ["s5".into(), "s6".into()],
            severity: OverlapSeverity::High,
            details: vec![OverlapDetail::SameWorktree {
                worktree: "/work/repo".into(),
                both_edited: vec!["src/lib.rs".into()],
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

    #[test]
    fn catch_up_separates_quick_wins_safe_closeouts_missed_items_and_honors_dismissals() {
        let now_ms: u64 = 1_767_225_600_000; // 2026-01-01T00:00:00Z
        let mut waiting = live_view("s-wait", "Waiting session");
        waiting.activity = Activity::WaitingOnUser;

        let mut merged_clean = live_view("s-done-clean", "Docs merged");
        merged_clean.activity = Activity::Idle;
        merged_clean.control_mode = ControlMode::AcpHosted;
        merged_clean.worktree = Some(WorktreeView {
            id: "wt-clean".into(),
            path: "/work/clean".into(),
            folder: "~/work/clean".into(),
            head_oid: None,
            ahead: 0,
            behind: 0,
            dirty_count: 0,
            modified_files: Vec::new(),
        });
        merged_clean.objects.push(SessionEdge {
            object: "pr-merged".into(),
            kind: EdgeKind::Acted,
            main: true,
            count: 1,
            anchors: Vec::new(),
            anchor_details: Vec::new(),
            deep_url: None,
        });

        let mut merged_dirty = live_view("s-done-dirty", "Dirty merged");
        merged_dirty.activity = Activity::Idle;
        merged_dirty.control_mode = ControlMode::AcpHosted;
        merged_dirty.worktree = Some(WorktreeView {
            id: "wt-dirty".into(),
            path: "/work/dirty".into(),
            folder: "~/work/dirty".into(),
            head_oid: None,
            ahead: 0,
            behind: 0,
            dirty_count: 2,
            modified_files: vec!["a.rs".into(), "b.rs".into()],
        });
        merged_dirty.objects.push(SessionEdge {
            object: "pr-merged".into(),
            kind: EdgeKind::Acted,
            main: true,
            count: 1,
            anchors: Vec::new(),
            anchor_details: Vec::new(),
            deep_url: None,
        });

        let mut aborted = live_view("s-abort", "Aborted run");
        aborted.activity = Activity::Idle;
        aborted.last_stop_reason = Some("aborted".into());

        let mut unshipped = live_view("s-unshipped", "Local draft");
        unshipped.activity = Activity::Idle;
        unshipped.worktree = Some(WorktreeView {
            id: "wt-unshipped".into(),
            path: "/work/unshipped".into(),
            folder: "~/work/unshipped".into(),
            head_oid: None,
            ahead: 2,
            behind: 0,
            dirty_count: 0,
            modified_files: Vec::new(),
        });

        let views = vec![waiting, merged_clean, merged_dirty, aborted, unshipped];

        let mut details = BTreeMap::new();
        let make_pr = |id: &str, num: u32, state: StateView| ObjectDetail {
            view: ObjectView {
                id: id.into(),
                kind: ObjectKind::PullRequest,
                label: format!("#{num} PR {num}"),
                url: Some(format!("https://github.com/acme/w/pull/{num}")),
                repository: Some("acme/w".into()),
                author: Some("jmq".into()),
                updated_at: Some("2025-12-28T00:00:00Z".into()),
                state,
                ci_state: None,
                review_decision: None,
                merge_state: None,
                unresolved_threads: 0,
                head_branch: None,
                base_branch: None,
                anchors: Vec::new(),
                authored: false,
                review_requested: false,
                inferred: false,
            },
            key: format!("acme/w#{num}"),
            title: format!("PR {num}"),
            title_source: TitleSource::Source,
            inference: None,
            fetched_at: None,
            resolution: None,
            sessions: Vec::new(),
        };
        details.insert(
            "pr-merged".into(),
            make_pr("pr-merged", 7, StateView::Merged),
        );

        let mut green_pr = make_pr("pr-green", 14, StateView::Open);
        green_pr.view.authored = true;
        green_pr.view.ci_state = Some(CiState::Success);
        green_pr.view.review_decision = Some(ReviewDecision::Approved);
        green_pr.view.merge_state = Some("clean".into());
        details.insert("pr-green".into(), green_pr);

        let mut stale_review = make_pr("pr-review", 99, StateView::Open);
        stale_review.view.review_requested = true;
        details.insert("pr-review".into(), stale_review);

        let cu = build_catch_up(
            &views,
            &details,
            &[],
            &[],
            &[],
            &[],
            &BTreeMap::new(),
            now_ms,
        );

        assert_eq!(
            cu.quick_wins.iter().map(|i| i.kind).collect::<Vec<_>>(),
            vec![CatchUpKind::SessionWaiting, CatchUpKind::ReadyToMergePr]
        );
        assert_eq!(cu.ready_to_close.len(), 2);
        // Clean tree comes first and exposes one-click ACP close; dirty tree
        // does not.
        assert!(cu.ready_to_close[0].safe_to_close);
        assert_eq!(cu.ready_to_close[0].close_session_ids, vec!["s-done-clean"]);
        assert!(!cu.ready_to_close[1].safe_to_close);
        assert!(cu.ready_to_close[1].close_session_ids.is_empty());
        assert_eq!(cu.ready_to_close[1].target_uri, "worktree:wt-dirty");

        assert_eq!(
            cu.missed.iter().map(|i| i.kind).collect::<Vec<_>>(),
            vec![
                CatchUpKind::AbortedSession,
                CatchUpKind::UnshippedChanges,
                CatchUpKind::StaleReviewRequest,
            ]
        );

        // Dismissing an item via triage_states hides it until its digest
        // changes.
        let mut triage = BTreeMap::new();
        triage.insert(
            cu.missed[0].key.clone(),
            TriageRecord {
                item_key: cu.missed[0].key.clone(),
                disposition: TriageDisposition::Seen,
                state_digest: cu.missed[0].state_digest.clone(),
                updated_at: 1,
            },
        );
        let cu2 = build_catch_up(&views, &details, &[], &[], &[], &[], &triage, now_ms);
        assert_eq!(cu2.missed.len(), 2);
        assert!(
            cu2.missed
                .iter()
                .all(|i| i.kind != CatchUpKind::AbortedSession)
        );
    }
}

//! Builds the graph: finds sessions, scans them, looks up the objects they
//! touch, and relates the sessions to each other. The model-backed parts
//! (summaries, initiatives, Slack inference) live in `think.rs`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::acp::{self, AcpHub};
use crate::actions;
use crate::discover::{self, Head, Root, SessionFile};
use crate::github::{self, CiState, Resolution, ReviewDecision, SourceKind, State};
use crate::harness::{self, ControlMode, HarnessKind, RootIndex};
use crate::keymap::KeymapConfig;
use crate::links::Links;
use crate::object::{EdgeKind, KindHint, ObjectAnchor, ObjectKey, hex, label};
use crate::relate::{self, OverlapDetail, OverlapSeverity, Reason, Subject};
use crate::store::{self, About, PinnedEdge, Store, StoredResolution, Used};
use crate::think::{Ask, Inference, Narration, PasteFacts};
use crate::transcript::{Context, Facts, Header, Last, Sighting, Tail, clip};
use crate::worktree::{self, Worktree, WorktreeView};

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
    /// Look objects up on GitHub.
    pub network: bool,
    /// How far back the history list reaches.
    pub history: Duration,
    /// Model asked for summaries, groupings and Slack inference; none disables them.
    pub model: Option<String>,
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
/// Seconds between two marks of one stored row as used. Cleaning counts in
/// days, so a row is not written on every build.
const MARK_EVERY: i64 = 24 * 60 * 60;
/// How often stored rows that nothing needs are removed, and how long past
/// the history window an unused row is kept.
const PRUNE_EVERY: Duration = Duration::from_secs(24 * 60 * 60);
const RETENTION: Duration = Duration::from_secs(30 * 24 * 60 * 60);
const TITLE_CHARS: usize = 80;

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
    let mid_turn =
        !tail.pending_tools.is_empty() || matches!(tail.last, Last::User | Last::ToolResult);
    match liveness {
        Liveness::Live => {
            if !tail.approvals.is_empty() || tail.pending_tools.values().any(|tool| tool == "ask") {
                Activity::WaitingOnUser
            } else if mid_turn {
                Activity::Working
            } else {
                match &tail.last {
                    // An aborted turn hands control back to the user.
                    Last::Assistant { stop_reason }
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
    pub liveness: Liveness,
    pub activity: Activity,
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectView {
    pub id: String,
    pub kind: ObjectKind,
    /// At most 50 characters.
    pub label: String,
    /// Absent for an object known only from pasted text.
    pub url: Option<String>,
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
pub struct OverlapView {
    pub sessions: [String; 2],
    pub severity: OverlapSeverity,
    pub details: Vec<OverlapDetail>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkstreamView {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    pub inferred: bool,
    pub sessions: Vec<String>,
    pub objects: Vec<String>,
    pub overlaps: usize,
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
    /// Model-assigned groups of sessions.
    pub initiatives: Vec<InitiativeView>,
    /// Groups of related sessions (model initiatives plus deterministic PR/branch clusters).
    pub workstreams: Vec<WorkstreamView>,
    /// Live session pairs working on overlapping pull requests, branches, worktrees or files.
    pub overlaps: Vec<OverlapView>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub muted_overlaps: Vec<[String; 2]>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pending_permissions: Vec<acp::PermissionView>,
    pub sessions: Vec<SessionView>,
    pub objects: Vec<ObjectView>,
}

pub struct Snapshot {
    pub graph: Graph,
    pub details: BTreeMap<String, ObjectDetail>,
    pub sightings: BTreeMap<String, Vec<SightingRef>>,
    /// Each session's own harness and transcript, by session id.
    pub transcripts: BTreeMap<String, (HarnessKind, PathBuf)>,
    /// The files each session's edit tools wrote, by session id, as
    /// absolute paths.
    pub written: BTreeMap<String, BTreeSet<String>>,
}

struct CachedHead {
    modified: SystemTime,
    size: u64,
    head: Option<Head>,
}

struct Loaded {
    modified: SystemTime,
    size: u64,
    facts: Facts,
}

pub(crate) struct Discovered {
    pub(crate) file: SessionFile,
    pub(crate) head: Head,
    pub(crate) liveness: Liveness,
}

pub(crate) struct MergedEdge {
    pub(crate) kind: EdgeKind,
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
    resolve_after: Option<Instant>,
    /// Model replies by question digest.
    pub(crate) replies: HashMap<String, String>,
    /// Questions the latest build of open sessions wants answered.
    pub(crate) wanted: BTreeMap<String, (About, Ask)>,
    /// Questions being asked, with what each is about.
    pub(crate) in_flight: HashMap<String, About>,
    /// Questions whose transcript entry is gone.
    pub(crate) unanswerable: HashSet<String>,
    pub(crate) model_after: Option<Instant>,
    /// Pasted threads by question digest; `None` when the reply found none.
    pub(crate) pastes: HashMap<String, Option<PasteFacts>>,
    /// The latest grouping, as (name, session ids), shown to the model so
    /// names stay stable.
    pub(crate) last_initiatives: Vec<InitiativeView>,
    pinned: Vec<PinnedEdge>,
    muted_overlaps: BTreeSet<[String; 2]>,
    superseded: BTreeMap<String, String>,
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
    pruned: Option<Instant>,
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

fn unix_millis(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

impl Engine {
    pub async fn open(cfg: Config) -> Result<Engine, store::Error> {
        let store = Store::open(&cfg.state_dir.join("switchboard.db"), unix_seconds()).await?;
        let mut engine = Engine {
            cfg,
            store,
            heads: HashMap::new(),
            transcripts: HashMap::new(),
            resolutions: HashMap::new(),
            worktrees: worktree::Cache::default(),
            branches: HashMap::new(),
            branch_prs: HashMap::new(),
            resolve_after: None,
            replies: HashMap::new(),
            wanted: BTreeMap::new(),
            in_flight: HashMap::new(),
            unanswerable: HashSet::new(),
            model_after: None,
            pastes: HashMap::new(),
            last_initiatives: Vec::new(),
            pinned: Vec::new(),
            muted_overlaps: BTreeSet::new(),
            superseded: BTreeMap::new(),
            links: None,
            acp: None,
            hosted: Arc::default(),
            version: 0,
            fingerprint: String::new(),
            marked: Marked::default(),
            replies_used: Vec::new(),
            pruned: None,
        };
        engine.load().await?;
        Ok(engine)
    }

    pub fn attach_runtime(&mut self, links: Arc<Links>, acp: Arc<AcpHub>) {
        self.links = Some(links);
        self.acp = Some(acp);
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
        self.muted_overlaps = self.store.muted_overlaps().await?.into_iter().collect();
        self.superseded = self
            .store
            .superseded_sessions()
            .await?
            .into_iter()
            .collect();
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
            eprintln!(
                "removed stale rows: {} transcripts, {} objects, {} branches, {} model replies",
                pruned.transcripts, pruned.objects, pruned.branches, pruned.model_replies
            );
            // What was read at start may name rows that are now gone.
            self.load().await?;
        }
        Ok(())
    }

    /// Brings the graph of open sessions up to date and returns it.
    pub async fn refresh(&mut self) -> Result<Arc<Snapshot>, store::Error> {
        let (sessions, lease_error) = self.discover().await;
        let history_count = sessions.iter().filter(|s| self.in_history(s)).count();
        let live: Vec<&Discovered> = sessions
            .iter()
            .filter(|s| s.liveness == Liveness::Live)
            .collect();
        let shown = vec![true; live.len()];
        self.wanted.clear();
        let mut snapshot = self.build(&live, &shown, Thinking::Ask).await?;
        self.mark_replies().await?;
        self.prune(&sessions).await?;
        snapshot.graph.lease_error = lease_error;
        snapshot.graph.history_count = history_count;

        // A struct of strings, numbers and enums cannot fail to encode.
        let encoded = serde_json::to_vec(&snapshot.graph).unwrap_or_default();
        let fingerprint = hex(&Sha256::digest(&encoded));
        if fingerprint != self.fingerprint {
            self.fingerprint = fingerprint;
            self.version += 1;
        }
        snapshot.graph.version = self.version;
        snapshot.graph.generated_at = unix_millis(SystemTime::now());
        Ok(Arc::new(snapshot))
    }

    /// Sessions that are not open and were written within the history window,
    /// newest first. Open sessions take part only as relation targets.
    pub async fn history(&mut self) -> Result<Arc<Snapshot>, store::Error> {
        let (sessions, lease_error) = self.discover().await;
        let participants: Vec<&Discovered> = sessions
            .iter()
            .filter(|s| s.liveness == Liveness::Live || self.in_history(s))
            .collect();
        let shown: Vec<bool> = participants
            .iter()
            .map(|s| s.liveness != Liveness::Live)
            .collect();
        let mut snapshot = self
            .build(&participants, &shown, Thinking::StoredOnly)
            .await?;
        self.mark_replies().await?;
        snapshot.graph.sessions.sort_by(|a, b| {
            (std::cmp::Reverse(a.modified), &a.id).cmp(&(std::cmp::Reverse(b.modified), &b.id))
        });
        snapshot.graph.lease_error = lease_error;
        snapshot.graph.history_count = snapshot.graph.sessions.len();
        snapshot.graph.version = self.version;
        snapshot.graph.generated_at = unix_millis(SystemTime::now());
        Ok(Arc::new(snapshot))
    }

    fn in_history(&self, session: &Discovered) -> bool {
        session.liveness != Liveness::Live
            && SystemTime::now()
                .duration_since(session.file.modified)
                .is_ok_and(|age| age <= self.cfg.history)
    }

    /// Scans `participants`, relates them, and renders those marked in `shown`.
    async fn build(
        &mut self,
        participants: &[&Discovered],
        shown: &[bool],
        thinking: Thinking,
    ) -> Result<Snapshot, store::Error> {
        let terminals: Vec<HashMap<PathBuf, String>> =
            self.cfg.roots.iter().map(discover::terminals).collect();
        let mut assembled = Vec::new();
        for session in participants {
            assembled.push(self.assemble(session).await?);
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
        let inferences = self.infer_slack(participants, shown, &mut assembled, thinking);
        let mut wanted: Vec<ObjectKey> = assembled
            .iter()
            .zip(shown)
            .filter(|(_, shown)| **shown)
            .flat_map(|(parts, _)| &parts.edges)
            .filter(|(_, edge)| edge.kind >= EdgeKind::Viewed)
            .map(|(key, _)| key.clone())
            .collect();
        let mut wanted_branches: Vec<(String, String)> = Vec::new();
        for parts in &assembled {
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
        self.resolve(wanted, wanted_branches).await?;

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
                edge.kind = edge.kind.max(EdgeKind::Branch);
                edge.hint = Some(KindHint::PullRequest);
                edge.note = Some(format!(
                    "The session works on branch {branch}, the head of this pull request."
                ));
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

        // Names, topic tags, and Opus-low short summaries.
        let mut narrations = Vec::new();
        for (index, (session, parts)) in participants.iter().zip(&assembled).enumerate() {
            let strong: Vec<String> = parts
                .edges
                .iter()
                .filter(|(_, edge)| edge.kind >= EdgeKind::Viewed)
                .map(|(key, edge)| {
                    self.object_detail(
                        key,
                        hints.get(key).copied().or(edge.hint),
                        inferences.get(key),
                    )
                    .view
                    .label
                })
                .collect();
            let asking = if shown[index] {
                thinking
            } else {
                Thinking::StoredOnly
            };
            narrations.push(self.narrate(session, &strong, asking));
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
            Thinking::Ask => self.group(
                participants,
                &assembled,
                &narrations,
                &inferences,
            ),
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
                    terminals[session.file.root]
                        .get(&session.file.path)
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

        let overlaps: Vec<OverlapView> = raw_overlaps
            .iter()
            .filter(|ov| shown[ov.a] && shown[ov.b])
            .filter_map(|ov| {
                let a = participants[ov.a].head.header.id.clone();
                let b = participants[ov.b].head.header.id.clone();
                let pair = if a <= b {
                    [a.clone(), b.clone()]
                } else {
                    [b.clone(), a.clone()]
                };
                (!self.muted_overlaps.contains(&pair)).then_some(OverlapView {
                    sessions: [a, b],
                    severity: ov.severity,
                    details: ov.details.clone(),
                })
            })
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

        let workstreams = build_workstreams(&views, &details, &initiative_views, &overlaps);
        let mut group_slot: HashMap<String, String> = HashMap::new();
        for ws in &workstreams {
            for sid in &ws.sessions {
                group_slot.insert(sid.clone(), format!("0:{}", ws.id));
            }
        }
        let mut group_urgency: HashMap<String, (Activity, std::cmp::Reverse<u64>)> = HashMap::new();
        for v in &views {
            let slot = group_slot
                .get(&v.id)
                .cloned()
                .unwrap_or_else(|| format!("1:{}", v.id));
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
            let slot_a = group_slot
                .get(&a.id)
                .cloned()
                .unwrap_or_else(|| format!("1:{}", a.id));
            let slot_b = group_slot
                .get(&b.id)
                .cloned()
                .unwrap_or_else(|| format!("1:{}", b.id));
            (
                group_urgency[&slot_a],
                &slot_a,
                a.activity,
                std::cmp::Reverse(a.modified),
                &a.id,
            )
                .cmp(&(
                    group_urgency[&slot_b],
                    &slot_b,
                    b.activity,
                    std::cmp::Reverse(b.modified),
                    &b.id,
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
        workstreams.sort_by_key(|ws| {
            ws.sessions
                .first()
                .and_then(|sid| order.get(sid.as_str()).copied())
                .unwrap_or(usize::MAX)
        });

        let mut objects: Vec<ObjectView> = details.values().map(|d| d.view.clone()).collect();
        objects.sort_by(|a, b| (&a.label, &a.id).cmp(&(&b.label, &b.id)));
        let pending_permissions = self.hosted.permissions.clone();
        Ok(Snapshot {
            graph: Graph {
                version: 0,
                generated_at: 0,
                lease_error: None,
                history_count: 0,
                history_days: self.cfg.history.as_secs() / (24 * 60 * 60),
                initiatives: initiative_views,
                workstreams,
                overlaps,
                muted_overlaps,
                pending_permissions,
                sessions: views,
                objects,
            },
            details,
            sightings,
            transcripts,
            written,
        })
    }

    /// Lists sessions across all configured roots and queries each harness for
    /// open sessions. A failed omp lease query leaves leased sessions with
    /// unknown liveness and returns the reason.
    async fn discover(&mut self) -> (Vec<Discovered>, Option<String>) {
        self.hosted = self
            .acp
            .as_ref()
            .map(|hub| hub.snapshot())
            .unwrap_or_default();
        let indices: Vec<RootIndex> = self
            .cfg
            .roots
            .iter()
            .map(|r| RootIndex::load(r.harness, &r.base))
            .collect();
        let files = discover::session_files(&self.cfg.roots);
        let present: HashSet<&PathBuf> = files.iter().map(|f| &f.path).collect();
        self.heads.retain(|path, _| present.contains(path));
        self.transcripts
            .retain(|path, _| path.exists() || present.contains(path));

        // One file per session id; a copied file keeps its id, so the newest wins.
        let mut by_id: BTreeMap<String, (SessionFile, Head)> = BTreeMap::new();
        for file in files {
            let harness = self.cfg.roots[file.root].harness;
            let cached = self.heads.get(&file.path);
            if cached.is_none_or(|c| c.modified != file.modified || c.size != file.size) {
                let head = match discover::read_head_for(harness, &file.path, &indices[file.root]) {
                    Ok(head) => head,
                    Err(err) => {
                        eprintln!("cannot read {}: {err}", file.path.display());
                        None
                    }
                };
                self.heads.insert(
                    file.path.clone(),
                    CachedHead {
                        modified: file.modified,
                        size: file.size,
                        head,
                    },
                );
            }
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
        let held = if leased.is_empty() {
            Ok(HashSet::new())
        } else {
            discover::held_leases(&self.cfg.omp, &leased).await
        };
        let lease_error = held.as_ref().err().cloned();

        let has_harness = |wanted: HarnessKind| {
            by_id
                .values()
                .any(|(file, _)| self.cfg.roots[file.root].harness == wanted)
        };
        let claude_live = if has_harness(HarnessKind::Claude) {
            Some(harness::active_claude_sessions(&self.cfg.claude).await)
        } else {
            None
        };
        let mut agy_live_ids: Option<Result<HashSet<String>, String>> = None;
        if has_harness(HarnessKind::Antigravity) {
            let mut ids = HashSet::new();
            let mut err_out = None;
            for root in self
                .cfg
                .roots
                .iter()
                .filter(|r| r.harness == HarnessKind::Antigravity)
            {
                match harness::open_files_in_dir(&self.cfg.lsof, &root.base.join("presence"), false)
                    .await
                {
                    Ok(paths) => {
                        for path in paths {
                            if path.extension().is_some_and(|e| e == "lock")
                                && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
                            {
                                ids.insert(HarnessKind::Antigravity.format_id(stem));
                            }
                        }
                    }
                    Err(err) => err_out = Some(err),
                }
            }
            agy_live_ids = Some(match err_out {
                Some(err) if ids.is_empty() => Err(err),
                _ => Ok(ids),
            });
        }
        let mut open_transcript_paths: HashMap<usize, Result<HashSet<PathBuf>, String>> =
            HashMap::new();
        for (root_idx, root) in self.cfg.roots.iter().enumerate() {
            if matches!(root.harness, HarnessKind::Codex | HarnessKind::Gemini)
                && by_id.values().any(|(f, _)| f.root == root_idx)
            {
                let res = harness::open_files_in_dir(&self.cfg.lsof, &root.sessions, true).await;
                open_transcript_paths.insert(root_idx, res);
            }
        }

        let acp_hosted: HashMap<String, acp::AcpSessionView> = self
            .hosted
            .sessions
            .iter()
            .map(|s| (s.session.clone(), s.clone()))
            .collect();

        let mut sessions: Vec<Discovered> = by_id
            .into_iter()
            .map(|(id, (file, head))| {
                let root = &self.cfg.roots[file.root];
                let liveness = if acp_hosted.contains_key(&id) {
                    Liveness::Live
                } else {
                    match root.harness {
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
                    }
                };
                Discovered {
                    file,
                    head,
                    liveness,
                }
            })
            .collect();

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
            sessions.push(Discovered {
                file: SessionFile {
                    root: root_idx,
                    path: self
                        .cfg
                        .state_dir
                        .join(format!("acp-{}.virtual", id.replace(':', "_"))),
                    modified: SystemTime::now(),
                    size: 0,
                },
                head: Head {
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
        (sessions, lease_error)
    }

    /// Scans a session's transcripts and merges their facts.
    async fn assemble(&mut self, session: &Discovered) -> Result<Assembled, store::Error> {
        let harness = self.cfg.roots[session.file.root].harness;
        let header = &session.head.header;
        let is_live = session.liveness == Liveness::Live;
        let worktree = self
            .worktrees
            .probe(&self.cfg.git, &header.cwd, is_live)
            .await;
        let repository = worktree.as_ref().and_then(|wt| wt.repository.clone());
        let subagents = match harness {
            HarnessKind::Omp | HarnessKind::Pi | HarnessKind::Claude => {
                discover::subagent_transcripts(&session.file.path)
            }
            HarnessKind::Antigravity | HarnessKind::Gemini | HarnessKind::Codex => Vec::new(),
        };
        let id = &header.id;
        self.scan(
            harness,
            &session.file.path,
            id,
            repository.as_deref(),
            &header.cwd,
            true,
        )
        .await?;
        for path in &subagents {
            self.scan(harness, path, id, repository.as_deref(), &header.cwd, false)
                .await?;
        }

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

        let branch = self
            .record_branch(
                session,
                worktree.as_ref().and_then(|wt| wt.sample.branch.as_deref()),
            )
            .await?;
        Ok(Assembled {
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
    async fn scan(
        &mut self,
        harness: HarnessKind,
        path: &Path,
        session_id: &str,
        default_repo: Option<&str>,
        cwd: &str,
        human: bool,
    ) -> Result<(), store::Error> {
        let Ok(meta) = std::fs::metadata(path) else {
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
        let modified = meta.modified().unwrap_or(UNIX_EPOCH);
        if self
            .transcripts
            .get(path)
            .is_some_and(|l| l.modified == modified && l.size == meta.len())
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
        let context = Context {
            default_repo,
            human,
            cwd,
        };
        let facts = match harness::scan(harness, path, previous, &context) {
            Ok(facts) => facts,
            Err(err) => {
                eprintln!("cannot scan {}: {err}", path.display());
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
                modified,
                size: meta.len(),
                facts,
            },
        );
        Ok(())
    }

    /// The branch a session works on: sampled from its worktree while it is
    /// open, remembered afterwards.
    async fn record_branch(
        &mut self,
        session: &Discovered,
        sampled: Option<&str>,
    ) -> Result<Option<String>, store::Error> {
        let id = &session.head.header.id;
        let now = unix_seconds();
        if mark_due(self.marked.branches.get(id), now) {
            self.store.mark_used(Used::Branch(id), now).await?;
            self.marked.branches.insert(id.clone(), now);
        }
        if session.liveness != Liveness::Live {
            return Ok(self.branches.get(id).cloned());
        }
        if let Some(branch) = sampled
            && self.branches.get(id).map(String::as_str) != Some(branch)
        {
            self.store.put_branch(id, branch, now).await?;
            self.branches.insert(id.clone(), branch.to_owned());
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
    ) -> Result<(), store::Error> {
        let now = unix_seconds();
        for key in &wanted {
            if mark_due(self.marked.objects.get(key), now) {
                self.store.mark_used(Used::Object(key), now).await?;
                self.marked.objects.insert(key.clone(), now);
            }
        }
        if !self.may_resolve() {
            return Ok(());
        }
        let mut due_keys: Vec<ObjectKey> = wanted
            .into_iter()
            .filter(|key| matches!(key, ObjectKey::GitHub { .. } | ObjectKey::Commit { .. }))
            .filter(|key| match self.resolutions.get(key) {
                None => true,
                Some((fetched_at, resolution)) => {
                    let ttl = match resolution {
                        Resolution::Unresolved { .. } => UNRESOLVED_TTL,
                        Resolution::Resolved(source) => match source.state {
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

        let mut key_at = 0;
        let mut branch_at = 0;
        for _ in 0..RESOLVE_BATCHES {
            if key_at >= due_keys.len() && branch_at >= due_branches.len() {
                break;
            }
            let take_keys = (due_keys.len() - key_at).min(github::BATCH);
            let room = github::BATCH - take_keys;
            let take_branches = (due_branches.len() - branch_at).min(room);
            let keys_slice = &due_keys[key_at..key_at + take_keys];
            let branches_slice = &due_branches[branch_at..branch_at + take_branches];
            key_at += take_keys;
            branch_at += take_branches;

            match github::resolve_batch(&self.cfg.gh, keys_slice, branches_slice).await {
                Ok(batch) => {
                    for (key, resolution) in batch.objects {
                        let stored = StoredResolution {
                            key,
                            fetched_at: now,
                            resolution,
                        };
                        self.store.put_resolution(&stored).await?;
                        self.resolutions
                            .insert(stored.key, (stored.fetched_at, stored.resolution));
                    }
                    let stamped = Instant::now();
                    for (pair, found) in batch.branches {
                        let key = match found {
                            Some((key, source)) => {
                                let stored = StoredResolution {
                                    key,
                                    fetched_at: now,
                                    resolution: Resolution::Resolved(Box::new(source)),
                                };
                                self.store.put_resolution(&stored).await?;
                                self.marked.objects.insert(stored.key.clone(), now);
                                self.resolutions.insert(
                                    stored.key.clone(),
                                    (stored.fetched_at, stored.resolution),
                                );
                                Some(stored.key)
                            }
                            None => None,
                        };
                        self.branch_prs.insert(pair, (stamped, key));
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
        objects.sort_by(|(a_key, a), (b_key, b)| {
            (std::cmp::Reverse(a.kind), std::cmp::Reverse(a.count), a_key).cmp(&(
                std::cmp::Reverse(b.kind),
                std::cmp::Reverse(b.count),
                b_key,
            ))
        });
        let root = &self.cfg.roots[session.file.root];
        let harness = root.harness;
        let id = session.head.header.id.clone();
        let acp_state = self
            .hosted
            .sessions
            .iter()
            .find(|hosted| hosted.session == id)
            .map(|hosted| {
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
        let derived_activity = match acp_state {
            Some((_, true)) => Activity::WaitingOnUser,
            Some((true, false)) => Activity::Working,
            Some((false, false)) if facts.tail.last == Last::Nothing => Activity::Idle,
            _ => activity(session.liveness, &facts.tail),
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
            liveness: session.liveness,
            activity: derived_activity,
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
        ObjectDetail {
            view: ObjectView {
                id: key.id(),
                kind,
                label: label(&title),
                url: source
                    .map(|s| s.url.clone())
                    .or_else(|| key.url_with_hint(hint)),
                state,
                ci_state: source.and_then(|s| s.ci_state),
                review_decision: source.and_then(|s| s.review_decision),
                merge_state: source.and_then(|s| s.merge_state.clone()),
                unresolved_threads: source.map_or(0, |s| s.unresolved_threads),
                head_branch: source.and_then(|s| s.head_branch.clone()),
                base_branch: source.and_then(|s| s.base_branch.clone()),
                anchors: source.map(|s| s.anchors.clone()).unwrap_or_default(),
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

/// Combines model-assigned initiatives with deterministic overlap/lineage
/// clusters of ungrouped sessions so overlapping sessions share a workstream
/// even when model use is off or has not answered yet.
fn build_workstreams(
    views: &[SessionView],
    details: &BTreeMap<String, ObjectDetail>,
    initiatives: &[InitiativeView],
    overlaps: &[OverlapView],
) -> Vec<WorkstreamView> {
    let by_id: HashMap<&str, &SessionView> = views.iter().map(|v| (v.id.as_str(), v)).collect();
    let collect_objects = |members: &[String]| -> Vec<String> {
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        for sid in members {
            if let Some(session) = by_id.get(sid.as_str()) {
                for edge in &session.objects {
                    if edge.kind >= EdgeKind::Viewed && seen.insert(edge.object.clone()) {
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
            .filter(|ov| members.contains(&ov.sessions[0]) && members.contains(&ov.sessions[1]))
            .count()
    };

    let mut assigned: HashSet<&str> = HashSet::new();
    let mut workstreams = Vec::new();
    for init in initiatives {
        for sid in &init.sessions {
            assigned.insert(sid.as_str());
        }
        let id = hex(&Sha256::digest(format!("init:{}", init.name).as_bytes())[..6]);
        workstreams.push(WorkstreamView {
            id,
            name: init.name.clone(),
            summary: init.summary.clone(),
            inferred: true,
            objects: collect_objects(&init.sessions),
            overlaps: count_overlaps(&init.sessions),
            sessions: init.sessions.clone(),
        });
    }

    // Group remaining live sessions connected by an overlap or lineage.
    let unassigned: Vec<&SessionView> = views
        .iter()
        .filter(|v| v.liveness == Liveness::Live && !assigned.contains(v.id.as_str()))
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
            name,
            summary: None,
            inferred: false,
            overlaps: count_overlaps(&members),
            objects,
            sessions: members,
        });
    }
    workstreams
}

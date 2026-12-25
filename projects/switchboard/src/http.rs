//! The local web page and its JSON API.
//!
//! The API serves transcript excerpts, so it answers only requests addressed
//! to the loopback origin, made by the page itself, and signed in with the
//! token from the state directory.

use std::collections::{HashMap, HashSet, VecDeque};
use std::convert::Infallible;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Path, Query, Request, State};
use axum::http::header::{
    AUTHORIZATION, CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, COOKIE, HOST, ORIGIN,
    REFERRER_POLICY, SET_COOKIE, X_CONTENT_TYPE_OPTIONS,
};
use axum::http::{HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodFilter, get, on, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::{Semaphore, mpsc, oneshot, watch};
use tokio::task::JoinSet;
use tokio_stream::wrappers::{BroadcastStream, WatchStream};
use tokio_stream::{Stream, StreamExt};

use crate::acp::{AcpHub, AutoFork, DeliveryMode, PromptError, ResumeError, WorkDir};
use crate::actions::{self, CacheTarget, DaemonAction};
use crate::artifact;
use crate::auth::{TICKET_PATH, Ticket, Token};
use crate::bridge::{Action, Bridge, CommandError};
use crate::command_probe::{CommandProbe, ProbeError};
use crate::control::{self, CommandView, Control, Runs, TypedOutcome};
use crate::diagram::{
    self, DiagramFailure, DiagramPlanItem, DiagramPlanSummary, EntityAliasTable, ProjectDiagram,
};
use crate::engine::{
    EntityOverridePatch, ProjectDashboardPatch, ProjectPhase, SessionView, Snapshot, StateView,
    SuggestionInput, SuggestionPatch,
};
use crate::github::Resolution;
use crate::harness::{self, ControlMode, HarnessKind};
use crate::intent::{self, IntentParse};
use crate::keymap::KeymapConfig;
use crate::leverage;
use crate::llm::{
    self, ProjectDashboardBrief, ProjectDashboardInput, ProjectDashboardPr, ProjectDashboardSession,
};
use crate::object::{self, EdgeKind};
use crate::orchestrator::{self, OrchestratorManager, UiContext};
use crate::relate::OverlapDetail;
use crate::review::{
    self, Brief, Mark, Owner, Plan, Review, Reviewed, StatedPlan, Tools, Unavailable,
};
use crate::store::{
    OrchestratorSessionRecord, ProjectDashboardOverride, SuggestionStatus, TriageDisposition,
    WorkstreamStatus,
};
use crate::svg;
use crate::think::{activity_words, ci_words, review_words};
use crate::transcript::{EvidenceError, clip};
use crate::transform::{self, TransformConfig};
use crate::watch::{self as watch_mod, EventTrigger, Watch, WatchRepeat, WatchStatus};
use crate::worktree;

/// Bytes of an entry shown around the match before the reader asks for more.
const EXCERPT_BYTES: usize = 4096;

/// Engine state mutations requested over `POST /api/actions`.
pub enum Mutation {
    PinObject {
        session: String,
        target: String,
        note: Option<String>,
    },
    PinObjects {
        pins: Vec<(String, String, Option<String>)>,
    },
    UnpinObject {
        session: String,
        object: String,
    },
    MuteOverlap {
        sessions: [String; 2],
    },
    UnmuteOverlap {
        sessions: [String; 2],
    },
    MarkSuperseded {
        donor: String,
        survivor: String,
    },
    UnmarkSuperseded {
        donor: String,
    },
    UpsertProject {
        id: Option<String>,
        name: String,
        hue: Option<String>,
    },
    DeleteProject {
        id: String,
    },
    UpsertWorkstream {
        id: Option<String>,
        name: Option<String>,
        project_id: Option<String>,
        status: Option<WorkstreamStatus>,
        summary: Option<String>,
        decisions: Option<String>,
    },
    DeleteWorkstream {
        id: String,
    },
    MoveSession {
        sessions: Vec<String>,
        workstream_id: Option<String>,
    },
    TriageMark {
        items: Vec<(String, String)>,
        disposition: Option<TriageDisposition>,
    },
    CreateWatch {
        id: Option<String>,
        target_session: String,
        raw_text: String,
        trigger: EventTrigger,
        repeat: WatchRepeat,
        baseline_fingerprint: Option<String>,
        evaluate_now: bool,
    },
    PatchWatch {
        id: String,
        status: Option<WatchStatus>,
        repeat: Option<WatchRepeat>,
        recompiled: Option<(String, EventTrigger)>,
        current_fingerprint: Option<String>,
        evaluate_now: bool,
    },
    DeleteWatch {
        id: String,
    },
    LinkNodes {
        a: String,
        b: String,
        note: Option<String>,
    },
    UnlinkNodes {
        a: String,
        b: String,
    },
    /// Have models read `subject` for the review of `session`.
    AskReading {
        subject: leverage::ReviewTarget,
        session: String,
        again: bool,
    },
    /// Keep what the reviewer said of a flag of the reading `reading`, as
    /// it stood when it ended at `read_at`.
    AnswerFlag {
        reading: String,
        read_at: i64,
        flag: usize,
        answer: leverage::FlagVerdict,
    },
    /// A verdict was recorded in `worktree`: what is left to read there
    /// has changed.
    ReviewMarked {
        worktree: String,
    },
    SetEntityOverride {
        patch: EntityOverridePatch,
    },
    ClearEntityOverride {
        uri: String,
    },
    UpdateProjectDashboard {
        patch: ProjectDashboardPatch,
    },
    ClearProjectDashboardOverride {
        project_id: String,
    },
    UpsertProjectDiagram {
        project_id: String,
        index: Option<usize>,
        match_title: Option<String>,
        diagram: ProjectDiagram,
        base_diagrams: Vec<ProjectDiagram>,
        source: Option<String>,
    },
    DeleteProjectDiagram {
        project_id: String,
        index: Option<usize>,
        title: Option<String>,
        base_diagrams: Vec<ProjectDiagram>,
    },
    InvalidateCache {
        target: CacheTarget,
    },
    CreateSuggestion {
        input: SuggestionInput,
    },
    UpdateSuggestion {
        patch: SuggestionPatch,
    },
    DeleteSuggestion {
        id: String,
    },
    RecordOrchestratorSession {
        record: OrchestratorSessionRecord,
    },
    SetActiveOrchestratorSession {
        session_id: Option<String>,
    },
}

/// Work only the engine's owner can do, asked for by a request handler.
pub enum EngineRequest {
    /// Build the history list.
    History {
        reply: oneshot::Sender<Result<Arc<Snapshot>, String>>,
    },
    /// Apply a graph curation action and republish the live snapshot.
    Mutate {
        mutation: Box<Mutation>,
        reply: oneshot::Sender<Result<serde_json::Value, String>>,
    },
    /// Force a fresh project compilation run on the next build.
    RefreshProjects {
        reply: oneshot::Sender<Result<(), String>>,
    },
    /// Read a cached model reply by digest from the engine's store.
    GetModelReply {
        digest: String,
        reply: oneshot::Sender<Option<String>>,
    },
    /// Store a model reply by digest in the engine's store.
    PutModelReply {
        digest: String,
        task: &'static str,
        body: String,
        reply: oneshot::Sender<Result<(), String>>,
    },
}

/// Cached history snapshot paired with the monotonic history epoch at which it
/// was built. `epoch: None` marks the cache stale while keeping the snapshot
/// available for in-flight `?scope=history` reads.
pub struct CachedHistory {
    pub epoch: Option<u64>,
    pub snapshot: Arc<Snapshot>,
}

pub struct AppState {
    /// Open sessions.
    pub snapshot: RwLock<Arc<Snapshot>>,
    /// The history list as last built; object lookups in it refer to this.
    pub history: RwLock<Option<CachedHistory>>,
    /// Monotonic epoch bumped whenever live snapshots change or history is
    /// invalidated, preventing a concurrent build from caching a stale result.
    pub history_epoch: AtomicU64,
    /// Held while the history list is built, so that callers who need it
    /// at once wait for one build instead of queueing one each.
    pub history_build: tokio::sync::Mutex<()>,
    pub version: watch::Sender<u64>,
    pub jobs: mpsc::Sender<EngineRequest>,
    /// `Host` header values that name this server.
    pub hosts: Vec<String>,
    pub token: Token,
    /// Name of the sign-in cookie. Cookies ignore the port, so the name
    /// carries it: two daemons on one machine keep separate sign-ins.
    pub cookie: String,
    /// Connections from the sessions themselves.
    pub bridge: Arc<Bridge>,
    /// Sessions hosted directly by Switchboard: omp over its RPC mode, other
    /// agents over ACP.
    pub acp: Arc<AcpHub>,
    /// omp's commands by directory, for terminal sessions.
    pub command_probe: CommandProbe,
    pub open_bin: std::path::PathBuf,
    pub editor_bin: std::path::PathBuf,
    /// Asked which commits are a session's and what in them needs review.
    pub git_bin: std::path::PathBuf,
    pub trueflow_bin: std::path::PathBuf,
    /// Where a plan for someone else's repository is written.
    pub plans_dir: std::path::PathBuf,
    pub runner: Option<Arc<crate::llm::LlmRunner>>,
    /// The model that compiles projects and writes per-project dashboards.
    pub project_runner: Option<Arc<crate::llm::LlmRunner>>,
    /// The model asked what might be typed into a box: a quicker one, since
    /// the answer is waited on with the box already open.
    pub suggester: Option<Arc<crate::llm::LlmRunner>>,
    pub keymap: KeymapConfig,
    pub transforms: TransformConfig,
    pub suggested: SuggestionCache,
    pub dashboards: ProjectDashboardCache,
    /// Dedicated Switchboard orchestrator session manager.
    pub orchestrator: Arc<OrchestratorManager>,
    /// Bumped whenever orchestrator status/threads/context change.
    pub orchestrator_seq: watch::Sender<u64>,
    /// Where `switchboard open` leaves a sign-in ticket and the page that
    /// leads a browser to it.
    pub state_dir: std::path::PathBuf,
    /// Flips to `true` on daemon shutdown so open `/api/events` SSE streams end cleanly.
    pub stopped: watch::Receiver<bool>,
    /// Transcript reads the page asked for.
    pub reads: ReadPool,
}

/// Transcript reads that run at once. A read the page has given up on still
/// runs to its end, and each one holds an index of the transcript and the
/// entries it shows; without a bound, a page that asks faster than reads
/// finish multiplies that.
const READS_AT_ONCE: usize = 4;

pub struct ReadPool(Arc<Semaphore>);

impl Default for ReadPool {
    fn default() -> ReadPool {
        ReadPool(Arc::new(Semaphore::new(READS_AT_ONCE)))
    }
}

impl ReadPool {
    /// Runs `read` on a blocking thread once one of the slots is free, and
    /// holds the slot until `read` returns, whether or not the caller still
    /// waits for it.
    async fn run<T: Send + 'static>(
        &self,
        read: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, String> {
        let permit = Arc::clone(&self.0)
            .acquire_owned()
            .await
            .map_err(|err| err.to_string())?;
        tokio::task::spawn_blocking(move || {
            let value = read();
            drop(permit);
            value
        })
        .await
        .map_err(|err| err.to_string())
    }
}

/// Questions whose suggestions are kept; the oldest goes first.
const SUGGESTED_MAX: usize = 32;

/// Suggestions already made, by the question that led to them, so that
/// asking again about work that has not changed does not wait on the model.
#[derive(Default)]
pub struct SuggestionCache(Mutex<VecDeque<(String, Vec<Suggestion>)>>);

impl SuggestionCache {
    // A poisoned lock still holds a complete list: entries are added whole.
    fn get(&self, question: &str) -> Option<Vec<Suggestion>> {
        let kept = self.0.lock().unwrap_or_else(|e| e.into_inner());
        kept.iter()
            .find(|(asked, _)| asked == question)
            .map(|(_, suggestions)| suggestions.clone())
    }

    fn keep(&self, question: String, suggestions: Vec<Suggestion>) {
        let mut kept = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if kept.len() == SUGGESTED_MAX {
            kept.pop_front();
        }
        kept.push_back((question, suggestions));
    }
}

/// Cached project dashboards kept in memory, bounded LRU.
const DASHBOARDS_MAX: usize = 48;

/// In-memory cache and per-project single-flight locks for lazy Stage 2
/// project dashboard generation.
#[derive(Default)]
pub struct ProjectDashboardCache {
    entries: Mutex<VecDeque<(String, String, ProjectDashboardBrief)>>,
    locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl ProjectDashboardCache {
    fn get(&self, digest: &str) -> Option<ProjectDashboardBrief> {
        let kept = self.entries.lock().unwrap_or_else(|e| e.into_inner());

        kept.iter()
            .find(|(_, key, _)| key == digest)
            .map(|(_, _, brief)| brief.clone())
    }

    fn latest_for_project(&self, project_id: &str) -> Option<ProjectDashboardBrief> {
        let kept = self.entries.lock().unwrap_or_else(|e| e.into_inner());

        kept.iter()
            .rev()
            .find(|(pid, _, _)| pid == project_id)
            .map(|(_, _, brief)| brief.clone())
    }

    fn keep(&self, project_id: String, digest: String, brief: ProjectDashboardBrief) {
        let mut kept = self.entries.lock().unwrap_or_else(|e| e.into_inner());

        if let Some(pos) = kept.iter().position(|(_, key, _)| key == &digest) {
            kept.remove(pos);
        } else if kept.len() == DASHBOARDS_MAX {
            kept.pop_front();
        }

        kept.push_back((project_id, digest, brief));
    }

    pub fn clear_project(&self, project_id: &str) {
        let mut kept = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        kept.retain(|(pid, _, _)| pid != project_id);
    }

    pub fn clear_all(&self) {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    fn lock_for(&self, project_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut map = self.locks.lock().unwrap_or_else(|e| e.into_inner());

        if let Some(existing) = map.get(project_id) {
            return Arc::clone(existing);
        }

        // Keep the lock table bounded by dropping entries no request holds.
        if map.len() >= DASHBOARDS_MAX * 2 {
            map.retain(|_, lock| Arc::strong_count(lock) > 1);
        }

        let lock = Arc::new(tokio::sync::Mutex::new(()));
        map.insert(project_id.to_owned(), Arc::clone(&lock));
        lock
    }
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Scope {
    #[default]
    Live,
    History,
}

impl AppState {
    // A poisoned lock still holds a complete value: writers only swap the Arc.
    fn live(&self) -> Arc<Snapshot> {
        Arc::clone(&self.snapshot.read().unwrap_or_else(|e| e.into_inner()))
    }

    fn scoped(&self, scope: Scope) -> Option<Arc<Snapshot>> {
        match scope {
            Scope::Live => Some(self.live()),
            Scope::History => self
                .history
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .map(|cached| Arc::clone(&cached.snapshot)),
        }
    }

    /// The cached history list, when it was built at the current history epoch.
    fn current_history(&self) -> Option<Arc<Snapshot>> {
        let epoch = self.history_epoch.load(Ordering::Acquire);

        self.history
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .filter(|cached| cached.epoch == Some(epoch))
            .map(|cached| Arc::clone(&cached.snapshot))
    }

    /// Marks any cached history snapshot stale so the next lookup refreshes it
    /// without breaking active `?scope=history` detail reads.
    pub fn invalidate_history(&self) {
        self.history_epoch.fetch_add(1, Ordering::AcqRel);

        if let Some(cached) = self
            .history
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
        {
            cached.epoch = None;
        }
    }
}

pub fn router(shared: Arc<AppState>) -> Router {
    Router::new()
        .route(
            "/",
            get(|| {
                asset(
                    "text/html; charset=utf-8",
                    include_str!("../web/index.html"),
                )
            }),
        )
        .route(
            "/markdown.js",
            get(|| {
                asset(
                    "text/javascript; charset=utf-8",
                    include_str!("../web/markdown.js"),
                )
            }),
        )
        .route(
            "/review.js",
            get(|| {
                asset(
                    "text/javascript; charset=utf-8",
                    include_str!("../web/review.js"),
                )
            }),
        )
        .route(
            "/leverage.js",
            get(|| {
                asset(
                    "text/javascript; charset=utf-8",
                    include_str!("../web/leverage.js"),
                )
            }),
        )
        .route(
            "/entities.js",
            get(|| {
                asset(
                    "text/javascript; charset=utf-8",
                    include_str!("../web/entities.js"),
                )
            }),
        )
        .route(
            "/finder.js",
            get(|| {
                asset(
                    "text/javascript; charset=utf-8",
                    include_str!("../web/finder.js"),
                )
            }),
        )
        .route(
            "/graph.js",
            get(|| {
                asset(
                    "text/javascript; charset=utf-8",
                    include_str!("../web/graph.js"),
                )
            }),
        )
        .route(
            "/diagram.js",
            get(|| {
                asset(
                    "text/javascript; charset=utf-8",
                    include_str!("../web/diagram.js"),
                )
            }),
        )
        .route(
            "/project-map.js",
            get(|| {
                asset(
                    "text/javascript; charset=utf-8",
                    include_str!("../web/project-map.js"),
                )
            }),
        )
        .route(
            "/textbox.js",
            get(|| {
                asset(
                    "text/javascript; charset=utf-8",
                    include_str!("../web/textbox.js"),
                )
            }),
        )
        .route(
            "/keys.js",
            get(|| {
                asset(
                    "text/javascript; charset=utf-8",
                    include_str!("../web/keys.js"),
                )
            }),
        )
        .route(
            "/app.js",
            get(|| {
                asset(
                    "text/javascript; charset=utf-8",
                    include_str!("../web/app.js"),
                )
            }),
        )
        .route(
            "/style.css",
            get(|| asset("text/css; charset=utf-8", include_str!("../web/style.css"))),
        )
        .route(
            "/favicon.svg",
            get(|| asset("image/svg+xml; charset=utf-8", FAVICON_SVG)),
        )
        .route("/favicon.ico", get(|| async { StatusCode::NO_CONTENT }))
        .route("/api/login", post(login))
        .route(
            &format!("{TICKET_PATH}{{ticket}}"),
            on(MethodFilter::GET, redeem),
        )
        .route("/api/config", get(ui_config))
        .route("/api/transform", post(transform_prompt_http))
        .route("/api/actions", post(dispatch_action))
        .route("/graph.svg", get(graph_svg))
        .route("/api/graph", get(graph))
        .route("/api/history", get(history))
        .route("/api/sessions/{id}/conversation", get(conversation))
        .route("/api/sessions/{id}/entries/{entry_id}", get(session_entry))
        .route("/api/sessions/{id}/review", get(session_review))
        .route("/api/sessions/{id}/review/plan", post(review_plan))
        .route("/api/sessions/{id}/leverage", get(session_leverage))
        .route(
            "/api/sessions/{id}/review/suggestions",
            get(review_suggestions),
        )
        .route("/api/sessions/{id}/prompt", post(prompt))
        .route("/api/sessions/{id}/abort", post(abort))
        .route("/api/sessions/{id}/control", post(session_control))
        .route("/api/sessions/{id}/commands", get(session_commands))
        .route("/api/magic-words", get(magic_words))
        .route("/api/objects/{id}", get(object))
        .route("/api/objects/{id}/sightings/{index}", get(sighting))
        .route("/api/projects/refresh", post(refresh_projects))
        .route("/api/projects/{id}/dashboard", get(project_dashboard_get))
        .route(
            "/api/projects/{id}/dashboard/refresh",
            post(project_dashboard_refresh),
        )
        .route("/api/overrides", get(list_overrides))
        .route("/api/suggestions", get(list_suggestions))
        .route("/api/suggestions/{id}/apply", post(apply_suggestion))
        .route("/api/orchestrator", get(orchestrator_status))
        .route(
            "/api/orchestrator/conversation",
            get(orchestrator_conversation),
        )
        .route("/api/orchestrator/prompt", post(orchestrator_prompt))
        .route("/api/orchestrator/abort", post(orchestrator_abort))
        .route("/api/orchestrator/reset", post(orchestrator_reset))
        .route("/api/orchestrator/switch", post(orchestrator_switch))
        .route("/api/orchestrator/context", post(orchestrator_context))
        .route("/api/orchestrator/control", post(orchestrator_control))
        .route("/api/worktrees/{id}/diff", get(worktree_diff))
        .route("/api/artifacts/{id}", get(artifact_detail))
        .route("/api/watches", get(list_watches).post(post_watch))
        .route(
            "/api/watches/{id}",
            post(patch_watch_http)
                .patch(patch_watch_http)
                .delete(delete_watch_http),
        )
        .route("/api/events", get(events))
        .layer(middleware::from_fn_with_state(Arc::clone(&shared), guard))
        .with_state(shared)
}

async fn asset(content_type: &'static str, body: &'static str) -> impl IntoResponse {
    ([(CONTENT_TYPE, content_type)], body)
}

const FAVICON_SVG: &str = concat!(
    r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32">"##,
    r##"<rect width="32" height="32" rx="7" fill="#18202c"/>"##,
    r##"<path d="M9 10h14M9 22h14M12 10l8 12" stroke="#5aa9e6" stroke-width="2.6" stroke-linecap="round"/>"##,
    r##"<circle cx="9" cy="10" r="3" fill="#7dd3fc"/>"##,
    r##"<circle cx="23" cy="10" r="3" fill="#34d399"/>"##,
    r##"<circle cx="9" cy="22" r="3" fill="#fbbf24"/>"##,
    r##"<circle cx="23" cy="22" r="3" fill="#7dd3fc"/>"##,
    r##"</svg>"##,
);

/// Paths served without signing in: the page itself, its static assets and
/// favicons, and the request that signs in.
const PUBLIC: [&str; 16] = [
    "/",
    "/markdown.js",
    "/review.js",
    "/leverage.js",
    "/finder.js",
    "/entities.js",
    "/graph.js",
    "/diagram.js",
    "/project-map.js",
    "/textbox.js",
    "/keys.js",
    "/app.js",
    "/style.css",
    "/favicon.svg",
    "/favicon.ico",
    "/api/login",
];

/// Refuses requests that a foreign page or a rebound DNS name could make, and
/// requests for anything private that do not carry the token.
async fn guard(State(shared): State<Arc<AppState>>, request: Request, next: Next) -> Response {
    // Scoped so the borrow of the request ends before the handler runs.
    let refusal = {
        let header = |name: &str| request.headers().get(name).and_then(|v| v.to_str().ok());
        let ours = |host: &str| shared.hosts.iter().any(|h| h.eq_ignore_ascii_case(host));
        let reads = request.method() == Method::GET || request.method() == Method::HEAD;
        let host_ok = header(HOST.as_str()).is_some_and(ours);
        // A ticket arrives in a visit that began outside this origin: on the
        // private page the browser was started with, or in the system's
        // opener. It is its own proof, and a wrong one changes nothing. Only
        // a request for the page spends it, not a `HEAD` from a tool that
        // checks the address.
        let ticket =
            request.method() == Method::GET && request.uri().path().starts_with(TICKET_PATH);
        // Browsers send Sec-Fetch-Site; `none` is a typed address or a
        // bookmark, which can open the page but not change anything.
        let site_ok = ticket
            || match header("sec-fetch-site") {
                None | Some("same-origin") => true,
                Some("none") => reads,
                Some(_) => false,
            };
        let origin_ok = reads
            || header(ORIGIN.as_str())
                .is_none_or(|origin| origin.strip_prefix("http://").is_some_and(ours));
        let signed_in = || {
            let bearer = header(AUTHORIZATION.as_str()).and_then(|v| v.strip_prefix("Bearer "));
            if bearer.is_some_and(|shown| shared.token.matches(shown)) {
                return true;
            }
            request.headers().get_all(COOKIE).iter().any(|val| {
                val.to_str().ok().is_some_and(|cookies| {
                    cookies.split(';').any(|cookie| {
                        cookie
                            .trim()
                            .strip_prefix(shared.cookie.as_str())
                            .and_then(|rest| rest.strip_prefix('='))
                            .is_some_and(|shown| shared.token.matches(shown))
                    })
                })
            })
        };
        if !(host_ok && site_ok && origin_ok) {
            Some((StatusCode::FORBIDDEN, "forbidden"))
        } else if PUBLIC.contains(&request.uri().path()) || ticket || signed_in() {
            None
        } else {
            Some((StatusCode::UNAUTHORIZED, "not signed in"))
        }
    };
    let mut response = match refusal {
        Some((status, why)) => failure(status, why),
        None => next.run(request).await,
    };
    let headers = response.headers_mut();
    headers.insert(
        CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'self'; frame-ancestors 'none'"),
    );
    headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[derive(Deserialize)]
struct Login {
    token: String,
}

/// Trades the token for a cookie, which the browser then sends by itself.
async fn login(State(shared): State<Arc<AppState>>, Json(body): Json<Login>) -> Response {
    if !shared.token.matches(&body.token) {
        return failure(StatusCode::UNAUTHORIZED, "wrong token");
    }
    (
        StatusCode::NO_CONTENT,
        [(SET_COOKIE, sign_in_cookie(&shared))],
    )
        .into_response()
}

/// Scripts cannot read it, other sites cannot send it, and it lasts a year.
fn sign_in_cookie(shared: &AppState) -> String {
    format!(
        "{}={}; HttpOnly; SameSite=Strict; Path=/; Max-Age=31536000",
        shared.cookie,
        shared.token.as_str()
    )
}

/// Signs in the browser that `switchboard open` started, which shows a
/// ticket that works once. The answer is a page that moves on to the
/// dashboard, not a redirect: a browser follows a redirect as part of the
/// visit that began elsewhere, and leaves a `SameSite=Strict` cookie out of
/// it.
async fn redeem(State(shared): State<Arc<AppState>>, Path(ticket): Path<String>) -> Response {
    if !Ticket::redeem(&shared.state_dir, &ticket) {
        return (
            StatusCode::FORBIDDEN,
            "This sign-in link was already used or has expired. Run `switchboard open` again.\n",
        )
            .into_response();
    }
    actions::remove_login_page(&shared.state_dir);
    (
        [
            (SET_COOKIE, sign_in_cookie(&shared)),
            (CONTENT_TYPE, "text/html; charset=utf-8".to_owned()),
        ],
        "<!doctype html>\n<meta charset=\"utf-8\">\n\
         <meta http-equiv=\"refresh\" content=\"0;url=/\">\n<title>Switchboard</title>\n\
         <p>Signed in. <a href=\"/\">Open Switchboard</a></p>\n",
    )
        .into_response()
}

fn failure(status: StatusCode, what: &str) -> Response {
    (status, Json(json!({ "error": what }))).into_response()
}

async fn graph(State(shared): State<Arc<AppState>>) -> Response {
    graph_json(&shared.live())
}

/// The snapshot's graph as JSON. A snapshot is served to every tab, and to
/// the desktop window every few seconds, so it is encoded once and the bytes
/// are shared.
fn graph_json(snapshot: &Snapshot) -> Response {
    let body = snapshot.graph_json.get_or_init(|| {
        serde_json::to_vec(&snapshot.graph)
            .expect("a graph of strings, numbers and enums encodes")
            .into()
    });
    (
        [(CONTENT_TYPE, "application/json")],
        Bytes::from_owner(Arc::clone(body)),
    )
        .into_response()
}

fn weakest_drawn() -> EdgeKind {
    EdgeKind::Viewed
}

#[derive(Deserialize)]
struct DrawQuery {
    /// Weakest link drawn.
    #[serde(default = "weakest_drawn")]
    min: EdgeKind,
    /// Only sessions in this repository, or in this folder outside one.
    group: Option<String>,
    /// Cluster boxes by `workstream` or `folder` (default).
    cluster: Option<String>,
}

async fn graph_svg(
    State(shared): State<Arc<AppState>>,
    Query(query): Query<DrawQuery>,
) -> Response {
    let drawing = svg::render(
        &shared.live().graph,
        &svg::Filter {
            min: query.min,
            group: query.group.as_deref().filter(|group| !group.is_empty()),
            by_workstream: query.cluster.as_deref() == Some("workstream"),
        },
    );
    ([(CONTENT_TYPE, "image/svg+xml; charset=utf-8")], drawing).into_response()
}

/// Sessions that are not open and were written within the history window.
async fn history(State(shared): State<Arc<AppState>>) -> Response {
    match ensure_history(&shared).await {
        Ok(snapshot) => graph_json(&snapshot),
        Err(HistoryError::Failed(reason)) => failure(StatusCode::INTERNAL_SERVER_ERROR, &reason),
        Err(HistoryError::ShuttingDown) => {
            failure(StatusCode::SERVICE_UNAVAILABLE, "shutting down")
        }
    }
}

/// Turns returned when the page does not say how many it wants, and the most
/// it may ask for.
const TURNS: usize = 30;
const TURNS_MAX: usize = 100;

#[derive(Deserialize)]
struct ConversationQuery {
    /// Which list the session was opened from.
    #[serde(default)]
    scope: Scope,
    /// Read the turns that precede the turn with this id.
    before: Option<String>,
    limit: Option<usize>,
}

/// The end of a session's conversation, or an earlier page of it.
async fn conversation(
    State(shared): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(query): Query<ConversationQuery>,
) -> Response {
    let Some((harness, path)) = shared
        .scoped(query.scope)
        .and_then(|snapshot| snapshot.transcripts.get(&id).cloned())
    else {
        return failure(StatusCode::NOT_FOUND, "unknown session");
    };
    let limit = query.limit.unwrap_or(TURNS).clamp(1, TURNS_MAX);
    let read = shared
        .reads
        .run(move || harness::read_conversation(harness, &path, limit, query.before.as_deref()))
        .await;
    match read {
        Ok(Ok(conversation)) => Json(conversation).into_response(),
        // A session the daemon hosts is listed from the moment it starts,
        // and its agent writes nothing down until something is said: so
        // far its conversation is empty.
        Ok(Err(err)) if err.kind() == std::io::ErrorKind::NotFound && shared.acp.is_hosted(&id) => {
            Json(crate::conversation::Conversation {
                turns: Vec::new(),
                earlier: None,
            })
            .into_response()
        }
        Ok(Err(err)) => failure(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
        Err(err) => failure(StatusCode::INTERNAL_SERVER_ERROR, &err),
    }
}

#[derive(Deserialize)]
struct EntryQuery {
    #[serde(default)]
    scope: Scope,
}

/// Returns the full unclipped text of one conversation entry or tool result.
async fn session_entry(
    State(shared): State<Arc<AppState>>,
    Path((id, entry_id)): Path<(String, String)>,
    Query(query): Query<EntryQuery>,
) -> Response {
    if !object::is_valid_id(&entry_id) {
        return failure(StatusCode::BAD_REQUEST, "malformed entry id");
    }
    let Some((harness, path)) = shared
        .scoped(query.scope)
        .and_then(|snapshot| snapshot.transcripts.get(&id).cloned())
    else {
        return failure(StatusCode::NOT_FOUND, "unknown session");
    };
    let read = shared
        .reads
        .run(move || harness::read_entry_by_id(harness, &path, &entry_id))
        .await;
    match read {
        Ok(Ok(entry)) => Json(entry).into_response(),
        Ok(Err(EvidenceError::Unavailable)) => failure(StatusCode::NOT_FOUND, "unknown entry"),
        Ok(Err(EvidenceError::Io(err))) => {
            failure(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string())
        }
        Err(err) => failure(StatusCode::INTERNAL_SERVER_ERROR, &err),
    }
}

#[derive(Deserialize)]
struct ObjectQuery {
    /// Which list the object was opened from.
    #[serde(default)]
    scope: Scope,
    /// Return the whole entry instead of an excerpt.
    #[serde(default)]
    full: bool,
}

async fn object(
    State(shared): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(query): Query<ObjectQuery>,
) -> Response {
    match shared
        .scoped(query.scope)
        .as_ref()
        .and_then(|s| s.details.get(&id))
    {
        Some(detail) => Json(detail).into_response(),
        None => failure(StatusCode::NOT_FOUND, "unknown object"),
    }
}

async fn worktree_diff(
    State(shared): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(query): Query<EntryQuery>,
) -> Response {
    let Some(node) = shared
        .scoped(query.scope)
        .and_then(|s| s.worktrees.get(&id).cloned())
    else {
        return failure(StatusCode::NOT_FOUND, "unknown worktree");
    };
    match worktree::read_worktree_diff(&shared.git_bin, &node).await {
        Ok(diff) => Json(diff).into_response(),
        Err(why) => failure(StatusCode::BAD_GATEWAY, &why),
    }
}

async fn artifact_detail(
    State(shared): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(query): Query<EntryQuery>,
) -> Response {
    let Some(art) = shared
        .scoped(query.scope)
        .and_then(|s| s.artifacts.get(&id).cloned())
    else {
        return failure(StatusCode::NOT_FOUND, "unknown artifact");
    };
    let read = tokio::task::spawn_blocking(move || artifact::read_artifact_detail(&art)).await;
    match read {
        Ok(Ok(detail)) => Json(detail).into_response(),
        Ok(Err(why)) => failure(StatusCode::BAD_GATEWAY, &why),
        Err(err) => failure(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateWatchRequest {
    #[serde(default)]
    id: Option<String>,
    session: String,
    text: String,
    #[serde(default)]
    repeat: Option<WatchRepeat>,
    #[serde(default, alias = "evaluate_now")]
    evaluate_now: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PatchWatchRequest {
    #[serde(default)]
    status: Option<WatchStatus>,
    #[serde(default)]
    repeat: Option<WatchRepeat>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default, alias = "evaluate_now")]
    evaluate_now: bool,
}

async fn list_watches(State(shared): State<Arc<AppState>>) -> Response {
    let snap = shared.live();
    Json(json!({
        "watches": snap.graph.watches,
        "events": snap.graph.watch_events,
    }))
    .into_response()
}

async fn post_watch(
    State(shared): State<Arc<AppState>>,
    Json(req): Json<CreateWatchRequest>,
) -> Response {
    create_watch_action(
        &shared,
        req.id,
        req.session,
        req.text,
        req.repeat,
        req.evaluate_now,
    )
    .await
}

async fn patch_watch_http(
    State(shared): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<PatchWatchRequest>,
) -> Response {
    update_watch_action(
        &shared,
        id,
        req.status,
        req.repeat,
        req.text,
        req.evaluate_now,
    )
    .await
}

async fn delete_watch_http(
    State(shared): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Response {
    if !object::is_valid_id(&id) {
        return failure(StatusCode::BAD_REQUEST, "malformed watch id");
    }
    run_mutation(&shared, Mutation::DeleteWatch { id }).await
}

async fn create_watch_action(
    shared: &AppState,
    id: Option<String>,
    session: String,
    text: String,
    repeat: Option<WatchRepeat>,
    evaluate_now: bool,
) -> Response {
    if let Some(ref wid) = id
        && !object::is_valid_id(wid)
    {
        return failure(StatusCode::BAD_REQUEST, "malformed watch id");
    }

    if !object::is_valid_id(&session) {
        return failure(StatusCode::BAD_REQUEST, "malformed session id");
    }
    if text.trim().is_empty() {
        return failure(StatusCode::BAD_REQUEST, "watch description cannot be empty");
    }
    let snap = shared.live();
    let (trigger, resolved_repeat) =
        match watch_mod::compile_watch(&text, &session, repeat, &snap, shared.runner.as_deref())
            .await
        {
            Ok(res) => res,
            Err(why) => return failure(StatusCode::BAD_REQUEST, &why),
        };
    let probe = Watch {
        id: "probe".into(),
        target_session: session.clone(),
        raw_text: text.clone(),
        trigger: trigger.clone(),
        repeat: resolved_repeat,
        status: WatchStatus::Active,
        created_at: 0,
        updated_at: 0,
        baseline_fingerprint: None,
        last_evaluated_fingerprint: None,
        last_fired_fingerprint: None,
        last_reason: None,
        fire_count: 0,
    };
    let (_, baseline_fp) = watch_mod::scope_snapshot_and_fingerprint(&probe, &snap);
    run_mutation(
        shared,
        Mutation::CreateWatch {
            id,
            target_session: session,
            raw_text: text.trim().to_owned(),
            trigger,
            repeat: resolved_repeat,
            baseline_fingerprint: Some(baseline_fp),
            evaluate_now,
        },
    )
    .await
}

async fn update_watch_action(
    shared: &AppState,
    id: String,
    status: Option<WatchStatus>,
    repeat: Option<WatchRepeat>,
    text: Option<String>,
    evaluate_now: bool,
) -> Response {
    if !object::is_valid_id(&id) {
        return failure(StatusCode::BAD_REQUEST, "malformed watch id");
    }
    let snap = shared.live();
    let Some(existing) = snap.graph.watches.iter().find(|w| w.id == id).cloned() else {
        return failure(StatusCode::NOT_FOUND, "unknown watch");
    };
    let recompiled = match text.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty()) {
        Some(new_text) => {
            match watch_mod::compile_watch(
                &new_text,
                &existing.target_session,
                repeat.or(Some(existing.repeat)),
                &snap,
                shared.runner.as_deref(),
            )
            .await
            {
                Ok((trig, _)) => Some((new_text, trig)),
                Err(why) => return failure(StatusCode::BAD_REQUEST, &why),
            }
        }
        None => None,
    };
    let mut probe = existing;
    if let Some((_, ref trig)) = recompiled {
        probe.trigger = trig.clone();
    }
    let (_, current_fp) = watch_mod::scope_snapshot_and_fingerprint(&probe, &snap);
    run_mutation(
        shared,
        Mutation::PatchWatch {
            id,
            status,
            repeat,
            recompiled,
            current_fingerprint: Some(current_fp),
            evaluate_now,
        },
    )
    .await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SightingBody {
    role: String,
    at: Option<String>,
    text: String,
    /// `text` is a window of the entry, not all of it.
    partial: bool,
    /// The entry itself exceeded the size the server returns.
    truncated: bool,
}

async fn sighting(
    State(shared): State<Arc<AppState>>,
    Path((id, index)): Path<(String, usize)>,
    Query(query): Query<ObjectQuery>,
) -> Response {
    let snapshot = shared.scoped(query.scope);
    let Some(place) = snapshot
        .as_ref()
        .and_then(|s| s.sightings.get(&id))
        .and_then(|all| all.get(index))
    else {
        return failure(StatusCode::NOT_FOUND, "unknown sighting");
    };
    let (harness, path, wanted) = (
        place.harness,
        place.transcript.clone(),
        place.sighting.clone(),
    );
    let needle = wanted.needle.clone();
    let read = shared
        .reads
        .run(move || harness::read_entry(harness, &path, &wanted))
        .await;
    match read {
        Ok(Ok(entry)) => {
            let (text, partial) = if query.full {
                (entry.text, false)
            } else {
                excerpt(&entry.text, &needle)
            };
            Json(SightingBody {
                role: entry.role,
                at: entry.at,
                text,
                partial,
                truncated: entry.truncated,
            })
            .into_response()
        }
        Ok(Err(EvidenceError::Unavailable)) => failure(StatusCode::GONE, "evidenceUnavailable"),
        Ok(Err(EvidenceError::Io(err))) => {
            failure(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string())
        }
        Err(err) => failure(StatusCode::INTERNAL_SERVER_ERROR, &err),
    }
}

/// A window of `text` around `needle`, and whether anything was left out.
fn excerpt(text: &str, needle: &str) -> (String, bool) {
    if text.len() <= EXCERPT_BYTES {
        return (text.to_owned(), false);
    }
    let center = text.find(needle).unwrap_or(0);
    let mut start = center.saturating_sub(EXCERPT_BYTES / 2);
    let mut end = (start + EXCERPT_BYTES).min(text.len());
    start = end.saturating_sub(EXCERPT_BYTES).min(start);
    while !text.is_char_boundary(start) {
        start -= 1;
    }
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[start..end].to_owned(), true)
}

/// Characters in one message typed on the page.
const PROMPT_CHARS: usize = 32_000;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Prompt {
    text: String,
    /// Names this message, so that sending it again after an unknown
    /// outcome cannot say it twice.
    id: Option<String>,
    #[serde(default)]
    deliver_as: Option<DeliveryMode>,
}

/// Types `text` into an open or resumable session as its user. Unlike a
/// reply from the page, it never forks a session a terminal holds.
async fn prompt(
    State(shared): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(body): Json<Prompt>,
) -> Response {
    if !object::is_valid_id(&id) {
        return failure(StatusCode::BAD_REQUEST, "malformed session id");
    }

    if body.text.trim().is_empty() || body.text.chars().count() > PROMPT_CHARS {
        return failure(
            StatusCode::BAD_REQUEST,
            "message must be 1 to 32000 characters",
        );
    }

    if body
        .id
        .as_deref()
        .is_some_and(|id| !object::is_valid_id(id))
    {
        return failure(StatusCode::BAD_REQUEST, "malformed message id");
    }
    let live = shared.live();
    let expanded = transform::expand_mentions(&body.text, &live, Some(&id)).await;
    let message = Message {
        typed: body.text,
        expanded: Some(expanded.text),
    };
    let deliver_as = body.deliver_as.unwrap_or_default();
    match deliver_prompt(&shared, id, message, body.id, deliver_as, WhenHeld::Refuse).await {
        Ok(delivered) => {
            auto_pin_mentions(&shared, &delivered.session, &expanded.pin_targets).await;
            StatusCode::NO_CONTENT.into_response()
        }
        Err(why) => why.response(),
    }
}

async fn auto_pin_mentions(shared: &AppState, session: &str, targets: &[String]) {
    let pins: Vec<(String, String, Option<String>)> = targets
        .iter()
        .filter(|target| actions::parse_pin_target(target).is_ok())
        .map(|target| {
            (
                session.to_owned(),
                target.clone(),
                Some("Pinned from @-mention.".into()),
            )
        })
        .collect();
    auto_pin_mentions_batch(shared, pins).await;
}

async fn auto_pin_mentions_batch(shared: &AppState, pins: Vec<(String, String, Option<String>)>) {
    if pins.is_empty() {
        return;
    }
    let _ = run_mutation(shared, Mutation::PinObjects { pins }).await;
}

/// Stops the turn an open session is in.
async fn abort(State(shared): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    command(&shared, &id, Order::Abort).await
}

/// Has a running session compact, switch model or thinking level, change
/// mode, or (in a terminal) take text into its composer. An `id` beside the
/// control names it, so that a retry after an unknown outcome acts once.
async fn session_control(
    State(shared): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(body): Json<serde_json::Value>,
) -> Response {
    let control_id = match body.get("id") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(given)) if object::is_valid_id(given) => Some(given.clone()),
        Some(_) => return failure(StatusCode::BAD_REQUEST, "malformed control id"),
    };
    match serde_json::from_value::<Control>(body) {
        Ok(control) => {
            let order = Order::Control {
                control,
                id: control_id,
            };
            command(&shared, &id, order).await
        }
        Err(why) => failure(StatusCode::BAD_REQUEST, &why.to_string()),
    }
}

/// The slash commands a session offers, and who runs each.
async fn session_commands(State(shared): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    let commands: Vec<CommandView> = if let Some(commands) = shared.acp.commands(&id) {
        commands
            .into_iter()
            .map(|info| CommandView {
                info,
                runs: Runs::Agent,
            })
            .collect()
    } else if shared.bridge.is_connected(&id) {
        terminal_commands(&shared, &id).await.commands
    } else {
        Vec::new()
    };
    Json(json!({ "commands": commands })).into_response()
}

/// The user's magic words, as the magic-words extension last told a
/// terminal session; omp sessions are the ones that expand them.
async fn magic_words(State(shared): State<Arc<AppState>>) -> Response {
    Json(json!({ "magicWords": shared.bridge.magic_words() })).into_response()
}

/// The commands a terminal session offers.
struct TerminalCommands {
    /// Switchboard's own first (with omp's aliases for them), then omp's for
    /// the session's directory, then the ones its extension listed.
    commands: Vec<CommandView>,
    /// Whether omp said which commands it has. Without that, any `/word`
    /// may be one of its built-ins.
    complete: bool,
}

async fn terminal_commands(shared: &AppState, session: &str) -> TerminalCommands {
    let cwd = shared
        .live()
        .graph
        .sessions
        .iter()
        .find(|view| view.id == session)
        .map(|view| view.cwd.clone());
    let probed = match cwd {
        Some(cwd) => shared.command_probe.commands(&cwd).await,
        None => Err(ProbeError),
    };
    let listed = shared.bridge.listed_commands(session);
    let from_omp = probed.as_deref().unwrap_or_default();
    let mut commands: Vec<CommandView> = control::typed_commands()
        .map(|info| CommandView {
            info,
            runs: Runs::Switchboard,
        })
        .collect();
    let mut seen: HashSet<String> = commands.iter().map(|c| c.info.name.clone()).collect();
    for info in from_omp.iter().chain(listed.as_deref().unwrap_or_default()) {
        if seen.insert(info.name.clone()) {
            commands.push(CommandView {
                info: info.clone(),
                runs: Runs::Terminal,
            });
        } else if let Some(typed) = commands
            .iter_mut()
            .find(|known| known.runs == Runs::Switchboard && known.info.name == info.name)
        {
            // omp's `/models` is its `/model`: what Switchboard carries out
            // answers to the same names.
            typed.info.aliases.extend(info.aliases.iter().cloned());
        }
    }
    TerminalCommands {
        commands,
        complete: probed.is_ok(),
    }
}

/// What a slash command typed for a terminal session comes to. omp's
/// extension API sends text without running commands, so a command the
/// session knows would reach the model as plain text.
enum TerminalSlash {
    /// Switchboard carries it out.
    Control(Control),
    /// A command Switchboard carries out, missing what it needs.
    Malformed(String),
    /// A command only the terminal can run, or one that may be.
    TerminalOnly(TerminalOnly),
}

/// A `/word` sent nowhere, since only the session's terminal can run it.
struct TerminalOnly {
    command: String,
    /// The session listed it. When omp could not say which commands it
    /// has, any `/word` may be one of its built-ins.
    known: bool,
}

/// Reads `typed`, the message as the user wrote it, as a slash command for
/// a terminal session; `None` when it is an ordinary message.
async fn terminal_slash(shared: &AppState, session: &str, typed: &str) -> Option<TerminalSlash> {
    let command = control::slash_command(typed)?;
    let terminal_only = |known| {
        Some(TerminalSlash::TerminalOnly(TerminalOnly {
            command: command.name.to_owned(),
            known,
        }))
    };
    let canonical = if control::is_typed(command.name) {
        command.name.to_owned()
    } else {
        // The extension's own list answers without asking omp.
        let listed = shared
            .bridge
            .listed_commands(session)
            .is_some_and(|listed| listed.iter().any(|info| info.answers_to(command.name)));
        if listed {
            return terminal_only(true);
        }
        let terminal = terminal_commands(shared, session).await;
        match terminal
            .commands
            .into_iter()
            .find(|known| known.info.answers_to(command.name))
        {
            Some(known) if known.runs == Runs::Switchboard => known.info.name,
            Some(_) => return terminal_only(true),
            None if terminal.complete => return None,
            None => return terminal_only(false),
        }
    };
    let plan_active = shared.bridge.plan_active(session);

    Some(
        match control::typed_control(&canonical, command.args, plan_active)? {
            TypedOutcome::Control(control) => TerminalSlash::Control(control),
            TypedOutcome::Malformed(why) => TerminalSlash::Malformed(why),
            TypedOutcome::TerminalOnly => {
                return terminal_only(true);
            }
        },
    )
}

/// A message as the user typed it, and with its @-mentions expanded.
struct Message {
    typed: String,
    /// `None` when nothing was expanded: the message goes as typed.
    expanded: Option<String>,
}

impl Message {
    /// A message with nothing to expand.
    fn plain(text: String) -> Message {
        Message {
            typed: text,
            expanded: None,
        }
    }

    /// The text sent to a session the daemon runs. A command the session
    /// knows goes as typed: @-mention context appended to it would become
    /// its arguments.
    fn for_hosted(self, shared: &AppState, session: &str) -> String {
        let known = control::slash_command(&self.typed)
            .is_some_and(|command| shared.acp.knows_command(session, command.name));
        match self.expanded {
            Some(expanded) if !known => expanded,
            Some(_) | None => self.typed,
        }
    }

    /// The text sent as an ordinary message.
    fn expanded(&self) -> &str {
        self.expanded.as_deref().unwrap_or(&self.typed)
    }

    /// Whether the message is one of the commands Switchboard carries out as
    /// a control (including malformed or terminal-only forms, or known omp
    /// aliases for those commands), which must not silently fork a terminal
    /// session.
    async fn is_typed_control(&self, shared: &AppState, cwd: &str) -> bool {
        let Some(command) = control::slash_command(&self.typed) else {
            return false;
        };

        if control::typed_control(command.name, command.args, false).is_some() {
            return true;
        }

        if !cwd.is_empty()
            && let Ok(commands) = shared.command_probe.commands(cwd).await
            && commands
                .iter()
                .any(|info| control::is_typed(&info.name) && info.answers_to(command.name))
        {
            return true;
        }

        false
    }
}

/// What the page asks of a running session other than a message.
enum Order {
    Abort,
    Control {
        control: Control,
        id: Option<String>,
    },
}

async fn command(shared: &AppState, id: &str, order: Order) -> Response {
    match command_checked(shared, id, order).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(resp) => resp,
    }
}

enum HistoryError {
    ShuttingDown,
    Failed(String),
}

/// The history list at the live version: the cached one, else one built
/// now. Each build holds every session of the history window, so one runs
/// at a time, and whoever waited for it takes its result.
async fn ensure_history(shared: &AppState) -> Result<Arc<Snapshot>, HistoryError> {
    if let Some(cached) = shared.current_history() {
        return Ok(cached);
    }
    let _building = shared.history_build.lock().await;
    if let Some(cached) = shared.current_history() {
        return Ok(cached);
    }

    let epoch = shared.history_epoch.load(Ordering::Acquire);
    let (reply, answer) = oneshot::channel();
    shared
        .jobs
        .send(EngineRequest::History { reply })
        .await
        .map_err(|_| HistoryError::ShuttingDown)?;
    let built = answer
        .await
        .map_err(|_| HistoryError::ShuttingDown)?
        .map_err(HistoryError::Failed)?;
    let fresh_epoch = (shared.history_epoch.load(Ordering::Acquire) == epoch).then_some(epoch);
    *shared.history.write().unwrap_or_else(|e| e.into_inner()) = Some(CachedHistory {
        epoch: fresh_epoch,
        snapshot: Arc::clone(&built),
    });
    Ok(built)
}

fn infer_harness_from_id(id: &str) -> HarnessKind {
    if id.starts_with("claude:") {
        HarnessKind::Claude
    } else if id.starts_with("agy:") {
        HarnessKind::Antigravity
    } else if id.starts_with("gemini:") {
        HarnessKind::Gemini
    } else if id.starts_with("codex:") {
        HarnessKind::Codex
    } else {
        HarnessKind::Omp
    }
}

/// Reads `read` off the session `id`, open or in the history list.
async fn with_session<T>(
    shared: &AppState,
    id: &str,
    read: impl Fn(&SessionView) -> T,
) -> Option<T> {
    if let Some(view) = shared.live().graph.sessions.iter().find(|s| s.id == id) {
        return Some(read(view));
    }
    let hist = ensure_history(shared).await.ok()?;
    hist.graph.sessions.iter().find(|s| s.id == id).map(read)
}

async fn lookup_session_meta(
    shared: &AppState,
    id: &str,
) -> Option<(HarnessKind, String, ControlMode)> {
    with_session(shared, id, |view| {
        (view.harness, view.cwd.clone(), view.control_mode)
    })
    .await
}

async fn command_checked(shared: &AppState, id: &str, order: Order) -> Result<(), Response> {
    shared.acp.settle(id).await;

    if shared.acp.is_hosted(id) {
        let outcome = match &order {
            Order::Abort => shared.acp.cancel(id).await.map_err(PromptError::Refused),
            Order::Control {
                control,
                id: control_id,
            } => shared.acp.control(id, control, control_id.as_deref()).await,
        };
        return outcome.map_err(|why| Undelivered::from(why).response());
    }

    if shared.bridge.is_connected(id) || shared.live().transcripts.contains_key(id) {
        let action = match order {
            Order::Abort => Action::Abort,
            Order::Control { control, id } => Action::Control { control, id },
        };
        return match shared.bridge.command(id, action).await {
            Ok(()) => Ok(()),
            Err(CommandError::NotConnected) => Err(failure(
                StatusCode::CONFLICT,
                "the session is not connected to switchboard",
            )),
            Err(CommandError::Unanswered) => Err(Undelivered::Unanswered.response()),
            Err(CommandError::Refused(why)) => Err(failure(StatusCode::BAD_GATEWAY, &why)),
        };
    }
    let what = match &order {
        Order::Abort => "stopping a turn",
        Order::Control { control, .. } => control.label(),
    };
    Err(failure(
        StatusCode::CONFLICT,
        &format!("{what} needs a session running in a terminal or under Switchboard"),
    ))
}

/// A message that reached a session.
struct Delivered {
    /// The session that has it: the one named, or the one that took its place.
    session: String,
    /// The terminal session a fork took the place of to take the message.
    superseded: Option<String>,
    /// The session was closed and was resumed to take the message.
    resumed: bool,
}

impl Delivered {
    fn to(session: String) -> Delivered {
        Delivered {
            session,
            superseded: None,
            resumed: false,
        }
    }

    fn body(self) -> serde_json::Value {
        match self.superseded {
            Some(donor) => actions::ok_superseded_response(self.session, donor),
            None => actions::ok_session_response(
                self.session,
                self.resumed.then(|| "resumed".to_owned()),
            ),
        }
    }
}

/// Why a message did not reach a session, or may not have.
enum Undelivered {
    Refused(StatusCode, String),
    /// The session took the command and did not say what it did with it.
    /// Sending again could deliver the message twice, so the caller is told
    /// the outcome is unknown rather than that it failed.
    Unanswered,
    /// A slash command only the session's terminal can run. The page offers
    /// to paste it there.
    TerminalOnly(TerminalOnly),
}

impl From<PromptError> for Undelivered {
    fn from(error: PromptError) -> Undelivered {
        match error {
            PromptError::Refused(why) => Undelivered::Refused(StatusCode::BAD_GATEWAY, why),
            PromptError::Unanswered => Undelivered::Unanswered,
        }
    }
}

impl Undelivered {
    fn reason(&self) -> String {
        match self {
            Undelivered::Refused(_, why) => why.clone(),
            Undelivered::Unanswered => {
                "the session did not respond; delivery status is unknown".to_owned()
            }
            Undelivered::TerminalOnly(only) if only.known => {
                format!("/{} runs only in the session's terminal", only.command)
            }
            Undelivered::TerminalOnly(only) => format!(
                "omp could not list its commands, so /{} may run only in the session's terminal",
                only.command
            ),
        }
    }

    fn response(self) -> Response {
        let why = self.reason();
        match self {
            Undelivered::Refused(status, _) => failure(status, &why),
            Undelivered::Unanswered => failure(StatusCode::GATEWAY_TIMEOUT, &why),
            Undelivered::TerminalOnly(only) => (
                StatusCode::CONFLICT,
                Json(json!({ "error": why, "code": "terminalOnly", "command": only.command })),
            )
                .into_response(),
        }
    }
}

/// What to do with a session a terminal holds without the extension.
#[derive(Clone, Copy, PartialEq, Eq)]
enum WhenHeld {
    /// Continue it in a fork that takes the message, and mark the terminal's
    /// copy superseded.
    Fork,
    /// Refuse: the caller asked for that session and no other.
    Refuse,
}

/// Delivers a prompt through the session's active channel, resuming a
/// closed session, and continuing one a terminal holds without the
/// extension in a fork when `when_held` allows.
async fn deliver_prompt(
    shared: &AppState,
    session: String,
    message: Message,
    id: Option<String>,
    deliver_as: DeliveryMode,
    when_held: WhenHeld,
) -> Result<Delivered, Undelivered> {
    let gateway = |why: String| Undelivered::Refused(StatusCode::BAD_GATEWAY, why);
    let unconnected = || {
        Undelivered::Refused(
            StatusCode::CONFLICT,
            "the session is not connected to switchboard".to_owned(),
        )
    };
    // A session the daemon is resuming is neither hosted yet nor closed any
    // more. Its state is known once the resume is over.
    shared.acp.settle(&session).await;
    if shared.acp.is_hosted(&session) {
        to_hosted(shared, &session, message, id, deliver_as).await?;
        return Ok(Delivered::to(session));
    }

    if shared.bridge.is_connected(&session) {
        let action = match terminal_slash(shared, &session, &message.typed).await {
            Some(TerminalSlash::Control(control)) => Action::Control {
                control,
                id: id.clone(),
            },
            Some(TerminalSlash::Malformed(why)) => {
                return Err(Undelivered::Refused(StatusCode::BAD_REQUEST, why));
            }
            Some(TerminalSlash::TerminalOnly(only)) => {
                return Err(Undelivered::TerminalOnly(only));
            }
            None => Action::Prompt {
                text: message.expanded().to_owned(),
                id: id.clone(),
                deliver_as,
            },
        };
        // A control belongs to this terminal's session; a fork made below
        // would carry it out somewhere else.
        let control = matches!(action, Action::Control { .. });

        match shared.bridge.command(&session, action).await {
            Ok(()) => return Ok(Delivered::to(session)),
            Err(CommandError::Unanswered) => return Err(Undelivered::Unanswered),
            Err(CommandError::Refused(why)) => return Err(gateway(why)),
            Err(CommandError::NotConnected) if control => return Err(unconnected()),
            Err(CommandError::NotConnected) => {}
        }
    }
    let Some((harness, cwd_raw, control_mode)) = lookup_session_meta(shared, &session).await else {
        return Err(Undelivered::Refused(
            StatusCode::NOT_FOUND,
            "unknown session".to_owned(),
        ));
    };
    if !harness.supports_acp_resume() {
        return Err(unconnected());
    }
    let cwd = WorkDir::parse(&cwd_raw)
        .map_err(|why| Undelivered::Refused(StatusCode::BAD_REQUEST, why))?;
    // A session that a terminal holds is continued in a fork, and one that
    // the daemon believed closed may have been taken since: see
    // `ResumeError::HeldElsewhere`.
    let resumed = match control_mode {
        ControlMode::ResumableViaAcp | ControlMode::AcpHosted | ControlMode::BridgeAttached => {
            match shared.acp.resume_session(harness, &session, &cwd).await {
                Ok(resumed) => Some(resumed),
                Err(ResumeError::HeldElsewhere) => None,
                Err(ResumeError::Failed(why)) => return Err(gateway(why)),
            }
        }
        ControlMode::ExternalLiveTui => None,
        ControlMode::ReadOnly => {
            return Err(Undelivered::Refused(
                StatusCode::CONFLICT,
                "this session is read-only".to_owned(),
            ));
        }
    };
    if let Some(resumed) = resumed {
        to_hosted(shared, &resumed, message, id, deliver_as).await?;
        return Ok(Delivered {
            session: resumed,
            superseded: None,
            resumed: true,
        });
    }

    // A control for a terminal's session would act on the fork instead, and
    // leave the terminal's copy superseded.
    if when_held == WhenHeld::Refuse || message.is_typed_control(shared, &cwd_raw).await {
        return Err(unconnected());
    }
    let auto_fork = shared
        .acp
        .fork_or_reuse(harness, &session, &cwd)
        .await
        .map_err(gateway)?;
    let (forked, created_fork) = match auto_fork {
        AutoFork::Created(sid) => (sid, true),
        AutoFork::Reused(sid) => (sid, false),
    };

    // Record the superseding link as soon as the fork exists, so a later
    // prompt failure or timeout never leaves an unlinked orphan fork.
    if created_fork {
        let (reply, answer) = oneshot::channel();
        if shared
            .jobs
            .send(EngineRequest::Mutate {
                mutation: Box::new(Mutation::MarkSuperseded {
                    donor: session.clone(),
                    survivor: forked.clone(),
                }),
                reply,
            })
            .await
            .is_ok()
        {
            drop(answer.await);
        }
    }

    to_hosted(shared, &forked, message, id, deliver_as).await?;

    Ok(Delivered {
        session: forked,
        superseded: Some(session),
        resumed: false,
    })
}

/// Delivers a message to a session the daemon runs. omp runs a slash
/// command it gets as text by itself and says how it went only on a side
/// channel, so the commands Switchboard carries out go as controls, whose
/// outcome omp answers; the forms only omp offers go to it as text.
async fn to_hosted(
    shared: &AppState,
    session: &str,
    message: Message,
    id: Option<String>,
    deliver_as: DeliveryMode,
) -> Result<(), Undelivered> {
    if let Some(command) = control::slash_command(&message.typed)
        && shared.acp.runs_omp(session)
        && let Some(name) = hosted_typed_name(shared, session, command.name)
    {
        match control::typed_control(&name, command.args, false) {
            Some(TypedOutcome::Control(control)) => {
                return Ok(shared.acp.control(session, &control, id.as_deref()).await?);
            }
            Some(TypedOutcome::Malformed(why)) => {
                return Err(Undelivered::Refused(StatusCode::BAD_REQUEST, why));
            }
            Some(TypedOutcome::TerminalOnly) | None => {}
        }
    }
    let text = message.for_hosted(shared, session);
    Ok(shared.acp.prompt(session, text, id, deliver_as).await?)
}

/// The name of the command Switchboard carries out that `name` stands for
/// in a session the daemon runs, alias or not.
fn hosted_typed_name(shared: &AppState, session: &str, name: &str) -> Option<String> {
    if control::is_typed(name) {
        return Some(name.to_owned());
    }
    shared
        .acp
        .commands(session)?
        .into_iter()
        .find(|info| info.answers_to(name) && control::is_typed(&info.name))
        .map(|info| info.name)
}

/// Says why a session was not resumed. One that another omp holds is a
/// conflict the caller can settle by forking; anything else went wrong at
/// the agent.
fn resume_failure(why: ResumeError) -> Response {
    let status = match why {
        ResumeError::HeldElsewhere => StatusCode::CONFLICT,
        ResumeError::Failed(_) => StatusCode::BAD_GATEWAY,
    };
    failure(status, &why.to_string())
}

async fn dispatch_session_prompt(
    shared: &AppState,
    session: String,
    text: String,
    id: Option<String>,
    deliver_as: DeliveryMode,
) -> Response {
    let target = standing_for(shared, session).await;
    let live = shared.live();
    let expanded = transform::expand_mentions(&text, &live, Some(&target)).await;
    let message = Message {
        typed: text,
        expanded: Some(expanded.text),
    };
    match deliver_prompt(shared, target, message, id, deliver_as, WhenHeld::Fork).await {
        Ok(delivered) => {
            auto_pin_mentions(shared, &delivered.session, &expanded.pin_targets).await;
            Json(delivered.body()).into_response()
        }
        Err(why) => why.response(),
    }
}

/// Delivers a fired watch's follow-up prompt into `target_session` (following
/// any `superseded_by` chain and waking/forking via ACP if needed).
pub async fn deliver_watch_prompt(
    shared: &AppState,
    target_session: &str,
    text: String,
    prompt_id: String,
) -> Result<String, String> {
    let recipient = standing_for(shared, target_session.to_owned()).await;
    match deliver_prompt(
        shared,
        recipient,
        Message::plain(text),
        Some(prompt_id),
        DeliveryMode::FollowUp,
        WhenHeld::Fork,
    )
    .await
    {
        Ok(delivered) => Ok(delivered.session),
        Err(Undelivered::Unanswered) => Err("session did not answer".into()),
        Err(why @ (Undelivered::Refused(..) | Undelivered::TerminalOnly(_))) => Err(why.reason()),
    }
}

#[derive(Deserialize)]
struct ReviewQuery {
    #[serde(default)]
    scope: Scope,
    /// What to narrow the review to, as JSON in the shape a plan is sent
    /// in. Absent, the review is of the session's own commits, all of them.
    plan: Option<String>,
}

/// The blocks of a session's work that have no approval, or why they
/// cannot be listed.
async fn session_review(
    State(shared): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(query): Query<ReviewQuery>,
) -> Response {
    let stated = match query.plan.as_deref() {
        None => StatedPlan::default(),
        Some(plan) => match serde_json::from_str(plan) {
            Ok(stated) => stated,
            Err(_) => return failure(StatusCode::BAD_REQUEST, "malformed plan"),
        },
    };
    let Some(snapshot) = shared.scoped(query.scope) else {
        return failure(StatusCode::NOT_FOUND, "unknown session");
    };
    let Some(view) = snapshot.graph.sessions.iter().find(|s| s.id == id) else {
        return failure(StatusCode::NOT_FOUND, "unknown session");
    };
    let review = match &view.worktree {
        Some(worktree) => {
            let tools = Tools {
                git: &shared.git_bin,
                trueflow: &shared.trueflow_bin,
            };
            let reviewed = Reviewed {
                session: &view.id,
                worktree: &worktree.path,
                started: view.created.as_deref(),
            };
            let writers = snapshot.writers(&worktree.path);
            review::review(&tools, &reviewed, &writers, stated).await
        }
        None => Review::Unavailable(Unavailable::NoRepository),
    };
    Json(review).into_response()
}

/// Why the commits a review reads cannot be read by models.
#[derive(Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
enum Unreadable {
    /// Which commits they are cannot be told.
    Unavailable(Unavailable),
    /// The review reads something other than commits.
    NotCommits { range: leverage::NotCommits },
    /// The session has made no commit.
    NoChanges,
}

/// The change a leverage reading of the review of `view`, narrowed as
/// `stated` asks, is of.
async fn reading_subject(
    shared: &AppState,
    view: &SessionView,
    stated: StatedPlan,
) -> Result<leverage::ReviewTarget, Unreadable> {
    let Some(worktree) = &view.worktree else {
        return Err(Unreadable::Unavailable(Unavailable::NoRepository));
    };
    let reviewed = Reviewed {
        session: &view.id,
        worktree: &worktree.path,
        started: view.created.as_deref(),
    };
    let scope = review::scope_of(&shared.git_bin, &reviewed)
        .await
        .map_err(Unreadable::Unavailable)?;
    let plan = review::plan(&shared.git_bin, &scope, stated)
        .await
        .map_err(Unreadable::Unavailable)?;
    let subject = leverage::ReviewTarget::of(&scope, &plan)
        .map_err(|range| Unreadable::NotCommits { range })?;

    if subject.empty() {
        return Err(Unreadable::NoChanges);
    }
    Ok(subject)
}

/// The leverage reading of the commits a session's review reads: what the
/// models returned, that they are at it, or that nothing has read them.
async fn session_leverage(
    State(shared): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(query): Query<ReviewQuery>,
) -> Response {
    let stated = match query.plan.as_deref() {
        None => StatedPlan::default(),
        Some(plan) => match serde_json::from_str(plan) {
            Ok(stated) => stated,
            Err(_) => return failure(StatusCode::BAD_REQUEST, "malformed plan"),
        },
    };
    let Some(snapshot) = shared.scoped(query.scope) else {
        return failure(StatusCode::NOT_FOUND, "unknown session");
    };
    let Some(view) = snapshot.graph.sessions.iter().find(|s| s.id == id) else {
        return failure(StatusCode::NOT_FOUND, "unknown session");
    };
    let subject = match reading_subject(&shared, view, stated).await {
        Ok(subject) => subject,
        Err(why) => return Json(why).into_response(),
    };
    // The readings are the daemon's, not a list's: the open sessions'
    // snapshot is the one that is replaced whenever they change.
    let reviews = Arc::clone(&shared.live().reviews);
    // A struct of strings, numbers and enums cannot fail to encode.
    let mut body = serde_json::to_value(reviews.state(&subject)).unwrap_or_default();
    body["id"] = json!(subject.id());
    body["subject"] = json!(subject);
    body["models"] = json!(reviews.models);
    Json(body).into_response()
}

/// How long a reviewer waits on the model before being told that it gave
/// no answer.
const MODEL_WAIT: Duration = Duration::from_secs(45);

async fn ask_model(runner: &llm::LlmRunner, prompt: &str) -> Result<String, String> {
    ask_model_within(runner, prompt, MODEL_WAIT).await
}

async fn ask_model_within(
    runner: &llm::LlmRunner,
    prompt: &str,
    wait: Duration,
) -> Result<String, String> {
    match tokio::time::timeout(wait, llm::ask_within(runner, prompt, wait)).await {
        Ok(reply) => reply,
        Err(_) => Err(format!(
            "the model did not answer within {}s",
            wait.as_secs()
        )),
    }
}

/// How long a project dashboard brief call may take before returning failure.
const DASHBOARD_WAIT: Duration = Duration::from_secs(60);
/// How long Stage 1 diagram planning may take before the overview is drawn
/// instead.
const DIAGRAM_PLAN_WAIT: Duration = Duration::from_secs(45);
/// How long each parallel Stage 2 diagram synthesis call may take.
const DIAGRAM_MAKE_WAIT: Duration = Duration::from_secs(60);
/// How long a bounded single-shot diagram repair call may take.
const DIAGRAM_REPAIR_WAIT: Duration = Duration::from_secs(45);
/// Longest failure reason shown on the page.
const DIAGRAM_REASON_CHARS: usize = 300;

/// Draws one planned diagram, with a single repair of an invalid reply.
/// `Err` says why there is no diagram.
async fn draw_diagram(
    runner: &llm::LlmRunner,
    prompt: &str,
    item: &DiagramPlanItem,
    aliases: &EntityAliasTable,
) -> Result<ProjectDiagram, String> {
    let parse = |reply: &str| {
        diagram::parse_diagram(reply, item.kind, &item.title, Some(&item.question), aliases)
    };
    let reply = ask_model_within(runner, prompt, DIAGRAM_MAKE_WAIT).await?;
    let issues = match parse(&reply) {
        Ok(drawn) => return Ok(drawn),
        Err(issues) => issues,
    };
    let repair_prompt = diagram::diagram_repair_prompt(item, &reply, &issues, aliases);
    let repaired = ask_model_within(runner, &repair_prompt, DIAGRAM_REPAIR_WAIT).await?;

    parse(&repaired).map_err(|issues| format!("invalid diagram: {}", issues.join("; ")))
}

#[derive(Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
enum ProjectDashboardResponse {
    Ready {
        digest: String,
        model: String,
        cached: bool,
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        overridden: bool,
        dashboard: Box<ProjectDashboardBrief>,
    },
    Off,
    Failed {
        why: String,
    },
}

fn deserialize_query_bool<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = String::deserialize(deserializer)?;

    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" => Ok(true),
        "false" | "0" | "no" | "" => Ok(false),
        other => Err(serde::de::Error::custom(format!(
            "invalid boolean query value {other:?}"
        ))),
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct DashboardQuery {
    #[serde(
        default,
        alias = "cached_only",
        deserialize_with = "deserialize_query_bool"
    )]
    cached_only: bool,
    #[serde(
        default,
        alias = "clear_override",
        deserialize_with = "deserialize_query_bool"
    )]
    clear_override: bool,
}

fn apply_dashboard_override(
    mut base: ProjectDashboardBrief,
    ov: &ProjectDashboardOverride,
) -> ProjectDashboardBrief {
    if let Some(ref overview) = ov.overview {
        base.overview.clone_from(overview);
    }

    if ov.clear_next_action {
        base.next_action = None;
    } else if let Some(ref next) = ov.next_action {
        base.next_action = Some(next.clone());
    }

    if let Some(ref points) = ov.status_points {
        base.status_points.clone_from(points);
    }

    if let Some(ref risks) = ov.risks_or_missed {
        base.risks_or_missed.clone_from(risks);
    }

    if let Some(ref diagrams) = ov.diagrams {
        base.diagrams.clone_from(diagrams);

        if let Some(plan) = &mut base.diagram_plan {
            plan.failures.clear();
        }
    }

    base
}

fn override_only_dashboard(
    project: &crate::engine::ProjectView,
    ov: &ProjectDashboardOverride,
) -> ProjectDashboardBrief {
    let fallback_overview = project
        .summary
        .clone()
        .unwrap_or_else(|| format!("Curated dashboard for {}.", project.name));

    apply_dashboard_override(
        ProjectDashboardBrief {
            overview: fallback_overview,
            next_action: project.next_step.clone(),
            status_points: Vec::new(),
            risks_or_missed: Vec::new(),
            diagram_plan: None,
            diagrams: Vec::new(),
        },
        ov,
    )
}

fn build_project_alias_table(snapshot: &Snapshot, project_id: &str) -> EntityAliasTable {
    let mut aliases = EntityAliasTable::default();

    if let Some(project) = snapshot.graph.projects.iter().find(|p| p.id == project_id) {
        let sessions_by_id: HashMap<&str, &SessionView> = snapshot
            .graph
            .sessions
            .iter()
            .map(|s| (s.id.as_str(), s))
            .collect();

        for (idx, sid) in project.sessions.iter().enumerate() {
            if let Some(s) = sessions_by_id.get(sid.as_str()) {
                aliases.insert(
                    format!("s{}", idx + 1),
                    format!("session:{}", s.id),
                    &s.title,
                );
            }
        }

        for (idx, oid) in project.prs.iter().enumerate() {
            if let Some(d) = snapshot.details.get(oid) {
                aliases.insert(
                    format!("p{}", idx + 1),
                    format!("object:{}", d.view.id),
                    &d.view.label,
                );
            }
        }

        for (idx, oid) in project.merged_prs.iter().enumerate() {
            if let Some(d) = snapshot.details.get(oid) {
                aliases.insert(
                    format!("m{}", idx + 1),
                    format!("object:{}", d.view.id),
                    &d.view.label,
                );
            }
        }

        for (idx, oid) in project.objects.iter().enumerate() {
            if let Some(d) = snapshot.details.get(oid) {
                aliases.insert(
                    format!("o{}", idx + 1),
                    format!("object:{}", d.view.id),
                    &d.view.label,
                );
            }
        }

        aliases.insert(
            format!("project:{}", project.id),
            format!("project:{}", project.id),
            &project.name,
        );
    }

    // Also register direct URIs for all cataloged entities in the snapshot so
    // programmatic diagram authors can reference any real Switchboard node.
    for s in &snapshot.graph.sessions {
        let uri = format!("session:{}", s.id);
        aliases.insert(uri.clone(), uri, &s.title);
    }

    for d in snapshot.details.values() {
        let uri = format!("object:{}", d.view.id);
        aliases.insert(uri.clone(), uri, &d.view.label);
    }

    for p in &snapshot.graph.projects {
        let uri = format!("project:{}", p.id);
        aliases.insert(uri.clone(), uri, &p.name);
    }

    for wt in &snapshot.graph.worktrees {
        let uri = format!("worktree:{}", wt.id);
        aliases.insert(uri.clone(), uri, &wt.folder);
    }

    for art in &snapshot.graph.artifacts {
        let uri = format!("artifact:{}", art.id);
        aliases.insert(uri.clone(), uri, &art.title);
    }

    for ws in &snapshot.graph.workstreams {
        let uri = format!("workstream:{}", ws.id);
        aliases.insert(uri.clone(), uri, &ws.name);
    }

    aliases
}

fn pr_state_words(state: StateView) -> &'static str {
    match state {
        StateView::Open => "open",
        StateView::Draft => "draft",
        StateView::Merged => "merged",
        StateView::Closed => "closed",
        StateView::Unknown => "open",
    }
}

fn overlap_summary(detail: &OverlapDetail) -> String {
    match detail {
        OverlapDetail::SameWorktree { both_edited, .. } => {
            if both_edited.is_empty() {
                "same worktree".into()
            } else {
                format!("both edited {}", both_edited.join(", "))
            }
        }
        OverlapDetail::SharedPullRequest { .. } => "same open PR".into(),
        OverlapDetail::SameBranch { branch } => format!("same branch {branch}"),
        OverlapDetail::CrossBranchFiles { shared, .. } => {
            format!("{shared} overlapping files across branches")
        }
    }
}

async fn refresh_projects(State(shared): State<Arc<AppState>>) -> Response {
    let (tx, rx) = oneshot::channel();

    if shared
        .jobs
        .send(EngineRequest::RefreshProjects { reply: tx })
        .await
        .is_err()
    {
        return failure(StatusCode::SERVICE_UNAVAILABLE, "daemon is shutting down");
    }

    match rx.await {
        Ok(Ok(())) => Json(json!({ "ok": true })).into_response(),
        Ok(Err(err)) => failure(StatusCode::INTERNAL_SERVER_ERROR, &err),
        Err(_) => failure(StatusCode::SERVICE_UNAVAILABLE, "daemon is shutting down"),
    }
}

async fn project_dashboard_get(
    State(shared): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(query): Query<DashboardQuery>,
) -> Response {
    project_dashboard_load(&shared, &id, false, query.cached_only).await
}

async fn project_dashboard_refresh(
    State(shared): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(query): Query<DashboardQuery>,
) -> Response {
    if query.clear_override
        && let Err(refused) = mutate(
            &shared,
            Mutation::ClearProjectDashboardOverride {
                project_id: id.clone(),
            },
        )
        .await
    {
        return refused;
    }

    shared.dashboards.clear_project(&id);
    project_dashboard_load(&shared, &id, true, false).await
}

async fn project_dashboard_load(
    shared: &AppState,
    id: &str,
    force_refresh: bool,
    cached_only: bool,
) -> Response {
    if !object::is_valid_id(id) {
        return failure(StatusCode::BAD_REQUEST, "malformed project id");
    }

    let snapshot = shared.live();

    let Some(project) = snapshot.graph.projects.iter().find(|p| p.id == id) else {
        return failure(StatusCode::NOT_FOUND, "unknown project");
    };

    let dash_override = snapshot.dashboard_overrides.get(id).cloned();

    let Some(runner) = shared.project_runner.as_ref() else {
        if let Some(ref ov) = dash_override {
            return Json(ProjectDashboardResponse::Ready {
                digest: format!("override:{id}:{}", ov.updated_at),
                model: ov
                    .source
                    .clone()
                    .unwrap_or_else(|| "orchestrator".to_owned()),
                cached: true,
                overridden: true,
                dashboard: Box::new(override_only_dashboard(project, ov)),
            })
            .into_response();
        }

        return Json(ProjectDashboardResponse::Off).into_response();
    };

    let sessions_by_id: HashMap<&str, &SessionView> = snapshot
        .graph
        .sessions
        .iter()
        .map(|s| (s.id.as_str(), s))
        .collect();
    let member_sessions: Vec<&SessionView> = project
        .sessions
        .iter()
        .filter_map(|sid| sessions_by_id.get(sid.as_str()).copied())
        .collect();
    let member_prs: Vec<&crate::engine::ObjectDetail> = project
        .prs
        .iter()
        .filter_map(|pid| snapshot.details.get(pid))
        .collect();

    let mut digest_parts: Vec<String> = vec![
        project.name.clone(),
        project.summary.clone().unwrap_or_default(),
        project_phase_words(project.phase).to_owned(),
        project.phase_reason.clone().unwrap_or_default(),
        format!(
            "d{}a{}r{}f{}",
            usize::from(project.dirty_files > 0),
            u8::from(project.commits_ahead > 0),
            project.review_blocks,
            project.leverage_flags
        ),
    ];
    digest_parts.extend(project.merged_prs.iter().cloned());

    let review_by_session: HashMap<&str, &crate::review_queue::Entry> = snapshot
        .graph
        .review_queue
        .iter()
        .map(|e| (e.session.as_str(), e))
        .collect();

    for s in &member_sessions {
        digest_parts.push(s.id.clone());
        digest_parts.push(s.title.clone());
        digest_parts.push(activity_words(s.activity).to_owned());
        digest_parts.push(s.branch.clone().unwrap_or_default());
        digest_parts.push(s.last_stop_reason.clone().unwrap_or_default());
        digest_parts.push(
            s.summary
                .as_ref()
                .map(|sum| sum.text.clone())
                .or_else(|| s.short_summary.clone())
                .unwrap_or_default(),
        );

        if let Some(prompts) = snapshot.session_prompts.get(&s.id) {
            for p in prompts.iter().rev().take(3) {
                digest_parts.push(p.clone());
            }
        }
    }

    for pr in &member_prs {
        digest_parts.push(pr.key.clone());
        digest_parts.push(pr.title.clone());
        digest_parts.push(pr_state_words(pr.view.state).to_owned());
        digest_parts.push(pr.view.head_branch.clone().unwrap_or_default());
        digest_parts.push(pr.view.base_branch.clone().unwrap_or_default());
        digest_parts.push(ci_words(pr.view.ci_state).unwrap_or_default().to_owned());
        digest_parts.push(
            review_words(pr.view.review_decision)
                .unwrap_or_default()
                .to_owned(),
        );
        digest_parts.push(pr.view.unresolved_threads.to_string());

        if let Some(Resolution::Resolved(rec)) = &pr.resolution
            && let Some(body) = &rec.body
        {
            digest_parts.push(body.clone());
        }
    }

    digest_parts.extend(project.objects.iter().cloned());

    let part_refs: Vec<&str> = digest_parts.iter().map(String::as_str).collect();
    let digest = llm::digest(&runner.model, "project-dashboard-v4", &part_refs);

    let lock = shared.dashboards.lock_for(id);
    let _guard = lock.lock().await;

    if !force_refresh {
        if let Some(dashboard) = shared.dashboards.get(&digest)
            && (cached_only || dashboard.is_complete())
        {
            let (dashboard, overridden) = match &dash_override {
                Some(ov) => (apply_dashboard_override(dashboard, ov), true),
                None => (dashboard, false),
            };
            return Json(ProjectDashboardResponse::Ready {
                digest,
                model: runner.model.clone(),
                cached: true,
                overridden,
                dashboard: Box::new(dashboard),
            })
            .into_response();
        }

        let (tx, rx) = oneshot::channel();

        if shared
            .jobs
            .send(EngineRequest::GetModelReply {
                digest: digest.clone(),
                reply: tx,
            })
            .await
            .is_ok()
            && let Ok(Some(stored)) = rx.await
            && let Some(dashboard) = llm::stored_project_dashboard(&stored)
        {
            shared
                .dashboards
                .keep(id.to_owned(), digest.clone(), dashboard.clone());
            let (dashboard, overridden) = match &dash_override {
                Some(ov) => (apply_dashboard_override(dashboard, ov), true),
                None => (dashboard, false),
            };
            return Json(ProjectDashboardResponse::Ready {
                digest,
                model: runner.model.clone(),
                cached: true,
                overridden,
                dashboard: Box::new(dashboard),
            })
            .into_response();
        }

        if cached_only {
            if let Some(ref ov) = dash_override {
                return Json(ProjectDashboardResponse::Ready {
                    digest: format!("override:{id}:{}", ov.updated_at),
                    model: ov
                        .source
                        .clone()
                        .unwrap_or_else(|| "orchestrator".to_owned()),
                    cached: true,
                    overridden: true,
                    dashboard: Box::new(override_only_dashboard(project, ov)),
                })
                .into_response();
            }

            return Json(ProjectDashboardResponse::Failed {
                why: "no cached dashboard yet".to_owned(),
            })
            .into_response();
        }
    }

    let empty_prompts: Vec<String> = Vec::new();
    let session_set: HashSet<&str> = member_sessions.iter().map(|s| s.id.as_str()).collect();
    let session_inputs: Vec<ProjectDashboardSession<'_>> = member_sessions
        .iter()
        .map(|s| {
            let objects: Vec<&str> = s
                .objects
                .iter()
                .filter(|e| e.kind >= EdgeKind::Viewed)
                .filter_map(|e| {
                    snapshot
                        .details
                        .get(&e.object)
                        .map(|d| d.view.label.as_str())
                })
                .collect();

            let (review_blocks, review_minutes, leverage_flags) = review_by_session
                .get(s.id.as_str())
                .map_or((0, 0, 0), |entry| {
                    let (blocks, mins) = match entry.work.blocks {
                        crate::review_queue::Blocks::Counted { pending, seconds } => {
                            let m = if seconds == 0 {
                                0
                            } else {
                                seconds.div_ceil(60) as u32
                            };

                            (pending as u32, m)
                        }
                        crate::review_queue::Blocks::Unknown { .. } => (0, 0),
                    };
                    let flags = match entry.reading {
                        crate::review_queue::ReviewBadge::Ready { open, .. } => open as u32,
                        _ => 0,
                    };

                    (blocks, mins, flags)
                });

            ProjectDashboardSession {
                title: &s.title,
                repository: s.repository.as_deref(),
                branch: s.branch.as_deref(),
                activity: activity_words(s.activity),
                dirty_files: s.worktree.as_ref().map_or(0, |wt| wt.dirty_count),
                commits_ahead: s.worktree.as_ref().map_or(0, |wt| wt.ahead),
                commits_behind: s.worktree.as_ref().map_or(0, |wt| wt.behind),
                review_blocks,
                review_minutes,
                leverage_flags,
                last_stop_reason: s.last_stop_reason.as_deref(),
                summary: s
                    .summary
                    .as_ref()
                    .map(|sum| sum.text.as_str())
                    .or(s.short_summary.as_deref()),
                recent_prompts: snapshot
                    .session_prompts
                    .get(&s.id)
                    .unwrap_or(&empty_prompts),
                objects,
            }
        })
        .collect();
    let pr_inputs: Vec<ProjectDashboardPr<'_>> = member_prs
        .iter()
        .map(|pr| {
            let body = match &pr.resolution {
                Some(Resolution::Resolved(rec)) => rec.body.as_deref(),
                _ => None,
            };
            let anchors: Vec<&str> = pr
                .view
                .anchors
                .iter()
                .filter_map(|a| a.label.as_deref())
                .take(6)
                .collect();

            ProjectDashboardPr {
                label: &pr.view.label,
                repository: pr.view.repository.as_deref(),
                state: pr_state_words(pr.view.state),
                head_branch: pr.view.head_branch.as_deref(),
                base_branch: pr.view.base_branch.as_deref(),
                ci_state: ci_words(pr.view.ci_state),
                review_decision: review_words(pr.view.review_decision),
                unresolved_threads: pr.view.unresolved_threads,
                anchors,
                body,
            }
        })
        .collect();
    let other_object_details: Vec<&crate::engine::ObjectDetail> = project
        .objects
        .iter()
        .filter_map(|oid| snapshot.details.get(oid))
        .collect();
    let other_objects: Vec<&str> = other_object_details
        .iter()
        .map(|d| d.view.label.as_str())
        .collect();
    let overlaps: Vec<String> = snapshot
        .graph
        .overlaps
        .iter()
        .filter(|ov| {
            session_set.contains(ov.sessions[0].as_str())
                && session_set.contains(ov.sessions[1].as_str())
        })
        .map(|ov| {
            let a = sessions_by_id
                .get(ov.sessions[0].as_str())
                .map_or(ov.sessions[0].as_str(), |s| s.title.as_str());
            let b = sessions_by_id
                .get(ov.sessions[1].as_str())
                .map_or(ov.sessions[1].as_str(), |s| s.title.as_str());
            let reasons: Vec<String> = ov.details.iter().map(overlap_summary).collect();
            format!("{a} <-> {b} ({})", reasons.join(", "))
        })
        .collect();
    let merged_pr_details: Vec<&crate::engine::ObjectDetail> = project
        .merged_prs
        .iter()
        .filter_map(|oid| snapshot.details.get(oid))
        .collect();
    let merged_prs: Vec<&str> = merged_pr_details
        .iter()
        .map(|d| d.view.label.as_str())
        .collect();

    // Build trusted alias -> Switchboard URI map matching prompt indices.
    let mut aliases = EntityAliasTable::default();

    for (idx, s) in member_sessions.iter().enumerate() {
        aliases.insert(
            format!("s{}", idx + 1),
            format!("session:{}", s.id),
            &s.title,
        );
    }

    for (idx, pr) in member_prs.iter().enumerate() {
        aliases.insert(
            format!("p{}", idx + 1),
            format!("object:{}", pr.view.id),
            &pr.view.label,
        );
    }

    for (idx, pr) in merged_pr_details.iter().enumerate() {
        aliases.insert(
            format!("m{}", idx + 1),
            format!("object:{}", pr.view.id),
            &pr.view.label,
        );
    }

    for (idx, obj) in other_object_details.iter().enumerate() {
        aliases.insert(
            format!("o{}", idx + 1),
            format!("object:{}", obj.view.id),
            &obj.view.label,
        );
    }

    let dashboard_input = ProjectDashboardInput {
        name: &project.name,
        summary: project.summary.as_deref(),
        phase: project_phase_words(project.phase),
        phase_reason: project.phase_reason.as_deref(),
        repositories: &project.repositories,
        sessions: session_inputs,
        prs: pr_inputs,
        merged_prs,
        other_objects,
        overlaps,
    };

    let complexity = diagram::assess_complexity(&dashboard_input);
    let brief_prompt = llm::project_dashboard_prompt(&dashboard_input);
    let plan_prompt = diagram::diagram_plan_prompt(&dashboard_input, &aliases, &complexity);

    // Stage 1: run the prose brief and diagram director concurrently.
    let (brief_reply, plan_reply) = tokio::join!(
        ask_model_within(runner, &brief_prompt, DASHBOARD_WAIT),
        ask_model_within(runner, &plan_prompt, DIAGRAM_PLAN_WAIT),
    );

    let raw_brief = match brief_reply {
        Ok(reply) => reply,
        Err(why) => return Json(ProjectDashboardResponse::Failed { why }).into_response(),
    };

    let Some(mut dashboard) = llm::project_dashboard(&raw_brief) else {
        return Json(ProjectDashboardResponse::Failed {
            why: "the model's reply was not a project dashboard".to_owned(),
        })
        .into_response();
    };

    // Stage 2: synthesize planned diagrams (1..=3) in parallel with bounded
    // single-shot repair on structural validation errors.
    if let Err(why) = &plan_reply {
        eprintln!("cannot plan diagrams for project {id}, drawing an overview: {why}");
    }

    let plan = diagram::plan_diagrams(plan_reply.as_deref().ok(), &complexity, &aliases);
    // A slot keeps this reason if its task ends without a result.
    let mut drawn: Vec<Result<ProjectDiagram, String>> = plan
        .diagrams
        .iter()
        .map(|_| Err("the drawing task stopped early".to_owned()))
        .collect();
    let mut jobs: JoinSet<(usize, Result<ProjectDiagram, String>)> = JoinSet::new();

    for (idx, item) in plan.diagrams.iter().enumerate() {
        let siblings: Vec<&str> = plan
            .diagrams
            .iter()
            .enumerate()
            .filter(|(other, _)| *other != idx)
            .map(|(_, other)| other.title.as_str())
            .collect();
        let prompt = diagram::diagram_make_prompt(&dashboard_input, &aliases, item, &siblings);
        let item = item.clone();
        let aliases = aliases.clone();
        let runner = Arc::clone(runner);

        jobs.spawn(async move { (idx, draw_diagram(&runner, &prompt, &item, &aliases).await) });
    }

    while let Some(res) = jobs.join_next().await {
        match res {
            Ok((idx, outcome)) => drawn[idx] = outcome,
            Err(err) => eprintln!("a diagram task for project {id} stopped: {err}"),
        }
    }

    let mut failures = Vec::new();

    for (item, outcome) in plan.diagrams.iter().zip(drawn) {
        match outcome {
            Ok(diagram) => dashboard.diagrams.push(diagram),
            Err(why) => {
                eprintln!("cannot draw {:?} for project {id}: {why}", item.title);
                failures.push(DiagramFailure {
                    title: item.title.clone(),
                    reason: clip(&why, DIAGRAM_REASON_CHARS),
                });
            }
        }
    }

    dashboard.diagram_plan = Some(DiagramPlanSummary {
        complexity: plan.complexity,
        rationale: plan.rationale,
        failures,
    });

    shared
        .dashboards
        .keep(id.to_owned(), digest.clone(), dashboard.clone());

    // An incomplete dashboard is not stored, so the next visit draws again.
    if dashboard.is_complete()
        && let Ok(serialized) = serde_json::to_string(&dashboard)
    {
        let (tx, rx) = oneshot::channel();

        if shared
            .jobs
            .send(EngineRequest::PutModelReply {
                digest: digest.clone(),
                task: "project-dashboard",
                body: serialized,
                reply: tx,
            })
            .await
            .is_ok()
            && let Ok(Err(err)) = rx.await
        {
            eprintln!("cannot store project dashboard reply: {err}");
        }
    }

    let (dashboard, overridden) = match &dash_override {
        Some(ov) => (apply_dashboard_override(dashboard, ov), true),
        None => (dashboard, false),
    };

    Json(ProjectDashboardResponse::Ready {
        digest,
        model: runner.model.clone(),
        cached: false,
        overridden,
        dashboard: Box::new(dashboard),
    })
    .into_response()
}

fn project_phase_words(phase: ProjectPhase) -> &'static str {
    match phase {
        ProjectPhase::NeedsYou => "needs you",
        ProjectPhase::ReadyToShip => "ready to ship",
        ProjectPhase::Stalled => "stalled",
        ProjectPhase::LikelyDone => "likely done",
        ProjectPhase::InFlight => "in flight",
    }
}

/// What a model is told of the work of the session `id`, and the session's
/// title. `None` when the list `scope` names does not hold the session.
async fn review_brief(
    shared: &AppState,
    scope: Scope,
    id: &str,
) -> Option<Result<(String, Brief), Unavailable>> {
    let snapshot = shared.scoped(scope)?;
    let view = snapshot.graph.sessions.iter().find(|s| s.id == id)?;
    let Some(worktree) = &view.worktree else {
        return Some(Err(Unavailable::NoRepository));
    };
    let reviewed = Reviewed {
        session: &view.id,
        worktree: &worktree.path,
        started: view.created.as_deref(),
    };
    let writers = snapshot.writers(&worktree.path);
    let brief = review::brief(&shared.git_bin, &reviewed, &writers, worktree.dirty_count).await;
    Some(brief.map(|brief| (view.title.clone(), brief)))
}

#[derive(Deserialize)]
struct Intent {
    /// What the reviewer wants to read, in their own words.
    intent: String,
}

/// What a reviewer's words came to.
#[derive(Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
enum Planning {
    Planned {
        plan: Plan,
    },
    /// The words do not settle a plan, or ask for what the working tree
    /// does not have; `why` says which.
    Unclear {
        why: String,
    },
    /// The daemon runs without a model, so words cannot be read.
    Off,
    /// The model gave no answer that is a plan.
    Failed {
        why: String,
    },
    Unavailable(Unavailable),
}

/// Has a model read what a reviewer wants to read of a session's work as a
/// plan, and checks the plan against the session's working tree. Nothing
/// is recorded: the plan comes back for the page to ask a review with.
async fn review_plan(
    State(shared): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(query): Query<EntryQuery>,
    Json(body): Json<Intent>,
) -> Response {
    let words = body.intent.trim();
    if words.is_empty() || words.chars().count() > intent::WORDS_CHARS {
        return failure(
            StatusCode::BAD_REQUEST,
            "review request must be 1 to 1000 characters",
        );
    }
    let Some(runner) = shared.runner.as_deref() else {
        return Json(Planning::Off).into_response();
    };
    let (title, brief) = match review_brief(&shared, query.scope, &id).await {
        None => return failure(StatusCode::NOT_FOUND, "unknown session"),
        Some(Err(why)) => return Json(Planning::Unavailable(why)).into_response(),
        Some(Ok(found)) => found,
    };
    let prompt = intent::plan_prompt(&id, &title, &brief, words);
    let planning = match ask_model(runner, &prompt).await {
        Err(why) => Planning::Failed { why },
        Ok(reply) => match intent::parse_intent(&reply) {
            None => Planning::Failed {
                why: "the model's reply was not a plan".to_owned(),
            },
            Some(IntentParse::Unclear(why)) => Planning::Unclear { why },
            Some(IntentParse::Plan(stated)) => {
                match review::plan(&shared.git_bin, &brief.scope, stated).await {
                    Ok(plan) => Planning::Planned { plan },
                    Err(Unavailable::Plan { detail }) => Planning::Unclear { why: detail },
                    Err(
                        why @ (Unavailable::NoRepository
                        | Unavailable::NoStart
                        | Unavailable::Failed { .. }),
                    ) => Planning::Unavailable(why),
                }
            }
        },
    };
    Json(planning).into_response()
}

/// An answer a reviewer might give when asked what to read, and the plan
/// it comes to.
#[derive(Clone, Serialize)]
struct Suggestion {
    words: String,
    plan: Plan,
}

#[derive(Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
enum Suggestions {
    /// The likeliest first; there may be none.
    Ready {
        suggestions: Vec<Suggestion>,
    },
    /// The daemon runs without a model.
    Off,
    /// The model gave no answer that is a list of suggestions.
    Failed {
        why: String,
    },
    Unavailable(Unavailable),
}

/// What a model expects a reviewer to want to read of a session's work,
/// each answer with the plan it comes to, so that taking one as it stands
/// needs no second question.
async fn review_suggestions(
    State(shared): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(query): Query<EntryQuery>,
) -> Response {
    let Some(runner) = shared.suggester.as_deref() else {
        return Json(Suggestions::Off).into_response();
    };
    let (title, brief) = match review_brief(&shared, query.scope, &id).await {
        None => return failure(StatusCode::NOT_FOUND, "unknown session"),
        Some(Err(why)) => return Json(Suggestions::Unavailable(why)).into_response(),
        Some(Ok(found)) => found,
    };
    let prompt = intent::suggestions_prompt(&id, &title, &brief);
    // The question holds all that decides the answer: the commits, the
    // files they change, and who wrote them.
    let question = llm::digest(&runner.model, "review-suggestions", &[&prompt]);

    if let Some(suggestions) = shared.suggested.get(&question) {
        return Json(Suggestions::Ready { suggestions }).into_response();
    }
    let offered = match ask_model(runner, &prompt).await {
        Err(why) => return Json(Suggestions::Failed { why }).into_response(),
        Ok(reply) => intent::parse_suggestions(&reply),
    };
    let Some(offered) = offered else {
        let why = "the model's reply was not a list of suggestions".to_owned();
        return Json(Suggestions::Failed { why }).into_response();
    };
    let mut suggestions = Vec::with_capacity(intent::SUGGESTIONS);
    for one in offered {
        // An answer whose plan cannot be followed here is not suggested.
        if let Ok(plan) = review::plan(&shared.git_bin, &brief.scope, one.plan).await {
            suggestions.push(Suggestion {
                words: one.words,
                plan,
            });
            if suggestions.len() == intent::SUGGESTIONS {
                break;
            }
        }
    }
    shared.suggested.keep(question, suggestions.clone());
    Json(Suggestions::Ready { suggestions }).into_response()
}

/// The list that names the session `id`: the open sessions, else the
/// history.
async fn snapshot_of(shared: &AppState, id: &str) -> Option<Arc<Snapshot>> {
    let live = shared.live();
    if live.graph.sessions.iter().any(|s| s.id == id) {
        return Some(live);
    }
    let hist = ensure_history(shared).await.ok()?;
    hist.graph
        .sessions
        .iter()
        .any(|s| s.id == id)
        .then_some(hist)
}

/// What became of the message a verdict sends the session that wrote the
/// block.
#[derive(Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
enum Feedback {
    /// An approval says nothing to anyone.
    None,
    #[serde(rename_all = "camelCase")]
    Delivered {
        session_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        superseded_session_id: Option<String>,
    },
    /// The session `session_id` was not told. `text` under `id` is what to
    /// send it again.
    #[serde(rename_all = "camelCase")]
    Undelivered {
        session_id: String,
        reason: String,
        text: String,
        id: Option<String>,
    },
    /// The session `session_id` may or may not have the message. Sent again
    /// under `id`, `text` cannot be said twice.
    #[serde(rename_all = "camelCase")]
    Unknown {
        session_id: String,
        text: String,
        id: Option<String>,
    },
    /// Nothing was sent: no one session is known to have written the
    /// block's file. `text` under `id` is what to send to the session the
    /// reviewer picks.
    Unsent {
        owner: Owner,
        text: String,
        id: Option<String>,
    },
}

/// Records a verdict on a block of `session`'s review, then tells the
/// session that wrote the block's file of a rejection or a comment. The
/// record stands whether or not anyone hears of it, and the answer says
/// which happened.
async fn review_mark(
    shared: &AppState,
    session: String,
    mark: Mark,
    own: bool,
    id: Option<String>,
    deliver_as: DeliveryMode,
) -> Response {
    let Some(snapshot) = snapshot_of(shared, &session).await else {
        return failure(StatusCode::NOT_FOUND, "unknown session");
    };
    let Some(view) = snapshot.graph.sessions.iter().find(|s| s.id == session) else {
        return failure(StatusCode::NOT_FOUND, "unknown session");
    };
    let Some(worktree) = view
        .worktree
        .as_ref()
        .map(|worktree| worktree.path.as_str())
    else {
        return failure(
            StatusCode::CONFLICT,
            "the session's folder is not a git working tree",
        );
    };
    if let Err(why) = review::mark(&shared.trueflow_bin, worktree, &mark).await {
        return failure(StatusCode::BAD_GATEWAY, &why);
    }
    // What is left to read there has changed. Nothing waits on the count.
    drop(
        mutate(
            shared,
            Mutation::ReviewMarked {
                worktree: worktree.to_owned(),
            },
        )
        .await,
    );
    let Some(text) = mark.feedback() else {
        return Json(json!({ "ok": true, "feedback": Feedback::None })).into_response();
    };
    let about = Told {
        view,
        worktree,
        own,
        path: Some(mark.path()),
    };
    let feedback = tell_owner(shared, &snapshot, &about, text, id, deliver_as).await;
    Json(json!({ "ok": true, "feedback": feedback })).into_response()
}

/// What a note is about, which decides who is told: a file of the review
/// of the session `view`, which runs in `worktree`, or no file at all.
/// `own` is whether that review reads the session's own work.
struct Told<'a> {
    view: &'a SessionView,
    worktree: &'a str,
    own: bool,
    path: Option<&'a str>,
}

/// Sends `text`, named `id`, to the session that wrote what it is `about`,
/// and says what became of it. The review may hold another session's
/// work, so the note goes to whoever wrote the file, which need not be
/// the session under review, and to no one when that is not known.
async fn tell_owner(
    shared: &AppState,
    snapshot: &Snapshot,
    about: &Told<'_>,
    text: String,
    id: Option<String>,
    deliver_as: DeliveryMode,
) -> Feedback {
    let reviewed = Reviewed {
        session: &about.view.id,
        worktree: about.worktree,
        started: about.view.created.as_deref(),
    };
    let writers = snapshot.writers(about.worktree);
    let owner = review::owner(&shared.git_bin, &reviewed, &writers, about.own, about.path).await;
    match owner {
        Owner::Session { session: owner } => {
            let recipient = standing_for(shared, owner).await;
            let sent = deliver_prompt(
                shared,
                recipient.clone(),
                Message::plain(text.clone()),
                id.clone(),
                deliver_as,
                WhenHeld::Fork,
            )
            .await;
            match sent {
                Ok(delivered) => Feedback::Delivered {
                    session_id: delivered.session,
                    superseded_session_id: delivered.superseded,
                },
                Err(Undelivered::Unanswered) => Feedback::Unknown {
                    session_id: recipient,
                    text,
                    id,
                },
                Err(why @ (Undelivered::Refused(..) | Undelivered::TerminalOnly(_))) => {
                    Feedback::Undelivered {
                        session_id: recipient,
                        reason: why.reason(),
                        text,
                        id,
                    }
                }
            }
        }
        owner @ (Owner::Shared { .. } | Owner::Unknown) => Feedback::Unsent { owner, text, id },
    }
}

/// Asks for a leverage reading of the commits the review of `session`
/// reads, narrowed as `stated` asks.
async fn leverage_read(
    shared: &AppState,
    session: String,
    stated: StatedPlan,
    again: bool,
) -> Response {
    let Some(snapshot) = snapshot_of(shared, &session).await else {
        return failure(StatusCode::NOT_FOUND, "unknown session");
    };
    let Some(view) = snapshot.graph.sessions.iter().find(|s| s.id == session) else {
        return failure(StatusCode::NOT_FOUND, "unknown session");
    };
    match reading_subject(shared, view, stated).await {
        Ok(subject) => {
            let ask = Mutation::AskReading {
                subject,
                session,
                again,
            };
            run_mutation(shared, ask).await
        }
        Err(_) => failure(
            StatusCode::CONFLICT,
            "this review has no commits for models to read",
        ),
    }
}

/// What the page says of a flag: which one, of which reading, and the
/// reviewer's words.
struct FlagAnswer {
    reading: String,
    read_at: i64,
    flag: usize,
    answer: leverage::FlagVerdict,
}

/// Keeps what the reviewer said of a flag of a leverage reading of
/// `session`'s review, then tells the session that wrote the flagged file
/// of a rejection or a comment. The answer stands whether or not anyone
/// hears of it, and the reply says which happened.
async fn leverage_answer(
    shared: &AppState,
    session: String,
    own: bool,
    said: FlagAnswer,
    id: Option<String>,
    deliver_as: DeliveryMode,
) -> Response {
    let Some(snapshot) = snapshot_of(shared, &session).await else {
        return failure(StatusCode::NOT_FOUND, "unknown session");
    };
    let Some(view) = snapshot.graph.sessions.iter().find(|s| s.id == session) else {
        return failure(StatusCode::NOT_FOUND, "unknown session");
    };
    let record = shared.live().reviews.record(&said.reading).cloned();
    let Some(record) = record.filter(|record| record.finished_at == said.read_at) else {
        return failure(
            StatusCode::CONFLICT,
            "the change was read again: answer the flags it has now",
        );
    };
    let Some(flag) = record.flags().get(said.flag) else {
        return failure(StatusCode::BAD_REQUEST, "reading has no flag at that index");
    };
    let worktree = record.subject.worktree.as_str();
    let theirs = view.worktree.as_ref().map(|theirs| theirs.path.as_str());
    if theirs != Some(worktree) {
        return failure(
            StatusCode::CONFLICT,
            "the reading is of another working tree than the session's",
        );
    }
    let text = flag.feedback(&said.answer, &record.subject.head);
    let kept = Mutation::AnswerFlag {
        reading: said.reading,
        read_at: said.read_at,
        flag: said.flag,
        answer: said.answer,
    };
    if let Err(refused) = mutate(shared, kept).await {
        return refused;
    }
    let Some(text) = text else {
        return Json(json!({ "ok": true, "feedback": Feedback::None })).into_response();
    };
    let about = Told {
        view,
        worktree,
        own,
        path: flag.place.as_ref().map(|place| place.path.as_str()),
    };
    let feedback = tell_owner(shared, &snapshot, &about, text, id, deliver_as).await;
    Json(json!({ "ok": true, "feedback": feedback })).into_response()
}

/// Sessions followed from one that was superseded to the one that stands
/// for it now. Bounded, so that records that name each other cannot hold a
/// request.
const SUPERSEDED_HOPS: usize = 8;

/// The session that continues `session`'s work: the one that took its
/// place, and so on, or `session` itself when none did.
async fn standing_for(shared: &AppState, session: String) -> String {
    let mut current = session;
    for _ in 0..SUPERSEDED_HOPS {
        if let Some(view) = shared
            .live()
            .graph
            .sessions
            .iter()
            .find(|s| s.id == current)
        {
            match &view.superseded_by {
                Some(next) if *next != current => {
                    current = next.clone();
                    continue;
                }
                _ => break,
            }
        }

        // A newly hosted session not yet in the live snapshot is never
        // superseded in history; avoid a cold history scan on every prompt.
        if shared.acp.is_hosted(&current) {
            break;
        }

        let Ok(hist) = ensure_history(shared).await else {
            break;
        };

        match hist
            .graph
            .sessions
            .iter()
            .find(|s| s.id == current)
            .and_then(|s| s.superseded_by.clone())
        {
            Some(next) if next != current => current = next,
            _ => break,
        }
    }
    current
}

async fn ui_config(State(shared): State<Arc<AppState>>) -> Response {
    Json(json!({
        "keymap": shared.keymap.preset,
        "bindings": &shared.keymap,
        "transforms": &shared.transforms.transforms,
        "pipelines": &shared.transforms.pipelines,
        "allowedUrlSchemes": ["https", "slack"],
        "harnesses": shared.acp.startable(),
        "projectModel": shared.project_runner.as_ref().map(|r| r.model.as_str()),
        "plansDir": shared.plans_dir.display().to_string(),
        "orchestrator": shared.orchestrator.status(&shared.acp),
    }))
    .into_response()
}

async fn list_overrides(State(shared): State<Arc<AppState>>) -> Response {
    let snap = shared.live();

    Json(json!({
        "entityOverrides": snap.graph.entity_overrides,
        "dashboardOverrides": snap.dashboard_overrides,
    }))
    .into_response()
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct SuggestionsQuery {
    #[serde(default)]
    status: Option<String>,
    #[serde(default, alias = "target_uri")]
    target_uri: Option<String>,
    #[serde(default)]
    bucket: Option<String>,
}

async fn list_suggestions(
    State(shared): State<Arc<AppState>>,
    Query(query): Query<SuggestionsQuery>,
) -> Response {
    let snap = shared.live();
    let status_filter = query.status.as_deref().unwrap_or("open");
    let bucket_filter = query.bucket.as_deref().map(str::to_ascii_lowercase);
    let filtered: Vec<_> = snap
        .all_suggestions
        .iter()
        .filter(|s| {
            let status_ok = match status_filter {
                "all" => true,
                "applied" => s.status == SuggestionStatus::Applied,
                "dismissed" => s.status == SuggestionStatus::Dismissed,
                _ => s.status == SuggestionStatus::Open,
            };
            let target_ok = query
                .target_uri
                .as_deref()
                .is_none_or(|t| s.target_uri.as_deref() == Some(t));
            let bucket_ok = bucket_filter.as_deref().is_none_or(|b| {
                serde_json::to_string(&s.bucket)
                    .map(|raw| raw.trim_matches('"').eq_ignore_ascii_case(b))
                    .unwrap_or(false)
            });

            status_ok && target_ok && bucket_ok
        })
        .cloned()
        .collect();

    Json(json!({ "suggestions": filtered })).into_response()
}

async fn apply_suggestion(State(shared): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    if !object::is_valid_id(&id) {
        return failure(StatusCode::BAD_REQUEST, "malformed suggestion id");
    }

    let Some(suggestion) = shared
        .live()
        .all_suggestions
        .iter()
        .find(|s| s.id == id)
        .cloned()
    else {
        return failure(StatusCode::NOT_FOUND, "unknown suggestion");
    };

    let mut action_result = None;

    if let Some(raw_action) = suggestion.action {
        let parsed: DaemonAction = match serde_json::from_value(raw_action) {
            Ok(a) => a,
            Err(err) => {
                return failure(
                    StatusCode::BAD_REQUEST,
                    &format!("invalid suggestion action: {err}"),
                );
            }
        };
        let resp = execute_action(Arc::clone(&shared), parsed).await;

        if !resp.status().is_success() {
            return resp;
        }

        action_result = Some(resp.status().as_u16());
    }

    let updated = mutate(
        &shared,
        Mutation::UpdateSuggestion {
            patch: SuggestionPatch {
                id,
                status: Some(SuggestionStatus::Applied),
                ..SuggestionPatch::default()
            },
        },
    )
    .await;

    match updated {
        Ok(mut val) => {
            if let Some(code) = action_result
                && let Some(obj) = val.as_object_mut()
            {
                obj.insert("actionStatus".to_owned(), json!(code));
            }

            Json(val).into_response()
        }
        Err(refused) => refused,
    }
}

fn notify_orchestrator(shared: &AppState) {
    shared.orchestrator_seq.send_modify(|seq| {
        *seq = seq.saturating_add(1);
    });
}

async fn orchestrator_status(State(shared): State<Arc<AppState>>) -> Response {
    Json(shared.orchestrator.status(&shared.acp)).into_response()
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct OrchestratorConversationQuery {
    #[serde(default, alias = "session_id")]
    session_id: Option<String>,
    before: Option<String>,
    limit: Option<usize>,
}

async fn orchestrator_conversation(
    State(shared): State<Arc<AppState>>,
    Query(query): Query<OrchestratorConversationQuery>,
) -> Response {
    let status = shared.orchestrator.status(&shared.acp);

    let Some(sid) = query.session_id.or(status.session_id) else {
        return Json(crate::conversation::Conversation {
            turns: Vec::new(),
            earlier: None,
        })
        .into_response();
    };

    let Some((harness, path)) = shared.orchestrator.transcript_path(&shared.acp, &sid) else {
        return Json(crate::conversation::Conversation {
            turns: Vec::new(),
            earlier: None,
        })
        .into_response();
    };

    let limit = query.limit.unwrap_or(TURNS).clamp(1, TURNS_MAX);
    let read = shared
        .reads
        .run(move || harness::read_conversation(harness, &path, limit, query.before.as_deref()))
        .await;

    match read {
        Ok(Ok(conv)) => Json(conv).into_response(),
        Ok(Err(err)) if err.kind() == std::io::ErrorKind::NotFound => {
            Json(crate::conversation::Conversation {
                turns: Vec::new(),
                earlier: None,
            })
            .into_response()
        }
        Ok(Err(err)) => failure(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
        Err(err) => failure(StatusCode::INTERNAL_SERVER_ERROR, &err),
    }
}

fn default_true() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OrchestratorPromptRequest {
    text: String,
    #[serde(default)]
    id: Option<String>,
    #[serde(default, alias = "deliver_as")]
    deliver_as: Option<DeliveryMode>,
    #[serde(default)]
    context: Option<UiContext>,
    #[serde(default = "default_true", alias = "include_context")]
    include_context: bool,
    #[serde(default, alias = "new_session")]
    new_session: bool,
    #[serde(default)]
    harness: Option<HarnessKind>,
    #[serde(default)]
    model: Option<String>,
}

async fn orchestrator_prompt(
    State(shared): State<Arc<AppState>>,
    Json(req): Json<OrchestratorPromptRequest>,
) -> Response {
    let typed = req.text.trim().to_owned();

    if typed.is_empty() || typed.chars().count() > PROMPT_CHARS {
        return failure(
            StatusCode::BAD_REQUEST,
            "message must be 1 to 32000 characters",
        );
    }

    if req.id.as_deref().is_some_and(|id| !object::is_valid_id(id)) {
        return failure(StatusCode::BAD_REQUEST, "malformed message id");
    }

    if let Some(ctx) = req.context.clone() {
        shared.orchestrator.set_context(ctx);
    }

    let harness = req.harness.unwrap_or(shared.orchestrator.config.harness);
    let session_id = {
        let _guard = shared.orchestrator.lifecycle.lock().await;
        let active = shared.orchestrator.active_thread();

        if req.new_session {
            if let Some(ref prev) = active
                && shared.acp.is_hosted(&prev.session_id)
            {
                drop(shared.acp.close_session(&prev.session_id).await);
            }

            match spawn_fresh_orchestrator(&shared, harness, req.model.as_deref(), Some(&typed))
                .await
            {
                Ok(sid) => sid,
                Err(why) => return failure(StatusCode::BAD_GATEWAY, &why),
            }
        } else if let Some(ref prev) = active
            && prev.harness == harness
            && shared.acp.is_hosted(&prev.session_id)
        {
            prev.session_id.clone()
        } else if let Some(ref prev) = active
            && prev.harness == harness
            && req.model.is_none()
        {
            match shared.orchestrator.prepare_launch(harness, None) {
                Ok((cwd, options)) => {
                    match shared
                        .acp
                        .resume_session_with(harness, &prev.session_id, &cwd, &options)
                        .await
                    {
                        Ok(resumed) => {
                            let transcript_path = shared
                                .acp
                                .session_file(&resumed)
                                .or_else(|| prev.transcript_path.clone());
                            let rec = OrchestratorSessionRecord {
                                session_id: resumed.clone(),
                                harness,
                                title: prev.title.clone(),
                                cwd: prev.cwd.clone(),
                                transcript_path,
                                active: true,
                                created_at: prev.created_at,
                                updated_at: crate::engine::unix_seconds(),
                            };
                            shared.orchestrator.record_local_thread(rec.clone());

                            if let Err(refused) =
                                mutate(&shared, Mutation::RecordOrchestratorSession { record: rec })
                                    .await
                            {
                                return refused;
                            }

                            resumed
                        }
                        Err(_) => {
                            match spawn_fresh_orchestrator(
                                &shared,
                                harness,
                                req.model.as_deref(),
                                Some(&typed),
                            )
                            .await
                            {
                                Ok(sid) => sid,
                                Err(why) => return failure(StatusCode::BAD_GATEWAY, &why),
                            }
                        }
                    }
                }
                Err(why) => return failure(StatusCode::BAD_GATEWAY, &why),
            }
        } else {
            match spawn_fresh_orchestrator(&shared, harness, req.model.as_deref(), Some(&typed))
                .await
            {
                Ok(sid) => sid,
                Err(why) => return failure(StatusCode::BAD_GATEWAY, &why),
            }
        }
    };

    if session_id.is_empty() {
        return failure(
            StatusCode::INTERNAL_SERVER_ERROR,
            "failed to resolve orchestrator session",
        );
    }

    let live = shared.live();
    let effective_ctx = req.context.or_else(|| shared.orchestrator.latest_context());
    let mention_session = effective_ctx
        .as_ref()
        .and_then(|c| c.point_uri.as_deref().or(c.target_uri.as_deref()))
        .and_then(|uri| uri.strip_prefix("session:"));
    let expanded = transform::expand_mentions(&typed, &live, mention_session).await;

    let full_prompt = if req.include_context
        && let Some(ref ctx) = effective_ctx
        && let Some(block) = orchestrator::render_context_block(ctx, &live)
    {
        format!("{block}\n\n{}", expanded.text)
    } else {
        expanded.text
    };

    let mode = req.deliver_as.unwrap_or(DeliveryMode::FollowUp);

    match shared
        .acp
        .prompt(&session_id, full_prompt, req.id, mode)
        .await
    {
        Ok(()) => {
            notify_orchestrator(&shared);

            Json(json!({
                "ok": true,
                "sessionId": session_id,
                "status": shared.orchestrator.status(&shared.acp),
            }))
            .into_response()
        }
        Err(why) => Undelivered::from(why).response(),
    }
}

async fn spawn_fresh_orchestrator(
    shared: &AppState,
    harness: HarnessKind,
    model_override: Option<&str>,
    initial_title_hint: Option<&str>,
) -> Result<String, String> {
    let (cwd, options) = shared
        .orchestrator
        .prepare_launch(harness, model_override)?;
    let session_id = shared
        .acp
        .create_session_with(harness, &cwd, None, &options)
        .await?;
    let transcript_path = shared.acp.session_file(&session_id);
    let now = crate::engine::unix_seconds();
    let title = initial_title_hint
        .and_then(|t| t.lines().find(|l| !l.trim().is_empty()))
        .map(|line| crate::object::ellipsize(line.trim(), 56));
    let record = OrchestratorSessionRecord {
        session_id: session_id.clone(),
        harness,
        title,
        cwd: shared
            .orchestrator
            .workspace_dir()
            .to_string_lossy()
            .into_owned(),
        transcript_path,
        active: true,
        created_at: now,
        updated_at: now,
    };
    shared.orchestrator.record_local_thread(record.clone());

    if mutate(shared, Mutation::RecordOrchestratorSession { record })
        .await
        .is_err()
    {
        return Err("cannot persist orchestrator session".into());
    }

    Ok(session_id)
}

async fn orchestrator_abort(State(shared): State<Arc<AppState>>) -> Response {
    let status = shared.orchestrator.status(&shared.acp);

    let Some(sid) = status.session_id else {
        return failure(StatusCode::CONFLICT, "no active orchestrator session");
    };

    if !shared.acp.is_hosted(&sid) {
        return failure(StatusCode::CONFLICT, "orchestrator session is not running");
    }

    match shared.acp.cancel(&sid).await {
        Ok(()) => {
            notify_orchestrator(&shared);

            Json(json!({ "ok": true, "status": shared.orchestrator.status(&shared.acp) }))
                .into_response()
        }
        Err(why) => failure(StatusCode::BAD_GATEWAY, &why),
    }
}

async fn orchestrator_reset(State(shared): State<Arc<AppState>>) -> Response {
    let _guard = shared.orchestrator.lifecycle.lock().await;
    let snap = shared.acp.snapshot();

    for s in snap.sessions.iter().filter(|s| s.orchestrator) {
        drop(shared.acp.close_session(&s.session).await);
    }

    shared.orchestrator.set_local_active(None);

    if let Err(refused) = mutate(
        &shared,
        Mutation::SetActiveOrchestratorSession { session_id: None },
    )
    .await
    {
        return refused;
    }

    notify_orchestrator(&shared);
    Json(json!({ "ok": true, "status": shared.orchestrator.status(&shared.acp) })).into_response()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OrchestratorSwitchRequest {
    #[serde(alias = "session_id")]
    session_id: String,
}

async fn orchestrator_switch(
    State(shared): State<Arc<AppState>>,
    Json(req): Json<OrchestratorSwitchRequest>,
) -> Response {
    let _guard = shared.orchestrator.lifecycle.lock().await;
    let threads = shared.orchestrator.threads();

    if !threads.iter().any(|t| t.session_id == req.session_id) {
        return failure(StatusCode::NOT_FOUND, "unknown orchestrator thread");
    }

    let snap = shared.acp.snapshot();

    for s in snap
        .sessions
        .iter()
        .filter(|s| s.orchestrator && s.session != req.session_id)
    {
        drop(shared.acp.close_session(&s.session).await);
    }

    shared.orchestrator.set_local_active(Some(&req.session_id));

    if let Err(refused) = mutate(
        &shared,
        Mutation::SetActiveOrchestratorSession {
            session_id: Some(req.session_id),
        },
    )
    .await
    {
        return refused;
    }

    notify_orchestrator(&shared);
    Json(json!({ "ok": true, "status": shared.orchestrator.status(&shared.acp) })).into_response()
}

async fn orchestrator_context(
    State(shared): State<Arc<AppState>>,
    Json(ctx): Json<UiContext>,
) -> Response {
    shared.orchestrator.set_context(ctx);
    notify_orchestrator(&shared);
    Json(json!({ "ok": true })).into_response()
}

#[derive(Deserialize)]
struct OrchestratorControlRequest {
    #[serde(flatten)]
    control: Control,
    #[serde(default)]
    id: Option<String>,
}

async fn orchestrator_control(
    State(shared): State<Arc<AppState>>,
    Json(req): Json<OrchestratorControlRequest>,
) -> Response {
    let status = shared.orchestrator.status(&shared.acp);

    let Some(sid) = status.session_id else {
        return failure(StatusCode::CONFLICT, "no active orchestrator session");
    };

    if !shared.acp.is_hosted(&sid) {
        return failure(
            StatusCode::CONFLICT,
            "orchestrator session is not connected yet",
        );
    }

    match shared
        .acp
        .control(&sid, &req.control, req.id.as_deref())
        .await
    {
        Ok(()) => {
            notify_orchestrator(&shared);
            StatusCode::NO_CONTENT.into_response()
        }
        Err(why) => Undelivered::from(why).response(),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TransformRequest {
    #[serde(default)]
    session: Option<String>,
    draft: String,
    #[serde(default)]
    pipeline: Option<String>,
    #[serde(default)]
    steps: Vec<String>,
}

async fn transform_prompt_http(
    State(shared): State<Arc<AppState>>,
    Json(req): Json<TransformRequest>,
) -> Response {
    run_transform_action(&shared, req.session, req.draft, req.pipeline, req.steps).await
}

async fn run_transform_action(
    shared: &AppState,
    session: Option<String>,
    draft: String,
    pipeline: Option<String>,
    steps: Vec<String>,
) -> Response {
    if let Some(ref sid) = session
        && !sid.is_empty()
        && !object::is_valid_id(sid)
    {
        return failure(StatusCode::BAD_REQUEST, "malformed session id");
    }
    let snap = shared.live();
    match transform::run_transform_pipeline(
        shared.runner.as_deref(),
        &shared.transforms,
        session.as_deref(),
        &draft,
        pipeline.as_deref(),
        &steps,
        &snap,
    )
    .await
    {
        Ok(out) => Json(out).into_response(),
        Err(why) => failure(StatusCode::BAD_REQUEST, &why),
    }
}

/// Has the engine's owner apply `mutation`. `Err` is the answer to send
/// when it was refused or the daemon is stopping.
async fn mutate(shared: &AppState, mutation: Mutation) -> Result<serde_json::Value, Response> {
    let (reply, answer) = oneshot::channel();
    if shared
        .jobs
        .send(EngineRequest::Mutate {
            mutation: Box::new(mutation),
            reply,
        })
        .await
        .is_err()
    {
        return Err(failure(StatusCode::SERVICE_UNAVAILABLE, "shutting down"));
    }
    match answer.await {
        Ok(Ok(payload)) => Ok(payload),
        Ok(Err(reason)) => Err(failure(StatusCode::BAD_REQUEST, &reason)),
        Err(_) => Err(failure(StatusCode::SERVICE_UNAVAILABLE, "shutting down")),
    }
}

async fn run_mutation(shared: &AppState, mutation: Mutation) -> Response {
    match mutate(shared, mutation).await {
        Ok(payload) => Json(payload).into_response(),
        Err(refused) => refused,
    }
}

/// Unified daemon endpoint for session control, graph curation and host actions.
async fn dispatch_action(
    State(shared): State<Arc<AppState>>,
    Json(action): Json<DaemonAction>,
) -> Response {
    execute_action(shared, action).await
}

async fn execute_action(shared: Arc<AppState>, action: DaemonAction) -> Response {
    match action {
        DaemonAction::PinObject {
            session,
            target,
            note,
        } => {
            if !object::is_valid_id(&session) {
                return failure(StatusCode::BAD_REQUEST, "malformed session id");
            }
            if let Err(why) = actions::parse_pin_target(&target) {
                return failure(StatusCode::BAD_REQUEST, &why);
            }
            run_mutation(
                &shared,
                Mutation::PinObject {
                    session,
                    target,
                    note,
                },
            )
            .await
        }
        DaemonAction::UnpinObject { session, object } => {
            if !object::is_valid_id(&session) {
                return failure(StatusCode::BAD_REQUEST, "malformed session id");
            }
            run_mutation(&shared, Mutation::UnpinObject { session, object }).await
        }
        DaemonAction::MuteOverlap { sessions } => {
            if !sessions.iter().all(|s| object::is_valid_id(s)) || sessions[0] == sessions[1] {
                return failure(StatusCode::BAD_REQUEST, "expected two distinct session ids");
            }
            run_mutation(&shared, Mutation::MuteOverlap { sessions }).await
        }
        DaemonAction::UnmuteOverlap { sessions } => {
            if !sessions.iter().all(|s| object::is_valid_id(s)) {
                return failure(StatusCode::BAD_REQUEST, "malformed session id");
            }
            run_mutation(&shared, Mutation::UnmuteOverlap { sessions }).await
        }
        DaemonAction::MarkSuperseded { donor, survivor } => {
            if !object::is_valid_id(&donor) || !object::is_valid_id(&survivor) || donor == survivor
            {
                return failure(
                    StatusCode::BAD_REQUEST,
                    "expected distinct donor and survivor ids",
                );
            }
            run_mutation(&shared, Mutation::MarkSuperseded { donor, survivor }).await
        }
        DaemonAction::UnmarkSuperseded { donor } => {
            if !object::is_valid_id(&donor) {
                return failure(StatusCode::BAD_REQUEST, "malformed session id");
            }
            shared.acp.clear_auto_fork(&donor);
            run_mutation(&shared, Mutation::UnmarkSuperseded { donor }).await
        }
        DaemonAction::OpenUrl { url } => {
            if !actions::is_allowed_external_url(url.trim()) {
                return failure(
                    StatusCode::BAD_REQUEST,
                    "only https:// and slack:// URLs may be opened",
                );
            }
            match actions::open_external_url(&shared.open_bin, &url).await {
                Ok(()) => Json(actions::ok_response(None, None)).into_response(),
                Err(why) => failure(StatusCode::BAD_GATEWAY, &why),
            }
        }
        DaemonAction::OpenEditor { path, line } => {
            if let Err(why) = actions::editor_path(&path) {
                return failure(StatusCode::BAD_REQUEST, &why);
            }
            match actions::open_editor(&shared.editor_bin, &path, line).await {
                Ok(()) => Json(actions::ok_response(None, None)).into_response(),
                Err(why) => failure(StatusCode::BAD_GATEWAY, &why),
            }
        }
        // Nothing here can focus a terminal yet. Until something can, the
        // answer is that, not the success this used to report.
        DaemonAction::FocusTerminal { .. } => failure(
            StatusCode::NOT_IMPLEMENTED,
            "focusing a terminal is not built yet",
        ),
        DaemonAction::SessionPrompt {
            session,
            text,
            id,
            deliver_as,
        } => {
            if !object::is_valid_id(&session) {
                return failure(StatusCode::BAD_REQUEST, "malformed session id");
            }
            if text.trim().is_empty() || text.chars().count() > PROMPT_CHARS {
                return failure(
                    StatusCode::BAD_REQUEST,
                    "a message holds 1 to 32000 characters",
                );
            }

            if id.as_deref().is_some_and(|id| !object::is_valid_id(id)) {
                return failure(StatusCode::BAD_REQUEST, "malformed message id");
            }
            dispatch_session_prompt(&shared, session, text, id, deliver_as.unwrap_or_default())
                .await
        }
        DaemonAction::SessionAbort { session } => {
            match command_checked(&shared, &session, Order::Abort).await {
                Ok(()) => Json(actions::ok_session_response(session, None)).into_response(),
                Err(resp) => resp,
            }
        }
        DaemonAction::AcpSpawn {
            harness,
            cwd,
            prompt,
            workstream,
        } => {
            let ws_id = workstream
                .map(|w| w.trim().to_owned())
                .filter(|w| !w.is_empty());
            let (ws_brief, ws_cwd) = match &ws_id {
                Some(wid) => {
                    let Some((brief, fallback_cwd)) = shared.live().workstream_spawn_context(wid)
                    else {
                        return failure(StatusCode::BAD_REQUEST, "unknown workstream");
                    };
                    (Some(brief), fallback_cwd)
                }
                None => (None, None),
            };
            let chosen_cwd = if cwd.trim().is_empty() {
                ws_cwd.unwrap_or_default()
            } else {
                cwd
            };
            let cwd = match WorkDir::parse(&chosen_cwd) {
                Ok(cwd) => cwd,
                Err(why) => return failure(StatusCode::BAD_REQUEST, &why),
            };
            let init = prompt
                .filter(|p| !p.trim().is_empty())
                .map(|user_prompt| match &ws_brief {
                    Some(brief) => (format!("{brief}\n\n---\n\n{user_prompt}"), None),
                    None => (user_prompt, None),
                });
            match shared.acp.create_session(harness, &cwd, init).await {
                Ok(sid) => {
                    if let Some(wid) = ws_id {
                        let _ = run_mutation(
                            &shared,
                            Mutation::MoveSession {
                                sessions: vec![sid.clone()],
                                workstream_id: Some(wid),
                            },
                        )
                        .await;
                    }
                    Json(actions::ok_session_response(sid, None)).into_response()
                }
                Err(why) => failure(StatusCode::BAD_GATEWAY, &why),
            }
        }
        DaemonAction::SpawnWorktreeSession {
            source_cwd,
            branch,
            worktree_path,
            harness,
            prompt,
            workstream,
        } => {
            let ws_id = workstream
                .map(|w| w.trim().to_owned())
                .filter(|w| !w.is_empty());
            let (ws_brief, ws_cwd) = match &ws_id {
                Some(wid) => {
                    let Some((brief, fallback_cwd)) = shared.live().workstream_spawn_context(wid)
                    else {
                        return failure(StatusCode::BAD_REQUEST, "unknown workstream");
                    };
                    (Some(brief), fallback_cwd)
                }
                None => (None, None),
            };
            let chosen_source = if source_cwd.trim().is_empty() {
                ws_cwd.unwrap_or_default()
            } else {
                source_cwd
            };
            if let Err(why) = shared.acp.check_startable(harness) {
                return failure(StatusCode::BAD_REQUEST, &why);
            }
            let created = match worktree::create_sibling_worktree(
                &shared.git_bin,
                &chosen_source,
                &branch,
                worktree_path.as_deref(),
            )
            .await
            {
                Ok(created) => created,
                Err(why) => return failure(StatusCode::BAD_REQUEST, &why),
            };
            let cwd = match WorkDir::parse(&created.path) {
                Ok(cwd) => cwd,
                Err(why) => {
                    worktree::remove_sibling_worktree(&shared.git_bin, &created).await;
                    return failure(StatusCode::BAD_REQUEST, &why);
                }
            };
            let init = prompt
                .filter(|p| !p.trim().is_empty())
                .map(|user_prompt| match &ws_brief {
                    Some(brief) => (format!("{brief}\n\n---\n\n{user_prompt}"), None),
                    None => (user_prompt, None),
                });
            match shared.acp.create_session(harness, &cwd, init).await {
                Ok(sid) => {
                    if let Some(wid) = ws_id {
                        let _ = run_mutation(
                            &shared,
                            Mutation::MoveSession {
                                sessions: vec![sid.clone()],
                                workstream_id: Some(wid),
                            },
                        )
                        .await;
                    }
                    Json(actions::ok_session_response(sid, Some(created.path))).into_response()
                }
                Err(why) => {
                    worktree::remove_sibling_worktree(&shared.git_bin, &created).await;
                    failure(StatusCode::BAD_GATEWAY, &why)
                }
            }
        }
        DaemonAction::AcpResume { session, cwd } => {
            if !object::is_valid_id(&session) {
                return failure(StatusCode::BAD_REQUEST, "malformed session id");
            }
            let (harness, known_cwd) = lookup_session_meta(&shared, &session)
                .await
                .map(|(h, c, _)| (h, c))
                .unwrap_or_else(|| (infer_harness_from_id(&session), String::new()));
            // Where the session ran, unless the caller names another place.
            let cwd = match WorkDir::parse(&cwd.unwrap_or(known_cwd)) {
                Ok(cwd) => cwd,
                Err(why) => return failure(StatusCode::BAD_REQUEST, &why),
            };
            match shared.acp.resume_session(harness, &session, &cwd).await {
                Ok(sid) => Json(actions::ok_session_response(sid, None)).into_response(),
                Err(why) => resume_failure(why),
            }
        }
        DaemonAction::AcpFork {
            session,
            cwd,
            prompt,
        } => {
            if !object::is_valid_id(&session) {
                return failure(StatusCode::BAD_REQUEST, "malformed session id");
            }
            let (harness, known_cwd) = lookup_session_meta(&shared, &session)
                .await
                .map(|(h, c, _)| (h, c))
                .unwrap_or_else(|| (infer_harness_from_id(&session), String::new()));
            let cwd = match WorkDir::parse(&cwd.unwrap_or(known_cwd)) {
                Ok(cwd) => cwd,
                Err(why) => return failure(StatusCode::BAD_REQUEST, &why),
            };
            match shared
                .acp
                .fork_session(harness, &session, &cwd, prompt)
                .await
            {
                Ok(sid) => Json(actions::ok_session_response(sid, None)).into_response(),
                Err(why) => failure(StatusCode::BAD_GATEWAY, &why),
            }
        }
        DaemonAction::AcpClose { session } => match shared.acp.close_session(&session).await {
            Ok(()) => Json(actions::ok_session_response(session, None)).into_response(),
            Err(why) => failure(StatusCode::BAD_REQUEST, &why),
        },
        DaemonAction::ResolvePermission {
            session,
            request_id,
            option_id,
        } => {
            if !object::is_valid_id(&session)
                || request_id.trim().is_empty()
                || option_id.trim().is_empty()
            {
                return failure(StatusCode::BAD_REQUEST, "malformed permission resolution");
            }
            match shared
                .acp
                .resolve_permission(&session, &request_id, &option_id)
                .await
            {
                Ok(()) => Json(actions::ok_session_response(session, None)).into_response(),
                Err(why) => failure(StatusCode::BAD_REQUEST, &why),
            }
        }
        DaemonAction::ReviewMark {
            session,
            mark,
            plan,
            id,
            deliver_as,
        } => {
            if !object::is_valid_id(&session) {
                return failure(StatusCode::BAD_REQUEST, "malformed session id");
            }

            if id.as_deref().is_some_and(|id| !object::is_valid_id(id)) {
                return failure(StatusCode::BAD_REQUEST, "malformed message id");
            }
            // Without a plan the review is of the session's own commits.
            let own = plan.as_deref().is_none_or(StatedPlan::own);
            match Mark::parse(mark) {
                Ok(mark) => {
                    let deliver_as = deliver_as.unwrap_or_default();
                    review_mark(&shared, session, mark, own, id, deliver_as).await
                }
                Err(why) => failure(StatusCode::BAD_REQUEST, why),
            }
        }
        DaemonAction::LeverageRead {
            session,
            plan,
            again,
        } => {
            if !object::is_valid_id(&session) {
                return failure(StatusCode::BAD_REQUEST, "malformed session id");
            }
            let stated = plan.map(|plan| *plan).unwrap_or_default();
            leverage_read(&shared, session, stated, again).await
        }
        DaemonAction::LeverageAnswer {
            session,
            plan,
            reading,
            read_at,
            flag,
            verdict,
            note,
            id,
            deliver_as,
        } => {
            if !object::is_valid_id(&session) {
                return failure(StatusCode::BAD_REQUEST, "malformed session id");
            }

            if id.as_deref().is_some_and(|id| !object::is_valid_id(id)) {
                return failure(StatusCode::BAD_REQUEST, "malformed message id");
            }
            // Without a plan the review is of the session's own commits.
            let own = plan.as_deref().is_none_or(StatedPlan::own);
            match review::stated_note(verdict, note) {
                Ok(note) => {
                    let said = FlagAnswer {
                        reading,
                        read_at,
                        flag,
                        answer: leverage::FlagVerdict {
                            verdict,
                            note,
                            at: crate::engine::unix_seconds(),
                        },
                    };
                    let deliver_as = deliver_as.unwrap_or_default();
                    leverage_answer(&shared, session, own, said, id, deliver_as).await
                }
                Err(why) => failure(StatusCode::BAD_REQUEST, why),
            }
        }
        DaemonAction::UpsertProject { id, name, hue } => {
            if let Some(ref pid) = id
                && !object::is_valid_id(pid)
            {
                return failure(StatusCode::BAD_REQUEST, "malformed project id");
            }
            run_mutation(&shared, Mutation::UpsertProject { id, name, hue }).await
        }
        DaemonAction::DeleteProject { id } => {
            if !object::is_valid_id(&id) {
                return failure(StatusCode::BAD_REQUEST, "malformed project id");
            }
            run_mutation(&shared, Mutation::DeleteProject { id }).await
        }
        DaemonAction::UpsertWorkstream {
            id,
            name,
            project_id,
            status,
            summary,
            decisions,
        } => {
            if let Some(ref wid) = id
                && !object::is_valid_id(wid)
            {
                return failure(StatusCode::BAD_REQUEST, "malformed workstream id");
            }
            run_mutation(
                &shared,
                Mutation::UpsertWorkstream {
                    id,
                    name,
                    project_id,
                    status,
                    summary,
                    decisions,
                },
            )
            .await
        }
        DaemonAction::DeleteWorkstream { id } => {
            if !object::is_valid_id(&id) {
                return failure(StatusCode::BAD_REQUEST, "malformed workstream id");
            }
            run_mutation(&shared, Mutation::DeleteWorkstream { id }).await
        }
        DaemonAction::MoveSession {
            session,
            mut sessions,
            workstream_id,
        } => {
            if let Some(s) = session {
                sessions.push(s);
            }

            if sessions.is_empty() || !sessions.iter().all(|s| object::is_valid_id(s)) {
                return failure(StatusCode::BAD_REQUEST, "malformed session id");
            }
            if let Some(ref wid) = workstream_id
                && !wid.is_empty()
                && !object::is_valid_id(wid)
            {
                return failure(StatusCode::BAD_REQUEST, "malformed workstream id");
            }
            run_mutation(
                &shared,
                Mutation::MoveSession {
                    sessions,
                    workstream_id,
                },
            )
            .await
        }
        DaemonAction::TriageMark { items, disposition } => {
            if items.is_empty() || items.len() > 200 {
                return failure(StatusCode::BAD_REQUEST, "expected 1 to 200 triage items");
            }
            let pairs = items
                .into_iter()
                .map(|it| (it.key, it.state_digest))
                .collect();
            run_mutation(
                &shared,
                Mutation::TriageMark {
                    items: pairs,
                    disposition,
                },
            )
            .await
        }
        DaemonAction::CreateWatch {
            id,
            session,
            text,
            repeat,
            evaluate_now,
        } => create_watch_action(&shared, id, session, text, repeat, evaluate_now).await,
        DaemonAction::UpdateWatch {
            id,
            status,
            repeat,
            text,
            evaluate_now,
        } => update_watch_action(&shared, id, status, repeat, text, evaluate_now).await,
        DaemonAction::DeleteWatch { id } => {
            if !object::is_valid_id(&id) {
                return failure(StatusCode::BAD_REQUEST, "malformed watch id");
            }
            run_mutation(&shared, Mutation::DeleteWatch { id }).await
        }
        DaemonAction::TransformPrompt {
            session,
            draft,
            pipeline,
            steps,
        } => run_transform_action(&shared, session, draft, pipeline, steps).await,
        DaemonAction::BatchPrompt {
            sessions,
            text,
            deliver_as,
        } => {
            if sessions.is_empty()
                || sessions.len() > 50
                || !sessions.iter().all(|s| object::is_valid_id(s))
            {
                return failure(
                    StatusCode::BAD_REQUEST,
                    "expected 1 to 50 valid session ids",
                );
            }
            if text.trim().is_empty() || text.chars().count() > PROMPT_CHARS {
                return failure(
                    StatusCode::BAD_REQUEST,
                    "a message holds 1 to 32000 characters",
                );
            }
            let live = shared.live();
            let batch_session = {
                let mut repos = sessions.iter().map(|sid| {
                    live.graph
                        .sessions
                        .iter()
                        .find(|s| &s.id == sid)
                        .and_then(|s| s.repository.as_deref())
                });
                match repos.next().flatten() {
                    Some(shared_repo) if repos.all(|repo| repo == Some(shared_repo)) => {
                        sessions.first().map(String::as_str)
                    }
                    _ => None,
                }
            };
            let expanded = transform::expand_mentions(&text, &live, batch_session).await;
            let mode = deliver_as.unwrap_or_default();
            // Each session at once: one that waits on a long compaction
            // before taking the message must not hold up the rest.
            let mut sending = tokio::task::JoinSet::new();
            for (index, sid) in sessions.iter().enumerate() {
                let shared = Arc::clone(&shared);
                let sid = sid.clone();
                let message = Message {
                    typed: text.clone(),
                    expanded: Some(expanded.text.clone()),
                };
                sending.spawn(async move {
                    let recipient = standing_for(&shared, sid).await;
                    let sent =
                        deliver_prompt(&shared, recipient, message, None, mode, WhenHeld::Fork)
                            .await;
                    (index, sent)
                });
            }
            let mut outcomes: Vec<Option<Result<Delivered, Undelivered>>> =
                std::iter::repeat_with(|| None)
                    .take(sessions.len())
                    .collect();
            while let Some(joined) = sending.join_next().await {
                // A delivery that panicked is a bug, and the slot stays empty.
                if let Ok((index, sent)) = joined {
                    outcomes[index] = Some(sent);
                }
            }
            let mut results = Vec::with_capacity(sessions.len());
            let mut batch_pins = Vec::new();
            for (sid, outcome) in sessions.into_iter().zip(outcomes) {
                match outcome {
                    Some(Ok(delivered)) => {
                        for target in &expanded.pin_targets {
                            if actions::parse_pin_target(target).is_ok() {
                                batch_pins.push((
                                    delivered.session.clone(),
                                    target.clone(),
                                    Some("Pinned from @-mention.".into()),
                                ));
                            }
                        }
                        results.push(json!({
                            "session": sid,
                            "ok": true,
                            "deliveredSession": delivered.session,
                        }));
                    }
                    Some(Err(Undelivered::Unanswered)) | None => {
                        results.push(json!({
                            "session": sid,
                            "ok": false,
                            "error": "session did not answer",
                        }));
                    }
                    Some(Err(why @ (Undelivered::Refused(..) | Undelivered::TerminalOnly(_)))) => {
                        results.push(json!({
                            "session": sid,
                            "ok": false,
                            "error": why.reason(),
                        }));
                    }
                }
            }
            auto_pin_mentions_batch(&shared, batch_pins).await;
            Json(json!({ "ok": true, "results": results })).into_response()
        }
        DaemonAction::BatchCloseAcp { sessions } => {
            if sessions.is_empty()
                || sessions.len() > 50
                || !sessions.iter().all(|s| object::is_valid_id(s))
            {
                return failure(
                    StatusCode::BAD_REQUEST,
                    "expected 1 to 50 valid session ids",
                );
            }

            let mut set = JoinSet::new();

            for (idx, sid) in sessions.into_iter().enumerate() {
                let acp = Arc::clone(&shared.acp);
                set.spawn(async move { (idx, acp.close_session(&sid).await.is_ok(), sid) });
            }

            let mut results = Vec::new();

            while let Some(res) = set.join_next().await {
                if let Ok((idx, true, sid)) = res {
                    results.push((idx, sid));
                }
            }

            results.sort_by_key(|(idx, _)| *idx);
            let closed: Vec<String> = results.into_iter().map(|(_, sid)| sid).collect();
            Json(json!({ "ok": true, "closed": closed })).into_response()
        }
        DaemonAction::LinkNodes { a, b, note } => {
            if a.trim().is_empty() || b.trim().is_empty() {
                return failure(StatusCode::BAD_REQUEST, "both link endpoints are required");
            }
            run_mutation(&shared, Mutation::LinkNodes { a, b, note }).await
        }
        DaemonAction::UnlinkNodes { a, b } => {
            if a.trim().is_empty() || b.trim().is_empty() {
                return failure(StatusCode::BAD_REQUEST, "both link endpoints are required");
            }
            run_mutation(&shared, Mutation::UnlinkNodes { a, b }).await
        }
        DaemonAction::SetEntityOverride {
            uri,
            title,
            clear_title,
            topic,
            clear_topic,
            short_summary,
            clear_short_summary,
            summary,
            clear_summary,
            phase,
            clear_phase,
            phase_reason,
            clear_phase_reason,
            next_step,
            clear_next_step,
            hue,
            clear_hue,
            note,
            clear_note,
            source,
        } => {
            if let Err(why) = crate::engine::normalize_entity_uri(&uri) {
                return failure(StatusCode::BAD_REQUEST, &why);
            }

            run_mutation(
                &shared,
                Mutation::SetEntityOverride {
                    patch: EntityOverridePatch {
                        uri,
                        title,
                        clear_title,
                        topic,
                        clear_topic,
                        short_summary,
                        clear_short_summary,
                        summary,
                        clear_summary,
                        phase,
                        clear_phase,
                        phase_reason,
                        clear_phase_reason,
                        next_step,
                        clear_next_step,
                        hue,
                        clear_hue,
                        note,
                        clear_note,
                        source,
                    },
                },
            )
            .await
        }
        DaemonAction::ClearEntityOverride { uri } => {
            if let Err(why) = crate::engine::normalize_entity_uri(&uri) {
                return failure(StatusCode::BAD_REQUEST, &why);
            }

            run_mutation(&shared, Mutation::ClearEntityOverride { uri }).await
        }
        DaemonAction::UpdateProjectDashboard {
            project_id,
            overview,
            clear_overview,
            next_action,
            clear_next_action,
            status_points,
            clear_status_points,
            risks_or_missed,
            clear_risks_or_missed,
            source,
        } => {
            if !object::is_valid_id(&project_id) {
                return failure(StatusCode::BAD_REQUEST, "malformed project id");
            }

            run_mutation(
                &shared,
                Mutation::UpdateProjectDashboard {
                    patch: ProjectDashboardPatch {
                        project_id,
                        overview,
                        clear_overview,
                        next_action,
                        clear_next_action,
                        status_points,
                        clear_status_points,
                        risks_or_missed,
                        clear_risks_or_missed,
                        source,
                    },
                },
            )
            .await
        }
        DaemonAction::ClearProjectDashboardOverride { project_id } => {
            if !object::is_valid_id(&project_id) {
                return failure(StatusCode::BAD_REQUEST, "malformed project id");
            }

            run_mutation(
                &shared,
                Mutation::ClearProjectDashboardOverride { project_id },
            )
            .await
        }
        DaemonAction::UpsertProjectDiagram {
            project_id,
            index,
            match_title,
            diagram,
            source,
        } => {
            if !object::is_valid_id(&project_id) {
                return failure(StatusCode::BAD_REQUEST, "malformed project id");
            }

            let snap = shared.live();
            let aliases = build_project_alias_table(&snap, &project_id);
            let validated = match diagram::validate_diagram(diagram, &aliases) {
                Ok(valid) => valid,
                Err(issues) => {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(json!({
                            "error": format!("invalid diagram: {}", issues.join("; ")),
                            "issues": issues,
                        })),
                    )
                        .into_response();
                }
            };
            let base_diagrams = shared
                .dashboards
                .latest_for_project(&project_id)
                .map(|b| b.diagrams)
                .unwrap_or_default();

            run_mutation(
                &shared,
                Mutation::UpsertProjectDiagram {
                    project_id,
                    index,
                    match_title,
                    diagram: validated,
                    base_diagrams,
                    source,
                },
            )
            .await
        }
        DaemonAction::DeleteProjectDiagram {
            project_id,
            index,
            title,
        } => {
            if !object::is_valid_id(&project_id) {
                return failure(StatusCode::BAD_REQUEST, "malformed project id");
            }

            let base_diagrams = shared
                .dashboards
                .latest_for_project(&project_id)
                .map(|b| b.diagrams)
                .unwrap_or_default();

            run_mutation(
                &shared,
                Mutation::DeleteProjectDiagram {
                    project_id,
                    index,
                    title,
                    base_diagrams,
                },
            )
            .await
        }
        DaemonAction::InvalidateCache { target } => {
            match &target {
                CacheTarget::ProjectDashboard { project_id } => {
                    shared.dashboards.clear_project(project_id);
                }
                CacheTarget::AllSummaries => {
                    shared.dashboards.clear_all();
                }
                CacheTarget::AllProjects | CacheTarget::SessionSummary { .. } => {}
            }

            run_mutation(&shared, Mutation::InvalidateCache { target }).await
        }
        DaemonAction::CreateSuggestion {
            id,
            target_uri,
            bucket,
            kind,
            title,
            detail,
            action,
            action_label,
            source,
        } => {
            if let Some(ref sid) = id
                && !object::is_valid_id(sid)
            {
                return failure(StatusCode::BAD_REQUEST, "malformed suggestion id");
            }

            if let Some(ref uri) = target_uri
                && !uri.trim().is_empty()
                && let Err(why) = crate::engine::normalize_entity_uri(uri)
            {
                return failure(StatusCode::BAD_REQUEST, &why);
            }

            run_mutation(
                &shared,
                Mutation::CreateSuggestion {
                    input: SuggestionInput {
                        id,
                        target_uri,
                        bucket,
                        kind,
                        title,
                        detail,
                        action,
                        action_label,
                        source,
                    },
                },
            )
            .await
        }
        DaemonAction::UpdateSuggestion {
            id,
            title,
            detail,
            bucket,
            kind,
            status,
            action,
            clear_action,
            action_label,
        } => {
            if !object::is_valid_id(&id) {
                return failure(StatusCode::BAD_REQUEST, "malformed suggestion id");
            }

            run_mutation(
                &shared,
                Mutation::UpdateSuggestion {
                    patch: SuggestionPatch {
                        id,
                        title,
                        detail,
                        bucket,
                        kind,
                        status,
                        action,
                        clear_action,
                        action_label,
                    },
                },
            )
            .await
        }
        DaemonAction::DeleteSuggestion { id } => {
            if !object::is_valid_id(&id) {
                return failure(StatusCode::BAD_REQUEST, "malformed suggestion id");
            }

            run_mutation(&shared, Mutation::DeleteSuggestion { id }).await
        }
    }
}

/// `version` when the graph changes, `links`/`acp` when sessions connect,
/// request permissions or start/end turns, and `partial` as one writes.
async fn events(
    State(shared): State<Arc<AppState>>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let versions = WatchStream::new(shared.version.subscribe())
        .map(|version| Event::default().event("version").data(version.to_string()));
    let bridge_views = WatchStream::new(shared.bridge.views())
        .filter_map(|views| Event::default().event("links").json_data(&*views).ok());
    let acp_state = WatchStream::new(shared.acp.views())
        .filter_map(|views| Event::default().event("acp").json_data(&*views).ok());
    // A reader that fell behind skips to the newer text.
    let bridge_partials = BroadcastStream::new(shared.bridge.partials()).filter_map(|p| p.ok());
    let acp_partials = BroadcastStream::new(shared.acp.partials()).filter_map(|p| p.ok());
    let partials = bridge_partials
        .merge(acp_partials)
        .filter_map(|partial| Event::default().event("partial").json_data(partial).ok());
    let orchestrator_updates = WatchStream::new(shared.orchestrator_seq.subscribe())
        .map(|seq| Event::default().event("orchestrator").data(seq.to_string()));
    // Terminate SSE stream cleanly when daemon shutdown fires so graceful shutdown never hangs.
    let stop = WatchStream::new(shared.stopped.clone())
        .filter(|stopped| *stopped)
        .map(|_| None);
    Sse::new(
        versions
            .merge(bridge_views)
            .merge(acp_state)
            .merge(partials)
            .merge(orchestrator_updates)
            .map(Some)
            .merge(stop)
            .map_while(|item| item)
            .map(Ok),
    )
    .keep_alive(KeepAlive::default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excerpt_keeps_the_match_and_valid_text_boundaries() {
        let text = format!("{}NEEDLE{}", "é".repeat(5_000), "漢".repeat(5_000));
        let (window, partial) = excerpt(&text, "NEEDLE");
        assert!(partial);
        assert!(window.contains("NEEDLE"));
        assert!(window.len() <= EXCERPT_BYTES);
        let (whole, partial) = excerpt("short", "absent");
        assert_eq!((whole.as_str(), partial), ("short", false));
    }
}

//! The local web page and its JSON API.
//!
//! The API serves transcript excerpts, so it answers only requests addressed
//! to the loopback origin, made by the page itself, and signed in with the
//! token from the state directory.

use std::collections::{HashSet, VecDeque};
use std::convert::Infallible;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query, Request, State};
use axum::http::header::{
    AUTHORIZATION, CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, COOKIE, HOST, ORIGIN,
    REFERRER_POLICY, SET_COOKIE, X_CONTENT_TYPE_OPTIONS,
};
use axum::http::{HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::sync::{Semaphore, mpsc, oneshot, watch};
use tokio_stream::wrappers::{BroadcastStream, WatchStream};
use tokio_stream::{Stream, StreamExt};

use crate::acp::{AcpHub, AutoFork, DeliveryMode, PromptError, ResumeError, WorkDir};
use crate::actions::{self, DaemonAction};
use crate::artifact;
use crate::auth::{TICKET_PATH, Ticket, Token};
use crate::catalog::{CommandProbe, ProbeFailed};
use crate::control::{self, CommandView, Control, Runs, TypedOutcome};
use crate::engine::{self, Liveness, SessionView, Snapshot};
use crate::harness::{self, ControlMode, HarnessKind};
use crate::intent::{self, Reading};
use crate::keymap::KeymapConfig;
use crate::leverage;
use crate::links::{self, Action, CommandError, Links};
use crate::model;
use crate::object::EdgeKind;
use crate::object::hex;
use crate::relate::OverlapSessions;
use crate::review::{
    self, Brief, Mark, Owner, Plan, Review, Reviewed, StatedPlan, Tools, Unavailable,
};
use crate::store::{TriageDisposition, WorkstreamStatus};
use crate::svg;
use crate::tidy::{self, Tidy, Trash};
use crate::transcript::EvidenceError;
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
        sessions: OverlapSessions,
    },
    UnmuteOverlap {
        sessions: OverlapSessions,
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
        subject: leverage::Subject,
        session: String,
        again: bool,
    },
    /// Keep what the reviewer said of a flag of the reading `reading`, as
    /// it stood when it ended at `read_at`.
    AnswerFlag {
        reading: String,
        read_at: i64,
        flag: usize,
        answer: leverage::Answer,
    },
    /// A verdict was recorded in `worktree`: what is left to read there
    /// has changed.
    ReviewMarked {
        worktree: String,
    },
    /// Worktrees were moved to the Trash or pruned: the graph lists ones
    /// that are gone.
    WorktreesTidied,
}

/// Work only the engine's owner can do, asked for by a request handler.
pub enum Job {
    /// Build the history list.
    History {
        reply: oneshot::Sender<Result<Arc<Snapshot>, String>>,
    },
    /// Apply a graph curation action and republish the live snapshot.
    Mutate {
        mutation: Box<Mutation>,
        reply: oneshot::Sender<Result<serde_json::Value, String>>,
    },
}

/// Cached history snapshot paired with the live graph version at which it was
/// built. `version: None` marks the cache stale while keeping the snapshot
/// available for in-flight `?scope=history` reads.
pub struct CachedHistory {
    pub version: Option<u64>,
    pub snapshot: Arc<Snapshot>,
}

pub struct Shared {
    /// Open sessions.
    pub snapshot: RwLock<Arc<Snapshot>>,
    /// The history list as last built; object lookups in it refer to this.
    pub history: RwLock<Option<CachedHistory>>,
    /// Held while the history list is built, so that callers who need it
    /// at once wait for one build instead of queueing one each.
    pub history_build: tokio::sync::Mutex<()>,
    pub version: watch::Sender<u64>,
    pub jobs: mpsc::Sender<Job>,
    /// `Host` header values that name this server.
    pub hosts: Vec<String>,
    pub token: Token,
    /// Name of the sign-in cookie. Cookies ignore the port, so the name
    /// carries it: two daemons on one machine keep separate sign-ins.
    pub cookie: String,
    /// Connections from the sessions themselves.
    pub links: Arc<Links>,
    /// Sessions hosted directly by Switchboard: omp over its RPC mode, other
    /// agents over ACP.
    pub acp: Arc<AcpHub>,
    /// omp's commands by directory, for terminal sessions.
    pub command_probe: CommandProbe,
    pub open_bin: std::path::PathBuf,
    pub editor_bin: std::path::PathBuf,
    /// Asked which commits are a session's and what in them needs review.
    pub git_bin: std::path::PathBuf,
    pub home: std::path::PathBuf,
    /// Where tidying moves removed worktrees.
    pub trash: Trash,
    pub trueflow_bin: std::path::PathBuf,
    pub runner: Option<Arc<crate::model::Runner>>,
    /// The model asked what might be typed into a box: a quicker one, since
    /// the answer is waited on with the box already open.
    pub suggester: Option<Arc<crate::model::Runner>>,
    pub keymap: KeymapConfig,
    pub transforms: TransformConfig,
    pub suggested: Suggested,
    /// Where `switchboard open` leaves a sign-in ticket and the page that
    /// leads a browser to it.
    pub state_dir: std::path::PathBuf,
    /// Flips to `true` on daemon shutdown so open `/api/events` SSE streams end cleanly.
    pub stopped: watch::Receiver<bool>,
    /// Transcript reads the page asked for.
    pub reads: Reads,
}

/// Transcript reads that run at once. A read the page has given up on still
/// runs to its end, and each one holds an index of the transcript and the
/// entries it shows; without a bound, a page that asks faster than reads
/// finish multiplies that.
const READS_AT_ONCE: usize = 4;

pub struct Reads(Arc<Semaphore>);

impl Default for Reads {
    fn default() -> Reads {
        Reads(Arc::new(Semaphore::new(READS_AT_ONCE)))
    }
}

impl Reads {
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
pub struct Suggested(Mutex<VecDeque<(String, Vec<Suggestion>)>>);

impl Suggested {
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

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Scope {
    #[default]
    Live,
    History,
}

impl Shared {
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

    /// The cached history list, when it was built at the live version.
    fn current_history(&self) -> Option<Arc<Snapshot>> {
        let live_version = self.live().graph.version;
        self.history
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .filter(|cached| cached.version == Some(live_version))
            .map(|cached| Arc::clone(&cached.snapshot))
    }

    /// Marks any cached history snapshot stale so the next lookup refreshes it
    /// without breaking active `?scope=history` detail reads.
    pub fn invalidate_history(&self) {
        if let Some(cached) = self
            .history
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
        {
            cached.version = None;
        }
    }
}

pub fn router(shared: Arc<Shared>) -> Router {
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
            "/journal.js",
            get(|| {
                asset(
                    "text/javascript; charset=utf-8",
                    include_str!("../web/journal.js"),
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
        .route(&format!("{TICKET_PATH}{{ticket}}"), get(redeem))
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
        .route("/api/worktrees/{id}/diff", get(worktree_diff))
        .route("/api/worktrees/tidy", get(tidy_plan).post(tidy_apply))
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
const PUBLIC: [&str; 15] = [
    "/",
    "/markdown.js",
    "/review.js",
    "/leverage.js",
    "/finder.js",
    "/entities.js",
    "/graph.js",
    "/journal.js",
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
async fn guard(State(shared): State<Arc<Shared>>, request: Request, next: Next) -> Response {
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
async fn login(State(shared): State<Arc<Shared>>, Json(body): Json<Login>) -> Response {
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
fn sign_in_cookie(shared: &Shared) -> String {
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
async fn redeem(State(shared): State<Arc<Shared>>, Path(ticket): Path<String>) -> Response {
    if !Ticket::redeem(&shared.state_dir, &ticket) {
        return (
            StatusCode::FORBIDDEN,
            "This sign-in address was already used or has run out. Run `switchboard open` again.\n",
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

async fn graph(State(shared): State<Arc<Shared>>) -> Response {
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

async fn graph_svg(State(shared): State<Arc<Shared>>, Query(query): Query<DrawQuery>) -> Response {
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
async fn history(State(shared): State<Arc<Shared>>) -> Response {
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
    State(shared): State<Arc<Shared>>,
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
    State(shared): State<Arc<Shared>>,
    Path((id, entry_id)): Path<(String, String)>,
    Query(query): Query<EntryQuery>,
) -> Response {
    if !links::valid_id(&entry_id) {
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
    State(shared): State<Arc<Shared>>,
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
    State(shared): State<Arc<Shared>>,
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

#[derive(Deserialize)]
struct TidyQuery {
    /// A worktree node's id, or the path of any worktree of the repository.
    worktree: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TidyRequest {
    worktree: String,
    entries: Vec<tidy::Chosen>,
}

/// The directory `worktree` names: a worktree node of the live graph, or
/// an existing absolute path.
fn tidy_dir(shared: &Shared, worktree: &str) -> Option<std::path::PathBuf> {
    if let Some(node) = shared.live().worktrees.get(worktree) {
        return Some(std::path::PathBuf::from(&node.path));
    }

    let path = std::path::Path::new(worktree);
    (path.is_absolute() && path.is_dir()).then(|| path.to_owned())
}

/// The directories that sessions which may be running work in.
fn live_dirs(shared: &Shared) -> Vec<std::path::PathBuf> {
    shared
        .live()
        .graph
        .sessions
        .iter()
        .filter(|session| session.liveness != Liveness::NotLive)
        .map(|session| {
            let dir = session
                .worktree
                .as_ref()
                .map_or(&session.cwd, |worktree| &worktree.path);

            std::path::PathBuf::from(dir)
        })
        .collect()
}

fn tidy_of(shared: &Shared) -> Tidy<'_> {
    Tidy {
        git: &shared.git_bin,
        home: &shared.home,
        trash: &shared.trash,
    }
}

async fn tidy_plan(State(shared): State<Arc<Shared>>, Query(query): Query<TidyQuery>) -> Response {
    let Some(dir) = tidy_dir(&shared, &query.worktree) else {
        return failure(StatusCode::NOT_FOUND, "unknown worktree");
    };

    match tidy_of(&shared).plan(&dir, &live_dirs(&shared)).await {
        Ok(plan) => Json(plan).into_response(),
        Err(why) => failure(StatusCode::BAD_GATEWAY, &why),
    }
}

async fn tidy_apply(State(shared): State<Arc<Shared>>, Json(body): Json<TidyRequest>) -> Response {
    let Some(dir) = tidy_dir(&shared, &body.worktree) else {
        return failure(StatusCode::NOT_FOUND, "unknown worktree");
    };

    // Its own task: a closed tab drops this handler, which must not kill
    // git mid-step or leave the remaining entries undone.
    let applying = tokio::spawn(async move {
        let results = tidy_of(&shared)
            .apply(&dir, &body.entries, || live_dirs(&shared))
            .await;
        let changed = results.iter().any(|applied| match &applied.outcome {
            tidy::Outcome::Done(_) => true,
            tidy::Outcome::Skipped { done, .. } | tidy::Outcome::Failed { done, .. } => {
                *done != tidy::Done::default()
            }
        });

        if changed && mutate(&shared, Mutation::WorktreesTidied).await.is_err() {
            tracing::warn!("cannot refresh the graph after tidying worktrees");
        }

        results
    });

    match applying.await {
        Ok(results) => Json(json!({ "results": results })).into_response(),
        Err(err) => failure(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
    }
}

async fn artifact_detail(
    State(shared): State<Arc<Shared>>,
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

async fn list_watches(State(shared): State<Arc<Shared>>) -> Response {
    let snap = shared.live();
    Json(json!({
        "watches": snap.graph.watches,
        "events": snap.graph.watch_events,
    }))
    .into_response()
}

async fn post_watch(
    State(shared): State<Arc<Shared>>,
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
    State(shared): State<Arc<Shared>>,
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

async fn delete_watch_http(State(shared): State<Arc<Shared>>, Path(id): Path<String>) -> Response {
    if !links::valid_id(&id) {
        return failure(StatusCode::BAD_REQUEST, "malformed watch id");
    }
    run_mutation(&shared, Mutation::DeleteWatch { id }).await
}

async fn create_watch_action(
    shared: &Shared,
    id: Option<String>,
    session: String,
    text: String,
    repeat: Option<WatchRepeat>,
    evaluate_now: bool,
) -> Response {
    if let Some(ref wid) = id
        && !links::valid_id(wid)
    {
        return failure(StatusCode::BAD_REQUEST, "malformed watch id");
    }
    if !links::valid_id(&session) {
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
    shared: &Shared,
    id: String,
    status: Option<WatchStatus>,
    repeat: Option<WatchRepeat>,
    text: Option<String>,
    evaluate_now: bool,
) -> Response {
    if !links::valid_id(&id) {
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
    State(shared): State<Arc<Shared>>,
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
    State(shared): State<Arc<Shared>>,
    Path(id): Path<String>,
    Json(body): Json<Prompt>,
) -> Response {
    if body.text.trim().is_empty() || body.text.chars().count() > PROMPT_CHARS {
        return failure(
            StatusCode::BAD_REQUEST,
            "a message holds 1 to 32000 characters",
        );
    }
    if body.id.as_deref().is_some_and(|id| !links::valid_id(id)) {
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

async fn auto_pin_mentions(shared: &Shared, session: &str, targets: &[String]) {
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

async fn auto_pin_mentions_batch(shared: &Shared, pins: Vec<(String, String, Option<String>)>) {
    if pins.is_empty() {
        return;
    }
    let _ = run_mutation(shared, Mutation::PinObjects { pins }).await;
}

/// Stops the turn an open session is in.
async fn abort(State(shared): State<Arc<Shared>>, Path(id): Path<String>) -> Response {
    command(&shared, &id, Order::Abort).await
}

/// Has a running session compact, switch model or thinking level, change
/// mode, or (in a terminal) take text into its composer. An `id` beside the
/// control names it, so that a retry after an unknown outcome acts once.
async fn session_control(
    State(shared): State<Arc<Shared>>,
    Path(id): Path<String>,
    Json(body): Json<serde_json::Value>,
) -> Response {
    let control_id = match body.get("id") {
        None => None,
        Some(serde_json::Value::String(given)) if links::valid_id(given) => Some(given.clone()),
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
async fn session_commands(State(shared): State<Arc<Shared>>, Path(id): Path<String>) -> Response {
    let commands: Vec<CommandView> = if let Some(commands) = shared.acp.commands(&id) {
        commands
            .into_iter()
            .map(|info| CommandView {
                info,
                runs: Runs::Agent,
            })
            .collect()
    } else if shared.links.is_connected(&id) {
        terminal_commands(&shared, &id).await.commands
    } else {
        Vec::new()
    };
    Json(json!({ "commands": commands })).into_response()
}

/// The user's magic words, as the magic-words extension last told a
/// terminal session; omp sessions are the ones that expand them.
async fn magic_words(State(shared): State<Arc<Shared>>) -> Response {
    Json(json!({ "magicWords": shared.links.magic_words() })).into_response()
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

async fn terminal_commands(shared: &Shared, session: &str) -> TerminalCommands {
    let cwd = shared
        .live()
        .graph
        .sessions
        .iter()
        .find(|view| view.id == session)
        .map(|view| view.cwd.clone());
    let probed = match cwd {
        Some(cwd) => shared.command_probe.commands(&cwd).await,
        None => Err(ProbeFailed),
    };
    let listed = shared.links.listed_commands(session);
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
async fn terminal_slash(shared: &Shared, session: &str, typed: &str) -> Option<TerminalSlash> {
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
            .links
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
    let plan_active = shared.links.plan_active(session);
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
    fn for_hosted(self, shared: &Shared, session: &str) -> String {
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
    /// a control for the session it names.
    fn is_typed_control(&self) -> bool {
        control::slash_command(&self.typed).is_some_and(|command| {
            matches!(
                control::typed_control(command.name, command.args, false),
                Some(TypedOutcome::Control(_))
            )
        })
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

async fn command(shared: &Shared, id: &str, order: Order) -> Response {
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
async fn ensure_history(shared: &Shared) -> Result<Arc<Snapshot>, HistoryError> {
    if let Some(cached) = shared.current_history() {
        return Ok(cached);
    }
    let _building = shared.history_build.lock().await;
    if let Some(cached) = shared.current_history() {
        return Ok(cached);
    }
    let live_version = shared.live().graph.version;
    let (reply, answer) = oneshot::channel();
    shared
        .jobs
        .send(Job::History { reply })
        .await
        .map_err(|_| HistoryError::ShuttingDown)?;
    let built = answer
        .await
        .map_err(|_| HistoryError::ShuttingDown)?
        .map_err(HistoryError::Failed)?;
    *shared.history.write().unwrap_or_else(|e| e.into_inner()) = Some(CachedHistory {
        version: Some(live_version),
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
async fn with_session<T>(shared: &Shared, id: &str, read: impl Fn(&SessionView) -> T) -> Option<T> {
    if let Some(view) = shared.live().graph.sessions.iter().find(|s| s.id == id) {
        return Some(read(view));
    }
    let hist = ensure_history(shared).await.ok()?;
    hist.graph.sessions.iter().find(|s| s.id == id).map(read)
}

async fn lookup_session_meta(
    shared: &Shared,
    id: &str,
) -> Option<(HarnessKind, String, ControlMode)> {
    with_session(shared, id, |view| {
        (view.harness, view.cwd.clone(), view.control_mode)
    })
    .await
}

async fn command_checked(shared: &Shared, id: &str, order: Order) -> Result<(), Response> {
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
    if shared.live().transcripts.contains_key(id) {
        let action = match order {
            Order::Abort => Action::Abort,
            Order::Control { control, id } => Action::Control { control, id },
        };
        return match shared.links.command(id, action).await {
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
                "the session did not answer; it may or may not have acted".to_owned()
            }
            Undelivered::TerminalOnly(only) if only.known => {
                format!("/{} runs only in the session's terminal", only.command)
            }
            Undelivered::TerminalOnly(only) => format!(
                "omp could not say which commands it has, so /{} may be one only the session's terminal can run",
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
    shared: &Shared,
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
    if shared.links.is_connected(&session) {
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
        match shared.links.command(&session, action).await {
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
    if when_held == WhenHeld::Refuse || message.is_typed_control() {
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
    to_hosted(shared, &forked, message, id, deliver_as).await?;
    if created_fork {
        let (reply, answer) = oneshot::channel();
        if shared
            .jobs
            .send(Job::Mutate {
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
    shared: &Shared,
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
fn hosted_typed_name(shared: &Shared, session: &str, name: &str) -> Option<String> {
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
    shared: &Shared,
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
    shared: &Shared,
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
    State(shared): State<Arc<Shared>>,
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
    shared: &Shared,
    view: &SessionView,
    stated: StatedPlan,
) -> Result<leverage::Subject, Unreadable> {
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
    let subject =
        leverage::Subject::of(&scope, &plan).map_err(|range| Unreadable::NotCommits { range })?;
    if subject.empty() {
        return Err(Unreadable::NoChanges);
    }
    Ok(subject)
}

/// The leverage reading of the commits a session's review reads: what the
/// models returned, that they are at it, or that nothing has read them.
async fn session_leverage(
    State(shared): State<Arc<Shared>>,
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

async fn ask_model(runner: &model::Runner, prompt: &str) -> Result<String, String> {
    match tokio::time::timeout(MODEL_WAIT, model::ask(runner, prompt)).await {
        Ok(reply) => reply,
        Err(_) => Err(format!(
            "the model did not answer within {}s",
            MODEL_WAIT.as_secs()
        )),
    }
}

/// What a model is told of the work of the session `id`, and the session's
/// title. `None` when the list `scope` names does not hold the session.
async fn review_brief(
    shared: &Shared,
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
    State(shared): State<Arc<Shared>>,
    Path(id): Path<String>,
    Query(query): Query<EntryQuery>,
    Json(body): Json<Intent>,
) -> Response {
    let words = body.intent.trim();
    if words.is_empty() || words.chars().count() > intent::WORDS_CHARS {
        return failure(
            StatusCode::BAD_REQUEST,
            "an intent holds 1 to 1000 characters",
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
        Ok(reply) => match intent::reading(&reply) {
            None => Planning::Failed {
                why: "the model's reply was not a plan".to_owned(),
            },
            Some(Reading::Unclear(why)) => Planning::Unclear { why },
            Some(Reading::Plan(stated)) => {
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
    State(shared): State<Arc<Shared>>,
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
    let question = model::digest(&runner.model, "review-suggestions", &[&prompt]);
    if let Some(suggestions) = shared.suggested.get(&question) {
        return Json(Suggestions::Ready { suggestions }).into_response();
    }
    let offered = match ask_model(runner, &prompt).await {
        Err(why) => return Json(Suggestions::Failed { why }).into_response(),
        Ok(reply) => intent::offered(&reply),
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
async fn snapshot_of(shared: &Shared, id: &str) -> Option<Arc<Snapshot>> {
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
    shared: &Shared,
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
    shared: &Shared,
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
    shared: &Shared,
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
    answer: leverage::Answer,
}

/// Keeps what the reviewer said of a flag of a leverage reading of
/// `session`'s review, then tells the session that wrote the flagged file
/// of a rejection or a comment. The answer stands whether or not anyone
/// hears of it, and the reply says which happened.
async fn leverage_answer(
    shared: &Shared,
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
        return failure(StatusCode::BAD_REQUEST, "the reading has no such flag");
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
async fn standing_for(shared: &Shared, session: String) -> String {
    let mut current = session;
    for _ in 0..SUPERSEDED_HOPS {
        match with_session(shared, &current, |view| view.superseded_by.clone()).await {
            Some(Some(next)) if next != current => current = next,
            Some(_) | None => break,
        }
    }
    current
}

async fn ui_config(State(shared): State<Arc<Shared>>) -> Response {
    Json(json!({
        "keymap": shared.keymap.preset,
        "bindings": &shared.keymap,
        "transforms": &shared.transforms.transforms,
        "pipelines": &shared.transforms.pipelines,
        "allowedUrlSchemes": ["https", "slack"],
        "harnesses": shared.acp.startable(),
    }))
    .into_response()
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
    State(shared): State<Arc<Shared>>,
    Json(req): Json<TransformRequest>,
) -> Response {
    run_transform_action(&shared, req.session, req.draft, req.pipeline, req.steps).await
}

async fn run_transform_action(
    shared: &Shared,
    session: Option<String>,
    draft: String,
    pipeline: Option<String>,
    steps: Vec<String>,
) -> Response {
    if let Some(ref sid) = session
        && !sid.is_empty()
        && !links::valid_id(sid)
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
async fn mutate(shared: &Shared, mutation: Mutation) -> Result<serde_json::Value, Response> {
    let (reply, answer) = oneshot::channel();
    if shared
        .jobs
        .send(Job::Mutate {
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

async fn run_mutation(shared: &Shared, mutation: Mutation) -> Response {
    match mutate(shared, mutation).await {
        Ok(payload) => Json(payload).into_response(),
        Err(refused) => refused,
    }
}

/// Unified daemon endpoint for session control, graph curation and host
/// actions. JSON that is not an action, such as one naming a malformed
/// session id, is a bad request.
async fn dispatch_action(
    State(shared): State<Arc<Shared>>,
    action: Result<Json<DaemonAction>, JsonRejection>,
) -> Response {
    let action = match action {
        Ok(Json(action)) => action,
        Err(rejection) => {
            let status = match rejection.status() {
                StatusCode::UNPROCESSABLE_ENTITY => StatusCode::BAD_REQUEST,
                status => status,
            };
            return failure(status, &rejection.body_text());
        }
    };

    match action {
        DaemonAction::PinObject {
            session,
            target,
            note,
        } => {
            if !links::valid_id(&session) {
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
            if !links::valid_id(&session) {
                return failure(StatusCode::BAD_REQUEST, "malformed session id");
            }
            run_mutation(&shared, Mutation::UnpinObject { session, object }).await
        }
        DaemonAction::MuteOverlap { sessions } => {
            run_mutation(&shared, Mutation::MuteOverlap { sessions }).await
        }
        DaemonAction::UnmuteOverlap { sessions } => {
            run_mutation(&shared, Mutation::UnmuteOverlap { sessions }).await
        }
        DaemonAction::MarkSuperseded { donor, survivor } => {
            if !links::valid_id(&donor) || !links::valid_id(&survivor) || donor == survivor {
                return failure(
                    StatusCode::BAD_REQUEST,
                    "expected distinct donor and survivor ids",
                );
            }
            run_mutation(&shared, Mutation::MarkSuperseded { donor, survivor }).await
        }
        DaemonAction::UnmarkSuperseded { donor } => {
            if !links::valid_id(&donor) {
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
            if !links::valid_id(&session) {
                return failure(StatusCode::BAD_REQUEST, "malformed session id");
            }
            if text.trim().is_empty() || text.chars().count() > PROMPT_CHARS {
                return failure(
                    StatusCode::BAD_REQUEST,
                    "a message holds 1 to 32000 characters",
                );
            }
            if id.as_deref().is_some_and(|id| !links::valid_id(id)) {
                return failure(StatusCode::BAD_REQUEST, "malformed message id");
            }
            dispatch_session_prompt(&shared, session, text, id, deliver_as.unwrap_or_default())
                .await
        }
        DaemonAction::SessionRetry {
            session,
            state_digest,
        } => {
            if !links::valid_id(&session) {
                return failure(StatusCode::BAD_REQUEST, "malformed session id");
            }

            let live = shared.live();

            let Some(view) = live.graph.sessions.iter().find(|s| s.id == session) else {
                return failure(StatusCode::NOT_FOUND, "that session is not open");
            };

            let Some(text) = engine::retry_prompt(view) else {
                return failure(StatusCode::CONFLICT, "that session has no failed turn");
            };

            if view.state_digest != state_digest {
                return failure(StatusCode::CONFLICT, "that session has moved on since");
            }

            // One id per failure: the session's extension takes a message
            // once, however often the retry is asked for.
            let digest = Sha256::digest(format!("{session}\n{state_digest}").as_bytes());
            let id = format!("retry-{}", &hex(&digest)[..32]);
            dispatch_session_prompt(&shared, session, text, Some(id), DeliveryMode::FollowUp).await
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
            if !links::valid_id(&session) {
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
            if !links::valid_id(&session) {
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
            if !links::valid_id(&session)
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
            if !links::valid_id(&session) {
                return failure(StatusCode::BAD_REQUEST, "malformed session id");
            }
            if id.as_deref().is_some_and(|id| !links::valid_id(id)) {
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
            if !links::valid_id(&session) {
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
            if !links::valid_id(&session) {
                return failure(StatusCode::BAD_REQUEST, "malformed session id");
            }
            if id.as_deref().is_some_and(|id| !links::valid_id(id)) {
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
                        answer: leverage::Answer {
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
                && !links::valid_id(pid)
            {
                return failure(StatusCode::BAD_REQUEST, "malformed project id");
            }
            run_mutation(&shared, Mutation::UpsertProject { id, name, hue }).await
        }
        DaemonAction::DeleteProject { id } => {
            if !links::valid_id(&id) {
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
                && !links::valid_id(wid)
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
            if !links::valid_id(&id) {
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
            if sessions.is_empty() || !sessions.iter().all(|s| links::valid_id(s)) {
                return failure(StatusCode::BAD_REQUEST, "malformed session id");
            }
            if let Some(ref wid) = workstream_id
                && !wid.is_empty()
                && !links::valid_id(wid)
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
            if !links::valid_id(&id) {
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
                || !sessions.iter().all(|s| links::valid_id(s))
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
                || !sessions.iter().all(|s| links::valid_id(s))
            {
                return failure(
                    StatusCode::BAD_REQUEST,
                    "expected 1 to 50 valid session ids",
                );
            }
            let mut closed = Vec::new();
            for sid in sessions {
                if shared.acp.close_session(&sid).await.is_ok() {
                    closed.push(sid);
                }
            }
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
    }
}

/// `version` when the graph changes, `links`/`acp` when sessions connect,
/// request permissions or start/end turns, and `partial` as one writes.
async fn events(
    State(shared): State<Arc<Shared>>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let versions = WatchStream::new(shared.version.subscribe())
        .map(|version| Event::default().event("version").data(version.to_string()));
    let links = WatchStream::new(shared.links.views())
        .filter_map(|views| Event::default().event("links").json_data(&*views).ok());
    let acp_state = WatchStream::new(shared.acp.views())
        .filter_map(|views| Event::default().event("acp").json_data(&*views).ok());
    // A reader that fell behind skips to the newer text.
    let link_partials = BroadcastStream::new(shared.links.partials()).filter_map(|p| p.ok());
    let acp_partials = BroadcastStream::new(shared.acp.partials()).filter_map(|p| p.ok());
    let partials = link_partials
        .merge(acp_partials)
        .filter_map(|partial| Event::default().event("partial").json_data(partial).ok());
    // Terminate SSE stream cleanly when daemon shutdown fires so graceful shutdown never hangs.
    let stop = WatchStream::new(shared.stopped.clone())
        .filter(|stopped| *stopped)
        .map(|_| None);
    Sse::new(
        versions
            .merge(links)
            .merge(acp_state)
            .merge(partials)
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

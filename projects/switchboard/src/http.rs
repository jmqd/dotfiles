//! The local web page and its JSON API.
//!
//! The API serves transcript excerpts, so it answers only requests addressed
//! to the loopback origin and made by the page itself.

use std::convert::Infallible;
use std::sync::{Arc, RwLock};

use axum::extract::{Path, Query, Request, State};
use axum::http::header::{
    CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, HOST, REFERRER_POLICY,
    X_CONTENT_TYPE_OPTIONS,
};
use axum::http::{HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::{mpsc, oneshot, watch};
use tokio_stream::wrappers::WatchStream;
use tokio_stream::{Stream, StreamExt};

use crate::conversation;
use crate::engine::Snapshot;
use crate::object::EdgeKind;
use crate::svg;
use crate::transcript::{self, EvidenceError};

/// Bytes of an entry shown around the match before the reader asks for more.
const EXCERPT_BYTES: usize = 4096;

/// Work only the engine's owner can do, asked for by a request handler.
pub enum Job {
    /// Build the history list.
    History {
        reply: oneshot::Sender<Result<Arc<Snapshot>, String>>,
    },
}

pub struct Shared {
    /// Open sessions.
    pub snapshot: RwLock<Arc<Snapshot>>,
    /// The history list as last built; object lookups in it refer to this.
    pub history: RwLock<Option<Arc<Snapshot>>>,
    pub version: watch::Sender<u64>,
    pub jobs: mpsc::Sender<Job>,
    /// `Host` header values that name this server.
    pub hosts: Vec<String>,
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
                .clone(),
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
        .route("/graph.svg", get(graph_svg))
        .route("/api/graph", get(graph))
        .route("/api/history", get(history))
        .route("/api/sessions/{id}/conversation", get(conversation))
        .route("/api/objects/{id}", get(object))
        .route("/api/objects/{id}/sightings/{index}", get(sighting))
        .route("/api/events", get(events))
        .layer(middleware::from_fn_with_state(Arc::clone(&shared), guard))
        .with_state(shared)
}

async fn asset(content_type: &'static str, body: &'static str) -> impl IntoResponse {
    ([(CONTENT_TYPE, content_type)], body)
}

/// Refuses requests that a foreign page or a rebound DNS name could make.
async fn guard(State(shared): State<Arc<Shared>>, request: Request, next: Next) -> Response {
    // Scoped so the borrow of the request ends before the handler runs.
    let allowed = {
        let header = |name: &str| request.headers().get(name).and_then(|v| v.to_str().ok());
        let host_ok =
            header(HOST.as_str()).is_some_and(|host| shared.hosts.iter().any(|h| h == host));
        // Browsers send Sec-Fetch-Site; `none` is a typed address or a bookmark.
        let site_ok =
            header("sec-fetch-site").is_none_or(|site| site == "same-origin" || site == "none");
        host_ok && site_ok
    };
    if !allowed {
        return (StatusCode::FORBIDDEN, "forbidden\n").into_response();
    }
    let mut response = next.run(request).await;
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

fn failure(status: StatusCode, what: &str) -> Response {
    (status, Json(json!({ "error": what }))).into_response()
}

async fn graph(State(shared): State<Arc<Shared>>) -> Response {
    Json(&shared.live().graph).into_response()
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
}

async fn graph_svg(State(shared): State<Arc<Shared>>, Query(query): Query<DrawQuery>) -> Response {
    let drawing = svg::render(
        &shared.live().graph,
        &svg::Filter {
            min: query.min,
            group: query.group.as_deref().filter(|group| !group.is_empty()),
        },
    );
    ([(CONTENT_TYPE, "image/svg+xml; charset=utf-8")], drawing).into_response()
}

/// Sessions that are not open and were written within the history window.
async fn history(State(shared): State<Arc<Shared>>) -> Response {
    let (reply, answer) = oneshot::channel();
    if shared.jobs.send(Job::History { reply }).await.is_err() {
        return failure(StatusCode::SERVICE_UNAVAILABLE, "shutting down");
    }
    match answer.await {
        Ok(Ok(snapshot)) => {
            let body = Json(&snapshot.graph).into_response();
            *shared.history.write().unwrap_or_else(|e| e.into_inner()) = Some(snapshot);
            body
        }
        Ok(Err(reason)) => failure(StatusCode::INTERNAL_SERVER_ERROR, &reason),
        Err(_) => failure(StatusCode::SERVICE_UNAVAILABLE, "shutting down"),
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
    let Some(path) = shared
        .scoped(query.scope)
        .and_then(|snapshot| snapshot.transcripts.get(&id).cloned())
    else {
        return failure(StatusCode::NOT_FOUND, "unknown session");
    };
    let limit = query.limit.unwrap_or(TURNS).clamp(1, TURNS_MAX);
    let read = tokio::task::spawn_blocking(move || {
        conversation::read(&path, limit, query.before.as_deref())
    })
    .await;
    match read {
        Ok(Ok(conversation)) => Json(conversation).into_response(),
        Ok(Err(err)) => failure(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
        Err(err) => failure(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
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
    let (path, wanted) = (place.transcript.clone(), place.sighting.clone());
    let needle = wanted.needle.clone();
    let read = tokio::task::spawn_blocking(move || transcript::read_entry(&path, &wanted)).await;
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
        Err(err) => failure(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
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

async fn events(
    State(shared): State<Arc<Shared>>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let versions = WatchStream::new(shared.version.subscribe())
        .map(|version| Ok(Event::default().event("version").data(version.to_string())));
    Sse::new(versions).keep_alive(KeepAlive::default())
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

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
use tokio::sync::watch;
use tokio_stream::wrappers::WatchStream;
use tokio_stream::{Stream, StreamExt};

use crate::engine::Snapshot;
use crate::transcript::{self, EvidenceError};

/// Bytes of an entry shown around the match before the reader asks for more.
const EXCERPT_BYTES: usize = 4096;

pub struct Shared {
    pub snapshot: RwLock<Arc<Snapshot>>,
    pub version: watch::Sender<u64>,
    /// `Host` header values that name this server.
    pub hosts: Vec<String>,
}

impl Shared {
    fn snapshot(&self) -> Arc<Snapshot> {
        // A poisoned lock still holds a complete snapshot: writers only swap the Arc.
        Arc::clone(&self.snapshot.read().unwrap_or_else(|e| e.into_inner()))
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
        .route("/api/graph", get(graph))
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

async fn graph(State(shared): State<Arc<Shared>>) -> Response {
    Json(&shared.snapshot().graph).into_response()
}

fn not_found(what: &str) -> Response {
    (StatusCode::NOT_FOUND, Json(json!({ "error": what }))).into_response()
}

async fn object(State(shared): State<Arc<Shared>>, Path(id): Path<String>) -> Response {
    match shared.snapshot().details.get(&id) {
        Some(detail) => Json(detail).into_response(),
        None => not_found("unknown object"),
    }
}

#[derive(Deserialize)]
struct SightingQuery {
    /// Return the whole entry instead of an excerpt.
    #[serde(default)]
    full: bool,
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
    Query(query): Query<SightingQuery>,
) -> Response {
    let snapshot = shared.snapshot();
    let Some(place) = snapshot.sightings.get(&id).and_then(|all| all.get(index)) else {
        return not_found("unknown sighting");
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
        Ok(Err(EvidenceError::Unavailable)) => (
            StatusCode::GONE,
            Json(json!({ "error": "evidenceUnavailable" })),
        )
            .into_response(),
        Ok(Err(EvidenceError::Io(err))) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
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

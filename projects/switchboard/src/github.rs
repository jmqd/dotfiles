//! Reads titles, states, checks and review threads of GitHub objects through
//! `gh api graphql`, batching direct object keys and branch pull-request
//! lookups into one GraphQL request, and lists the user's open pull
//! requests in a light request of its own.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::object::{AnchorKind, ObjectAnchor, ObjectKey, ellipsize};
use crate::run::{RunError, try_run};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SourceKind {
    PullRequest,
    Issue,
    Commit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum State {
    Open,
    Draft,
    Merged,
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CiState {
    Success,
    Pending,
    Failure,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ReviewDecision {
    Approved,
    ChangesRequested,
    ReviewRequired,
}

/// What GitHub says about an object.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    pub kind: SourceKind,
    pub title: String,
    /// Absent for commits.
    pub state: Option<State>,
    pub url: String,
    pub author: Option<String>,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ci_state: Option<CiState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_decision: Option<ReviewDecision>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_state: Option<String>,
    #[serde(default)]
    pub unresolved_threads: u32,
    /// Failing checks and unresolved review comments reported by GitHub.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub anchors: Vec<ObjectAnchor>,
    /// Issues this pull request closes (`owner/repo`, number).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub closing_issues: Vec<(String, u64)>,
    /// The GraphQL node as returned.
    pub record: Value,
}

/// Every build copies the resolutions of the objects it shows; a source,
/// with the GraphQL node it came from, is shared rather than copied.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Resolution {
    Resolved(Arc<Source>),
    Unresolved { reason: String },
}

pub type BranchLookup = ((String, String), Option<(ObjectKey, Source)>);

/// Combined outcome of one batched GraphQL request.
#[derive(Debug)]
pub struct BatchResult {
    pub objects: Vec<(ObjectKey, Resolution)>,
    pub branches: Vec<BranchLookup>,
}

/// An open pull request of the user's, as the light discovery request
/// names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredPr {
    pub key: ObjectKey,
    pub updated_at: Option<String>,
}

/// The user's open pull requests: those they wrote and those awaiting
/// their review.
#[derive(Debug, Default)]
pub struct Discovery {
    pub authored: Vec<DiscoveredPr>,
    pub review_requested: Vec<DiscoveredPr>,
}

/// Why a request to GitHub taught nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LookupError {
    /// GitHub or the way to it gave out: a server error, a timeout, a body
    /// cut short, a rate limit. A smaller request may get through later.
    Transient(String),
    /// Anything else, such as `gh` missing or signed out.
    Failed(String),
}

impl LookupError {
    pub fn is_transient(&self) -> bool {
        match self {
            LookupError::Transient(_) => true,
            LookupError::Failed(_) => false,
        }
    }

    /// The reason, which may quote `gh` or GitHub.
    pub fn message(&self) -> &str {
        match self {
            LookupError::Transient(message) | LookupError::Failed(message) => message,
        }
    }
}

/// Whether a GraphQL error message says GitHub gave out rather than that
/// the request was wrong.
fn transient_message(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();

    ["timeout", "timed out", "rate limit", "abuse"]
        .iter()
        .any(|word| lower.contains(word))
}

/// GitHub stops a GraphQL query at 10 s; the rest is the way there and back.
const GRAPHQL_LIMIT: Duration = Duration::from_secs(20);

// `last`, not `first`: threads come oldest first, and the ones still open are
// mostly the newest, so the first 20 of a long review are all resolved.
const PULL_REQUEST_FIELDS: &str = "__typename number title prState: state isDraft url \
    createdAt updatedAt headRefName baseRefName reviewDecision mergeStateStatus \
    repository { nameWithOwner } \
    author { login } \
    closingIssuesReferences(first: 10) { nodes { number repository { nameWithOwner } } } \
    reviewThreads(last: 20) { totalCount nodes { isResolved isOutdated \
        comments(first: 1) { nodes { url path line bodyText author { login } } } } } \
    commits(last: 1) { nodes { commit { statusCheckRollup { state \
        contexts(first: 20) { nodes { __typename \
            ... on CheckRun { name conclusion status detailsUrl } \
            ... on StatusContext { context state targetUrl } } } } } } }";

fn thread_fields() -> String {
    format!(
        "__typename ... on PullRequest {{ {PULL_REQUEST_FIELDS} }} \
         ... on Issue {{ number title issueState: state url createdAt updatedAt author {{ login }} }}"
    )
}

const COMMIT_FIELDS: &str = "__typename \
    ... on Commit { oid messageHeadline url committedDate author { name user { login } } }";

/// Runs one GraphQL query and returns its `(data, top_level_errors)`.
async fn graphql(gh: &Path, query: &str) -> Result<(Value, Vec<String>), LookupError> {
    let output = try_run(
        gh,
        &["api", "graphql", "-f", &format!("query={query}")],
        None,
        None,
        GRAPHQL_LIMIT,
    )
    .await
    .map_err(run_failure)?;
    // `gh` exits non-zero when any node failed but still prints the partial
    // data, so the body decides.
    let mut body: Value = serde_json::from_str(&output.stdout).map_err(|_| {
        let said = if output.stderr.trim().is_empty() {
            &output.stdout
        } else {
            &output.stderr
        };

        not_json(
            &format!("gh api graphql failed: {}", first_line(said)),
            said,
        )
    })?;
    let errors: Vec<String> = body
        .get("errors")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|e| e.get("message").and_then(Value::as_str).map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    match body.get_mut("data").map(Value::take) {
        Some(data) if data.is_object() => Ok((data, errors)),
        _ => {
            let message = format!(
                "gh api graphql returned no data: {}",
                errors
                    .first()
                    .map_or_else(|| first_line(&body.to_string()).to_owned(), Clone::clone)
            );

            Err(if errors.iter().any(|e| transient_message(e)) {
                LookupError::Transient(message)
            } else {
                LookupError::Failed(message)
            })
        }
    }
}

/// Why a run of `gh` gave nothing back. A missing `gh` stays missing, so
/// no smaller request gets through; one that timed out may.
fn run_failure(err: RunError) -> LookupError {
    match err {
        RunError::Start(why) => LookupError::Failed(why),
        RunError::Timeout(why) | RunError::Io(why) => LookupError::Transient(why),
    }
}

/// Why a reply that is not JSON came: a gateway error page or a body cut
/// short, which a smaller request may get past, unless `gh` says it is
/// signed out.
fn not_json(message: &str, said: &str) -> LookupError {
    let lower = said.to_ascii_lowercase();
    let gave_out = transient_message(&lower)
        || ["http 5", "unexpected end", "eof"]
            .iter()
            .any(|word| lower.contains(word));
    let signed_out = [
        "gh auth login",
        "not logged in",
        "authentication",
        "http 401",
        "bad credentials",
    ]
    .iter()
    .any(|word| lower.contains(word));

    if signed_out && !gave_out {
        LookupError::Failed(message.to_owned())
    } else {
        LookupError::Transient(message.to_owned())
    }
}

/// Lists the user's open pull requests with the fields that tell whether
/// a held lookup is out of date, and nothing heavier: checks, review
/// state and mergeability made this query run into GitHub's time limit.
pub async fn discover(gh: &Path) -> Result<Discovery, LookupError> {
    const LIGHT: &str = "issueCount nodes { ... on PullRequest { number updatedAt \
                         repository { nameWithOwner } } }";
    let query = format!(
        "query {{ authored: search(query: \"is:pr is:open author:@me\", type: ISSUE, first: 30) \
         {{ {LIGHT} }} \
         reviewRequested: search(query: \"is:pr is:open review-requested:@me\", type: ISSUE, \
         first: 30) {{ {LIGHT} }} }}"
    );
    let (data, errors) = graphql(gh, &query).await?;

    if data["authored"].is_null()
        && data["reviewRequested"].is_null()
        && let Some(error) = errors.first()
    {
        let message = format!("gh api graphql error: {error}");
        return Err(if transient_message(error) {
            LookupError::Transient(message)
        } else {
            LookupError::Failed(message)
        });
    }

    Ok(Discovery {
        authored: parse_discovered(&data["authored"]),
        review_requested: parse_discovered(&data["reviewRequested"]),
    })
}

/// One object or branch to look up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Lookup {
    Object(ObjectKey),
    /// `(repository, branch)`: the branch's pull request.
    Branch(String, String),
}

enum RepoItem<'a> {
    Object(String, &'a ObjectKey),
    Branch(String, &'a str),
}

/// Looks up `lookups` in one GraphQL request. Keys that are not GitHub
/// objects are ignored. `Err` means the whole request failed and nothing
/// was learned.
pub async fn resolve_batch(gh: &Path, lookups: &[Lookup]) -> Result<BatchResult, LookupError> {
    let mut by_repo: BTreeMap<&str, Vec<RepoItem<'_>>> = BTreeMap::new();
    let mut branches = 0;

    for lookup in lookups {
        let (repo, item) = match lookup {
            Lookup::Object(key @ ObjectKey::GitHub { repo, number }) => {
                (repo, RepoItem::Object(format!("t{number}"), key))
            }
            Lookup::Object(key @ ObjectKey::Commit { repo, sha }) => {
                (repo, RepoItem::Object(format!("c{sha}"), key))
            }
            Lookup::Object(
                ObjectKey::Slack { .. } | ObjectKey::SlackPaste { .. } | ObjectKey::Link { .. },
            ) => continue,
            Lookup::Branch(repo, branch) => {
                branches += 1;
                (repo, RepoItem::Branch(format!("b{}", branches - 1), branch))
            }
        };
        by_repo.entry(repo.as_str()).or_default().push(item);
    }

    if by_repo.is_empty() {
        return Ok(BatchResult {
            objects: Vec::new(),
            branches: Vec::new(),
        });
    }

    let tf = thread_fields();
    let mut query = String::from("query {");
    for (index, (repo, items)) in by_repo.iter().enumerate() {
        let (owner, name) = repo.split_once('/').unwrap_or((repo, ""));
        // GraphQL string literals accept JSON escapes.
        query.push_str(&format!(
            " r{index}: repository(owner: {}, name: {}) {{",
            Value::from(owner),
            Value::from(name)
        ));
        for item in items {
            match item {
                RepoItem::Object(alias, ObjectKey::GitHub { number, .. }) => query.push_str(
                    &format!(" {alias}: issueOrPullRequest(number: {number}) {{ {tf} }}"),
                ),
                RepoItem::Object(alias, ObjectKey::Commit { sha, .. }) => query.push_str(&format!(
                    " {alias}: object(expression: {}) {{ {COMMIT_FIELDS} }}",
                    Value::from(sha.as_str())
                )),
                RepoItem::Object(
                    _,
                    ObjectKey::Slack { .. } | ObjectKey::SlackPaste { .. } | ObjectKey::Link { .. },
                ) => {}
                RepoItem::Branch(alias, branch) => query.push_str(&format!(
                    " {alias}: pullRequests(headRefName: {}, first: 5, \
                     orderBy: {{field: CREATED_AT, direction: DESC}}) {{ nodes {{ {PULL_REQUEST_FIELDS} }} }}",
                    Value::from(*branch)
                )),
            }
        }
        query.push_str(" }");
    }

    query.push_str(" }");

    let (data, errors) = graphql(gh, &query).await?;
    // If GitHub returned rate-limit / SAML / auth errors alongside all-null data,
    // fail the batch instead of caching transient errors as "not found" for 30m.
    let blocking_error = errors.iter().find(|e| {
        let lower = e.to_ascii_lowercase();
        transient_message(e) || lower.contains("saml") || lower.contains("sso")
    });

    if let Some(err) = blocking_error
        && data
            .as_object()
            .is_some_and(|obj| obj.values().all(Value::is_null))
    {
        let message = format!("gh api graphql error: {err}");
        return Err(if transient_message(err) {
            LookupError::Transient(message)
        } else {
            LookupError::Failed(message)
        });
    }

    let mut objects = Vec::new();
    let mut branch_out = Vec::new();
    for (index, (repo, items)) in by_repo.iter().enumerate() {
        let aliased = &data[format!("r{index}")];
        // Tolerate unaliased `{ repository: ... }` fixtures from stand-in scripts.
        let repository = if aliased.is_null() && by_repo.len() == 1 {
            &data["repository"]
        } else {
            aliased
        };
        for item in items {
            match item {
                RepoItem::Object(alias, key) => {
                    let resolution = if repository.is_null() {
                        Resolution::Unresolved {
                            reason: blocking_error
                                .cloned()
                                .unwrap_or_else(|| "repository not found or not accessible".into()),
                        }
                    } else {
                        match source(&repository[alias]) {
                            Some(src) => Resolution::Resolved(Arc::new(src)),
                            None => Resolution::Unresolved {
                                reason: "not found".into(),
                            },
                        }
                    };
                    objects.push(((*key).clone(), resolution));
                }
                RepoItem::Branch(alias, branch) => {
                    let conn = if !repository[alias].is_null() {
                        &repository[alias]
                    } else {
                        &repository["pullRequests"]
                    };
                    let nodes = conn["nodes"].as_array().map_or(&[][..], Vec::as_slice);
                    // Nodes arrive newest-first (CREATED_AT DESC); prefer open/draft
                    // over closed/merged, breaking ties toward the earlier (newest) node.
                    let chosen = nodes
                        .iter()
                        .enumerate()
                        .filter_map(|(idx, node)| {
                            let src = source(node)?;
                            let number = node["number"].as_u64()?;
                            Some((idx, number, src))
                        })
                        .max_by_key(|(idx, _, src)| {
                            (
                                matches!(src.state, Some(State::Open | State::Draft)),
                                std::cmp::Reverse(*idx),
                            )
                        })
                        .map(|(_, number, src)| (number, src));
                    let found = chosen.map(|(number, src)| {
                        (
                            ObjectKey::GitHub {
                                repo: (*repo).to_owned(),
                                number,
                            },
                            src,
                        )
                    });
                    branch_out.push((((*repo).to_owned(), (*branch).to_owned()), found));
                }
            }
        }
    }

    Ok(BatchResult {
        objects,
        branches: branch_out,
    })
}

fn parse_discovered(conn: &Value) -> Vec<DiscoveredPr> {
    let Some(nodes) = conn["nodes"].as_array() else {
        return Vec::new();
    };

    nodes
        .iter()
        .filter_map(|node| {
            let number = node["number"].as_u64()?;
            let repo = node["repository"]["nameWithOwner"]
                .as_str()?
                .to_ascii_lowercase();

            Some(DiscoveredPr {
                key: ObjectKey::GitHub { repo, number },
                updated_at: node["updatedAt"].as_str().map(str::to_owned),
            })
        })
        .collect()
}

fn source(node: &Value) -> Option<Source> {
    let text = |value: &Value| value.as_str().map(str::to_owned);
    let login = text(&node["author"]["login"]);
    match node["__typename"].as_str()? {
        "PullRequest" => {
            let state = match (node["prState"].as_str()?, node["isDraft"].as_bool()) {
                ("OPEN", Some(true)) => State::Draft,
                ("OPEN", _) => State::Open,
                ("MERGED", _) => State::Merged,
                _ => State::Closed,
            };
            let review_decision = match node["reviewDecision"].as_str() {
                Some("APPROVED") => Some(ReviewDecision::Approved),
                Some("CHANGES_REQUESTED") => Some(ReviewDecision::ChangesRequested),
                Some("REVIEW_REQUIRED") => Some(ReviewDecision::ReviewRequired),
                _ => None,
            };
            let merge_state = node["mergeStateStatus"]
                .as_str()
                .filter(|s| !s.is_empty() && *s != "UNKNOWN")
                .map(str::to_lowercase);
            let mut anchors = Vec::new();
            let ci_state = parse_ci(node, &mut anchors);
            let unresolved_threads = parse_review_threads(node, &mut anchors);
            let closing_issues = parse_closing_issues(node);
            Some(Source {
                kind: SourceKind::PullRequest,
                title: text(&node["title"])?,
                state: Some(state),
                url: text(&node["url"])?,
                author: login,
                created_at: text(&node["createdAt"]),
                updated_at: text(&node["updatedAt"]),
                head_branch: text(&node["headRefName"]),
                base_branch: text(&node["baseRefName"]),
                ci_state,
                review_decision,
                merge_state,
                unresolved_threads,
                anchors,
                closing_issues,
                record: node.clone(),
            })
        }
        "Issue" => {
            let state = match node["issueState"].as_str()? {
                "OPEN" => State::Open,
                _ => State::Closed,
            };
            Some(Source {
                kind: SourceKind::Issue,
                title: text(&node["title"])?,
                state: Some(state),
                url: text(&node["url"])?,
                author: login,
                created_at: text(&node["createdAt"]),
                updated_at: text(&node["updatedAt"]),
                head_branch: None,
                base_branch: None,
                ci_state: None,
                review_decision: None,
                merge_state: None,
                unresolved_threads: 0,
                anchors: Vec::new(),
                closing_issues: Vec::new(),
                record: node.clone(),
            })
        }
        "Commit" => Some(Source {
            kind: SourceKind::Commit,
            title: text(&node["messageHeadline"])?,
            state: None,
            url: text(&node["url"])?,
            author: text(&node["author"]["user"]["login"])
                .or_else(|| text(&node["author"]["name"])),
            created_at: text(&node["committedDate"]),
            updated_at: None,
            head_branch: None,
            base_branch: None,
            ci_state: None,
            review_decision: None,
            merge_state: None,
            unresolved_threads: 0,
            anchors: Vec::new(),
            closing_issues: Vec::new(),
            record: node.clone(),
        }),
        _ => None,
    }
}

fn parse_ci(node: &Value, anchors: &mut Vec<ObjectAnchor>) -> Option<CiState> {
    let rollup = &node["commits"]["nodes"][0]["commit"]["statusCheckRollup"];
    let state = match rollup["state"].as_str()? {
        "SUCCESS" => CiState::Success,
        "PENDING" | "EXPECTED" => CiState::Pending,
        "FAILURE" | "ERROR" => CiState::Failure,
        _ => return None,
    };
    if let Some(contexts) = rollup["contexts"]["nodes"].as_array() {
        for ctx in contexts {
            match ctx["__typename"].as_str() {
                Some("CheckRun") => {
                    let failed = matches!(
                        ctx["conclusion"].as_str(),
                        Some(
                            "FAILURE"
                                | "TIMED_OUT"
                                | "CANCELLED"
                                | "ACTION_REQUIRED"
                                | "STARTUP_FAILURE"
                        )
                    );
                    if failed
                        && let Some(url) = ctx["detailsUrl"].as_str().filter(|u| !u.is_empty())
                    {
                        let name = ctx["name"].as_str().unwrap_or("check");
                        anchors.push(ObjectAnchor {
                            kind: AnchorKind::CheckRun,
                            url: url.to_owned(),
                            label: Some(ellipsize(&format!("check failed: {name}"), 60)),
                            path: None,
                            line: None,
                        });
                    }
                }
                Some("StatusContext") => {
                    let failed = matches!(ctx["state"].as_str(), Some("FAILURE" | "ERROR"));
                    if failed && let Some(url) = ctx["targetUrl"].as_str().filter(|u| !u.is_empty())
                    {
                        let name = ctx["context"].as_str().unwrap_or("status");
                        anchors.push(ObjectAnchor {
                            kind: AnchorKind::CheckRun,
                            url: url.to_owned(),
                            label: Some(ellipsize(&format!("check failed: {name}"), 60)),
                            path: None,
                            line: None,
                        });
                    }
                }
                _ => {}
            }
        }
    }
    Some(state)
}

fn parse_closing_issues(node: &Value) -> Vec<(String, u64)> {
    let Some(nodes) = node["closingIssuesReferences"]["nodes"].as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in nodes {
        let Some(number) = item["number"].as_u64().filter(|n| *n > 0) else {
            continue;
        };
        let Some(repo) = item["repository"]["nameWithOwner"]
            .as_str()
            .filter(|r| !r.is_empty())
            .map(str::to_ascii_lowercase)
        else {
            continue;
        };
        if !out.contains(&(repo.clone(), number)) {
            out.push((repo, number));
        }
    }
    out
}

fn parse_review_threads(node: &Value, anchors: &mut Vec<ObjectAnchor>) -> u32 {
    let Some(threads) = node["reviewThreads"]["nodes"].as_array() else {
        return 0;
    };
    let mut unresolved = 0;
    for thread in threads {
        if thread["isResolved"].as_bool() == Some(true)
            || thread["isOutdated"].as_bool() == Some(true)
        {
            continue;
        }
        unresolved += 1;
        let comment = &thread["comments"]["nodes"][0];
        let Some(url) = comment["url"].as_str().filter(|u| !u.is_empty()) else {
            continue;
        };
        let author = comment["author"]["login"].as_str();
        let path = comment["path"].as_str().filter(|p| !p.is_empty());
        let line = comment["line"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| *n > 0);
        let snippet = comment["bodyText"]
            .as_str()
            .map(|b| b.lines().next().unwrap_or_default().trim())
            .filter(|b| !b.is_empty());
        let mut parts = Vec::new();
        if let Some(author) = author {
            parts.push(format!("@{author}"));
        }
        if let Some(path) = path {
            match line {
                Some(line) => parts.push(format!("{path}:{line}")),
                None => parts.push(path.to_owned()),
            }
        }
        if let Some(snippet) = snippet {
            parts.push(snippet.to_owned());
        }
        anchors.push(ObjectAnchor {
            kind: AnchorKind::ReviewComment,
            url: url.to_owned(),
            label: (!parts.is_empty()).then(|| ellipsize(&parts.join(" · "), 70)),
            path: path.map(str::to_owned),
            line,
        });
    }
    unresolved
}

fn first_line(text: &str) -> &str {
    let line = text.trim().lines().next().unwrap_or_default();
    match line.char_indices().nth(200) {
        Some((end, _)) => &line[..end],
        None => line,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn parses_pull_request_checks_reviews_and_unresolved_thread_anchors() {
        let pr = json!({
            "__typename": "PullRequest",
            "number": 412,
            "title": "Fix WAL lock recovery",
            "prState": "OPEN",
            "isDraft": false,
            "url": "https://github.com/acme/widgets/pull/412",
            "createdAt": "2026-12-04T01:00:00Z",
            "updatedAt": "2026-12-04T02:00:00Z",
            "headRefName": "feat/wal-lock",
            "baseRefName": "main",
            "reviewDecision": "CHANGES_REQUESTED",
            "mergeStateStatus": "DIRTY",
            "author": { "login": "jmq" },
            "reviewThreads": {
                "totalCount": 2,
                "nodes": [
                    {
                        "isResolved": false,
                        "isOutdated": false,
                        "comments": {
                            "nodes": [{
                                "url": "https://github.com/acme/widgets/pull/412#discussion_r501",
                                "path": "src/wal.rs",
                                "line": 88,
                                "bodyText": "Guard against double close here.\nMore detail.",
                                "author": { "login": "alice" }
                            }]
                        }
                    },
                    {
                        "isResolved": true,
                        "isOutdated": false,
                        "comments": { "nodes": [] }
                    }
                ]
            },
            "commits": {
                "nodes": [{
                    "commit": {
                        "statusCheckRollup": {
                            "state": "FAILURE",
                            "contexts": {
                                "nodes": [
                                    {
                                        "__typename": "CheckRun",
                                        "name": "cargo test",
                                        "conclusion": "FAILURE",
                                        "status": "COMPLETED",
                                        "detailsUrl": "https://github.com/acme/widgets/actions/runs/1/job/2"
                                    },
                                    {
                                        "__typename": "CheckRun",
                                        "name": "clippy",
                                        "conclusion": "SUCCESS",
                                        "status": "COMPLETED",
                                        "detailsUrl": "https://github.com/acme/widgets/actions/runs/1/job/3"
                                    }
                                ]
                            }
                        }
                    }
                }]
            }
        });
        let parsed = source(&pr).unwrap();
        assert_eq!(parsed.ci_state, Some(CiState::Failure));
        assert_eq!(
            parsed.review_decision,
            Some(ReviewDecision::ChangesRequested)
        );
        assert_eq!(parsed.merge_state.as_deref(), Some("dirty"));
        assert_eq!(parsed.head_branch.as_deref(), Some("feat/wal-lock"));
        assert_eq!(parsed.base_branch.as_deref(), Some("main"));
        assert_eq!(parsed.unresolved_threads, 1);
        assert_eq!(parsed.anchors.len(), 2);
        assert_eq!(parsed.anchors[0].kind, AnchorKind::CheckRun);
        assert_eq!(
            parsed.anchors[0].label.as_deref(),
            Some("check failed: cargo test")
        );
        assert_eq!(parsed.anchors[1].kind, AnchorKind::ReviewComment);
        assert_eq!(
            parsed.anchors[1].label.as_deref(),
            Some("@alice · src/wal.rs:88 · Guard against double close here.")
        );
    }

    #[tokio::test]
    async fn resolve_batch_prefers_open_then_newest_branch_pr_on_ties() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let gh = dir.path().join("gh");
        let pr_node = |number: u64, state: &str, is_draft: bool| {
            json!({
                "__typename": "PullRequest",
                "number": number,
                "title": format!("PR {number}"),
                "prState": state,
                "isDraft": is_draft,
                "url": format!("https://github.com/acme/widgets/pull/{number}"),
                "headRefName": "feat/reuse",
                "baseRefName": "main"
            })
        };
        let payload = json!({
            "data": {
                "r0": {
                    "b0": {
                        "nodes": [
                            pr_node(20, "MERGED", false),
                            pr_node(10, "MERGED", false)
                        ]
                    },
                    "b1": {
                        "nodes": [
                            pr_node(30, "OPEN", false),
                            pr_node(25, "OPEN", true)
                        ]
                    },
                    "b2": {
                        "nodes": [
                            pr_node(40, "CLOSED", false),
                            pr_node(35, "OPEN", true),
                            pr_node(32, "OPEN", false)
                        ]
                    }
                }
            }
        });
        let script = format!("#!/bin/sh\ncat <<'EOF'\n{payload}\nEOF\n");
        std::fs::write(&gh, script).unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();

        let branches = ["feat/all-merged", "feat/two-open", "feat/closed-then-open"]
            .map(|branch| Lookup::Branch("acme/widgets".into(), branch.into()));
        let result = resolve_batch(&gh, &branches).await.unwrap();
        let picked: Vec<(String, Option<u64>)> = result
            .branches
            .into_iter()
            .map(|((_, branch), found)| {
                let num = found.map(|(key, _)| match key {
                    ObjectKey::GitHub { number, .. } => number,
                    other => panic!("unexpected key: {other:?}"),
                });
                (branch, num)
            })
            .collect();
        assert_eq!(
            picked,
            vec![
                ("feat/all-merged".into(), Some(20)),
                ("feat/two-open".into(), Some(30)),
                ("feat/closed-then-open".into(), Some(35)),
            ]
        );
    }

    #[tokio::test]
    async fn only_github_giving_out_is_a_transient_failure() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let lookups = [Lookup::Object(ObjectKey::GitHub {
            repo: "acme/widgets".into(),
            number: 1,
        })];
        let failure = |stderr: &str| {
            let gh = dir.path().join("gh");
            std::fs::write(&gh, format!("#!/bin/sh\necho '{stderr}' >&2\nexit 1\n")).unwrap();
            std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
            gh
        };

        let missing = dir.path().join("no-gh");
        let err = resolve_batch(&missing, &lookups).await.unwrap_err();
        assert!(!err.is_transient(), "{err:?}");

        let signed_out = failure("To get started with GitHub CLI, please run:  gh auth login");
        let err = resolve_batch(&signed_out, &lookups).await.unwrap_err();
        assert!(!err.is_transient(), "{err:?}");

        let gateway = failure("HTTP 502: Bad Gateway (https://api.github.com/graphql)");
        let err = resolve_batch(&gateway, &lookups).await.unwrap_err();
        assert!(err.is_transient(), "{err:?}");

        // A `gh` that dies saying nothing left a body cut short.
        let silent = dir.path().join("silent-gh");
        std::fs::write(&silent, "#!/bin/sh\nexit 1\n").unwrap();
        std::fs::set_permissions(&silent, std::fs::Permissions::from_mode(0o755)).unwrap();
        let err = resolve_batch(&silent, &lookups).await.unwrap_err();
        assert!(err.is_transient(), "{err:?}");

        // A run that hit the time limit (20 s, too long to wait for here).
        let timed_out = run_failure(RunError::Timeout("gh did not finish within 20s".into()));
        assert!(timed_out.is_transient(), "{timed_out:?}");
    }
}

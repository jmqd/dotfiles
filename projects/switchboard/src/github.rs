//! Reads titles, states, checks and review threads of GitHub objects through
//! `gh api graphql`, batching direct object keys and branch pull-request
//! lookups into one GraphQL request.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::object::{AnchorKind, ObjectAnchor, ObjectKey, ellipsize};
use crate::run::run;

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
    /// The GraphQL node as returned.
    pub record: Value,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Resolution {
    Resolved(Box<Source>),
    Unresolved { reason: String },
}

pub type BranchLookup = ((String, String), Option<(ObjectKey, Source)>);

/// Combined outcome of one batched GraphQL request.
pub struct BatchResult {
    pub objects: Vec<(ObjectKey, Resolution)>,
    pub branches: Vec<BranchLookup>,
}

/// Items (objects + branch queries) per GraphQL request.
pub const BATCH: usize = 40;

// `last`, not `first`: threads come oldest first, and the ones still open are
// mostly the newest, so the first 20 of a long review are all resolved.
const PULL_REQUEST_FIELDS: &str = "__typename number title prState: state isDraft url \
    createdAt updatedAt headRefName baseRefName reviewDecision mergeStateStatus \
    author { login } \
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

/// Runs one GraphQL query and returns its `data`.
async fn graphql(gh: &Path, query: &str) -> Result<Value, String> {
    let output = run(
        gh,
        &["api", "graphql", "-f", &format!("query={query}")],
        None,
        None,
        Duration::from_secs(30),
    )
    .await?;
    // `gh` exits non-zero when any node failed but still prints the partial
    // data, so the body decides.
    let mut body: Value = serde_json::from_str(&output.stdout).map_err(|_| {
        format!(
            "gh api graphql failed: {}",
            first_line(if output.stderr.trim().is_empty() {
                &output.stdout
            } else {
                &output.stderr
            })
        )
    })?;
    match body.get_mut("data").map(Value::take) {
        Some(data) if data.is_object() => Ok(data),
        _ => Err(format!(
            "gh api graphql returned no data: {}",
            first_line(&body.to_string())
        )),
    }
}

enum RepoItem<'a> {
    Object(String, &'a ObjectKey),
    Branch(String, &'a str),
}

/// Looks up `keys` and `branches` (`(repo, branch)`) in one GraphQL request.
/// Keys that are not GitHub objects are ignored. `Err` means the whole request
/// failed and nothing was learned.
pub async fn resolve_batch(
    gh: &Path,
    keys: &[ObjectKey],
    branches: &[(String, String)],
) -> Result<BatchResult, String> {
    let mut by_repo: BTreeMap<&str, Vec<RepoItem<'_>>> = BTreeMap::new();
    for key in keys {
        match key {
            ObjectKey::GitHub { repo, number } => {
                by_repo
                    .entry(repo.as_str())
                    .or_default()
                    .push(RepoItem::Object(format!("t{number}"), key));
            }
            ObjectKey::Commit { repo, sha } => {
                by_repo
                    .entry(repo.as_str())
                    .or_default()
                    .push(RepoItem::Object(format!("c{sha}"), key));
            }
            ObjectKey::Slack { .. } | ObjectKey::SlackPaste { .. } | ObjectKey::Link { .. } => {}
        }
    }
    for (idx, (repo, branch)) in branches.iter().enumerate() {
        by_repo
            .entry(repo.as_str())
            .or_default()
            .push(RepoItem::Branch(format!("b{idx}"), branch.as_str()));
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
                    " {alias}: pullRequests(headRefName: {}, first: 1, \
                     orderBy: {{field: CREATED_AT, direction: DESC}}) {{ nodes {{ {PULL_REQUEST_FIELDS} }} }}",
                    Value::from(*branch)
                )),
            }
        }
        query.push_str(" }");
    }
    query.push_str(" }");

    let data = graphql(gh, &query).await?;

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
                            reason: "repository not found or not accessible".into(),
                        }
                    } else {
                        match source(&repository[alias]) {
                            Some(src) => Resolution::Resolved(Box::new(src)),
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
                    let node = &conn["nodes"][0];
                    let found = source(node).and_then(|src| {
                        let number = node["number"].as_u64()?;
                        Some((
                            ObjectKey::GitHub {
                                repo: (*repo).to_owned(),
                                number,
                            },
                            src,
                        ))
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
                        });
                    }
                }
                _ => {}
            }
        }
    }
    Some(state)
}

fn parse_review_threads(node: &Value, anchors: &mut Vec<ObjectAnchor>) -> u32 {
    let Some(threads) = node["reviewThreads"]["nodes"].as_array() else {
        return 0;
    };
    let mut unresolved = 0;
    for thread in threads {
        if thread["isResolved"].as_bool() == Some(true) {
            continue;
        }
        unresolved += 1;
        let comment = &thread["comments"]["nodes"][0];
        let Some(url) = comment["url"].as_str().filter(|u| !u.is_empty()) else {
            continue;
        };
        let author = comment["author"]["login"].as_str();
        let path = comment["path"].as_str();
        let line = comment["line"].as_u64();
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
}

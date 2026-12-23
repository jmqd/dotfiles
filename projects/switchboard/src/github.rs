//! Reads titles, states, checks and review threads of GitHub objects through
//! `gh api graphql`, batching direct object keys and branch pull-request
//! lookups into one GraphQL request.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::object::{AnchorKind, ObjectAnchor, ObjectKey, ellipsize};
use crate::run::run;
use crate::transcript::clip;

/// Maximum length of a pull request or issue body kept for summarization.
const PR_BODY_CHARS: usize = 1200;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RecordKind {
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
pub struct Record {
    pub kind: RecordKind,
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
    /// Clipped plain-text description from GitHub (`bodyText`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    /// The GraphQL node as returned.
    pub record: Value,
}

/// Every build copies the resolutions of the objects it shows; a record,
/// with the GraphQL node it came from, is shared rather than copied.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Resolution {
    Resolved(Arc<Record>),
    Unresolved { reason: String },
}

pub type BranchLookup = ((String, String), Option<(ObjectKey, Record)>);

/// Combined outcome of one batched GraphQL request.
pub struct BatchResult {
    pub objects: Vec<(ObjectKey, Resolution)>,
    pub branches: Vec<BranchLookup>,
    /// Open PRs discovered via `author:@me` when `discover_prs` is enabled and
    /// the search succeeded; `None` when not requested or the search errored.
    pub authored_prs: Option<Vec<(ObjectKey, Record)>>,
    /// Open PRs discovered via `review-requested:@me` when `discover_prs` is
    /// enabled and the search succeeded; `None` when not requested or errored.
    pub review_requested_prs: Option<Vec<(ObjectKey, Record)>>,
}

/// Items (objects + branch queries) per GraphQL request.
pub const BATCH: usize = 40;

// `last`, not `first`: threads come oldest first, and the ones still open are
// mostly the newest, so the first 20 of a long review are all resolved.
const PULL_REQUEST_FIELDS: &str = "__typename number title prState: state isDraft url \
    bodyText createdAt updatedAt headRefName baseRefName reviewDecision mergeStateStatus \
    repository { nameWithOwner } \
    author { login } \
    closingIssuesReferences(first: 10) { nodes { number repository { nameWithOwner } } } \
    reviewThreads(last: 20) { totalCount nodes { isResolved isOutdated \
        comments(first: 1) { nodes { url path line bodyText author { login } } } } } \
    commits(last: 1) { nodes { commit { statusCheckRollup { state \
        contexts(first: 100) { nodes { __typename \
            ... on CheckRun { name conclusion status detailsUrl } \
            ... on StatusContext { context state targetUrl } } } } } } }";

const THREAD_FIELDS: &str = "__typename ... on PullRequest { ...PrFields } \
    ... on Issue { number title bodyText issueState: state url createdAt updatedAt author { login } }";

const COMMIT_FIELDS: &str = "__typename \
    ... on Commit { oid messageHeadline url committedDate author { name user { login } } }";

struct GraphQlError {
    message: String,
    kind: Option<String>,
    path: Vec<String>,
}

impl GraphQlError {
    fn is_transient(&self) -> bool {
        if matches!(
            self.kind.as_deref(),
            Some("RATE_LIMITED" | "FORBIDDEN" | "SERVICE_UNAVAILABLE")
        ) {
            return true;
        }

        let lower = self.message.to_ascii_lowercase();

        lower.contains("rate limit")
            || lower.contains("saml")
            || lower.contains("sso")
            || lower.contains("abuse")
            || lower.contains("timeout")
    }

    fn is_not_found(&self) -> bool {
        self.kind.as_deref() == Some("NOT_FOUND")
    }
}

fn non_not_found_error<'a>(errors: &'a [GraphQlError], path: &[&str]) -> Option<&'a str> {
    errors.iter().find_map(|err| {
        if err.is_not_found() || err.path.is_empty() || err.path.len() > path.len() {
            return None;
        }

        err.path
            .iter()
            .zip(path)
            .all(|(actual, expected)| actual == expected)
            .then_some(err.message.as_str())
    })
}

/// Runs one GraphQL query and returns its `(data, errors)`.
async fn graphql(gh: &Path, query: &str) -> Result<(Value, Vec<GraphQlError>), String> {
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
    let errors: Vec<GraphQlError> = body
        .get("errors")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|e| {
                    let message = e.get("message").and_then(Value::as_str)?.to_owned();
                    let kind = e.get("type").and_then(Value::as_str).map(str::to_owned);
                    let path = e
                        .get("path")
                        .and_then(Value::as_array)
                        .map(|segs| {
                            segs.iter()
                                .filter_map(|seg| match seg {
                                    Value::String(s) => Some(s.clone()),
                                    Value::Number(n) => Some(n.to_string()),
                                    _ => None,
                                })
                                .collect()
                        })
                        .unwrap_or_default();

                    Some(GraphQlError {
                        message,
                        kind,
                        path,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    match body.get_mut("data").map(Value::take) {
        Some(data) if data.is_object() => Ok((data, errors)),
        _ => Err(format!(
            "gh api graphql returned no data: {}",
            errors.first().map_or_else(
                || first_line(&body.to_string()).to_owned(),
                |e| e.message.clone()
            )
        )),
    }
}

enum RepoItem<'a> {
    Object(String, &'a ObjectKey),
    Branch(String, &'a str),
}

/// Looks up `keys`, `branches` (`(repo, branch)`), and optionally open PRs
/// (`author:@me` + `review-requested:@me`) in one GraphQL request.
/// Keys that are not GitHub objects are ignored. `Err` means the whole request
/// failed and nothing was learned.
pub async fn resolve_batch(
    gh: &Path,
    keys: &[ObjectKey],
    branches: &[(String, String)],
    discover_prs: bool,
) -> Result<BatchResult, String> {
    let mut objects = Vec::new();
    let mut by_repo: BTreeMap<&str, Vec<RepoItem<'_>>> = BTreeMap::new();
    let mut needs_pr_fragment = discover_prs;

    for key in keys {
        match key {
            ObjectKey::GitHub { repo, number } => {
                if *number == 0 || *number > i32::MAX as u64 {
                    objects.push((
                        key.clone(),
                        Resolution::Unresolved {
                            reason: "invalid GitHub number".into(),
                        },
                    ));
                    continue;
                }

                needs_pr_fragment = true;
                by_repo
                    .entry(repo.as_str())
                    .or_default()
                    .push(RepoItem::Object(format!("t{number}"), key));
            }
            ObjectKey::Commit { repo, sha } => {
                if sha.is_empty() || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
                    objects.push((
                        key.clone(),
                        Resolution::Unresolved {
                            reason: "invalid commit sha".into(),
                        },
                    ));
                    continue;
                }

                by_repo
                    .entry(repo.as_str())
                    .or_default()
                    .push(RepoItem::Object(format!("c{sha}"), key));
            }
            ObjectKey::Slack { .. } | ObjectKey::SlackPaste { .. } | ObjectKey::Link { .. } => {}
        }
    }
    for (idx, (repo, branch)) in branches.iter().enumerate() {
        needs_pr_fragment = true;
        by_repo
            .entry(repo.as_str())
            .or_default()
            .push(RepoItem::Branch(format!("b{idx}"), branch.as_str()));
    }
    if by_repo.is_empty() && !discover_prs {
        return Ok(BatchResult {
            objects,
            branches: Vec::new(),
            authored_prs: None,
            review_requested_prs: None,
        });
    }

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
                    &format!(" {alias}: issueOrPullRequest(number: {number}) {{ {THREAD_FIELDS} }}"),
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
                     orderBy: {{field: CREATED_AT, direction: DESC}}) {{ nodes {{ ...PrFields }} }}",
                    Value::from(*branch)
                )),
            }
        }
        query.push_str(" }");
    }
    if discover_prs {
        query.push_str(
            " authored: search(query: \"is:pr is:open author:@me\", type: ISSUE, first: 30) \
             { nodes { ... on PullRequest { ...PrFields } } } \
             reviewRequested: search(query: \"is:pr is:open review-requested:@me\", type: ISSUE, first: 30) \
             { nodes { ... on PullRequest { ...PrFields } } }",
        );
    }
    query.push_str(" }");

    if needs_pr_fragment {
        query.push_str(&format!(
            " fragment PrFields on PullRequest {{ {PULL_REQUEST_FIELDS} }}"
        ));
    }

    let (data, errors) = graphql(gh, &query).await?;
    // If GitHub returned rate-limit / SAML / auth errors alongside all-null data,
    // fail the batch instead of caching transient errors as "not found" for 30m.
    let transient_error = errors
        .iter()
        .find(|e| e.is_transient())
        .map(|e| e.message.as_str());

    if let Some(err) = transient_error
        && data
            .as_object()
            .is_some_and(|obj| obj.values().all(Value::is_null))
    {
        return Err(format!("gh api graphql error: {err}"));
    }

    let mut branch_out = Vec::new();

    for (index, (repo, items)) in by_repo.iter().enumerate() {
        let repo_alias = format!("r{index}");
        let aliased = &data[&repo_alias];
        // Tolerate unaliased `{ repository: ... }` fixtures from stand-in scripts.
        let repository = if aliased.is_null() && by_repo.len() == 1 {
            &data["repository"]
        } else {
            aliased
        };
        let repo_transient = repository.is_null()
            && (transient_error.is_some()
                || non_not_found_error(&errors, &[repo_alias.as_str()]).is_some());

        if repo_transient {
            // Do not cache transient/permission repo failures as permanent
            // misses.
            continue;
        }

        for item in items {
            match item {
                RepoItem::Object(alias, key) => {
                    if repository.is_null() {
                        objects.push((
                            (*key).clone(),
                            Resolution::Unresolved {
                                reason: "repository not found or not accessible".into(),
                            },
                        ));
                    } else if let Some(rec) = parse_record(&repository[alias]) {
                        objects.push(((*key).clone(), Resolution::Resolved(Arc::new(rec))));
                    } else if non_not_found_error(&errors, &[repo_alias.as_str(), alias.as_str()])
                        .is_none()
                    {
                        objects.push((
                            (*key).clone(),
                            Resolution::Unresolved {
                                reason: "not found".into(),
                            },
                        ));
                    }
                }
                RepoItem::Branch(alias, branch) => {
                    if !repository.is_null()
                        && repository[alias].is_null()
                        && repository["pullRequests"].is_null()
                        && non_not_found_error(&errors, &[repo_alias.as_str(), alias.as_str()])
                            .is_some()
                    {
                        continue;
                    }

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
                            let rec = parse_record(node)?;
                            let number = node["number"].as_u64()?;
                            Some((idx, number, rec))
                        })
                        .max_by_key(|(idx, _, rec)| {
                            (
                                matches!(rec.state, Some(State::Open | State::Draft)),
                                std::cmp::Reverse(*idx),
                            )
                        })
                        .map(|(_, number, rec)| (number, rec));
                    let found = chosen.map(|(number, rec)| {
                        (
                            ObjectKey::GitHub {
                                repo: (*repo).to_owned(),
                                number,
                            },
                            rec,
                        )
                    });
                    branch_out.push((((*repo).to_owned(), (*branch).to_owned()), found));
                }
            }
        }
    }

    let authored_prs = (discover_prs && non_not_found_error(&errors, &["authored"]).is_none())
        .then(|| parse_search_prs(&data["authored"]))
        .flatten();
    let review_requested_prs = (discover_prs
        && non_not_found_error(&errors, &["reviewRequested"]).is_none())
    .then(|| parse_search_prs(&data["reviewRequested"]))
    .flatten();

    Ok(BatchResult {
        objects,
        branches: branch_out,
        authored_prs,
        review_requested_prs,
    })
}

fn parse_search_prs(conn: &Value) -> Option<Vec<(ObjectKey, Record)>> {
    let nodes = conn["nodes"].as_array()?;
    let mut out = Vec::new();
    for node in nodes {
        let Some(rec) = parse_record(node) else {
            continue;
        };
        let Some(number) = node["number"].as_u64() else {
            continue;
        };
        let repo = node["repository"]["nameWithOwner"]
            .as_str()
            .map(str::to_ascii_lowercase)
            .or_else(|| repo_from_github_url(&rec.url));

        let Some(repo) = repo else {
            continue;
        };

        out.push((ObjectKey::GitHub { repo, number }, rec));
    }

    Some(out)
}

fn repo_from_github_url(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("https://github.com/")
        .or_else(|| url.strip_prefix("http://github.com/"))?;
    let mut parts = rest.split('/');
    let owner = parts.next()?;
    let name = parts.next()?;
    if owner.is_empty() || name.is_empty() {
        return None;
    }
    Some(format!("{owner}/{name}").to_ascii_lowercase())
}

fn parse_record(node: &Value) -> Option<Record> {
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
            let url = text(&node["url"])?;
            let mut anchors = Vec::new();
            let ci_state = parse_ci(node, &url, &mut anchors);
            let unresolved_threads = parse_review_threads(node, &mut anchors);
            let closing_issues = parse_closing_issues(node);

            let body = node["bodyText"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| clip(s, PR_BODY_CHARS));

            Some(Record {
                kind: RecordKind::PullRequest,
                title: text(&node["title"])?,
                state: Some(state),
                url,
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
                body,
                record: node.clone(),
            })
        }
        "Issue" => {
            let state = match node["issueState"].as_str()? {
                "OPEN" => State::Open,
                _ => State::Closed,
            };
            let body = node["bodyText"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| clip(s, PR_BODY_CHARS));

            Some(Record {
                kind: RecordKind::Issue,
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
                body,
                record: node.clone(),
            })
        }
        "Commit" => Some(Record {
            kind: RecordKind::Commit,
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
            body: None,
            record: node.clone(),
        }),
        _ => None,
    }
}

fn parse_ci(node: &Value, pr_url: &str, anchors: &mut Vec<ObjectAnchor>) -> Option<CiState> {
    let rollup = &node["commits"]["nodes"][0]["commit"]["statusCheckRollup"];
    let state = match rollup["state"].as_str()? {
        "SUCCESS" => CiState::Success,
        "PENDING" | "EXPECTED" => CiState::Pending,
        "FAILURE" | "ERROR" => CiState::Failure,
        _ => return None,
    };
    let fallback_url = || (!pr_url.is_empty()).then(|| format!("{pr_url}/checks"));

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
                        && let Some(url) = ctx["detailsUrl"]
                            .as_str()
                            .filter(|u| !u.is_empty())
                            .map(str::to_owned)
                            .or_else(fallback_url)
                    {
                        let name = ctx["name"].as_str().unwrap_or("check");
                        anchors.push(ObjectAnchor {
                            kind: AnchorKind::CheckRun,
                            url,
                            label: Some(ellipsize(&format!("check failed: {name}"), 60)),
                            path: None,
                            line: None,
                        });
                    }
                }
                Some("StatusContext") => {
                    let failed = matches!(ctx["state"].as_str(), Some("FAILURE" | "ERROR"));

                    if failed
                        && let Some(url) = ctx["targetUrl"]
                            .as_str()
                            .filter(|u| !u.is_empty())
                            .map(str::to_owned)
                            .or_else(fallback_url)
                    {
                        let name = ctx["context"].as_str().unwrap_or("status");
                        anchors.push(ObjectAnchor {
                            kind: AnchorKind::CheckRun,
                            url,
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
            .and_then(|b| b.lines().map(str::trim).find(|line| !line.is_empty()));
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
        let parsed = parse_record(&pr).unwrap();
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

        let branches = vec![
            ("acme/widgets".into(), "feat/all-merged".into()),
            ("acme/widgets".into(), "feat/two-open".into()),
            ("acme/widgets".into(), "feat/closed-then-open".into()),
        ];
        let result = resolve_batch(&gh, &[], &branches, false).await.unwrap();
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
    async fn resolve_batch_filters_invalid_keys_skips_transient_path_errors_and_uses_checks_fallback()
     {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let gh = dir.path().join("gh");
        let payload = json!({
            "data": {
                "r0": {
                    "t42": {
                        "__typename": "PullRequest",
                        "number": 42,
                        "title": "Add checks fallback",
                        "prState": "OPEN",
                        "isDraft": false,
                        "url": "https://github.com/acme/widgets/pull/42",
                        "reviewThreads": {
                            "nodes": [{
                                "isResolved": false,
                                "isOutdated": false,
                                "comments": {
                                    "nodes": [{
                                        "url": "https://github.com/acme/widgets/pull/42#discussion_r1",
                                        "path": "src/a.rs",
                                        "line": 9,
                                        "bodyText": "\n\nFirst real line\nSecond line",
                                        "author": { "login": "bob" }
                                    }]
                                }
                            }]
                        },
                        "commits": {
                            "nodes": [{
                                "commit": {
                                    "statusCheckRollup": {
                                        "state": "FAILURE",
                                        "contexts": {
                                            "nodes": [{
                                                "__typename": "CheckRun",
                                                "name": "ci",
                                                "conclusion": "FAILURE",
                                                "status": "COMPLETED",
                                                "detailsUrl": null
                                            }]
                                        }
                                    }
                                }
                            }]
                        }
                    },
                    "t99": null
                },
                "authored": null
            },
            "errors": [
                {
                    "type": "FORBIDDEN",
                    "path": ["r0", "t99"],
                    "message": "Resource protected by SAML enforcement"
                }
            ]
        });
        let script = format!("#!/bin/sh\ncat <<'EOF'\n{payload}\nEOF\n");
        std::fs::write(&gh, script).unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();

        let keys = vec![
            ObjectKey::GitHub {
                repo: "acme/widgets".into(),
                number: 0,
            },
            ObjectKey::Commit {
                repo: "acme/widgets".into(),
                sha: "not-hex!".into(),
            },
            ObjectKey::GitHub {
                repo: "acme/widgets".into(),
                number: 42,
            },
            ObjectKey::GitHub {
                repo: "acme/widgets".into(),
                number: 99,
            },
        ];
        let result = resolve_batch(&gh, &keys, &[], true).await.unwrap();
        // t99 had a FORBIDDEN path error and must be omitted rather than cached
        // as not found.
        assert!(
            !result
                .objects
                .iter()
                .any(|(k, _)| matches!(k, ObjectKey::GitHub { number: 99, .. }))
        );
        assert!(result.authored_prs.is_none());
        let resolved_42 = result
            .objects
            .iter()
            .find_map(|(k, r)| match (k, r) {
                (ObjectKey::GitHub { number: 42, .. }, Resolution::Resolved(src)) => Some(src),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            resolved_42.anchors[0].url,
            "https://github.com/acme/widgets/pull/42/checks"
        );
        assert_eq!(
            resolved_42.anchors[1].label.as_deref(),
            Some("@bob · src/a.rs:9 · First real line")
        );
    }
}

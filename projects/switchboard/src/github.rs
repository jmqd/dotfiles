//! Reads titles and states of GitHub objects through `gh api graphql`.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::object::ObjectKey;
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
    /// The GraphQL node as returned.
    pub record: Value,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Resolution {
    Resolved(Source),
    Unresolved { reason: String },
}

/// Objects per GraphQL request.
pub const BATCH: usize = 40;

const THREAD_FIELDS: &str = "__typename \
    ... on PullRequest { number title prState: state isDraft url createdAt updatedAt author { login } } \
    ... on Issue { number title issueState: state url createdAt updatedAt author { login } }";
const COMMIT_FIELDS: &str = "__typename \
    ... on Commit { oid messageHeadline url committedDate author { name user { login } } }";

const PULL_REQUEST_FIELDS: &str =
    "__typename number title prState: state isDraft url createdAt updatedAt author { login }";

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

/// The newest pull request whose head branch is `branch`, when there is one.
pub async fn branch_pull_request(
    gh: &Path,
    repo: &str,
    branch: &str,
) -> Result<Option<(ObjectKey, Source)>, String> {
    let (owner, name) = repo.split_once('/').unwrap_or((repo, ""));
    // GraphQL string literals accept JSON escapes.
    let query = format!(
        "query {{ repository(owner: {}, name: {}) {{ pullRequests(headRefName: {}, first: 1, \
         orderBy: {{field: CREATED_AT, direction: DESC}}) {{ nodes {{ {PULL_REQUEST_FIELDS} }} }} }} }}",
        Value::from(owner),
        Value::from(name),
        Value::from(branch)
    );
    let data = graphql(gh, &query).await?;
    let node = &data["repository"]["pullRequests"]["nodes"][0];
    Ok(source(node).and_then(|source| {
        let number = node["number"].as_u64()?;
        Some((
            ObjectKey::GitHub {
                repo: repo.to_owned(),
                number,
            },
            source,
        ))
    }))
}

/// Looks up `keys` in one request. Keys that are not GitHub objects are
/// ignored. `Err` means the whole request failed and nothing was learned.
pub async fn resolve(
    gh: &Path,
    keys: &[ObjectKey],
) -> Result<Vec<(ObjectKey, Resolution)>, String> {
    let mut by_repo: BTreeMap<&str, Vec<(String, &ObjectKey)>> = BTreeMap::new();
    for key in keys {
        match key {
            ObjectKey::GitHub { repo, number } => {
                by_repo
                    .entry(repo)
                    .or_default()
                    .push((format!("t{number}"), key));
            }
            ObjectKey::Commit { repo, sha } => {
                by_repo
                    .entry(repo)
                    .or_default()
                    .push((format!("c{sha}"), key));
            }
            ObjectKey::Slack { .. } | ObjectKey::SlackPaste { .. } => {}
        }
    }
    if by_repo.is_empty() {
        return Ok(Vec::new());
    }

    let mut query = String::from("query {");
    for (index, (repo, fields)) in by_repo.iter().enumerate() {
        let (owner, name) = repo.split_once('/').unwrap_or((repo, ""));
        // GraphQL string literals accept JSON escapes.
        query.push_str(&format!(
            " r{index}: repository(owner: {}, name: {}) {{",
            Value::from(owner),
            Value::from(name)
        ));
        for (alias, key) in fields {
            match key {
                ObjectKey::GitHub { number, .. } => query.push_str(&format!(
                    " {alias}: issueOrPullRequest(number: {number}) {{ {THREAD_FIELDS} }}"
                )),
                ObjectKey::Commit { sha, .. } => query.push_str(&format!(
                    " {alias}: object(expression: {}) {{ {COMMIT_FIELDS} }}",
                    Value::from(sha.as_str())
                )),
                ObjectKey::Slack { .. } | ObjectKey::SlackPaste { .. } => {}
            }
        }
        query.push_str(" }");
    }
    query.push_str(" }");

    let data = graphql(gh, &query).await?;

    let mut resolved = Vec::new();
    for (index, (_, fields)) in by_repo.iter().enumerate() {
        let repository = &data[format!("r{index}")];
        for (alias, key) in fields {
            let resolution = if repository.is_null() {
                Resolution::Unresolved {
                    reason: "repository not found or not accessible".into(),
                }
            } else {
                match source(&repository[alias]) {
                    Some(source) => Resolution::Resolved(source),
                    None => Resolution::Unresolved {
                        reason: "not found".into(),
                    },
                }
            };
            resolved.push(((*key).clone(), resolution));
        }
    }
    Ok(resolved)
}

fn source(node: &Value) -> Option<Source> {
    let text = |value: &Value| value.as_str().map(str::to_owned);
    let login = text(&node["author"]["login"]);
    let (kind, title, state, author, created_at) = match node["__typename"].as_str()? {
        "PullRequest" => {
            let state = match (node["prState"].as_str()?, node["isDraft"].as_bool()) {
                ("OPEN", Some(true)) => State::Draft,
                ("OPEN", _) => State::Open,
                ("MERGED", _) => State::Merged,
                _ => State::Closed,
            };
            (
                SourceKind::PullRequest,
                text(&node["title"])?,
                Some(state),
                login,
                text(&node["createdAt"]),
            )
        }
        "Issue" => {
            let state = match node["issueState"].as_str()? {
                "OPEN" => State::Open,
                _ => State::Closed,
            };
            (
                SourceKind::Issue,
                text(&node["title"])?,
                Some(state),
                login,
                text(&node["createdAt"]),
            )
        }
        "Commit" => (
            SourceKind::Commit,
            text(&node["messageHeadline"])?,
            None,
            text(&node["author"]["user"]["login"]).or_else(|| text(&node["author"]["name"])),
            text(&node["committedDate"]),
        ),
        _ => return None,
    };
    Some(Source {
        kind,
        title,
        state,
        url: text(&node["url"])?,
        author,
        created_at,
        updated_at: text(&node["updatedAt"]),
        record: node.clone(),
    })
}

fn first_line(text: &str) -> &str {
    let line = text.trim().lines().next().unwrap_or_default();
    match line.char_indices().nth(200) {
        Some((end, _)) => &line[..end],
        None => line,
    }
}

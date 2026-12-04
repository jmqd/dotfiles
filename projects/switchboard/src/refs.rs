//! Finds object references in transcript text and reads intent from `gh`
//! commands.

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::object::ObjectKey;

/// A reference found in text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub key: ObjectKey,
    /// The matched text, used later to locate the excerpt.
    pub needle: String,
    /// URL of a comment, review or reply inside the object.
    pub anchor: Option<String>,
}

static GITHUB_THREAD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"https://github\.com/([A-Za-z0-9_.-]+)/([A-Za-z0-9_.-]+)/(?:pull|issues)/([0-9]+)((?:/[A-Za-z0-9_./-]*)?#(?:issuecomment-|discussion_r|pullrequestreview-)[0-9]+)?",
    )
    .expect("static pattern")
});

static GITHUB_COMMIT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"https://github\.com/([A-Za-z0-9_.-]+)/([A-Za-z0-9_.-]+)/commit/([0-9a-fA-F]{7,40})\b",
    )
    .expect("static pattern")
});

static SLACK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"https://([a-z0-9-]+)\.slack\.com/archives/([A-Z0-9]+)/p([0-9]{16})(\?[^\s"'<>)\]\\]*)?"#,
    )
    .expect("static pattern")
});

static CLOCK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:[01]?[0-9]|2[0-3]):[0-5][0-9](?:\s?[AaPp][Mm])?").expect("static pattern")
});

static THREAD_TS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"thread_ts=([0-9]+\.[0-9]+)").expect("static pattern"));

static API_ENDPOINT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^/?repos/([A-Za-z0-9_.-]+)/([A-Za-z0-9_.-]+)/(?:pulls|issues)/([0-9]+)(?:/.*)?$")
        .expect("static pattern")
});

static INTERNAL_URI: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:pr|issue)://(?:([A-Za-z0-9_.-]+)/([A-Za-z0-9_.-]+)/)?([0-9]+)(?:/.*)?$")
        .expect("static pattern")
});

static GIT_REMOTE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"github\.com[:/]([A-Za-z0-9_.-]+)/([A-Za-z0-9_.-]+?)(?:\.git)?/?$")
        .expect("static pattern")
});

static REPO_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9_.-]+/[a-z0-9_.-]+$").expect("static pattern"));

fn github(owner: &str, name: &str, number: &str) -> Option<ObjectKey> {
    Some(ObjectKey::GitHub {
        repo: format!("{owner}/{name}").to_lowercase(),
        number: number.parse().ok()?,
    })
}

/// Every reference in `text`, in order of appearance.
pub fn find(text: &str) -> Vec<Found> {
    let mut found: Vec<(usize, Found)> = Vec::new();
    if text.contains("github.com/") {
        for m in GITHUB_THREAD.captures_iter(text) {
            let Some(key) = github(&m[1], &m[2], &m[3]) else {
                continue;
            };
            let whole = m.get(0).expect("group 0 always matches");
            found.push((
                whole.start(),
                Found {
                    key,
                    needle: whole.as_str().to_owned(),
                    anchor: m.get(4).map(|_| whole.as_str().to_owned()),
                },
            ));
        }
        for m in GITHUB_COMMIT.captures_iter(text) {
            let whole = m.get(0).expect("group 0 always matches");
            found.push((
                whole.start(),
                Found {
                    key: ObjectKey::Commit {
                        repo: format!("{}/{}", &m[1], &m[2]).to_lowercase(),
                        sha: m[3].to_lowercase(),
                    },
                    needle: whole.as_str().to_owned(),
                    anchor: None,
                },
            ));
        }
    }
    if text.contains(".slack.com/archives/") {
        for m in SLACK.captures_iter(text) {
            let whole = m.get(0).expect("group 0 always matches");
            let message_ts = format!("{}.{}", &m[3][..10], &m[3][10..]);
            let thread_ts = m
                .get(4)
                .and_then(|query| THREAD_TS.captures(query.as_str()))
                .map(|c| c[1].to_owned());
            let is_reply = thread_ts.as_ref().is_some_and(|ts| *ts != message_ts);
            found.push((
                whole.start(),
                Found {
                    key: ObjectKey::Slack {
                        workspace: m[1].to_owned(),
                        channel: m[2].to_owned(),
                        ts: thread_ts.unwrap_or(message_ts),
                    },
                    needle: whole.as_str().to_owned(),
                    anchor: is_reply.then(|| whole.as_str().to_owned()),
                },
            ));
        }
    }
    found.sort_by_key(|(start, _)| *start);
    found.into_iter().map(|(_, f)| f).collect()
}

/// Lines that carry a time of day, as a copied chat thread does. A time that
/// is part of a longer run of digits and colons (`12:30:05`, `main.rs:12:30`)
/// does not count.
pub fn clock_lines(text: &str) -> usize {
    let joined = |c: Option<char>| c.is_some_and(|c| c == ':' || c.is_ascii_alphanumeric());
    text.lines()
        .filter(|line| {
            CLOCK.find_iter(line).any(|m| {
                !joined(line[..m.start()].chars().next_back())
                    && !joined(line[m.end()..].chars().next())
            })
        })
        .count()
}

/// `owner/name` of a GitHub remote URL, lowercased.
pub fn repo_of_remote(url: &str) -> Option<String> {
    let m = GIT_REMOTE.captures(url.trim())?;
    Some(format!("{}/{}", &m[1], &m[2]).to_lowercase())
}

/// The object named by a `pr://` or `issue://` path.
pub fn internal_uri(path: &str, default_repo: Option<&str>) -> Option<ObjectKey> {
    let m = INTERNAL_URI.captures(path)?;
    let number = m[3].parse().ok()?;
    let repo = match (m.get(1), m.get(2)) {
        (Some(owner), Some(name)) => format!("{}/{}", owner.as_str(), name.as_str()).to_lowercase(),
        _ => default_repo?.to_owned(),
    };
    Some(ObjectKey::GitHub { repo, number })
}

/// What a `gh` command does to its target.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Intent {
    Create,
    Act,
    View,
}

/// One `gh` invocation inside a shell command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GhCall {
    pub intent: Intent,
    /// The object named on the command line. Absent when the command works on
    /// the current branch or creates the object; the result then names it.
    pub target: Option<ObjectKey>,
    /// The command text, used later to locate the excerpt.
    pub needle: String,
}

fn intent_of(noun: &str, verb: &str) -> Option<Intent> {
    match (noun, verb) {
        (_, "create") => Some(Intent::Create),
        (_, "view" | "status") | ("pr", "diff" | "checks" | "checkout") => Some(Intent::View),
        (_, "close" | "comment" | "edit" | "reopen" | "lock" | "unlock")
        | ("pr", "merge" | "review" | "ready" | "update-branch")
        | ("issue", "delete" | "pin" | "unpin" | "transfer" | "develop") => Some(Intent::Act),
        _ => None,
    }
}

/// Splits a shell command into words, with `;` standing for every command
/// separator. Quotes group words; expansions are left as written.
fn shell_words(command: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut chars = command.chars().peekable();
    let flush = |word: &mut String, in_word: &mut bool, words: &mut Vec<String>| {
        if *in_word {
            words.push(std::mem::take(word));
            *in_word = false;
        }
    };
    while let Some(c) = chars.next() {
        match c {
            '\'' | '"' => {
                in_word = true;
                for inner in chars.by_ref() {
                    if inner == c {
                        break;
                    }
                    word.push(inner);
                }
            }
            '\\' => {
                if let Some(next) = chars.next()
                    && next != '\n'
                {
                    in_word = true;
                    word.push(next);
                }
            }
            ';' | '\n' | '|' | '&' | '(' | ')' => {
                flush(&mut word, &mut in_word, &mut words);
                if words.last().is_some_and(|last| last != ";") {
                    words.push(";".to_owned());
                }
            }
            c if c.is_whitespace() => flush(&mut word, &mut in_word, &mut words),
            c => {
                in_word = true;
                word.push(c);
            }
        }
    }
    flush(&mut word, &mut in_word, &mut words);
    words
}

/// The `gh` invocations in a shell command that carry intent toward one
/// pull request or issue.
pub fn gh_calls(command: &str, default_repo: Option<&str>) -> Vec<GhCall> {
    if !command.contains("gh ") {
        return Vec::new();
    }
    let words = shell_words(command);
    let mut calls = Vec::new();
    for segment in words.split(|w| w == ";") {
        let Some(at) = segment.iter().position(|w| w == "gh") else {
            continue;
        };
        let args = &segment[at + 1..];
        let call = match args.first().map(String::as_str) {
            Some(noun @ ("pr" | "issue")) => gh_thread_call(noun, &args[1..], default_repo),
            Some("api") => gh_api_call(&args[1..]),
            _ => None,
        };
        if let Some((intent, target)) = call {
            calls.push(GhCall {
                intent,
                target,
                needle: segment[at..]
                    .iter()
                    .take(4)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(" "),
            });
        }
    }
    calls
}

fn gh_thread_call(
    noun: &str,
    args: &[String],
    default_repo: Option<&str>,
) -> Option<(Intent, Option<ObjectKey>)> {
    let intent = intent_of(noun, args.first()?)?;
    let rest = &args[1..];
    // The value is free text from a command line; keep only `owner/name`.
    let repo_flag = rest
        .windows(2)
        .find(|pair| pair[0] == "-R" || pair[0] == "--repo")
        .map(|pair| pair[1].to_lowercase())
        .or_else(|| {
            rest.iter()
                .find_map(|w| w.strip_prefix("--repo=").map(str::to_lowercase))
        })
        .filter(|repo| REPO_NAME.is_match(repo));
    // The first bare number that is not a flag's value, as in `--limit 5`.
    let number = rest.iter().enumerate().find_map(|(index, word)| {
        let is_flag_value = index > 0 && rest[index - 1].starts_with('-');
        (!word.is_empty() && !is_flag_value && word.bytes().all(|b| b.is_ascii_digit()))
            .then(|| word.parse::<u64>().ok())
            .flatten()
    });
    let target = match number {
        Some(number) => repo_flag
            .as_deref()
            .or(default_repo)
            .map(|repo| ObjectKey::GitHub {
                repo: repo.to_owned(),
                number,
            }),
        None => rest
            .iter()
            .find_map(|w| find(w).into_iter().next())
            .map(|found| found.key)
            .filter(|key| matches!(key, ObjectKey::GitHub { .. })),
    };
    // A created object is named by the result, never by an argument.
    Some((
        intent,
        if intent == Intent::Create {
            None
        } else {
            target
        },
    ))
}

fn gh_api_call(args: &[String]) -> Option<(Intent, Option<ObjectKey>)> {
    let target = args.iter().find_map(|w| {
        let m = API_ENDPOINT.captures(w)?;
        github(&m[1], &m[2], &m[3])
    })?;
    let method = args
        .windows(2)
        .find(|pair| pair[0] == "-X" || pair[0] == "--method")
        .map(|pair| pair[1].to_uppercase())
        .or_else(|| {
            args.iter()
                .find_map(|w| w.strip_prefix("--method=").map(str::to_uppercase))
        });
    // `gh api` switches to POST when any field or body is given.
    let sends_body = args.iter().any(|w| {
        matches!(
            w.as_str(),
            "-f" | "-F" | "--field" | "--raw-field" | "--input"
        ) || w.starts_with("--field=")
            || w.starts_with("--raw-field=")
            || w.starts_with("--input=")
    });
    let reads = match method.as_deref() {
        Some(method) => method == "GET",
        None => !sends_body,
    };
    Some((if reads { Intent::View } else { Intent::Act }, Some(target)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gh(repo: &str, number: u64) -> ObjectKey {
        ObjectKey::GitHub {
            repo: repo.into(),
            number,
        }
    }

    #[test]
    fn finds_threads_comments_commits_and_slack_links_in_order() {
        let text = "see https://github.com/Acme/Widgets/pull/12#discussion_r99 and \
                    https://github.com/acme/widgets/issues/7, commit \
                    https://github.com/acme/widgets/commit/ABCDEF1234 then \
                    https://acme.slack.com/archives/C01/p1700000000123456?thread_ts=1699999999.000100&cid=C01).";
        let found = find(text);
        assert_eq!(found.len(), 4);
        assert_eq!(found[0].key, gh("acme/widgets", 12));
        assert_eq!(
            found[0].anchor.as_deref(),
            Some("https://github.com/Acme/Widgets/pull/12#discussion_r99")
        );
        assert_eq!(found[1].key, gh("acme/widgets", 7));
        assert_eq!(found[1].anchor, None);
        assert_eq!(
            found[2].key,
            ObjectKey::Commit {
                repo: "acme/widgets".into(),
                sha: "abcdef1234".into()
            }
        );
        assert_eq!(
            found[3].key,
            ObjectKey::Slack {
                workspace: "acme".into(),
                channel: "C01".into(),
                ts: "1699999999.000100".into()
            }
        );
        assert!(
            found[3]
                .anchor
                .as_deref()
                .is_some_and(|a| a.ends_with("cid=C01"))
        );
    }

    #[test]
    fn slack_link_to_a_thread_root_is_not_an_anchor() {
        let found = find("https://acme.slack.com/archives/C01/p1700000000123456");
        assert_eq!(
            found[0].key,
            ObjectKey::Slack {
                workspace: "acme".into(),
                channel: "C01".into(),
                ts: "1700000000.123456".into()
            }
        );
        assert_eq!(found[0].anchor, None);
    }

    #[test]
    fn gh_commands_carry_intent_and_target() {
        let calls = gh_calls(
            "cd repo && gh pr create --title 'Fix it' --body \"see #3; done\" | cat\n\
             gh pr view 12 --json url; gh pr merge -R Other/Repo 9 --squash\n\
             gh pr list --limit 5; gh pr view; gh issue comment https://github.com/a/b/issues/4 -b hi",
            Some("acme/widgets"),
        );
        let got: Vec<_> = calls.iter().map(|c| (c.intent, c.target.clone())).collect();
        assert_eq!(
            got,
            vec![
                (Intent::Create, None),
                (Intent::View, Some(gh("acme/widgets", 12))),
                (Intent::Act, Some(gh("other/repo", 9))),
                (Intent::View, None),
                (Intent::Act, Some(gh("a/b", 4))),
            ]
        );
    }

    #[test]
    fn gh_api_reads_view_and_writes_act() {
        let read = gh_calls("gh api repos/a/b/pulls/3/comments", None);
        assert_eq!(read[0].intent, Intent::View);
        let write = gh_calls("gh api repos/a/b/issues/3/comments -f body=hi", None);
        assert_eq!(
            (write[0].intent, write[0].target.clone()),
            (Intent::Act, Some(gh("a/b", 3)))
        );
        let explicit = gh_calls("gh api -X GET repos/a/b/issues/3 -f per_page=1", None);
        assert_eq!(explicit[0].intent, Intent::View);
    }

    #[test]
    fn number_without_a_known_repository_has_no_target() {
        let calls = gh_calls("gh pr view 12", None);
        assert_eq!(calls[0].target, None);
    }

    #[test]
    fn internal_uris_and_remotes_resolve_to_repositories() {
        assert_eq!(
            internal_uri("pr://12/diff", Some("a/b")),
            Some(gh("a/b", 12))
        );
        assert_eq!(internal_uri("issue://X/Y/3", None), Some(gh("x/y", 3)));
        assert_eq!(internal_uri("pr://12", None), None);
        assert_eq!(
            repo_of_remote("git@github.com:Acme/Widgets.git\n").as_deref(),
            Some("acme/widgets")
        );
        assert_eq!(
            repo_of_remote("https://github.com/acme/widgets").as_deref(),
            Some("acme/widgets")
        );
        assert_eq!(repo_of_remote("git@gitlab.com:a/b.git"), None);
    }
}

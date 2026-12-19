//! Finds object references in transcript text and reads intent from `gh`
//! commands.

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::object::{AnchorKind, KindHint, ObjectAnchor, ObjectKey, utc_day_minute};

/// A reference found in text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub key: ObjectKey,
    /// Whether the link explicitly named a pull request or an issue.
    pub hint: Option<KindHint>,
    /// The matched text, used later to locate the excerpt.
    pub needle: String,
    /// Deep link to a comment, review or reply inside the object.
    pub anchor: Option<ObjectAnchor>,
}

static GITHUB_THREAD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"https://github\.com/([A-Za-z0-9_.-]+)/([A-Za-z0-9_.-]+)/(pull|issues)/([0-9]+)((?:/[A-Za-z0-9_./-]*)?#(issuecomment-|discussion_r|pullrequestreview-)([0-9]+))?",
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
        r#"https://([a-z0-9-]+)\.slack\.com/archives/([A-Z0-9]+)/p([0-9]{16})(\?[^\s"'<>)\]\\`]*)?"#,
    )
    .expect("static pattern")
});

static CLOCK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:[01]?[0-9]|2[0-3]):[0-5][0-9](?:\s?[AaPp][Mm])?").expect("static pattern")
});

static THREAD_TS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|[?&])thread_ts=([0-9]+\.[0-9]+)").expect("static pattern"));

static API_ENDPOINT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:https://api\.github\.com)?/?repos/([A-Za-z0-9_.-]+)/([A-Za-z0-9_.-]+)/(pulls|issues)/([0-9]+)(?:[/?].*)?$",
    )
    .expect("static pattern")
});

static INTERNAL_URI: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(pr|issue)://(?:([A-Za-z0-9_.-]+)/([A-Za-z0-9_.-]+)/)?([0-9]+)(?:/.*)?$")
        .expect("static pattern")
});

static GIT_REMOTE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"github\.com[:/]([A-Za-z0-9_.-]+)/([A-Za-z0-9_.-]+?)(?:\.git)?/?$")
        .expect("static pattern")
});

static REPO_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9_.-]+/[a-z0-9_.-]+$").expect("static pattern"));

/// GitHub numbers are positive 32-bit GraphQL `Int!` values; 0 comes from
/// placeholders such as `pr://0` and values above `i32::MAX` are invalid.
fn thread_number(text: &str) -> Option<u64> {
    text.parse()
        .ok()
        .filter(|number| *number > 0 && *number <= i32::MAX as u64)
}

fn github(owner: &str, name: &str, number: &str) -> Option<ObjectKey> {
    Some(ObjectKey::GitHub {
        repo: format!("{owner}/{name}").to_lowercase(),
        number: thread_number(number)?,
    })
}

/// Every reference in `text`, in order of appearance.
pub fn find(text: &str) -> Vec<Found> {
    let mut found: Vec<(usize, Found)> = Vec::new();
    if text.contains("github.com/") {
        for m in GITHUB_THREAD.captures_iter(text) {
            let Some(key) = github(&m[1], &m[2], &m[4]) else {
                continue;
            };
            let hint = Some(if &m[3] == "pull" {
                KindHint::PullRequest
            } else {
                KindHint::Issue
            });
            let whole = m.get(0).expect("group 0 always matches");
            let anchor = m.get(5).map(|_| {
                let id = m.get(7).map_or("", |g| g.as_str());
                let (kind, word) = match m.get(6).map(|g| g.as_str()) {
                    Some("discussion_r") => (AnchorKind::ReviewComment, "review comment"),
                    Some("pullrequestreview-") => (AnchorKind::Review, "review"),
                    _ => (AnchorKind::IssueComment, "comment"),
                };
                ObjectAnchor {
                    kind,
                    url: whole.as_str().to_owned(),
                    label: (!id.is_empty()).then(|| format!("{word} #{id}")),
                    path: None,
                    line: None,
                }
            });
            found.push((
                whole.start(),
                Found {
                    key,
                    hint,
                    needle: whole.as_str().to_owned(),
                    anchor,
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
                    hint: None,
                    needle: whole.as_str().to_owned(),
                    anchor: None,
                },
            ));
        }
    }
    if text.contains(".slack.com/archives/") {
        for m in SLACK.captures_iter(text) {
            let whole = m.get(0).expect("group 0 always matches");
            let url = whole.as_str().trim_end_matches(['.', ',', ';', ':']);
            let seconds = m[3][..10].parse::<i64>().ok();
            let message_ts = format!("{}.{}", &m[3][..10], &m[3][10..]);
            let thread_ts = m
                .get(4)
                .map(|query| query.as_str().trim_end_matches(['.', ',', ';', ':']))
                .and_then(|query| THREAD_TS.captures(query))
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
                    hint: None,
                    needle: url.to_owned(),
                    anchor: is_reply.then(|| ObjectAnchor {
                        kind: AnchorKind::SlackReply,
                        url: url.to_owned(),
                        label: Some(match seconds {
                            Some(seconds) => format!("reply · {}", utc_day_minute(seconds)),
                            None => "reply".to_owned(),
                        }),
                        path: None,
                        line: None,
                    }),
                },
            ));
        }
    }
    found.sort_by_key(|(start, _)| *start);
    found.into_iter().map(|(_, f)| f).collect()
}

fn is_clock_line(line: &str) -> bool {
    if !line.contains(':') {
        return false;
    }

    let joined = |c: Option<char>| c.is_some_and(|c| c == ':' || c.is_ascii_alphanumeric());

    CLOCK.find_iter(line).any(|m| {
        !joined(line[..m.start()].chars().next_back()) && !joined(line[m.end()..].chars().next())
    })
}

/// Whether `text` contains at least two lines carrying a time of day, as a
/// copied chat thread does. Short-circuits after the second match.
pub fn has_two_clock_lines(text: &str) -> bool {
    text.lines()
        .filter(|line| is_clock_line(line))
        .take(2)
        .count()
        >= 2
}

/// `owner/name` of a GitHub remote URL, lowercased.
pub fn repo_of_remote(url: &str) -> Option<String> {
    let m = GIT_REMOTE.captures(url.trim())?;
    Some(format!("{}/{}", &m[1], &m[2]).to_lowercase())
}

/// The object named by a `pr://` or `issue://` path, and which kind it named.
pub fn internal_uri(path: &str, default_repo: Option<&str>) -> Option<(ObjectKey, KindHint)> {
    let m = INTERNAL_URI.captures(path)?;
    let hint = if &m[1] == "pr" {
        KindHint::PullRequest
    } else {
        KindHint::Issue
    };
    let number = thread_number(&m[4])?;
    let repo = match (m.get(2), m.get(3)) {
        (Some(owner), Some(name)) => format!("{}/{}", owner.as_str(), name.as_str()).to_lowercase(),
        _ => default_repo?.to_lowercase(),
    };
    Some((ObjectKey::GitHub { repo, number }, hint))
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
    pub hint: Option<KindHint>,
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
    let mut chars = command.chars();
    let flush = |word: &mut String, in_word: &mut bool, words: &mut Vec<String>| {
        if *in_word {
            words.push(std::mem::take(word));
            *in_word = false;
        }
    };
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                in_word = true;
                for inner in chars.by_ref() {
                    if inner == '\'' {
                        break;
                    }
                    word.push(inner);
                }
            }
            '"' => {
                in_word = true;
                while let Some(inner) = chars.next() {
                    match inner {
                        '"' => break,
                        '\\' => match chars.next() {
                            Some('\n') => {}
                            Some(escaped @ ('"' | '\\' | '$' | '`')) => word.push(escaped),
                            Some(other) => {
                                word.push('\\');
                                word.push(other);
                            }
                            None => {
                                word.push('\\');
                                break;
                            }
                        },
                        other => word.push(other),
                    }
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
            '#' if !in_word => {
                // Unquoted `#` at word start introduces a shell comment until
                // newline; skipping it prevents apostrophes in comments from
                // swallowing later commands and stops commented `gh` commands
                // from being counted as executed.
                for inner in chars.by_ref() {
                    if inner == '\n' {
                        if words.last().is_some_and(|last| last != ";") {
                            words.push(";".to_owned());
                        }

                        break;
                    }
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

/// Shells whose `-c` argument is a script that runs.
const SHELLS: [&str; 5] = ["sh", "bash", "zsh", "dash", "ksh"];
/// How deep `sh -c` scripts are followed.
const SCRIPT_DEPTH: usize = 3;

/// The `gh` invocations in a shell command that carry intent toward one
/// pull request or issue. A quoted script handed to `sh -c` is read too; text
/// quoted for any other program (`echo`, a commit message) is not a command.
pub fn gh_calls(command: &str, default_repo: Option<&str>) -> Vec<GhCall> {
    let mut calls = Vec::new();
    collect_gh_calls(command, default_repo, SCRIPT_DEPTH, &mut calls);
    calls
}

fn is_env_assignment(word: &str) -> bool {
    let Some((name, _)) = word.split_once('=') else {
        return false;
    };

    let mut bytes = name.bytes();

    bytes
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Returns the index of the primary executable in a shell command segment,
/// advancing past shell keywords, `KEY=VAL` assignments, and common command
/// wrappers.
fn command_position(segment: &[String]) -> Option<usize> {
    let mut i = 0;

    while i < segment.len() {
        let word = segment[i].as_str();

        if is_env_assignment(word)
            || matches!(
                word,
                "!" | "if" | "then" | "elif" | "else" | "do" | "while" | "until"
            )
        {
            i += 1;
            continue;
        }

        let base = word.rsplit('/').next().unwrap_or(word);

        match base {
            "env" => {
                i += 1;

                while i < segment.len() {
                    let w = segment[i].as_str();

                    if w == "--" {
                        i += 1;
                        break;
                    }

                    if matches!(
                        w,
                        "-u" | "-C" | "-S" | "--unset" | "--chdir" | "--split-string"
                    ) {
                        i += 2;
                        continue;
                    }

                    if w.starts_with('-') || is_env_assignment(w) {
                        i += 1;
                        continue;
                    }

                    break;
                }
            }
            "sudo" | "doas" => {
                i += 1;

                while i < segment.len() {
                    let w = segment[i].as_str();

                    if w == "--" {
                        i += 1;
                        break;
                    }

                    if matches!(w, "-u" | "-g" | "-C" | "-h" | "-p" | "-r" | "-t" | "-T") {
                        i += 2;
                        continue;
                    }

                    if w.starts_with('-') || is_env_assignment(w) {
                        i += 1;
                        continue;
                    }

                    break;
                }
            }
            "command" | "exec" | "nohup" | "time" | "caffeinate" => {
                i += 1;

                while i < segment.len() {
                    let w = segment[i].as_str();

                    if w == "--" {
                        i += 1;
                        break;
                    }

                    if w.starts_with('-') {
                        i += 1;
                        continue;
                    }

                    break;
                }
            }
            "nice" | "stdbuf" => {
                i += 1;

                while i < segment.len() {
                    let w = segment[i].as_str();

                    if w == "--" {
                        i += 1;
                        break;
                    }

                    if matches!(w, "-n" | "-i" | "-o" | "-e") {
                        i += 2;
                        continue;
                    }

                    if w.starts_with('-') {
                        i += 1;
                        continue;
                    }

                    break;
                }
            }
            "timeout" => {
                i += 1;

                while i < segment.len() {
                    let w = segment[i].as_str();

                    if w == "--" {
                        i += 1;
                        break;
                    }

                    if matches!(w, "-k" | "-s" | "--kill-after" | "--signal") {
                        i += 2;
                        continue;
                    }

                    if w.starts_with('-') {
                        i += 1;
                        continue;
                    }

                    break;
                }

                // Consume the duration argument before the wrapped command.
                if i < segment.len() {
                    i += 1;
                }
            }
            _ => return Some(i),
        }
    }

    None
}

/// Programs whose arguments are data (text, patterns, messages) rather than
/// executed sub-commands.
const DATA_COMMANDS: [&str; 13] = [
    "echo", "printf", "git", "rg", "grep", "egrep", "fgrep", "cat", "sed", "awk", "jq", "test", "[",
];

fn collect_gh_calls(
    command: &str,
    default_repo: Option<&str>,
    depth: usize,
    calls: &mut Vec<GhCall>,
) {
    if !command.contains("gh") {
        return;
    }
    let words = shell_words(command);
    for segment in words.split(|w| w == ";") {
        let Some(cmd_at) = command_position(segment) else {
            continue;
        };

        let cmd_name = segment[cmd_at].rsplit('/').next().unwrap_or_default();

        if DATA_COMMANDS.contains(&cmd_name) {
            continue;
        }

        if depth > 0 {
            for (index, word) in segment.iter().enumerate().skip(cmd_at) {
                let name = word.rsplit('/').next().unwrap_or_default();
                if !SHELLS.contains(&name) {
                    continue;
                }

                // `sh -c script`, `bash -lc script`, `bash -ce script`,
                // `bash -e -c script`, `bash -o pipefail -c script`.
                let mut j = index + 1;
                let mut runs_script = false;

                while let Some(w) = segment.get(j) {
                    if w == "--" {
                        j += 1;
                        break;
                    }

                    if !w.starts_with('-') || w == "-" {
                        break;
                    }

                    if matches!(w.as_str(), "-o" | "+o") {
                        j += 2;
                        continue;
                    }

                    if !w.starts_with("--") && w[1..].contains('c') {
                        runs_script = true;
                    }

                    j += 1;
                }

                if runs_script && let Some(script) = segment.get(j) {
                    collect_gh_calls(script, default_repo, depth - 1, calls);
                }
            }
        }

        let at = if cmd_name == "gh" {
            cmd_at
        } else if let Some(dash) = segment[cmd_at + 1..].iter().position(|w| w == "--")
            && let Some(after) = segment.get(cmd_at + 1 + dash + 1)
            && after.rsplit('/').next() == Some("gh")
        {
            cmd_at + 1 + dash + 1
        } else {
            continue;
        };
        let args = &segment[at + 1..];
        let call = match args.first().map(String::as_str) {
            Some(noun @ ("pr" | "issue")) => gh_thread_call(noun, &args[1..], default_repo),
            Some("api") => gh_api_call(&args[1..]),
            _ => None,
        };
        if let Some((intent, target, hint)) = call {
            calls.push(GhCall {
                intent,
                target,
                hint,
                needle: segment[at..]
                    .iter()
                    .take(4)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(" "),
            });
        }
    }
}

/// `gh pr` and `gh issue` flags that stand alone. Any other long flag is
/// taken to consume the next word: misreading a switch loses a target, but
/// misreading `--limit 5` would invent one.
const SWITCHES: [&str; 30] = [
    "--admin",
    "--approve",
    "--auto",
    "--comments",
    "--create-if-none",
    "--delete-branch",
    "--delete-last",
    "--detach",
    "--disable-auto",
    "--draft",
    "--dry-run",
    "--edit-last",
    "--editor",
    "--fail-fast",
    "--fill",
    "--fill-first",
    "--fill-verbose",
    "--force",
    "--merge",
    "--name-only",
    "--no-maintainer-edit",
    "--patch",
    "--rebase",
    "--request-changes",
    "--required",
    "--squash",
    "--undo",
    "--watch",
    "--web",
    "--yes",
];

/// Whether `flag` of `gh pr <verb>` or `gh issue <verb>` consumes the next word.
fn takes_value(verb: &str, flag: &str) -> bool {
    if flag.contains('=') {
        return false;
    }
    match flag {
        // `gh pr review --comment` is a switch; `gh pr close --comment` takes text.
        "--comment" | "-c" => verb == "close",
        // In `merge` these pick the strategy; elsewhere they take a value.
        "-m" | "-r" | "-s" => verb != "merge",
        "-R" | "-a" | "-b" | "-F" | "-t" | "-B" | "-H" | "-l" | "-p" | "-T" | "-q" | "-i"
        | "-L" | "-A" | "-n" => true,
        long if long.starts_with("--") => !SWITCHES.contains(&long),
        _ => false,
    }
}

fn gh_thread_call(
    noun: &str,
    args: &[String],
    default_repo: Option<&str>,
) -> Option<(Intent, Option<ObjectKey>, Option<KindHint>)> {
    let verb = args.first()?.as_str();
    let intent = intent_of(noun, verb)?;
    let noun_hint = if noun == "pr" {
        KindHint::PullRequest
    } else {
        KindHint::Issue
    };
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
    // The target is the first argument that is not a flag or a flag's value.
    // Only a number or a URL names it; a branch name leaves it to the result.
    let mut positional = None;
    let mut index = 0;
    while index < rest.len() {
        let word = rest[index].as_str();

        if word == "--" {
            positional = rest.get(index + 1).map(String::as_str);
            break;
        }

        if word.starts_with('-') {
            index += if takes_value(verb, word) { 2 } else { 1 };
            continue;
        }
        positional = Some(word);
        break;
    }
    let mut hint = Some(noun_hint);
    let target = positional.and_then(|word| {
        if !word.is_empty() && word.bytes().all(|b| b.is_ascii_digit()) {
            let repo = repo_flag.as_deref().or(default_repo)?;
            Some(ObjectKey::GitHub {
                repo: repo.to_lowercase(),
                number: thread_number(word)?,
            })
        } else {
            let found = find(word)
                .into_iter()
                .find(|found| matches!(found.key, ObjectKey::GitHub { .. }))?;
            hint = found.hint.or(hint);
            Some(found.key)
        }
    });
    // A created object is named by the result, never by an argument.
    Some((
        intent,
        if intent == Intent::Create {
            None
        } else {
            target
        },
        hint,
    ))
}

fn gh_api_call(args: &[String]) -> Option<(Intent, Option<ObjectKey>, Option<KindHint>)> {
    let (target, hint) = args.iter().find_map(|w| {
        let m = API_ENDPOINT.captures(w)?;
        let hint = if &m[3] == "pulls" {
            KindHint::PullRequest
        } else {
            KindHint::Issue
        };
        Some((github(&m[1], &m[2], &m[4])?, hint))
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
    Some((
        if reads { Intent::View } else { Intent::Act },
        Some(target),
        Some(hint),
    ))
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
        assert_eq!(found[0].hint, Some(KindHint::PullRequest));
        assert_eq!(
            found[0].anchor,
            Some(ObjectAnchor {
                kind: AnchorKind::ReviewComment,
                url: "https://github.com/Acme/Widgets/pull/12#discussion_r99".into(),
                label: Some("review comment #99".into()),
                path: None,
                line: None,
            })
        );
        assert_eq!(found[1].key, gh("acme/widgets", 7));
        assert_eq!(found[1].hint, Some(KindHint::Issue));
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
                .as_ref()
                .is_some_and(|a| a.kind == AnchorKind::SlackReply && a.url.ends_with("cid=C01"))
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
    fn a_target_after_switches_is_found_and_a_flag_value_is_never_one() {
        let target = |command: &str| {
            gh_calls(command, Some("a/b"))
                .into_iter()
                .next()
                .and_then(|call| call.target)
        };
        assert_eq!(
            target("gh pr merge --squash --delete-branch 42"),
            Some(gh("a/b", 42))
        );
        assert_eq!(target("gh pr merge -s -d 42"), Some(gh("a/b", 42)));
        assert_eq!(
            target("gh pr merge -R o/r 9 --merge 2>&1 | tail"),
            Some(gh("o/r", 9))
        );
        assert_eq!(
            target("gh pr close --comment 'done in 7' 12"),
            Some(gh("a/b", 12))
        );
        assert_eq!(
            target("gh pr review --comment 12 -b 'looks fine'"),
            Some(gh("a/b", 12))
        );
        assert_eq!(
            target("gh pr merge https://github.com/x/y/pull/3 --repo x/y --merge"),
            Some(gh("x/y", 3))
        );
        // A branch name names the pull request only through the result.
        assert_eq!(target("gh pr merge fix-lease --merge"), None);
        // Numbers and URLs that are flag values are not targets.
        assert_eq!(target("gh pr edit --milestone 3"), None);
        assert_eq!(
            target("gh pr comment --body 'see https://github.com/a/b/pull/5'"),
            None
        );
        assert_eq!(target("gh pr view --json number -q .number"), None);
        assert_eq!(
            target("gh pr merge --match-head-commit 1234567 8"),
            Some(gh("a/b", 8))
        );
    }

    #[test]
    fn a_script_handed_to_a_shell_runs_but_quoted_text_for_other_programs_does_not() {
        let targets = |command: &str| -> Vec<Option<ObjectKey>> {
            gh_calls(command, Some("a/b"))
                .into_iter()
                .map(|call| call.target)
                .collect()
        };
        assert_eq!(
            targets("box run -- sh -c '\nset -x\ngh pr merge 1 -R o/r --merge 2>&1 | tail -2\n'"),
            [Some(gh("o/r", 1))]
        );
        assert_eq!(
            targets(r#"/bin/bash -lc "gh pr close 4""#),
            [Some(gh("a/b", 4))]
        );
        assert_eq!(targets(r#"echo "then run gh pr merge 5""#), []);
        assert_eq!(targets(r#"git commit -m "gh pr merge 5 was wrong""#), []);
    }

    #[test]
    fn full_path_gh_and_escaped_double_quotes_in_shell_scripts_are_recognized() {
        let calls = gh_calls(
            r#"/nix/store/abc123-gh-2.70/bin/gh pr create --title "a \"b\"" && "/opt/homebrew/bin/gh" pr merge 12"#,
            Some("acme/widgets"),
        );
        let got: Vec<_> = calls.iter().map(|c| (c.intent, c.target.clone())).collect();
        assert_eq!(
            got,
            vec![
                (Intent::Create, None),
                (Intent::Act, Some(gh("acme/widgets", 12))),
            ]
        );

        let nested = gh_calls(
            r#"sh -c "echo \"foo bar\" && /usr/local/bin/gh pr merge 19 --squash""#,
            Some("acme/widgets"),
        );
        assert_eq!(nested.len(), 1);
        assert_eq!(nested[0].intent, Intent::Act);
        assert_eq!(nested[0].target, Some(gh("acme/widgets", 19)));

        // Escaped quotes inside a non-shell command must still stay quoted text.
        assert_eq!(
            gh_calls(
                r#"echo "say \"hi\" && gh pr merge 99""#,
                Some("acme/widgets")
            ),
            []
        );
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
            Some((gh("a/b", 12), KindHint::PullRequest))
        );
        assert_eq!(
            internal_uri("issue://X/Y/3", None),
            Some((gh("x/y", 3), KindHint::Issue))
        );
        assert_eq!(internal_uri("pr://12", None), None);
        // GitHub numbers start at 1.
        assert_eq!(internal_uri("pr://0", Some("a/b")), None);
        assert_eq!(find("https://github.com/a/b/pull/0"), []);
        assert_eq!(gh_calls("gh pr view 0", Some("a/b"))[0].target, None);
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

    #[test]
    fn shell_comments_double_dash_command_position_and_slack_boundaries_parse_cleanly() {
        // Comments with apostrophes must not swallow later commands, and
        // commented `gh` commands must not be treated as executed.
        let calls = gh_calls(
            "# don't run gh pr merge 99\nENV=1 env FOO=2 gh pr view -- 42\necho gh pr merge 7\nbash -ce 'gh pr close 8'\ngh api https://api.github.com/repos/Acme/Widgets/pulls/15?per_page=10",
            Some("Acme/Widgets"),
        );
        let got: Vec<_> = calls.iter().map(|c| (c.intent, c.target.clone())).collect();
        assert_eq!(
            got,
            vec![
                (Intent::View, Some(gh("acme/widgets", 42))),
                (Intent::Act, Some(gh("acme/widgets", 8))),
                (Intent::View, Some(gh("acme/widgets", 15))),
            ]
        );
        // Numbers above i32::MAX are ignored instead of overflowing GraphQL
        // Int!.
        assert_eq!(find("https://github.com/a/b/pull/99999999999"), []);
        // `not_thread_ts` must not match `thread_ts`, and markdown
        // backticks/trailing punctuation must not stick to Slack URLs.
        let slack = find(
            "check `https://acme.slack.com/archives/C01/p1700000000123456?not_thread_ts=1600000000.000100&cid=C01`.",
        );
        assert_eq!(slack.len(), 1);
        assert_eq!(
            slack[0].key,
            ObjectKey::Slack {
                workspace: "acme".into(),
                channel: "C01".into(),
                ts: "1700000000.123456".into(),
            }
        );
        assert!(slack[0].needle.ends_with("cid=C01"));
        // Default repo in internal_uri is lowercased.
        assert_eq!(
            internal_uri("pr://5", Some("Acme/Widgets")),
            Some((gh("acme/widgets", 5), KindHint::PullRequest))
        );
    }
}

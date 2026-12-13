//! External objects a session can relate to, and how strongly.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use unicode_segmentation::UnicodeSegmentation;

/// Longest label the page shows for an object, in grapheme clusters.
pub const LABEL_MAX: usize = 50;

/// Identity of an object. All but `SlackPaste` are anchored: taken from a URL
/// or a command. GitHub redirects between `/pull/N` and `/issues/N`, so one
/// key covers both until the object is resolved.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ObjectKey {
    /// `repo` is `owner/name`, lowercased.
    GitHub { repo: String, number: u64 },
    /// `sha` is the hex prefix as written, lowercased.
    Commit { repo: String, sha: String },
    /// `ts` is the thread's `seconds.micros` timestamp.
    Slack {
        workspace: String,
        channel: String,
        ts: String,
    },
    /// A Slack thread known only from text pasted into a session. The
    /// fingerprint names the pasted content; there is no URL.
    SlackPaste { fingerprint: String },
    /// An external URL explicitly pinned to a session.
    Link { url: String },
}

impl ObjectKey {
    pub fn canonical(&self) -> String {
        match self {
            ObjectKey::GitHub { repo, number } => format!("{repo}#{number}"),
            ObjectKey::Commit { repo, sha } => format!("{repo}@{sha}"),
            ObjectKey::Slack {
                workspace,
                channel,
                ts,
            } => format!("slack:{workspace}/{channel}/{ts}"),
            ObjectKey::SlackPaste { fingerprint } => format!("slack-paste:{fingerprint}"),
            ObjectKey::Link { url } => format!("link:{url}"),
        }
    }

    /// Opaque, URL-safe id used by the API.
    pub fn id(&self) -> String {
        hex(&Sha256::digest(self.canonical().as_bytes())[..8])
    }

    /// Where the object lives; a pasted thread has no address.
    pub fn url(&self) -> Option<String> {
        self.url_with_hint(None)
    }

    /// Where the object lives, using `hint` when GitHub has not been asked yet.
    pub fn url_with_hint(&self, hint: Option<KindHint>) -> Option<String> {
        match self {
            // GitHub redirects `/issues/N` to the pull request when it is one;
            // when a link or command already named `/pull/N`, keep `/pull/N`.
            ObjectKey::GitHub { repo, number } => {
                let segment = match hint {
                    Some(KindHint::PullRequest) => "pull",
                    Some(KindHint::Issue) | None => "issues",
                };
                Some(format!("https://github.com/{repo}/{segment}/{number}"))
            }
            ObjectKey::Commit { repo, sha } => {
                Some(format!("https://github.com/{repo}/commit/{sha}"))
            }
            ObjectKey::Slack {
                workspace,
                channel,
                ts,
            } => Some(format!(
                "https://{workspace}.slack.com/archives/{channel}/p{}",
                ts.replace('.', "")
            )),
            ObjectKey::SlackPaste { .. } => None,
            ObjectKey::Link { url } => Some(url.clone()),
        }
    }

    /// Title built from the key alone, for objects nothing has described.
    pub fn fallback_title(&self) -> String {
        match self {
            ObjectKey::GitHub { .. } => self.canonical(),
            ObjectKey::Commit { repo, sha } => {
                format!("{repo}@{}", &sha[..sha.len().min(7)])
            }
            ObjectKey::Slack { channel, ts, .. } => {
                let seconds = ts.split('.').next().and_then(|s| s.parse::<i64>().ok());
                match seconds {
                    Some(seconds) => format!("Slack {channel} · {}", utc_day_minute(seconds)),
                    None => format!("Slack {channel}"),
                }
            }
            ObjectKey::SlackPaste { .. } => "Pasted Slack thread".to_owned(),
            ObjectKey::Link { url } => url
                .strip_prefix("https://")
                .or_else(|| url.strip_prefix("slack://"))
                .unwrap_or(url)
                .to_owned(),
        }
    }
}

/// What a GitHub thread URL or command called the object before lookup.
/// Ordered so `PullRequest` wins when both `/issues/N` and `/pull/N` appear.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum KindHint {
    Issue,
    PullRequest,
}

/// Sub-item inside an object that a session linked or GitHub reported.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AnchorKind {
    ReviewComment,
    Review,
    IssueComment,
    CheckRun,
    SlackReply,
}

/// Deep link into a comment, review, check or reply inside a parent object.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectAnchor {
    pub kind: AnchorKind,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// File path within the repository (for review comments), enabling direct
    /// editor jumps from Switchboard.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// 1-based line number within `path`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
}

/// How a session relates to an object. Ordered weakest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EdgeKind {
    /// The reference appears in tool output or assistant text.
    Mentioned,
    /// The agent looked the object up.
    Viewed,
    /// The user pasted the reference.
    Pasted,
    /// The agent changed the object.
    Acted,
    /// The object is the pull request of the branch the session works on.
    Branch,
    /// The agent created the object.
    Created,
    /// Explicitly pinned by the user.
    Pinned,
}

/// Cuts `text` to [`LABEL_MAX`] grapheme clusters.
pub fn label(text: &str) -> String {
    ellipsize(text, LABEL_MAX)
}

/// Puts `text` on one line of at most `max` grapheme clusters, ending in an
/// ellipsis when cut.
pub fn ellipsize(text: &str, max: usize) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut clusters = flat.graphemes(true);
    let head: Vec<&str> = clusters.by_ref().take(max).collect();
    if clusters.next().is_none() {
        return head.concat();
    }
    let mut cut = head[..max.saturating_sub(1)].concat();
    cut.truncate(cut.trim_end().len());
    cut.push('…');
    cut
}

pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(char::from(DIGITS[usize::from(byte >> 4)]));
        out.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    out
}

/// A moment as a UTC calendar date and time of day.
pub(crate) struct Civil {
    pub year: i64,
    /// 1 to 12.
    pub month: i64,
    pub day: i64,
    pub hour: i64,
    pub minute: i64,
    pub second: i64,
}

pub(crate) fn utc_civil(unix_seconds: i64) -> Civil {
    let days = unix_seconds.div_euclid(86_400);
    let second_of_day = unix_seconds.rem_euclid(86_400);
    // Civil-from-days, after Howard Hinnant's `civil_from_days`.
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };

    Civil {
        year: year_of_era + era * 400 + i64::from(month <= 2),
        month,
        day,
        hour: second_of_day / 3_600,
        minute: second_of_day % 3_600 / 60,
        second: second_of_day % 60,
    }
}

/// `12 Mar 10:42` in UTC.
pub(crate) fn utc_day_minute(unix_seconds: i64) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let at = utc_civil(unix_seconds);

    format!(
        "{} {} {:02}:{:02}",
        at.day,
        MONTHS[(at.month - 1) as usize],
        at.hour,
        at.minute
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn label_never_exceeds_the_limit_for_any_text() {
        // Seeded xorshift; mixes ASCII, combining marks, emoji sequences and CJK.
        let alphabet = [
            "a",
            "B",
            " ",
            "  ",
            "\n",
            "é",
            "e\u{301}",
            "👩‍👩‍👧‍👦",
            "🇯🇵",
            "漢",
            "#",
            "…",
            "\t",
        ];
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        for _ in 0..2_000 {
            let mut text = String::new();
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let len = state % 120;
            for _ in 0..len {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                text.push_str(alphabet[(state % alphabet.len() as u64) as usize]);
            }
            let out = label(&text);
            assert!(out.graphemes(true).count() <= LABEL_MAX, "{out:?}");
            let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
            if flat.graphemes(true).count() <= LABEL_MAX {
                assert_eq!(out, flat);
            } else {
                assert!(out.ends_with('…'));
                assert!(flat.starts_with(out.trim_end_matches('…')));
            }
        }
    }

    #[test]
    fn slack_fallback_title_shows_the_thread_time() {
        let key = ObjectKey::Slack {
            workspace: "acme".into(),
            channel: "C0123ABCD".into(),
            ts: "1773312120.000200".into(),
        };
        assert_eq!(key.fallback_title(), "Slack C0123ABCD · 12 Mar 10:42");
        assert_eq!(
            key.url().as_deref(),
            Some("https://acme.slack.com/archives/C0123ABCD/p1773312120000200")
        );
    }
}

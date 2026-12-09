//! Channels, members, and messages in the Slack client's persisted Redux state.
//!
//! The cache holds only what the client has loaded, so a channel's messages
//! can be few and can have gaps.

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Map, Value as Json};

use crate::v8::Value;

/// One signed-in workspace: a `persist:slack-client-<team>-<user>` record.
pub struct Workspace {
    pub state: Value,
}

pub struct Channel<'a> {
    pub id: &'a str,
    pub name: String,
    pub cached_messages: usize,
}

/// Which messages of a channel to return.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Replies {
    /// Only what the channel itself shows: thread parents, top-level
    /// messages, and replies also sent to the channel.
    Hide,
    /// Thread replies too.
    Include,
}

impl Workspace {
    fn field(&self, name: &str) -> &Value {
        self.state.get(name).unwrap_or(&Value::Undefined)
    }

    pub fn channels(&self) -> Vec<Channel<'_>> {
        let messages = self.field("messages");
        self.field("channels")
            .entries()
            .map(|(id, _)| Channel {
                id,
                name: self.channel_name(id),
                cached_messages: messages.get(id).map_or(0, |m| m.entries().count()),
            })
            .collect()
    }

    /// Finds a channel by id, by name with or without `#`, or a direct
    /// message by `@` and the other member's name.
    pub fn find_channel(&self, query: &str) -> Option<&str> {
        let wanted = query.strip_prefix('#').unwrap_or(query);
        self.field("channels")
            .entries()
            .map(|(id, _)| id)
            .find(|&id| id == query || self.channel_name(id) == wanted)
    }

    /// Names a channel as Slack's sidebar does; direct messages get `@` and
    /// the other member's name.
    fn channel_name(&self, id: &str) -> String {
        let Some(channel) = self.field("channels").get(id) else {
            return id.to_owned();
        };
        if channel.get("is_im").and_then(Value::as_bool) == Some(true)
            && let Some(user) = channel.get("user").and_then(Value::as_str)
        {
            return format!("@{}", self.member_name(user).unwrap_or(user));
        }
        match channel.get("name").and_then(Value::as_str) {
            Some(name) if !name.is_empty() => name.to_owned(),
            _ => id.to_owned(),
        }
    }

    fn member_name(&self, id: &str) -> Option<&str> {
        let member = self.field("members").get(id)?;
        let profile = member.get("profile");
        [
            profile.and_then(|p| p.get("display_name")),
            profile.and_then(|p| p.get("real_name")),
            member.get("real_name"),
            member.get("name"),
        ]
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .find(|name| !name.is_empty())
    }

    /// Returns the latest `count` cached messages of a channel, oldest first,
    /// as JSON objects.
    pub fn latest_messages(
        &self,
        channel: &str,
        count: usize,
        replies: Replies,
    ) -> Result<Vec<Json>> {
        let mut messages = Vec::new();
        if let Some(cached) = self.field("messages").get(channel) {
            for (ts, message) in cached.entries() {
                let sort_key =
                    parse_ts(ts).with_context(|| format!("message {ts} in {channel}"))?;
                let thread_ts = message.get("thread_ts").and_then(Value::as_str);
                let subtype = message.get("subtype").and_then(Value::as_str);
                let is_hidden_reply = thread_ts.is_some_and(|parent| parent != ts)
                    && subtype != Some("thread_broadcast");
                if replies == Replies::Hide && is_hidden_reply {
                    continue;
                }
                messages.push((sort_key, ts, message));
            }
        }
        messages.sort_by_key(|&(key, _, _)| key);
        let skip = messages.len().saturating_sub(count);
        messages[skip..]
            .iter()
            .map(|&(key, ts, message)| self.message_json(channel, key, ts, message))
            .collect()
    }

    fn message_json(
        &self,
        channel: &str,
        (seconds, micros): (i64, u32),
        ts: &str,
        message: &Value,
    ) -> Result<Json> {
        let str_field = |name: &str| message.get(name).and_then(Value::as_str);
        let time = jiff::Timestamp::new(seconds, (micros * 1000) as i32)
            .with_context(|| format!("message {ts} has an out-of-range time"))?;
        let mut json = Map::new();
        json.insert("ts".into(), ts.into());
        json.insert("time".into(), time.to_string().into());
        json.insert("channel".into(), self.channel_name(channel).into());
        if let Some(user) = str_field("user").or_else(|| str_field("bot_id")) {
            json.insert("user".into(), user.into());
        }
        if let Some(author) = self.author(message) {
            json.insert("author".into(), author.into());
        }
        if let Some(subtype) = str_field("subtype") {
            json.insert("subtype".into(), subtype.into());
        }
        if let Some(thread_ts) = str_field("thread_ts") {
            json.insert("thread_ts".into(), thread_ts.into());
        }
        if let Some(Value::Number(replies)) = message.get("reply_count")
            && *replies > 0.0
        {
            json.insert("reply_count".into(), (*replies as u64).into());
        }
        json.insert(
            "text".into(),
            self.resolve_mentions(str_field("text").unwrap_or_default())
                .into(),
        );
        let attachments: Vec<Json> = message
            .get("attachments")
            .map(Value::elements)
            .unwrap_or_default()
            .iter()
            .filter_map(|a| {
                a.get("fallback")
                    .or_else(|| a.get("text"))
                    .and_then(Value::as_str)
            })
            .map(|text| self.resolve_mentions(text).into())
            .collect();
        if !attachments.is_empty() {
            json.insert("attachments".into(), attachments.into());
        }
        let files: Vec<Json> = message
            .get("files")
            .map(Value::elements)
            .unwrap_or_default()
            .iter()
            .filter_map(|file| self.file_name(file))
            .map(Json::from)
            .collect();
        if !files.is_empty() {
            json.insert("files".into(), files.into());
        }
        Ok(Json::Object(json))
    }

    /// Names who posted a message: a per-message name first, as Slack shows
    /// it for bots and integrations.
    fn author<'a>(&'a self, message: &'a Value) -> Option<&'a str> {
        let named = |value: Option<&'a Value>| {
            value
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
        };
        named(message.get("username"))
            .or_else(|| named(message.get("bot_profile").and_then(|p| p.get("name"))))
            .or_else(|| {
                let bot = message.get("bot_id").and_then(Value::as_str)?;
                named(self.field("bots").get(bot).and_then(|b| b.get("name")))
            })
            .or_else(|| self.member_name(message.get("user")?.as_str()?))
    }

    /// Messages hold file ids, or for older messages the file objects.
    fn file_name<'a>(&'a self, file: &'a Value) -> Option<&'a str> {
        let file = match file.as_str() {
            Some(id) => self.field("files").get(id).unwrap_or(file),
            None => file,
        };
        ["name", "title", "id"]
            .into_iter()
            .find_map(|field| file.get(field).and_then(Value::as_str))
            .or(file.as_str())
    }

    /// Rewrites `<@U…>` and `<#C…>` references as `@name` and `#name`. Other
    /// `<…>` markup, such as links, stays as Slack wrote it.
    fn resolve_mentions(&self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(open) = rest.find('<') {
            out.push_str(&rest[..open]);
            let Some(close) = rest[open..].find('>') else {
                rest = &rest[open..];
                break;
            };
            let inner = &rest[open + 1..open + close];
            let (target, label) = match inner.split_once('|') {
                Some((target, label)) => (target, Some(label).filter(|l| !l.is_empty())),
                None => (inner, None),
            };
            if let Some(user) = target.strip_prefix('@') {
                out.push('@');
                out.push_str(label.or_else(|| self.member_name(user)).unwrap_or(user));
            } else if let Some(channel) = target.strip_prefix('#') {
                out.push('#');
                match label {
                    Some(label) => out.push_str(label),
                    None => out.push_str(&self.channel_name(channel)),
                }
            } else {
                out.push_str(&rest[open..=open + close]);
            }
            rest = &rest[open + close + 1..];
        }
        out.push_str(rest);
        out
    }
}

/// Parses a Slack timestamp, `<seconds>.<6-digit microseconds>`, into a
/// sortable pair.
fn parse_ts(ts: &str) -> Result<(i64, u32)> {
    let Some((seconds, micros)) = ts.split_once('.') else {
        bail!("timestamp {ts:?} has no fractional part");
    };
    ensure!(
        micros.len() == 6 && micros.bytes().all(|b| b.is_ascii_digit()),
        "timestamp {ts:?} does not have 6 fractional digits"
    );
    Ok((seconds.parse()?, micros.parse()?))
}

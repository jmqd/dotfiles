//! Reads a session's conversation for display.
//!
//! A transcript is a tree: each entry names its parent, and the conversation
//! is the path from the last entry back to the root. Entries off that path
//! are abandoned branches and are not shown. The file is indexed backwards
//! from its end, keeping only each entry's id, parent and role, until the
//! path holds the turns asked for; only the entries on that path are then
//! read in full. A long session costs memory for its index, not its text.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufReader, Read};
use std::os::unix::fs::FileExt;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::transcript::{RawContent, clip};

/// Bytes indexed per step backwards from the end of the file.
const CHUNK: u64 = 1 << 20;
/// Longest line kept in memory while indexing. A longer line that straddles
/// a chunk boundary is indexed by streaming it from the file instead.
const CARRY_BYTES: usize = 1 << 20;
/// Longest entry parsed in full for display. A longer one (a tool result of
/// many megabytes) is shown by its size.
const ENTRY_BYTES: u64 = 8 << 20;
/// Characters of a message, a tool's input and a tool's output that are sent.
pub(crate) const TEXT_CHARS: usize = 16_000;
const DETAIL_CHARS: usize = 600;
pub(crate) const RESULT_CHARS: usize = 2_000;
/// Steps of one assistant turn that are sent; a long autonomous run has
/// hundreds, and its latest ones say where it stands.
pub(crate) const STEPS: usize = 60;

/// One tool call inside an assistant turn.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolUse {
    pub name: String,
    /// What the agent said the call was for.
    pub intent: Option<String>,
    /// The command, path, or arguments.
    pub detail: String,
    /// The start of the call's output; absent while the call runs.
    pub result: Option<String>,
    pub failed: bool,
}

/// One thing the assistant did between two user messages.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Step {
    Text {
        text: String,
        /// `text` is the start of a longer message.
        truncated: bool,
    },
    Tool(ToolUse),
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "role", rename_all = "camelCase")]
pub enum Turn {
    User {
        id: String,
        at: Option<String>,
        text: String,
        /// `text` is the start of a longer message.
        truncated: bool,
    },
    /// Everything the assistant said and did until the next user message.
    #[serde(rename_all = "camelCase")]
    Assistant {
        /// Id of the turn's first entry.
        id: String,
        at: Option<String>,
        /// The turn's latest steps, oldest first.
        steps: Vec<Step>,
        /// Steps before those, which are not sent.
        earlier_steps: usize,
        /// Why the turn ended, when it did not end normally.
        stop_reason: Option<String>,
    },
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Conversation {
    /// Oldest first.
    pub turns: Vec<Turn>,
    /// Pass as `before` to read the turns that precede these; absent at the
    /// start of the conversation.
    pub earlier: Option<String>,
}

/// The `limit` turns that end the conversation, or that precede the turn
/// with id `before`.
pub fn read(path: &Path, limit: usize, before: Option<&str>) -> io::Result<Conversation> {
    let file = File::open(path)?;
    let len = file.metadata()?.len();
    match read_until(&file, len, limit, before) {
        Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => {
            // The file shrank while it was read, so it was rewritten: read it
            // once more as it is now.
            let fresh = file.metadata()?.len();
            if fresh == len {
                return Err(err);
            }
            read_until(&file, fresh, limit, before)
        }
        other => other,
    }
}

/// Reads the conversation of the file's first `len` bytes.
fn read_until(
    file: &File,
    len: u64,
    limit: usize,
    before: Option<&str>,
) -> io::Result<Conversation> {
    if limit == 0 {
        return Ok(Conversation {
            turns: Vec::new(),
            earlier: None,
        });
    }

    let mut index = Index::new(len);
    while !index.covers(limit, before) && index.extend(file)? {}
    // A path that breaks inside the whole file means the file lost entries:
    // nothing further back can be shown.
    Ok(walk(file, &index, limit, before)?.unwrap_or(Conversation {
        turns: Vec::new(),
        earlier: None,
    }))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    User,
    Assistant,
    ToolResult,
    Other,
}

/// What the walk needs of an entry before reading it in full.
struct Indexed {
    id: Box<str>,
    parent_id: Option<Box<str>>,
    /// The record of a model call made on the side (`model_usage`).
    side_record: bool,
    /// `None` when the entry carries no message.
    role: Option<Role>,
    /// Where the entry's line starts, and its length without the newline.
    start: u64,
    len: u64,
}

/// The entry fields read while indexing, borrowed from the line when they
/// hold no escapes.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Skeleton<'a> {
    #[serde(rename = "type", borrow)]
    kind: Cow<'a, str>,
    #[serde(borrow)]
    id: Option<Cow<'a, str>>,
    #[serde(borrow)]
    parent_id: Option<Cow<'a, str>>,
    #[serde(borrow)]
    message: Option<SkeletonMessage<'a>>,
}

#[derive(Deserialize)]
struct SkeletonMessage<'a> {
    #[serde(borrow)]
    role: Cow<'a, str>,
}

/// The end of a line whose start lies before the indexed part of the file.
enum Carry {
    /// The line's bytes from the indexed part's start.
    Bytes(Vec<u8>),
    /// The line is too long to keep; it ends at this offset.
    Long { end: u64 },
}

/// The entries of the file's last bytes, `[start, len)`, newest first.
struct Index {
    entries: Vec<Indexed>,
    /// Entry id to index in `entries`; first inserted (newest in file) wins.
    by_id: HashMap<Box<str>, usize>,
    start: u64,
    carry: Carry,
}

impl Index {
    fn new(len: u64) -> Index {
        Index {
            entries: Vec::new(),
            by_id: HashMap::new(),
            start: len,
            // The bytes after the file's last newline are a line too: it
            // ends the file, finished or still being written.
            carry: Carry::Bytes(Vec::new()),
        }
    }

    /// Indexes one more chunk further back. `false` once the whole file is
    /// indexed.
    fn extend(&mut self, file: &File) -> io::Result<bool> {
        if self.start == 0 {
            return Ok(false);
        }
        let from = self.start.saturating_sub(CHUNK);
        let mut buf = vec![0_u8; (self.start - from) as usize];
        file.read_exact_at(&mut buf, from)?;
        let mut head = match std::mem::replace(&mut self.carry, Carry::Bytes(Vec::new())) {
            Carry::Bytes(tail) => {
                buf.extend_from_slice(&tail);
                self.index_lines(&buf, from)
            }
            Carry::Long { end } => match buf.iter().rposition(|&byte| byte == b'\n') {
                Some(newline) => {
                    self.index_streamed(file, from + newline as u64 + 1, end)?;
                    self.index_lines(&buf[..newline], from)
                }
                None if from == 0 => {
                    self.index_streamed(file, 0, end)?;
                    0
                }
                None => {
                    self.carry = Carry::Long { end };
                    self.start = from;
                    return Ok(true);
                }
            },
        };
        if from == 0 {
            self.index_line(&buf[..head], 0);
            head = 0;
        }
        self.carry = if head > CARRY_BYTES {
            Carry::Long {
                end: from + head as u64,
            }
        } else {
            buf.truncate(head);
            Carry::Bytes(buf)
        };
        self.start = from;
        Ok(true)
    }

    /// Indexes every line of `buf` that follows a newline, newest first, and
    /// returns the length of the part before its first newline.
    fn index_lines(&mut self, buf: &[u8], from: u64) -> usize {
        let mut end = buf.len();
        while let Some(newline) = buf[..end].iter().rposition(|&byte| byte == b'\n') {
            self.index_line(&buf[newline + 1..end], from + newline as u64 + 1);
            end = newline;
        }
        end
    }

    fn index_line(&mut self, line: &[u8], start: u64) {
        if let Ok(skeleton) = serde_json::from_slice::<Skeleton>(line) {
            self.push(skeleton, start, line.len() as u64);
        }
    }

    /// Indexes the line `[start, end)` without holding it in memory.
    fn index_streamed(&mut self, file: &File, start: u64, end: u64) -> io::Result<()> {
        let mut de = serde_json::Deserializer::from_reader(section(file, start, end));

        match Skeleton::deserialize(&mut de) {
            Ok(skeleton) => {
                if de.end().is_ok() {
                    self.push(skeleton, start, end - start);
                }

                Ok(())
            }
            Err(err) if err.is_io() => Err(err.into()),
            Err(_) => Ok(()),
        }
    }

    fn push(&mut self, skeleton: Skeleton<'_>, start: u64, len: u64) {
        // The title slot and the header are not entries; the header's `id`
        // is the session's.
        let Some(id) = skeleton.id else { return };
        if skeleton.kind == "session" || skeleton.kind == "title" {
            return;
        }

        let idx = self.entries.len();
        let id: Box<str> = id.into();
        self.by_id.entry(id.clone()).or_insert(idx);
        self.entries.push(Indexed {
            id,
            parent_id: skeleton.parent_id.map(Into::into),
            side_record: skeleton.kind == "model_usage",
            role: skeleton.message.map(|message| match message.role.as_ref() {
                "user" => Role::User,
                "assistant" => Role::Assistant,
                "toolResult" => Role::ToolResult,
                _ => Role::Other,
            }),
            start,
            len,
        });
    }

    /// Looks up the latest indexed entry with `id`.
    fn get(&self, id: &str) -> Option<&Indexed> {
        self.by_id.get(id).map(|&idx| &self.entries[idx])
    }

    /// The entry the conversation ends at. omp appends each entry to that
    /// end and moves the end to it, with one exception: the record of a
    /// model call made on the side (a title, a task label) is appended to the
    /// entry that started the call, which may be several turns back by then,
    /// and the end stays where it was. So the last line of the file is not
    /// always the end.
    fn leaf(&self) -> Option<&str> {
        let mut leaf: Option<&Indexed> = None;
        for entry in self.entries.iter().rev() {
            // Ignore detached non-message records (e.g. a trailing `custom`
            // entry without `parentId`), even when no message has been indexed
            // yet in the current tail window.
            if entry.parent_id.is_none() && entry.role.is_none() {
                continue;
            }

            let extends = leaf.is_some_and(|leaf| entry.parent_id.as_deref() == Some(&*leaf.id));

            if leaf.is_none() || extends || !entry.side_record {
                leaf = Some(entry);
            }
        }
        leaf.map(|entry| &*entry.id)
    }

    /// Whether the path [`walk`] follows stays inside the index until it has
    /// `limit` turns or reaches the root. Mirrors how `walk` counts turns.
    fn covers(&self, limit: usize, before: Option<&str>) -> bool {
        if self.entries.is_empty() {
            return false;
        }

        let mut next = match before {
            Some(id) => match self.get(id) {
                Some(entry) => entry.parent_id.as_deref(),
                None => return false,
            },
            None => match self.leaf() {
                Some(id) => Some(id),
                None => return false,
            },
        };
        let mut turns = 0;
        let mut run = false;
        for _ in 0..=self.entries.len() {
            let Some(id) = next else { return true };

            let Some(entry) = self.get(id) else {
                return false;
            };
            match entry.role {
                Some(Role::User) => {
                    if run {
                        run = false;
                        turns += 1;
                        if turns == limit {
                            return true;
                        }
                    }
                    turns += 1;
                    if turns == limit {
                        return true;
                    }
                }
                Some(Role::Assistant) => run = true,
                Some(Role::ToolResult | Role::Other) | None => {}
            }
            next = entry.parent_id.as_deref();
        }
        true
    }
}

/// The bytes `[start, end)` of `file`, read in order.
fn section(file: &File, start: u64, end: u64) -> BufReader<Section<'_>> {
    BufReader::with_capacity(
        1 << 16,
        Section {
            file,
            at: start,
            end,
        },
    )
}

struct Section<'f> {
    file: &'f File,
    at: u64,
    end: u64,
}

impl Read for Section<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let want = buf.len().min((self.end - self.at) as usize);
        if want == 0 {
            return Ok(0);
        }
        let read = self.file.read_at(&mut buf[..want], self.at)?;
        if read == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.at += read as u64;
        Ok(read)
    }
}

/// The fields of an entry on the conversation's path.
#[derive(Deserialize)]
struct PathEntry {
    timestamp: Option<String>,
    message: Option<PathMessage>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PathMessage {
    #[serde(default)]
    content: RawContent,
    tool_call_id: Option<String>,
    stop_reason: Option<String>,
    #[serde(default)]
    is_error: bool,
}

/// An entry too long to parse in full: everything but its content.
#[derive(Deserialize)]
struct PathHead {
    timestamp: Option<String>,
    message: Option<PathMessageHead>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PathMessageHead {
    tool_call_id: Option<String>,
    stop_reason: Option<String>,
    #[serde(default)]
    is_error: bool,
}

/// Reads one indexed entry in full, or, past [`ENTRY_BYTES`], everything but
/// its content, which is then a note of its size. `None` when the line no
/// longer parses.
fn load(file: &File, entry: &Indexed) -> io::Result<Option<PathEntry>> {
    if entry.len <= ENTRY_BYTES {
        let mut line = vec![0_u8; entry.len as usize];
        file.read_exact_at(&mut line, entry.start)?;
        return Ok(serde_json::from_slice(&line).ok());
    }
    let mut de =
        serde_json::Deserializer::from_reader(section(file, entry.start, entry.start + entry.len));
    let head = match PathHead::deserialize(&mut de) {
        Ok(head) => head,
        Err(err) if err.is_io() => return Err(err.into()),
        Err(_) => return Ok(None),
    };
    let note = format!("[{} MiB entry not shown]", entry.len >> 20);
    Ok(Some(PathEntry {
        timestamp: head.timestamp,
        message: head.message.map(|message| PathMessage {
            content: RawContent::Text(note),
            tool_call_id: message.tool_call_id,
            stop_reason: message.stop_reason,
            is_error: message.is_error,
        }),
    }))
}

/// Follows parents from the end of the conversation. `None` means the path
/// leaves the index before `limit` turns are found.
fn walk(
    file: &File,
    index: &Index,
    limit: usize,
    before: Option<&str>,
) -> io::Result<Option<Conversation>> {
    let mut next = match before {
        Some(id) => match index.get(id) {
            Some(entry) => entry.parent_id.as_deref(),
            None => return Ok(None),
        },
        None => index.leaf(),
    };
    let mut turns = Vec::new();
    // Tool output is met before the call it answers when walking backwards.
    let mut results: HashMap<String, (String, bool)> = HashMap::new();
    // The assistant turn being gathered, newest step first.
    let mut run: Option<Run<'_>> = None;
    let mut earlier = None;
    // A corrupt file could name a parent in a cycle; no path is longer than
    // the entries it runs through.
    for _ in 0..=index.entries.len() {
        let Some(id) = next else { break };

        let Some(indexed) = index.get(id) else {
            return Ok(None);
        };
        next = indexed.parent_id.as_deref();
        let Some(role) = indexed.role else { continue };
        if role == Role::Other {
            continue;
        }

        // Once the current assistant run already has `STEPS` newest steps,
        // older tool results in the same run will never be displayed.
        if role == Role::ToolResult && run.as_ref().is_some_and(|r| r.steps.len() >= STEPS) {
            continue;
        }

        let Some(PathEntry {
            timestamp,
            message: Some(message),
        }) = load(file, indexed)?
        else {
            return Ok(None);
        };
        match role {
            Role::ToolResult => {
                let output = message.content.texts().collect::<Vec<_>>().join("\n");
                results.insert(
                    message.tool_call_id.unwrap_or_default(),
                    (clip(output.trim(), RESULT_CHARS), message.is_error),
                );
            }
            Role::User => {
                if let Some(run) = run.take() {
                    turns.push(run.finish());
                    // The user message is left for the next page.
                    if turns.len() == limit {
                        earlier = turns.last().map(turn_id);
                        break;
                    }
                }
                let whole = message.content.texts().collect::<Vec<_>>().join("\n");
                let text = clip(whole.trim(), TEXT_CHARS);
                turns.push(Turn::User {
                    id: id.to_owned(),
                    at: timestamp,
                    truncated: text.len() < whole.trim().len(),
                    text,
                });
                if turns.len() == limit {
                    earlier = has_earlier_turn(index, indexed.parent_id.as_deref())
                        .then(|| id.to_owned());
                    break;
                }
            }
            Role::Assistant => {
                let run = run.get_or_insert_with(|| Run {
                    id,
                    at: None,
                    steps: Vec::new(),
                    earlier_steps: 0,
                    stop_reason: message
                        .stop_reason
                        .clone()
                        .filter(|reason| reason != "stop" && reason != "toolUse"),
                });
                run.id = id;
                run.at = timestamp;

                if run.steps.len() >= STEPS {
                    run.earlier_steps += count_assistant_steps(&message.content);
                } else {
                    let blocks = match &message.content {
                        RawContent::Blocks(blocks) => blocks.as_slice(),
                        RawContent::Empty | RawContent::Text(_) => &[],
                    };
                    let mut steps: Vec<Step> = Vec::new();

                    if let RawContent::Text(whole) = &message.content {
                        steps.extend(text_step(whole));
                    }

                    for block in blocks {
                        match block.kind.as_str() {
                            "text" => {
                                steps.extend(text_step(block.text.as_deref().unwrap_or_default()))
                            }
                            "toolCall" => steps.push(Step::Tool(tool_use(
                                block.name.as_deref().unwrap_or_default(),
                                block.arguments.as_ref(),
                                results.remove(block.id.as_deref().unwrap_or_default()),
                            ))),
                            _ => {}
                        }
                    }

                    for step in steps.into_iter().rev() {
                        if run.steps.len() < STEPS {
                            run.steps.push(step);
                        } else {
                            run.earlier_steps += 1;
                        }
                    }
                }
            }
            Role::Other => {}
        }
    }
    if earlier.is_none()
        && let Some(run) = run
    {
        turns.push(run.finish());
    }
    turns.reverse();
    Ok(Some(Conversation { turns, earlier }))
}

fn has_earlier_turn<'a>(index: &'a Index, mut parent: Option<&'a str>) -> bool {
    for _ in 0..=index.entries.len() {
        let Some(pid) = parent else { return false };

        let Some(entry) = index.get(pid) else {
            return index.start > 0;
        };

        if matches!(entry.role, Some(Role::User | Role::Assistant)) {
            return true;
        }

        parent = entry.parent_id.as_deref();
    }

    false
}

fn count_assistant_steps(content: &RawContent) -> usize {
    match content {
        RawContent::Empty => 0,
        RawContent::Text(whole) => usize::from(!whole.trim().is_empty()),
        RawContent::Blocks(blocks) => blocks
            .iter()
            .filter(|block| match block.kind.as_str() {
                "text" => block.text.as_deref().is_some_and(|t| !t.trim().is_empty()),
                "toolCall" => true,
                _ => false,
            })
            .count(),
    }
}

/// An assistant turn while it is gathered from its newest entry backwards.
struct Run<'a> {
    /// The oldest entry met so far.
    id: &'a str,
    at: Option<String>,
    /// Newest first.
    steps: Vec<Step>,
    earlier_steps: usize,
    stop_reason: Option<String>,
}

impl Run<'_> {
    fn finish(mut self) -> Turn {
        self.steps.reverse();
        Turn::Assistant {
            id: self.id.to_owned(),
            at: self.at,
            steps: self.steps,
            earlier_steps: self.earlier_steps,
            stop_reason: self.stop_reason,
        }
    }
}

fn turn_id(turn: &Turn) -> String {
    match turn {
        Turn::User { id, .. } | Turn::Assistant { id, .. } => id.clone(),
    }
}

/// A step for what the assistant said, unless it said nothing.
pub(crate) fn text_step(whole: &str) -> Option<Step> {
    let whole = whole.trim();
    let text = clip(whole, TEXT_CHARS);
    (!whole.is_empty()).then_some(Step::Text {
        truncated: text.len() < whole.len(),
        text,
    })
}

pub(crate) fn tool_use(
    name: &str,
    arguments: Option<&serde_json::Value>,
    result: Option<(String, bool)>,
) -> ToolUse {
    let field = |key: &str| {
        arguments
            .and_then(|arguments| arguments.get(key))
            .and_then(|value| value.as_str())
    };
    // The argument that says what the call does; else all of them.
    let detail = [
        "command",
        "CommandLine",
        "cmd",
        "code",
        "path",
        "file_path",
        "Path",
        "input",
        "query",
        "pattern",
    ]
    .into_iter()
    .find_map(field)
    .map(str::to_owned)
    .unwrap_or_else(|| {
        arguments
            .map(|arguments| match arguments {
                serde_json::Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .unwrap_or_default()
    });
    let (result, failed) = match result {
        Some((output, failed)) => (Some(output), failed),
        None => (None, false),
    };
    ToolUse {
        name: name.to_owned(),
        intent: field("i")
            .or_else(|| field("title"))
            .or_else(|| field("description"))
            .or_else(|| field("toolSummary"))
            .map(|intent| clip(intent, DETAIL_CHARS)),
        detail: clip(detail.trim(), DETAIL_CHARS),
        result,
        failed,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn entry(id: &str, parent: Option<&str>, message: Value) -> Value {
        json!({"type": "message", "id": id, "parentId": parent, "message": message})
    }

    fn user(id: &str, parent: Option<&str>, text: &str) -> Value {
        entry(id, parent, json!({"role": "user", "content": text}))
    }

    fn says(id: &str, parent: Option<&str>, text: &str) -> Value {
        entry(
            id,
            parent,
            json!({"role": "assistant", "stopReason": "stop", "content": [{"type": "text", "text": text}]}),
        )
    }

    fn write(lines: &[Value]) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        let mut text = json!({"type": "session", "version": 3, "id": "s"}).to_string() + "\n";
        for line in lines {
            text.push_str(&line.to_string());
            text.push('\n');
        }
        std::fs::write(&path, text).unwrap();
        (dir, path)
    }

    /// Each turn as `user: text` or `assistant: step | step`.
    fn outline(conversation: &Conversation) -> Vec<String> {
        conversation
            .turns
            .iter()
            .map(|turn| match turn {
                Turn::User { text, .. } => format!("user: {text}"),
                Turn::Assistant { steps, .. } => {
                    let steps: Vec<String> = steps
                        .iter()
                        .map(|step| match step {
                            Step::Text { text, .. } => text.clone(),
                            Step::Tool(tool) => format!("[{}]", tool.name),
                        })
                        .collect();
                    format!("assistant: {}", steps.join(" | "))
                }
            })
            .collect()
    }

    #[test]
    fn only_the_branch_that_ends_the_file_is_the_conversation() {
        let (_dir, path) = write(&[
            user("u1", None, "first try"),
            says("a1", Some("u1"), "abandoned answer"),
            // The user went back and asked again from the start.
            user("u2", None, "second try"),
            json!({"type": "model_change", "id": "m1", "parentId": "u2", "model": "x"}),
            says("a2", Some("m1"), "kept answer"),
        ]);
        let conversation = read(&path, 10, None).unwrap();
        assert_eq!(
            outline(&conversation),
            ["user: second try", "assistant: kept answer"]
        );
        assert_eq!(conversation.earlier, None);
    }

    #[test]
    fn a_side_record_appended_to_an_older_entry_does_not_end_the_conversation() {
        let usage = |id: &str, parent: &str| json!({"type": "model_usage", "id": id, "parentId": parent, "purpose": "title"});
        let (_dir, path) = write(&[
            user("u1", None, "name this"),
            says("a1", Some("u1"), "first answer"),
            user("u2", Some("a1"), "and then"),
            says("a2", Some("u2"), "second answer"),
            // The title call began at the first prompt and finished now.
            usage("m1", "u1"),
        ]);
        let conversation = read(&path, 10, None).unwrap();
        assert_eq!(
            outline(&conversation).last().map(String::as_str),
            Some("assistant: second answer")
        );

        // A record appended to the end is part of the path like any entry.
        let (_dir, path) = write(&[
            user("u1", None, "name this"),
            usage("m1", "u1"),
            says("a1", Some("m1"), "answer"),
        ]);
        let conversation = read(&path, 10, None).unwrap();
        assert_eq!(
            outline(&conversation),
            ["user: name this", "assistant: answer"]
        );
    }

    #[test]
    fn an_assistant_turn_is_everything_until_the_next_user_message() {
        let call = |id: &str, parent: &str, call: &str, tool: &str, arguments: Value| {
            entry(
                id,
                Some(parent),
                json!({"role": "assistant", "stopReason": "toolUse", "content": [
                    {"type": "thinking", "thinking": "hm"},
                    {"type": "toolCall", "id": call, "name": tool, "arguments": arguments}]}),
            )
        };
        let (_dir, path) = write(&[
            user("u1", None, "check it"),
            entry(
                "a1",
                Some("u1"),
                json!({"role": "assistant", "stopReason": "toolUse", "content": [
                    {"type": "text", "text": "Looking."},
                    {"type": "toolCall", "id": "c1", "name": "bash", "arguments": {"command": "cargo test", "i": "Running tests"}}]}),
            ),
            entry(
                "r1",
                Some("a1"),
                json!({"role": "toolResult", "toolCallId": "c1", "isError": true, "content": [{"type": "text", "text": "1 failed"}]}),
            ),
            call("a2", "r1", "c2", "read", json!({"path": "src/main.rs"})),
            says("a3", Some("a2"), "One test fails."),
            user("u2", Some("a3"), "fix it"),
            call(
                "a4",
                "u2",
                "c3",
                "edit",
                json!({"input": "[src/main.rs#1A2B]\nPUT 1.=1:\n+x"}),
            ),
        ]);
        let conversation = read(&path, 10, None).unwrap();
        assert_eq!(
            outline(&conversation),
            [
                "user: check it",
                "assistant: Looking. | [bash] | [read] | One test fails.",
                "user: fix it",
                "assistant: [edit]",
            ]
        );
        let Turn::Assistant { id, steps, .. } = &conversation.turns[1] else {
            panic!("expected the assistant turn");
        };
        // The turn is named by its first entry, where an earlier page ends.
        assert_eq!(id, "a1");
        assert_eq!(
            steps[1],
            Step::Tool(ToolUse {
                name: "bash".into(),
                intent: Some("Running tests".into()),
                detail: "cargo test".into(),
                result: Some("1 failed".into()),
                failed: true,
            })
        );
        // A call still running has no output yet.
        let Turn::Assistant { steps, .. } = &conversation.turns[3] else {
            panic!("expected the assistant turn");
        };
        assert_eq!(
            steps[0],
            Step::Tool(ToolUse {
                name: "edit".into(),
                intent: None,
                detail: "[src/main.rs#1A2B]\nPUT 1.=1:\n+x".into(),
                result: None,
                failed: false,
            })
        );
    }

    #[test]
    fn a_long_turn_sends_its_latest_steps_and_counts_the_rest() {
        let mut lines = vec![user("u1", None, "go")];
        let mut parent = "u1".to_owned();
        for n in 0..STEPS + 7 {
            let id = format!("a{n}");
            lines.push(says(&id, Some(&parent), &format!("step {n}")));
            parent = id;
        }
        let (_dir, path) = write(&lines);
        let conversation = read(&path, 10, None).unwrap();
        let Turn::Assistant {
            steps,
            earlier_steps,
            ..
        } = &conversation.turns[1]
        else {
            panic!("expected the assistant turn");
        };
        assert_eq!((steps.len(), *earlier_steps), (STEPS, 7));
        assert_eq!(
            steps[0],
            Step::Text {
                text: "step 7".into(),
                truncated: false
            }
        );
        assert!(
            matches!(steps.last(), Some(Step::Text { text, .. }) if *text == format!("step {}", STEPS + 6))
        );
    }

    #[test]
    fn pages_join_into_the_whole_conversation_however_long_the_entries() {
        // Entries larger than the first read, so paging must read further back.
        let filler = "x".repeat(300_000);
        let mut lines = Vec::new();
        let mut parent: Option<String> = None;
        for n in 0..12 {
            let id = format!("e{n}");
            lines.push(if n % 2 == 0 {
                user(&id, parent.as_deref(), &format!("ask {n} {filler}"))
            } else {
                says(&id, parent.as_deref(), &format!("answer {n}"))
            });
            parent = Some(id);
        }
        let (_dir, path) = write(&lines);

        let mut seen: Vec<String> = Vec::new();
        let mut before: Option<String> = None;
        loop {
            let page = read(&path, 5, before.as_deref()).unwrap();
            let ids: Vec<String> = page
                .turns
                .iter()
                .map(|turn| match turn {
                    Turn::User { id, .. } | Turn::Assistant { id, .. } => id.clone(),
                })
                .collect();
            assert!(ids.len() <= 5);
            seen.splice(0..0, ids);
            match page.earlier {
                Some(cursor) => before = Some(cursor),
                None => break,
            }
        }
        let expected: Vec<String> = (0..12).map(|n| format!("e{n}")).collect();
        assert_eq!(seen, expected);
        // A long message is cut, and says so.
        let first = read(&path, 1, Some("e1")).unwrap();
        assert!(
            matches!(&first.turns[0], Turn::User { truncated: true, text, .. } if text.chars().count() == TEXT_CHARS)
        );
    }

    #[test]
    fn trailing_entry_larger_than_initial_window_still_parses() {
        let huge = "a".repeat(CHUNK as usize + 64 * 1024);
        let lines = vec![user("u1", None, "hello"), says("a1", Some("u1"), &huge)];
        let (_dir, path) = write(&lines);
        let page = read(&path, 10, None).unwrap();
        assert_eq!(page.turns.len(), 2);
        assert!(matches!(&page.turns[0], Turn::User { id, .. } if id == "u1"));
        assert!(matches!(&page.turns[1], Turn::Assistant { id, .. } if id == "a1"));
    }

    #[test]
    fn turns_before_an_entry_the_file_does_not_hold_are_none() {
        let (_dir, path) = write(&[user("u1", None, "first"), says("a1", Some("u1"), "answer")]);
        let page = read(&path, 10, Some("gone")).unwrap();
        assert_eq!(
            page,
            Conversation {
                turns: Vec::new(),
                earlier: None,
            }
        );
    }

    #[test]
    fn an_entry_longer_than_a_chunk_inside_the_conversation_is_kept() {
        // Longer than what indexing holds in memory, and not at either end.
        let long = "b".repeat(3 * CARRY_BYTES);
        let (_dir, path) = write(&[
            user("u1", None, "first"),
            says("a1", Some("u1"), &long),
            user("u2", Some("a1"), "second"),
            says("a2", Some("u2"), "done"),
        ]);
        let page = read(&path, 10, None).unwrap();
        let ids: Vec<&str> = page
            .turns
            .iter()
            .map(|turn| match turn {
                Turn::User { id, .. } | Turn::Assistant { id, .. } => id.as_str(),
            })
            .collect();
        assert_eq!(ids, ["u1", "a1", "u2", "a2"]);
        assert!(matches!(
            &page.turns[1],
            Turn::Assistant { steps, .. }
                if matches!(&steps[0], Step::Text { truncated: true, .. })
        ));
    }

    #[test]
    fn an_entry_too_long_to_read_is_shown_by_its_size() {
        let output = "c".repeat(ENTRY_BYTES as usize + 1);
        let (_dir, path) = write(&[
            user("u1", None, "dump it"),
            entry(
                "a1",
                Some("u1"),
                json!({"role": "assistant", "stopReason": "toolUse", "content": [
                    {"type": "toolCall", "id": "c1", "name": "bash", "arguments": {"command": "cat big"}}]}),
            ),
            entry(
                "r1",
                Some("a1"),
                json!({"role": "toolResult", "toolCallId": "c1", "isError": true, "content": [{"type": "text", "text": output}]}),
            ),
            says("a2", Some("r1"), "Too big."),
        ]);
        let page = read(&path, 10, None).unwrap();
        assert_eq!(
            outline(&page),
            ["user: dump it", "assistant: [bash] | Too big."]
        );
        let Turn::Assistant { steps, .. } = &page.turns[1] else {
            panic!("expected the assistant turn");
        };
        assert!(matches!(
            &steps[0],
            Step::Tool(ToolUse { result: Some(result), failed: true, .. })
                if result == "[8 MiB entry not shown]"
        ));
    }

    #[test]
    fn detached_trailing_custom_after_huge_entry_and_non_message_root_work() {
        let huge = "x".repeat(CHUNK as usize + 64 * 1024);
        let (_dir, path) = write(&[
            json!({"type": "model_change", "id": "m0", "parentId": null, "model": "x"}),
            user("u1", Some("m0"), "hello"),
            says("a1", Some("u1"), &huge),
            json!({"type": "custom", "id": "c1", "customType": "session_exit", "data": {"kind": "eof"}}),
        ]);
        let page = read(&path, 2, None).unwrap();
        assert_eq!(page.turns.len(), 2);
        // `m0` has no User/Assistant ancestor, so there is no earlier page.
        assert_eq!(page.earlier, None);
        // `limit == 0` returns empty without scanning.
        let empty = read(&path, 0, None).unwrap();
        assert!(empty.turns.is_empty());
        assert_eq!(empty.earlier, None);
    }
}

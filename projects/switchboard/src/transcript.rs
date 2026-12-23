//! Incremental reader of one session transcript (JSONL).
//!
//! The format is omp's session entry model, version 3. Only documented
//! fields are read; unknown entry types are skipped.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Seek, SeekFrom};
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::{Component, Path, PathBuf};

use serde::de::{self, Deserializer, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::object::{EdgeKind, KindHint, ObjectAnchor, ObjectKey, hex};
use crate::refs::{self, Intent};

/// Bump when [`Facts`] or the extraction rules change; stored facts from
/// another version are discarded and the transcript is rescanned.
pub const FACTS_VERSION: i64 = 7;

/// Newest session header version this reader understands.
const SUPPORTED_SESSION_VERSION: u32 = 3;
/// Sightings and anchors kept per edge; the count keeps the true total.
const MAX_SIGHTINGS: usize = 20;
const MAX_ANCHORS: usize = 20;
/// Bytes before the cursor hashed to detect a rewritten file.
const TAIL_WINDOW: u64 = 4096;
const PROMPT_CHARS: usize = 300;
/// Written files kept per transcript.
const MAX_FILES: usize = 2000;
/// User prompts kept for the summary, newest last, and their length.
const RECENT_PROMPTS: usize = 5;
const RECENT_PROMPT_CHARS: usize = 600;
const ASSISTANT_CHARS: usize = 1500;
/// Messages kept per transcript that may hold a pasted Slack thread.
const MAX_CANDIDATES: usize = 50;
/// Largest entry returned as evidence.
pub const ENTRY_TEXT_MAX: usize = 256 * 1024;
/// Longest transcript line read. The longest seen on this machine was 6 MB;
/// a line past this is passed over rather than held, parsed and copied.
pub(crate) const LINE_BYTES: usize = 32 << 20;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cursor {
    dev: u64,
    ino: u64,
    pub offset: u64,
    tail_hash: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Header {
    pub id: String,
    pub version: u32,
    pub cwd: String,
    pub created: Option<String>,
    pub parent_session: Option<String>,
    pub continuation_of: Option<String>,
}

/// Where a reference was seen. The text itself stays in the transcript.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sighting {
    pub entry_id: String,
    /// Byte offset of the entry's line.
    pub offset: u64,
    pub at: Option<String>,
    pub needle: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EdgeFacts {
    pub key: ObjectKey,
    pub kind: EdgeKind,
    #[serde(default)]
    pub hint: Option<KindHint>,
    pub count: u32,
    pub sightings: Vec<Sighting>,
    pub anchors: Vec<String>,
    #[serde(default)]
    pub anchor_details: Vec<ObjectAnchor>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StampedText {
    pub text: String,
    pub at: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LastEvent {
    #[default]
    Nothing,
    User,
    ToolResult,
    Assistant {
        stop_reason: String,
    },
}

/// The end of the conversation, enough to tell what the session is doing.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tail {
    /// Tool calls without a result: call id to tool name.
    pub pending_tools: BTreeMap<String, String>,
    /// Tool calls waiting for the user's approval.
    pub approvals: BTreeSet<String>,
    pub last: LastEvent,
    /// Kind of the `session_exit` record, when nothing followed it.
    pub exit: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct PendingGh {
    intent: Intent,
    #[serde(default)]
    hint: Option<KindHint>,
}

/// A user message that may hold a pasted Slack thread; a model decides.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlackCandidate {
    pub place: Sighting,
    /// The Slack link in the same message, when there is exactly one.
    pub link: Option<ObjectKey>,
}

/// Everything extracted from one transcript so far.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Facts {
    pub cursor: Cursor,
    pub header: Option<Header>,
    /// The header names a session version newer than this reader supports.
    pub unsupported: bool,
    pub edges: Vec<EdgeFacts>,
    pub recap: Option<StampedText>,
    pub first_prompt: Option<String>,
    pub last_user_at: Option<String>,
    pub tail: Tail,
    /// `gh` calls whose result will name their target: call id to intent.
    pending_gh: BTreeMap<String, PendingGh>,
    /// Files the `edit` and `write` tools changed, as absolute paths.
    pub files_written: BTreeSet<String>,
    /// Write tool calls awaiting their tool result so failed/denied writes are
    /// retracted from `files_written`.
    #[serde(default)]
    pending_writes: BTreeMap<String, Vec<String>>,
    /// Paths confirmed by at least one successful write tool result.
    #[serde(default)]
    confirmed_writes: BTreeSet<String>,
    /// The latest user prompts, newest last.
    pub recent_prompts: Vec<String>,
    /// The latest assistant text.
    pub last_assistant: Option<String>,
    pub slack_candidates: Vec<SlackCandidate>,
    /// Newest title the harness wrote into the transcript; it supersedes the
    /// title read from the head, which covers only the first lines.
    #[serde(default)]
    pub title: Option<String>,
    pub skipped_lines: u32,
}

pub struct Context<'a> {
    /// Repository that bare numbers (`gh pr view 12`, `pr://12`) refer to.
    pub default_repo: Option<&'a str>,
    /// User messages come from the person, not from a parent agent.
    pub human: bool,
    /// The session's working directory, which relative paths resolve against.
    pub cwd: &'a str,
}

/// Reads `path` from the previous cursor when the file only grew, or from the
/// start when it is new or was rewritten.
pub fn scan(path: &Path, previous: Option<Facts>, ctx: &Context<'_>) -> io::Result<Facts> {
    scan_jsonl(path, previous, |facts, line, offset| {
        facts.take_line(line, offset, ctx);
    })
}

/// Incremental JSONL scanner shared across line-oriented agent transcripts.
pub(crate) fn scan_jsonl(
    path: &Path,
    previous: Option<Facts>,
    mut on_line: impl FnMut(&mut Facts, &[u8], u64),
) -> io::Result<Facts> {
    let file = File::open(path)?;
    let meta = file.metadata()?;
    let (dev, ino, size) = (meta.dev(), meta.ino(), meta.len());

    let mut facts = match previous {
        Some(previous)
            if previous.cursor.dev == dev
                && previous.cursor.ino == ino
                && previous.cursor.offset <= size =>
        {
            match tail_hash(&file, previous.cursor.offset) {
                Ok(hash) if hash == previous.cursor.tail_hash => previous,
                Ok(_) => Facts::default(),
                Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => Facts::default(),
                Err(err) => return Err(err),
            }
        }
        _ => Facts::default(),
    };
    facts.cursor.dev = dev;
    facts.cursor.ino = ino;

    let mut reader = BufReader::with_capacity(1 << 16, &file);
    let start_offset = facts.cursor.offset;
    reader.seek(SeekFrom::Start(start_offset))?;
    let mut offset = start_offset;
    let mut line = Vec::new();
    loop {
        match read_line(&mut reader, &mut line, LINE_BYTES)? {
            ReadLine::Ended(read) => {
                on_line(&mut facts, &line, offset);
                offset += read as u64;
            }
            ReadLine::TooLong { read, ended: true } => {
                facts.skipped_lines += 1;
                offset += read as u64;
            }
            // A line without its newline is still being written.
            ReadLine::Unended | ReadLine::TooLong { ended: false, .. } | ReadLine::End => break,
        }
    }
    facts.cursor.offset = offset;

    if offset != start_offset || facts.cursor.tail_hash.is_empty() {
        facts.cursor.tail_hash = tail_hash(&file, offset)?;
    }

    Ok(facts)
}

pub(crate) fn cursor_for_bytes(dev: u64, ino: u64, bytes: &[u8]) -> Cursor {
    let offset = bytes.len() as u64;
    let start = bytes.len().saturating_sub(TAIL_WINDOW as usize);

    Cursor {
        dev,
        ino,
        offset,
        tail_hash: hex(&Sha256::digest(&bytes[start..])),
    }
}

impl Cursor {
    pub(crate) fn matches_file(&self, file: &File, dev: u64, ino: u64, len: u64) -> bool {
        self.dev == dev
            && self.ino == ino
            && self.offset == len
            && tail_hash(file, len).is_ok_and(|hash| hash == self.tail_hash)
    }
}

fn tail_hash(file: &File, offset: u64) -> io::Result<String> {
    let start = offset.saturating_sub(TAIL_WINDOW);
    let len = (offset - start) as usize;
    let mut window = [0_u8; TAIL_WINDOW as usize];
    file.read_exact_at(&mut window[..len], start)?;
    Ok(hex(&Sha256::digest(&window[..len])))
}

impl Facts {
    fn take_line(&mut self, line: &[u8], offset: u64, ctx: &Context<'_>) {
        let Ok(entry) = serde_json::from_slice::<RawEntry>(line) else {
            self.skipped_lines += 1;
            return;
        };
        if entry.kind == "session" {
            let version = entry.version.unwrap_or(1);
            self.unsupported = version > SUPPORTED_SESSION_VERSION;

            if let Some(id) = entry.id.filter(|id| crate::object::is_valid_id(id)) {
                self.header = Some(Header {
                    id,
                    version,
                    cwd: entry.cwd.unwrap_or_default(),
                    created: entry.timestamp,
                    parent_session: entry.parent_session,
                    continuation_of: entry.continuation_of,
                });
            }
            return;
        }
        if self.unsupported {
            return;
        }

        let at = EntryMeta {
            entry_id: entry.id.as_deref().unwrap_or_default(),
            offset,
            at: entry.timestamp.as_deref(),
        };
        match entry.kind.as_str() {
            "message" => {
                if let Some(message) = &entry.message {
                    self.take_message(message, &at, ctx);
                }
            }
            "custom" => self.take_custom(entry.custom_type.as_deref(), entry.data.as_ref()),
            "model_usage" if entry.purpose.as_deref() == Some("recap") => {
                let reply = entry.completion.and_then(|c| c.reply).unwrap_or_default();
                if !reply.trim().is_empty() {
                    self.recap = Some(StampedText {
                        text: reply.trim().to_owned(),
                        at: entry.timestamp,
                    });
                }
            }
            _ => {}
        }
    }

    fn take_message(&mut self, message: &RawMessage, at: &EntryMeta<'_>, ctx: &Context<'_>) {
        match message.role.as_str() {
            "user" => {
                let text = message.content.texts().collect::<Vec<_>>().join("\n");
                self.ingest_user_text(&text, at, ctx);
            }
            "assistant" => {
                let stop_reason = message.stop_reason.clone().unwrap_or_default();
                if let RawContent::Blocks(blocks) = &message.content {
                    for block in blocks {
                        match block.kind.as_str() {
                            "text" => {
                                let text = block.text.as_deref().unwrap_or_default();
                                self.ingest_assistant_text(text, at);
                            }
                            // Calls in a turn that stopped for another
                            // reason never run.
                            "toolCall" if stop_reason == "toolUse" => {
                                let id = block.id.as_deref().unwrap_or_default();
                                let name = block.name.as_deref().unwrap_or_default();
                                self.tail
                                    .pending_tools
                                    .insert(id.to_owned(), name.to_owned());

                                if let Some(arguments) = &block.arguments {
                                    self.take_tool_call(id, name, arguments, at, ctx);
                                }
                            }
                            _ => {}
                        }
                    }
                } else {
                    for text in message.content.texts() {
                        self.ingest_assistant_text(text, at);
                    }
                }

                if stop_reason != "toolUse" {
                    self.tail.pending_tools.clear();
                    self.tail.approvals.clear();
                }

                self.tail.last = LastEvent::Assistant { stop_reason };
                self.tail.exit = None;
            }
            "toolResult" => {
                let call_id = message.tool_call_id.as_deref().unwrap_or_default();
                let texts: Vec<&str> = message.content.texts().collect();
                self.ingest_tool_result(call_id, &texts, message.is_error, at);
            }
            _ => {
                for text in message.content.texts() {
                    self.take_text(text, EdgeKind::Mentioned, at);
                }
            }
        }
    }

    pub(crate) fn ingest_user_text(&mut self, text: &str, at: &EntryMeta<'_>, ctx: &Context<'_>) {
        let kind = if ctx.human {
            EdgeKind::Pasted
        } else {
            EdgeKind::Mentioned
        };
        let found = refs::find(text);
        let prompt = text.trim();
        if ctx.human && !prompt.is_empty() {
            if self.first_prompt.is_none() {
                self.first_prompt = Some(clip(prompt, PROMPT_CHARS));
            }
            if self.recent_prompts.len() == RECENT_PROMPTS {
                self.recent_prompts.remove(0);
            }
            self.recent_prompts.push(clip(prompt, RECENT_PROMPT_CHARS));

            if refs::has_two_clock_lines(text) && self.slack_candidates.len() < MAX_CANDIDATES {
                let mut links: Vec<&ObjectKey> = found
                    .iter()
                    .map(|f| &f.key)
                    .filter(|key| matches!(key, ObjectKey::Slack { .. }))
                    .collect();
                links.sort();
                links.dedup();
                self.slack_candidates.push(SlackCandidate {
                    place: Sighting {
                        entry_id: at.entry_id.to_owned(),
                        offset: at.offset,
                        at: at.at.map(str::to_owned),
                        needle: String::new(),
                    },
                    link: match links.as_slice() {
                        [only] => Some((*only).clone()),
                        _ => None,
                    },
                });
            }
        }
        for found in found {
            self.add_edge(found.key, kind, found.hint, found.needle, found.anchor, at);
        }

        if let Some(ts) = at.at {
            self.last_user_at = Some(ts.to_owned());
        }

        self.tail.last = LastEvent::User;
        self.tail.exit = None;
    }

    pub(crate) fn ingest_assistant_text(&mut self, text: &str, at: &EntryMeta<'_>) {
        if !text.trim().is_empty() {
            self.last_assistant = Some(clip(text.trim(), ASSISTANT_CHARS));
        }
        self.take_text(text, EdgeKind::Mentioned, at);
    }

    pub(crate) fn ingest_tool_result(
        &mut self,
        call_id: &str,
        texts: &[&str],
        is_error: bool,
        at: &EntryMeta<'_>,
    ) {
        self.tail.pending_tools.remove(call_id);
        self.tail.approvals.remove(call_id);

        if let Some(paths) = self.pending_writes.remove(call_id) {
            if is_error {
                for path in paths {
                    let still_pending = self
                        .pending_writes
                        .values()
                        .any(|others| others.iter().any(|p| p == &path));

                    if !still_pending && !self.confirmed_writes.contains(&path) {
                        self.files_written.remove(&path);
                    }
                }
            } else {
                self.confirmed_writes.extend(paths);
            }
        }

        let mut awaited = self.pending_gh.remove(call_id);
        // A loop can open several pull requests in one call, so every
        // thread a successful create call prints for the first time
        // was created by it; one this transcript already knew was not.
        let creating = !is_error
            && matches!(
                awaited,
                Some(PendingGh {
                    intent: Intent::Create,
                    ..
                })
            );
        let awaited_hint = awaited.as_ref().and_then(|p| p.hint);
        for text in texts {
            for found in refs::find(text) {
                let is_thread = matches!(found.key, ObjectKey::GitHub { .. });
                let (kind, cmd_hint) = if is_thread && creating {
                    if self.edges.iter().any(|edge| edge.key == found.key) {
                        (EdgeKind::Mentioned, None)
                    } else {
                        (EdgeKind::Created, awaited_hint)
                    }
                } else {
                    // Otherwise the first thread printed is the one
                    // the command worked on.
                    match awaited.take_if(|_| is_thread) {
                        Some(PendingGh {
                            intent: Intent::Act,
                            hint,
                        }) if !is_error => (EdgeKind::Acted, hint),
                        Some(PendingGh { hint, .. }) => (EdgeKind::Viewed, hint),
                        None => (EdgeKind::Mentioned, None),
                    }
                };
                self.add_edge(
                    found.key,
                    kind,
                    found.hint.or(cmd_hint),
                    found.needle,
                    found.anchor,
                    at,
                );
            }
        }

        self.tail.last = LastEvent::ToolResult;
        self.tail.exit = None;
    }

    pub(crate) fn take_tool_call(
        &mut self,
        call_id: &str,
        name: &str,
        arguments: &serde_json::Value,
        at: &EntryMeta<'_>,
        ctx: &Context<'_>,
    ) {
        match name {
            "bash" | "Bash" | "run_command" | "run_shell_command" | "shell" | "shell_command"
            | "exec_command" => {
                let joined_cmd = arguments
                    .get("command")
                    .or_else(|| arguments.get("cmd"))
                    .and_then(|v| v.as_array())
                    .map(|parts| {
                        parts
                            .iter()
                            .filter_map(|p| p.as_str())
                            .map(shell_quote_arg)
                            .collect::<Vec<_>>()
                            .join(" ")
                    });
                let command = arguments
                    .get("command")
                    .or_else(|| arguments.get("CommandLine"))
                    .or_else(|| arguments.get("cmd"))
                    .and_then(|c| c.as_str())
                    .or(joined_cmd.as_deref())
                    .unwrap_or_default();
                let mut awaited: Option<(Intent, Option<KindHint>)> = None;
                for call in refs::gh_calls(command, ctx.default_repo) {
                    match call.target {
                        Some(key) => {
                            let kind = match call.intent {
                                Intent::Act => EdgeKind::Acted,
                                Intent::View | Intent::Create => EdgeKind::Viewed,
                            };
                            self.add_edge(key, kind, call.hint, call.needle, None, at);
                        }
                        None => {
                            let rank = |intent| match intent {
                                Intent::View => 0,
                                Intent::Act => 1,
                                Intent::Create => 2,
                            };
                            if awaited.is_none_or(|(held, _)| rank(call.intent) > rank(held)) {
                                awaited = Some((call.intent, call.hint));
                            }
                        }
                    }
                }
                if let Some((intent, hint)) = awaited {
                    self.pending_gh
                        .insert(call_id.to_owned(), PendingGh { intent, hint });
                }
                self.take_text(command, EdgeKind::Mentioned, at);
            }
            "read" | "Read" | "read_file" => {
                let path = arguments
                    .get("path")
                    .or_else(|| arguments.get("file_path"))
                    .or_else(|| arguments.get("Path"))
                    .or_else(|| arguments.get("absolute_path"))
                    .and_then(|p| p.as_str())
                    .unwrap_or_default();
                if let Some((key, hint)) = refs::internal_uri(path, ctx.default_repo) {
                    self.add_edge(key, EdgeKind::Viewed, Some(hint), path.to_owned(), None, at);
                }
                self.take_text(path, EdgeKind::Viewed, at);
            }
            "edit"
            | "write"
            | "Edit"
            | "MultiEdit"
            | "Write"
            | "NotebookEdit"
            | "edit_file"
            | "write_file"
            | "write_to_file"
            | "replace_file_content"
            | "multi_replace_file_content"
            | "replace"
            | "apply_patch" => {
                for path in written_paths(arguments) {
                    if let Some(resolved) = self.record_written_path(path, ctx.cwd)
                        && !call_id.is_empty()
                    {
                        self.pending_writes
                            .entry(call_id.to_owned())
                            .or_default()
                            .push(resolved);
                    }
                }

                self.take_value_text(arguments, EdgeKind::Mentioned, at);
            }
            _ => self.take_value_text(arguments, EdgeKind::Mentioned, at),
        }
    }

    fn take_value_text(&mut self, value: &serde_json::Value, kind: EdgeKind, at: &EntryMeta<'_>) {
        match value {
            serde_json::Value::String(s) => self.take_text(s, kind, at),
            serde_json::Value::Array(items) => {
                for item in items {
                    self.take_value_text(item, kind, at);
                }
            }
            serde_json::Value::Object(map) => {
                for v in map.values() {
                    self.take_value_text(v, kind, at);
                }
            }
            _ => {}
        }
    }

    pub(crate) fn record_written_path(&mut self, raw: &str, cwd: &str) -> Option<String> {
        if self.files_written.len() < MAX_FILES
            && let Some(path) = absolute(raw, cwd)
        {
            self.files_written.insert(path.clone());
            return Some(path);
        }

        None
    }

    fn take_custom(&mut self, custom_type: Option<&str>, data: Option<&serde_json::Value>) {
        let field = |name: &str| data.and_then(|d| d.get(name)).and_then(|v| v.as_str());
        match custom_type {
            Some("tool_approval_requested") => {
                if let Some(id) = field("toolCallId") {
                    self.tail.approvals.insert(id.to_owned());
                }
            }
            Some("tool_approval_resolved") => {
                if let Some(id) = field("toolCallId") {
                    self.tail.approvals.remove(id);
                }
            }
            Some("session_exit") => {
                self.tail.exit = Some(field("kind").unwrap_or("unknown").to_owned());
            }
            _ => {}
        }
    }

    pub(crate) fn take_text(&mut self, text: &str, kind: EdgeKind, at: &EntryMeta<'_>) {
        for found in refs::find(text) {
            self.add_edge(found.key, kind, found.hint, found.needle, found.anchor, at);
        }
    }

    pub(crate) fn add_edge(
        &mut self,
        key: ObjectKey,
        kind: EdgeKind,
        hint: Option<KindHint>,
        needle: String,
        anchor: Option<ObjectAnchor>,
        at: &EntryMeta<'_>,
    ) {
        let index = match self
            .edges
            .iter()
            .position(|e| e.kind == kind && e.key == key)
        {
            Some(index) => index,
            None => {
                self.edges.push(EdgeFacts {
                    key,
                    kind,
                    hint: None,
                    count: 0,
                    sightings: Vec::new(),
                    anchors: Vec::new(),
                    anchor_details: Vec::new(),
                });
                self.edges.len() - 1
            }
        };
        let edge = &mut self.edges[index];
        edge.hint = edge.hint.max(hint);
        edge.count += 1;
        if edge.sightings.len() < MAX_SIGHTINGS {
            edge.sightings.push(Sighting {
                entry_id: at.entry_id.to_owned(),
                offset: at.offset,
                at: at.at.map(str::to_owned),
                needle,
            });
        }
        if let Some(anchor) = anchor
            && edge.anchors.len() < MAX_ANCHORS
            && !edge.anchors.contains(&anchor.url)
        {
            edge.anchors.push(anchor.url.clone());
            edge.anchor_details.push(anchor);
        }
    }
}

pub(crate) struct EntryMeta<'a> {
    pub(crate) entry_id: &'a str,
    pub(crate) offset: u64,
    pub(crate) at: Option<&'a str>,
}

/// Cuts `text` to at most `max` characters.
pub fn clip(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((end, _)) => text[..end].to_owned(),
        None => text.to_owned(),
    }
}

fn shell_quote_arg(arg: &str) -> String {
    if arg.is_empty() {
        return "''".to_owned();
    }
    if arg.bytes().all(|b| {
        b.is_ascii_alphanumeric()
            || matches!(b, b'-' | b'_' | b'.' | b'/' | b':' | b'=' | b'@' | b'+')
    }) {
        return arg.to_owned();
    }
    format!("'{}'", arg.replace('\'', "'\"'\"'"))
}

/// The file paths an `edit` or `write` call names. `edit` takes either a
/// `path`/`Path`/`TargetFile`/`notebook_path` or an `input`/`patch` whose
/// sections start with `[PATH#TAG]` or Codex's `*** Update/Add/Delete/Move File: PATH`.
fn written_paths(arguments: &serde_json::Value) -> Vec<&str> {
    let field = |name: &str| arguments.get(name).and_then(|v| v.as_str());
    let mut paths: Vec<&str> = field("path")
        .or(field("file_path"))
        .or(field("Path"))
        .or(field("target_file"))
        .or(field("TargetFile"))
        .or(field("notebook_path"))
        .into_iter()
        .collect();
    if let Some(patch) = field("input")
        .or(field("patch"))
        .or_else(|| arguments.as_str())
    {
        paths.extend(patch.lines().filter_map(|line| {
            let trimmed = line.trim_end();
            if let Some(rest) = trimmed
                .strip_prefix("*** Update File: ")
                .or_else(|| trimmed.strip_prefix("*** Add File: "))
                .or_else(|| trimmed.strip_prefix("*** Delete File: "))
                .or_else(|| trimmed.strip_prefix("*** Move to: "))
            {
                return Some(rest.trim());
            }
            let (path, tag) = trimmed
                .strip_prefix('[')?
                .strip_suffix(']')?
                .rsplit_once('#')?;
            (tag.len() == 4 && tag.bytes().all(|b| b.is_ascii_alphanumeric())).then_some(path)
        }));
    }
    paths
}

/// `raw` as an absolute path with `.` and `..` resolved by name. Internal
/// URLs such as `local://notes.md` are not files; relative paths without an
/// absolute `cwd` and other-user `~user` paths are ignored.
fn absolute(raw: &str, cwd: &str) -> Option<String> {
    if raw.is_empty() || raw.contains("://") {
        return None;
    }
    let joined = if raw.starts_with('/') {
        PathBuf::from(raw)
    } else if raw == "~" {
        std::env::home_dir().filter(|h| h.is_absolute())?
    } else if let Some(rest) = raw.strip_prefix("~/") {
        let home = std::env::home_dir().filter(|h| h.is_absolute())?;
        home.join(rest.trim_start_matches('/'))
    } else if raw.starts_with('~') {
        return None;
    } else {
        let base = Path::new(cwd);
        if !base.is_absolute() {
            return None;
        }
        base.join(raw)
    };
    let mut resolved = PathBuf::new();
    for part in joined.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            other => resolved.push(other),
        }
    }
    resolved.to_str().map(str::to_owned)
}

/// One entry rendered as text, for the evidence view.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryText {
    pub role: String,
    pub at: Option<String>,
    pub text: String,
    /// The entry was longer than [`ENTRY_TEXT_MAX`] bytes.
    pub truncated: bool,
}

#[derive(Debug)]
pub enum EvidenceError {
    /// The entry is no longer in the transcript, which was rewritten.
    Unavailable,
    Io(io::Error),
}

impl fmt::Display for EvidenceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EvidenceError::Unavailable => write!(f, "the entry is no longer in the transcript"),
            EvidenceError::Io(err) => write!(f, "{err}"),
        }
    }
}

/// Reads the entry a sighting points at. The recorded offset is tried first;
/// a transcript rewritten since the scan is searched for the entry id.
pub fn read_entry(path: &Path, sighting: &Sighting) -> Result<EntryText, EvidenceError> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Err(EvidenceError::Unavailable);
        }
        Err(err) => return Err(EvidenceError::Io(err)),
    };
    let mut reader = BufReader::with_capacity(1 << 16, &file);
    let mut line = Vec::new();
    let parse_at = |reader: &mut BufReader<&File>, line: &mut Vec<u8>| {
        match read_line(reader, line, LINE_BYTES).map_err(EvidenceError::Io)? {
            ReadLine::Ended(_) | ReadLine::Unended => {}
            ReadLine::TooLong { .. } => return Ok(Some(None)),
            ReadLine::End => return Ok(None),
        }

        // Most lines are not the entry: prefilter raw bytes, then tell by the
        // id alone before parsing the whole line.
        let id = sighting.entry_id.as_str();

        if !id.is_empty()
            && let Ok(text) = std::str::from_utf8(line)
            && !text.contains(id)
            && !text.contains("\\u")
        {
            return Ok(Some(None));
        }

        let wanted = serde_json::from_slice::<EntryId>(line)
            .is_ok_and(|entry| entry.id.as_deref() == Some(id));
        let entry = wanted
            .then(|| serde_json::from_slice::<RawEntry>(line).ok())
            .flatten();
        Ok::<_, EvidenceError>(Some(entry))
    };
    reader
        .seek(SeekFrom::Start(sighting.offset))
        .map_err(EvidenceError::Io)?;
    if let Some(Some(entry)) = parse_at(&mut reader, &mut line)? {
        return Ok(render(entry));
    }

    if sighting.offset != 0 {
        reader.seek(SeekFrom::Start(0)).map_err(EvidenceError::Io)?;
    }

    while let Some(candidate) = parse_at(&mut reader, &mut line)? {
        if let Some(entry) = candidate {
            return Ok(render(entry));
        }
    }
    Err(EvidenceError::Unavailable)
}

/// The id of a transcript line, read without parsing the rest.
#[derive(Deserialize)]
struct EntryId<'a> {
    #[serde(borrow)]
    id: Option<std::borrow::Cow<'a, str>>,
}

/// What [`read_line`] read.
pub(crate) enum ReadLine {
    /// The buffer holds a line and its newline, this many bytes.
    Ended(usize),
    /// The buffer holds the last bytes of the input, which have no newline.
    Unended,
    /// A line longer than the limit was read past and not kept; the buffer
    /// is empty. `ended` says whether its newline was reached.
    TooLong { read: usize, ended: bool },
    /// Nothing is left to read.
    End,
}

/// Reads the next line of `reader` into `line`, keeping at most `max`
/// bytes of it, so that one long line cannot grow the buffer without bound.
pub(crate) fn read_line(
    reader: &mut impl BufRead,
    line: &mut Vec<u8>,
    max: usize,
) -> io::Result<ReadLine> {
    line.clear();
    let mut read = 0;
    let mut too_long = false;
    loop {
        let available = match reader.fill_buf() {
            Ok(available) => available,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        };
        if available.is_empty() {
            return Ok(match (read, too_long) {
                (0, _) => ReadLine::End,
                (read, true) => ReadLine::TooLong { read, ended: false },
                (_, false) => ReadLine::Unended,
            });
        }
        let (used, ended) = match available.iter().position(|&byte| byte == b'\n') {
            Some(newline) => (newline + 1, true),
            None => (available.len(), false),
        };
        if !too_long && line.len() + used > max {
            too_long = true;
            line.clear();
        }
        if !too_long {
            line.extend_from_slice(&available[..used]);
        }
        reader.consume(used);
        read += used;
        if ended {
            return Ok(if too_long {
                ReadLine::TooLong { read, ended: true }
            } else {
                ReadLine::Ended(read)
            });
        }
    }
}

fn render(entry: RawEntry) -> EntryText {
    let mut text = String::new();
    let mut role = entry.kind.clone();
    if let Some(message) = &entry.message {
        role.clone_from(&message.role);
        if let Some(tool) = &message.tool_name {
            text.push_str(&format!("[{tool} result]\n"));
        }
        match &message.content {
            RawContent::Empty => {}
            RawContent::Text(body) => text.push_str(body),
            RawContent::Blocks(blocks) => {
                for block in blocks {
                    match block.kind.as_str() {
                        "text" => text.push_str(block.text.as_deref().unwrap_or_default()),
                        "toolCall" => {
                            let arguments = block
                                .arguments
                                .as_ref()
                                .and_then(|a| serde_json::to_string_pretty(a).ok())
                                .unwrap_or_default();
                            text.push_str(&format!(
                                "[{} call]\n{arguments}",
                                block.name.as_deref().unwrap_or_default()
                            ));
                        }
                        _ => continue,
                    }
                    text.push('\n');
                }
            }
        }
    }
    let (text, truncated) = cap_entry_text(text);
    EntryText {
        role,
        at: entry.timestamp,
        text,
        truncated,
    }
}

pub(crate) fn cap_entry_text(mut text: String) -> (String, bool) {
    let truncated = text.len() > ENTRY_TEXT_MAX;
    if truncated {
        let mut end = ENTRY_TEXT_MAX;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
    (text, truncated)
}

/// The title omp keeps in the fixed-width slot that starts current files.
pub fn slot_title(first_line: &[u8]) -> Option<String> {
    let entry = serde_json::from_slice::<RawEntry>(first_line).ok()?;
    (entry.kind == "title").then_some(entry.title).flatten()
}

/// The session header, when `line` is one.
pub fn header(line: &[u8]) -> Option<Header> {
    let mut facts = Facts::default();
    facts.take_line(
        line,
        0,
        &Context {
            default_repo: None,
            human: true,
            cwd: "",
        },
    );
    facts.header
}

/// One transcript line, with the documented fields this tool reads.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawEntry {
    #[serde(rename = "type")]
    pub(crate) kind: String,
    pub(crate) id: Option<String>,
    pub(crate) timestamp: Option<String>,
    version: Option<u32>,
    cwd: Option<String>,
    parent_session: Option<String>,
    continuation_of: Option<String>,
    title: Option<String>,
    pub(crate) message: Option<RawMessage>,
    custom_type: Option<String>,
    data: Option<serde_json::Value>,
    purpose: Option<String>,
    completion: Option<RawCompletion>,
}

#[derive(Deserialize)]
struct RawCompletion {
    reply: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawMessage {
    pub(crate) role: String,
    #[serde(default)]
    pub(crate) content: RawContent,
    pub(crate) tool_call_id: Option<String>,
    tool_name: Option<String>,
    pub(crate) stop_reason: Option<String>,
    #[serde(default)]
    pub(crate) is_error: bool,
}

#[derive(Deserialize)]
pub(crate) struct RawBlock {
    #[serde(rename = "type", default)]
    pub(crate) kind: String,
    pub(crate) text: Option<String>,
    pub(crate) id: Option<String>,
    pub(crate) name: Option<String>,
    pub(crate) arguments: Option<serde_json::Value>,
}

#[derive(Default)]
pub(crate) enum RawContent {
    #[default]
    Empty,
    Text(String),
    Blocks(Vec<RawBlock>),
}

impl RawContent {
    pub(crate) fn texts(&self) -> impl Iterator<Item = &str> {
        let (whole, blocks) = match self {
            RawContent::Empty => (None, &[][..]),
            RawContent::Text(text) => (Some(text.as_str()), &[][..]),
            RawContent::Blocks(blocks) => (None, blocks.as_slice()),
        };
        whole.into_iter().chain(
            blocks
                .iter()
                .filter(|b| b.kind == "text")
                .filter_map(|b| b.text.as_deref()),
        )
    }
}

// Message content is a string or a block list. An untagged enum would buffer
// megabyte tool results before choosing; this visitor reads either directly.
impl<'de> Deserialize<'de> for RawContent {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ContentVisitor;
        impl<'de> Visitor<'de> for ContentVisitor {
            type Value = RawContent;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a string or a list of content blocks")
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<RawContent, E> {
                Ok(RawContent::Text(v.to_owned()))
            }
            fn visit_string<E: de::Error>(self, v: String) -> Result<RawContent, E> {
                Ok(RawContent::Text(v))
            }
            fn visit_unit<E: de::Error>(self) -> Result<RawContent, E> {
                Ok(RawContent::Empty)
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<RawContent, A::Error> {
                let mut blocks = Vec::new();
                while let Some(block) = seq.next_element::<RawBlock>()? {
                    blocks.push(block);
                }
                Ok(RawContent::Blocks(blocks))
            }
        }
        deserializer.deserialize_any(ContentVisitor)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use serde_json::json;

    use super::*;

    struct Rng(u64);
    impl Rng {
        fn next(&mut self, bound: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % bound as u64) as usize
        }
    }

    fn random_line(rng: &mut Rng, n: usize) -> String {
        let url = format!("https://github.com/acme/widgets/pull/{}", rng.next(6));
        let entry = match rng.next(8) {
            0 => {
                json!({"type": "message", "id": format!("u{n}"), "timestamp": format!("2026-01-01T00:00:{:02}.000Z", n % 60),
                "message": {"role": "user", "content": format!("look at {url} please")}})
            }
            1 => json!({"type": "message", "id": format!("a{n}"),
                "message": {"role": "assistant", "stopReason": "toolUse", "content": [
                    {"type": "text", "text": "on it"},
                    {"type": "toolCall", "id": format!("c{}", rng.next(4)), "name": "bash",
                     "arguments": {"command": if rng.next(2) == 0 { "gh pr create --fill".to_owned() } else { format!("gh pr merge {}", rng.next(6)) }}}]}}),
            2 => json!({"type": "message", "id": format!("r{n}"),
                "message": {"role": "toolResult", "toolCallId": format!("c{}", rng.next(4)), "toolName": "bash",
                    "isError": rng.next(5) == 0, "content": [{"type": "text", "text": format!("{url}\nsee also https://acme.slack.com/archives/C01/p1700000000123456")}]}}),
            3 => json!({"type": "message", "id": format!("s{n}"),
                "message": {"role": "assistant", "stopReason": "stop", "content": [{"type": "text", "text": "done é漢"}]}}),
            4 => {
                json!({"type": "custom", "id": format!("x{n}"), "customType": "tool_approval_requested",
                "data": {"toolCallId": format!("c{}", rng.next(4))}})
            }
            5 => json!({"type": "model_usage", "id": format!("m{n}"), "purpose": "recap",
                "timestamp": "2026-01-01T00:00:30.000Z", "completion": {"reply": format!("recap {n}")}}),
            6 => {
                json!({"type": "custom", "id": format!("e{n}"), "customType": "session_exit", "data": {"kind": "signal"}})
            }
            _ => return "{not json".to_owned(),
        };
        entry.to_string()
    }

    #[test]
    fn incremental_scans_equal_one_full_scan_for_any_split_of_appends() {
        let ctx = Context {
            default_repo: Some("acme/widgets"),
            human: true,
            cwd: "/w",
        };
        let mut rng = Rng(0x5eed_1234_abcd_ef01);
        for _ in 0..40 {
            let mut content = json!({"type": "session", "version": 3, "id": "s1", "cwd": "/w"})
                .to_string()
                + "\n";
            for n in 0..rng.next(60) {
                content.push_str(&random_line(&mut rng, n));
                content.push('\n');
            }
            let bytes = content.as_bytes();
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("t.jsonl");
            let mut file = File::create(&path).unwrap();
            let mut written = 0;
            let mut facts = None;
            while written < bytes.len() {
                // Cuts fall anywhere, including inside a line.
                let chunk = 1 + rng.next(700).min(bytes.len() - written - 1);
                file.write_all(&bytes[written..written + chunk]).unwrap();
                file.flush().unwrap();
                written += chunk;
                facts = Some(scan(&path, facts, &ctx).unwrap());
            }
            let full = scan(&path, None, &ctx).unwrap();
            assert_eq!(facts.unwrap(), full);
            assert_eq!(full.cursor.offset, bytes.len() as u64);
        }
    }

    #[test]
    fn a_rewritten_file_is_read_from_the_start() {
        let ctx = Context {
            default_repo: None,
            human: true,
            cwd: "/w",
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        let line = |text: &str| {
            json!({"type": "message", "id": "u1", "message": {"role": "user", "content": text}})
                .to_string()
                + "\n"
        };
        std::fs::write(
            &path,
            line("https://github.com/a/b/pull/1 and some padding"),
        )
        .unwrap();
        let first = scan(&path, None, &ctx).unwrap();
        assert_eq!(first.edges.len(), 1);
        // Same inode, longer content, but the bytes before the cursor changed.
        std::fs::write(
            &path,
            line("https://github.com/a/b/pull/2 and other padding") + &line("more"),
        )
        .unwrap();
        let second = scan(&path, Some(first), &ctx).unwrap();
        let keys: Vec<String> = second.edges.iter().map(|e| e.key.canonical()).collect();
        assert_eq!(keys, ["a/b#2"]);
    }

    #[test]
    fn a_line_past_the_limit_is_passed_over_and_what_follows_is_read() {
        let ctx = Context {
            default_repo: None,
            human: true,
            cwd: "/w",
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        let user = |id: &str, text: &str| {
            json!({"type": "message", "id": id, "message": {"role": "user", "content": text}})
                .to_string()
        };
        let huge = user(
            "u1",
            &format!("https://github.com/a/b/pull/1 {}", "x".repeat(LINE_BYTES)),
        );
        // While the long line is still being written, the scan waits for it.
        std::fs::write(&path, &huge).unwrap();
        let waiting = scan(&path, None, &ctx).unwrap();
        assert_eq!((waiting.cursor.offset, waiting.skipped_lines), (0, 0));

        std::fs::write(
            &path,
            format!("{huge}\n{}\n", user("u2", "https://github.com/a/b/pull/2")),
        )
        .unwrap();
        let facts = scan(&path, Some(waiting), &ctx).unwrap();
        let keys: Vec<String> = facts.edges.iter().map(|e| e.key.canonical()).collect();
        assert_eq!(keys, ["a/b#2"]);
        assert_eq!(facts.skipped_lines, 1);
        assert_eq!(facts.cursor.offset, std::fs::metadata(&path).unwrap().len());
    }

    #[test]
    fn written_paths_expand_tilde_and_skip_relative_without_cwd() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        let write_call = |id: &str, file_path: &str| {
            json!({
                "type": "message",
                "id": id,
                "message": {
                    "role": "assistant",
                    "stopReason": "toolUse",
                    "content": [{
                        "type": "toolCall",
                        "id": format!("c-{id}"),
                        "name": "write",
                        "arguments": {"path": file_path}
                    }]
                }
            })
            .to_string()
                + "\n"
        };
        let content = write_call("1", "~/plans/../plans/design.md")
            + &write_call("2", "~otheruser/secret.md")
            + &write_call("3", "relative/notes.md")
            + &write_call("4", "/abs/dir/../file.rs")
            + &write_call("5", "local://notes.md");
        std::fs::write(&path, content).unwrap();

        let no_cwd = scan(
            &path,
            None,
            &Context {
                default_repo: None,
                human: true,
                cwd: "",
            },
        )
        .unwrap();
        let home = std::env::home_dir().expect("HOME must be set in test environment");
        let expected_tilde = home.join("plans/design.md").to_str().unwrap().to_owned();
        assert!(no_cwd.files_written.contains(&expected_tilde));
        assert!(no_cwd.files_written.contains("/abs/file.rs"));
        assert!(!no_cwd.files_written.contains("relative/notes.md"));
        assert!(!no_cwd.files_written.contains("~otheruser/secret.md"));
        assert_eq!(no_cwd.files_written.len(), 2);

        let with_cwd = scan(
            &path,
            None,
            &Context {
                default_repo: None,
                human: true,
                cwd: "/work/repo",
            },
        )
        .unwrap();
        assert!(
            with_cwd
                .files_written
                .contains("/work/repo/relative/notes.md")
        );
        assert!(with_cwd.files_written.contains(&expected_tilde));
        assert!(with_cwd.files_written.contains("/abs/file.rs"));
        assert_eq!(with_cwd.files_written.len(), 3);
    }

    #[test]
    fn aborted_tool_calls_do_not_record_side_effects_and_stop_clears_pending_tools() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        let lines = [
            json!({"type": "session", "version": 3, "id": "s1", "cwd": "/w"}),
            json!({
                "type": "message",
                "id": "a1",
                "message": {
                    "role": "assistant",
                    "stopReason": "toolUse",
                    "content": [{
                        "type": "toolCall",
                        "id": "c1",
                        "name": "bash",
                        "arguments": {"command": "echo hi"}
                    }]
                }
            }),
            json!({
                "type": "custom",
                "id": "x1",
                "customType": "tool_approval_requested",
                "data": {"toolCallId": "c1"}
            }),
            // Aborted turn with a toolCall that never ran must not record
            // written files or gh intents, and must clear prior orphaned
            // pending tools.
            json!({
                "type": "message",
                "id": "a2",
                "message": {
                    "role": "assistant",
                    "stopReason": "aborted",
                    "content": [{
                        "type": "toolCall",
                        "id": "c2",
                        "name": "write",
                        "arguments": {"path": "/w/never_written.rs"}
                    }]
                }
            }),
        ];
        let body: String = lines.iter().map(|l| format!("{l}\n")).collect();
        std::fs::write(&path, body).unwrap();
        let ctx = Context {
            default_repo: None,
            human: true,
            cwd: "/w",
        };
        let facts = scan(&path, None, &ctx).unwrap();
        assert!(facts.files_written.is_empty());
        assert!(facts.tail.pending_tools.is_empty());
        assert!(facts.tail.approvals.is_empty());
        assert_eq!(
            facts.tail.last,
            LastEvent::Assistant {
                stop_reason: "aborted".to_owned()
            }
        );
    }

    #[test]
    fn failed_write_tool_result_retracts_unconfirmed_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        let lines = [
            json!({"type": "session", "version": 3, "id": "s1", "cwd": "/w"}),
            json!({
                "type": "message",
                "id": "a1",
                "message": {
                    "role": "assistant",
                    "stopReason": "toolUse",
                    "content": [
                        {
                            "type": "toolCall",
                            "id": "c1",
                            "name": "write",
                            "arguments": {"path": "/w/denied.md"}
                        },
                        {
                            "type": "toolCall",
                            "id": "c2",
                            "name": "write",
                            "arguments": {"path": "/w/ok.md"}
                        }
                    ]
                }
            }),
            json!({
                "type": "message",
                "id": "r1",
                "message": {
                    "role": "toolResult",
                    "toolCallId": "c1",
                    "isError": true,
                    "content": [{"type": "text", "text": "permission denied"}]
                }
            }),
            json!({
                "type": "message",
                "id": "r2",
                "message": {
                    "role": "toolResult",
                    "toolCallId": "c2",
                    "isError": false,
                    "content": [{"type": "text", "text": "written"}]
                }
            }),
        ];
        let body: String = lines.iter().map(|l| format!("{l}\n")).collect();
        std::fs::write(&path, body).unwrap();
        let ctx = Context {
            default_repo: None,
            human: true,
            cwd: "/w",
        };
        let facts = scan(&path, None, &ctx).unwrap();
        assert!(!facts.files_written.contains("/w/denied.md"));
        assert!(facts.files_written.contains("/w/ok.md"));
    }
}

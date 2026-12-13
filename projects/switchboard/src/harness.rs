//! Multi-harness session discovery, liveness, transcript scanning,
//! conversation reading, and sighting evidence.
//!
//! `omp` and `pi` use Switchboard's native v3 JSONL reader in `transcript.rs`
//! and `conversation.rs`. Claude Code, Antigravity CLI, Gemini CLI, and Codex
//! map their on-disk transcripts onto the same [`Facts`], [`Conversation`],
//! and [`EntryText`] types without ever writing to their directories.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::conversation::{
    Conversation, RESULT_CHARS, STEPS, Step, TEXT_CHARS, Turn, text_step, tool_use,
};
use crate::object::hex;
use crate::run::run;
use crate::transcript::{
    Context, EntryText, EvidenceError, Facts, Header, LINE_BYTES, Line, Place, ReplyEnd, Sighting,
    Tally, TurnFailure, cap_entry_text, clip, code_status, failure_message, full_cursor, read_line,
    scan_jsonl,
};

const HEAD_LIMIT: u64 = 2 << 20;
/// Providers named in spend and failures, after omp's names where it has
/// one.
const CLAUDE_PROVIDER: &str = "anthropic";
const AGY_PROVIDER: &str = "antigravity-cli";
const GEMINI_PROVIDER: &str = "google-gemini-cli";
const HEAD_LINES: usize = 64;
/// Bytes read from the end of a non-omp JSONL transcript at first, doubled
/// until enough complete turns are gathered.
const CONV_TAIL_CHUNK: u64 = 1 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HarnessKind {
    Omp,
    Pi,
    Claude,
    #[serde(rename = "agy")]
    Antigravity,
    Gemini,
    Codex,
}

impl HarnessKind {
    /// Formats a harness-local session id into Switchboard's graph id.
    /// `omp` and `pi` keep bare ids for compatibility with `extension.sock`.
    pub fn format_id(self, raw_id: &str) -> String {
        match self {
            HarnessKind::Omp | HarnessKind::Pi => raw_id.to_owned(),
            HarnessKind::Claude => format!("claude:{raw_id}"),
            HarnessKind::Antigravity => format!("agy:{raw_id}"),
            HarnessKind::Gemini => format!("gemini:{raw_id}"),
            HarnessKind::Codex => format!("codex:{raw_id}"),
        }
    }

    pub fn raw_id(self, id: &str) -> &str {
        match self {
            HarnessKind::Omp => id.strip_prefix("omp:").unwrap_or(id),
            HarnessKind::Pi => id.strip_prefix("pi:").unwrap_or(id),
            HarnessKind::Claude => id.strip_prefix("claude:").unwrap_or(id),
            HarnessKind::Antigravity => id.strip_prefix("agy:").unwrap_or(id),
            HarnessKind::Gemini => id.strip_prefix("gemini:").unwrap_or(id),
            HarnessKind::Codex => id.strip_prefix("codex:").unwrap_or(id),
        }
    }

    /// CLI command that resumes this session in a terminal, when supported.
    pub fn resume_command(self, id: &str) -> Option<String> {
        let raw = self.raw_id(id);
        match self {
            HarnessKind::Omp => Some(format!("omp --resume {raw}")),
            HarnessKind::Pi => None,
            HarnessKind::Claude => Some(format!("claude --resume {raw}")),
            HarnessKind::Antigravity => Some(format!("agy resume {raw}")),
            HarnessKind::Gemini => Some(format!("gemini --resume {raw}")),
            HarnessKind::Codex => Some(format!("codex resume {raw}")),
        }
    }

    pub fn supports_acp_resume(self) -> bool {
        matches!(
            self,
            HarnessKind::Omp | HarnessKind::Antigravity | HarnessKind::Gemini | HarnessKind::Claude
        )
    }
}

/// How Switchboard can talk to a session right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ControlMode {
    /// Spawned, resumed or forked directly under Switchboard's ACP client.
    AcpHosted,
    /// Open in a terminal and connected over `extension.sock`.
    BridgeAttached,
    /// Closed on disk, ready to wake or fork over ACP on reply.
    ResumableViaAcp,
    /// Open in an external terminal without a socket bridge; can fork over ACP.
    ExternalLiveTui,
    /// Historical or read-only transcript.
    ReadOnly,
}

impl ControlMode {
    pub fn classify(
        harness: HarnessKind,
        live: bool,
        acp_hosted: bool,
        bridge_attached: bool,
        unsupported: bool,
    ) -> ControlMode {
        if unsupported {
            return ControlMode::ReadOnly;
        }
        if acp_hosted {
            ControlMode::AcpHosted
        } else if bridge_attached {
            ControlMode::BridgeAttached
        } else if live {
            ControlMode::ExternalLiveTui
        } else if harness.supports_acp_resume() {
            ControlMode::ResumableViaAcp
        } else {
            ControlMode::ReadOnly
        }
    }
}

/// Metadata sidecars loaded once per discovery pass for a harness root.
#[derive(Clone, Debug, Default)]
pub struct RootIndex {
    /// Antigravity `conversationId -> workspace` from `history.jsonl`.
    agy_workspaces: HashMap<String, String>,
    /// Gemini bucket name (`slug` or `sha256(cwd)`) -> `cwd` from `projects.json`.
    gemini_projects: HashMap<String, String>,
}

impl RootIndex {
    pub fn load(harness: HarnessKind, base: &Path) -> RootIndex {
        match harness {
            HarnessKind::Antigravity => RootIndex {
                agy_workspaces: load_agy_workspaces(&base.join("history.jsonl")),
                gemini_projects: HashMap::new(),
            },
            HarnessKind::Gemini => RootIndex {
                agy_workspaces: HashMap::new(),
                gemini_projects: load_gemini_projects(base),
            },
            _ => RootIndex::default(),
        }
    }
}

fn load_agy_workspaces(history_path: &Path) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Ok(file) = File::open(history_path) else {
        return map;
    };
    let reader = BufReader::new(file);
    for line in reader.lines().map_while(Result::ok) {
        let Ok(val) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if let (Some(id), Some(ws)) = (
            val.get("conversationId").and_then(Value::as_str),
            val.get("workspace").and_then(Value::as_str),
        ) && !ws.is_empty()
        {
            map.insert(id.to_owned(), ws.to_owned());
        }
    }
    map
}

fn load_gemini_projects(base: &Path) -> HashMap<String, String> {
    let mut map = HashMap::new();
    if let Ok(raw) = fs::read_to_string(base.join("projects.json"))
        && let Ok(val) = serde_json::from_str::<Value>(&raw)
        && let Some(projects) = val.get("projects").and_then(Value::as_object)
    {
        for (cwd, slug) in projects {
            if let Some(slug) = slug.as_str() {
                map.insert(slug.to_owned(), cwd.clone());
            }
            let hash = hex(&Sha256::digest(cwd.as_bytes()));
            map.insert(hash, cwd.clone());
        }
    }
    if let Ok(entries) = fs::read_dir(base.join("tmp")) {
        for entry in entries.flatten() {
            let root_file = entry.path().join(".project_root");
            if let Ok(cwd) = fs::read_to_string(root_file) {
                let cwd = cwd.trim();
                if !cwd.is_empty()
                    && let Some(bucket) = entry.file_name().to_str()
                {
                    map.insert(bucket.to_owned(), cwd.to_owned());
                }
            }
        }
    }
    map
}

/// Lists top-level transcript files for non-omp harnesses.
pub fn session_files(harness: HarnessKind, sessions_dir: &Path) -> Vec<(PathBuf, SystemTime, u64)> {
    let mut out = Vec::new();
    match harness {
        HarnessKind::Omp | HarnessKind::Pi => {}
        HarnessKind::Claude => {
            let Ok(buckets) = fs::read_dir(sessions_dir) else {
                return out;
            };
            for bucket in buckets.flatten() {
                let Ok(entries) = fs::read_dir(bucket.path()) else {
                    continue;
                };
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.extension().is_some_and(|ext| ext == "jsonl") {
                        push_file(&mut out, path);
                    }
                }
            }
        }
        HarnessKind::Antigravity => {
            let Ok(convs) = fs::read_dir(sessions_dir) else {
                return out;
            };
            for conv in convs.flatten() {
                let path = conv.path().join(".system_generated/logs/transcript.jsonl");
                push_file(&mut out, path);
            }
        }
        HarnessKind::Gemini => {
            let Ok(buckets) = fs::read_dir(sessions_dir) else {
                return out;
            };
            for bucket in buckets.flatten() {
                let chats = bucket.path().join("chats");
                let Ok(entries) = fs::read_dir(chats) else {
                    continue;
                };
                for entry in entries.flatten() {
                    let path = entry.path();
                    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                        continue;
                    };
                    if !name.starts_with("session-") {
                        continue;
                    }
                    // Resuming a legacy `.json` session copies it into a
                    // `.jsonl` beside it and writes only there from then on.
                    let current = name.ends_with(".jsonl")
                        || (name.ends_with(".json") && !path.with_extension("jsonl").exists());
                    if current {
                        push_file(&mut out, path);
                    }
                }
            }
        }
        HarnessKind::Codex => {
            walk_jsonl(sessions_dir, 4, &mut out);
        }
    }
    out
}

fn walk_jsonl(dir: &Path, depth: usize, out: &mut Vec<(PathBuf, SystemTime, u64)>) {
    if depth == 0 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_dir() {
            walk_jsonl(&path, depth - 1, out);
        } else if ft.is_file() && path.extension().is_some_and(|ext| ext == "jsonl") {
            push_file(out, path);
        }
    }
}

fn push_file(out: &mut Vec<(PathBuf, SystemTime, u64)>, path: PathBuf) {
    let Ok(meta) = fs::metadata(&path) else {
        return;
    };
    if !meta.is_file() {
        return;
    }
    out.push((
        path,
        meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
        meta.len(),
    ));
}

/// Reads the session header and optional custom title for non-omp harnesses.
pub fn read_head(
    harness: HarnessKind,
    path: &Path,
    index: &RootIndex,
) -> io::Result<Option<(Header, Option<String>)>> {
    match harness {
        HarnessKind::Omp | HarnessKind::Pi => Ok(None),
        HarnessKind::Claude => read_claude_head(path),
        HarnessKind::Antigravity => read_agy_head(path, index),
        HarnessKind::Gemini => read_gemini_head(path, index),
        HarnessKind::Codex => read_codex_head(path),
    }
}

fn read_claude_head(path: &Path) -> io::Result<Option<(Header, Option<String>)>> {
    let reader = BufReader::new(File::open(path)?.take(HEAD_LIMIT));
    let mut session_id: Option<String> = None;
    let mut cwd: Option<String> = None;
    let mut created: Option<String> = None;
    let mut title: Option<String> = None;
    for line in reader.lines().take(HEAD_LINES) {
        let line = line?;
        let Ok(val) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if val.get("isSidechain").and_then(Value::as_bool) == Some(true) {
            return Ok(None);
        }
        if val.get("type").and_then(Value::as_str) == Some("custom-title")
            && let Some(custom) = val.get("customTitle").and_then(Value::as_str)
            && !custom.trim().is_empty()
        {
            title = Some(custom.trim().to_owned());
        }
        if session_id.is_none() {
            session_id = val
                .get("sessionId")
                .and_then(Value::as_str)
                .map(str::to_owned);
        }
        if cwd.is_none() {
            cwd = val.get("cwd").and_then(Value::as_str).map(str::to_owned);
        }
        if created.is_none() {
            created = val
                .get("timestamp")
                .and_then(Value::as_str)
                .map(str::to_owned);
        }
    }
    let Some(raw_id) = session_id else {
        return Ok(None);
    };
    Ok(Some((
        Header {
            id: HarnessKind::Claude.format_id(&raw_id),
            version: 1,
            cwd: cwd.unwrap_or_default(),
            created,
            parent_session: None,
            continuation_of: None,
        },
        title,
    )))
}

fn read_agy_head(path: &Path, index: &RootIndex) -> io::Result<Option<(Header, Option<String>)>> {
    // Path shape: `<base>/brain/<conv-id>/.system_generated/logs/transcript.jsonl`.
    let Some(conv_id) = path
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .and_then(Path::file_name)
        .and_then(|n| n.to_str())
    else {
        return Ok(None);
    };
    let mut reader = BufReader::new(File::open(path)?.take(HEAD_LIMIT));
    let mut first = String::new();
    let read = reader.read_line(&mut first)?;
    if read == 0 {
        return Ok(None);
    }
    let created = serde_json::from_str::<Value>(&first).ok().and_then(|v| {
        v.get("created_at")
            .and_then(Value::as_str)
            .map(str::to_owned)
    });
    let cwd = index
        .agy_workspaces
        .get(conv_id)
        .cloned()
        .unwrap_or_default();
    Ok(Some((
        Header {
            id: HarnessKind::Antigravity.format_id(conv_id),
            version: 1,
            cwd,
            created,
            parent_session: None,
            continuation_of: None,
        },
        None,
    )))
}

fn read_gemini_head(
    path: &Path,
    index: &RootIndex,
) -> io::Result<Option<(Header, Option<String>)>> {
    // Path shape: `<base>/tmp/<bucket>/chats/session-*.json[l]`.
    let bucket = path
        .parent()
        .and_then(Path::parent)
        .and_then(Path::file_name)
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    let raw = if is_gemini_jsonl(path) {
        // A `.jsonl` session opens with its metadata record.
        let mut reader = BufReader::new(File::open(path)?.take(HEAD_LIMIT));
        let mut first = Vec::new();
        reader.read_until(b'\n', &mut first)?;
        first
    } else {
        fs::read(path)?
    };
    let Ok(meta) = serde_json::from_slice::<Value>(&raw) else {
        return Ok(None);
    };
    let Some(raw_id) = meta.get("sessionId").and_then(Value::as_str) else {
        return Ok(None);
    };
    let created = meta
        .get("startTime")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let cwd = index
        .gemini_projects
        .get(bucket)
        .cloned()
        .unwrap_or_default();
    Ok(Some((
        Header {
            id: HarnessKind::Gemini.format_id(raw_id),
            version: 1,
            cwd,
            created,
            parent_session: None,
            continuation_of: None,
        },
        None,
    )))
}

fn is_gemini_jsonl(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "jsonl")
}

/// The messages of a Gemini CLI session, as the CLI itself loads them.
/// Before 0.71 a session was one JSON document; since then it is an
/// append-only `.jsonl` of a metadata record, message records, and records
/// that update both.
#[derive(Default)]
struct GeminiSession {
    messages: Vec<Value>,
    /// Every model call by message id, at its final value, including
    /// messages a rewind or patch later removed: they were billed.
    calls: BTreeMap<String, GeminiCall>,
    skipped_lines: u32,
}

struct GeminiCall {
    at: Option<String>,
    model: Option<String>,
    tally: Tally,
}

impl GeminiCall {
    /// The call a model message records. Gemini's prompt count includes
    /// cached and tool-use prompt tokens; its output leaves out thoughts.
    fn of(message: &Value) -> Option<GeminiCall> {
        if !matches!(
            message.get("type").and_then(Value::as_str),
            Some("gemini" | "model")
        ) {
            return None;
        }

        let tokens = message.get("tokens")?;
        let count = |name: &str| tokens.get(name).and_then(Value::as_u64).unwrap_or(0);
        let cached = count("cached");

        Some(GeminiCall {
            at: message
                .get("timestamp")
                .and_then(Value::as_str)
                .map(str::to_owned),
            model: message
                .get("model")
                .and_then(Value::as_str)
                .map(str::to_owned),
            tally: Tally::uncosted(
                count("input")
                    .saturating_add(count("tool"))
                    .saturating_sub(cached),
                count("output").saturating_add(count("thoughts")),
                cached,
                0,
            ),
        })
    }
}

fn read_gemini_session(path: &Path) -> io::Result<GeminiSession> {
    let raw = fs::read(path)?;
    let mut session = GeminiSession::default();
    if !is_gemini_jsonl(path) {
        match serde_json::from_slice::<Value>(&raw) {
            Ok(mut doc) => {
                if let Some(Value::Array(messages)) = doc.get_mut("messages").map(Value::take) {
                    for (index, message) in messages.iter().enumerate() {
                        if let Some(call) = GeminiCall::of(message) {
                            let id = gemini_message_id(message)
                                .map_or_else(|| format!("msg-{index}"), str::to_owned);
                            session.calls.insert(id, call);
                        }
                    }

                    session.messages = messages;
                }
            }
            Err(_) => session.skipped_lines = 1,
        }
        return Ok(session);
    }
    for line in raw.split_inclusive(|b| *b == b'\n') {
        // A line without its newline is still being written.
        if line.last() != Some(&b'\n') {
            break;
        }
        if line.trim_ascii().is_empty() {
            continue;
        }
        match serde_json::from_slice::<Value>(line) {
            Ok(record) => session.apply(record),
            Err(_) => session.skipped_lines += 1,
        }
    }
    Ok(session)
}

fn gemini_message_id(message: &Value) -> Option<&str> {
    message.get("id").and_then(Value::as_str)
}

impl GeminiSession {
    /// Applies one `.jsonl` record. A message record replaces the earlier
    /// record with its id; `$rewindTo` drops that message and everything
    /// after it; `$patch` edits, removes, or reorders messages. Of the
    /// metadata a `$set` updates, such as `lastUpdated`, only a new message
    /// list matters here: it replaces them all.
    fn apply(&mut self, mut record: Value) {
        if let Some(id) = record.get("$rewindTo").and_then(Value::as_str) {
            let keep = self
                .messages
                .iter()
                .position(|m| gemini_message_id(m) == Some(id))
                .unwrap_or(0);
            self.messages.truncate(keep);
        } else if let Some(patch) = record.get("$patch").filter(|p| p.is_object()) {
            self.patch(patch);
        } else if gemini_message_id(&record).is_some() {
            self.upsert(record);
        } else if let Some(Value::Array(messages)) = record
            .get_mut("$set")
            .and_then(|set| set.get_mut("messages"))
            .map(Value::take)
        {
            self.messages = messages
                .into_iter()
                .filter(|m| gemini_message_id(m).is_some())
                .collect();

            for message in &self.messages {
                if let (Some(id), Some(call)) =
                    (gemini_message_id(message), GeminiCall::of(message))
                {
                    self.calls.insert(id.to_owned(), call);
                }
            }
        } else if record.get("sessionId").is_some_and(Value::is_string)
            && record.get("projectHash").is_some_and(Value::is_string)
            && let Some(Value::Array(messages)) = record.get_mut("messages").map(Value::take)
        {
            for message in messages {
                if gemini_message_id(&message).is_some() {
                    self.upsert(message);
                }
            }
        }
    }

    fn upsert(&mut self, message: Value) {
        if let (Some(id), Some(call)) = (gemini_message_id(&message), GeminiCall::of(&message)) {
            self.calls.insert(id.to_owned(), call);
        }

        let id = gemini_message_id(&message);
        match self
            .messages
            .iter()
            .rposition(|m| gemini_message_id(m) == id)
        {
            Some(idx) => self.messages[idx] = message,
            None => self.messages.push(message),
        }
    }

    fn patch(&mut self, patch: &Value) {
        self.patch_message(patch);
        let updates = patch.get("updates").and_then(Value::as_array);
        for update in updates.into_iter().flatten() {
            self.patch_message(update);
        }
        let removed = patch.get("removeIds").and_then(Value::as_array);
        for id in removed.into_iter().flatten().filter_map(Value::as_str) {
            self.messages.retain(|m| gemini_message_id(m) != Some(id));
        }
        if let Some(order) = patch.get("orderIds").and_then(Value::as_array) {
            let order: Vec<&str> = order.iter().filter_map(Value::as_str).collect();
            let rank = |m: &Value| order.iter().position(|o| Some(*o) == gemini_message_id(m));
            // Messages the order leaves out keep their place in front.
            let messages = std::mem::take(&mut self.messages);
            let (mut ordered, rest): (Vec<Value>, Vec<Value>) =
                messages.into_iter().partition(|m| rank(m).is_some());
            ordered.sort_by_key(rank);
            self.messages = rest;
            self.messages.extend(ordered);
        }
    }

    /// Applies a `$patch` update to the message it names: new content, or
    /// results for some of a model message's tool calls.
    fn patch_message(&mut self, patch: &Value) {
        let Some(id) = gemini_message_id(patch) else {
            return;
        };
        let Some(message) = self
            .messages
            .iter_mut()
            .rfind(|m| gemini_message_id(m) == Some(id))
        else {
            return;
        };
        let is_model = message.get("type").and_then(Value::as_str) == Some("gemini");
        let Some(fields) = message.as_object_mut() else {
            return;
        };
        if let Some(content) = patch.get("content") {
            fields.insert("content".to_owned(), content.clone());
        }
        if is_model
            && let Some(results) = patch.get("toolCalls").and_then(Value::as_array)
            && let Some(calls) = fields.get_mut("toolCalls").and_then(Value::as_array_mut)
        {
            for result in results {
                if let Some(call_id) = result.get("id").and_then(Value::as_str)
                    && let Some(call) = calls
                        .iter_mut()
                        .find(|c| c.get("id").and_then(Value::as_str) == Some(call_id))
                        .and_then(Value::as_object_mut)
                {
                    if let Some(output) = result.get("result") {
                        call.insert("result".to_owned(), output.clone());
                    }
                    if let Some(status) = result.get("status") {
                        call.insert("status".to_owned(), status.clone());
                    }
                }
            }
        }
    }
}

fn read_codex_head(path: &Path) -> io::Result<Option<(Header, Option<String>)>> {
    let mut reader = BufReader::new(File::open(path)?.take(HEAD_LIMIT));
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
        return Ok(None);
    }
    let Ok(val) = serde_json::from_str::<Value>(&line) else {
        return Ok(None);
    };
    let payload = val.get("payload").unwrap_or(&val);
    let raw_id = payload
        .get("id")
        .or_else(|| payload.get("session_id"))
        .or_else(|| val.get("id"))
        .and_then(Value::as_str);
    let Some(raw_id) = raw_id else {
        return Ok(None);
    };
    let cwd = payload
        .get("cwd")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let created = payload
        .get("timestamp")
        .or_else(|| val.get("timestamp"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    Ok(Some((
        Header {
            id: HarnessKind::Codex.format_id(raw_id),
            version: 1,
            cwd,
            created,
            parent_session: None,
            continuation_of: None,
        },
        None,
    )))
}

/// Queries `claude agents --json` for active interactive and background Claude
/// session ids (formatted as `claude:<id>`).
pub async fn active_claude_sessions(claude_bin: &Path) -> Result<HashSet<String>, String> {
    let output = run(
        claude_bin,
        &["agents", "--json"],
        None,
        None,
        Duration::from_secs(5),
    )
    .await?;
    if !output.success {
        return Err(format!(
            "claude agents --json failed: {}",
            output.stderr.trim()
        ));
    }
    let items: Vec<Value> = serde_json::from_str(&output.stdout)
        .map_err(|err| format!("claude agents --json printed unexpected output: {err}"))?;
    let mut live = HashSet::new();
    for item in items {
        let raw_id = item
            .get("sessionId")
            .or_else(|| item.get("session_id"))
            .or_else(|| item.get("id"))
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| {
                item.get("transcriptPath")
                    .or_else(|| item.get("transcript_path"))
                    .and_then(Value::as_str)
                    .and_then(|p| Path::new(p).file_stem())
                    .and_then(|s| s.to_str())
                    .map(str::to_owned)
            });
        if let Some(raw_id) = raw_id {
            live.insert(HarnessKind::Claude.format_id(&raw_id));
        }
    }
    Ok(live)
}

/// Lists open files inside `dir` via `lsof -F n`. Exit status 1 with empty
/// stderr is `lsof`'s normal answer when nothing in `dir` is open.
pub async fn open_files_in_dir(
    lsof_bin: &Path,
    dir: &Path,
    recursive: bool,
) -> Result<HashSet<PathBuf>, String> {
    if !dir.exists() {
        return Ok(HashSet::new());
    }
    let Some(dir_str) = dir.to_str() else {
        return Ok(HashSet::new());
    };
    let flag = if recursive { "+D" } else { "+d" };
    let output = run(
        lsof_bin,
        &["-w", "-F", "n", flag, dir_str],
        None,
        None,
        Duration::from_secs(5),
    )
    .await?;
    if !output.success && !output.stderr.trim().is_empty() {
        return Err(format!("lsof failed: {}", output.stderr.trim()));
    }
    let canon = fs::canonicalize(dir).ok().filter(|c| c != dir);
    let mut paths = HashSet::new();
    for line in output.stdout.lines() {
        if let Some(rest) = line.strip_prefix('n') {
            let path = PathBuf::from(rest);
            if let Some(canon) = &canon {
                if let Ok(rel) = path.strip_prefix(canon) {
                    paths.insert(dir.join(rel));
                } else if let Ok(rel) = path.strip_prefix(dir) {
                    paths.insert(canon.join(rel));
                }
            }
            paths.insert(path);
        }
    }
    Ok(paths)
}

/// Scans a session transcript incrementally according to its harness format.
pub fn scan(
    harness: HarnessKind,
    path: &Path,
    previous: Option<Facts>,
    ctx: &Context<'_>,
) -> io::Result<Facts> {
    match harness {
        HarnessKind::Omp | HarnessKind::Pi => crate::transcript::scan(path, previous, ctx),
        HarnessKind::Claude => scan_jsonl(path, previous, |facts, line, offset| {
            scan_claude_line(facts, line, offset, ctx);
        }),
        HarnessKind::Antigravity => scan_jsonl(path, previous, |facts, line, offset| {
            scan_agy_line(facts, line, offset, ctx);
        }),
        HarnessKind::Gemini => scan_gemini(path, previous, ctx),
        HarnessKind::Codex => scan_jsonl(path, previous, |facts, line, offset| {
            scan_codex_line(facts, line, offset, ctx);
        }),
    }
}

fn scan_claude_line(facts: &mut Facts, line: &[u8], offset: u64, ctx: &Context<'_>) {
    let Ok(val) = serde_json::from_slice::<Value>(line) else {
        facts.skipped_lines += 1;
        return;
    };
    let Some(kind) = val.get("type").and_then(Value::as_str) else {
        return;
    };
    let entry_id = val
        .get("uuid")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| format!("off-{offset}"));
    let at_ts = val.get("timestamp").and_then(Value::as_str);

    if let Some(at) = at_ts {
        facts.note_claude_time(at);
    }

    let place = Place {
        entry_id: &entry_id,
        offset,
        at: at_ts,
    };
    match kind {
        "user" => {
            let Some(content) = val.get("message").and_then(|m| m.get("content")) else {
                return;
            };
            let typed = !is_claude_meta(&val);
            match content {
                Value::String(text) if typed && !is_system_reminder(text) => {
                    facts.ingest_user_text(text, &place, ctx);
                }
                Value::Array(blocks) => {
                    let mut user_texts = Vec::new();
                    for block in blocks {
                        match block.get("type").and_then(Value::as_str) {
                            Some("text") => {
                                if typed
                                    && let Some(t) = block.get("text").and_then(Value::as_str)
                                    && !is_system_reminder(t)
                                {
                                    user_texts.push(t);
                                }
                            }
                            Some("tool_result") => {
                                let call_id = block
                                    .get("tool_use_id")
                                    .and_then(Value::as_str)
                                    .unwrap_or_default();
                                let is_error = block
                                    .get("is_error")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false);
                                let texts = collect_value_texts(block.get("content"));
                                let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
                                facts.ingest_tool_result(call_id, &refs, is_error, &place);
                            }
                            _ => {}
                        }
                    }
                    if !user_texts.is_empty() {
                        facts.ingest_user_text(&user_texts.join("\n"), &place, ctx);
                    }
                }
                _ => {}
            }
        }
        "assistant" => {
            let Some(msg) = val.get("message") else {
                return;
            };
            let raw_stop = msg
                .get("stop_reason")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let stop_reason = match raw_stop {
                "end_turn" | "stop_sequence" => "stop".to_owned(),
                "tool_use" => "toolUse".to_owned(),
                other => other.to_owned(),
            };
            // Claude Code names this model for the replies it makes up
            // itself, such as API errors.
            let model = msg
                .get("model")
                .and_then(Value::as_str)
                .filter(|model| *model != "<synthetic>");

            if let (Some(model), Some(id), Some(usage)) = (
                model,
                msg.get("id").and_then(Value::as_str),
                msg.get("usage"),
            ) {
                let count = |name: &str| usage.get(name).and_then(Value::as_u64).unwrap_or(0);
                let tally = Tally::uncosted(
                    count("input_tokens"),
                    count("output_tokens"),
                    count("cache_read_input_tokens"),
                    count("cache_creation_input_tokens"),
                );
                facts.add_claude_reply_spend(id, at_ts, CLAUDE_PROVIDER, model, tally);
            }

            if model.is_some() {
                facts.set_provider_model(Some(CLAUDE_PROVIDER), model);
            }

            let mut saw_tool_use = false;
            let mut reply = Vec::new();

            if let Some(blocks) = msg.get("content").and_then(Value::as_array) {
                for block in blocks {
                    match block.get("type").and_then(Value::as_str) {
                        Some("text") => {
                            if let Some(text) = block.get("text").and_then(Value::as_str) {
                                facts.ingest_assistant_text(text, &place);
                                reply.push(text);
                            }
                        }
                        Some("tool_use") => {
                            saw_tool_use = true;
                            let id = block.get("id").and_then(Value::as_str).unwrap_or_default();
                            let name = block
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or_default();
                            // Claude Code streams intermediate `tool_use` entries with
                            // `stop_reason: null`; register pending tools in both cases.
                            if stop_reason == "toolUse" || stop_reason.is_empty() {
                                let tracked = if name == "AskUserQuestion" {
                                    "ask"
                                } else {
                                    name
                                };
                                facts
                                    .tail
                                    .pending_tools
                                    .insert(id.to_owned(), tracked.to_owned());
                            }
                            let empty = json!({});
                            let input = block.get("input").unwrap_or(&empty);
                            facts.take_tool_call(id, name, input, &place, ctx);
                        }
                        _ => {}
                    }
                }
            }
            let effective_stop = if stop_reason.is_empty() && saw_tool_use {
                "toolUse".to_owned()
            } else {
                stop_reason
            };
            let reply = reply.join("\n");
            let failure = (val.get("isApiErrorMessage").and_then(Value::as_bool) == Some(true))
                .then(|| {
                    let code = val.get("error").and_then(Value::as_str);
                    // Claude Code words an HTTP failure `API Error: 529 {…}`.
                    let status = reply
                        .trim_start()
                        .strip_prefix("API Error: ")
                        .and_then(|rest| rest.get(..3))
                        .and_then(|digits| digits.parse::<u16>().ok());

                    TurnFailure {
                        provider: Some(CLAUDE_PROVIDER.to_owned()),
                        model: facts.model.clone(),
                        status,
                        message: match (reply.trim(), code) {
                            ("", Some(code)) => code.to_owned(),
                            (text, _) => failure_message(text),
                        },
                        entry: place.entry(),
                    }
                });
            let end = failure.map_or(ReplyEnd::Done, ReplyEnd::Failed);
            facts.finish_reply(effective_stop, &reply, end, &place);
        }
        "custom-title" => {
            if let Some(title) = val.get("customTitle").and_then(Value::as_str)
                && !title.trim().is_empty()
            {
                facts.title = Some(title.trim().to_owned());
            }
        }
        // Claude Code's running cost per model, written when a run ends.
        "cost-state" => {
            let Some(models) = val.get("modelUsage").and_then(Value::as_object) else {
                return;
            };

            let readings = models.iter().map(|(model, usage)| {
                let dollars = usage
                    .get("costUSD")
                    .and_then(Value::as_f64)
                    .filter(|dollars| dollars.is_finite() && *dollars >= 0.0)
                    .unwrap_or(0.0);
                let has_tokens = [
                    "inputTokens",
                    "outputTokens",
                    "cacheReadInputTokens",
                    "cacheCreationInputTokens",
                ]
                .iter()
                .any(|name| usage.get(name).and_then(Value::as_u64).unwrap_or(0) > 0);

                (model.as_str(), (dollars * 1e6).round() as u64, has_tokens)
            });
            facts.add_claude_cost_state(CLAUDE_PROVIDER, readings);
        }
        _ => {}
    }
}

/// Claude Code writes `isMeta` user entries and `<system-reminder>` blocks
/// into the conversation; the person typed neither.
fn is_claude_meta(entry: &Value) -> bool {
    entry.get("isMeta").and_then(Value::as_bool) == Some(true)
}

fn is_system_reminder(text: &str) -> bool {
    text.trim_start().starts_with("<system-reminder>")
}

fn scan_agy_line(facts: &mut Facts, line: &[u8], offset: u64, ctx: &Context<'_>) {
    let Ok(val) = serde_json::from_slice::<Value>(line) else {
        facts.skipped_lines += 1;
        return;
    };
    let Some(kind) = val.get("type").and_then(Value::as_str) else {
        return;
    };
    let step = val.get("step_index").and_then(Value::as_u64).unwrap_or(0);
    let entry_id = format!("{step}:{offset}");
    let at_ts = val.get("created_at").and_then(Value::as_str);
    let place = Place {
        entry_id: &entry_id,
        offset,
        at: at_ts,
    };
    match kind {
        "USER_INPUT" => {
            if let Some(content) = val.get("content").and_then(Value::as_str) {
                facts.ingest_user_text(agy_user_text(content), &place, ctx);
            }
        }
        "PLANNER_RESPONSE" => {
            let model = val.get("model").and_then(Value::as_str);
            agy_spend(facts, &val, at_ts, model);
            facts.set_provider_model(Some(AGY_PROVIDER), model);
            let content = val
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or_default();
            facts.ingest_assistant_text(content, &place);
            let calls = val
                .get("tool_calls")
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice);
            for (idx, call) in calls.iter().enumerate() {
                let id = call
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("{entry_id}:{idx}"));
                let name = call.get("name").and_then(Value::as_str).unwrap_or_default();
                let tracked = if name == "ask_question" { "ask" } else { name };
                facts
                    .tail
                    .pending_tools
                    .insert(id.clone(), tracked.to_owned());
                facts.take_tool_call(&id, name, &agy_args(call), &place, ctx);
            }
            let stop_reason = if calls.is_empty() { "stop" } else { "toolUse" }.to_owned();
            facts.finish_reply(stop_reason, content, ReplyEnd::Done, &place);
        }
        // A compaction is a model call of its own.
        "CHECKPOINT" => agy_spend(facts, &val, at_ts, facts.model.clone().as_deref()),
        // A failed call, often one attempt of several; a later reply or
        // tool result clears it.
        "ERROR_MESSAGE" => {
            let error = val.get("error").and_then(Value::as_str).unwrap_or_default();
            facts.record_failure(TurnFailure {
                provider: Some(AGY_PROVIDER.to_owned()),
                model: facts.model.clone(),
                status: code_status(error),
                message: failure_message(error),
                entry: place.entry(),
            });
        }
        // Only treat GENERIC entries as tool responses when they carry an explicit
        // tool_call_id or output/result payload; lifecycle events must not pop pending tools.
        "TOOL_RESPONSE" => {
            let (call_id, is_error, texts) = agy_tool_response_parts(
                val.get("tool_call_id").and_then(Value::as_str),
                val.get("id").and_then(Value::as_str),
                val.get("error"),
                val.get("content"),
                val.get("output"),
                val.get("result"),
            );
            let call_id = call_id
                .map(str::to_owned)
                .or_else(|| facts.tail.pending_tools.keys().next().cloned())
                .unwrap_or_default();
            let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
            facts.ingest_tool_result(&call_id, &refs, is_error, &place);
        }
        "GENERIC"
            if agy_has_tool_payload(
                val.get("tool_call_id").and_then(Value::as_str),
                val.get("output"),
                val.get("result"),
            ) =>
        {
            let (call_id, is_error, texts) = agy_tool_response_parts(
                val.get("tool_call_id").and_then(Value::as_str),
                val.get("id").and_then(Value::as_str),
                val.get("error"),
                val.get("content"),
                val.get("output"),
                val.get("result"),
            );
            let call_id = call_id
                .map(str::to_owned)
                .or_else(|| facts.tail.pending_tools.keys().next().cloned())
                .unwrap_or_default();
            let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
            facts.ingest_tool_result(&call_id, &refs, is_error, &place);
        }
        _ => {}
    }
}

/// Adds the tokens of an Antigravity step that made a model call. Its
/// `input_tokens` leave out what was read from the cache.
fn agy_spend(facts: &mut Facts, val: &Value, at: Option<&str>, model: Option<&str>) {
    let count = |name: &str| val.get(name).and_then(Value::as_u64);
    let (input, output, cache_read) = (
        count("input_tokens"),
        count("output_tokens"),
        count("cache_read_tokens"),
    );

    if input.is_none() && output.is_none() && cache_read.is_none() {
        return;
    }

    let tally = Tally::uncosted(
        input.unwrap_or(0),
        output.unwrap_or(0),
        cache_read.unwrap_or(0),
        0,
    );
    facts.add_spend(at, Some(AGY_PROVIDER), model, &tally);
}

/// Whether an Antigravity `GENERIC` entry carries an actual tool result rather
/// than a lifecycle/status event.
fn agy_has_tool_payload(
    tool_call_id: Option<&str>,
    output: Option<&Value>,
    result: Option<&Value>,
) -> bool {
    tool_call_id.is_some()
        || output.is_some_and(|v| !v.is_null())
        || result.is_some_and(|v| !v.is_null())
}

fn agy_tool_response_parts<'a>(
    tool_call_id: Option<&'a str>,
    id: Option<&'a str>,
    error: Option<&Value>,
    content: Option<&Value>,
    output: Option<&Value>,
    result: Option<&Value>,
) -> (Option<&'a str>, bool, Vec<String>) {
    let call_id = tool_call_id.or(id);
    let is_error = error.is_some_and(|e| !e.is_null() && e != &Value::Bool(false));
    let texts = collect_value_texts(content.or(output).or(result));
    (call_id, is_error, texts)
}

/// Antigravity wraps what the person typed in `<USER_REQUEST>` and appends
/// metadata and settings blocks after it.
fn agy_user_text(content: &str) -> &str {
    let Some(rest) = content.trim_start().strip_prefix("<USER_REQUEST>") else {
        return content;
    };
    rest.split_once("</USER_REQUEST>")
        .map_or(rest, |(request, _)| request)
        .trim()
}

/// The arguments of an Antigravity tool call. Antigravity stores each value
/// JSON-encoded inside a string (`"Action": "\"list\""`, `"Wait": "5000"`).
fn agy_args(call: &Value) -> Value {
    match call.get("args") {
        Some(Value::Object(args)) => Value::Object(
            args.iter()
                .map(|(key, value)| (key.clone(), parse_json_or_string(Some(value))))
                .collect(),
        ),
        Some(other) => other.clone(),
        None => json!({}),
    }
}

fn scan_gemini(path: &Path, previous: Option<Facts>, ctx: &Context<'_>) -> io::Result<Facts> {
    let cursor = full_cursor(path)?;
    if let Some(previous) = previous
        && previous.cursor == cursor
    {
        return Ok(previous);
    }
    let session = read_gemini_session(path)?;
    let mut facts = Facts::default();
    facts.cursor = cursor;
    facts.skipped_lines = session.skipped_lines;

    for call in session.calls.values() {
        facts.add_spend(
            call.at.as_deref(),
            Some(GEMINI_PROVIDER),
            call.model.as_deref(),
            &call.tally,
        );
    }

    for (idx, msg) in session.messages.iter().enumerate() {
        let entry_id = msg
            .get("id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("msg-{idx}"));
        let at_ts = msg.get("timestamp").and_then(Value::as_str);
        let place = Place {
            entry_id: &entry_id,
            offset: idx as u64,
            at: at_ts,
        };
        match msg.get("type").and_then(Value::as_str) {
            Some("user") => {
                let texts = collect_value_texts(msg.get("content"));
                if !texts.is_empty() {
                    facts.ingest_user_text(&texts.join("\n"), &place, ctx);
                }
            }
            Some("gemini" | "model") => {
                let model = msg.get("model").and_then(Value::as_str);
                facts.set_provider_model(Some(GEMINI_PROVIDER), model);
                let text = collect_value_texts(msg.get("content")).join("\n");

                if !text.is_empty() {
                    facts.ingest_assistant_text(&text, &place);
                }
                let mut unfulfilled = false;
                if let Some(calls) = msg.get("toolCalls").and_then(Value::as_array) {
                    for (cidx, call) in calls.iter().enumerate() {
                        let cid = call
                            .get("id")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                            .unwrap_or_else(|| format!("{entry_id}:{cidx}"));
                        let name = call.get("name").and_then(Value::as_str).unwrap_or_default();
                        let empty = json!({});
                        let args = call.get("args").unwrap_or(&empty);
                        facts
                            .tail
                            .pending_tools
                            .insert(cid.clone(), name.to_owned());
                        facts.take_tool_call(&cid, name, args, &place, ctx);
                        if let Some(result) = call.get("result") {
                            let is_err = call
                                .get("status")
                                .and_then(Value::as_str)
                                .is_some_and(|s| s == "error");
                            let out = collect_value_texts(Some(result));
                            let refs: Vec<&str> = out.iter().map(String::as_str).collect();
                            facts.ingest_tool_result(&cid, &refs, is_err, &place);
                        } else {
                            unfulfilled = true;
                        }
                    }
                }
                let stop_reason = if unfulfilled { "toolUse" } else { "stop" }.to_owned();
                facts.finish_reply(stop_reason, &text, ReplyEnd::Done, &place);
            }
            _ => {}
        }
    }
    Ok(facts)
}

fn scan_codex_line(facts: &mut Facts, line: &[u8], offset: u64, ctx: &Context<'_>) {
    let Ok(val) = serde_json::from_slice::<Value>(line) else {
        facts.skipped_lines += 1;
        return;
    };
    let kind = val.get("type").and_then(Value::as_str).unwrap_or_default();
    let entry_id = format!("off-{offset}");
    let at_ts = val.get("timestamp").and_then(Value::as_str);
    let place = Place {
        entry_id: &entry_id,
        offset,
        at: at_ts,
    };
    match kind {
        "response_item" => {
            let Some(payload) = val.get("payload") else {
                return;
            };
            match payload.get("type").and_then(Value::as_str) {
                Some("message") => match payload.get("role").and_then(Value::as_str) {
                    Some("user") => {
                        let texts = collect_codex_message_texts(payload.get("content"));
                        if !texts.is_empty() {
                            facts.ingest_user_text(&texts.join("\n"), &place, ctx);
                        }
                    }
                    Some("assistant") => {
                        let text = collect_codex_message_texts(payload.get("content")).join("\n");

                        if !text.is_empty() {
                            facts.ingest_assistant_text(&text, &place);
                        }

                        facts.finish_reply("stop".to_owned(), &text, ReplyEnd::Done, &place);
                    }
                    _ => {}
                },
                Some("function_call") => {
                    let call_id = payload
                        .get("call_id")
                        .and_then(Value::as_str)
                        .unwrap_or(&entry_id);
                    let name = payload
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let args = parse_json_or_string(payload.get("arguments"));
                    facts
                        .tail
                        .pending_tools
                        .insert(call_id.to_owned(), name.to_owned());
                    facts.take_tool_call(call_id, name, &args, &place, ctx);
                    facts.finish_reply("toolUse".to_owned(), "", ReplyEnd::Done, &place);
                }
                Some("custom_tool_call") => {
                    let call_id = payload
                        .get("call_id")
                        .and_then(Value::as_str)
                        .unwrap_or(&entry_id);
                    let name = payload
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let input = payload
                        .get("input")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let args = json!({ "input": input });
                    facts
                        .tail
                        .pending_tools
                        .insert(call_id.to_owned(), name.to_owned());
                    facts.take_tool_call(call_id, name, &args, &place, ctx);
                    facts.finish_reply("toolUse".to_owned(), "", ReplyEnd::Done, &place);
                }
                Some("function_call_output" | "custom_tool_call_output") => {
                    let call_id = payload
                        .get("call_id")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let texts = collect_value_texts(payload.get("output"));
                    let is_error = codex_output_failed(&texts);
                    let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
                    facts.ingest_tool_result(call_id, &refs, is_error, &place);
                }
                _ => {}
            }
        }
        "session_meta" => {
            let provider = val
                .pointer("/payload/model_provider")
                .and_then(Value::as_str);
            facts.set_provider_model(provider, None);

            if val
                .pointer("/payload/forked_from_id")
                .is_some_and(Value::is_string)
            {
                facts.codex_replaying = true;
            }
        }
        "turn_context" => {
            let model = val.pointer("/payload/model").and_then(Value::as_str);
            facts.set_provider_model(None, model);
        }
        "event_msg" => {
            let Some(payload) = val.get("payload") else {
                return;
            };

            match payload.get("type").and_then(Value::as_str) {
                Some("task_started") => facts.codex_replaying = false,
                Some("task_complete") => {
                    facts.tail.pending_tools.clear();
                    facts.end_turn("stop".to_owned(), &place);
                }
                Some("turn_aborted") => {
                    facts.tail.pending_tools.clear();
                    facts.tail.question = None;
                    facts.end_turn("aborted".to_owned(), &place);
                }
                // A token count names the session's running total and the
                // call it adds, OpenAI style: cached tokens are part of the
                // input and reasoning part of the output.
                Some("token_count") => {
                    let (Some(total), Some(last)) = (
                        payload.pointer("/info/total_token_usage"),
                        payload.pointer("/info/last_token_usage"),
                    ) else {
                        return;
                    };

                    let count = |usage: &Value, name: &str| {
                        usage.get(name).and_then(Value::as_u64).unwrap_or(0)
                    };
                    let reading = [
                        count(total, "input_tokens"),
                        count(total, "cached_input_tokens"),
                        count(total, "output_tokens"),
                        count(total, "total_tokens"),
                    ];
                    let cached = count(last, "cached_input_tokens");
                    let call = Tally::uncosted(
                        count(last, "input_tokens").saturating_sub(cached),
                        count(last, "output_tokens"),
                        cached,
                        count(last, "cache_write_input_tokens"),
                    );
                    facts.add_codex_usage(at_ts, reading, call);
                }
                _ => {}
            }
        }
        _ => {}
    }
}

fn codex_output_failed(texts: &[String]) -> bool {
    let non_zero_code = |rest: &str| {
        let code = rest
            .trim_start()
            .split(|c: char| !c.is_ascii_digit() && c != '-')
            .next()
            .unwrap_or_default();
        !code.is_empty() && code != "0"
    };
    texts.iter().any(|t| {
        t.lines().any(|line| {
            line.trim()
                .strip_prefix("Process exited with code ")
                .is_some_and(non_zero_code)
        }) || t.split("\"exit_code\":").skip(1).any(non_zero_code)
    })
}

fn collect_codex_message_texts(content: Option<&Value>) -> Vec<String> {
    let mut out = Vec::new();
    let Some(blocks) = content.and_then(Value::as_array) else {
        return out;
    };
    for block in blocks {
        let Some(text) = block.get("text").and_then(Value::as_str) else {
            continue;
        };
        let trimmed = text.trim_start();
        if trimmed.starts_with("<environment_context>")
            || trimmed.starts_with("<permissions instructions>")
            || trimmed.starts_with("# AGENTS.md instructions")
        {
            continue;
        }
        out.push(text.to_owned());
    }
    out
}

fn collect_value_texts(value: Option<&Value>) -> Vec<String> {
    let mut out = Vec::new();
    collect_value_texts_into(value, &mut out);
    out
}

fn collect_value_texts_into(value: Option<&Value>, out: &mut Vec<String>) {
    let Some(value) = value else {
        return;
    };
    match value {
        Value::String(s) => out.push(s.clone()),
        Value::Array(items) => {
            for item in items {
                collect_value_texts_into(Some(item), out);
            }
        }
        Value::Object(map) => {
            if let Some(text) = map.get("text").and_then(Value::as_str) {
                out.push(text.to_owned());
            } else if let Some(output) = map.get("output") {
                collect_value_texts_into(Some(output), out);
            } else if let Some(resp) = map.get("functionResponse") {
                collect_value_texts_into(resp.get("response"), out);
            } else {
                out.push(value.to_string());
            }
        }
        _ => {}
    }
}

fn parse_json_or_string(value: Option<&Value>) -> Value {
    match value {
        Some(Value::String(s)) => {
            serde_json::from_str(s).unwrap_or_else(|_| Value::String(s.clone()))
        }
        Some(other) => other.clone(),
        None => json!({}),
    }
}

/// Reads a conversation page for any harness.
pub fn read_conversation(
    harness: HarnessKind,
    path: &Path,
    limit: usize,
    before: Option<&str>,
) -> io::Result<Conversation> {
    match harness {
        HarnessKind::Omp | HarnessKind::Pi => crate::conversation::read(path, limit, before),
        HarnessKind::Claude => read_claude_conversation(path, limit, before),
        HarnessKind::Antigravity => read_agy_conversation(path, limit, before),
        HarnessKind::Gemini => read_gemini_conversation(path, limit, before),
        HarnessKind::Codex => read_codex_conversation(path, limit, before),
    }
}

/// Paginates an ordered list of turns by `limit` and `before`.
fn paginate_turns(mut all_turns: Vec<Turn>, limit: usize, before: Option<&str>) -> Conversation {
    if let Some(before) = before {
        if let Some(pos) = all_turns.iter().position(|t| turn_id(t) == before) {
            all_turns.truncate(pos);
        } else {
            return Conversation {
                turns: Vec::new(),
                earlier: None,
            };
        }
    }
    let start = all_turns.len().saturating_sub(limit);
    let turns: Vec<Turn> = all_turns.drain(start..).collect();
    let earlier = (start > 0).then(|| turns.first().map(turn_id)).flatten();
    Conversation { turns, earlier }
}

fn turn_id(turn: &Turn) -> String {
    match turn {
        Turn::User { id, .. } | Turn::Assistant { id, .. } => id.clone(),
    }
}

struct PendingAssistant {
    id: String,
    at: Option<String>,
    steps: Vec<Step>,
    tool_indices: HashMap<String, usize>,
    stop_reason: Option<String>,
}

impl PendingAssistant {
    fn new(id: String, at: Option<String>) -> PendingAssistant {
        PendingAssistant {
            id,
            at,
            steps: Vec::new(),
            tool_indices: HashMap::new(),
            stop_reason: None,
        }
    }

    fn push_text(&mut self, text: &str) {
        if let Some(step) = text_step(text) {
            self.steps.push(step);
        }
    }

    fn push_tool(
        &mut self,
        call_id: &str,
        name: &str,
        args: Option<&Value>,
        result: Option<(String, bool)>,
    ) {
        let idx = self.steps.len();
        self.steps.push(Step::Tool(tool_use(name, args, result)));
        if !call_id.is_empty() {
            self.tool_indices.insert(call_id.to_owned(), idx);
        }
    }

    fn attach_result(&mut self, call_id: &str, output: &str, failed: bool) {
        let target = if !call_id.is_empty() {
            self.tool_indices.get(call_id).copied()
        } else {
            self.steps
                .iter()
                .rposition(|s| matches!(s, Step::Tool(t) if t.result.is_none()))
        };
        if let Some(idx) = target
            && let Some(Step::Tool(tool)) = self.steps.get_mut(idx)
        {
            tool.result = Some(clip(output.trim(), RESULT_CHARS));
            tool.failed = failed;
        }
    }

    fn finish(mut self) -> Turn {
        let earlier_steps = self.steps.len().saturating_sub(STEPS);
        if earlier_steps > 0 {
            self.steps.drain(..earlier_steps);
        }
        Turn::Assistant {
            id: self.id,
            at: self.at,
            steps: self.steps,
            earlier_steps,
            stop_reason: self.stop_reason,
        }
    }
}

fn push_user_turn(
    turns: &mut Vec<Turn>,
    run: &mut Option<PendingAssistant>,
    id: String,
    at: Option<String>,
    whole: &str,
) {
    let trimmed = whole.trim();
    if trimmed.is_empty() {
        return;
    }
    if let Some(prev) = run.take()
        && !prev.steps.is_empty()
    {
        turns.push(prev.finish());
    }
    let text = clip(trimmed, TEXT_CHARS);
    turns.push(Turn::User {
        id,
        at,
        truncated: text.len() < trimmed.len(),
        text,
    });
}

fn read_tail_jsonl_conversation(
    path: &Path,
    limit: usize,
    before: Option<&str>,
    mut parse_chunk: impl FnMut(&[u8], u64) -> Vec<Turn>,
) -> io::Result<Conversation> {
    let file = File::open(path)?;
    let mut len = file.metadata()?.len();
    let mut start = len.saturating_sub(CONV_TAIL_CHUNK);
    loop {
        let mut bytes = vec![0_u8; (len - start) as usize];
        match file.read_exact_at(&mut bytes, start) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => {
                // File shrank between metadata() and read_exact_at(); re-measure once.
                let fresh_len = file.metadata()?.len();
                if fresh_len == len {
                    return Err(err);
                }
                len = fresh_len;
                start = start.min(len);
                bytes.resize((len - start) as usize, 0);
                file.read_exact_at(&mut bytes, start)?;
            }
            Err(err) => return Err(err),
        }
        let (slice, base_offset) = if start > 0 {
            match bytes.iter().position(|&b| b == b'\n') {
                Some(nl) => (&bytes[nl + 1..], start + nl as u64 + 1),
                None => (&[][..], len),
            }
        } else {
            (bytes.as_slice(), 0)
        };
        let turns = parse_chunk(slice, base_offset);
        if start == 0 {
            return Ok(paginate_turns(turns, limit, before));
        }
        if let Some(conv) = try_paginate_tail(turns, limit, before) {
            return Ok(conv);
        }
        start = start.saturating_sub((len - start).max(CONV_TAIL_CHUNK));
    }
}

/// Returns a complete page from a non-zero tail window once enough
/// self-contained turns (starting at or after the window's first `Turn::User`)
/// are available to match a full-file parse.
fn try_paginate_tail(
    mut turns: Vec<Turn>,
    limit: usize,
    before: Option<&str>,
) -> Option<Conversation> {
    if limit == 0 {
        if let Some(before) = before {
            let first_user = turns.iter().position(|t| matches!(t, Turn::User { .. }))?;
            turns[first_user..]
                .iter()
                .position(|t| turn_id(t) == before)?;
        }
        return Some(Conversation {
            turns: Vec::new(),
            earlier: None,
        });
    }
    let first_user = turns.iter().position(|t| matches!(t, Turn::User { .. }))?;
    let end = match before {
        Some(before) => {
            let rel = turns[first_user..]
                .iter()
                .position(|t| turn_id(t) == before)?;
            first_user + rel
        }
        None => turns.len(),
    };
    let complete_count = end - first_user;
    if complete_count > limit || (complete_count == limit && first_user > 0) {
        let start = end - limit;
        let page: Vec<Turn> = turns.drain(start..end).collect();
        let earlier = page.first().map(turn_id);
        return Some(Conversation {
            turns: page,
            earlier,
        });
    }
    None
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClaudeConvLine {
    #[serde(rename = "type")]
    kind: Option<String>,
    uuid: Option<String>,
    timestamp: Option<String>,
    is_meta: Option<bool>,
    message: Option<Value>,
}

fn maybe_claude_conv_line(line: &str) -> bool {
    line.contains("\"user\"") || line.contains("\"assistant\"") || line.contains("\\u")
}

fn read_claude_conversation(
    path: &Path,
    limit: usize,
    before: Option<&str>,
) -> io::Result<Conversation> {
    read_tail_jsonl_conversation(path, limit, before, |slice, base_offset| {
        let mut turns = Vec::new();
        let mut run: Option<PendingAssistant> = None;
        let mut offset = base_offset;
        for raw in slice.split_inclusive(|&b| b == b'\n') {
            let line_offset = offset;
            offset += raw.len() as u64;
            let Ok(text) = std::str::from_utf8(raw) else {
                continue;
            };
            if !maybe_claude_conv_line(text) {
                continue;
            }
            let Ok(entry) = serde_json::from_str::<ClaudeConvLine>(text) else {
                continue;
            };
            let id = entry.uuid.unwrap_or_else(|| format!("off-{line_offset}"));
            let at = entry.timestamp;
            match entry.kind.as_deref() {
                Some("user") => {
                    let Some(content) = entry.message.as_ref().and_then(|m| m.get("content"))
                    else {
                        continue;
                    };
                    let typed = entry.is_meta != Some(true);
                    match content {
                        Value::String(s) if typed && !is_system_reminder(s) => {
                            push_user_turn(&mut turns, &mut run, id, at, s);
                        }
                        Value::Array(blocks) => {
                            let mut texts = Vec::new();
                            for block in blocks {
                                match block.get("type").and_then(Value::as_str) {
                                    Some("text") => {
                                        if typed
                                            && let Some(t) =
                                                block.get("text").and_then(Value::as_str)
                                            && !is_system_reminder(t)
                                        {
                                            texts.push(t);
                                        }
                                    }
                                    Some("tool_result") => {
                                        let cid = block
                                            .get("tool_use_id")
                                            .and_then(Value::as_str)
                                            .unwrap_or_default();
                                        let is_err = block
                                            .get("is_error")
                                            .and_then(Value::as_bool)
                                            .unwrap_or(false);
                                        let out =
                                            collect_value_texts(block.get("content")).join("\n");
                                        if let Some(cur) = run.as_mut() {
                                            cur.attach_result(cid, &out, is_err);
                                        }
                                    }
                                    _ => {}
                                }
                            }
                            if !texts.is_empty() {
                                push_user_turn(&mut turns, &mut run, id, at, &texts.join("\n"));
                            }
                        }
                        _ => {}
                    }
                }
                Some("assistant") => {
                    let Some(msg) = entry.message.as_ref() else {
                        continue;
                    };
                    let cur = run.get_or_insert_with(|| PendingAssistant::new(id, at));
                    if let Some(blocks) = msg.get("content").and_then(Value::as_array) {
                        for block in blocks {
                            match block.get("type").and_then(Value::as_str) {
                                Some("text") => {
                                    if let Some(t) = block.get("text").and_then(Value::as_str) {
                                        cur.push_text(t);
                                    }
                                }
                                Some("tool_use") => {
                                    let cid =
                                        block.get("id").and_then(Value::as_str).unwrap_or_default();
                                    let name = block
                                        .get("name")
                                        .and_then(Value::as_str)
                                        .unwrap_or_default();
                                    cur.push_tool(cid, name, block.get("input"), None);
                                }
                                _ => {}
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(prev) = run
            && !prev.steps.is_empty()
        {
            turns.push(prev.finish());
        }
        turns
    })
}

#[derive(Deserialize)]
struct AgyConvLine {
    #[serde(rename = "type")]
    kind: Option<String>,
    step_index: Option<u64>,
    created_at: Option<String>,
    id: Option<String>,
    tool_call_id: Option<String>,
    content: Option<Value>,
    output: Option<Value>,
    result: Option<Value>,
    error: Option<Value>,
    tool_calls: Option<Vec<Value>>,
}

fn maybe_agy_conv_line(line: &str) -> bool {
    line.contains("USER_INPUT")
        || line.contains("PLANNER_RESPONSE")
        || line.contains("TOOL_RESPONSE")
        || (line.contains("GENERIC")
            && (line.contains("tool_call_id")
                || line.contains("output")
                || line.contains("result")))
        || line.contains("\\u")
}

fn read_agy_conversation(
    path: &Path,
    limit: usize,
    before: Option<&str>,
) -> io::Result<Conversation> {
    read_tail_jsonl_conversation(path, limit, before, |slice, base_offset| {
        let mut turns = Vec::new();
        let mut run: Option<PendingAssistant> = None;
        let mut offset = base_offset;
        for raw in slice.split_inclusive(|&b| b == b'\n') {
            let line_offset = offset;
            offset += raw.len() as u64;
            let Ok(text) = std::str::from_utf8(raw) else {
                continue;
            };
            if !maybe_agy_conv_line(text) {
                continue;
            }
            let Ok(entry) = serde_json::from_str::<AgyConvLine>(text) else {
                continue;
            };
            let step = entry.step_index.unwrap_or(0);
            let id = format!("step-{step}-off-{line_offset}");
            let at = entry.created_at;
            match entry.kind.as_deref() {
                Some("USER_INPUT") => {
                    if let Some(text) = entry.content.as_ref().and_then(Value::as_str) {
                        push_user_turn(&mut turns, &mut run, id, at, agy_user_text(text));
                    }
                }
                Some("PLANNER_RESPONSE") => {
                    let cur = run.get_or_insert_with(|| PendingAssistant::new(id.clone(), at));
                    if let Some(text) = entry.content.as_ref().and_then(Value::as_str) {
                        cur.push_text(text);
                    }
                    if let Some(calls) = entry.tool_calls.as_deref() {
                        for (cidx, call) in calls.iter().enumerate() {
                            let cid = call
                                .get("id")
                                .and_then(Value::as_str)
                                .map(str::to_owned)
                                .unwrap_or_else(|| format!("{id}:{cidx}"));
                            let name = call.get("name").and_then(Value::as_str).unwrap_or_default();
                            cur.push_tool(&cid, name, Some(&agy_args(call)), None);
                        }
                    }
                }
                Some("TOOL_RESPONSE") => {
                    let (cid, is_err, texts) = agy_tool_response_parts(
                        entry.tool_call_id.as_deref(),
                        entry.id.as_deref(),
                        entry.error.as_ref(),
                        entry.content.as_ref(),
                        entry.output.as_ref(),
                        entry.result.as_ref(),
                    );
                    let out = texts.join("\n");
                    if let Some(cur) = run.as_mut() {
                        cur.attach_result(cid.unwrap_or_default(), &out, is_err);
                    }
                }
                Some("GENERIC")
                    if agy_has_tool_payload(
                        entry.tool_call_id.as_deref(),
                        entry.output.as_ref(),
                        entry.result.as_ref(),
                    ) =>
                {
                    let (cid, is_err, texts) = agy_tool_response_parts(
                        entry.tool_call_id.as_deref(),
                        entry.id.as_deref(),
                        entry.error.as_ref(),
                        entry.content.as_ref(),
                        entry.output.as_ref(),
                        entry.result.as_ref(),
                    );
                    let out = texts.join("\n");
                    if let Some(cur) = run.as_mut() {
                        cur.attach_result(cid.unwrap_or_default(), &out, is_err);
                    }
                }
                _ => {}
            }
        }
        if let Some(prev) = run
            && !prev.steps.is_empty()
        {
            turns.push(prev.finish());
        }
        turns
    })
}

fn read_gemini_conversation(
    path: &Path,
    limit: usize,
    before: Option<&str>,
) -> io::Result<Conversation> {
    let session = read_gemini_session(path)?;
    let mut turns = Vec::new();
    let mut run: Option<PendingAssistant> = None;
    for (idx, msg) in session.messages.iter().enumerate() {
        let id = msg
            .get("id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("msg-{idx}"));
        let at = msg
            .get("timestamp")
            .and_then(Value::as_str)
            .map(str::to_owned);
        match msg.get("type").and_then(Value::as_str) {
            Some("user") => {
                let text = collect_value_texts(msg.get("content")).join("\n");
                push_user_turn(&mut turns, &mut run, id, at, &text);
            }
            Some("gemini" | "model") => {
                let cur = run.get_or_insert_with(|| PendingAssistant::new(id.clone(), at));
                let text = collect_value_texts(msg.get("content")).join("\n");
                cur.push_text(&text);
                if let Some(calls) = msg.get("toolCalls").and_then(Value::as_array) {
                    for (cidx, call) in calls.iter().enumerate() {
                        let cid = call
                            .get("id")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                            .unwrap_or_else(|| format!("{id}:{cidx}"));
                        let name = call.get("name").and_then(Value::as_str).unwrap_or_default();
                        let res = call.get("result").map(|r| {
                            let out = collect_value_texts(Some(r)).join("\n");
                            let failed = call
                                .get("status")
                                .and_then(Value::as_str)
                                .is_some_and(|s| s == "error");
                            (clip(out.trim(), RESULT_CHARS), failed)
                        });
                        cur.push_tool(&cid, name, call.get("args"), res);
                    }
                }
            }
            _ => {}
        }
    }
    if let Some(prev) = run
        && !prev.steps.is_empty()
    {
        turns.push(prev.finish());
    }
    Ok(paginate_turns(turns, limit, before))
}

#[derive(Deserialize)]
struct CodexConvLine {
    #[serde(rename = "type")]
    kind: Option<String>,
    timestamp: Option<String>,
    payload: Option<Value>,
}

fn maybe_codex_conv_line(line: &str) -> bool {
    (line.contains("response_item")
        && (line.contains("\"message\"")
            || line.contains("function_call")
            || line.contains("custom_tool_call")))
        || line.contains("turn_aborted")
        || line.contains("\\u")
}

fn read_codex_conversation(
    path: &Path,
    limit: usize,
    before: Option<&str>,
) -> io::Result<Conversation> {
    read_tail_jsonl_conversation(path, limit, before, |slice, base_offset| {
        let mut turns = Vec::new();
        let mut run: Option<PendingAssistant> = None;
        let mut offset = base_offset;
        for raw in slice.split_inclusive(|&b| b == b'\n') {
            let line_offset = offset;
            offset += raw.len() as u64;
            let Ok(text) = std::str::from_utf8(raw) else {
                continue;
            };
            if !maybe_codex_conv_line(text) {
                continue;
            }
            let Ok(entry) = serde_json::from_str::<CodexConvLine>(text) else {
                continue;
            };
            let id = format!("off-{line_offset}");
            let at = entry.timestamp;
            match entry.kind.as_deref() {
                Some("response_item") => {
                    let Some(payload) = entry.payload.as_ref() else {
                        continue;
                    };
                    match payload.get("type").and_then(Value::as_str) {
                        Some("message") => match payload.get("role").and_then(Value::as_str) {
                            Some("user") => {
                                let texts = collect_codex_message_texts(payload.get("content"));
                                push_user_turn(&mut turns, &mut run, id, at, &texts.join("\n"));
                            }
                            Some("assistant") => {
                                let cur = run.get_or_insert_with(|| PendingAssistant::new(id, at));
                                for text in collect_codex_message_texts(payload.get("content")) {
                                    cur.push_text(&text);
                                }
                            }
                            _ => {}
                        },
                        Some("function_call") => {
                            let cur = run.get_or_insert_with(|| PendingAssistant::new(id, at));
                            let cid = payload
                                .get("call_id")
                                .and_then(Value::as_str)
                                .unwrap_or_default();
                            let name = payload
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or_default();
                            let args = parse_json_or_string(payload.get("arguments"));
                            cur.push_tool(cid, name, Some(&args), None);
                        }
                        Some("custom_tool_call") => {
                            let cur = run.get_or_insert_with(|| PendingAssistant::new(id, at));
                            let cid = payload
                                .get("call_id")
                                .and_then(Value::as_str)
                                .unwrap_or_default();
                            let name = payload
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or_default();
                            let input = payload
                                .get("input")
                                .and_then(Value::as_str)
                                .unwrap_or_default();
                            let args = json!({ "input": input });
                            cur.push_tool(cid, name, Some(&args), None);
                        }
                        Some("function_call_output" | "custom_tool_call_output") => {
                            let cid = payload
                                .get("call_id")
                                .and_then(Value::as_str)
                                .unwrap_or_default();
                            let texts = collect_value_texts(payload.get("output"));
                            let failed = codex_output_failed(&texts);
                            let out = texts.join("\n");
                            if let Some(cur) = run.as_mut() {
                                cur.attach_result(cid, &out, failed);
                            }
                        }
                        _ => {}
                    }
                }
                Some("event_msg") => {
                    if entry
                        .payload
                        .as_ref()
                        .and_then(|p| p.get("type"))
                        .and_then(Value::as_str)
                        == Some("turn_aborted")
                        && let Some(cur) = run.as_mut()
                    {
                        cur.stop_reason = Some("aborted".to_owned());
                    }
                }
                _ => {}
            }
        }
        if let Some(prev) = run
            && !prev.steps.is_empty()
        {
            turns.push(prev.finish());
        }
        turns
    })
}

/// Reads the transcript entry backing a [`Sighting`] for any harness.
pub fn read_entry(
    harness: HarnessKind,
    path: &Path,
    sighting: &Sighting,
) -> Result<EntryText, EvidenceError> {
    match harness {
        HarnessKind::Omp | HarnessKind::Pi => crate::transcript::read_entry(path, sighting),
        HarnessKind::Gemini => read_gemini_entry(path, sighting),
        HarnessKind::Claude | HarnessKind::Antigravity | HarnessKind::Codex => {
            read_jsonl_entry(harness, path, sighting)
        }
    }
}

/// Reads an entry by its conversation turn/entry id (`GET /api/sessions/{id}/entries/{entry_id}`).
pub fn read_entry_by_id(
    harness: HarnessKind,
    path: &Path,
    entry_id: &str,
) -> Result<EntryText, EvidenceError> {
    let sighting = Sighting {
        entry_id: entry_id.to_owned(),
        offset: 0,
        at: None,
        needle: String::new(),
    };
    match harness {
        HarnessKind::Omp | HarnessKind::Pi | HarnessKind::Gemini => {
            read_entry(harness, path, &sighting)
        }
        HarnessKind::Claude | HarnessKind::Antigravity | HarnessKind::Codex => {
            let file = match File::open(path) {
                Ok(file) => file,
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    return Err(EvidenceError::Unavailable);
                }
                Err(err) => return Err(EvidenceError::Io(err)),
            };
            match harness {
                HarnessKind::Claude | HarnessKind::Codex => {
                    if let Some(off) = entry_id
                        .strip_prefix("off-")
                        .and_then(|s| s.parse::<u64>().ok())
                        && let Some(val) = read_line_at(&file, off)?
                    {
                        return Ok(render_generic_value(harness, &val));
                    }
                }
                HarnessKind::Antigravity => {
                    if let Some((step_str, off_str)) = entry_id
                        .strip_prefix("step-")
                        .and_then(|rest| rest.split_once("-off-"))
                        .or_else(|| entry_id.split_once(':'))
                        && let (Ok(step), Ok(off)) =
                            (step_str.parse::<u64>(), off_str.parse::<u64>())
                    {
                        if let Some(val) = read_line_at(&file, off)?
                            && val.get("step_index").and_then(Value::as_u64).unwrap_or(0) == step
                        {
                            return Ok(render_generic_value(harness, &val));
                        }
                        let agy_sighting = Sighting {
                            entry_id: entry_id.to_owned(),
                            offset: off,
                            at: None,
                            needle: String::new(),
                        };
                        return read_jsonl_entry(harness, path, &agy_sighting);
                    }
                }
                _ => {}
            }
            let target_line = match harness {
                HarnessKind::Claude | HarnessKind::Codex => entry_id
                    .strip_prefix("line-")
                    .and_then(|s| s.parse::<usize>().ok()),
                HarnessKind::Antigravity => entry_id
                    .strip_prefix("step-")
                    .and_then(|rest| rest.split_once('-'))
                    .and_then(|(_, idx)| idx.parse::<usize>().ok()),
                _ => None,
            };
            let mut reader = BufReader::with_capacity(1 << 16, &file);
            let mut line = Vec::new();
            let mut idx = 0usize;
            // A line past the limit counts in the numbering but is not kept.
            while !matches!(
                read_line(&mut reader, &mut line, LINE_BYTES).map_err(EvidenceError::Io)?,
                Line::End
            ) {
                let current = idx;
                idx += 1;
                if let Some(wanted) = target_line {
                    if current < wanted {
                        continue;
                    }
                    if current > wanted {
                        break;
                    }
                } else if harness == HarnessKind::Claude {
                    let Ok(text) = std::str::from_utf8(&line) else {
                        continue;
                    };
                    if !text.contains(entry_id) && !text.contains("\\u") {
                        continue;
                    }
                } else {
                    break;
                }
                let Ok(val) = serde_json::from_slice::<Value>(&line) else {
                    continue;
                };
                let matches = match harness {
                    HarnessKind::Claude => {
                        val.get("uuid").and_then(Value::as_str) == Some(entry_id)
                            || target_line == Some(current)
                    }
                    HarnessKind::Antigravity => {
                        let step = val
                            .get("step_index")
                            .and_then(Value::as_u64)
                            .unwrap_or(current as u64);
                        format!("step-{step}-{current}") == entry_id
                    }
                    HarnessKind::Codex => target_line == Some(current),
                    _ => false,
                };
                if matches {
                    return Ok(render_generic_value(harness, &val));
                }
            }
            Err(EvidenceError::Unavailable)
        }
    }
}

fn read_gemini_entry(path: &Path, sighting: &Sighting) -> Result<EntryText, EvidenceError> {
    let session = match read_gemini_session(path) {
        Ok(session) => session,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Err(EvidenceError::Unavailable);
        }
        Err(err) => return Err(EvidenceError::Io(err)),
    };
    let messages = &session.messages;
    let found = messages
        .get(sighting.offset as usize)
        .filter(|m| {
            let synth = format!("msg-{}", sighting.offset);
            m.get("id")
                .and_then(Value::as_str)
                .map_or(sighting.entry_id == synth, |id| id == sighting.entry_id)
        })
        .or_else(|| {
            messages.iter().enumerate().find_map(|(idx, m)| {
                let id_matches = m.get("id").and_then(Value::as_str)
                    == Some(sighting.entry_id.as_str())
                    || sighting.entry_id == format!("msg-{idx}");
                id_matches.then_some(m)
            })
        })
        .ok_or(EvidenceError::Unavailable)?;
    Ok(render_generic_value(HarnessKind::Gemini, found))
}

fn read_line_at(file: &File, offset: u64) -> Result<Option<Value>, EvidenceError> {
    let mut reader = BufReader::with_capacity(1 << 16, file);
    reader
        .seek(SeekFrom::Start(offset))
        .map_err(EvidenceError::Io)?;
    let mut line = Vec::new();
    match read_line(&mut reader, &mut line, LINE_BYTES).map_err(EvidenceError::Io)? {
        Line::Ended(_) | Line::Unended => Ok(serde_json::from_slice::<Value>(&line).ok()),
        Line::TooLong { .. } | Line::End => Ok(None),
    }
}

fn jsonl_entry_matches_at(
    harness: HarnessKind,
    val: &Value,
    line_offset: u64,
    sighting: &Sighting,
) -> bool {
    let id = sighting.entry_id.as_str();
    if id.is_empty() {
        return true;
    }
    match harness {
        HarnessKind::Claude => match val.get("uuid").and_then(Value::as_str) {
            Some(uuid) => uuid == id,
            None => {
                id == format!("off-{line_offset}")
                    && sighting
                        .at
                        .as_deref()
                        .is_none_or(|ts| val.get("timestamp").and_then(Value::as_str) == Some(ts))
            }
        },
        HarnessKind::Antigravity => {
            let step = val.get("step_index").and_then(Value::as_u64).unwrap_or(0);
            let ts_ok = sighting
                .at
                .as_deref()
                .is_none_or(|ts| val.get("created_at").and_then(Value::as_str) == Some(ts));
            ts_ok
                && (id == format!("{step}:{line_offset}")
                    || id == format!("step-{step}-off-{line_offset}"))
        }
        HarnessKind::Codex => {
            let ts_ok = sighting
                .at
                .as_deref()
                .is_none_or(|ts| val.get("timestamp").and_then(Value::as_str) == Some(ts));
            ts_ok && id == format!("off-{line_offset}")
        }
        HarnessKind::Omp | HarnessKind::Pi | HarnessKind::Gemini => false,
    }
}

fn jsonl_entry_matches_fallback(harness: HarnessKind, val: &Value, sighting: &Sighting) -> bool {
    let id = sighting.entry_id.as_str();
    match harness {
        HarnessKind::Claude => {
            if !id.is_empty() && val.get("uuid").and_then(Value::as_str) == Some(id) {
                return true;
            }
            id.starts_with("off-")
                && (sighting.at.is_some() || !sighting.needle.is_empty())
                && sighting
                    .at
                    .as_deref()
                    .is_none_or(|ts| val.get("timestamp").and_then(Value::as_str) == Some(ts))
        }
        HarnessKind::Antigravity => {
            let step = val.get("step_index").and_then(Value::as_u64).unwrap_or(0);
            let wanted_step = id
                .strip_prefix("step-")
                .and_then(|rest| rest.split_once("-off-"))
                .or_else(|| id.split_once(':'))
                .and_then(|(step_str, _)| step_str.parse::<u64>().ok());
            wanted_step == Some(step)
                && sighting
                    .at
                    .as_deref()
                    .is_none_or(|ts| val.get("created_at").and_then(Value::as_str) == Some(ts))
        }
        HarnessKind::Codex => {
            (sighting.at.is_some() || !sighting.needle.is_empty())
                && sighting
                    .at
                    .as_deref()
                    .is_none_or(|ts| val.get("timestamp").and_then(Value::as_str) == Some(ts))
        }
        HarnessKind::Omp | HarnessKind::Pi | HarnessKind::Gemini => false,
    }
}

fn read_jsonl_entry(
    harness: HarnessKind,
    path: &Path,
    sighting: &Sighting,
) -> Result<EntryText, EvidenceError> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Err(EvidenceError::Unavailable);
        }
        Err(err) => return Err(EvidenceError::Io(err)),
    };
    if let Some(val) = read_line_at(&file, sighting.offset)?
        && jsonl_entry_matches_at(harness, &val, sighting.offset, sighting)
    {
        let rendered = render_generic_value(harness, &val);
        let codex_same_offset_ok = harness != HarnessKind::Codex
            || sighting.at.is_some()
            || sighting.needle.is_empty()
            || rendered.text.contains(&sighting.needle);
        if codex_same_offset_ok {
            return Ok(rendered);
        }
    }
    if sighting.entry_id.is_empty() && sighting.at.is_none() && sighting.needle.is_empty() {
        return Err(EvidenceError::Unavailable);
    }
    let mut reader = BufReader::with_capacity(1 << 16, &file);
    reader.seek(SeekFrom::Start(0)).map_err(EvidenceError::Io)?;
    let mut line = Vec::new();
    let mut first_candidate: Option<EntryText> = None;
    loop {
        match read_line(&mut reader, &mut line, LINE_BYTES).map_err(EvidenceError::Io)? {
            Line::Ended(_) | Line::Unended => {}
            Line::TooLong { .. } => continue,
            Line::End => break,
        }
        let Ok(val) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        if !jsonl_entry_matches_fallback(harness, &val, sighting) {
            continue;
        }
        let rendered = render_generic_value(harness, &val);
        if sighting.needle.is_empty() || rendered.text.contains(&sighting.needle) {
            return Ok(rendered);
        }
        let has_identity = match harness {
            HarnessKind::Claude => val.get("uuid").and_then(Value::as_str).is_some(),
            HarnessKind::Antigravity => true,
            HarnessKind::Codex => sighting.at.is_some(),
            _ => false,
        };
        if has_identity && first_candidate.is_none() {
            first_candidate = Some(rendered);
        }
    }
    first_candidate.ok_or(EvidenceError::Unavailable)
}

fn render_generic_value(harness: HarnessKind, val: &Value) -> EntryText {
    let (role, at, body) = match harness {
        HarnessKind::Claude => {
            let role = val
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("entry")
                .to_owned();
            let at = val
                .get("timestamp")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let body =
                collect_value_texts(val.get("message").and_then(|m| m.get("content"))).join("\n");
            (role, at, body)
        }
        HarnessKind::Antigravity => {
            let role = match val.get("type").and_then(Value::as_str) {
                Some("USER_INPUT") => "user",
                Some("PLANNER_RESPONSE") => "assistant",
                _ => "toolResult",
            }
            .to_owned();
            let at = val
                .get("created_at")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let content = val
                .get("content")
                .or_else(|| val.get("output"))
                .or_else(|| val.get("result"));
            let mut parts = match (role.as_str(), content) {
                ("user", Some(Value::String(text))) => vec![agy_user_text(text).to_owned()],
                _ => collect_value_texts(content),
            };
            if let Some(calls) = val.get("tool_calls").and_then(Value::as_array) {
                for call in calls {
                    let name = call.get("name").and_then(Value::as_str).unwrap_or_default();
                    parts.push(format!("[{name} call]\n{}", agy_args(call)));
                }
            }
            (role, at, parts.join("\n"))
        }
        HarnessKind::Gemini => {
            let role = match val.get("type").and_then(Value::as_str) {
                Some("user") => "user",
                _ => "assistant",
            }
            .to_owned();
            let at = val
                .get("timestamp")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let mut parts = collect_value_texts(val.get("content"));
            if let Some(calls) = val.get("toolCalls").and_then(Value::as_array) {
                for call in calls {
                    parts.push(call.to_string());
                }
            }
            (role, at, parts.join("\n"))
        }
        HarnessKind::Codex | HarnessKind::Omp | HarnessKind::Pi => {
            let role = val
                .get("payload")
                .and_then(|p| p.get("role").or_else(|| p.get("type")))
                .and_then(Value::as_str)
                .unwrap_or("entry")
                .to_owned();
            let at = val
                .get("timestamp")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let body = val
                .get("payload")
                .map_or_else(|| val.to_string(), codex_payload_text);
            (role, at, body)
        }
    };
    let (text, truncated) = cap_entry_text(body);
    EntryText {
        role,
        at,
        text,
        truncated,
    }
}

/// The text of a Codex record: what a message says, what a call was given,
/// or what it printed.
fn codex_payload_text(payload: &Value) -> String {
    let text = match payload.get("type").and_then(Value::as_str) {
        Some("message") => Some(collect_codex_message_texts(payload.get("content")).join("\n")),
        Some("function_call") => payload.get("arguments").map(plain_text),
        Some("custom_tool_call") => payload.get("input").map(plain_text),
        Some("function_call_output" | "custom_tool_call_output") => {
            Some(collect_value_texts(payload.get("output")).join("\n"))
        }
        _ => None,
    };
    text.unwrap_or_else(|| payload.to_string())
}

fn plain_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object::{EdgeKind, ObjectKey};
    use crate::transcript::Last;

    #[test]
    fn harness_ids_and_resume_commands_round_trip() {
        assert_eq!(HarnessKind::Omp.format_id("abc"), "abc");
        assert_eq!(HarnessKind::Claude.format_id("abc"), "claude:abc");
        assert_eq!(HarnessKind::Antigravity.format_id("abc"), "agy:abc");
        assert_eq!(
            HarnessKind::Antigravity
                .resume_command("agy:abc")
                .as_deref(),
            Some("agy resume abc")
        );
        assert_eq!(
            HarnessKind::Claude.resume_command("claude:abc").as_deref(),
            Some("claude --resume abc")
        );
    }

    #[test]
    fn claude_tool_results_inside_user_entries_pair_with_gh_pr_create() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("c1.jsonl");
        let lines = [
            json!({
                "type": "user",
                "sessionId": "c1",
                "uuid": "u1",
                "cwd": "/work/proj",
                "timestamp": "2026-12-05T01:00:00Z",
                "message": { "role": "user", "content": "Open the PR" }
            }),
            json!({
                "type": "assistant",
                "sessionId": "c1",
                "uuid": "a1",
                "timestamp": "2026-12-05T01:00:02Z",
                "message": {
                    "role": "assistant",
                    "stop_reason": "tool_use",
                    "content": [{
                        "type": "tool_use",
                        "id": "tu1",
                        "name": "Bash",
                        "input": { "command": "gh pr create --fill" }
                    }]
                }
            }),
            json!({
                "type": "user",
                "sessionId": "c1",
                "uuid": "u2",
                "timestamp": "2026-12-05T01:00:04Z",
                "message": {
                    "role": "user",
                    "content": [{
                        "type": "tool_result",
                        "tool_use_id": "tu1",
                        "content": "https://github.com/Acme/Widgets/pull/88\n",
                        "is_error": false
                    }]
                }
            }),
        ];
        let body: String = lines.iter().map(|l| format!("{l}\n")).collect();
        fs::write(&path, body).expect("write");

        let ctx = Context {
            default_repo: Some("Acme/Widgets"),
            human: true,
            cwd: "/work/proj",
        };
        let facts = scan(HarnessKind::Claude, &path, None, &ctx).expect("scan");
        assert_eq!(facts.first_prompt.as_deref(), Some("Open the PR"));
        assert!(facts.tail.pending_tools.is_empty());
        assert!(facts.edges.iter().any(|e| {
            e.kind == EdgeKind::Created
                && e.key
                    == ObjectKey::GitHub {
                        repo: "acme/widgets".into(),
                        number: 88,
                    }
        }));
    }

    /// Writes `lines` as JSONL and returns the byte offset of each line.
    fn write_jsonl(path: &Path, lines: &[Value]) -> Vec<u64> {
        let mut body = String::new();
        let mut offsets = Vec::new();
        for line in lines {
            offsets.push(body.len() as u64);
            body.push_str(&format!("{line}\n"));
        }
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
        offsets
    }

    fn human() -> Context<'static> {
        Context {
            default_repo: None,
            human: true,
            cwd: "/work/proj",
        }
    }

    fn at(entry_id: &str, offset: u64) -> Sighting {
        Sighting {
            entry_id: entry_id.to_owned(),
            offset,
            at: None,
            needle: String::new(),
        }
    }

    fn user_texts(conversation: &Conversation) -> Vec<&str> {
        conversation
            .turns
            .iter()
            .filter_map(|turn| match turn {
                Turn::User { text, .. } => Some(text.as_str()),
                Turn::Assistant { .. } => None,
            })
            .collect()
    }

    /// Adds `text` to the end of the file at `path`, which keeps its inode.
    fn append(path: &Path, text: &str) {
        let mut body = fs::read_to_string(path).unwrap();
        body.push_str(text);
        fs::write(path, body).unwrap();
    }

    fn tool_results(conversation: &Conversation) -> Vec<Option<&str>> {
        conversation
            .turns
            .iter()
            .filter_map(|turn| match turn {
                Turn::Assistant { steps, .. } => Some(steps),
                Turn::User { .. } => None,
            })
            .flatten()
            .filter_map(|step| match step {
                Step::Tool(tool) => Some(tool.result.as_deref()),
                Step::Text { .. } => None,
            })
            .collect()
    }

    fn gemini_index() -> RootIndex {
        RootIndex {
            agy_workspaces: HashMap::new(),
            gemini_projects: HashMap::from([("widgets".to_owned(), "/work/proj".to_owned())]),
        }
    }

    #[test]
    fn gemini_jsonl_sessions_are_listed_once_beside_the_legacy_file_they_replace() {
        let dir = tempfile::tempdir().unwrap();
        let chats = dir.path().join("widgets/chats");
        fs::create_dir_all(&chats).unwrap();
        for name in [
            "session-2025-11-22T03-13-old1.json",
            "session-2025-11-22T03-17-both.json",
            "session-2025-11-22T03-17-both.jsonl",
            "session-2026-12-05T02-03-new1.jsonl",
            "session-2026-12-05T02-03-new1.jsonl.tmp-42",
            "logs.json",
        ] {
            fs::write(chats.join(name), "{}\n").unwrap();
        }
        let mut names: Vec<String> = session_files(HarnessKind::Gemini, dir.path())
            .into_iter()
            .map(|(path, _, _)| path.file_name().unwrap().to_str().unwrap().to_owned())
            .collect();
        names.sort();
        assert_eq!(
            names,
            [
                "session-2025-11-22T03-13-old1.json",
                "session-2025-11-22T03-17-both.jsonl",
                "session-2026-12-05T02-03-new1.jsonl",
            ]
        );
    }

    #[test]
    fn a_gemini_jsonl_session_is_read_through_its_updates_rewinds_and_patches() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir
            .path()
            .join("widgets/chats/session-2026-12-05T02-03-g1.jsonl");
        let user = |id: &str, text: &str| {
            json!({
                "id": id,
                "timestamp": "2026-12-05T02:03:01Z",
                "type": "user",
                "content": [{ "text": text }]
            })
        };
        write_jsonl(
            &path,
            &[
                json!({
                    "sessionId": "g1",
                    "projectHash": "h1",
                    "startTime": "2026-12-05T02:03:00Z",
                    "lastUpdated": "2026-12-05T02:03:00Z",
                    "kind": "main"
                }),
                user("m1", "Review https://github.com/acme/widgets/pull/7"),
                json!({ "$set": { "lastUpdated": "2026-12-05T02:03:01Z" } }),
                json!({
                    "id": "m2",
                    "timestamp": "2026-12-05T02:03:02Z",
                    "type": "gemini",
                    "content": "Reading it.",
                    "toolCalls": [{
                        "id": "t1",
                        "name": "read_file",
                        "args": { "path": "src/lib.rs" }
                    }]
                }),
                json!({ "$patch": { "updates": [{
                    "id": "m2",
                    "toolCalls": [{
                        "id": "t1",
                        "result": [{ "functionResponse": {
                            "id": "t1",
                            "name": "read_file",
                            "response": { "output": "fn main() {}" }
                        } }]
                    }]
                }] } }),
                user("m3", "Never mind"),
                json!({ "$rewindTo": "m3" }),
                user("m4", "Fix the loop"),
                user("m4", "Fix the loop in main"),
                json!({ "$set": { "lastUpdated": "2026-12-05T02:03:05Z" } }),
            ],
        );
        append(&path, "not json\n{\"id\":\"m5\",\"type\":\"user\",\"con");

        let (header, title) = read_head(HarnessKind::Gemini, &path, &gemini_index())
            .unwrap()
            .unwrap();
        assert_eq!(header.id, "gemini:g1");
        assert_eq!(header.cwd, "/work/proj");
        assert_eq!(header.created.as_deref(), Some("2026-12-05T02:03:00Z"));
        assert_eq!(title, None);

        let facts = scan(HarnessKind::Gemini, &path, None, &human()).unwrap();
        assert_eq!(
            facts.first_prompt.as_deref(),
            Some("Review https://github.com/acme/widgets/pull/7")
        );
        assert_eq!(
            facts.recent_prompts,
            [
                "Review https://github.com/acme/widgets/pull/7",
                "Fix the loop in main"
            ]
        );
        assert!(facts.tail.pending_tools.is_empty());
        assert_eq!(facts.tail.last, Last::User);
        assert_eq!(facts.skipped_lines, 1);

        let conversation = read_conversation(HarnessKind::Gemini, &path, 10, None).unwrap();
        assert_eq!(
            user_texts(&conversation),
            [
                "Review https://github.com/acme/widgets/pull/7",
                "Fix the loop in main"
            ]
        );
        assert_eq!(tool_results(&conversation), [Some("fn main() {}")]);

        let entry = read_entry(HarnessKind::Gemini, &path, &at("m4", 2)).unwrap();
        assert_eq!(entry.role, "user");
        assert_eq!(entry.text, "Fix the loop in main");
    }

    #[test]
    fn gemini_patches_remove_reorder_and_replace_messages_as_the_cli_does() {
        let ids = |session: &GeminiSession| -> Vec<String> {
            session
                .messages
                .iter()
                .filter_map(gemini_message_id)
                .map(str::to_owned)
                .collect()
        };
        let mut session = GeminiSession::default();
        for id in ["a", "b", "c"] {
            session.apply(json!({ "id": id, "type": "user", "content": id }));
        }
        session.apply(json!({ "$patch": { "removeIds": ["b"], "orderIds": ["c", "a"] } }));
        assert_eq!(ids(&session), ["c", "a"]);

        session.apply(json!({ "$patch": { "id": "a", "content": "changed" } }));
        assert_eq!(session.messages[1]["content"], "changed");

        session.apply(json!({ "$rewindTo": "unknown" }));
        assert!(session.messages.is_empty());

        session.apply(json!({ "$set": { "lastUpdated": "2026-12-05T02:03:05Z" } }));
        session.apply(json!({ "$set": {
            "messages": [{ "id": "z", "type": "user", "content": "Fresh start" }, 7]
        } }));
        assert_eq!(ids(&session), ["z"]);

        for odd in [
            json!({ "$set": 5 }),
            json!({ "$patch": { "updates": [{ "id": "nope", "content": "x" }, 3] } }),
            json!({ "$patch": { "removeIds": [3], "orderIds": [null] } }),
            json!({ "type": "user" }),
            json!([1, 2]),
        ] {
            session.apply(odd);
        }
        assert_eq!(ids(&session), ["z"]);
    }

    #[test]
    fn empty_and_unfinished_gemini_jsonl_sessions_read_as_empty_without_failing() {
        let dir = tempfile::tempdir().unwrap();
        let chats = dir.path().join("widgets/chats");
        fs::create_dir_all(&chats).unwrap();
        let empty = chats.join("session-2026-12-05T02-04-empty.jsonl");
        fs::write(&empty, "").unwrap();
        let unfinished = chats.join("session-2026-12-05T02-05-cut.jsonl");
        fs::write(&unfinished, r#"{"sessionId":"g3","projectHash":"h"#).unwrap();

        for path in [&empty, &unfinished] {
            assert!(
                read_head(HarnessKind::Gemini, path, &gemini_index())
                    .unwrap()
                    .is_none()
            );
            let facts = scan(HarnessKind::Gemini, path, None, &human()).unwrap();
            assert_eq!(facts.first_prompt, None);
            assert_eq!(facts.skipped_lines, 0);
            let conversation = read_conversation(HarnessKind::Gemini, path, 10, None).unwrap();
            assert!(conversation.turns.is_empty());
            assert!(matches!(
                read_entry(HarnessKind::Gemini, path, &at("m1", 0)),
                Err(EvidenceError::Unavailable)
            ));
        }
    }

    #[test]
    fn a_legacy_gemini_json_session_still_reads_as_one_document() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir
            .path()
            .join("widgets/chats/session-2025-11-22T03-13-old1.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let doc = json!({
            "sessionId": "old1",
            "projectHash": "h0",
            "startTime": "2025-11-22T03:13:00Z",
            "lastUpdated": "2025-11-22T03:14:00Z",
            "messages": [
                {
                    "id": "o1",
                    "timestamp": "2025-11-22T03:13:01Z",
                    "type": "user",
                    "content": "Inspect the cache"
                },
                {
                    "id": "o2",
                    "timestamp": "2025-11-22T03:13:05Z",
                    "type": "gemini",
                    "content": "It is cold.",
                    "toolCalls": [{ "id": "t1", "name": "ls", "args": {}, "result": "cache.db" }]
                }
            ]
        });
        fs::write(&path, serde_json::to_string_pretty(&doc).unwrap()).unwrap();

        let (header, _) = read_head(HarnessKind::Gemini, &path, &gemini_index())
            .unwrap()
            .unwrap();
        assert_eq!(header.id, "gemini:old1");
        assert_eq!(header.created.as_deref(), Some("2025-11-22T03:13:00Z"));
        let facts = scan(HarnessKind::Gemini, &path, None, &human()).unwrap();
        assert_eq!(facts.first_prompt.as_deref(), Some("Inspect the cache"));
        assert_eq!(facts.skipped_lines, 0);
        let conversation = read_conversation(HarnessKind::Gemini, &path, 10, None).unwrap();
        assert_eq!(user_texts(&conversation), ["Inspect the cache"]);
        assert_eq!(tool_results(&conversation), [Some("cache.db")]);
        let entry = read_entry(HarnessKind::Gemini, &path, &at("o2", 1)).unwrap();
        assert_eq!(entry.role, "assistant");
        assert!(entry.text.starts_with("It is cold."));
    }

    #[test]
    fn antigravity_prompts_are_read_from_inside_the_user_request_wrapper() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir
            .path()
            .join("brain/a1/.system_generated/logs/transcript.jsonl");
        let offsets = write_jsonl(
            &path,
            &[
                json!({
                    "type": "USER_INPUT",
                    "step_index": 0,
                    "created_at": "2026-12-05T02:01:00Z",
                    "content": "<USER_REQUEST>\nPolish the docs\nfor the release\n\
                        </USER_REQUEST>\n<ADDITIONAL_METADATA>\n\
                        The current local time is: 2026-12-05T02:01:00Z.\n\
                        </ADDITIONAL_METADATA>\n<USER_SETTINGS_CHANGE>\n\
                        mode: fast\n</USER_SETTINGS_CHANGE>"
                }),
                json!({
                    "type": "PLANNER_RESPONSE",
                    "step_index": 1,
                    "created_at": "2026-12-05T02:01:05Z",
                    "content": "Done."
                }),
                json!({
                    "type": "USER_INPUT",
                    "step_index": 2,
                    "created_at": "2026-12-05T02:02:00Z",
                    "content": "Then tag it"
                }),
            ],
        );

        let facts = scan(HarnessKind::Antigravity, &path, None, &human()).unwrap();
        assert_eq!(
            facts.first_prompt.as_deref(),
            Some("Polish the docs\nfor the release")
        );
        assert_eq!(
            facts.recent_prompts,
            ["Polish the docs\nfor the release", "Then tag it"]
        );
        let conversation = read_conversation(HarnessKind::Antigravity, &path, 10, None).unwrap();
        assert_eq!(
            user_texts(&conversation),
            ["Polish the docs\nfor the release", "Then tag it"]
        );
        let entry = read_entry(HarnessKind::Antigravity, &path, &at("", offsets[0])).unwrap();
        assert_eq!(entry.role, "user");
        assert_eq!(entry.text, "Polish the docs\nfor the release");
    }

    #[test]
    fn claude_system_reminders_and_meta_entries_are_not_the_users_prompt() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("-work-proj/c2.jsonl");
        let user = |uuid: &str, content: Value| {
            json!({
                "type": "user",
                "sessionId": "c2",
                "uuid": uuid,
                "cwd": "/work/proj",
                "timestamp": "2026-12-05T01:00:00Z",
                "message": { "role": "user", "content": content }
            })
        };
        let mut meta = user(
            "u2",
            json!([{ "type": "text", "text": "[Image: source: /tmp/shot.png]" }]),
        );
        meta["isMeta"] = json!(true);
        write_jsonl(
            &path,
            &[
                user(
                    "u1",
                    json!([
                        {
                            "type": "text",
                            "text": "<system-reminder>\nNo folder was chosen.\n</system-reminder>\n"
                        },
                        { "type": "text", "text": "Fix the bug" }
                    ]),
                ),
                json!({
                    "type": "assistant",
                    "sessionId": "c2",
                    "uuid": "a1",
                    "timestamp": "2026-12-05T01:00:05Z",
                    "message": {
                        "role": "assistant",
                        "stop_reason": "end_turn",
                        "content": [{ "type": "text", "text": "Fixed." }]
                    }
                }),
                meta,
                user(
                    "u3",
                    json!("  <system-reminder>\nToday is Friday.\n</system-reminder>"),
                ),
            ],
        );

        let facts = scan(HarnessKind::Claude, &path, None, &human()).unwrap();
        assert_eq!(facts.first_prompt.as_deref(), Some("Fix the bug"));
        assert_eq!(facts.recent_prompts, ["Fix the bug"]);
        assert_eq!(
            facts.tail.last,
            Last::Assistant {
                stop_reason: "stop".to_owned()
            }
        );
        let conversation = read_conversation(HarnessKind::Claude, &path, 10, None).unwrap();
        assert_eq!(user_texts(&conversation), ["Fix the bug"]);
    }

    #[test]
    fn a_claude_rename_after_the_head_lines_is_the_scanned_title() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("-work-proj/c3.jsonl");
        let title =
            |name: &str| json!({ "type": "custom-title", "sessionId": "c3", "customTitle": name });
        let mut lines = vec![
            title("First name"),
            json!({
                "type": "user",
                "sessionId": "c3",
                "uuid": "u1",
                "cwd": "/work/proj",
                "timestamp": "2026-12-05T01:00:00Z",
                "message": { "role": "user", "content": "Start" }
            }),
        ];
        lines.extend((0..70).map(|i| json!({ "type": "file-history-snapshot", "messageId": i })));
        write_jsonl(&path, &lines);
        let facts = scan(HarnessKind::Claude, &path, None, &human()).unwrap();
        assert_eq!(facts.title.as_deref(), Some("First name"));

        append(&path, &format!("{}\n", title("Renamed")));
        let facts = scan(HarnessKind::Claude, &path, Some(facts), &human()).unwrap();
        assert_eq!(facts.title.as_deref(), Some("Renamed"));
        let (_, head_title) = read_head(HarnessKind::Claude, &path, &RootIndex::default())
            .unwrap()
            .unwrap();
        assert_eq!(head_title.as_deref(), Some("First name"));
    }

    #[test]
    fn codex_evidence_is_the_text_of_the_message_call_or_output() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("2026/12/05/rollout-x1.jsonl");
        let item = |payload: Value| {
            json!({
                "timestamp": "2026-12-05T02:02:01Z",
                "type": "response_item",
                "payload": payload
            })
        };
        let offsets = write_jsonl(
            &path,
            &[
                json!({
                    "timestamp": "2026-12-05T02:02:00Z",
                    "type": "session_meta",
                    "payload": { "id": "x1", "cwd": "/work/proj" }
                }),
                item(json!({
                    "type": "message",
                    "role": "user",
                    "content": [
                        { "type": "input_text", "text": "<environment_context>\n</environment_context>" },
                        { "type": "input_text", "text": "a 10:42\nb 10:43" }
                    ]
                })),
                item(json!({
                    "type": "function_call",
                    "call_id": "c1",
                    "name": "exec_command",
                    "arguments": "{\"cmd\":\"ls\"}"
                })),
                item(json!({
                    "type": "custom_tool_call",
                    "call_id": "c2",
                    "name": "apply_patch",
                    "input": "*** Begin Patch\n*** End Patch\n"
                })),
                item(json!({
                    "type": "function_call_output",
                    "call_id": "c1",
                    "output": "a.rs\nb.rs"
                })),
                item(json!({ "type": "reasoning", "summary": [] })),
            ],
        );
        let text = |line: usize| {
            read_entry(HarnessKind::Codex, &path, &at("", offsets[line]))
                .unwrap()
                .text
        };
        assert_eq!(text(1), "a 10:42\nb 10:43");
        assert_eq!(text(2), "{\"cmd\":\"ls\"}");
        assert_eq!(text(3), "*** Begin Patch\n*** End Patch\n");
        assert_eq!(text(4), "a.rs\nb.rs");
        let other: Value = serde_json::from_str(&text(5)).unwrap();
        assert_eq!(other, json!({ "type": "reasoning", "summary": [] }));
    }

    #[tokio::test]
    async fn open_files_in_dir_maps_canonical_lsof_paths_back_to_symlinked_root() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real-codex");
        let sub = real.join("2026/12/05");
        fs::create_dir_all(&sub).unwrap();
        let real_file = sub.join("rollout-1.jsonl");
        fs::write(&real_file, "{}\n").unwrap();

        let link = dir.path().join("codex-link");
        symlink(&real, &link).unwrap();

        let canon_file = fs::canonicalize(&real_file).unwrap();
        let lsof = dir.path().join("fake-lsof");
        let script = format!("#!/bin/sh\nprintf 'p42\\nn{}\\n'\n", canon_file.display());
        fs::write(&lsof, script).unwrap();
        fs::set_permissions(&lsof, fs::Permissions::from_mode(0o755)).unwrap();

        let open = open_files_in_dir(&lsof, &link, true).await.unwrap();
        let uncanon = link.join("2026/12/05/rollout-1.jsonl");
        assert!(
            open.contains(&uncanon),
            "expected symlink path {} in {open:?}",
            uncanon.display()
        );
        assert!(
            open.contains(&canon_file),
            "expected canonical path {} in {open:?}",
            canon_file.display()
        );
    }

    #[test]
    fn agy_generic_lifecycle_before_tool_response_does_not_clobber_tool_result() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir
            .path()
            .join("brain/a2/.system_generated/logs/transcript.jsonl");
        write_jsonl(
            &path,
            &[
                json!({
                    "type": "USER_INPUT",
                    "step_index": 0,
                    "created_at": "2026-12-05T02:01:00Z",
                    "content": "Run tests"
                }),
                json!({
                    "type": "PLANNER_RESPONSE",
                    "step_index": 1,
                    "created_at": "2026-12-05T02:01:01Z",
                    "content": "Running.",
                    "tool_calls": [
                        { "id": "call-1", "name": "run_command", "args": { "CommandLine": "cargo test" } },
                        { "id": "call-2", "name": "read_file", "args": { "Path": "src/lib.rs" } }
                    ]
                }),
                // Lifecycle GENERIC event without tool_call_id/output/result must be ignored.
                json!({
                    "type": "GENERIC",
                    "step_index": 2,
                    "created_at": "2026-12-05T02:01:02Z",
                    "content": "status: running"
                }),
                // TOOL_RESPONSE has both an entry `id` and `tool_call_id`; `tool_call_id` wins.
                json!({
                    "type": "TOOL_RESPONSE",
                    "step_index": 3,
                    "created_at": "2026-12-05T02:01:03Z",
                    "id": "entry-3",
                    "tool_call_id": "call-1",
                    "output": "12 passed"
                }),
                // GENERIC with explicit tool_call_id and result is still accepted.
                json!({
                    "type": "GENERIC",
                    "step_index": 4,
                    "created_at": "2026-12-05T02:01:04Z",
                    "id": "entry-4",
                    "tool_call_id": "call-2",
                    "result": "pub fn ok() {}"
                }),
            ],
        );

        let conv = read_conversation(HarnessKind::Antigravity, &path, 10, None).unwrap();
        assert_eq!(
            tool_results(&conv),
            [Some("12 passed"), Some("pub fn ok() {}")]
        );
    }

    fn uncosted(calls: u32, input: u64, output: u64, cache_read: u64, cache_write: u64) -> Tally {
        Tally {
            calls,
            uncosted: calls,
            input,
            output,
            cache_read,
            cache_write,
            cost_micros: 0,
        }
    }

    #[test]
    fn a_claude_reply_split_into_entries_is_one_uncosted_call_and_api_errors_fail_the_turn() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("c1.jsonl");
        let usage = json!({"input_tokens": 2, "output_tokens": 50, "cache_read_input_tokens": 900,
            "cache_creation_input_tokens": 30});
        let part = |uuid: &str, block: Value| {
            json!({"type": "assistant", "uuid": uuid, "timestamp": "2026-12-05T01:00:02Z",
                "message": {"id": "msg_1", "model": "claude-opus-5-5", "role": "assistant",
                    "stop_reason": "end_turn", "usage": usage, "content": [block]}})
        };
        let lines = [
            json!({"type": "user", "uuid": "u1", "timestamp": "2026-12-05T01:00:00Z",
                "message": {"role": "user", "content": "Rename it"}}),
            part("a1", json!({"type": "thinking", "thinking": ""})),
            part(
                "a2",
                json!({"type": "text", "text": "Renamed. Shall I commit?"}),
            ),
        ];
        write_jsonl(&path, &lines);
        let facts = scan(HarnessKind::Claude, &path, None, &human()).unwrap();
        assert_eq!(facts.spend.rows.len(), 1);
        // 2026-12-05T01:00Z.
        assert_eq!(facts.spend.rows[0].hour_start, Some(1_796_432_400));
        assert_eq!(facts.spend.rows[0].provider.as_deref(), Some("anthropic"));
        assert_eq!(facts.spend.rows[0].tally, uncosted(1, 2, 50, 900, 30));
        let question = facts.tail.question.clone().unwrap();
        assert_eq!(
            (question.text.as_str(), question.entry.entry_id.as_str()),
            ("Renamed. Shall I commit?", "a2")
        );
        assert_eq!(facts.tail.turn_end.as_ref().unwrap().entry_id, "a2");

        append(
            &path,
            &format!(
                "{}\n{}\n",
                json!({"type": "user", "uuid": "u2", "timestamp": "2026-12-05T01:01:00Z",
                    "message": {"role": "user", "content": "yes"}}),
                json!({"type": "assistant", "uuid": "a3", "timestamp": "2026-12-05T01:01:01Z",
                    "error": "authentication_failed", "isApiErrorMessage": true,
                    "message": {"id": "synthetic-1", "model": "<synthetic>", "role": "assistant",
                        "stop_reason": "stop_sequence",
                        "usage": {"input_tokens": 0, "output_tokens": 0},
                        "content": [{"type": "text", "text": "Failed to authenticate:\nrun `claude auth login`"}]}}),
            ),
        );
        let facts = scan(HarnessKind::Claude, &path, Some(facts), &human()).unwrap();
        let failure = facts.tail.failure.clone().unwrap();
        assert_eq!(
            failure.message,
            "Failed to authenticate: run `claude auth login`"
        );
        assert_eq!(failure.model.as_deref(), Some("claude-opus-5-5"));
        assert_eq!(failure.entry.entry_id, "a3");
        assert_eq!(facts.tail.question, None);
        // The made-up reply is no model call.
        assert_eq!(facts.spend.rows[0].tally, uncosted(1, 2, 50, 900, 30));
    }

    /// A Codex `token_count` event: the running total and the call it adds,
    /// each as input, cached input and output tokens.
    fn codex_tokens(total: [u64; 3], last: [u64; 3]) -> Value {
        let usage = |[input, cached, output]: [u64; 3]| {
            json!({"input_tokens": input, "cached_input_tokens": cached,
                "output_tokens": output, "total_tokens": input + output})
        };

        json!({"timestamp": "2026-03-02T15:36:00Z", "type": "event_msg", "payload": {
            "type": "token_count", "info": {"total_token_usage": usage(total),
                "last_token_usage": usage(last)}}})
    }

    fn codex_event(kind: &str) -> Value {
        json!({"timestamp": "2026-03-02T15:36:33Z", "type": "event_msg", "payload": {"type": kind}})
    }

    fn codex_reply(text: &str) -> Value {
        json!({"timestamp": "2026-03-02T15:36:30Z", "type": "response_item", "payload": {
            "type": "message", "role": "assistant",
            "content": [{"type": "output_text", "text": text}]}})
    }

    #[test]
    fn codex_token_counts_add_each_distinct_reading_once_under_the_turns_model() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rollout.jsonl");
        // Parallel turns of `codex exec` interleave their running totals,
        // as in a real rollout; a reading also repeats.
        let lines = [
            json!({"timestamp": "2026-03-02T15:35:59Z", "type": "session_meta",
                "payload": {"id": "x1", "cwd": "/work/proj", "model_provider": "openai"}}),
            json!({"timestamp": "2026-03-02T15:35:59Z", "type": "turn_context",
                "payload": {"model": "gpt-5.3-codex"}}),
            json!({"timestamp": "2026-03-02T15:35:59Z", "type": "event_msg",
                "payload": {"type": "token_count", "info": null}}),
            codex_tokens([16132, 3456, 45], [16132, 3456, 45]),
            codex_tokens([16132, 3456, 45], [16132, 3456, 45]),
            codex_tokens([33003, 19200, 89], [16871, 15744, 44]),
            codex_tokens([16132, 3456, 45], [16132, 3456, 45]),
            codex_tokens([33618, 20224, 107], [17486, 16768, 62]),
            codex_tokens([33003, 19200, 89], [16871, 15744, 44]),
            codex_reply("Added the backlog. Start on section 1?"),
            codex_event("task_complete"),
        ];
        let offsets = write_jsonl(&path, &lines);
        let facts = scan(HarnessKind::Codex, &path, None, &human()).unwrap();
        assert_eq!(facts.spend.rows.len(), 1);
        let row = &facts.spend.rows[0];
        assert_eq!(
            (row.provider.as_deref(), row.model.as_deref()),
            (Some("openai"), Some("gpt-5.3-codex"))
        );
        assert_eq!(row.tally, uncosted(3, 14521, 151, 35968, 0));
        assert_eq!(
            facts.tail.question.as_ref().map(|q| q.text.as_str()),
            Some("Added the backlog. Start on section 1?")
        );
        // Codex entries have no ids; the line's offset stands in.
        assert_eq!(
            facts.tail.turn_end.as_ref().map(|r| r.entry_id.clone()),
            Some(format!("off-{}", offsets[10]))
        );

        append(&path, &format!("{}\n", codex_event("turn_aborted")));
        let facts = scan(HarnessKind::Codex, &path, Some(facts), &human()).unwrap();
        assert_eq!(facts.tail.question, None);
    }

    #[test]
    fn a_forked_codex_rollout_does_not_spend_its_parents_replayed_counts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rollout.jsonl");
        let lines = [
            json!({"timestamp": "2026-06-24T03:58:47Z", "type": "session_meta", "payload": {
                "id": "x2", "cwd": "/work/proj", "model_provider": "openai",
                "forked_from_id": "x1"}}),
            codex_tokens([75_052_880, 72_253_824, 223_991], [0, 0, 0]),
            codex_tokens([75_060_000, 72_260_000, 224_000], [7120, 6176, 9]),
            codex_event("task_started"),
            codex_tokens([75_094_437, 72_285_472, 224_492], [34437, 25472, 492]),
        ];
        write_jsonl(&path, &lines);
        let facts = scan(HarnessKind::Codex, &path, None, &human()).unwrap();
        assert_eq!(facts.spend.rows.len(), 1);
        assert_eq!(facts.spend.rows[0].tally, uncosted(1, 8965, 492, 25472, 0));
    }

    #[test]
    fn an_antigravity_error_step_fails_the_turn_until_a_later_reply() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir
            .path()
            .join("brain/a4/.system_generated/logs/transcript.jsonl");
        let planner = |step: u64| {
            json!({"type": "PLANNER_RESPONSE", "step_index": step, "created_at": "2026-11-30T20:27:08Z",
                "model": "gemini-4-neon-high", "input_tokens": 100, "cache_read_tokens": 40,
                "output_tokens": 7, "content": "Done."})
        };
        let lines = [
            json!({"type": "USER_INPUT", "step_index": 0, "content": "Check"}),
            planner(1),
            // A compaction is a model call of its own.
            json!({"type": "CHECKPOINT", "step_index": 2, "created_at": "2026-11-30T20:30:00Z",
                "input_tokens": 1000, "cache_read_tokens": 5000, "output_tokens": 300,
                "content": "# Resuming from a compaction"}),
            json!({"type": "ERROR_MESSAGE", "step_index": 2, "created_at": "2026-11-30T20:46:13Z",
                "error": "API error (attempt 1): UNAVAILABLE (code 503): No capacity available\nfor model"}),
        ];
        let offsets = write_jsonl(&path, &lines);
        let facts = scan(HarnessKind::Antigravity, &path, None, &human()).unwrap();
        let failure = facts.tail.failure.clone().unwrap();
        assert_eq!(failure.status, Some(503));
        assert_eq!(
            failure.message,
            "API error (attempt 1): UNAVAILABLE (code 503): No capacity available for model"
        );
        assert_eq!(failure.model.as_deref(), Some("gemini-4-neon-high"));
        assert_eq!(failure.entry.entry_id, format!("2:{}", offsets[3]));

        // The next attempt fails too: one failure, with the newest error,
        // still keyed by the first so it does not alert again.
        append(
            &path,
            &format!(
                "{}\n",
                json!({"type": "ERROR_MESSAGE", "step_index": 2, "created_at": "2026-11-30T20:46:40Z",
                    "error": "API error (attempt 2): RESOURCE_EXHAUSTED (code 429): Quota exceeded"})
            ),
        );
        let facts = scan(HarnessKind::Antigravity, &path, Some(facts), &human()).unwrap();
        let again = facts.tail.failure.clone().unwrap();
        assert_eq!(again.status, Some(429));
        assert_eq!(again.entry, failure.entry);

        append(&path, &format!("{}\n", planner(3)));
        let facts = scan(HarnessKind::Antigravity, &path, Some(facts), &human()).unwrap();
        assert_eq!(facts.tail.failure, None);
        assert_eq!(facts.spend.rows.len(), 1);
        assert_eq!(facts.spend.rows[0].tally, uncosted(3, 1200, 314, 5080, 0));
    }

    #[test]
    fn gemini_spend_counts_each_model_message_once_at_its_last_value() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir
            .path()
            .join("widgets/chats/session-2026-12-05T02-03-g2.jsonl");
        let model = |id: &str, input: u64| {
            json!({"id": id, "timestamp": "2026-12-05T02:03:02Z", "type": "gemini",
                "model": "gemini-2.5-flash", "content": "Reading it.",
                "tokens": {"input": input, "output": 110, "cached": 6439, "thoughts": 763,
                    "tool": 0, "total": input + 873}})
        };
        let user = |id: &str| {
            json!({"id": id, "timestamp": "2026-12-05T02:03:01Z", "type": "user",
                "content": [{"text": "Look"}]})
        };
        write_jsonl(
            &path,
            &[
                json!({"sessionId": "g2", "projectHash": "h1",
                    "startTime": "2026-12-05T02:03:00Z", "kind": "main"}),
                user("u1"),
                model("m1", 10000),
                // The CLI rewrites a message as it streams; the last write
                // stands.
                model("m1", 15539),
                user("u2"),
                model("m2", 20000),
                // A rewind drops the turn from the conversation, but its
                // call was billed.
                json!({"$rewindTo": "u2"}),
            ],
        );
        let facts = scan(HarnessKind::Gemini, &path, None, &human()).unwrap();
        assert_eq!(facts.spend.rows.len(), 1);
        let row = &facts.spend.rows[0];
        assert_eq!(
            (row.provider.as_deref(), row.model.as_deref()),
            (Some("google-gemini-cli"), Some("gemini-2.5-flash"))
        );
        assert_eq!(row.tally, uncosted(2, 9100 + 13561, 2 * 873, 2 * 6439, 0));
    }

    #[test]
    fn claude_cost_states_cost_the_replies_they_cover() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("c2.jsonl");
        let reply = |uuid: &str, id: &str, at: &str| {
            json!({"type": "assistant", "uuid": uuid, "timestamp": at,
                "message": {"id": id, "model": "claude-opus-5-5", "role": "assistant",
                    "stop_reason": "end_turn",
                    "usage": {"input_tokens": 2, "output_tokens": 10,
                        "cache_read_input_tokens": 100, "cache_creation_input_tokens": 0},
                    "content": [{"type": "text", "text": "Done."}]}})
        };
        let cost_state = |opus: f64, haiku: f64, unpriced_tokens: u64| {
            json!({"type": "cost-state", "sessionId": "c2", "totalCostUSD": opus + haiku,
                "hasUnknownModelCost": unpriced_tokens > 0, "modelUsage": {
                    "claude-opus-5-5": {"inputTokens": 4, "outputTokens": 20, "costUSD": opus},
                    "claude-haiku": {"inputTokens": 50, "outputTokens": 5, "costUSD": haiku},
                    "mystery-model": {"inputTokens": unpriced_tokens, "costUSD": 0}}})
        };
        let unpriced = json!({"type": "assistant", "uuid": "a9", "timestamp": "2026-12-05T01:30:00Z",
            "message": {"id": "msg_9", "model": "mystery-model", "role": "assistant",
                "stop_reason": "end_turn", "usage": {"input_tokens": 7, "output_tokens": 1},
                "content": [{"type": "text", "text": "Hm."}]}});
        write_jsonl(
            &path,
            &[
                reply("a1", "msg_1", "2026-12-05T01:00:02Z"),
                unpriced,
                reply("a2", "msg_2", "2026-12-05T02:10:00Z"),
                cost_state(0.79, 0.01, 7),
            ],
        );
        let facts = scan(HarnessKind::Claude, &path, None, &human()).unwrap();
        let tally = |model: &str, hour: i64| {
            facts
                .spend
                .rows
                .iter()
                .find(|row| row.model.as_deref() == Some(model) && row.hour_start == Some(hour))
                .map(|row| row.tally)
        };
        // 2026-12-05T01:00Z and 02:00Z; the cost-state is charged to the
        // hour of the entry before it.
        let (one, two) = (1_796_432_400, 1_796_436_000);
        assert_eq!(
            tally("claude-opus-5-5", one),
            Some(Tally {
                uncosted: 0,
                ..uncosted(1, 2, 10, 100, 0)
            })
        );
        assert_eq!(
            tally("claude-opus-5-5", two),
            Some(Tally {
                uncosted: 0,
                cost_micros: 790_000,
                ..uncosted(1, 2, 10, 100, 0)
            })
        );
        // A side call Claude Code made without writing a reply.
        assert_eq!(
            tally("claude-haiku", two),
            Some(Tally {
                cost_micros: 10_000,
                ..Tally::default()
            })
        );
        // Tokens with no price stay uncosted.
        assert_eq!(tally("mystery-model", one), Some(uncosted(1, 7, 1, 0, 0)));

        // A later cost-state adds what the running cost grew by.
        append(
            &path,
            &format!(
                "{}\n{}\n",
                reply("a3", "msg_3", "2026-12-05T02:20:00Z"),
                cost_state(1.0, 0.01, 7)
            ),
        );
        let facts = scan(HarnessKind::Claude, &path, Some(facts), &human()).unwrap();
        let row = facts
            .spend
            .rows
            .iter()
            .find(|row| {
                row.model.as_deref() == Some("claude-opus-5-5") && row.hour_start == Some(two)
            })
            .unwrap();
        assert_eq!(
            row.tally,
            Tally {
                uncosted: 0,
                cost_micros: 1_000_000,
                ..uncosted(2, 4, 20, 200, 0)
            }
        );
    }

    #[test]
    fn a_claude_api_error_keeps_its_http_status() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("c3.jsonl");
        write_jsonl(
            &path,
            &[
                json!({"type": "assistant", "uuid": "a1", "timestamp": "2026-12-05T01:01:01Z",
                "error": "overloaded", "isApiErrorMessage": true,
                "message": {"id": "s1", "model": "<synthetic>", "role": "assistant",
                    "stop_reason": "stop_sequence", "content": [{"type": "text",
                    "text": "API Error: 529 {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}"}]}}),
            ],
        );
        let failure = scan(HarnessKind::Claude, &path, None, &human())
            .unwrap()
            .tail
            .failure
            .unwrap();
        assert_eq!(
            (failure.status, failure.message.as_str()),
            (Some(529), "Overloaded")
        );
    }

    fn reload(facts: Facts) -> Facts {
        serde_json::from_str(&serde_json::to_string(&facts).unwrap()).unwrap()
    }

    #[test]
    fn claude_and_codex_scans_split_anywhere_equal_one_full_scan() {
        struct Rng(u64);
        impl Rng {
            fn next(&mut self, bound: usize) -> usize {
                self.0 ^= self.0 << 13;
                self.0 ^= self.0 >> 7;
                self.0 ^= self.0 << 17;
                (self.0 % bound as u64) as usize
            }
        }
        let mut rng = Rng(0x0dd5_eed5_1234_5678);
        let claude_line = |rng: &mut Rng, n: usize| -> Value {
            let at = format!("2026-12-05T0{}:00:{:02}Z", rng.next(3), n % 60);
            let reply = format!("msg_{}", n / 3);
            let usage = json!({"input_tokens": 2, "output_tokens": 10 + rng.next(3),
                "cache_read_input_tokens": 100, "cache_creation_input_tokens": rng.next(2)});

            match rng.next(4) {
                0 => json!({"type": "user", "uuid": format!("u{n}"), "timestamp": at,
                    "message": {"role": "user", "content": "go on"}}),
                1 => json!({"type": "cost-state", "modelUsage": {"claude-opus-5-5":
                    {"inputTokens": n, "costUSD": n as f64 / 100.0}}}),
                _ => json!({"type": "assistant", "uuid": format!("a{n}"), "timestamp": at,
                    "message": {"id": reply, "model": "claude-opus-5-5", "role": "assistant",
                        "stop_reason": "end_turn", "usage": usage,
                        "content": [{"type": "text", "text": "Done?"}]}}),
            }
        };
        let codex_line = |rng: &mut Rng, _: usize| -> Value {
            match rng.next(5) {
                0 => codex_event(["task_started", "task_complete", "turn_aborted"][rng.next(3)]),
                1 => codex_reply("Next?"),
                _ => {
                    let input = 1000 * (1 + rng.next(6) as u64);
                    codex_tokens([input, input / 2, 10], [input / 4, input / 8, 5])
                }
            }
        };
        let header = |harness: HarnessKind| match harness {
            HarnessKind::Codex => json!({"timestamp": "2026-03-02T15:35:59Z",
                "type": "session_meta", "payload": {"id": "x1", "model_provider": "openai",
                    "forked_from_id": "x0"}}),
            _ => json!({"type": "custom-title", "customTitle": "t"}),
        };

        for harness in [HarnessKind::Claude, HarnessKind::Codex] {
            for _ in 0..30 {
                let mut content = format!("{}\n", header(harness));

                for n in 0..rng.next(50) {
                    let line = match harness {
                        HarnessKind::Codex => codex_line(&mut rng, n),
                        _ => claude_line(&mut rng, n),
                    };
                    content.push_str(&format!("{line}\n"));
                }

                let bytes = content.as_bytes();
                let dir = tempfile::tempdir().unwrap();
                let path = dir.path().join("t.jsonl");
                let mut file = File::create(&path).unwrap();
                let mut written = 0;
                let mut facts = None;

                while written < bytes.len() {
                    let chunk = 1 + rng.next(400).min(bytes.len() - written - 1);
                    std::io::Write::write_all(&mut file, &bytes[written..written + chunk]).unwrap();
                    written += chunk;
                    facts = Some(scan(harness, &path, facts.map(reload), &human()).unwrap());
                }

                let full = scan(harness, &path, None, &human()).unwrap();
                assert_eq!(facts.unwrap(), full, "{harness:?}");
            }
        }
    }

    #[test]
    fn agy_tool_arguments_are_decoded_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir
            .path()
            .join("brain/a3/.system_generated/logs/transcript.jsonl");
        write_jsonl(
            &path,
            &[
                json!({ "type": "USER_INPUT", "step_index": 0, "content": "Check" }),
                json!({
                    "type": "PLANNER_RESPONSE",
                    "step_index": 1,
                    "tool_calls": [
                        { "name": "manage_task", "args": { "Action": "\"list\"" } },
                        { "name": "run_command", "args": {
                            "CommandLine": "\"git status\"",
                            "WaitMsBeforeAsync": "5000",
                            "toolSummary": "\"Check status\""
                        } }
                    ]
                }),
            ],
        );

        let conv = read_conversation(HarnessKind::Antigravity, &path, 10, None).unwrap();
        let tools: Vec<(&str, Option<&str>)> = conv
            .turns
            .iter()
            .filter_map(|turn| match turn {
                Turn::Assistant { steps, .. } => Some(steps),
                Turn::User { .. } => None,
            })
            .flatten()
            .filter_map(|step| match step {
                Step::Tool(tool) => Some((tool.detail.as_str(), tool.intent.as_deref())),
                Step::Text { .. } => None,
            })
            .collect();
        assert_eq!(
            tools,
            [
                (r#"{"Action":"list"}"#, None),
                ("git status", Some("Check status"))
            ]
        );
    }

    #[test]
    fn codex_conversation_marks_nonzero_exit_codes_as_failed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("2026/12/05/rollout-fail.jsonl");
        let item = |payload: Value| {
            json!({
                "timestamp": "2026-12-05T02:02:01Z",
                "type": "response_item",
                "payload": payload
            })
        };
        write_jsonl(
            &path,
            &[
                item(json!({
                    "type": "message",
                    "role": "user",
                    "content": [{ "type": "input_text", "text": "Run checks" }]
                })),
                item(json!({
                    "type": "function_call",
                    "call_id": "c-ok",
                    "name": "exec_command",
                    "arguments": "{\"cmd\":\"true\"}"
                })),
                item(json!({
                    "type": "function_call_output",
                    "call_id": "c-ok",
                    "output": "Process exited with code 0\nOutput:\nok"
                })),
                item(json!({
                    "type": "function_call",
                    "call_id": "c-fail-text",
                    "name": "exec_command",
                    "arguments": "{\"cmd\":\"false\"}"
                })),
                item(json!({
                    "type": "function_call_output",
                    "call_id": "c-fail-text",
                    "output": "Process exited with code 2\nOutput:\nboom"
                })),
                item(json!({
                    "type": "function_call",
                    "call_id": "c-fail-json",
                    "name": "exec_command",
                    "arguments": "{\"cmd\":\"cargo check\"}"
                })),
                item(json!({
                    "type": "function_call_output",
                    "call_id": "c-fail-json",
                    "output": "{\"output\":\"err\",\"metadata\":{\"exit_code\": 1}}"
                })),
                item(json!({
                    "type": "function_call",
                    "call_id": "c-ok-json",
                    "name": "exec_command",
                    "arguments": "{\"cmd\":\"echo hi\"}"
                })),
                item(json!({
                    "type": "function_call_output",
                    "call_id": "c-ok-json",
                    "output": "{\"output\":\"hi\",\"metadata\":{\"exit_code\": 0}}"
                })),
            ],
        );

        let conv = read_conversation(HarnessKind::Codex, &path, 10, None).unwrap();
        let failed_flags: Vec<bool> = conv
            .turns
            .iter()
            .filter_map(|t| match t {
                Turn::Assistant { steps, .. } => Some(steps),
                Turn::User { .. } => None,
            })
            .flatten()
            .filter_map(|s| match s {
                Step::Tool(tool) => Some(tool.failed),
                Step::Text { .. } => None,
            })
            .collect();
        assert_eq!(failed_flags, [false, true, true, false]);
    }

    #[test]
    fn read_jsonl_entry_validates_id_and_falls_back_after_file_rewrite() {
        let dir = tempfile::tempdir().unwrap();

        // 1. Claude: stale offset points to wrong uuid after rewrite, fallback finds uuid;
        //    removing the uuid returns Unavailable instead of returning the wrong line.
        let claude_path = dir.path().join("-work-proj/c-rewrite.jsonl");
        let claude_entry = |uuid: &str, text: &str| {
            json!({
                "type": "user",
                "sessionId": "c-rewrite",
                "uuid": uuid,
                "cwd": "/work/proj",
                "timestamp": "2026-12-05T01:00:00Z",
                "message": { "role": "user", "content": text }
            })
        };
        let orig_offsets = write_jsonl(
            &claude_path,
            &[
                claude_entry("u1", "first"),
                claude_entry("u2", "https://github.com/acme/widgets/pull/77"),
            ],
        );
        let sighting = Sighting {
            entry_id: "u2".into(),
            offset: orig_offsets[1],
            at: Some("2026-12-05T01:00:00Z".into()),
            needle: "https://github.com/acme/widgets/pull/77".into(),
        };
        // Rewrite with an extra prefix entry so orig_offsets[1] no longer points to u2.
        write_jsonl(
            &claude_path,
            &[
                claude_entry("u0", "prepended padding entry to shift byte offsets"),
                claude_entry("u1", "first"),
                claude_entry("u2", "https://github.com/acme/widgets/pull/77"),
            ],
        );
        let recovered = read_entry(HarnessKind::Claude, &claude_path, &sighting).unwrap();
        assert_eq!(recovered.text, "https://github.com/acme/widgets/pull/77");

        // Remove u2 completely; must report Unavailable rather than returning u1.
        write_jsonl(
            &claude_path,
            &[claude_entry("u0", "only"), claude_entry("u1", "other")],
        );
        assert!(matches!(
            read_entry(HarnessKind::Claude, &claude_path, &sighting),
            Err(EvidenceError::Unavailable)
        ));

        // 2. Antigravity: shifted offset recovers by step_index.
        let agy_path = dir
            .path()
            .join("brain/a-rewrite/.system_generated/logs/transcript.jsonl");
        let agy_offsets = write_jsonl(
            &agy_path,
            &[
                json!({"type": "USER_INPUT", "step_index": 0, "created_at": "2026-12-05T01:00:00Z", "content": "one"}),
                json!({"type": "USER_INPUT", "step_index": 1, "created_at": "2026-12-05T01:00:05Z", "content": "target step"}),
            ],
        );
        let agy_sighting = Sighting {
            entry_id: format!("1:{}", agy_offsets[1]),
            offset: agy_offsets[1],
            at: Some("2026-12-05T01:00:05Z".into()),
            needle: "target step".into(),
        };
        write_jsonl(
            &agy_path,
            &[
                json!({"type": "USER_INPUT", "step_index": 0, "created_at": "2026-12-05T01:00:00Z", "content": "one with extra text shifting offsets"}),
                json!({"type": "USER_INPUT", "step_index": 1, "created_at": "2026-12-05T01:00:05Z", "content": "target step"}),
            ],
        );
        let agy_recovered = read_entry(HarnessKind::Antigravity, &agy_path, &agy_sighting).unwrap();
        assert_eq!(agy_recovered.text, "target step");
    }

    #[test]
    fn large_non_omp_transcript_paginates_across_tail_chunk_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("2026/12/05/rollout-large.jsonl");
        let mut lines = Vec::new();
        // Put >1 MiB of irrelevant reasoning/metadata lines and early turns before the tail chunk.
        let pad = "x".repeat(4096);
        for i in 0..8 {
            lines.push(json!({
                "timestamp": format!("2026-12-05T02:00:{i:02}Z"),
                "type": "response_item",
                "payload": {
                    "type": "message",
                    "role": "user",
                    "content": [{ "type": "input_text", "text": format!("prompt-{i}") }]
                }
            }));
            lines.push(json!({
                "timestamp": format!("2026-12-05T02:00:{i:02}Z"),
                "type": "response_item",
                "payload": {
                    "type": "reasoning",
                    "encrypted_content": pad
                }
            }));
            lines.push(json!({
                "timestamp": format!("2026-12-05T02:00:{i:02}Z"),
                "type": "response_item",
                "payload": {
                    "type": "message",
                    "role": "assistant",
                    "content": [{ "type": "output_text", "text": format!("reply-{i}") }]
                }
            }));
            // Add bulk non-conversation lines between turn pairs so the file exceeds CONV_TAIL_CHUNK.
            for _ in 0..45 {
                lines.push(json!({
                    "timestamp": "2026-12-05T02:00:00Z",
                    "type": "event_msg",
                    "payload": { "type": "token_count", "blob": pad }
                }));
            }
        }
        write_jsonl(&path, &lines);
        assert!(fs::metadata(&path).unwrap().len() > CONV_TAIL_CHUNK);

        // Page backwards 3 turns at a time across the 1 MiB tail chunk boundary.
        let mut collected = Vec::new();
        let mut before: Option<String> = None;
        loop {
            let page = read_conversation(HarnessKind::Codex, &path, 3, before.as_deref()).unwrap();
            assert!(!page.turns.is_empty());
            collected.splice(0..0, page.turns);
            before = page.earlier;
            if before.is_none() {
                break;
            }
        }
        assert_eq!(collected.len(), 16);
        let prompts: Vec<&str> = collected
            .iter()
            .filter_map(|t| match t {
                Turn::User { text, .. } => Some(text.as_str()),
                Turn::Assistant { .. } => None,
            })
            .collect();
        assert_eq!(
            prompts,
            [
                "prompt-0", "prompt-1", "prompt-2", "prompt-3", "prompt-4", "prompt-5", "prompt-6",
                "prompt-7"
            ]
        );
        // Offset-based turn IDs also resolve directly via read_entry_by_id.
        let last_user_id = match &collected[14] {
            Turn::User { id, .. } => id.as_str(),
            _ => panic!("expected user turn"),
        };
        let entry = read_entry_by_id(HarnessKind::Codex, &path, last_user_id).unwrap();
        assert_eq!(entry.text, "prompt-7");
    }
}

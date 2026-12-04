//! Multi-harness session discovery, liveness, transcript scanning,
//! conversation reading, and sighting evidence.
//!
//! `omp` and `pi` use Switchboard's native v3 JSONL reader in `transcript.rs`
//! and `conversation.rs`. Claude Code, Antigravity CLI, Gemini CLI, and Codex
//! map their on-disk transcripts onto the same [`Facts`], [`Conversation`],
//! and [`EntryText`] types without ever writing to their directories.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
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
    Context, EntryText, EvidenceError, Facts, Header, Last, Place, Sighting, cap_entry_text, clip,
    full_cursor, scan_jsonl,
};

const HEAD_LIMIT: u64 = 2 << 20;
const HEAD_LINES: usize = 64;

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
                    let is_session = path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with("session-") && n.ends_with(".json"));
                    if is_session {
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
    // Path shape: `<base>/tmp/<bucket>/chats/session-*.json`.
    let bucket = path
        .parent()
        .and_then(Path::parent)
        .and_then(Path::file_name)
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    let raw = fs::read_to_string(path)?;
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return Ok(None);
    };
    let Some(raw_id) = val.get("sessionId").and_then(Value::as_str) else {
        return Ok(None);
    };
    let created = val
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
    let mut paths = HashSet::new();
    for line in output.stdout.lines() {
        if let Some(rest) = line.strip_prefix('n') {
            paths.insert(PathBuf::from(rest));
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
            match content {
                Value::String(text) => facts.ingest_user_text(text, &place, ctx),
                Value::Array(blocks) => {
                    let mut user_texts = Vec::new();
                    for block in blocks {
                        match block.get("type").and_then(Value::as_str) {
                            Some("text") => {
                                if let Some(t) = block.get("text").and_then(Value::as_str) {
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
            if let Some(blocks) = msg.get("content").and_then(Value::as_array) {
                for block in blocks {
                    match block.get("type").and_then(Value::as_str) {
                        Some("text") => {
                            if let Some(text) = block.get("text").and_then(Value::as_str) {
                                facts.ingest_assistant_text(text, &place);
                            }
                        }
                        Some("tool_use") => {
                            let id = block.get("id").and_then(Value::as_str).unwrap_or_default();
                            let name = block
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or_default();
                            if stop_reason == "toolUse" {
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
            facts.tail.last = Last::Assistant { stop_reason };
            facts.tail.exit = None;
        }
        _ => {}
    }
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
                facts.ingest_user_text(content, &place, ctx);
            }
        }
        "PLANNER_RESPONSE" => {
            if let Some(content) = val.get("content").and_then(Value::as_str) {
                facts.ingest_assistant_text(content, &place);
            }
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
                let empty = json!({});
                let args = call.get("args").unwrap_or(&empty);
                facts.take_tool_call(&id, name, args, &place, ctx);
            }
            let stop_reason = if calls.is_empty() { "stop" } else { "toolUse" }.to_owned();
            facts.tail.last = Last::Assistant { stop_reason };
            facts.tail.exit = None;
        }
        "TOOL_RESPONSE" | "GENERIC" => {
            let call_id = val
                .get("id")
                .or_else(|| val.get("tool_call_id"))
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or_else(|| facts.tail.pending_tools.keys().next().cloned())
                .unwrap_or_default();
            let is_error = val
                .get("error")
                .is_some_and(|e| !e.is_null() && e != &Value::Bool(false));
            let texts = collect_value_texts(
                val.get("content")
                    .or_else(|| val.get("output"))
                    .or_else(|| val.get("result")),
            );
            let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
            facts.ingest_tool_result(&call_id, &refs, is_error, &place);
        }
        _ => {}
    }
}

fn scan_gemini(path: &Path, previous: Option<Facts>, ctx: &Context<'_>) -> io::Result<Facts> {
    let cursor = full_cursor(path)?;
    if let Some(previous) = previous
        && previous.cursor == cursor
    {
        return Ok(previous);
    }
    let raw = fs::read_to_string(path)?;
    let mut facts = Facts::default();
    facts.cursor = cursor;
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        facts.skipped_lines = 1;
        return Ok(facts);
    };
    let Some(messages) = val.get("messages").and_then(Value::as_array) else {
        return Ok(facts);
    };
    for (idx, msg) in messages.iter().enumerate() {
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
                let texts = collect_value_texts(msg.get("content"));
                if !texts.is_empty() {
                    facts.ingest_assistant_text(&texts.join("\n"), &place);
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
                facts.tail.last = Last::Assistant { stop_reason };
                facts.tail.exit = None;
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
                        let texts = collect_codex_message_texts(payload.get("content"));
                        if !texts.is_empty() {
                            facts.ingest_assistant_text(&texts.join("\n"), &place);
                        }
                        facts.tail.last = Last::Assistant {
                            stop_reason: "stop".to_owned(),
                        };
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
                    facts.tail.last = Last::Assistant {
                        stop_reason: "toolUse".to_owned(),
                    };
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
                    facts.tail.last = Last::Assistant {
                        stop_reason: "toolUse".to_owned(),
                    };
                }
                Some("function_call_output" | "custom_tool_call_output") => {
                    let call_id = payload
                        .get("call_id")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let texts = collect_value_texts(payload.get("output"));
                    let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
                    facts.ingest_tool_result(call_id, &refs, false, &place);
                }
                _ => {}
            }
        }
        "event_msg" => {
            let Some(ev) = val
                .get("payload")
                .and_then(|p| p.get("type"))
                .and_then(Value::as_str)
            else {
                return;
            };
            match ev {
                "task_complete" => {
                    facts.tail.pending_tools.clear();
                    facts.tail.last = Last::Assistant {
                        stop_reason: "stop".to_owned(),
                    };
                }
                "turn_aborted" => {
                    facts.tail.pending_tools.clear();
                    facts.tail.last = Last::Assistant {
                        stop_reason: "aborted".to_owned(),
                    };
                }
                _ => {}
            }
        }
        _ => {}
    }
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

fn read_claude_conversation(
    path: &Path,
    limit: usize,
    before: Option<&str>,
) -> io::Result<Conversation> {
    let reader = BufReader::new(File::open(path)?);
    let mut turns = Vec::new();
    let mut run: Option<PendingAssistant> = None;
    for (idx, line) in reader.lines().enumerate() {
        let line = line?;
        let Ok(val) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let id = val
            .get("uuid")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("line-{idx}"));
        let at = val
            .get("timestamp")
            .and_then(Value::as_str)
            .map(str::to_owned);
        match val.get("type").and_then(Value::as_str) {
            Some("user") => {
                let Some(content) = val.get("message").and_then(|m| m.get("content")) else {
                    continue;
                };
                match content {
                    Value::String(s) => push_user_turn(&mut turns, &mut run, id, at, s),
                    Value::Array(blocks) => {
                        let mut texts = Vec::new();
                        for block in blocks {
                            match block.get("type").and_then(Value::as_str) {
                                Some("text") => {
                                    if let Some(t) = block.get("text").and_then(Value::as_str) {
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
                                    let out = collect_value_texts(block.get("content")).join("\n");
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
                let Some(msg) = val.get("message") else {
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
    Ok(paginate_turns(turns, limit, before))
}

fn read_agy_conversation(
    path: &Path,
    limit: usize,
    before: Option<&str>,
) -> io::Result<Conversation> {
    let reader = BufReader::new(File::open(path)?);
    let mut turns = Vec::new();
    let mut run: Option<PendingAssistant> = None;
    for (idx, line) in reader.lines().enumerate() {
        let line = line?;
        let Ok(val) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let step = val
            .get("step_index")
            .and_then(Value::as_u64)
            .unwrap_or(idx as u64);
        let id = format!("step-{step}-{idx}");
        let at = val
            .get("created_at")
            .and_then(Value::as_str)
            .map(str::to_owned);
        match val.get("type").and_then(Value::as_str) {
            Some("USER_INPUT") => {
                if let Some(text) = val.get("content").and_then(Value::as_str) {
                    push_user_turn(&mut turns, &mut run, id, at, text);
                }
            }
            Some("PLANNER_RESPONSE") => {
                let cur = run.get_or_insert_with(|| PendingAssistant::new(id.clone(), at));
                if let Some(text) = val.get("content").and_then(Value::as_str) {
                    cur.push_text(text);
                }
                if let Some(calls) = val.get("tool_calls").and_then(Value::as_array) {
                    for (cidx, call) in calls.iter().enumerate() {
                        let cid = call
                            .get("id")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                            .unwrap_or_else(|| format!("{id}:{cidx}"));
                        let name = call.get("name").and_then(Value::as_str).unwrap_or_default();
                        cur.push_tool(&cid, name, call.get("args"), None);
                    }
                }
            }
            Some("TOOL_RESPONSE" | "GENERIC") => {
                let cid = val
                    .get("id")
                    .or_else(|| val.get("tool_call_id"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let is_err = val
                    .get("error")
                    .is_some_and(|e| !e.is_null() && e != &Value::Bool(false));
                let out = collect_value_texts(
                    val.get("content")
                        .or_else(|| val.get("output"))
                        .or_else(|| val.get("result")),
                )
                .join("\n");
                if let Some(cur) = run.as_mut() {
                    cur.attach_result(cid, &out, is_err);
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

fn read_gemini_conversation(
    path: &Path,
    limit: usize,
    before: Option<&str>,
) -> io::Result<Conversation> {
    let raw = fs::read_to_string(path)?;
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return Ok(Conversation {
            turns: Vec::new(),
            earlier: None,
        });
    };
    let mut turns = Vec::new();
    let mut run: Option<PendingAssistant> = None;
    if let Some(messages) = val.get("messages").and_then(Value::as_array) {
        for (idx, msg) in messages.iter().enumerate() {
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
    }
    if let Some(prev) = run
        && !prev.steps.is_empty()
    {
        turns.push(prev.finish());
    }
    Ok(paginate_turns(turns, limit, before))
}

fn read_codex_conversation(
    path: &Path,
    limit: usize,
    before: Option<&str>,
) -> io::Result<Conversation> {
    let reader = BufReader::new(File::open(path)?);
    let mut turns = Vec::new();
    let mut run: Option<PendingAssistant> = None;
    for (idx, line) in reader.lines().enumerate() {
        let line = line?;
        let Ok(val) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let id = format!("line-{idx}");
        let at = val
            .get("timestamp")
            .and_then(Value::as_str)
            .map(str::to_owned);
        match val.get("type").and_then(Value::as_str) {
            Some("response_item") => {
                let Some(payload) = val.get("payload") else {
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
                        let out = collect_value_texts(payload.get("output")).join("\n");
                        if let Some(cur) = run.as_mut() {
                            cur.attach_result(cid, &out, false);
                        }
                    }
                    _ => {}
                }
            }
            Some("event_msg") => {
                if val
                    .get("payload")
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
    Ok(paginate_turns(turns, limit, before))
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
            let reader = BufReader::new(file);
            for (idx, line) in reader.lines().enumerate() {
                let line = line.map_err(EvidenceError::Io)?;
                let Ok(val) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                let matches = match harness {
                    HarnessKind::Claude => {
                        val.get("uuid").and_then(Value::as_str) == Some(entry_id)
                            || format!("line-{idx}") == entry_id
                    }
                    HarnessKind::Antigravity => {
                        let step = val
                            .get("step_index")
                            .and_then(Value::as_u64)
                            .unwrap_or(idx as u64);
                        format!("step-{step}-{idx}") == entry_id
                    }
                    HarnessKind::Codex => format!("line-{idx}") == entry_id,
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
    let raw = match fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Err(EvidenceError::Unavailable);
        }
        Err(err) => return Err(EvidenceError::Io(err)),
    };
    let val: Value = serde_json::from_str(&raw).map_err(|_| EvidenceError::Unavailable)?;
    let messages = val
        .get("messages")
        .and_then(Value::as_array)
        .ok_or(EvidenceError::Unavailable)?;
    let found = messages
        .get(sighting.offset as usize)
        .filter(|m| {
            m.get("id")
                .and_then(Value::as_str)
                .is_none_or(|id| id == sighting.entry_id)
        })
        .or_else(|| {
            messages
                .iter()
                .find(|m| m.get("id").and_then(Value::as_str) == Some(sighting.entry_id.as_str()))
        })
        .ok_or(EvidenceError::Unavailable)?;
    Ok(render_generic_value(HarnessKind::Gemini, found))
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
    let mut reader = BufReader::with_capacity(1 << 16, &file);
    reader
        .seek(SeekFrom::Start(sighting.offset))
        .map_err(EvidenceError::Io)?;
    let mut line = String::new();
    let read = reader.read_line(&mut line).map_err(EvidenceError::Io)?;
    if read > 0
        && let Ok(val) = serde_json::from_str::<Value>(&line)
    {
        return Ok(render_generic_value(harness, &val));
    }
    Err(EvidenceError::Unavailable)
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
            let mut parts = collect_value_texts(
                val.get("content")
                    .or_else(|| val.get("output"))
                    .or_else(|| val.get("result")),
            );
            if let Some(calls) = val.get("tool_calls").and_then(Value::as_array) {
                for call in calls {
                    parts.push(call.to_string());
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
                .map(Value::to_string)
                .unwrap_or_else(|| val.to_string());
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object::{EdgeKind, ObjectKey};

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
}

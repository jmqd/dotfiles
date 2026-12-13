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
const FAILURE_CHARS: usize = 200;
const QUESTION_CHARS: usize = 300;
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
pub struct Stamped {
    pub text: String,
    pub at: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Last {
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
    pub last: Last,
    /// Kind of the `session_exit` record, when nothing followed it.
    pub exit: Option<String>,
    /// The entry that ended the latest reply, while `last` is
    /// [`Last::Assistant`]. Side records appended after a turn do not move
    /// it, so it keys "finished a turn" where the file's mtime cannot.
    pub reply: Option<EntryRef>,
    /// The latest turn ended in an error; a later user message, tool result
    /// or reply clears it.
    pub failure: Option<TurnFailure>,
    /// The final reply asks the user something.
    pub question: Option<TurnQuestion>,
}

/// The transcript entry a signal was read from. `entry_id` is the entry's
/// own id where the harness writes one (omp, pi, Claude Code, Gemini CLI);
/// Codex entries have none and Antigravity steps repeat, so theirs is built
/// from the line's byte offset, which stays put while the file only grows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryRef {
    pub entry_id: String,
    pub at: Option<String>,
}

/// A model call that failed with nothing after it to recover.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnFailure {
    pub provider: Option<String>,
    pub model: Option<String>,
    /// HTTP status, when the transcript records one.
    pub status: Option<u16>,
    /// The error on one line, clipped to 200 characters.
    pub message: String,
    pub entry: EntryRef,
}

/// The last line of a turn's final reply, when the turn ended normally
/// with no tool call pending and that line ends in `?`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnQuestion {
    /// The line, clipped to 300 characters.
    pub text: String,
    pub entry: EntryRef,
}

/// Tokens and cost of the model calls a transcript records, including side
/// calls such as titles and recaps.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spend {
    /// One row per UTC hour, provider and model, sorted by them.
    pub rows: Vec<SpendRow>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpendRow {
    /// Start of the UTC hour, in Unix seconds, so the page can group hours
    /// into the user's local days; `None` when the entry had no timestamp
    /// with a time zone.
    pub hour: Option<i64>,
    /// Absent when the transcript does not name it.
    pub provider: Option<String>,
    pub model: Option<String>,
    pub tally: Tally,
}

/// Totals over model calls. Only omp records cost; a call without one adds
/// its tokens and counts as `uncosted`, so a price is never guessed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tally {
    pub calls: u32,
    /// Calls whose cost the transcript does not record.
    pub uncosted: u32,
    /// Input tokens not read from the cache.
    pub input: u64,
    /// Output tokens, reasoning included.
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    /// Cost of the costed calls in millionths of a dollar, so sums are exact.
    pub cost_micros: u64,
}

impl Tally {
    /// One call whose transcript records tokens but no cost.
    pub(crate) fn uncosted(input: u64, output: u64, cache_read: u64, cache_write: u64) -> Tally {
        Tally {
            calls: 1,
            uncosted: 1,
            input,
            output,
            cache_read,
            cache_write,
            cost_micros: 0,
        }
    }

    fn add(&mut self, other: &Tally) {
        self.calls = self.calls.saturating_add(other.calls);
        self.uncosted = self.uncosted.saturating_add(other.uncosted);
        self.input = self.input.saturating_add(other.input);
        self.output = self.output.saturating_add(other.output);
        self.cache_read = self.cache_read.saturating_add(other.cache_read);
        self.cache_write = self.cache_write.saturating_add(other.cache_write);
        self.cost_micros = self.cost_micros.saturating_add(other.cost_micros);
    }

    /// The tokens added since `earlier`, a previous reading of the same
    /// running count; `None` when a count went down.
    fn since(&self, earlier: &Tally) -> Option<Tally> {
        Some(Tally {
            calls: 0,
            uncosted: 0,
            input: self.input.checked_sub(earlier.input)?,
            output: self.output.checked_sub(earlier.output)?,
            cache_read: self.cache_read.checked_sub(earlier.cache_read)?,
            cache_write: self.cache_write.checked_sub(earlier.cache_write)?,
            cost_micros: self.cost_micros.checked_sub(earlier.cost_micros)?,
        })
    }

    fn has_tokens(&self) -> bool {
        self.input > 0 || self.output > 0 || self.cache_read > 0 || self.cache_write > 0
    }
}

impl Spend {
    fn add(
        &mut self,
        hour: Option<i64>,
        provider: Option<&str>,
        model: Option<&str>,
        tally: &Tally,
    ) {
        let key = (hour, provider, model);

        match self.rows.binary_search_by(|row| {
            (row.hour, row.provider.as_deref(), row.model.as_deref()).cmp(&key)
        }) {
            Ok(index) => self.rows[index].tally.add(tally),
            Err(index) => self.rows.insert(
                index,
                SpendRow {
                    hour,
                    provider: provider.map(str::to_owned),
                    model: model.map(str::to_owned),
                    tally: *tally,
                },
            ),
        }
    }
}

/// The usage of the latest reply, which later entries may repeat.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct ReplyUsage {
    id: String,
    tally: Tally,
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
    pub recap: Option<Stamped>,
    pub first_prompt: Option<String>,
    pub last_user_at: Option<String>,
    pub tail: Tail,
    /// `gh` calls whose result will name their target: call id to intent.
    pending_gh: BTreeMap<String, PendingGh>,
    /// Files the `edit` and `write` tools changed, as absolute paths.
    pub files_written: BTreeSet<String>,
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
    /// Provider and model of the latest reply in the conversation.
    pub provider: Option<String>,
    pub model: Option<String>,
    pub spend: Spend,
    /// Claude Code writes each content block of a reply as its own entry,
    /// all carrying the reply's usage.
    last_reply: Option<ReplyUsage>,
    /// Codex reports a session's running token totals, sometimes twice.
    running_total: Option<Tally>,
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
                && previous.cursor.offset <= size
                && tail_hash(&file, previous.cursor.offset)? == previous.cursor.tail_hash =>
        {
            previous
        }
        _ => Facts::default(),
    };
    facts.cursor.dev = dev;
    facts.cursor.ino = ino;

    let mut reader = BufReader::with_capacity(1 << 16, &file);
    reader.seek(SeekFrom::Start(facts.cursor.offset))?;
    let mut offset = facts.cursor.offset;
    let mut line = Vec::new();
    loop {
        match read_line(&mut reader, &mut line, LINE_BYTES)? {
            Line::Ended(read) => {
                on_line(&mut facts, &line, offset);
                offset += read as u64;
            }
            Line::TooLong { read, ended: true } => {
                facts.skipped_lines += 1;
                offset += read as u64;
            }
            // A line without its newline is still being written.
            Line::Unended | Line::TooLong { ended: false, .. } | Line::End => break,
        }
    }
    facts.cursor.offset = offset;
    facts.cursor.tail_hash = tail_hash(&file, offset)?;
    Ok(facts)
}

pub(crate) fn full_cursor(path: &Path) -> io::Result<Cursor> {
    let file = File::open(path)?;
    let meta = file.metadata()?;
    let offset = meta.len();
    Ok(Cursor {
        dev: meta.dev(),
        ino: meta.ino(),
        offset,
        tail_hash: tail_hash(&file, offset)?,
    })
}

fn tail_hash(file: &File, offset: u64) -> io::Result<String> {
    let start = offset.saturating_sub(TAIL_WINDOW);
    let mut window = vec![0_u8; (offset - start) as usize];
    file.read_exact_at(&mut window, start)?;
    Ok(hex(&Sha256::digest(&window)))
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
            if let Some(id) = entry.id {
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
        let at = Place {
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
            "model_usage" => {
                if let Some(usage) = &entry.usage {
                    self.add_spend(
                        at.at,
                        entry.provider.as_deref(),
                        entry.model.as_deref(),
                        &omp_tally(usage),
                    );
                }

                if entry.purpose.as_deref() == Some("recap") {
                    let reply = entry.completion.and_then(|c| c.reply).unwrap_or_default();

                    if !reply.trim().is_empty() {
                        self.recap = Some(Stamped {
                            text: reply.trim().to_owned(),
                            at: entry.timestamp,
                        });
                    }
                }
            }
            _ => {}
        }
    }

    fn take_message(&mut self, message: &RawMessage, at: &Place<'_>, ctx: &Context<'_>) {
        match message.role.as_str() {
            "user" => {
                let text = message.content.texts().collect::<Vec<_>>().join("\n");
                self.ingest_user_text(&text, at, ctx);
            }
            "assistant" => {
                let stop_reason = message.stop_reason.clone().unwrap_or_default();
                let mut reply = String::new();

                if let RawContent::Blocks(blocks) = &message.content {
                    for block in blocks {
                        match block.kind.as_str() {
                            "text" => {
                                let text = block.text.as_deref().unwrap_or_default();
                                self.ingest_assistant_text(text, at);
                                push_line(&mut reply, text);
                            }
                            "toolCall" => {
                                let id = block.id.as_deref().unwrap_or_default();
                                let name = block.name.as_deref().unwrap_or_default();
                                // Calls in a turn that stopped for another
                                // reason never run.
                                if stop_reason == "toolUse" {
                                    self.tail
                                        .pending_tools
                                        .insert(id.to_owned(), name.to_owned());
                                }
                                if let Some(arguments) = &block.arguments {
                                    self.take_tool_call(id, name, arguments, at, ctx);
                                }
                            }
                            _ => {}
                        }
                    }
                } else {
                    for text in message.content.texts() {
                        self.take_text(text, EdgeKind::Mentioned, at);
                        push_line(&mut reply, text);
                    }
                }

                let provider = message.provider.as_deref();
                let model = message.model.as_deref();
                let usage = message.usage.as_ref().map(omp_tally);

                if let Some(tally) = &usage {
                    self.add_spend(at.at, provider, model, tally);
                }

                self.set_model(provider, model);
                let failure = if stop_reason == "error" {
                    Some((
                        message
                            .error_status
                            .as_ref()
                            .and_then(serde_json::Value::as_u64)
                            .and_then(|status| u16::try_from(status).ok()),
                        failure_message(message.error_message.as_deref().unwrap_or_default()),
                    ))
                } else if usage.is_some_and(|tally| tally.output == 0) {
                    banner_failure(&reply)
                } else {
                    None
                };
                let failure = failure.map(|(status, text)| TurnFailure {
                    provider: provider.map(str::to_owned),
                    model: model.map(str::to_owned),
                    status,
                    message: text,
                    entry: at.entry(),
                });
                self.finish_reply(stop_reason, &reply, failure, at);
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

    pub(crate) fn ingest_user_text(&mut self, text: &str, at: &Place<'_>, ctx: &Context<'_>) {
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
            if refs::clock_lines(text) >= 2 && self.slack_candidates.len() < MAX_CANDIDATES {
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
        self.last_user_at = at.at.map(str::to_owned);
        self.tail.last = Last::User;
        self.clear_turn_end();
    }

    /// Ends a reply read at `at`: `text` is all of its text, whose last line
    /// may ask the user something, and `failure` the error it ended in.
    pub(crate) fn finish_reply(
        &mut self,
        stop_reason: String,
        text: &str,
        failure: Option<TurnFailure>,
        at: &Place<'_>,
    ) {
        self.tail.question =
            if failure.is_none() && stop_reason == "stop" && self.tail.pending_tools.is_empty() {
                trailing_question(text).map(|text| TurnQuestion {
                    text,
                    entry: at.entry(),
                })
            } else {
                None
            };
        self.tail.failure = failure;
        self.end_turn(stop_reason, at);
    }

    /// Marks the turn ended at `at` without a reply of its own, as Codex's
    /// `task_complete` and `turn_aborted` events do. The reply's question
    /// and failure stand.
    pub(crate) fn end_turn(&mut self, stop_reason: String, at: &Place<'_>) {
        self.tail.last = Last::Assistant { stop_reason };
        self.tail.reply = Some(at.entry());
        self.tail.exit = None;
    }

    fn clear_turn_end(&mut self) {
        self.tail.exit = None;
        self.tail.reply = None;
        self.tail.failure = None;
        self.tail.question = None;
    }

    /// Records an error the harness writes as its own entry rather than as
    /// the end of a reply.
    pub(crate) fn record_failure(&mut self, failure: TurnFailure) {
        self.tail.failure = Some(failure);
        self.tail.question = None;
    }

    pub(crate) fn set_model(&mut self, provider: Option<&str>, model: Option<&str>) {
        for (slot, value) in [(&mut self.provider, provider), (&mut self.model, model)] {
            if let Some(value) = value
                && slot.as_deref() != Some(value)
            {
                *slot = Some(value.to_owned());
            }
        }
    }

    /// Adds one call's tokens and cost to the day of `at`.
    pub(crate) fn add_spend(
        &mut self,
        at: Option<&str>,
        provider: Option<&str>,
        model: Option<&str>,
        tally: &Tally,
    ) {
        self.spend
            .add(at.and_then(hour_start), provider, model, tally);
    }

    /// Adds the usage of reply `id`. An entry that repeats the reply's
    /// usage adds only what grew since, and no call.
    pub(crate) fn add_reply_spend(
        &mut self,
        id: &str,
        at: Option<&str>,
        provider: Option<&str>,
        model: Option<&str>,
        tally: Tally,
    ) {
        let added = match &self.last_reply {
            Some(last) if last.id == id => tally.since(&last.tally).filter(Tally::has_tokens),
            _ => Some(tally),
        };

        if let Some(added) = added {
            self.add_spend(at, provider, model, &added);
        }

        match &mut self.last_reply {
            Some(last) if last.id == id => last.tally = tally,
            _ => {
                self.last_reply = Some(ReplyUsage {
                    id: id.to_owned(),
                    tally,
                });
            }
        }
    }

    /// Adds what a running total of uncosted tokens grew by, as one call of
    /// the current provider and model. A total lower than the last one
    /// starts a new count.
    pub(crate) fn add_running_spend(&mut self, at: Option<&str>, total: Tally) {
        let grown = self
            .running_total
            .and_then(|last| total.since(&last))
            .unwrap_or(total);

        if grown.has_tokens() {
            let call = Tally::uncosted(
                grown.input,
                grown.output,
                grown.cache_read,
                grown.cache_write,
            );
            self.spend.add(
                at.and_then(hour_start),
                self.provider.as_deref(),
                self.model.as_deref(),
                &call,
            );
        }

        self.running_total = Some(total);
    }

    pub(crate) fn ingest_assistant_text(&mut self, text: &str, at: &Place<'_>) {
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
        at: &Place<'_>,
    ) {
        self.tail.pending_tools.remove(call_id);
        self.tail.approvals.remove(call_id);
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
        self.tail.last = Last::ToolResult;
        self.clear_turn_end();
    }

    pub(crate) fn take_tool_call(
        &mut self,
        call_id: &str,
        name: &str,
        arguments: &serde_json::Value,
        at: &Place<'_>,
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
                    self.record_written_path(path, ctx.cwd);
                }
                self.take_text(&arguments.to_string(), EdgeKind::Mentioned, at);
            }
            _ => self.take_text(&arguments.to_string(), EdgeKind::Mentioned, at),
        }
    }

    pub(crate) fn record_written_path(&mut self, raw: &str, cwd: &str) {
        if self.files_written.len() < MAX_FILES
            && let Some(path) = absolute(raw, cwd)
        {
            self.files_written.insert(path);
        }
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

    pub(crate) fn take_text(&mut self, text: &str, kind: EdgeKind, at: &Place<'_>) {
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
        at: &Place<'_>,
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

pub(crate) struct Place<'a> {
    pub(crate) entry_id: &'a str,
    pub(crate) offset: u64,
    pub(crate) at: Option<&'a str>,
}

impl Place<'_> {
    pub(crate) fn entry(&self) -> EntryRef {
        EntryRef {
            entry_id: self.entry_id.to_owned(),
            at: self.at.map(str::to_owned),
        }
    }
}

/// Cuts `text` to at most `max` characters.
pub fn clip(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((end, _)) => text[..end].to_owned(),
        None => text.to_owned(),
    }
}

fn push_line(into: &mut String, text: &str) {
    if !into.is_empty() {
        into.push('\n');
    }

    into.push_str(text);
}

/// `text` with each run of whitespace, newlines included, as one space,
/// clipped to `max` characters.
pub(crate) fn one_line(text: &str, max: usize) -> String {
    let mut line = String::new();

    for word in text.split_whitespace() {
        if !line.is_empty() {
            line.push(' ');
        }

        line.push_str(word);

        if line.len() >= max * 4 {
            break;
        }
    }

    clip(&line, max)
}

/// A failed call's error for one line. Providers wrap the useful sentence
/// in a JSON body (`429 {"type":"error","error":{"message":…}}`) or an HTML
/// page, so the sentence is taken from inside when it can be found.
pub(crate) fn failure_message(raw: &str) -> String {
    let from_json = || {
        let start = raw.find('{')?;
        let body = serde_json::Deserializer::from_str(&raw[start..])
            .into_iter::<serde_json::Value>()
            .next()?
            .ok()?;
        let text = body
            .pointer("/error/message")
            .or_else(|| body.get("message"))
            .or_else(|| body.get("detail"))?
            .as_str()?;

        Some(text.to_owned())
    };
    let from_html = || {
        if !raw.trim_start().starts_with('<') {
            return None;
        }

        ["title", "h1"].into_iter().find_map(|tag| {
            let open = raw.find(&format!("<{tag}"))?;
            let inner_start = open + raw[open..].find('>')? + 1;
            let inner_end = inner_start + raw[inner_start..].find(&format!("</{tag}>"))?;
            let inner = raw[inner_start..inner_end].trim();
            (!inner.is_empty()).then(|| inner.to_owned())
        })
    };

    match from_json().or_else(from_html) {
        Some(text) => one_line(&text, FAILURE_CHARS),
        None => one_line(raw, FAILURE_CHARS),
    }
}

/// The status and message of a reply that is only a warning banner. The
/// Antigravity CLI through ACP reports a failed call as reply text, such as
/// `⚠ RESOURCE_EXHAUSTED (code 429): Resource has been exhausted …` or
/// `⚠ Verification Required`, with a normal stop; the caller checks that the
/// reply produced no output tokens. After retries the text holds one banner
/// per attempt, and the last one stands.
fn banner_failure(text: &str) -> Option<(Option<u16>, String)> {
    let mut last = None;

    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        last = Some(line.strip_prefix('⚠')?.trim_start());
    }

    let banner = last?;
    let status = banner.split_once("(code ").and_then(|(_, rest)| {
        let (digits, _) = rest.split_once(')')?;
        digits.parse::<u16>().ok()
    });

    Some((status, one_line(banner, FAILURE_CHARS)))
}

/// The final line of `text`, clipped, when it asks the user something: it is
/// outside a code fence and, past trailing emphasis, backticks, quotes and
/// closing brackets, ends in `?`.
///
/// This is a heuristic for an agent asking in plain text. It misses a
/// question followed by a closing remark or asked without a question mark,
/// and takes a rhetorical question or a quoted one for a real one. A reply
/// that ends in a fenced block ends in code, even when the code ends in `?`.
fn trailing_question(text: &str) -> Option<String> {
    let mut fenced = false;
    let mut last = None;

    for line in text.lines().map(str::trim) {
        if line.starts_with("```") || line.starts_with("~~~") {
            fenced = !fenced;
            last = None;
        } else if !line.is_empty() {
            last = (!fenced).then_some(line);
        }
    }

    let line = last?;
    let bare = line.trim_end_matches(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '*' | '_' | '`' | ')' | ']' | '"' | '\'' | '”' | '’' | '»'
            )
    });

    (bare.ends_with('?') || bare.ends_with('？')).then(|| clip(line, QUESTION_CHARS))
}

/// The tally of one omp call from its recorded `usage`.
fn omp_tally(usage: &serde_json::Value) -> Tally {
    let count = |name: &str| {
        usage
            .get(name)
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0)
    };
    let cost = usage
        .pointer("/cost/total")
        .and_then(serde_json::Value::as_f64)
        .filter(|dollars| dollars.is_finite() && *dollars >= 0.0)
        .map(|dollars| (dollars * 1e6).round() as u64);

    Tally {
        calls: 1,
        uncosted: u32::from(cost.is_none()),
        input: count("input"),
        output: count("output"),
        cache_read: count("cacheRead"),
        cache_write: count("cacheWrite"),
        cost_micros: cost.unwrap_or(0),
    }
}

/// The start of the UTC hour of an RFC 3339 timestamp, in Unix seconds. A
/// timestamp without a zone names no hour.
fn hour_start(timestamp: &str) -> Option<i64> {
    let digits = |text: Option<&str>| -> Option<i64> {
        let text = text?;

        text.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| text.parse().ok())
            .flatten()
    };
    let bytes = timestamp.as_bytes();

    if !matches!(
        bytes.get(..17)?,
        [
            _,
            _,
            _,
            _,
            b'-',
            _,
            _,
            b'-',
            _,
            _,
            b'T' | b't' | b' ',
            _,
            _,
            b':',
            _,
            _,
            b':'
        ]
    ) {
        return None;
    }

    let (month, day) = (digits(timestamp.get(5..7))?, digits(timestamp.get(8..10))?);
    let (hour, minute) = (
        digits(timestamp.get(11..13))?,
        digits(timestamp.get(14..16))?,
    );

    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 {
        return None;
    }

    let days = days_from_civil(digits(timestamp.get(..4))?, month, day);
    let local_minute = hour * 60 + minute;
    let offset_minutes = if timestamp.ends_with(['Z', 'z']) {
        0
    } else {
        let zone = timestamp.get(timestamp.len().checked_sub(6)?..)?;
        let sign = match zone.as_bytes() {
            [b'+', _, _, b':', _, _] => 1,
            [b'-', _, _, b':', _, _] => -1,
            _ => return None,
        };

        sign * (digits(zone.get(1..3))? * 60 + digits(zone.get(4..6))?)
    };
    let minute = days * 24 * 60 + local_minute - offset_minutes;
    Some(minute.div_euclid(60) * 3600)
}

// Howard Hinnant's `days_from_civil`: days since 1970-01-01 in the
// proleptic Gregorian calendar.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

pub(crate) fn shell_quote_arg(arg: &str) -> String {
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
            Line::Ended(_) | Line::Unended => {}
            Line::TooLong { .. } => return Ok(Some(None)),
            Line::End => return Ok(None),
        }
        // Most lines are not the entry: tell by the id alone before parsing
        // the whole line.
        let wanted = serde_json::from_slice::<EntryId>(line)
            .is_ok_and(|entry| entry.id.as_deref() == Some(sighting.entry_id.as_str()));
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
    reader.seek(SeekFrom::Start(0)).map_err(EvidenceError::Io)?;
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
pub(crate) enum Line {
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
) -> io::Result<Line> {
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
                (0, _) => Line::End,
                (read, true) => Line::TooLong { read, ended: false },
                (_, false) => Line::Unended,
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
                Line::TooLong { read, ended: true }
            } else {
                Line::Ended(read)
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
    provider: Option<String>,
    model: Option<String>,
    usage: Option<serde_json::Value>,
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
    provider: Option<String>,
    model: Option<String>,
    // Read leniently: an unexpected shape must not cost the whole message.
    usage: Option<serde_json::Value>,
    error_message: Option<String>,
    error_status: Option<serde_json::Value>,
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
        let at = format!(
            "2026-01-0{}T{:02}:00:{:02}.000Z",
            1 + rng.next(3),
            rng.next(24),
            n % 60
        );
        let usage = |rng: &mut Rng| {
            let cost = (rng.next(3) > 0).then(|| json!({"total": rng.next(1000) as f64 / 7e5}));

            json!({"input": rng.next(100), "output": rng.next(3), "cacheRead": rng.next(50),
                "cacheWrite": rng.next(9), "cost": cost})
        };
        let model = ["claude-a", "gpt-b"][rng.next(2)];
        let status = (rng.next(2) == 0).then_some(429);
        let text = ["Shall I merge it?", "```\nwhy?\n```", "Done."][rng.next(3)];
        let entry = match rng.next(12) {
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
            7 => json!({"type": "message", "id": format!("f{n}"), "timestamp": at,
                "message": {"role": "assistant", "stopReason": "error", "provider": "p", "model": model,
                    "errorStatus": status, "usage": usage(rng),
                    "errorMessage": "429 {\"error\":{\"message\":\"slow\ndown\"}}", "content": []}}),
            8 => json!({"type": "message", "id": format!("q{n}"), "timestamp": at,
                "message": {"role": "assistant", "stopReason": "stop", "provider": "p", "model": model,
                    "usage": usage(rng), "content": [{"type": "text", "text": text}]}}),
            9 => json!({"type": "message", "id": format!("b{n}"), "timestamp": at,
                "message": {"role": "assistant", "stopReason": "stop", "provider": "antigravity-cli", "model": model,
                    "usage": usage(rng), "content": [{"type": "text", "text": "\n⚠ RESOURCE_EXHAUSTED (code 429): out.\n"}]}}),
            10 => {
                json!({"type": "model_usage", "id": format!("m{n}"), "timestamp": at, "purpose": "title",
                "provider": "p", "model": model, "usage": usage(rng)})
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

    fn scan_lines(lines: &[serde_json::Value]) -> Facts {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        let body: String = lines.iter().map(|line| format!("{line}\n")).collect();
        std::fs::write(&path, body).unwrap();
        let ctx = Context {
            default_repo: None,
            human: true,
            cwd: "/w",
        };

        scan(&path, None, &ctx).unwrap()
    }

    fn user(id: &str) -> serde_json::Value {
        json!({"type": "message", "id": id, "timestamp": "2026-03-01T10:00:00.000Z",
            "message": {"role": "user", "content": "go on"}})
    }

    fn reply(id: &str, text: &str) -> serde_json::Value {
        json!({"type": "message", "id": id, "timestamp": "2026-03-01T10:01:00.000Z",
            "message": {"role": "assistant", "stopReason": "stop", "provider": "anthropic",
                "model": "claude-opus-5-5", "content": [{"type": "text", "text": text}],
                "usage": {"input": 4, "output": 30, "cacheRead": 100, "cacheWrite": 0,
                    "cost": {"total": 0.0012}}}})
    }

    fn rate_limited(id: &str) -> serde_json::Value {
        json!({"type": "message", "id": id, "timestamp": "2026-03-01T10:02:00.000Z",
            "message": {"role": "assistant", "stopReason": "error", "provider": "anthropic",
                "model": "claude-opus-5-5", "errorStatus": 429, "errorId": 7, "content": [],
                "errorMessage": "429 {\"type\":\"error\",\"error\":{\"type\":\"rate_limit_error\",\"message\":\"This request would exceed\\nyour rate limit.\"}} retry-after-ms=95000",
                "usage": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0,
                    "cost": {"total": 0}}}})
    }

    fn entry(id: &str, at: &str) -> EntryRef {
        EntryRef {
            entry_id: id.to_owned(),
            at: Some(at.to_owned()),
        }
    }

    #[test]
    fn an_error_that_ends_the_transcript_is_the_turns_failure() {
        let facts = scan_lines(&[user("u1"), rate_limited("e1")]);
        assert_eq!(
            facts.tail.failure,
            Some(TurnFailure {
                provider: Some("anthropic".to_owned()),
                model: Some("claude-opus-5-5".to_owned()),
                status: Some(429),
                message: "This request would exceed your rate limit.".to_owned(),
                entry: entry("e1", "2026-03-01T10:02:00.000Z"),
            })
        );
        assert_eq!(facts.tail.question, None);
    }

    #[test]
    fn an_error_followed_by_a_reply_tool_result_or_prompt_is_recovered() {
        let tool_result = json!({"type": "message", "id": "r1", "message": {"role": "toolResult",
            "toolCallId": "c1", "content": [{"type": "text", "text": "ok"}]}});

        for after in [reply("a2", "Done."), tool_result, user("u2")] {
            let facts = scan_lines(&[user("u1"), rate_limited("e1"), after.clone()]);
            assert_eq!(facts.tail.failure, None, "after {after}");
        }
    }

    #[test]
    fn an_antigravity_warning_banner_with_no_output_is_a_failure() {
        let banner = |text: &str, output: u64| {
            json!({"type": "message", "id": "b1", "timestamp": "2026-03-01T10:03:00.000Z",
                "message": {"role": "assistant", "stopReason": "stop", "api": "antigravity-acp",
                    "provider": "antigravity-cli", "model": "gemini-4", "content": [{"type": "text", "text": text}],
                    "usage": {"input": 0, "output": output, "cacheRead": 0, "cacheWrite": 0,
                        "cost": {"total": 0}}}})
        };
        let facts = scan_lines(&[
            user("u1"),
            banner(
                "\n⚠ API error (attempt 1): UNAVAILABLE (code 503): busy.\n\n⚠ RESOURCE_EXHAUSTED (code 429): Resource has been exhausted (e.g. check quota).\n",
                0,
            ),
        ]);
        let failure = facts.tail.failure.unwrap();
        assert_eq!(failure.status, Some(429));
        assert_eq!(
            failure.message,
            "RESOURCE_EXHAUSTED (code 429): Resource has been exhausted (e.g. check quota)."
        );
        assert_eq!(failure.provider.as_deref(), Some("antigravity-cli"));

        let verify = scan_lines(&[user("u1"), banner("\n⚠ Verification Required\n", 0)]);
        assert_eq!(
            verify.tail.failure.map(|f| (f.status, f.message)),
            Some((None, "Verification Required".to_owned()))
        );
    }

    #[test]
    fn a_reply_that_is_not_only_a_banner_or_has_output_is_no_failure() {
        let with = |text: &str, output: u64| {
            json!({"type": "message", "id": "a1", "message": {"role": "assistant",
                "stopReason": "stop", "content": [{"type": "text", "text": text}],
                "usage": {"input": 9, "output": output, "cost": {"total": 0.001}}}})
        };

        for (text, output) in [
            (
                "⚠ RESOURCE_EXHAUSTED (code 429): quota.\nI will wait and retry.",
                0,
            ),
            ("⚠ RESOURCE_EXHAUSTED (code 429): quota.", 12),
            ("All tests pass.", 0),
        ] {
            let facts = scan_lines(&[user("u1"), with(text, output)]);
            assert_eq!(facts.tail.failure, None, "{text}");
        }
    }

    #[test]
    fn a_reply_ending_on_a_question_line_asks_the_user() {
        let asked = scan_lines(&[
            user("u1"),
            reply(
                "a1",
                "I rebased the branch.\n\nShould I **force-push** it now?**\n\n",
            ),
        ]);
        assert_eq!(
            asked.tail.question,
            Some(TurnQuestion {
                text: "Should I **force-push** it now?**".to_owned(),
                entry: entry("a1", "2026-03-01T10:01:00.000Z"),
            })
        );
        assert_eq!(
            scan_lines(&[
                user("u1"),
                reply("a1", "Want me to open the PR (`gh pr create`?)")
            ])
            .tail
            .question
            .map(|q| q.text),
            Some("Want me to open the PR (`gh pr create`?)".to_owned())
        );

        for text in [
            "Is it fixed? Yes: the test passes.",
            "Here is the check:\n```sh\n[ -f x ] && echo ok?\n```",
            "Unclosed block:\n```\nwhat?",
        ] {
            let facts = scan_lines(&[user("u1"), reply("a1", text)]);
            assert_eq!(facts.tail.question, None, "{text}");
        }

        // A question asked beside a tool call is not where the turn ended.
        let calling = json!({"type": "message", "id": "a2", "message": {"role": "assistant",
            "stopReason": "toolUse", "content": [{"type": "text", "text": "Which one?"},
            {"type": "toolCall", "id": "c1", "name": "bash", "arguments": {"command": "ls"}}]}});
        assert_eq!(scan_lines(&[user("u1"), calling]).tail.question, None);
        let answered = scan_lines(&[user("u1"), reply("a1", "Merge it?"), user("u2")]);
        assert_eq!(answered.tail.question, None);
    }

    #[test]
    fn the_finished_turn_is_keyed_by_its_reply_not_by_side_records_after_it() {
        let recap = json!({"type": "model_usage", "id": "m1", "timestamp": "2026-03-01T10:05:00.000Z",
            "purpose": "recap", "provider": "anthropic", "model": "claude-opus-5-5",
            "usage": {"input": 1, "output": 1, "cost": {"total": 0.0001}}});
        let facts = scan_lines(&[user("u1"), reply("a1", "Done."), recap]);
        assert_eq!(
            facts.tail.reply,
            Some(entry("a1", "2026-03-01T10:01:00.000Z"))
        );
        assert_eq!(scan_lines(&[user("u1")]).tail.reply, None);
    }

    #[test]
    fn spend_sums_replies_and_side_calls_by_utc_hour_provider_and_model() {
        let side = |id: &str, at: &str, model: &str, cost: serde_json::Value| {
            json!({"type": "model_usage", "id": id, "timestamp": at, "purpose": "title",
                "provider": "anthropic", "model": model,
                "usage": {"input": 10, "output": 2, "cacheRead": 0, "cacheWrite": 5, "cost": cost}})
        };
        let facts = scan_lines(&[
            user("u1"),
            reply("a1", "One."),
            reply("a2", "Two."),
            side(
                "m1",
                "2026-03-01T10:30:00.000Z",
                "claude-opus-5-5",
                json!({"total": 0.0000004}),
            ),
            // 08:30 in Tokyo is 23:30 the previous day in UTC.
            side(
                "m2",
                "2026-03-02T08:30:00+09:00",
                "claude-haiku",
                json!({"total": 0.25}),
            ),
            // No cost recorded: the tokens count, the cost is unknown.
            side(
                "m3",
                "2026-03-02T00:10:00.000Z",
                "claude-haiku",
                json!(null),
            ),
        ]);
        let row = |hour: i64, model: &str, tally: Tally| SpendRow {
            hour: Some(hour),
            provider: Some("anthropic".to_owned()),
            model: Some(model.to_owned()),
            tally,
        };
        // 2026-03-01T10:00Z, 2026-03-01T23:00Z and 2026-03-02T00:00Z.
        assert_eq!(
            facts.spend.rows,
            [
                row(
                    1_772_359_200,
                    "claude-opus-5-5",
                    Tally {
                        calls: 3,
                        uncosted: 0,
                        input: 18,
                        output: 62,
                        cache_read: 200,
                        cache_write: 5,
                        cost_micros: 2_400,
                    }
                ),
                row(
                    1_772_406_000,
                    "claude-haiku",
                    Tally {
                        calls: 1,
                        uncosted: 0,
                        input: 10,
                        output: 2,
                        cache_read: 0,
                        cache_write: 5,
                        cost_micros: 250_000,
                    }
                ),
                row(
                    1_772_409_600,
                    "claude-haiku",
                    Tally {
                        calls: 1,
                        uncosted: 1,
                        input: 10,
                        output: 2,
                        cache_read: 0,
                        cache_write: 5,
                        cost_micros: 0,
                    }
                ),
            ]
        );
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
}

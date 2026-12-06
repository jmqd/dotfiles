//! Reads a session's conversation for display.
//!
//! A transcript is a tree: each entry names its parent, and the conversation
//! is the path from the last entry back to the root. Entries off that path
//! are abandoned branches and are not shown. The file is read from its end,
//! so a long session costs only as much as the turns asked for.

use std::collections::HashMap;
use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;
use std::path::Path;

use serde::Serialize;

use crate::transcript::{RawContent, RawEntry, clip};

/// Bytes read from the end of the file at first, doubled until enough turns
/// are found.
const CHUNK: u64 = 1 << 20;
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
    let mut len = file.metadata()?.len();
    let mut start = len.saturating_sub(CHUNK);
    loop {
        let entries = match load(&file, start, len) {
            Ok(entries) => entries,
            Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => {
                // File shrank between metadata() and read_exact_at(); re-measure once.
                let fresh_len = file.metadata()?.len();
                if fresh_len == len {
                    return Err(err);
                }
                len = fresh_len;
                start = start.min(len);
                load(&file, start, len)?
            }
            Err(err) => return Err(err),
        };
        match walk(&entries, limit, before, start > 0) {
            Some(conversation) => return Ok(conversation),
            // The path leaves what was read (or a single trailing line exceeded
            // the chunk): read twice as far back.
            None if start > 0 => start = start.saturating_sub((len - start).max(CHUNK)),
            // The whole file is read and the path still breaks, so the file
            // lost entries. Nothing further back can be shown.
            None => {
                return Ok(Conversation {
                    turns: Vec::new(),
                    earlier: None,
                });
            }
        }
    }
}

/// The entries in `[start, len)` that take part in the tree, in file order.
fn load(file: &File, start: u64, len: u64) -> io::Result<Vec<RawEntry>> {
    let mut bytes = vec![0_u8; (len - start) as usize];
    file.read_exact_at(&mut bytes, start)?;
    let mut lines = bytes.split(|byte| *byte == b'\n');
    if start > 0 {
        // The first line is cut off by where the read began.
        lines.next();
    }
    Ok(lines
        .filter_map(|line| serde_json::from_slice::<RawEntry>(line).ok())
        // The title slot and the header are not entries; the header's `id`
        // is the session's.
        .filter(|entry| entry.id.is_some() && entry.kind != "session" && entry.kind != "title")
        .collect())
}

/// The entry the conversation ends at. omp appends each entry to that end
/// and moves the end to it, with one exception: the record of a model call
/// made on the side (a title, a task label) is appended to the entry that
/// started the call, which may be several turns back by then, and the end
/// stays where it was. So the last line of the file is not always the end.
fn leaf(entries: &[RawEntry]) -> Option<&str> {
    let mut leaf: Option<&RawEntry> = None;
    for entry in entries {
        let extends = leaf.is_none_or(|leaf| entry.parent_id == leaf.id);
        // Ignore detached side records (e.g. a trailing `custom` entry without
        // `parentId`) once a conversation leaf is already known.
        let detached_non_message =
            leaf.is_some() && entry.parent_id.is_none() && entry.message.is_none();
        if !detached_non_message && (extends || entry.kind != "model_usage") {
            leaf = Some(entry);
        }
    }
    leaf.and_then(|entry| entry.id.as_deref())
}

/// Follows parents from the end of the conversation. `None` means the path
/// leaves `entries` before `limit` turns are found.
fn walk(
    entries: &[RawEntry],
    limit: usize,
    before: Option<&str>,
    partial_window: bool,
) -> Option<Conversation> {
    if entries.is_empty() && partial_window {
        return None;
    }
    let by_id: HashMap<&str, &RawEntry> = entries
        .iter()
        .filter_map(|entry| Some((entry.id.as_deref()?, entry)))
        .collect();
    let mut next = match before {
        Some(id) => by_id.get(id)?.parent_id.as_deref(),
        None => leaf(entries),
    };
    let mut turns = Vec::new();
    // Tool output is met before the call it answers when walking backwards.
    let mut results: HashMap<&str, (String, bool)> = HashMap::new();
    // The assistant turn being gathered, newest step first.
    let mut run: Option<Run<'_>> = None;
    let mut earlier = None;
    // A corrupt file could name a parent in a cycle; no path is longer than
    // the entries it runs through.
    for _ in 0..=entries.len() {
        let Some(id) = next else { break };
        let entry = by_id.get(id)?;
        let Some(message) = &entry.message else {
            next = entry.parent_id.as_deref();
            continue;
        };
        match message.role.as_str() {
            "toolResult" => {
                let output = message.content.texts().collect::<Vec<_>>().join("\n");
                results.insert(
                    message.tool_call_id.as_deref().unwrap_or_default(),
                    (clip(output.trim(), RESULT_CHARS), message.is_error),
                );
            }
            "user" => {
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
                    at: entry.timestamp.clone(),
                    truncated: text.len() < whole.trim().len(),
                    text,
                });
                if turns.len() == limit {
                    earlier = entry.parent_id.as_ref().map(|_| id.to_owned());
                    break;
                }
            }
            "assistant" => {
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
                run.at = entry.timestamp.as_deref();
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
            _ => {}
        }
        next = entry.parent_id.as_deref();
    }
    if earlier.is_none()
        && let Some(run) = run
    {
        turns.push(run.finish());
    }
    turns.reverse();
    Some(Conversation { turns, earlier })
}

/// An assistant turn while it is gathered from its newest entry backwards.
struct Run<'a> {
    /// The oldest entry met so far.
    id: &'a str,
    at: Option<&'a str>,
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
            at: self.at.map(str::to_owned),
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
        let lines = vec![
            user("u1", None, "hello"),
            says("a1", Some("u1"), &huge),
        ];
        let (_dir, path) = write(&lines);
        let page = read(&path, 10, None).unwrap();
        assert_eq!(page.turns.len(), 2);
        assert!(matches!(&page.turns[0], Turn::User { id, .. } if id == "u1"));
        assert!(matches!(&page.turns[1], Turn::Assistant { id, .. } if id == "a1"));
    }
}

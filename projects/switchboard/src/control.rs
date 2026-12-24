//! What the page can ask of a session besides a message, and the slash
//! commands and magic words a session knows.
//!
//! One `Control` drives both transports: the omp extension in a terminal
//! session (`bridge.rs`) and omp's RPC mode for sessions the daemon runs
//! (`acp.rs`). Each transport says which controls it cannot carry.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Most commands one catalog keeps; omp lists about sixty.
pub const MAX_COMMANDS: usize = 512;
/// Most magic words one catalog keeps.
pub const MAX_MAGIC_WORDS: usize = 128;
const MAX_NAME: usize = 64;
const MAX_TEXT: usize = 300;
/// Longest model name a control carries (`provider/id`, or an alias).
const MAX_MODEL: usize = 200;
/// Longest goal objective or compaction focus a control carries.
const MAX_CONTROL_TEXT: usize = 4000;
/// Longest text pasted into a terminal's composer: a whole message.
const MAX_PASTE: usize = 32_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThinkingLevel {
    Off,
    Minimal,
    Low,
    Medium,
    High,
    Xhigh,
    Max,
    Auto,
}

impl ThinkingLevel {
    pub const ALL: [ThinkingLevel; 8] = [
        ThinkingLevel::Off,
        ThinkingLevel::Minimal,
        ThinkingLevel::Low,
        ThinkingLevel::Medium,
        ThinkingLevel::High,
        ThinkingLevel::Xhigh,
        ThinkingLevel::Max,
        ThinkingLevel::Auto,
    ];

    pub fn parse(text: &str) -> Option<ThinkingLevel> {
        ThinkingLevel::ALL
            .into_iter()
            .find(|level| level.as_str() == text)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ThinkingLevel::Off => "off",
            ThinkingLevel::Minimal => "minimal",
            ThinkingLevel::Low => "low",
            ThinkingLevel::Medium => "medium",
            ThinkingLevel::High => "high",
            ThinkingLevel::Xhigh => "xhigh",
            ThinkingLevel::Max => "max",
            ThinkingLevel::Auto => "auto",
        }
    }

    /// The levels as a page offers them: `off|minimal|…`.
    fn choices() -> String {
        ThinkingLevel::ALL.map(ThinkingLevel::as_str).join("|")
    }
}

/// A change of omp's plan or goal mode. Only the pairs omp accepts exist,
/// so a transport never sees an objective without a goal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModeChange {
    PlanEnter,
    PlanExit,
    GoalEnter { objective: String },
    GoalPause,
    GoalResume,
    GoalDrop,
}

impl ModeChange {
    pub fn goal(objective: &str) -> Result<ModeChange, String> {
        Ok(ModeChange::GoalEnter {
            objective: required("goal objective", objective, MAX_CONTROL_TEXT)?,
        })
    }
}

/// What the page asks of a session besides a message. Built only through
/// the checked constructors, whichever way it arrives.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawControl", into = "RawControl")]
pub enum Control {
    /// Compact the conversation, focused on `instructions` when given.
    Compact {
        instructions: Option<String>,
    },
    /// Switch to a model: `provider/id`, a bare id, or a role alias such as
    /// `@slow`.
    SetModel {
        model: String,
    },
    SetThinking {
        level: ThinkingLevel,
    },
    Mode(ModeChange),
    /// Put `text` into the terminal's composer, for the user to send there.
    /// Only a terminal session has one.
    Paste {
        text: String,
    },
}

/// Returns `text` trimmed if it is 1 to `max` characters.
fn required(field: &str, text: &str, max: usize) -> Result<String, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err(format!("{field} is required"));
    }
    if text.chars().count() > max {
        return Err(format!("{field} must be at most {max} characters"));
    }
    Ok(text.to_owned())
}

impl Control {
    pub fn compact(focus: Option<&str>) -> Result<Control, String> {
        let instructions = match focus.map(str::trim) {
            None | Some("") => None,
            Some(focus) => Some(required("focus", focus, MAX_CONTROL_TEXT)?),
        };
        Ok(Control::Compact { instructions })
    }

    pub fn set_model(model: &str) -> Result<Control, String> {
        Ok(Control::SetModel {
            model: required("model", model, MAX_MODEL)?,
        })
    }

    /// Pasted text goes as given: the user sends it from the terminal.
    pub fn paste(text: &str) -> Result<Control, String> {
        if text.trim().is_empty() {
            return Err("text is required".into());
        }

        if text.chars().count() > MAX_PASTE {
            return Err(format!("text must be at most {MAX_PASTE} characters"));
        }

        Ok(Control::Paste {
            text: text.to_owned(),
        })
    }

    /// How the page names this control in an error.
    pub fn label(&self) -> &'static str {
        match self {
            Control::Compact { .. } => "compacting",
            Control::SetModel { .. } => "switching models",
            Control::SetThinking { .. } => "setting the thinking level",
            Control::Mode(ModeChange::PlanEnter | ModeChange::PlanExit) => "plan mode",
            Control::Mode(_) => "goal mode",
            Control::Paste { .. } => "pasting into the terminal",
        }
    }
}

/// The wire shape of a `Control`:
/// `{"kind":"compact","instructions":"..."}`,
/// `{"kind":"setModel","model":"anthropic/claude-opus-5"}`,
/// `{"kind":"setThinking","level":"high"}`,
/// `{"kind":"mode","mode":"goal","op":"enter","objective":"..."}`,
/// `{"kind":"paste","text":"/suggest pr"}`.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawControl {
    kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    instructions: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    level: Option<ThinkingLevel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    op: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    objective: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    text: Option<String>,
}

impl RawControl {
    fn kind(kind: &str) -> RawControl {
        RawControl {
            kind: kind.to_owned(),
            instructions: None,
            model: None,
            level: None,
            mode: None,
            op: None,
            objective: None,
            text: None,
        }
    }
}

impl TryFrom<RawControl> for Control {
    type Error = String;

    fn try_from(raw: RawControl) -> Result<Control, String> {
        let text = |value: &Option<String>| value.as_deref().unwrap_or_default().to_owned();
        match raw.kind.as_str() {
            "compact" => Control::compact(raw.instructions.as_deref()),
            "setModel" => Control::set_model(&text(&raw.model)),
            "setThinking" => Ok(Control::SetThinking {
                level: raw.level.ok_or("thinking level is required")?,
            }),
            "mode" => Ok(Control::Mode(
                match (raw.mode.as_deref(), raw.op.as_deref()) {
                    (Some("plan"), Some("enter")) => ModeChange::PlanEnter,
                    (Some("plan"), Some("exit")) => ModeChange::PlanExit,
                    (Some("goal"), Some("enter")) => ModeChange::goal(&text(&raw.objective))?,
                    (Some("goal"), Some("pause")) => ModeChange::GoalPause,
                    (Some("goal"), Some("resume")) => ModeChange::GoalResume,
                    (Some("goal"), Some("drop")) => ModeChange::GoalDrop,
                    _ => return Err("unknown mode change".into()),
                },
            )),
            "paste" => Control::paste(&text(&raw.text)),
            _ => Err("unknown control".into()),
        }
    }
}

impl From<Control> for RawControl {
    fn from(control: Control) -> RawControl {
        match control {
            Control::Compact { instructions } => RawControl {
                instructions,
                ..RawControl::kind("compact")
            },
            Control::SetModel { model } => RawControl {
                model: Some(model),
                ..RawControl::kind("setModel")
            },
            Control::SetThinking { level } => RawControl {
                level: Some(level),
                ..RawControl::kind("setThinking")
            },
            Control::Mode(change) => {
                let (mode, op, objective) = match change {
                    ModeChange::PlanEnter => ("plan", "enter", None),
                    ModeChange::PlanExit => ("plan", "exit", None),
                    ModeChange::GoalEnter { objective } => ("goal", "enter", Some(objective)),
                    ModeChange::GoalPause => ("goal", "pause", None),
                    ModeChange::GoalResume => ("goal", "resume", None),
                    ModeChange::GoalDrop => ("goal", "drop", None),
                };
                RawControl {
                    mode: Some(mode.to_owned()),
                    op: Some(op.to_owned()),
                    objective,
                    ..RawControl::kind("mode")
                }
            }
            Control::Paste { text } => RawControl {
                text: Some(text),
                ..RawControl::kind("paste")
            },
        }
    }
}

/// A slash command a session knows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandInfo {
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// What goes after the name, such as `[level]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    /// Where omp found it: `builtin`, `extension`, `file`, `skill`, `prompt`,
    /// `mcp`, ... The set is omp's and grows, so it stays text.
    pub source: String,
}

fn clip(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((cut, _)) => format!("{}…", &text[..cut]),
        None => text.to_owned(),
    }
}

fn command_name(text: &str) -> Option<String> {
    let ok = (1..=MAX_NAME).contains(&text.len())
        && !text.starts_with('/')
        && text.chars().all(|c| !c.is_whitespace() && !c.is_control());
    ok.then(|| text.to_owned())
}

fn optional_text(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(|t| clip(t, MAX_TEXT))
}

impl CommandInfo {
    /// Reads one entry of omp's command list, as RPC's
    /// `get_available_commands` and the extension's `getCommands()` give it.
    pub fn from_omp(entry: &Value) -> Option<CommandInfo> {
        let name = command_name(entry.get("name")?.as_str()?)?;
        let aliases = entry
            .get("aliases")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(|a| a.as_str().and_then(command_name))
                    .take(8)
                    .collect()
            })
            .unwrap_or_default();
        Some(CommandInfo {
            name,
            aliases,
            description: optional_text(entry.get("description")),
            hint: optional_text(entry.get("input").and_then(|i| i.get("hint")))
                .or_else(|| optional_text(entry.get("hint"))),
            source: optional_text(entry.get("source"))
                .filter(|s| s.len() <= MAX_NAME)
                .unwrap_or_else(|| "unknown".to_owned()),
        })
    }

    /// Reads one entry of an ACP `available_commands_update`.
    pub fn from_acp(entry: &Value) -> Option<CommandInfo> {
        Some(CommandInfo {
            name: command_name(entry.get("name")?.as_str()?)?,
            aliases: Vec::new(),
            description: optional_text(entry.get("description")),
            hint: optional_text(entry.get("input").and_then(|i| i.get("hint"))),
            source: "agent".to_owned(),
        })
    }

    pub fn answers_to(&self, name: &str) -> bool {
        self.name == name || self.aliases.iter().any(|a| a == name)
    }
}

/// Reads a whole command list, keeping the first of each name.
pub fn commands_from(list: &[Value], read: fn(&Value) -> Option<CommandInfo>) -> Vec<CommandInfo> {
    let mut seen = HashSet::new();
    list.iter()
        .filter_map(read)
        .filter(|command| seen.insert(command.name.clone()))
        .take(MAX_COMMANDS)
        .collect()
}

/// A word that adds instructions to the turn it is in, with the gradient omp
/// draws it in.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MagicWord {
    pub word: String,
    pub hue: [f64; 2],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lightness: Option<[f64; 2]>,
}

impl MagicWord {
    pub fn is_valid(&self) -> bool {
        (1..=MAX_NAME).contains(&self.word.len())
            && self
                .word
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
            && self.hue.iter().all(|h| h.is_finite())
            && self
                .lightness
                .is_none_or(|l| l.iter().all(|v| v.is_finite()))
    }
}

/// Who runs a slash command typed on the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Runs {
    /// The text goes to the session, and the agent runs it.
    Agent,
    /// Switchboard turns it into a `Control`.
    Switchboard,
    /// Only the terminal can run it; the page can paste it there.
    Terminal,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandView {
    #[serde(flatten)]
    pub info: CommandInfo,
    pub runs: Runs,
}

/// `/name args` at the start of a message. A name holds no `/`, so a
/// message that starts with a path is not a command, as in omp.
#[derive(Debug, PartialEq, Eq)]
pub struct SlashCommand<'a> {
    pub name: &'a str,
    pub args: &'a str,
}

pub fn slash_command(text: &str) -> Option<SlashCommand<'_>> {
    let rest = text.trim_start().strip_prefix('/')?;
    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    let (name, args) = rest.split_at(end);
    if name.is_empty() || name.contains('/') {
        return None;
    }
    Some(SlashCommand {
        name,
        args: args.trim(),
    })
}

/// An omp command Switchboard carries out itself in a terminal session,
/// where a typed `/name` would reach the model as plain text.
struct Typed {
    name: &'static str,
    /// What Switchboard does with it, which is less than the terminal does:
    /// no pickers, no compaction methods.
    description: &'static str,
    hint: Option<&'static str>,
}

const TYPED: [Typed; 5] = [
    Typed {
        name: "compact",
        description: "Compact the conversation",
        hint: Some("[focus]"),
    },
    Typed {
        name: "model",
        description: "Switch the model",
        hint: Some("<provider/id | id | @role>"),
    },
    Typed {
        name: "effort",
        description: "Set the thinking level",
        hint: Some("<level>"),
    },
    Typed {
        name: "plan",
        description: "Turn plan mode on or off",
        hint: None,
    },
    Typed {
        name: "goal",
        description: "Start, pause, resume, or drop a goal",
        hint: Some("<objective> | set <objective> | pause | resume | drop"),
    },
];

pub fn is_typed(name: &str) -> bool {
    TYPED.iter().any(|typed| typed.name == name)
}

/// The commands Switchboard carries out, as the page lists them.
pub fn typed_commands() -> impl Iterator<Item = CommandInfo> {
    TYPED.iter().map(|typed| CommandInfo {
        name: typed.name.to_owned(),
        aliases: Vec::new(),
        description: Some(typed.description.to_owned()),
        hint: typed.hint.map(str::to_owned),
        source: "switchboard".to_owned(),
    })
}

/// What a typed command comes to in a terminal session.
#[derive(Debug, PartialEq, Eq)]
pub enum TypedOutcome {
    Control(Control),
    /// The command is missing what it needs, or holds too much.
    Malformed(String),
    /// A form of the command only the terminal can run: a picker, a status
    /// view, a compaction method.
    TerminalOnly,
}

/// omp's `/compact` methods.
const COMPACT_METHODS: [&str; 4] = ["soft", "remote", "snapcompact", "handoff"];

/// What `/name args` comes to in a terminal session, for `name` one of
/// Switchboard's typed commands by its own name (aliases resolved);
/// `None` for any other name. `plan_active` says whether plan mode is on,
/// since `/plan` toggles it.
pub fn typed_control(name: &str, args: &str, plan_active: bool) -> Option<TypedOutcome> {
    let parsed = |control: Result<Control, String>| match control {
        Ok(control) => TypedOutcome::Control(control),
        Err(why) => TypedOutcome::Malformed(why),
    };
    let (first, rest) = args
        .split_once(char::is_whitespace)
        .map_or((args, ""), |(first, rest)| (first, rest.trim()));
    Some(match name {
        "compact"
            if COMPACT_METHODS
                .iter()
                .any(|m| m.eq_ignore_ascii_case(first)) =>
        {
            TypedOutcome::TerminalOnly
        }
        "compact" => parsed(Control::compact(Some(args))),
        "model" if args.is_empty() => TypedOutcome::TerminalOnly,
        "model" => parsed(Control::set_model(args)),
        "effort" if args.is_empty() => TypedOutcome::TerminalOnly,
        "effort" => match ThinkingLevel::parse(args) {
            Some(level) => TypedOutcome::Control(Control::SetThinking { level }),
            None => TypedOutcome::Malformed(format!(
                "specify a level: /effort {}",
                ThinkingLevel::choices()
            )),
        },
        "plan" if !args.is_empty() => TypedOutcome::Malformed(
            "/plan takes no arguments here; toggle plan mode first, then send your message"
                .to_owned(),
        ),
        "plan" if plan_active => TypedOutcome::Control(Control::Mode(ModeChange::PlanExit)),
        "plan" => TypedOutcome::Control(Control::Mode(ModeChange::PlanEnter)),
        "goal" => match (first, rest) {
            ("" | "show" | "budget", _) => TypedOutcome::TerminalOnly,
            ("set", objective) => parsed(ModeChange::goal(objective).map(Control::Mode)),
            ("pause", "") => TypedOutcome::Control(Control::Mode(ModeChange::GoalPause)),
            ("resume", "") => TypedOutcome::Control(Control::Mode(ModeChange::GoalResume)),
            ("drop", "") => TypedOutcome::Control(Control::Mode(ModeChange::GoalDrop)),
            ("pause" | "resume" | "drop", _) => {
                TypedOutcome::Malformed(format!("/goal {first} takes no arguments"))
            }
            _ => parsed(ModeChange::goal(args).map(Control::Mode)),
        },
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_path_at_the_start_of_a_message_is_not_a_command() {
        assert_eq!(slash_command("/etc/hosts is wrong"), None);
        assert_eq!(slash_command("/Users/jmq/src look here"), None);
        assert_eq!(slash_command("/ alone"), None);
        assert_eq!(
            slash_command("  /compact keep the API notes "),
            Some(SlashCommand {
                name: "compact",
                args: "keep the API notes"
            })
        );
        assert_eq!(
            slash_command("/skill:shell-scripts"),
            Some(SlashCommand {
                name: "skill:shell-scripts",
                args: ""
            })
        );
    }

    #[test]
    fn every_control_survives_the_wire() {
        let controls = [
            Control::Compact { instructions: None },
            Control::Compact {
                instructions: Some("keep the API".into()),
            },
            Control::SetModel {
                model: "anthropic/claude-opus-5".into(),
            },
            Control::SetThinking {
                level: ThinkingLevel::Xhigh,
            },
            Control::Mode(ModeChange::PlanEnter),
            Control::Mode(ModeChange::PlanExit),
            Control::Mode(ModeChange::GoalEnter {
                objective: "ship it".into(),
            }),
            Control::Mode(ModeChange::GoalPause),
            Control::Mode(ModeChange::GoalResume),
            Control::Mode(ModeChange::GoalDrop),
            Control::Paste {
                text: "/suggest pr".into(),
            },
        ];
        for control in controls {
            let wire = serde_json::to_value(&control).unwrap();
            let back: Control = serde_json::from_value(wire.clone()).unwrap();
            assert_eq!(back, control, "{wire}");
        }
    }

    #[test]
    fn a_control_without_what_it_needs_is_refused() {
        for bad in [
            json!({"kind": "setModel", "model": "  "}),
            json!({"kind": "setModel", "model": "m".repeat(201)}),
            json!({"kind": "setThinking", "level": "huge"}),
            json!({"kind": "mode", "mode": "goal", "op": "enter"}),
            json!({"kind": "mode", "mode": "plan", "op": "pause"}),
            json!({"kind": "paste"}),
            json!({"kind": "reboot"}),
        ] {
            assert!(
                serde_json::from_value::<Control>(bad.clone()).is_err(),
                "{bad}"
            );
        }
    }

    fn typed(text: &str, plan_active: bool) -> Option<TypedOutcome> {
        let command = slash_command(text).unwrap();
        typed_control(command.name, command.args, plan_active)
    }

    fn control(text: &str) -> Control {
        match typed(text, false) {
            Some(TypedOutcome::Control(control)) => control,
            other => panic!("{text}: {other:?}"),
        }
    }

    #[test]
    fn typed_commands_become_controls_and_plan_toggles() {
        assert_eq!(
            control("/effort high"),
            Control::SetThinking {
                level: ThinkingLevel::High
            }
        );
        assert_eq!(
            typed("/plan", true),
            Some(TypedOutcome::Control(Control::Mode(ModeChange::PlanExit)))
        );
        assert_eq!(control("/plan"), Control::Mode(ModeChange::PlanEnter));
        assert_eq!(control("/goal drop"), Control::Mode(ModeChange::GoalDrop));
        assert_eq!(typed("/suggest pr", false), None);
        for info in typed_commands() {
            assert!(
                typed_control(&info.name, "", false).is_some(),
                "{}",
                info.name
            );
        }
    }

    #[test]
    fn goal_subcommands_are_not_taken_for_objectives() {
        assert_eq!(
            control("/goal set ship it"),
            Control::Mode(ModeChange::GoalEnter {
                objective: "ship it".into()
            })
        );
        assert_eq!(
            control("/goal ship it"),
            Control::Mode(ModeChange::GoalEnter {
                objective: "ship it".into()
            })
        );
        for text in ["/goal", "/goal show", "/goal budget 5000"] {
            assert_eq!(
                typed(text, false),
                Some(TypedOutcome::TerminalOnly),
                "{text}"
            );
        }
        for text in ["/goal set", "/goal pause now"] {
            assert!(
                matches!(typed(text, false), Some(TypedOutcome::Malformed(_))),
                "{text}"
            );
        }
    }

    #[test]
    fn what_only_the_terminal_offers_is_left_to_it() {
        for text in [
            "/compact soft",
            "/compact Handoff keep it",
            "/model",
            "/effort",
        ] {
            assert_eq!(
                typed(text, false),
                Some(TypedOutcome::TerminalOnly),
                "{text}"
            );
        }
        assert!(matches!(
            typed("/effort huge", false),
            Some(TypedOutcome::Malformed(_))
        ));
    }

    #[test]
    fn a_typed_command_is_held_to_the_limits_the_wire_has() {
        let long = format!("/goal {}", "x".repeat(MAX_CONTROL_TEXT + 1));
        assert!(matches!(
            typed(&long, false),
            Some(TypedOutcome::Malformed(_))
        ));
        let model = format!("/model {}", "m".repeat(MAX_MODEL + 1));
        assert!(matches!(
            typed(&model, false),
            Some(TypedOutcome::Malformed(_))
        ));
    }

    #[test]
    fn omp_command_entries_keep_their_hint_and_aliases() {
        let entry = json!({
            "name": "effort", "aliases": ["thinking"], "description": "Set effort",
            "input": {"hint": "[level]"}, "source": "builtin"
        });
        let info = CommandInfo::from_omp(&entry).unwrap();
        assert_eq!(info.hint.as_deref(), Some("[level]"));
        assert!(info.answers_to("thinking"));
        assert!(CommandInfo::from_omp(&json!({"name": "has space"})).is_none());
        let list = [entry.clone(), entry];
        assert_eq!(commands_from(&list, CommandInfo::from_omp).len(), 1);
    }
}

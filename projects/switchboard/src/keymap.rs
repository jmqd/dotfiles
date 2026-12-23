//! Configurable modal keymaps (`hjkl` default and `ijkl` preset, plus
//! per-binding `--bind <mode>:<key>=<command>` overrides) served to the UI.

use std::collections::BTreeMap;
use std::str::FromStr;

use clap::ValueEnum;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KeymapPreset {
    #[default]
    Hjkl,
    Ijkl,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeymapConfig {
    pub preset: KeymapPreset,
    pub normal: BTreeMap<String, String>,
    pub leader: BTreeMap<String, String>,
}

impl KeymapConfig {
    pub fn from_preset(preset: KeymapPreset) -> KeymapConfig {
        let mut normal = BTreeMap::from([
            ("ArrowUp".into(), "nav.up".into()),
            ("ArrowDown".into(), "nav.down".into()),
            ("ArrowLeft".into(), "nav.left".into()),
            ("ArrowRight".into(), "nav.right".into()),
            ("gg".into(), "nav.top".into()),
            ("G".into(), "nav.bottom".into()),
            ("Enter".into(), "entity.open".into()),
            (".".into(), "entity.act".into()),
            ("Tab".into(), "section.toggle".into()),
            ("K".into(), "hover.toggle".into()),
            ("o".into(), "entity.openExternal".into()),
            ("gx".into(), "entity.openExternal".into()),
            ("m".into(), "mark.toggle".into()),
            ("u".into(), "mark.clear".into()),
            ("z".into(), "inbox.snooze".into()),
            ("/".into(), "sidebar.filter".into()),
            ("?".into(), "help.toggle".into()),
            ("n".into(), "review.next".into()),
            ("p".into(), "review.prev".into()),
            ("a".into(), "review.approve".into()),
            ("x".into(), "review.reject".into()),
            ("c".into(), "review.comment".into()),
            ("e".into(), "review.edit".into()),
            (" ".into(), "mode.leader".into()),
        ]);
        let leader = BTreeMap::from([
            (" ".into(), "picker.all".into()),
            ("`".into(), "orchestrator.prompt".into()),
            (".".into(), "entity.act".into()),
            ("n".into(), "sidebar.inbox".into()),
            ("p".into(), "sidebar.prs".into()),
            ("r".into(), "sidebar.reviews".into()),
            ("o".into(), "sidebar.objects".into()),
            ("w".into(), "sidebar.workstreams".into()),
            ("t".into(), "sidebar.watches".into()),
            ("Tab".into(), "slot.alternate".into()),
            ("g c".into(), "group.consolidate".into()),
            ("g l".into(), "entity.link".into()),
            ("g m".into(), "group.muteOverlap".into()),
            ("g w".into(), "workstream.new".into()),
            ("a n".into(), "acp.spawn".into()),
            ("a w".into(), "acp.spawnWorktree".into()),
            ("a f".into(), "acp.fork".into()),
            ("a x".into(), "acp.abort".into()),
            ("s n".into(), "acp.spawn".into()),
            ("s r".into(), "review.open".into()),
            ("s l".into(), "review.leverage".into()),
            ("s L".into(), "review.leverageAgain".into()),
            ("s q".into(), "review.queue".into()),
            ("s s".into(), "sidebar.sessions".into()),
            ("t w".into(), "watch.add".into()),
            ("m p".into(), "batch.prompt".into()),
            ("m w".into(), "batch.moveWorkstream".into()),
            ("m x".into(), "batch.closeAcp".into()),
            ("v h".into(), "view.home".into()),
            ("v p".into(), "view.projects".into()),
            ("v m".into(), "view.workspace".into()),
            ("v g".into(), "view.topology".into()),
            ("?".into(), "help.toggle".into()),
        ]);

        match preset {
            KeymapPreset::Hjkl => {
                normal.insert("h".into(), "nav.left".into());
                normal.insert("j".into(), "nav.down".into());
                normal.insert("k".into(), "nav.up".into());
                normal.insert("l".into(), "nav.right".into());
                normal.insert("i".into(), "mode.insert".into());
                normal.insert("I".into(), "mode.steer".into());
            }
            KeymapPreset::Ijkl => {
                normal.insert("i".into(), "nav.up".into());
                normal.insert("j".into(), "nav.left".into());
                normal.insert("k".into(), "nav.down".into());
                normal.insert("l".into(), "nav.right".into());
                normal.insert("I".into(), "mode.insert".into());
                normal.insert("S".into(), "mode.steer".into());
            }
        }

        KeymapConfig {
            preset,
            normal,
            leader,
        }
    }

    /// Applies `<mode>:<keys>=<command>` overrides (`=none` unbinds).
    pub fn apply_overrides(&mut self, bindings: &[BindingOverride]) {
        for binding in bindings {
            let map = match binding.mode {
                BindMode::Normal => &mut self.normal,
                BindMode::Leader => &mut self.leader,
            };

            if binding.command.eq_ignore_ascii_case("none") {
                map.remove(&binding.keys);
            } else {
                map.insert(binding.keys.clone(), binding.command.clone());
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindMode {
    Normal,
    Leader,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BindingOverride {
    pub mode: BindMode,
    pub keys: String,
    pub command: String,
}

fn is_valid_bind_keys(mode: BindMode, keys: &str) -> bool {
    if keys.is_empty()
        || keys
            .chars()
            .any(|ch| ch.is_control() || (ch.is_whitespace() && ch != ' '))
    {
        return false;
    }

    match mode {
        BindMode::Normal => keys == " " || !keys.contains(' '),
        BindMode::Leader => {
            let bytes = keys.as_bytes();
            let mut i = 0;

            loop {
                if i >= bytes.len() {
                    return false;
                }

                // Each chord key is either Space (" ") or a non-empty non-space
                // token.
                if bytes[i] == b' ' {
                    i += 1;
                } else {
                    while i < bytes.len() && bytes[i] != b' ' {
                        i += 1;
                    }
                }

                if i == bytes.len() {
                    return true;
                }

                if bytes[i] != b' ' {
                    return false;
                }

                i += 1;
            }
        }
    }
}

impl FromStr for BindingOverride {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        // At the last `=`: a command holds none, and `=` is a key.
        let Some((lhs, command)) = raw.rsplit_once('=') else {
            return Err(format!(
                "invalid --bind {raw:?}: expected <mode>:<keys>=<command>"
            ));
        };
        let Some((mode_str, keys)) = lhs.split_once(':') else {
            return Err(format!(
                "invalid --bind {raw:?}: expected normal:<keys>=<command> or leader:<keys>=<command>"
            ));
        };
        let mode = match mode_str.trim() {
            "normal" => BindMode::Normal,
            "leader" => BindMode::Leader,
            other => {
                return Err(format!(
                    "invalid --bind mode {other:?}: expected 'normal' or 'leader'"
                ));
            }
        };
        let command = command.trim();
        if keys.is_empty() || command.is_empty() {
            return Err(format!(
                "invalid --bind {raw:?}: keys and command must be non-empty"
            ));
        }

        if !is_valid_bind_keys(mode, keys) {
            return Err(format!(
                "invalid --bind {raw:?}: keys cannot contain control chars or malformed spaces"
            ));
        }

        Ok(BindingOverride {
            mode,
            keys: keys.to_owned(),
            command: command.to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hjkl_and_ijkl_presets_bind_directions_and_insert_distinctly() {
        let hjkl = KeymapConfig::from_preset(KeymapPreset::Hjkl);
        assert_eq!(hjkl.normal.get("j").map(String::as_str), Some("nav.down"));
        assert_eq!(hjkl.normal.get("k").map(String::as_str), Some("nav.up"));
        assert_eq!(
            hjkl.normal.get("i").map(String::as_str),
            Some("mode.insert")
        );
        assert_eq!(hjkl.normal.get(".").map(String::as_str), Some("entity.act"));
        assert_eq!(hjkl.leader.get(".").map(String::as_str), Some("entity.act"));
        assert_eq!(
            hjkl.leader.get("n").map(String::as_str),
            Some("sidebar.inbox")
        );
        assert_eq!(
            hjkl.leader.get("t").map(String::as_str),
            Some("sidebar.watches")
        );
        assert_eq!(hjkl.leader.get(" ").map(String::as_str), Some("picker.all"));
        assert_eq!(
            hjkl.leader.get("`").map(String::as_str),
            Some("orchestrator.prompt")
        );
        // `s` alone is bound to nothing: the menu waits for the key after
        // it, so `n` there is never a key of the page.
        assert_eq!(hjkl.leader.get("s"), None);
        assert_eq!(
            hjkl.leader.get("s s").map(String::as_str),
            Some("sidebar.sessions")
        );
        assert_eq!(
            hjkl.leader.get("s n").map(String::as_str),
            Some("acp.spawn")
        );
        assert_eq!(
            hjkl.leader.get("s r").map(String::as_str),
            Some("review.open")
        );
        assert_eq!(
            hjkl.leader.get("s l").map(String::as_str),
            Some("review.leverage")
        );
        assert_eq!(
            hjkl.leader.get("s q").map(String::as_str),
            Some("review.queue")
        );
        assert_eq!(
            hjkl.leader.get("w").map(String::as_str),
            Some("sidebar.workstreams")
        );
        assert_eq!(
            hjkl.leader.get("p").map(String::as_str),
            Some("sidebar.prs")
        );
        assert_eq!(
            hjkl.leader.get("r").map(String::as_str),
            Some("sidebar.reviews")
        );
        assert_eq!(
            hjkl.leader.get("o").map(String::as_str),
            Some("sidebar.objects")
        );

        let mut ijkl = KeymapConfig::from_preset(KeymapPreset::Ijkl);
        assert_eq!(ijkl.normal.get("i").map(String::as_str), Some("nav.up"));
        assert_eq!(ijkl.normal.get("j").map(String::as_str), Some("nav.left"));
        assert_eq!(ijkl.normal.get("k").map(String::as_str), Some("nav.down"));
        assert_eq!(ijkl.normal.get("l").map(String::as_str), Some("nav.right"));
        assert_eq!(
            ijkl.normal.get("I").map(String::as_str),
            Some("mode.insert")
        );

        let ov: BindingOverride = "normal:h=mode.insert".parse().expect("parse");
        ijkl.apply_overrides(&[ov]);
        assert_eq!(
            ijkl.normal.get("h").map(String::as_str),
            Some("mode.insert")
        );
    }

    #[test]
    fn the_equals_key_can_be_bound() {
        let bound: BindingOverride = "normal:==nav.top".parse().expect("parse");
        assert_eq!(
            (bound.keys.as_str(), bound.command.as_str()),
            ("=", "nav.top")
        );
        let chord: BindingOverride = "leader:w ==slot.equalize".parse().expect("parse");
        assert_eq!(chord.keys, "w =");

        // Case-insensitive `none` unbinds; invalid key whitespace is rejected.
        let mut cfg = KeymapConfig::from_preset(KeymapPreset::Hjkl);
        let unbind: BindingOverride = "normal:j=NONE".parse().expect("parse");
        cfg.apply_overrides(&[unbind]);
        assert!(!cfg.normal.contains_key("j"));
        assert!("normal:  =nav.down".parse::<BindingOverride>().is_err());
        assert!(
            "leader:g  c=group.consolidate"
                .parse::<BindingOverride>()
                .is_err()
        );
        assert!("leader:g  =picker.all".parse::<BindingOverride>().is_ok());
        assert!("normal:j\t=nav.down".parse::<BindingOverride>().is_err());
        assert!("normal: =mode.leader".parse::<BindingOverride>().is_ok());
    }
}

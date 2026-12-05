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
            ("gg".into(), "nav.top".into()),
            ("G".into(), "nav.bottom".into()),
            ("Enter".into(), "entity.open".into()),
            ("Tab".into(), "section.toggle".into()),
            ("K".into(), "hover.toggle".into()),
            ("o".into(), "entity.openExternal".into()),
            ("gx".into(), "entity.openExternal".into()),
            ("m".into(), "mark.toggle".into()),
            ("u".into(), "mark.clear".into()),
            ("/".into(), "picker.sessions".into()),
            ("?".into(), "help.toggle".into()),
            (" ".into(), "mode.leader".into()),
        ]);
        let mut leader = BTreeMap::from([
            (" ".into(), "picker.all".into()),
            ("s".into(), "picker.sessions".into()),
            ("p".into(), "picker.objects".into()),
            ("Tab".into(), "slot.alternate".into()),
            ("g c".into(), "group.consolidate".into()),
            ("g l".into(), "group.pin".into()),
            ("g m".into(), "group.muteOverlap".into()),
            ("a n".into(), "acp.spawn".into()),
            ("a f".into(), "acp.fork".into()),
            ("a r".into(), "acp.resume".into()),
            ("a x".into(), "acp.abort".into()),
            ("w v".into(), "slot.split".into()),
            ("w o".into(), "slot.single".into()),
            ("w b".into(), "view.board".into()),
            ("w g".into(), "view.topology".into()),
        ]);

        match preset {
            KeymapPreset::Hjkl => {
                normal.insert("h".into(), "nav.left".into());
                normal.insert("j".into(), "nav.down".into());
                normal.insert("k".into(), "nav.up".into());
                normal.insert("l".into(), "nav.right".into());
                normal.insert("i".into(), "mode.insert".into());
                normal.insert("I".into(), "mode.steer".into());
                leader.insert("w h".into(), "slot.focusLeft".into());
                leader.insert("w j".into(), "slot.focusMain".into());
                leader.insert("w k".into(), "slot.focusRail".into());
                leader.insert("w l".into(), "slot.focusRight".into());
            }
            KeymapPreset::Ijkl => {
                normal.insert("i".into(), "nav.up".into());
                normal.insert("j".into(), "nav.left".into());
                normal.insert("k".into(), "nav.down".into());
                normal.insert("l".into(), "nav.right".into());
                normal.insert("I".into(), "mode.insert".into());
                normal.insert("S".into(), "mode.steer".into());
                leader.insert("w i".into(), "slot.focusRail".into());
                leader.insert("w j".into(), "slot.focusLeft".into());
                leader.insert("w k".into(), "slot.focusMain".into());
                leader.insert("w l".into(), "slot.focusRight".into());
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
            if binding.command == "none" {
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
    }
}

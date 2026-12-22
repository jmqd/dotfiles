//! The slash commands omp offers in a directory, for terminal sessions.
//!
//! A terminal session's extension lists only extension, custom and skill
//! commands (`pi.getCommands()`); omp's built-in and file commands it cannot
//! see. omp's RPC mode lists them all, so the daemon asks a short-lived
//! `omp --mode rpc` in the session's directory, without a session file or
//! extensions, and keeps the answer for a while.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::control::{CommandInfo, commands_from};
use crate::run::run;

/// How long an answer stands. Commands change when files under
/// `.omp/commands` or skills change, which is rare.
const FRESH: Duration = Duration::from_secs(300);
/// How long a failed probe is not tried again.
const FAILED: Duration = Duration::from_secs(60);
const PROBE_LIMIT: Duration = Duration::from_secs(20);
/// Upper bound on cached directory probe slots so ephemeral worktrees do not
/// grow the map without bound.
const MAX_SLOTS: usize = 64;
const REQUEST: &str = "{\"id\":\"switchboard-commands\",\"type\":\"get_available_commands\"}\n";

/// What omp said in a directory: its commands, or that it could not say.
pub type ProbeResult = Result<Arc<[CommandInfo]>, ProbeError>;

/// omp did not list its commands; why is in the daemon's log.
#[derive(Clone, Copy, Debug)]
pub struct ProbeError;

struct Answer {
    at: Instant,
    probed: ProbeResult,
}

impl Answer {
    fn stands(&self) -> bool {
        let lasts = if self.probed.is_ok() { FRESH } else { FAILED };
        self.at.elapsed() < lasts
    }
}

/// One directory's answer. Its lock is held while omp is asked, so a
/// directory is asked once at a time while others are asked alongside.
type Slot = Arc<tokio::sync::Mutex<Option<Answer>>>;

pub struct CommandProbe {
    omp: PathBuf,
    slots: Mutex<HashMap<String, Slot>>,
}

impl CommandProbe {
    pub fn new(omp: PathBuf) -> CommandProbe {
        CommandProbe {
            omp,
            slots: Mutex::default(),
        }
    }

    /// The commands omp offers in `cwd`.
    pub async fn commands(&self, cwd: &str) -> ProbeResult {
        let slot = {
            let mut slots = self.slots.lock().unwrap_or_else(|e| e.into_inner());

            if !slots.contains_key(cwd) && slots.len() >= MAX_SLOTS {
                slots.retain(|_, s| {
                    s.try_lock()
                        .map_or(true, |guard| guard.as_ref().is_some_and(Answer::stands))
                });

                if slots.len() >= MAX_SLOTS
                    && let Some(evict) = slots
                        .iter()
                        .find(|(_, s)| s.try_lock().is_ok())
                        .map(|(k, _)| k.clone())
                {
                    slots.remove(&evict);
                }
            }

            Arc::clone(slots.entry(cwd.to_owned()).or_default())
        };
        let mut answer = slot.lock().await;

        if let Some(answer) = answer.as_ref().filter(|answer| answer.stands()) {
            return answer.probed.clone();
        }

        let probed = probe(&self.omp, Path::new(cwd))
            .await
            .map(Arc::from)
            .map_err(|why| {
                eprintln!("cannot list omp commands in {cwd}: {why}");
                ProbeError
            });
        *answer = Some(Answer {
            at: Instant::now(),
            probed: probed.clone(),
        });

        probed
    }
}

async fn probe(omp: &Path, cwd: &Path) -> Result<Vec<CommandInfo>, String> {
    if !cwd.is_absolute() || !cwd.is_dir() {
        return Err("not a directory".into());
    }

    let output = run(
        omp,
        &["--mode", "rpc", "--no-session", "--no-extensions"],
        Some(REQUEST),
        Some(cwd),
        PROBE_LIMIT,
    )
    .await?;

    commands_in(&output.stdout).unwrap_or_else(|| {
        let stderr = output.stderr.trim();

        if stderr.is_empty() {
            Err("omp gave no command list".into())
        } else {
            Err(format!("omp gave no command list: {stderr}"))
        }
    })
}

/// The answer to the command-list request in omp's RPC output; `None` when
/// omp wrote none.
fn commands_in(stdout: &str) -> Option<Result<Vec<CommandInfo>, String>> {
    stdout.lines().find_map(|line| {
        let frame: Value = serde_json::from_str(line).ok()?;

        if frame["type"] != "response" || frame["id"] != "switchboard-commands" {
            return None;
        }

        if frame["success"] != true {
            let why = frame["error"]
                .as_str()
                .unwrap_or("omp refused, giving no reason");
            return Some(Err(why.to_owned()));
        }

        Some(
            frame["data"]["commands"]
                .as_array()
                .map(|list| commands_from(list, CommandInfo::from_omp))
                .ok_or_else(|| "omp's answer held no command list".to_owned()),
        )
    })
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn the_command_list_is_found_among_other_frames() {
        let stdout = concat!(
            "{\"type\":\"ready\",\"protocolVersion\":1}\n",
            "{\"type\":\"extension_ui_request\",\"id\":\"x\",\"method\":\"setWidget\"}\n",
            "{\"type\":\"response\",\"id\":\"switchboard-commands\",\"command\":\"get_available_commands\",",
            "\"success\":true,\"data\":{\"commands\":[{\"name\":\"compact\",\"source\":\"builtin\"},",
            "{\"name\":\"suggest\",\"source\":\"file\",\"input\":{\"hint\":\"<pr|ticket>\"}}]}}\n",
        );
        let commands = commands_in(stdout).unwrap().unwrap();
        assert_eq!(
            commands.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
            ["compact", "suggest"]
        );
        assert_eq!(commands_in("{\"type\":\"ready\"}\n"), None);
    }

    #[test]
    fn a_refused_list_keeps_omps_reason() {
        let stdout = "{\"type\":\"response\",\"id\":\"switchboard-commands\",\"success\":false,\"error\":\"No model selected\"}\n";
        assert_eq!(
            commands_in(stdout),
            Some(Err("No model selected".to_owned()))
        );
    }

    #[tokio::test]
    async fn a_directory_is_probed_once_while_its_answer_stands() {
        let dir = tempfile::tempdir().unwrap();
        let count = dir.path().join("count");
        let omp = dir.path().join("omp");
        std::fs::write(
            &omp,
            format!(
                "#!/bin/sh\necho x >> '{}'\ncat >/dev/null\nprintf '%s\\n' '{}'\n",
                count.display(),
                r#"{"type":"response","id":"switchboard-commands","success":true,"data":{"commands":[{"name":"compact","source":"builtin"}]}}"#
            ),
        )
        .unwrap();
        std::fs::set_permissions(&omp, std::fs::Permissions::from_mode(0o755)).unwrap();
        let probe = CommandProbe::new(omp);
        let cwd = dir.path().to_str().unwrap();
        assert_eq!(probe.commands(cwd).await.map(|c| c.len()).ok(), Some(1));
        assert_eq!(probe.commands(cwd).await.map(|c| c.len()).ok(), Some(1));
        assert_eq!(std::fs::read_to_string(&count).unwrap().lines().count(), 1);
    }
}

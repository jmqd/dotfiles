//! Runs the external programs the daemon depends on: `omp`, `gh` and `git`.

use std::ffi::OsStr;
use std::path::Path;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use rustix::process::{Pid, Signal, kill_process_group};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

/// Most of stdout [`run`] reads. A program that prints more is killed and
/// the run fails, so no caller parses a document cut short.
const STDOUT_BYTES: usize = 64 << 20;
/// Most of stderr kept; callers only quote it in messages. The rest is read
/// and dropped.
const STDERR_BYTES: usize = 64 << 10;

pub struct Output {
    pub success: bool,
    /// None when a signal ended the program.
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// What [`run_prefix`] gives back.
pub struct PrefixOutput {
    /// The first bytes the program printed; when it was cut, a character
    /// split at the cut is left out.
    pub stdout: String,
    pub stderr: String,
    pub end: PrefixStatus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrefixStatus {
    /// The program exited having printed no more than `stdout` holds.
    Exited { success: bool },
    /// It printed more than was asked for and was killed then, so how it
    /// would have exited is unknown.
    Cut,
}

/// What [`run_measured`] gives back.
pub struct MeasuredOutput {
    pub success: bool,
    /// The first bytes the program printed; when it printed more, a
    /// character split at the cut is left out.
    pub stdout: String,
    /// How many bytes it printed on stdout in all.
    pub bytes: usize,
    pub stderr: String,
}

/// What becomes of a run once stdout passes the bytes kept.
#[derive(Clone, Copy)]
enum OverflowPolicy {
    /// The program is killed and the run fails.
    Fails,
    /// The program is killed; the run gives back what was kept.
    Killed,
    /// The rest is read to the end and counted, not kept.
    Counted,
}

struct RawOutput {
    status: ExitStatus,
    /// At most the bytes asked for.
    stdout: Vec<u8>,
    /// Bytes printed on stdout in all, as far as they were read: past the
    /// bytes kept, exact only with [`OverflowPolicy::Counted`].
    printed: usize,
    stderr: Vec<u8>,
}

/// Runs `program` to completion. The child is killed when `limit` passes,
/// and the run fails when it prints more than 64 MiB.
pub async fn run<S: AsRef<OsStr>>(
    program: &Path,
    args: &[S],
    stdin: Option<&str>,
    cwd: Option<&Path>,
    limit: Duration,
) -> Result<Output, String> {
    let raw = execute(
        program,
        args,
        stdin,
        cwd,
        limit,
        STDOUT_BYTES,
        OverflowPolicy::Fails,
    )
    .await?;

    Ok(Output {
        success: raw.status.success(),
        code: raw.status.code(),
        stdout: text(raw.stdout),
        stderr: text(raw.stderr),
    })
}

/// Runs `program` for the first `keep` bytes it prints. It is killed once
/// it prints more, or when `limit` passes.
pub async fn run_prefix<S: AsRef<OsStr>>(
    program: &Path,
    args: &[S],
    stdin: Option<&str>,
    cwd: Option<&Path>,
    limit: Duration,
    keep: usize,
) -> Result<PrefixOutput, String> {
    let raw = execute(
        program,
        args,
        stdin,
        cwd,
        limit,
        keep,
        OverflowPolicy::Killed,
    )
    .await?;
    let (stdout, end) = if raw.printed > keep {
        (prefix_text(raw.stdout), PrefixStatus::Cut)
    } else {
        let success = raw.status.success();
        (text(raw.stdout), PrefixStatus::Exited { success })
    };

    Ok(PrefixOutput {
        stdout,
        stderr: text(raw.stderr),
        end,
    })
}

/// Runs `program` to completion, keeping the first `keep` bytes it prints
/// and counting the rest. The child is killed when `limit` passes.
pub async fn run_measured<S: AsRef<OsStr>>(
    program: &Path,
    args: &[S],
    stdin: Option<&str>,
    cwd: Option<&Path>,
    limit: Duration,
    keep: usize,
) -> Result<MeasuredOutput, String> {
    let raw = execute(
        program,
        args,
        stdin,
        cwd,
        limit,
        keep,
        OverflowPolicy::Counted,
    )
    .await?;
    let stdout = if raw.printed > keep {
        prefix_text(raw.stdout)
    } else {
        text(raw.stdout)
    };

    Ok(MeasuredOutput {
        success: raw.status.success(),
        stdout,
        bytes: raw.printed,
        stderr: text(raw.stderr),
    })
}

/// Kills the spawned process group on drop unless disarmed after a clean exit.
/// Running each child in its own process group ensures grandchildren cannot
/// outlive a timeout or output-limit cut and keep pipes open.
struct PgrpGuard {
    pgid: Option<Pid>,
    active: bool,
}

impl PgrpGuard {
    fn kill_now(&self) {
        if let Some(pgid) = self.pgid
            && kill_process_group(pgid, Signal::KILL).is_err()
        {
            // Group already exited or cannot be signaled.
        }
    }
}

impl Drop for PgrpGuard {
    fn drop(&mut self) {
        if self.active {
            self.kill_now();
        }
    }
}

async fn execute<S: AsRef<OsStr>>(
    program: &Path,
    args: &[S],
    stdin: Option<&str>,
    cwd: Option<&Path>,
    limit: Duration,
    keep: usize,
    past: OverflowPolicy,
) -> Result<RawOutput, String> {
    let name = program.display();
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true);
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    let mut child = command
        .spawn()
        .map_err(|err| format!("cannot start {name}: {err}"))?;
    let pgid = child
        .id()
        .and_then(|id| i32::try_from(id).ok())
        .and_then(Pid::from_raw);
    let mut guard = PgrpGuard { pgid, active: true };
    let stdin_pipe = child.stdin.take();
    let (Some(stdout_pipe), Some(stderr_pipe)) = (child.stdout.take(), child.stderr.take()) else {
        return Err(format!("cannot read from {name}"));
    };
    let read_failed = |err: std::io::Error| format!("cannot read from {name}: {err}");
    let run_io = async {
        let writer = async {
            if let (Some(bytes), Some(mut pipe)) = (stdin, stdin_pipe) {
                // Ignore BrokenPipe so an early-exiting child still returns its stderr.
                if let Err(err) = pipe.write_all(bytes.as_bytes()).await
                    && err.kind() != std::io::ErrorKind::BrokenPipe
                {
                    return Err(format!("cannot write to {name}: {err}"));
                }
                drop(pipe);
            }
            Ok(())
        };
        let reader = async {
            let mut pipe = stdout_pipe;
            let mut stdout = Vec::new();
            // One byte past `keep` tells whether there was more.
            (&mut pipe)
                .take((keep as u64).saturating_add(1))
                .read_to_end(&mut stdout)
                .await
                .map_err(read_failed)?;
            let mut printed = stdout.len();
            if printed > keep {
                stdout.truncate(keep);
                match past {
                    OverflowPolicy::Fails | OverflowPolicy::Killed => {
                        guard.kill_now();
                        drop(child.start_kill());
                    }
                    OverflowPolicy::Counted => {
                        let rest = tokio::io::copy(&mut pipe, &mut tokio::io::sink())
                            .await
                            .map_err(read_failed)?;
                        let rest = usize::try_from(rest).unwrap_or(usize::MAX);
                        printed = printed.saturating_add(rest);
                    }
                }
            }
            Ok::<_, String>((stdout, printed))
        };
        let errors = async {
            let mut pipe = stderr_pipe;
            let mut stderr = Vec::new();
            (&mut pipe)
                .take(STDERR_BYTES as u64)
                .read_to_end(&mut stderr)
                .await
                .map_err(read_failed)?;
            // Drained rather than closed: closing would kill a program with
            // more to say by SIGPIPE, or block it on a full pipe, and its exit
            // status, which callers judge success by, would be lost.
            tokio::io::copy(&mut pipe, &mut tokio::io::sink())
                .await
                .map_err(read_failed)?;
            Ok::<_, String>(stderr)
        };
        let (write_res, read_res, stderr_res) = tokio::join!(writer, reader, errors);
        let (stdout, printed) = read_res?;
        let stderr = stderr_res?;
        if printed > keep {
            match past {
                OverflowPolicy::Fails => {
                    return Err(format!("{name} printed more than {keep} bytes"));
                }
                OverflowPolicy::Killed | OverflowPolicy::Counted => {}
            }
        }
        write_res?;
        let status = child
            .wait()
            .await
            .map_err(|err| format!("{name} failed: {err}"))?;

        if !(printed > keep && matches!(past, OverflowPolicy::Killed)) {
            guard.active = false;
        }

        Ok::<_, String>(RawOutput {
            status,
            stdout,
            printed,
            stderr,
        })
    };
    tokio::time::timeout(limit, run_io)
        .await
        .map_err(|_| format!("{name} did not finish within {}s", limit.as_secs()))?
}

/// `bytes` as text, copied only when they are not valid UTF-8.
fn text(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes)
        .unwrap_or_else(|err| String::from_utf8_lossy(err.as_bytes()).into_owned())
}

/// The text of output cut at a byte count, less a character the cut split,
/// which would otherwise read as a replacement character.
fn prefix_text(mut bytes: Vec<u8>) -> String {
    // A character is a lead byte and up to three continuation bytes.
    let lead = bytes.iter().rev().take(4).position(|b| b & 0xC0 != 0x80);
    if let Some(back) = lead {
        let at = bytes.len() - 1 - back;
        let width = match bytes[at] {
            0xC0..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF7 => 4,
            _ => 1,
        };
        if at + width > bytes.len() {
            bytes.truncate(at);
        }
    }
    text(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SH: &str = "/bin/sh";
    const LIMIT: Duration = Duration::from_secs(10);

    async fn prefix(script: &str, keep: usize) -> PrefixOutput {
        match run_prefix(Path::new(SH), &["-c", script], None, None, LIMIT, keep).await {
            Ok(prefix) => prefix,
            Err(why) => panic!("{why}"),
        }
    }

    #[tokio::test]
    async fn a_run_fails_rather_than_give_back_output_cut_short() {
        async fn run(script: &str) -> Result<RawOutput, String> {
            execute(
                Path::new(SH),
                &["-c", script],
                None,
                None,
                LIMIT,
                4096,
                OverflowPolicy::Fails,
            )
            .await
        }
        match run("head -c 4097 /dev/zero").await {
            Ok(raw) => panic!("{} bytes came back", raw.stdout.len()),
            Err(why) => assert_eq!(why, "/bin/sh printed more than 4096 bytes"),
        }
        match run("head -c 4096 /dev/zero").await {
            Ok(raw) => assert_eq!((raw.stdout.len(), raw.status.success()), (4096, true)),
            Err(why) => panic!("{why}"),
        }
    }

    #[tokio::test]
    async fn a_prefix_says_whether_more_was_printed() {
        let cut = prefix("exec head -c 1000000 /dev/zero", 10).await;
        assert_eq!((cut.stdout.len(), cut.end), (10, PrefixStatus::Cut));
        let whole = prefix("printf 0123456789", 10).await;
        assert_eq!(whole.stdout, "0123456789");
        assert_eq!(whole.end, PrefixStatus::Exited { success: true });
        let failed = prefix("printf 01; exit 3", 10).await;
        assert_eq!(failed.end, PrefixStatus::Exited { success: false });
    }

    #[tokio::test]
    async fn a_prefix_leaves_out_a_character_the_cut_split() {
        let cut = prefix(r"printf 'a\342\202\254b'", 3).await;
        assert_eq!((cut.stdout.as_str(), cut.end), ("a", PrefixStatus::Cut));
        let whole = prefix(r"printf 'a\342\202\254b'", 4).await;
        assert_eq!(
            (whole.stdout.as_str(), whole.end),
            ("a€", PrefixStatus::Cut)
        );
    }

    #[tokio::test]
    async fn a_measured_run_counts_what_it_does_not_keep() {
        let measured = match run_measured(
            Path::new(SH),
            &["-c", "head -c 100000 /dev/zero"],
            None,
            None,
            LIMIT,
            10,
        )
        .await
        {
            Ok(measured) => measured,
            Err(why) => panic!("{why}"),
        };
        assert_eq!(measured.stdout.len(), 10);
        assert_eq!((measured.bytes, measured.success), (100_000, true));
    }

    #[tokio::test]
    async fn cutting_a_run_kills_grandchildren_holding_stderr_open() {
        let started = std::time::Instant::now();
        let cut = prefix("sleep 30 & head -c 10000 /dev/zero", 10).await;
        assert_eq!((cut.stdout.len(), cut.end), (10, PrefixStatus::Cut));
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "grandchild held stderr open: {:?}",
            started.elapsed()
        );
    }
}

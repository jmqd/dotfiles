//! Runs the external programs the daemon depends on: `omp`, `gh` and `git`.

use std::ffi::OsStr;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::process::Command;

pub struct Output {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

/// Runs `program` to completion. The child is killed when `limit` passes.
pub async fn run<S: AsRef<OsStr>>(
    program: &Path,
    args: &[S],
    stdin: Option<&str>,
    cwd: Option<&Path>,
    limit: Duration,
) -> Result<Output, String> {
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
        .kill_on_drop(true);
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    let mut child = command
        .spawn()
        .map_err(|err| format!("cannot start {name}: {err}"))?;
    let stdin_pipe = child.stdin.take();
    let input_bytes = stdin.map(|s| s.as_bytes().to_vec());
    let run_io = async {
        let writer = async {
            if let (Some(bytes), Some(mut pipe)) = (input_bytes, stdin_pipe) {
                // Ignore BrokenPipe so an early-exiting child still returns its stderr.
                if let Err(err) = pipe.write_all(&bytes).await
                    && err.kind() != std::io::ErrorKind::BrokenPipe
                {
                    return Err(format!("cannot write to {name}: {err}"));
                }
                drop(pipe);
            }
            Ok(())
        };
        let reader = async {
            child
                .wait_with_output()
                .await
                .map_err(|err| format!("{name} failed: {err}"))
        };
        let (write_res, output) = tokio::join!(writer, reader);
        let output = output?;
        write_res?;
        Ok::<_, String>(output)
    };
    let output = tokio::time::timeout(limit, run_io)
        .await
        .map_err(|_| format!("{name} did not finish within {}s", limit.as_secs()))??;
    Ok(Output {
        success: output.status.success(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

//! Chrome native messaging host. Chrome starts it per `sendNativeMessage` and
//! speaks length-prefixed JSON over stdio; stdout carries only replies.

use std::io::{self, Read, Write};
use std::path::Path;
use std::process::ExitCode;

use agent_feedback::{Error, Note, Saved, Store, default_db_path};
use serde::Deserialize;
use serde_json::{Value, json};

/// Notes are a few KB; anything near Chrome's 64 MiB limit is a bug.
const MAX_MESSAGE_BYTES: u32 = 1 << 20;

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Request {
    Save { note: Value },
}

fn main() -> ExitCode {
    let db_path = default_db_path();
    let mut stdin = io::stdin().lock();
    let mut stdout = io::stdout().lock();
    loop {
        let message = match read_message(&mut stdin) {
            Ok(Some(message)) => message,
            Ok(None) => return ExitCode::SUCCESS,
            Err(err) => {
                // The stream is out of sync; reply once and stop.
                eprintln!("agent-feedback-host: {err}");
                // Chrome may already have closed the pipe; the exit code reports the failure.
                if let Err(write_err) = write_message(&mut stdout, &failure(&err)) {
                    eprintln!("agent-feedback-host: {write_err}");
                }
                return ExitCode::FAILURE;
            }
        };
        let reply = match &db_path {
            Ok(path) => {
                pollster::block_on(handle(path, &message)).unwrap_or_else(|err| failure(&err))
            }
            Err(err) => failure(err),
        };
        if let Err(err) = write_message(&mut stdout, &reply) {
            eprintln!("agent-feedback-host: {err}");
            return ExitCode::FAILURE;
        }
    }
}

/// Opens the store per request: Turso locks the file while it is open, and
/// the CLI must be able to get in between saves.
async fn handle(db_path: &Path, message: &[u8]) -> Result<Value, Error> {
    let request: Request = serde_json::from_slice(message)
        .map_err(|err| Error::InvalidNote(format!("bad request: {err}")))?;
    match request {
        Request::Save { note } => {
            let note = Note::parse(note)?;
            let outcome = Store::open(db_path).await?.save(&note).await?;
            Ok(json!({
                "ok": true,
                "duplicate": outcome.saved == Saved::Duplicate,
                "site": note.site(),
                "pending": outcome.pending_for_site,
            }))
        }
    }
}

fn failure(err: &dyn std::fmt::Display) -> Value {
    json!({ "ok": false, "error": err.to_string() })
}

/// `None` at a clean end of input, which is how Chrome ends the session.
fn read_message(input: &mut impl Read) -> Result<Option<Vec<u8>>, Error> {
    let mut header = [0u8; 4];
    match input.read_exact(&mut header) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(err) => return Err(err.into()),
    }
    let len = u32::from_ne_bytes(header);
    if len > MAX_MESSAGE_BYTES {
        return Err(Error::InvalidNote(format!(
            "message of {len} bytes exceeds {MAX_MESSAGE_BYTES}"
        )));
    }
    let mut message = vec![0u8; len as usize];
    input.read_exact(&mut message)?;
    Ok(Some(message))
}

fn write_message(output: &mut impl Write, value: &Value) -> io::Result<()> {
    let body = value.to_string();
    let len = u32::try_from(body.len()).map_err(io::Error::other)?;
    output.write_all(&len.to_ne_bytes())?;
    output.write_all(body.as_bytes())?;
    output.flush()
}

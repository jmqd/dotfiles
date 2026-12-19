//! The secret that signs the page in.
//!
//! The page can read transcripts and type into running sessions, so being on
//! this machine is not enough to use it: a caller must show the token kept in
//! the state directory, which only the user can read.

use std::fs::{DirBuilder, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use sha2::{Digest, Sha256};

static TICKET_REDEEM_LOCK: Mutex<()> = Mutex::new(());

const FILE: &str = "token";
const TICKET_FILE: &str = "login.ticket";
/// Random bytes in a token or ticket, written as twice as many hex digits.
const BYTES: usize = 32;
/// How long a ticket can be used. A browser shows it within a second or two
/// of being started.
const TICKET_TTL: Duration = Duration::from_secs(120);
/// Start of the path at which the daemon takes a ticket; the rest is the
/// ticket.
pub const TICKET_PATH: &str = "/login/";

fn random_hex() -> io::Result<String> {
    let mut random = [0_u8; BYTES];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut random)?;
    Ok(random.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// The state directory, readable only by the user when it is made here.
fn private_dir(state_dir: &Path) -> io::Result<()> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(state_dir)
}

fn digest(text: &str) -> [u8; 32] {
    Sha256::digest(text.as_bytes()).into()
}

/// A sign-in that works once and for a short time, for the browser that
/// `switchboard open` starts. That browser is not given the token: what a
/// program is started with shows among its arguments, which every user of
/// the machine can read for as long as it runs.
pub struct Ticket(String);

impl Ticket {
    /// Makes the one ticket of `state_dir`, replacing any not yet used.
    pub fn issue(state_dir: &Path) -> io::Result<Ticket> {
        private_dir(state_dir)?;
        let text = random_hex()?;
        let fresh = state_dir.join(format!("{TICKET_FILE}.{}", std::process::id()));
        drop(std::fs::remove_file(&fresh));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&fresh)?;
        file.write_all(text.as_bytes())?;
        drop(file);
        // Renamed into place, so the daemon never reads half a ticket.
        std::fs::rename(&fresh, state_dir.join(TICKET_FILE))?;
        Ok(Ticket(text))
    }

    /// The address at which the daemon on `port` takes this ticket. It is
    /// made of the program's own host name, a port and hex digits, so it
    /// can be written into a page's script as it is.
    pub fn address(&self, host_name: &'static str, port: u16) -> String {
        format!("http://{host_name}:{port}{TICKET_PATH}{}", self.0)
    }

    /// Whether `shown` is the ticket of `state_dir` and still in time. A
    /// ticket that is accepted or has run out is used up; a wrong guess
    /// leaves it for the browser it was made for.
    pub fn redeem(state_dir: &Path, shown: &str) -> bool {
        let _guard = TICKET_REDEEM_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let path = state_dir.join(TICKET_FILE);

        let Ok(mut file) = File::open(&path) else {
            return false;
        };

        let Ok(meta) = file.metadata() else {
            return false;
        };

        let mut issued = String::new();

        if file.read_to_string(&mut issued).is_err() {
            return false;
        }

        let same_inode = || {
            std::fs::metadata(&path)
                .is_ok_and(|cur| cur.dev() == meta.dev() && cur.ino() == meta.ino())
        };
        let in_time = meta
            .modified()
            .is_ok_and(|at| at.elapsed().is_ok_and(|age| age <= TICKET_TTL));
        if !in_time {
            if same_inode() {
                drop(std::fs::remove_file(&path));
            }

            return false;
        }
        // Digests are compared, as for the token.
        if digest(issued.trim()) != digest(shown) {
            return false;
        }

        // Check inode before unlinking so a newly issued ticket that replaced
        // this one concurrently is never deleted on our behalf.
        if !same_inode() {
            return false;
        }

        std::fs::remove_file(&path).is_ok()
    }
}

pub struct Token {
    text: String,
    digest: [u8; 32],
}

impl Token {
    /// The token kept in `state_dir`, made on first use.
    pub fn load_or_create(state_dir: &Path) -> io::Result<Token> {
        private_dir(state_dir)?;
        let path = state_dir.join(FILE);
        if !path.exists() {
            let fresh = state_dir.join(format!("{FILE}.{}", std::process::id()));
            drop(std::fs::remove_file(&fresh));
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&fresh)?;
            let text = random_hex()?;
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
            // A link appears whole or not at all, and fails when the daemon
            // or `login-url` made the token first; then theirs is the token.
            let linked = std::fs::hard_link(&fresh, &path);
            std::fs::remove_file(&fresh)?;
            match linked {
                Err(err) if err.kind() != io::ErrorKind::AlreadyExists => return Err(err),
                Ok(()) | Err(_) => {}
            }
        }
        let text = std::fs::read_to_string(&path)?.trim().to_owned();
        if text.len() != BYTES * 2 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(io::Error::other(format!(
                "{} does not hold a token; move it away to make a new one",
                path.display()
            )));
        }
        Ok(Token {
            digest: digest(&text),
            text,
        })
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// Whether `candidate` is the token. Digests are compared, so how long
    /// the comparison takes says nothing about the token.
    pub fn matches(&self, candidate: &str) -> bool {
        let digest: [u8; 32] = Sha256::digest(candidate.as_bytes()).into();
        digest == self.digest
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn the_token_is_made_once_and_is_private_to_its_owner() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        let first = Token::load_or_create(&state).unwrap();
        let again = Token::load_or_create(&state).unwrap();
        assert_eq!(first.as_str(), again.as_str());
        assert_eq!(first.as_str().len(), 64);
        assert!(again.matches(first.as_str()));
        assert!(!again.matches(""));
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&state.join(FILE)), 0o600);
        assert_eq!(mode(&state), 0o700);
    }

    #[test]
    fn a_file_that_is_not_a_token_is_an_error_not_a_new_token() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(FILE), "hunter2").unwrap();
        assert!(Token::load_or_create(dir.path()).is_err());
    }
}

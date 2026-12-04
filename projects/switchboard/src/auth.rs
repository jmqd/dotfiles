//! The secret that signs the page in.
//!
//! The page can read transcripts and type into running sessions, so being on
//! this machine is not enough to use it: a caller must show the token kept in
//! the state directory, which only the user can read.

use std::fs::{DirBuilder, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::Path;

use sha2::{Digest, Sha256};

const FILE: &str = "token";
/// Random bytes in a token, written as twice as many hex digits.
const BYTES: usize = 32;

pub struct Token {
    text: String,
    digest: [u8; 32],
}

impl Token {
    /// The token kept in `state_dir`, made on first use.
    pub fn load_or_create(state_dir: &Path) -> io::Result<Token> {
        // The mode applies only to a directory created here.
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(state_dir)?;
        let path = state_dir.join(FILE);
        if !path.exists() {
            let fresh = state_dir.join(format!("{FILE}.{}", std::process::id()));
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&fresh)?;
            let mut random = [0_u8; BYTES];
            std::fs::File::open("/dev/urandom")?.read_exact(&mut random)?;
            let text: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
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
            digest: Sha256::digest(text.as_bytes()).into(),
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

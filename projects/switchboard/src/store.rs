//! The daemon's own database: transcript facts and looked-up objects.
//!
//! Turso locks the file for as long as a process has it open, so one
//! switchboard process owns a state directory at a time.

use std::fmt;
use std::path::Path;

use turso::transaction::TransactionBehavior;
use turso::{Builder, Connection, Database};

use crate::github::Resolution;
use crate::object::ObjectKey;
use crate::transcript::{FACTS_VERSION, Facts};

/// Schema steps in order; `PRAGMA user_version` counts the ones applied.
const MIGRATIONS: [&str; 3] = [
    "
CREATE TABLE transcripts (
    path          TEXT PRIMARY KEY,
    facts_version INTEGER NOT NULL,
    facts         TEXT NOT NULL
);
CREATE TABLE objects (
    key        TEXT PRIMARY KEY,
    fetched_at INTEGER NOT NULL,
    resolution TEXT NOT NULL
);
",
    "
CREATE TABLE branches (
    session_id TEXT PRIMARY KEY,
    branch     TEXT NOT NULL
);
",
    "
CREATE TABLE model_replies (
    digest TEXT PRIMARY KEY,
    reply  TEXT NOT NULL
);
",
];
const SCHEMA_VERSION: i64 = MIGRATIONS.len() as i64;

/// Turso reports a held file lock only as a generic error with this text.
const LOCKED_MESSAGE: &str = "File is locked by another process";

#[derive(Debug)]
pub enum Error {
    Db(turso::Error),
    Io(std::io::Error),
    /// Another switchboard process has this state directory open.
    Locked,
    /// The database was created by a newer version of this tool.
    UnsupportedSchema(i64),
    /// A stored row does not have the shape this tool writes.
    Corrupt(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Db(err) => write!(f, "database error: {err}"),
            Error::Io(err) => write!(f, "{err}"),
            Error::Locked => write!(
                f,
                "another switchboard process has the database open; \
                 ask it over HTTP or pass a different --state-dir"
            ),
            Error::UnsupportedSchema(version) => write!(
                f,
                "database schema version {version} is newer than this tool supports ({SCHEMA_VERSION})"
            ),
            Error::Corrupt(reason) => write!(f, "corrupt database row: {reason}"),
        }
    }
}

impl From<turso::Error> for Error {
    fn from(err: turso::Error) -> Self {
        Error::Db(err)
    }
}

impl From<std::io::Error> for Error {
    fn from(err: std::io::Error) -> Self {
        Error::Io(err)
    }
}

pub struct Store {
    conn: Connection,
    _db: Database,
}

/// A looked-up object and when it was looked up, in Unix seconds.
pub struct StoredResolution {
    pub key: ObjectKey,
    pub fetched_at: i64,
    pub resolution: Resolution,
}

impl Store {
    pub async fn open(path: &Path) -> Result<Store, Error> {
        if let Some(parent) = path.parent() {
            use std::os::unix::fs::DirBuilderExt;
            // Facts name private repositories and file paths. The mode applies
            // only to directories created here, never to one that exists.
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(parent)?;
        }
        let utf8 = path.to_str().ok_or_else(|| {
            Error::Io(std::io::Error::other(format!(
                "database path is not UTF-8: {}",
                path.display()
            )))
        })?;
        let db = match Builder::new_local(utf8).build().await {
            Err(turso::Error::Error(message)) if message.contains(LOCKED_MESSAGE) => {
                return Err(Error::Locked);
            }
            result => result?,
        };
        let mut conn = db.connect()?;
        migrate(&mut conn).await?;
        // The directory may be one the user already had; the files are ours.
        for file in [path.to_owned(), path.with_extension("db-wal")] {
            use std::os::unix::fs::PermissionsExt;
            if file.exists() {
                std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600))?;
            }
        }
        Ok(Store { conn, _db: db })
    }

    /// Facts stored for a transcript. Facts written by another version of the
    /// extraction rules are treated as absent, so the transcript is rescanned.
    pub async fn facts(&self, path: &str) -> Result<Option<Facts>, Error> {
        let mut rows = self
            .conn
            .query(
                "SELECT facts FROM transcripts WHERE path = ?1 AND facts_version = ?2",
                (path, FACTS_VERSION),
            )
            .await?;
        let Some(row) = rows.next().await? else {
            return Ok(None);
        };
        let json: String = row.get(0)?;
        Ok(serde_json::from_str(&json).ok())
    }

    pub async fn put_facts(&self, path: &str, facts: &Facts) -> Result<(), Error> {
        let json = to_json(facts)?;
        self.conn
            .execute(
                "INSERT INTO transcripts (path, facts_version, facts) VALUES (?1, ?2, ?3)
                 ON CONFLICT (path) DO UPDATE SET
                     facts_version = excluded.facts_version, facts = excluded.facts",
                (path, FACTS_VERSION, json),
            )
            .await?;
        Ok(())
    }

    /// Drops facts of transcripts that no longer exist.
    pub async fn forget_deleted_transcripts(&self) -> Result<(), Error> {
        let mut rows = self.conn.query("SELECT path FROM transcripts", ()).await?;
        let mut gone = Vec::new();
        while let Some(row) = rows.next().await? {
            let path: String = row.get(0)?;
            if !Path::new(&path).exists() {
                gone.push(path);
            }
        }
        drop(rows);
        for path in gone {
            self.conn
                .execute("DELETE FROM transcripts WHERE path = ?1", (path,))
                .await?;
        }
        Ok(())
    }

    pub async fn resolutions(&self) -> Result<Vec<StoredResolution>, Error> {
        let mut rows = self
            .conn
            .query("SELECT key, fetched_at, resolution FROM objects", ())
            .await?;
        let mut stored = Vec::new();
        while let Some(row) = rows.next().await? {
            let key: String = row.get(0)?;
            let resolution: String = row.get(2)?;
            // A row another version wrote in a shape this one cannot read is
            // skipped; the object is looked up again.
            if let (Ok(key), Ok(resolution)) = (
                serde_json::from_str(&key),
                serde_json::from_str(&resolution),
            ) {
                stored.push(StoredResolution {
                    key,
                    fetched_at: row.get(1)?,
                    resolution,
                });
            }
        }
        Ok(stored)
    }

    pub async fn put_resolution(&self, stored: &StoredResolution) -> Result<(), Error> {
        self.conn
            .execute(
                "INSERT INTO objects (key, fetched_at, resolution) VALUES (?1, ?2, ?3)
                 ON CONFLICT (key) DO UPDATE SET
                     fetched_at = excluded.fetched_at, resolution = excluded.resolution",
                (
                    to_json(&stored.key)?,
                    stored.fetched_at,
                    to_json(&stored.resolution)?,
                ),
            )
            .await?;
        Ok(())
    }

    /// The git branch each session was last seen working on.
    pub async fn branches(&self) -> Result<Vec<(String, String)>, Error> {
        let mut rows = self
            .conn
            .query("SELECT session_id, branch FROM branches", ())
            .await?;
        let mut branches = Vec::new();
        while let Some(row) = rows.next().await? {
            branches.push((row.get(0)?, row.get(1)?));
        }
        Ok(branches)
    }

    pub async fn put_branch(&self, session_id: &str, branch: &str) -> Result<(), Error> {
        self.conn
            .execute(
                "INSERT INTO branches (session_id, branch) VALUES (?1, ?2)
                 ON CONFLICT (session_id) DO UPDATE SET branch = excluded.branch",
                (session_id, branch),
            )
            .await?;
        Ok(())
    }

    /// Model replies by the digest of the question that produced them.
    pub async fn replies(&self) -> Result<Vec<(String, String)>, Error> {
        let mut rows = self
            .conn
            .query("SELECT digest, reply FROM model_replies", ())
            .await?;
        let mut replies = Vec::new();
        while let Some(row) = rows.next().await? {
            replies.push((row.get(0)?, row.get(1)?));
        }
        Ok(replies)
    }

    pub async fn put_reply(&self, digest: &str, reply: &str) -> Result<(), Error> {
        self.conn
            .execute(
                "INSERT INTO model_replies (digest, reply) VALUES (?1, ?2)
                 ON CONFLICT (digest) DO UPDATE SET reply = excluded.reply",
                (digest, reply),
            )
            .await?;
        Ok(())
    }
}

fn to_json<T: serde::Serialize>(value: &T) -> Result<String, Error> {
    serde_json::to_string(value).map_err(|err| Error::Corrupt(err.to_string()))
}

async fn migrate(conn: &mut Connection) -> Result<(), Error> {
    // One transaction, so a crash cannot leave a schema without its version.
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let mut rows = tx.query("PRAGMA user_version", ()).await?;
    let version: i64 = match rows.next().await? {
        Some(row) => row.get(0)?,
        None => return Err(Error::Corrupt("PRAGMA user_version returned no row".into())),
    };
    drop(rows);
    let applied = usize::try_from(version)
        .ok()
        .filter(|applied| *applied <= MIGRATIONS.len())
        .ok_or(Error::UnsupportedSchema(version))?;
    for step in &MIGRATIONS[applied..] {
        tx.execute_batch(step).await?;
    }
    if applied < MIGRATIONS.len() {
        tx.execute(&format!("PRAGMA user_version = {SCHEMA_VERSION}"), ())
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

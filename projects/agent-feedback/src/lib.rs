//! Turso store shared by the Chrome native messaging host, which writes notes,
//! and the `agent-feedback` CLI, which reads and consumes them.
//!
//! Turso locks the database file for the whole time a process has it open, so
//! the host and the CLI each open, do one operation, and close. A process that
//! finds the file locked waits up to [`LOCK_WAIT`] before giving up. Turso's
//! multi-process mode is experimental and has open data-loss bugs, so this
//! store does not use it.

use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Map, Value};
use turso::transaction::TransactionBehavior;
use turso::{Builder, Connection, Database, Row};
use url::Url;

/// Format tag of the JSON document printed by `list` and `take`.
pub const EXPORT_FORMAT: &str = "agent-feedback/v2";

/// How long to wait for another process to close the database.
pub const LOCK_WAIT: Duration = Duration::from_secs(5);

const SCHEMA_VERSION: i64 = 1;

const SCHEMA: &str = "
CREATE TABLE notes (
    seq         INTEGER PRIMARY KEY,
    id          TEXT NOT NULL UNIQUE,
    site        TEXT NOT NULL,
    url         TEXT NOT NULL,
    feedback    TEXT NOT NULL,
    created_at  TEXT NOT NULL,
    received_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    consumed_at TEXT,
    note_json   TEXT NOT NULL
);
CREATE INDEX notes_pending ON notes (site, seq) WHERE consumed_at IS NULL;
";

#[derive(Debug)]
pub enum Error {
    Db(turso::Error),
    Io(std::io::Error),
    /// Another process kept the database open for longer than [`LOCK_WAIT`].
    Locked,
    /// The database was created by a newer version of this tool.
    UnsupportedSchema(i64),
    NoHomeDirectory,
    NonUtf8Path(PathBuf),
    InvalidNote(String),
    /// A stored row does not have the shape this tool writes.
    CorruptRow(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Db(err) => write!(f, "database error: {err}"),
            Error::Io(err) => write!(f, "{err}"),
            Error::Locked => write!(
                f,
                "database stayed locked by another agent-feedback process for {}s; try again",
                LOCK_WAIT.as_secs()
            ),
            Error::UnsupportedSchema(version) => write!(
                f,
                "database schema version {version} is newer than this tool supports ({SCHEMA_VERSION})"
            ),
            Error::NoHomeDirectory => write!(f, "cannot locate the home directory"),
            Error::NonUtf8Path(path) => {
                write!(f, "database path is not UTF-8: {}", path.display())
            }
            Error::InvalidNote(reason) => write!(f, "invalid note: {reason}"),
            Error::CorruptRow(reason) => write!(f, "corrupt stored note: {reason}"),
        }
    }
}

impl std::error::Error for Error {}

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

/// `$HOME/.local/share/agent-feedback/feedback.db`.
///
/// Chrome starts the host without the login shell's environment, so the path
/// depends only on HOME; XDG variables would split the host and CLI apart.
pub fn default_db_path() -> Result<PathBuf, Error> {
    let home = std::env::home_dir().ok_or(Error::NoHomeDirectory)?;
    Ok(home.join(".local/share/agent-feedback/feedback.db"))
}

/// A note received from the extension. The object is kept verbatim for export;
/// the parsed fields are the ones the store indexes on.
#[derive(Debug)]
pub struct Note {
    id: String,
    site: String,
    url: String,
    feedback: String,
    created_at: String,
    raw: Map<String, Value>,
}

impl Note {
    pub fn parse(value: Value) -> Result<Self, Error> {
        let Value::Object(raw) = value else {
            return Err(Error::InvalidNote("expected a JSON object".into()));
        };
        let field = |name: &str| -> Result<String, Error> {
            match raw.get(name) {
                Some(Value::String(text)) if !text.trim().is_empty() => Ok(text.clone()),
                _ => Err(Error::InvalidNote(format!(
                    "`{name}` must be a non-empty string"
                ))),
            }
        };
        let id = field("id")?;
        let url = field("url")?;
        let feedback = field("feedback")?;
        let created_at = field("created_at")?;
        let parsed = Url::parse(&url).map_err(|err| Error::InvalidNote(format!("`url`: {err}")))?;
        Ok(Note {
            id,
            site: site_of(&parsed),
            url,
            feedback,
            created_at,
            raw,
        })
    }

    pub fn site(&self) -> &str {
        &self.site
    }
}

/// The page origin, or for opaque origins such as `file:` the URL without
/// query and fragment, so notes on different local files stay apart.
fn site_of(url: &Url) -> String {
    let origin = url.origin();
    if origin.is_tuple() {
        return origin.ascii_serialization();
    }
    let mut page = url.clone();
    page.set_query(None);
    page.set_fragment(None);
    page.into()
}

#[derive(Debug, PartialEq, Eq)]
pub enum Saved {
    New,
    /// A note with this id was already stored; the extension resent it.
    Duplicate,
}

#[derive(Debug)]
pub struct SaveOutcome {
    pub saved: Saved,
    pub pending_for_site: u64,
}

#[derive(Debug)]
pub struct SiteCount {
    pub site: String,
    pub pending: u64,
}

/// Which notes `list` and `take` select.
#[derive(Debug, Clone, Copy)]
pub struct Selection<'a> {
    /// `None` selects every site.
    pub site: Option<&'a str>,
    pub include_consumed: bool,
}

#[derive(Debug)]
pub struct StoredNote {
    seq: i64,
    site: String,
    consumed_at: Option<String>,
    note: Map<String, Value>,
}

impl StoredNote {
    /// Reads the columns `seq, site, consumed_at, note_json`.
    fn from_row(row: &Row) -> Result<Self, Error> {
        let json: String = row.get(3)?;
        let note = serde_json::from_str(&json).map_err(|err| Error::CorruptRow(err.to_string()))?;
        Ok(StoredNote {
            seq: row.get(0)?,
            site: row.get(1)?,
            consumed_at: row.get(2)?,
            note,
        })
    }

    fn into_json(self) -> Value {
        let mut note = self.note;
        note.insert("site".into(), Value::String(self.site));
        if let Some(at) = self.consumed_at {
            note.insert("consumed_at".into(), Value::String(at));
        }
        Value::Object(note)
    }
}

/// The JSON document handed to an agent.
pub fn export(site: Option<&str>, notes: Vec<StoredNote>) -> Value {
    serde_json::json!({
        "format": EXPORT_FORMAT,
        "site": site,
        "count": notes.len(),
        "notes": notes.into_iter().map(StoredNote::into_json).collect::<Vec<_>>(),
    })
}

/// An open database. Holds Turso's file lock until dropped, so keep it for
/// one operation only.
pub struct Store {
    conn: Connection,
    _db: Database,
}

impl Store {
    pub async fn open(path: &Path) -> Result<Self, Error> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let utf8 = path
            .to_str()
            .ok_or_else(|| Error::NonUtf8Path(path.to_owned()))?;
        let db = open_waiting_for_lock(utf8).await?;
        let mut conn = db.connect()?;
        migrate(&mut conn).await?;
        Ok(Store { conn, _db: db })
    }

    pub async fn save(&mut self, note: &Note) -> Result<SaveOutcome, Error> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;
        let inserted = tx
            .execute(
                "INSERT INTO notes (id, site, url, feedback, created_at, note_json)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT (id) DO NOTHING",
                (
                    note.id.as_str(),
                    note.site.as_str(),
                    note.url.as_str(),
                    note.feedback.as_str(),
                    note.created_at.as_str(),
                    Value::Object(note.raw.clone()).to_string(),
                ),
            )
            .await?;
        let mut rows = tx
            .query(
                "SELECT count(*) FROM notes WHERE site = ?1 AND consumed_at IS NULL",
                (note.site.as_str(),),
            )
            .await?;
        let pending_for_site = match rows.next().await? {
            Some(row) => count(&row, 0)?,
            None => return Err(Error::CorruptRow("count(*) returned no row".into())),
        };
        drop(rows);
        tx.commit().await?;
        Ok(SaveOutcome {
            saved: if inserted == 1 {
                Saved::New
            } else {
                Saved::Duplicate
            },
            pending_for_site,
        })
    }

    pub async fn sites(&self) -> Result<Vec<SiteCount>, Error> {
        let mut rows = self
            .conn
            .query(
                "SELECT site, count(*) FROM notes WHERE consumed_at IS NULL
                 GROUP BY site ORDER BY site",
                (),
            )
            .await?;
        let mut sites = Vec::new();
        while let Some(row) = rows.next().await? {
            sites.push(SiteCount {
                site: row.get(0)?,
                pending: count(&row, 1)?,
            });
        }
        Ok(sites)
    }

    pub async fn list(&self, selection: Selection<'_>) -> Result<Vec<StoredNote>, Error> {
        select(&self.conn, selection).await
    }

    /// Marks exactly these notes consumed; notes saved since they were read
    /// stay pending.
    async fn mark_consumed(&mut self, seqs: &[i64]) -> Result<(), Error> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;
        let mut update = tx
            .prepare(
                "UPDATE notes SET consumed_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
                 WHERE seq = ?1 AND consumed_at IS NULL",
            )
            .await?;
        for &seq in seqs {
            update.execute((seq,)).await?;
        }
        drop(update);
        tx.commit().await?;
        Ok(())
    }
}

/// Hands pending notes to `emit`, then marks them consumed. The database is
/// closed while `emit` runs, so a slow reader such as a pager does not lock
/// out browser saves. A failed emit leaves every note pending; two
/// overlapping takes may both emit a note, but none is lost.
pub async fn take<T>(
    path: &Path,
    site: Option<&str>,
    emit: impl FnOnce(Vec<StoredNote>) -> Result<T, Error>,
) -> Result<T, Error> {
    let notes = Store::open(path)
        .await?
        .list(Selection {
            site,
            include_consumed: false,
        })
        .await?;
    let seqs: Vec<i64> = notes.iter().map(|note| note.seq).collect();
    let result = emit(notes)?;
    Store::open(path).await?.mark_consumed(&seqs).await?;
    Ok(result)
}

/// Turso reports a held file lock only as a generic error with this text.
const LOCKED_MESSAGE: &str = "File is locked by another process";

async fn open_waiting_for_lock(path: &str) -> Result<Database, Error> {
    let deadline = Instant::now() + LOCK_WAIT;
    let mut delay = Duration::from_millis(10);
    loop {
        match Builder::new_local(path).build().await {
            Err(turso::Error::Error(message)) if message.contains(LOCKED_MESSAGE) => {
                if Instant::now() + delay > deadline {
                    return Err(Error::Locked);
                }
                // Blocking is fine: each process does one operation and
                // has nothing else to run meanwhile.
                std::thread::sleep(delay);
                delay = (delay * 2).min(Duration::from_millis(200));
            }
            result => return Ok(result?),
        }
    }
}

async fn select(conn: &Connection, selection: Selection<'_>) -> Result<Vec<StoredNote>, Error> {
    let mut rows = conn
        .query(
            "SELECT seq, site, consumed_at, note_json FROM notes
             WHERE (?1 IS NULL OR site = ?1) AND (?2 OR consumed_at IS NULL)
             ORDER BY seq",
            (selection.site, selection.include_consumed),
        )
        .await?;
    let mut notes = Vec::new();
    while let Some(row) = rows.next().await? {
        notes.push(StoredNote::from_row(&row)?);
    }
    Ok(notes)
}

fn count(row: &Row, idx: usize) -> Result<u64, Error> {
    let n: i64 = row.get(idx)?;
    u64::try_from(n).map_err(|_| Error::CorruptRow(format!("negative count {n}")))
}

async fn migrate(conn: &mut Connection) -> Result<(), Error> {
    // One transaction, so a crash cannot leave a schema without its version.
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let mut rows = tx.query("PRAGMA user_version", ()).await?;
    let version: i64 = match rows.next().await? {
        Some(row) => row.get(0)?,
        None => {
            return Err(Error::CorruptRow(
                "PRAGMA user_version returned no row".into(),
            ));
        }
    };
    drop(rows);
    match version {
        0 => {
            tx.execute_batch(SCHEMA).await?;
            tx.execute(&format!("PRAGMA user_version = {SCHEMA_VERSION}"), ())
                .await?;
        }
        SCHEMA_VERSION => {}
        newer => return Err(Error::UnsupportedSchema(newer)),
    }
    tx.commit().await?;
    Ok(())
}

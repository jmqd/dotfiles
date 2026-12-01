//! SQLite store shared by the Chrome native messaging host, which writes
//! notes, and the `agent-feedback` CLI, which reads and consumes them.

use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, Row, TransactionBehavior, params};
use serde_json::{Map, Value};
use url::Url;

/// Native messaging host name; must match the extension and the host manifest.
pub const HOST_NAME: &str = "com.jmq.agent_feedback";

/// Format tag of the JSON document printed by `list` and `take`.
pub const EXPORT_FORMAT: &str = "agent-feedback/v2";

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
    Db(rusqlite::Error),
    Io(std::io::Error),
    /// The database was created by a newer version of this tool.
    UnsupportedSchema(i64),
    NoHomeDirectory,
    InvalidNote(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Db(err) => write!(f, "database error: {err}"),
            Error::Io(err) => write!(f, "{err}"),
            Error::UnsupportedSchema(version) => write!(
                f,
                "database schema version {version} is newer than this tool supports ({SCHEMA_VERSION})"
            ),
            Error::NoHomeDirectory => write!(f, "cannot locate the home directory"),
            Error::InvalidNote(reason) => write!(f, "invalid note: {reason}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<rusqlite::Error> for Error {
    fn from(err: rusqlite::Error) -> Self {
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
    site: String,
    consumed_at: Option<String>,
    note: Map<String, Value>,
}

impl StoredNote {
    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        let json: String = row.get("note_json")?;
        let note = serde_json::from_str(&json).map_err(|err| {
            rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(err))
        })?;
        Ok(StoredNote {
            site: row.get("site")?,
            consumed_at: row.get("consumed_at")?,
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

pub struct Store {
    conn: Connection,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self, Error> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut conn = Connection::open(path)?;
        // The host and CLI run as separate processes; WAL lets the CLI read
        // while Chrome writes, and the timeout covers a concurrent `take`.
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        migrate(&mut conn)?;
        Ok(Store { conn })
    }

    pub fn save(&mut self, note: &Note) -> Result<SaveOutcome, Error> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let inserted = tx.execute(
            "INSERT INTO notes (id, site, url, feedback, created_at, note_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (id) DO NOTHING",
            params![
                note.id,
                note.site,
                note.url,
                note.feedback,
                note.created_at,
                Value::Object(note.raw.clone()).to_string(),
            ],
        )?;
        let pending_for_site = tx.query_row(
            "SELECT count(*) FROM notes WHERE site = ?1 AND consumed_at IS NULL",
            [&note.site],
            |row| count(row, 0),
        )?;
        tx.commit()?;
        Ok(SaveOutcome {
            saved: if inserted == 1 {
                Saved::New
            } else {
                Saved::Duplicate
            },
            pending_for_site,
        })
    }

    pub fn sites(&self) -> Result<Vec<SiteCount>, Error> {
        let mut stmt = self.conn.prepare(
            "SELECT site, count(*) FROM notes WHERE consumed_at IS NULL
             GROUP BY site ORDER BY site",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(SiteCount {
                site: row.get(0)?,
                pending: count(row, 1)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn list(&self, selection: Selection<'_>) -> Result<Vec<StoredNote>, Error> {
        select(&self.conn, selection)
    }

    /// Hands pending notes to `emit`, then marks them consumed. `emit` runs
    /// inside the write transaction, so a failed emit leaves every note
    /// pending, and no note saved meanwhile is marked without being emitted.
    pub fn take<T>(
        &mut self,
        site: Option<&str>,
        emit: impl FnOnce(Vec<StoredNote>) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let notes = select(
            &tx,
            Selection {
                site,
                include_consumed: false,
            },
        )?;
        let result = emit(notes)?;
        tx.execute(
            "UPDATE notes SET consumed_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
             WHERE consumed_at IS NULL AND (?1 IS NULL OR site = ?1)",
            [site],
        )?;
        tx.commit()?;
        Ok(result)
    }
}

fn select(conn: &Connection, selection: Selection<'_>) -> Result<Vec<StoredNote>, Error> {
    let mut stmt = conn.prepare(
        "SELECT site, consumed_at, note_json FROM notes
         WHERE (?1 IS NULL OR site = ?1) AND (?2 OR consumed_at IS NULL)
         ORDER BY seq",
    )?;
    let rows = stmt.query_map(
        params![selection.site, selection.include_consumed],
        StoredNote::from_row,
    )?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn count(row: &Row<'_>, idx: usize) -> rusqlite::Result<u64> {
    let n: i64 = row.get(idx)?;
    Ok(u64::try_from(n).expect("SQLite count(*) is never negative"))
}

fn migrate(conn: &mut Connection) -> Result<(), Error> {
    // Immediate, so a host and a CLI opening a fresh file at once cannot both
    // create the schema.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version: i64 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
    match version {
        0 => {
            tx.execute_batch(SCHEMA)?;
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        SCHEMA_VERSION => {}
        newer => return Err(Error::UnsupportedSchema(newer)),
    }
    tx.commit()?;
    Ok(())
}

//! The daemon's own database: transcript facts, looked-up objects, session
//! branches and model replies.
//!
//! Every row is derived and can be made again, so each carries what is needed
//! to tell when it has gone stale. Times are Unix seconds.
//!
//! - `created_at`: when the row was first written. Empty on rows written
//!   before the column existed.
//! - `refreshed_at` (`fetched_at` for objects): when its content was last
//!   written.
//! - `used_at`: when a build last needed the row, to within a day.
//! - `session_id`: the session a transcript or a model reply belongs to.
//!   Empty on a reply that concerns several sessions, and on rows written
//!   before the column existed until they are next written or used.
//!
//! Turso locks the file for as long as a process has it open, so one
//! switchboard process owns a state directory at a time.

use std::collections::HashSet;
use std::fmt;
use std::path::Path;

use serde::{Deserialize, Serialize};
use turso::transaction::{Transaction, TransactionBehavior};
use turso::{Builder, Connection, Database};

use crate::github::Resolution;
use crate::object::{KindHint, ObjectKey};
use crate::relate::OverlapSessions;
use crate::transcript::{FACTS_VERSION, Facts};

/// Schema steps in order; `PRAGMA user_version` counts the ones applied.
/// `{now}` in a step stands for the time it is applied.
const MIGRATIONS: [&str; 10] = [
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
    // Rows that exist are taken as used now: they get the full retention
    // before anything may remove them.
    "
ALTER TABLE transcripts ADD COLUMN session_id TEXT;
ALTER TABLE transcripts ADD COLUMN created_at INTEGER;
ALTER TABLE transcripts ADD COLUMN refreshed_at INTEGER;
ALTER TABLE transcripts ADD COLUMN used_at INTEGER;
ALTER TABLE objects ADD COLUMN created_at INTEGER;
ALTER TABLE objects ADD COLUMN used_at INTEGER;
ALTER TABLE branches ADD COLUMN created_at INTEGER;
ALTER TABLE branches ADD COLUMN refreshed_at INTEGER;
ALTER TABLE branches ADD COLUMN used_at INTEGER;
ALTER TABLE model_replies ADD COLUMN task TEXT;
ALTER TABLE model_replies ADD COLUMN session_id TEXT;
ALTER TABLE model_replies ADD COLUMN created_at INTEGER;
ALTER TABLE model_replies ADD COLUMN used_at INTEGER;
UPDATE transcripts SET used_at = {now};
UPDATE objects SET used_at = {now};
UPDATE branches SET used_at = {now};
UPDATE model_replies SET used_at = {now};
",
    "
CREATE TABLE pinned_edges (
    session_id TEXT NOT NULL,
    key        TEXT NOT NULL,
    hint       TEXT,
    note       TEXT,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (session_id, key)
);
CREATE TABLE muted_overlaps (
    session_a  TEXT NOT NULL,
    session_b  TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (session_a, session_b)
);
CREATE TABLE superseded_sessions (
    donor_id    TEXT PRIMARY KEY,
    survivor_id TEXT NOT NULL,
    created_at  INTEGER NOT NULL
);
",
    "
CREATE TABLE projects (
    id         TEXT PRIMARY KEY,
    name       TEXT NOT NULL,
    hue        TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE TABLE durable_workstreams (
    id         TEXT PRIMARY KEY,
    project_id TEXT,
    name       TEXT NOT NULL,
    status     TEXT NOT NULL,
    summary    TEXT,
    decisions  TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE TABLE workstream_sessions (
    session_id    TEXT PRIMARY KEY,
    workstream_id TEXT NOT NULL,
    created_at    INTEGER NOT NULL
);
CREATE TABLE triage_states (
    item_key     TEXT PRIMARY KEY,
    disposition  TEXT NOT NULL,
    state_digest TEXT NOT NULL,
    updated_at   INTEGER NOT NULL
);
CREATE TABLE watches (
    id         TEXT PRIMARY KEY,
    record     TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE TABLE watch_events (
    id         TEXT PRIMARY KEY,
    watch_id   TEXT NOT NULL,
    fired_at   INTEGER NOT NULL,
    record     TEXT NOT NULL
);
",
    "
CREATE TABLE node_edges (
    a_uri      TEXT NOT NULL,
    b_uri      TEXT NOT NULL,
    kind       TEXT NOT NULL,
    note       TEXT,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (a_uri, b_uri, kind)
);
CREATE INDEX IF NOT EXISTS idx_watch_events_fired ON watch_events (fired_at DESC, id);
",
    // One row for each change that was read, named by `leverage::Subject::id`.
    "
CREATE TABLE leverage_readings (
    id         TEXT PRIMARY KEY,
    record     TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);
",
    // When each alert was first listed, in Unix milliseconds, so a restart
    // does not make standing alerts new; `listed_at` (seconds) ages them out.
    // `published` holds the `generated_at` of the latest graph handed out,
    // which no alert first listed after it may be dated at or before.
    "
CREATE TABLE alerts (
    key         TEXT PRIMARY KEY,
    first_at_ms INTEGER NOT NULL,
    listed_at   INTEGER NOT NULL
);
CREATE TABLE published (
    id              INTEGER PRIMARY KEY CHECK (id = 1),
    generated_at_ms INTEGER NOT NULL
);
",
    // An overlap may hold more than two sessions; a mute holds the sorted
    // ids of the ones it hides, as a JSON array. A pair was stored sorted.
    // Offline `act mute-overlap` did not check ids before 844cc13; a pair
    // with an id that is not a well-formed session id names no overlap that
    // can be muted, so it is left behind.
    "
CREATE TABLE overlap_mutes (
    sessions   TEXT PRIMARY KEY,
    created_at INTEGER NOT NULL
);
INSERT INTO overlap_mutes (sessions, created_at)
    SELECT json_array(session_a, session_b), created_at FROM muted_overlaps
    WHERE session_a < session_b
      AND length(session_a) <= 128 AND session_a NOT GLOB '*[^A-Za-z0-9_:-]*'
      AND length(session_b) <= 128 AND session_b NOT GLOB '*[^A-Za-z0-9_:-]*';
DROP TABLE muted_overlaps;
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

/// An object explicitly pinned to a session by the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PinnedEdge {
    pub session_id: String,
    pub key: ObjectKey,
    pub hint: Option<KindHint>,
    pub note: Option<String>,
}

/// A manual bidirectional edge connecting any two Switchboard node URIs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeEdgeRecord {
    pub a_uri: String,
    pub b_uri: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub created_at: i64,
}

/// A durable top-level project grouping workstreams.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectRecord {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hue: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkstreamStatus {
    #[default]
    Active,
    Parked,
    Done,
}

impl WorkstreamStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            WorkstreamStatus::Active => "active",
            WorkstreamStatus::Parked => "parked",
            WorkstreamStatus::Done => "done",
        }
    }

    pub fn parse(raw: &str) -> WorkstreamStatus {
        match raw {
            "parked" => WorkstreamStatus::Parked,
            "done" => WorkstreamStatus::Done,
            _ => WorkstreamStatus::Active,
        }
    }
}

/// A durable workstream stored across session lifetimes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DurableWorkstream {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub name: String,
    pub status: WorkstreamStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decisions: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TriageDisposition {
    Seen,
    Snoozed,
}

impl TriageDisposition {
    pub fn as_str(self) -> &'static str {
        match self {
            TriageDisposition::Seen => "seen",
            TriageDisposition::Snoozed => "snoozed",
        }
    }

    pub fn parse(raw: &str) -> TriageDisposition {
        match raw {
            "snoozed" => TriageDisposition::Snoozed,
            _ => TriageDisposition::Seen,
        }
    }
}

/// An alert as stored: when it was first listed (Unix milliseconds), and
/// when it was last written down as listed (Unix seconds).
#[derive(Debug)]
pub struct StoredAlert {
    pub key: String,
    pub first_at_ms: u64,
    pub listed_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TriageRecord {
    pub item_key: String,
    pub disposition: TriageDisposition,
    pub state_digest: String,
    pub updated_at: i64,
}

/// What a model reply answers.
#[derive(Clone)]
pub struct About {
    /// The kind of question, such as `session-summary`.
    pub task: &'static str,
    /// The session asked about; absent when the question spans sessions.
    pub session_id: Option<String>,
}

/// A row that a build needed.
pub enum Used<'a> {
    /// The transcript at `path`, read for the session `session_id`.
    Transcript {
        path: &'a str,
        session_id: &'a str,
    },
    Object(&'a ObjectKey),
    /// The branch remembered for a session id.
    Branch(&'a str),
    /// The model reply to a question digest.
    Reply(&'a str),
}

/// Rows removed by [`Store::prune`], by table.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Pruned {
    pub transcripts: u64,
    pub objects: u64,
    pub branches: u64,
    pub model_replies: u64,
    pub triage_states: u64,
    pub watch_events: u64,
    pub readings: u64,
}

impl Pruned {
    pub fn total(&self) -> u64 {
        self.transcripts
            + self.objects
            + self.branches
            + self.model_replies
            + self.triage_states
            + self.watch_events
            + self.readings
    }
}

impl Store {
    /// Opens the database at `path`, creating or upgrading it at time `now`.
    pub async fn open(path: &Path, now: i64) -> Result<Store, Error> {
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
        migrate(&mut conn, now).await?;
        // The directory may be one the user already had; the files are ours.
        let mut wal = path.as_os_str().to_owned();
        wal.push("-wal");
        let mut shm = path.as_os_str().to_owned();
        shm.push("-shm");
        for file in [
            path.to_owned(),
            std::path::PathBuf::from(wal),
            std::path::PathBuf::from(shm),
        ] {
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

    /// Stores the facts of the transcript at `path`, read for `session_id`.
    pub async fn put_facts(
        &self,
        path: &str,
        session_id: &str,
        facts: &Facts,
        now: i64,
    ) -> Result<(), Error> {
        let json = to_json(facts)?;
        self.conn
            .execute(
                "INSERT INTO transcripts
                     (path, session_id, facts_version, facts, created_at, refreshed_at, used_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT (path) DO UPDATE SET
                     session_id = excluded.session_id,
                     facts_version = excluded.facts_version, facts = excluded.facts,
                     refreshed_at = excluded.refreshed_at, used_at = excluded.used_at",
                (path, session_id, FACTS_VERSION, json, now, now, now),
            )
            .await?;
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

    /// Stores a lookup. An object is used when it is looked up, so the time
    /// of the lookup is also when it was last used and, if new, created.
    pub async fn put_resolution(&self, stored: &StoredResolution) -> Result<(), Error> {
        self.conn
            .execute(
                "INSERT INTO objects (key, fetched_at, resolution, created_at, used_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (key) DO UPDATE SET
                     fetched_at = excluded.fetched_at, resolution = excluded.resolution,
                     used_at = excluded.used_at",
                (
                    to_json(&stored.key)?,
                    stored.fetched_at,
                    to_json(&stored.resolution)?,
                    stored.fetched_at,
                    stored.fetched_at,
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

    pub async fn put_branch(&self, session_id: &str, branch: &str, now: i64) -> Result<(), Error> {
        self.conn
            .execute(
                "INSERT INTO branches (session_id, branch, created_at, refreshed_at, used_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (session_id) DO UPDATE SET
                     branch = excluded.branch,
                     refreshed_at = excluded.refreshed_at, used_at = excluded.used_at",
                (session_id, branch, now, now, now),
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

    pub async fn pinned_edges(&self) -> Result<Vec<PinnedEdge>, Error> {
        let mut rows = self
            .conn
            .query("SELECT session_id, key, hint, note FROM pinned_edges", ())
            .await?;
        let mut pinned = Vec::new();
        while let Some(row) = rows.next().await? {
            let session_id: String = row.get(0)?;
            let key_raw: String = row.get(1)?;
            let hint_raw: Option<String> = row.get(2)?;
            let note: Option<String> = row.get(3)?;
            if let Ok(key) = serde_json::from_str::<ObjectKey>(&key_raw) {
                let hint = hint_raw
                    .as_deref()
                    .and_then(|h| serde_json::from_str::<KindHint>(h).ok());
                pinned.push(PinnedEdge {
                    session_id,
                    key,
                    hint,
                    note,
                });
            }
        }
        Ok(pinned)
    }

    pub async fn put_pinned_edge(&self, edge: &PinnedEdge, now: i64) -> Result<(), Error> {
        let hint = edge.hint.as_ref().map(to_json).transpose()?;
        self.conn
            .execute(
                "INSERT INTO pinned_edges (session_id, key, hint, note, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (session_id, key) DO UPDATE SET
                     hint = excluded.hint, note = excluded.note",
                (
                    edge.session_id.as_str(),
                    to_json(&edge.key)?,
                    hint,
                    edge.note.as_deref(),
                    now,
                ),
            )
            .await?;
        Ok(())
    }

    pub async fn delete_pinned_edge(
        &self,
        session_id: &str,
        key: &ObjectKey,
    ) -> Result<bool, Error> {
        let removed = self
            .conn
            .execute(
                "DELETE FROM pinned_edges WHERE session_id = ?1 AND key = ?2",
                (session_id, to_json(key)?),
            )
            .await?;
        Ok(removed > 0)
    }

    pub async fn overlap_mutes(&self) -> Result<Vec<OverlapSessions>, Error> {
        Ok(overlap_mute_rows(&self.conn)
            .await?
            .into_iter()
            .map(|(_, sessions)| sessions)
            .collect())
    }

    pub async fn put_overlap_mute(
        &self,
        sessions: &OverlapSessions,
        now: i64,
    ) -> Result<(), Error> {
        self.conn
            .execute(
                "INSERT INTO overlap_mutes (sessions, created_at)
                 VALUES (?1, ?2)
                 ON CONFLICT (sessions) DO NOTHING",
                (to_json(sessions)?, now),
            )
            .await?;
        Ok(())
    }

    pub async fn delete_overlap_mute(&self, sessions: &OverlapSessions) -> Result<bool, Error> {
        let removed = self
            .conn
            .execute(
                "DELETE FROM overlap_mutes WHERE sessions = ?1",
                (to_json(sessions)?,),
            )
            .await?;
        Ok(removed > 0)
    }

    pub async fn superseded_sessions(&self) -> Result<Vec<(String, String)>, Error> {
        let mut rows = self
            .conn
            .query("SELECT donor_id, survivor_id FROM superseded_sessions", ())
            .await?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().await? {
            out.push((row.get(0)?, row.get(1)?));
        }
        Ok(out)
    }

    pub async fn put_superseded_session(
        &self,
        donor_id: &str,
        survivor_id: &str,
        now: i64,
    ) -> Result<(), Error> {
        self.conn
            .execute(
                "INSERT INTO superseded_sessions (donor_id, survivor_id, created_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT (donor_id) DO UPDATE SET survivor_id = excluded.survivor_id",
                (donor_id, survivor_id, now),
            )
            .await?;
        Ok(())
    }

    pub async fn delete_superseded_session(&self, donor_id: &str) -> Result<bool, Error> {
        let removed = self
            .conn
            .execute(
                "DELETE FROM superseded_sessions WHERE donor_id = ?1",
                (donor_id,),
            )
            .await?;
        Ok(removed > 0)
    }

    pub async fn projects(&self) -> Result<Vec<ProjectRecord>, Error> {
        let mut rows = self
            .conn
            .query(
                "SELECT id, name, hue, created_at, updated_at FROM projects ORDER BY name, id",
                (),
            )
            .await?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().await? {
            out.push(ProjectRecord {
                id: row.get(0)?,
                name: row.get(1)?,
                hue: row.get(2)?,
                created_at: row.get(3)?,
                updated_at: row.get(4)?,
            });
        }
        Ok(out)
    }

    pub async fn put_project(&self, project: &ProjectRecord) -> Result<(), Error> {
        self.conn
            .execute(
                "INSERT INTO projects (id, name, hue, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (id) DO UPDATE SET
                     name = excluded.name,
                     hue = excluded.hue,
                     updated_at = excluded.updated_at",
                (
                    project.id.as_str(),
                    project.name.as_str(),
                    project.hue.as_deref(),
                    project.created_at,
                    project.updated_at,
                ),
            )
            .await?;
        Ok(())
    }

    pub async fn delete_project(&mut self, id: &str) -> Result<bool, Error> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;
        tx.execute(
            "UPDATE durable_workstreams SET project_id = NULL WHERE project_id = ?1",
            (id,),
        )
        .await?;
        let removed = tx
            .execute("DELETE FROM projects WHERE id = ?1", (id,))
            .await?;
        tx.commit().await?;
        Ok(removed > 0)
    }

    pub async fn durable_workstreams(&self) -> Result<Vec<DurableWorkstream>, Error> {
        let mut rows = self
            .conn
            .query(
                "SELECT id, project_id, name, status, summary, decisions, created_at, updated_at
                 FROM durable_workstreams ORDER BY updated_at DESC, id",
                (),
            )
            .await?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().await? {
            let status_raw: String = row.get(3)?;
            out.push(DurableWorkstream {
                id: row.get(0)?,
                project_id: row.get(1)?,
                name: row.get(2)?,
                status: WorkstreamStatus::parse(&status_raw),
                summary: row.get(4)?,
                decisions: row.get(5)?,
                created_at: row.get(6)?,
                updated_at: row.get(7)?,
            });
        }
        Ok(out)
    }

    pub async fn put_durable_workstream(&self, ws: &DurableWorkstream) -> Result<(), Error> {
        self.conn
            .execute(
                "INSERT INTO durable_workstreams
                     (id, project_id, name, status, summary, decisions, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT (id) DO UPDATE SET
                     project_id = excluded.project_id,
                     name = excluded.name,
                     status = excluded.status,
                     summary = excluded.summary,
                     decisions = excluded.decisions,
                     updated_at = excluded.updated_at",
                (
                    ws.id.as_str(),
                    ws.project_id.as_deref(),
                    ws.name.as_str(),
                    ws.status.as_str(),
                    ws.summary.as_deref(),
                    ws.decisions.as_deref(),
                    ws.created_at,
                    ws.updated_at,
                ),
            )
            .await?;
        Ok(())
    }

    pub async fn delete_durable_workstream(&mut self, id: &str) -> Result<bool, Error> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;
        tx.execute(
            "DELETE FROM workstream_sessions WHERE workstream_id = ?1",
            (id,),
        )
        .await?;
        let removed = tx
            .execute("DELETE FROM durable_workstreams WHERE id = ?1", (id,))
            .await?;
        tx.commit().await?;
        Ok(removed > 0)
    }

    pub async fn workstream_sessions(&self) -> Result<Vec<(String, String)>, Error> {
        let mut rows = self
            .conn
            .query(
                "SELECT session_id, workstream_id FROM workstream_sessions",
                (),
            )
            .await?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().await? {
            out.push((row.get(0)?, row.get(1)?));
        }
        Ok(out)
    }

    pub async fn put_workstream_session(
        &self,
        session_id: &str,
        workstream_id: Option<&str>,
        now: i64,
    ) -> Result<(), Error> {
        match workstream_id.filter(|w| !w.trim().is_empty()) {
            Some(ws_id) => {
                self.conn
                    .execute(
                        "INSERT INTO workstream_sessions (session_id, workstream_id, created_at)
                         VALUES (?1, ?2, ?3)
                         ON CONFLICT (session_id) DO UPDATE SET workstream_id = excluded.workstream_id",
                        (session_id, ws_id, now),
                    )
                    .await?;
            }
            None => {
                self.conn
                    .execute(
                        "DELETE FROM workstream_sessions WHERE session_id = ?1",
                        (session_id,),
                    )
                    .await?;
            }
        }
        Ok(())
    }

    pub async fn alerts(&self) -> Result<Vec<StoredAlert>, Error> {
        let mut rows = self
            .conn
            .query("SELECT key, first_at_ms, listed_at FROM alerts", ())
            .await?;
        let mut out = Vec::new();

        while let Some(row) = rows.next().await? {
            let key: String = row.get(0)?;
            let first_at_ms: i64 = row.get(1)?;

            let Ok(first_at_ms) = u64::try_from(first_at_ms) else {
                return Err(Error::Corrupt(format!(
                    "alert {key} first listed at {first_at_ms} ms"
                )));
            };

            out.push(StoredAlert {
                key,
                first_at_ms,
                listed_at: row.get(2)?,
            });
        }

        Ok(out)
    }

    /// `generated_at` of the latest graph handed out, in Unix milliseconds.
    pub async fn published(&self) -> Result<Option<u64>, Error> {
        let mut rows = self
            .conn
            .query("SELECT generated_at_ms FROM published", ())
            .await?;

        let Some(row) = rows.next().await? else {
            return Ok(None);
        };

        let generated_at: i64 = row.get(0)?;

        u64::try_from(generated_at)
            .map(Some)
            .map_err(|_| Error::Corrupt(format!("graph published at {generated_at} ms")))
    }

    /// Records, in one transaction, the latest graph handed out and that
    /// each of `alerts` (key, first listed in Unix milliseconds) was listed
    /// at `listed_at` (seconds). An alert keeps the first time it was
    /// written with.
    pub async fn save_alerts(
        &mut self,
        published: u64,
        alerts: &[(&str, u64)],
        listed_at: i64,
    ) -> Result<(), Error> {
        let millis = |at: u64| {
            i64::try_from(at).map_err(|_| Error::Corrupt(format!("{at} ms does not fit a row")))
        };
        let published = millis(published)?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;
        tx.execute(
            "INSERT INTO published (id, generated_at_ms) VALUES (1, ?1)
             ON CONFLICT (id) DO UPDATE SET generated_at_ms = excluded.generated_at_ms",
            (published,),
        )
        .await?;

        for &(key, first_at_ms) in alerts {
            tx.execute(
                "INSERT INTO alerts (key, first_at_ms, listed_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT (key) DO UPDATE SET listed_at = excluded.listed_at",
                (key, millis(first_at_ms)?, listed_at),
            )
            .await?;
        }

        tx.commit().await?;
        Ok(())
    }

    /// Forgets alerts not listed since `cutoff` (seconds); returns how many.
    pub async fn prune_alerts(&self, cutoff: i64) -> Result<u64, Error> {
        Ok(self
            .conn
            .execute("DELETE FROM alerts WHERE listed_at < ?1", (cutoff,))
            .await?)
    }

    pub async fn triage_states(&self) -> Result<Vec<TriageRecord>, Error> {
        let mut rows = self
            .conn
            .query(
                "SELECT item_key, disposition, state_digest, updated_at FROM triage_states",
                (),
            )
            .await?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().await? {
            let disp: String = row.get(1)?;
            out.push(TriageRecord {
                item_key: row.get(0)?,
                disposition: TriageDisposition::parse(&disp),
                state_digest: row.get(2)?,
                updated_at: row.get(3)?,
            });
        }
        Ok(out)
    }

    pub async fn put_triage_state(&self, record: &TriageRecord) -> Result<(), Error> {
        self.conn
            .execute(
                "INSERT INTO triage_states (item_key, disposition, state_digest, updated_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (item_key) DO UPDATE SET
                     disposition = excluded.disposition,
                     state_digest = excluded.state_digest,
                     updated_at = excluded.updated_at",
                (
                    record.item_key.as_str(),
                    record.disposition.as_str(),
                    record.state_digest.as_str(),
                    record.updated_at,
                ),
            )
            .await?;
        Ok(())
    }

    pub async fn delete_triage_state(&self, item_key: &str) -> Result<bool, Error> {
        let removed = self
            .conn
            .execute("DELETE FROM triage_states WHERE item_key = ?1", (item_key,))
            .await?;
        Ok(removed > 0)
    }

    pub async fn raw_watches(&self) -> Result<Vec<(String, String)>, Error> {
        let mut rows = self
            .conn
            .query(
                "SELECT id, record FROM watches ORDER BY created_at DESC, id",
                (),
            )
            .await?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().await? {
            out.push((row.get(0)?, row.get(1)?));
        }
        Ok(out)
    }

    pub async fn put_raw_watch(
        &self,
        id: &str,
        record_json: &str,
        created_at: i64,
        updated_at: i64,
    ) -> Result<(), Error> {
        self.conn
            .execute(
                "INSERT INTO watches (id, record, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (id) DO UPDATE SET
                     record = excluded.record,
                     updated_at = excluded.updated_at",
                (id, record_json, created_at, updated_at),
            )
            .await?;
        Ok(())
    }

    pub async fn delete_raw_watch(&mut self, id: &str) -> Result<bool, Error> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;
        tx.execute("DELETE FROM watch_events WHERE watch_id = ?1", (id,))
            .await?;
        let removed = tx
            .execute("DELETE FROM watches WHERE id = ?1", (id,))
            .await?;
        tx.commit().await?;
        Ok(removed > 0)
    }

    pub async fn raw_watch_events(&self, limit: i64) -> Result<Vec<(String, String)>, Error> {
        let mut rows = self
            .conn
            .query(
                "SELECT id, record FROM watch_events ORDER BY fired_at DESC, id LIMIT ?1",
                (limit,),
            )
            .await?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().await? {
            out.push((row.get(0)?, row.get(1)?));
        }
        Ok(out)
    }

    pub async fn put_raw_watch_event(
        &self,
        id: &str,
        watch_id: &str,
        fired_at: i64,
        record_json: &str,
    ) -> Result<(), Error> {
        self.conn
            .execute(
                "INSERT INTO watch_events (id, watch_id, fired_at, record)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (id) DO UPDATE SET record = excluded.record",
                (id, watch_id, fired_at, record_json),
            )
            .await?;
        Ok(())
    }

    pub async fn node_edges(&self) -> Result<Vec<NodeEdgeRecord>, Error> {
        let mut rows = self
            .conn
            .query(
                "SELECT a_uri, b_uri, kind, note, created_at FROM node_edges ORDER BY created_at DESC",
                (),
            )
            .await?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().await? {
            out.push(NodeEdgeRecord {
                a_uri: row.get(0)?,
                b_uri: row.get(1)?,
                kind: row.get(2)?,
                note: row.get(3)?,
                created_at: row.get(4)?,
            });
        }
        Ok(out)
    }

    pub async fn put_node_edge(
        &self,
        a_uri: &str,
        b_uri: &str,
        kind: &str,
        note: Option<&str>,
        now: i64,
    ) -> Result<(), Error> {
        let (first, second) = if a_uri <= b_uri {
            (a_uri, b_uri)
        } else {
            (b_uri, a_uri)
        };
        self.conn
            .execute(
                "INSERT INTO node_edges (a_uri, b_uri, kind, note, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (a_uri, b_uri, kind) DO UPDATE SET
                     note = COALESCE(excluded.note, node_edges.note)",
                (first, second, kind, note, now),
            )
            .await?;
        Ok(())
    }

    pub async fn delete_node_edge(&self, a_uri: &str, b_uri: &str) -> Result<bool, Error> {
        let (first, second) = if a_uri <= b_uri {
            (a_uri, b_uri)
        } else {
            (b_uri, a_uri)
        };
        let removed = self
            .conn
            .execute(
                "DELETE FROM node_edges WHERE (a_uri = ?1 AND b_uri = ?2) OR (a_uri = ?2 AND b_uri = ?1)",
                (first, second),
            )
            .await?;
        Ok(removed > 0)
    }

    /// The leverage readings kept, as (id, record), the latest written
    /// last.
    pub async fn raw_readings(&self) -> Result<Vec<(String, String)>, Error> {
        let mut rows = self
            .conn
            .query(
                "SELECT id, record FROM leverage_readings ORDER BY updated_at, id",
                (),
            )
            .await?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().await? {
            out.push((row.get(0)?, row.get(1)?));
        }
        Ok(out)
    }

    pub async fn put_raw_reading(
        &self,
        id: &str,
        record_json: &str,
        updated_at: i64,
    ) -> Result<(), Error> {
        self.conn
            .execute(
                "INSERT INTO leverage_readings (id, record, updated_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT (id) DO UPDATE SET
                     record = excluded.record,
                     updated_at = excluded.updated_at",
                (id, record_json, updated_at),
            )
            .await?;
        Ok(())
    }

    pub async fn put_reply(
        &self,
        digest: &str,
        about: &About,
        reply: &str,
        now: i64,
    ) -> Result<(), Error> {
        self.conn
            .execute(
                "INSERT INTO model_replies (digest, task, session_id, reply, created_at, used_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT (digest) DO UPDATE SET
                     task = excluded.task, session_id = excluded.session_id,
                     reply = excluded.reply, used_at = excluded.used_at",
                (
                    digest,
                    about.task,
                    about.session_id.as_deref(),
                    reply,
                    now,
                    now,
                ),
            )
            .await?;
        Ok(())
    }

    /// Records that a build needed `row` at `now`. A row that does not exist
    /// is left absent. Callers space these out: once a day per row is enough
    /// for [`Store::prune`].
    pub async fn mark_used(&self, row: Used<'_>, now: i64) -> Result<(), Error> {
        match row {
            // The transcript's owner is set too, which fills it in on rows
            // written before the column existed.
            Used::Transcript { path, session_id } => {
                self.conn
                    .execute(
                        "UPDATE transcripts SET used_at = ?1, session_id = ?2 WHERE path = ?3",
                        (now, session_id, path),
                    )
                    .await?
            }
            Used::Object(key) => {
                self.conn
                    .execute(
                        "UPDATE objects SET used_at = ?1 WHERE key = ?2",
                        (now, to_json(key)?),
                    )
                    .await?
            }
            Used::Branch(session_id) => {
                self.conn
                    .execute(
                        "UPDATE branches SET used_at = ?1 WHERE session_id = ?2",
                        (now, session_id),
                    )
                    .await?
            }
            Used::Reply(digest) => {
                self.conn
                    .execute(
                        "UPDATE model_replies SET used_at = ?1 WHERE digest = ?2",
                        (now, digest),
                    )
                    .await?
            }
        };
        Ok(())
    }

    /// Removes rows that nothing needs any more:
    ///
    /// - any row no build has used since `cutoff`;
    /// - facts of a transcript whose file is no longer there;
    /// - the branch and the model replies of a deleted session.
    ///
    /// A session counts as deleted on evidence only: a transcript scanned
    /// for it is not found, and it is not among `sessions`, the ids of the
    /// sessions that were listed. Not being listed is not enough, because a
    /// directory that cannot be read lists nothing; and a file that cannot be
    /// examined is not taken as gone.
    pub async fn prune(&mut self, cutoff: i64, sessions: &HashSet<&str>) -> Result<Pruned, Error> {
        let unused = |used_at: Option<i64>| used_at.is_some_and(|at| at < cutoff);

        // Read transcript rows first and check filesystem existence off the
        // Tokio worker thread before opening the write transaction.
        let mut rows = self
            .conn
            .query("SELECT path, session_id, used_at FROM transcripts", ())
            .await?;
        let mut candidates: Vec<(String, Option<String>, Option<i64>)> = Vec::new();
        while let Some(row) = rows.next().await? {
            candidates.push((row.get(0)?, row.get(1)?, row.get(2)?));
        }
        drop(rows);

        let existing_sessions: HashSet<String> = sessions.iter().map(|s| (*s).to_owned()).collect();
        let (doomed_transcripts, deleted) = tokio::task::spawn_blocking(move || {
            let mut doomed = Vec::new();
            let mut deleted = HashSet::new();
            for (path, session, used_at) in candidates {
                let gone = matches!(
                    std::fs::metadata(&path),
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound
                );
                if gone
                    && let Some(ref id) = session
                    && !existing_sessions.contains(id)
                {
                    deleted.insert(id.clone());
                }
                if gone || used_at.is_some_and(|at| at < cutoff) {
                    doomed.push(path);
                }
            }
            (doomed, deleted)
        })
        .await
        .map_err(|err| Error::Corrupt(format!("prune metadata task stopped: {err}")))?;

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;
        let mut transcripts = 0;
        for path in doomed_transcripts {
            transcripts += tx
                .execute("DELETE FROM transcripts WHERE path = ?1", (path,))
                .await?;
        }
        let of_deleted = |session: Option<&str>| session.is_some_and(|id| deleted.contains(id));
        for session_id in &deleted {
            tx.execute(
                "DELETE FROM pinned_edges WHERE session_id = ?1",
                (session_id.as_str(),),
            )
            .await?;
            tx.execute(
                "DELETE FROM superseded_sessions WHERE donor_id = ?1 OR survivor_id = ?1",
                (session_id.as_str(),),
            )
            .await?;
            tx.execute(
                "DELETE FROM workstream_sessions WHERE session_id = ?1",
                (session_id.as_str(),),
            )
            .await?;
        }

        if !deleted.is_empty() {
            for (stored, sessions) in overlap_mute_rows(&tx).await? {
                if sessions.iter().any(|id| deleted.contains(id)) {
                    tx.execute("DELETE FROM overlap_mutes WHERE sessions = ?1", (stored,))
                        .await?;
                }
            }
        }

        let triage_states = tx
            .execute("DELETE FROM triage_states WHERE updated_at < ?1", (cutoff,))
            .await?;
        let watch_events = tx
            .execute("DELETE FROM watch_events WHERE fired_at < ?1", (cutoff,))
            .await?;
        let readings = tx
            .execute(
                "DELETE FROM leverage_readings WHERE updated_at < ?1",
                (cutoff,),
            )
            .await?;
        let objects = sweep_tx(&tx, "objects", "key", "NULL", |_, _, used_at| {
            unused(used_at)
        })
        .await?;
        let branches = sweep_tx(
            &tx,
            "branches",
            "session_id",
            "session_id",
            |_, session, used_at| unused(used_at) || of_deleted(session),
        )
        .await?;
        let model_replies = sweep_tx(
            &tx,
            "model_replies",
            "digest",
            "session_id",
            |_, session, used_at| unused(used_at) || of_deleted(session),
        )
        .await?;
        tx.commit().await?;
        Ok(Pruned {
            transcripts,
            objects,
            branches,
            model_replies,
            triage_states,
            watch_events,
            readings,
        })
    }
}

/// Deletes the rows of `table` inside `tx` for which `stale` holds, given the
/// row's key, its session and when it was last used. Returns how many.
async fn sweep_tx(
    tx: &Transaction<'_>,
    table: &'static str,
    key: &'static str,
    session: &'static str,
    mut stale: impl FnMut(&str, Option<&str>, Option<i64>) -> bool,
) -> Result<u64, Error> {
    let mut rows = tx
        .query(
            &format!("SELECT {key}, {session}, used_at FROM {table}"),
            (),
        )
        .await?;
    let mut doomed = Vec::new();
    while let Some(row) = rows.next().await? {
        let id: String = row.get(0)?;
        let owner: Option<String> = row.get(1)?;
        if stale(&id, owner.as_deref(), row.get(2)?) {
            doomed.push(id);
        }
    }
    drop(rows);
    let delete = format!("DELETE FROM {table} WHERE {key} = ?1");
    let mut removed = 0;
    for id in doomed {
        removed += tx.execute(&delete, (id,)).await?;
    }
    Ok(removed)
}

fn to_json<T: serde::Serialize>(value: &T) -> Result<String, Error> {
    serde_json::to_string(value).map_err(|err| Error::Corrupt(err.to_string()))
}

/// Each overlap mute, as stored and as read.
async fn overlap_mute_rows(conn: &Connection) -> Result<Vec<(String, OverlapSessions)>, Error> {
    let mut rows = conn.query("SELECT sessions FROM overlap_mutes", ()).await?;
    let mut mutes = Vec::new();

    while let Some(row) = rows.next().await? {
        let stored: String = row.get(0)?;
        let sessions = serde_json::from_str(&stored)
            .map_err(|err| Error::Corrupt(format!("overlap mute {stored}: {err}")))?;
        mutes.push((stored, sessions));
    }

    Ok(mutes)
}

async fn migrate(conn: &mut Connection, now: i64) -> Result<(), Error> {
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
    let now = now.to_string();
    for step in &MIGRATIONS[applied..] {
        tx.execute_batch(&step.replace("{now}", &now)).await?;
    }
    if applied < MIGRATIONS.len() {
        tx.execute(&format!("PRAGMA user_version = {SCHEMA_VERSION}"), ())
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each row of `sql`, which selects a key and three times.
    async fn times(
        store: &Store,
        sql: &str,
    ) -> Vec<(String, Option<i64>, Option<i64>, Option<i64>)> {
        let mut rows = store.conn.query(sql, ()).await.unwrap();
        let mut found = Vec::new();
        while let Some(row) = rows.next().await.unwrap() {
            found.push((
                row.get(0).unwrap(),
                row.get(1).unwrap(),
                row.get(2).unwrap(),
                row.get(3).unwrap(),
            ));
        }
        found.sort();
        found
    }

    /// Each row of `sql`, which selects two texts, the second of which may
    /// be empty.
    async fn texts(store: &Store, sql: &str) -> Vec<(String, Option<String>)> {
        let mut rows = store.conn.query(sql, ()).await.unwrap();
        let mut found = Vec::new();
        while let Some(row) = rows.next().await.unwrap() {
            found.push((row.get(0).unwrap(), row.get(1).unwrap()));
        }
        found.sort();
        found
    }

    fn object(number: u64) -> ObjectKey {
        ObjectKey::GitHub {
            repo: "acme/widgets".into(),
            number,
        }
    }

    async fn looked_up(store: &Store, number: u64, at: i64) {
        let stored = StoredResolution {
            key: object(number),
            fetched_at: at,
            resolution: Resolution::Unresolved {
                reason: "not found".into(),
            },
        };
        store.put_resolution(&stored).await.unwrap();
    }

    fn about(task: &'static str, session: Option<&str>) -> About {
        About {
            task,
            session_id: session.map(str::to_owned),
        }
    }

    #[tokio::test]
    async fn a_row_says_when_it_was_made_rewritten_and_last_used_and_for_which_session() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("s.db"), 50).await.unwrap();
        let facts = Facts::default();

        store
            .put_facts("/t/a.jsonl", "s1", &facts, 100)
            .await
            .unwrap();
        store
            .put_facts("/t/a.jsonl", "s1", &facts, 200)
            .await
            .unwrap();
        let transcript = Used::Transcript {
            path: "/t/a.jsonl",
            session_id: "s1",
        };
        store.mark_used(transcript, 300).await.unwrap();
        store.put_branch("s1", "main", 100).await.unwrap();
        store.put_branch("s1", "feature", 200).await.unwrap();
        store.mark_used(Used::Branch("s1"), 300).await.unwrap();
        looked_up(&store, 7, 100).await;
        looked_up(&store, 7, 200).await;
        store
            .mark_used(Used::Object(&object(7)), 300)
            .await
            .unwrap();
        let summary = about("session-summary", Some("s1"));
        store
            .put_reply("d1", &summary, "a reply", 100)
            .await
            .unwrap();
        store.mark_used(Used::Reply("d1"), 300).await.unwrap();
        let grouping = about("initiatives", None);
        store
            .put_reply("d2", &grouping, "a reply", 100)
            .await
            .unwrap();

        let made_rewritten_used = (Some(100), Some(200), Some(300));
        for sql in [
            "SELECT path, created_at, refreshed_at, used_at FROM transcripts",
            "SELECT session_id, created_at, refreshed_at, used_at FROM branches",
            "SELECT 'object', created_at, fetched_at, used_at FROM objects",
        ] {
            let rows = times(&store, sql).await;
            let (_, made, rewritten, used) = rows[0].clone();
            assert_eq!(
                (rows.len(), (made, rewritten, used)),
                (1, made_rewritten_used),
                "{sql}"
            );
        }
        // A reply is never rewritten; one that was not used keeps the time
        // it was made.
        assert_eq!(
            times(
                &store,
                "SELECT digest, created_at, NULL, used_at FROM model_replies"
            )
            .await,
            [
                ("d1".to_owned(), Some(100), None, Some(300)),
                ("d2".to_owned(), Some(100), None, Some(100)),
            ]
        );
        assert_eq!(
            texts(&store, "SELECT task, session_id FROM model_replies").await,
            [
                ("initiatives".to_owned(), None),
                ("session-summary".to_owned(), Some("s1".to_owned())),
            ]
        );
        assert_eq!(
            texts(&store, "SELECT path, session_id FROM transcripts").await,
            [("/t/a.jsonl".to_owned(), Some("s1".to_owned()))]
        );
    }

    #[tokio::test]
    async fn a_pair_muted_before_overlaps_had_more_sessions_stays_muted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.db");
        {
            let db = Builder::new_local(path.to_str().unwrap())
                .build()
                .await
                .unwrap();
            let conn = db.connect().unwrap();

            for step in &MIGRATIONS[..9] {
                conn.execute_batch(&step.replace("{now}", "1"))
                    .await
                    .unwrap();
            }

            // The second pair was muted offline with an id `act` took
            // unchecked.
            for statement in [
                "INSERT INTO muted_overlaps VALUES ('claude:c-1', 's2', 10)",
                "INSERT INTO muted_overlaps VALUES ('s 3', 's4', 10)",
                "PRAGMA user_version = 9",
            ] {
                conn.execute(statement, ()).await.unwrap();
            }
        }

        let store = Store::open(&path, 5000).await.unwrap();
        let pair: OverlapSessions = vec!["s2".to_owned(), "claude:c-1".to_owned()]
            .try_into()
            .unwrap();
        assert_eq!(
            store.overlap_mutes().await.unwrap(),
            std::slice::from_ref(&pair)
        );
        assert!(store.delete_overlap_mute(&pair).await.unwrap());
    }

    #[tokio::test]
    async fn a_database_from_before_these_columns_keeps_its_rows_and_counts_them_as_used_now() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.db");
        let transcript = dir.path().join("a.jsonl");
        std::fs::write(&transcript, "").unwrap();
        let transcript = transcript.to_str().unwrap();
        {
            let db = Builder::new_local(path.to_str().unwrap())
                .build()
                .await
                .unwrap();
            let conn = db.connect().unwrap();
            for step in &MIGRATIONS[..3] {
                conn.execute_batch(step).await.unwrap();
            }
            conn.execute(
                "INSERT INTO transcripts VALUES (?1, 4, '{}')",
                (transcript,),
            )
            .await
            .unwrap();
            for insert in [
                "INSERT INTO objects VALUES ('key', 10, '{}')",
                "INSERT INTO branches VALUES ('s1', 'feature')",
                "INSERT INTO model_replies VALUES ('d1', 'a reply')",
                "PRAGMA user_version = 3",
            ] {
                conn.execute(insert, ()).await.unwrap();
            }
        }

        let mut store = Store::open(&path, 5000).await.unwrap();
        assert_eq!(
            store.branches().await.unwrap(),
            [("s1".to_owned(), "feature".to_owned())]
        );
        assert_eq!(
            store.replies().await.unwrap(),
            [("d1".to_owned(), "a reply".to_owned())]
        );
        // When the rows were made is not known; the lookup time was kept.
        assert_eq!(
            times(
                &store,
                "SELECT path, created_at, refreshed_at, used_at FROM transcripts"
            )
            .await,
            [(transcript.to_owned(), None, None, Some(5000))]
        );
        assert_eq!(
            times(
                &store,
                "SELECT key, created_at, fetched_at, used_at FROM objects"
            )
            .await,
            [("key".to_owned(), None, Some(10), Some(5000))]
        );
        // Rows that just got their clock are not stale, whatever their age.
        let sessions = HashSet::from(["s1"]);
        assert_eq!(
            store.prune(4999, &sessions).await.unwrap(),
            Pruned::default()
        );
    }

    #[tokio::test]
    async fn prune_removes_what_is_unused_or_belongs_to_a_session_shown_to_be_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(&dir.path().join("s.db"), 50).await.unwrap();
        let facts = Facts::default();
        let path = |name: &str| dir.path().join(name).to_str().unwrap().to_owned();
        let file = |name: &str| {
            std::fs::write(path(name), "").unwrap();
            path(name)
        };
        let (old, current) = (1000, 3000);

        // Five sessions. `kept` and `idle` are listed and have their files.
        // `deleted` is not listed and its transcript is gone. `moved` is
        // listed, but a transcript scanned for it is gone. `unlisted` is not
        // listed although its transcript is there, as when a directory
        // cannot be read.
        let (unused, in_use, revived) = (file("unused"), file("in-use"), file("revived"));
        let unlisted = file("unlisted");
        for (path, session, at) in [
            (unused.as_str(), "kept", old),
            (in_use.as_str(), "kept", current),
            (revived.as_str(), "kept", old),
            (path("gone").as_str(), "deleted", current),
            (path("moved-from").as_str(), "moved", current),
            (unlisted.as_str(), "unlisted", current),
        ] {
            store.put_facts(path, session, &facts, at).await.unwrap();
        }
        // Marking a row as used keeps it, however long ago it was written.
        let used = Used::Transcript {
            path: &revived,
            session_id: "kept",
        };
        store.mark_used(used, current).await.unwrap();

        looked_up(&store, 1, old).await;
        looked_up(&store, 2, current).await;
        for (session, at) in [
            ("kept", current),
            ("idle", old),
            ("deleted", current),
            ("moved", current),
            ("unlisted", current),
        ] {
            store.put_branch(session, "main", at).await.unwrap();
        }
        for (digest, session, at) in [
            ("of-kept", Some("kept"), current),
            ("of-deleted", Some("deleted"), current),
            ("of-moved", Some("moved"), current),
            ("of-unlisted", Some("unlisted"), current),
            ("of-several", None, current),
            ("of-several-unused", None, old),
        ] {
            let about = about("session-summary", session);
            store
                .put_reply(digest, &about, "a reply", at)
                .await
                .unwrap();
        }

        let sessions = HashSet::from(["kept", "idle", "moved"]);
        assert_eq!(
            store.prune(2000, &sessions).await.unwrap(),
            Pruned {
                transcripts: 3,
                objects: 1,
                branches: 2,
                model_replies: 2,
                triage_states: 0,
                watch_events: 0,
                readings: 0,
            }
        );
        let keys = |rows: Vec<(String, Option<String>)>| -> Vec<String> {
            rows.into_iter().map(|(key, _)| key).collect()
        };
        assert_eq!(
            keys(texts(&store, "SELECT path, NULL FROM transcripts").await),
            [in_use, revived, unlisted]
        );
        assert_eq!(
            keys(texts(&store, "SELECT session_id, NULL FROM branches").await),
            ["kept", "moved", "unlisted"]
        );
        assert_eq!(
            keys(texts(&store, "SELECT digest, NULL FROM model_replies").await),
            ["of-kept", "of-moved", "of-several", "of-unlisted"]
        );
        assert_eq!(store.resolutions().await.unwrap().len(), 1);

        // Nothing that was kept is stale on a second look.
        assert_eq!(
            store.prune(2000, &sessions).await.unwrap(),
            Pruned::default()
        );
    }

    #[tokio::test]
    async fn transactional_deletes_and_prune_remove_child_rows_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(&dir.path().join("tx.db"), 100).await.unwrap();

        let project = ProjectRecord {
            id: "proj-1".into(),
            name: "Core".into(),
            hue: Some("#112233".into()),
            created_at: 100,
            updated_at: 100,
        };
        store.put_project(&project).await.unwrap();

        let ws = DurableWorkstream {
            id: "ws-1".into(),
            project_id: Some("proj-1".into()),
            name: "Perf".into(),
            status: WorkstreamStatus::Active,
            summary: None,
            decisions: None,
            created_at: 100,
            updated_at: 100,
        };
        store.put_durable_workstream(&ws).await.unwrap();
        store
            .put_workstream_session("s1", Some("ws-1"), 100)
            .await
            .unwrap();

        // Deleting a project atomically clears referencing workstreams.project_id.
        assert!(store.delete_project("proj-1").await.unwrap());
        assert!(!store.delete_project("proj-1").await.unwrap());
        assert!(store.projects().await.unwrap().is_empty());
        let streams = store.durable_workstreams().await.unwrap();
        assert_eq!(streams.len(), 1);
        assert_eq!(streams[0].project_id, None);

        // Deleting a durable workstream atomically clears its session memberships.
        assert!(store.delete_durable_workstream("ws-1").await.unwrap());
        assert!(!store.delete_durable_workstream("ws-1").await.unwrap());
        assert!(store.durable_workstreams().await.unwrap().is_empty());
        assert!(store.workstream_sessions().await.unwrap().is_empty());

        // Deleting a watch atomically clears its watch_events.
        store
            .put_raw_watch("w-1", r#"{"id":"w-1"}"#, 100, 100)
            .await
            .unwrap();
        store
            .put_raw_watch_event("wev-1", "w-1", 100, r#"{"id":"wev-1"}"#)
            .await
            .unwrap();
        assert!(store.delete_raw_watch("w-1").await.unwrap());
        assert!(store.raw_watches().await.unwrap().is_empty());
        assert!(store.raw_watch_events(50).await.unwrap().is_empty());

        // Transactional prune removes deleted-session links and aged rows together.
        let gone_path = dir.path().join("gone-tx.jsonl");
        let gone_str = gone_path.to_str().unwrap();
        store
            .put_facts(gone_str, "s-gone", &Facts::default(), 500)
            .await
            .unwrap();
        store
            .put_pinned_edge(
                &PinnedEdge {
                    session_id: "s-gone".into(),
                    key: ObjectKey::GitHub {
                        repo: "acme/widgets".into(),
                        number: 42,
                    },
                    hint: Some(KindHint::PullRequest),
                    note: None,
                },
                500,
            )
            .await
            .unwrap();
        let members = |ids: &[&str]| -> OverlapSessions {
            ids.iter()
                .map(|&id| id.to_owned())
                .collect::<Vec<_>>()
                .try_into()
                .unwrap()
        };
        let apart = members(&["s-live", "s-other"]);

        for sessions in [members(&["s-gone", "s-other", "s-live"]), apart.clone()] {
            store.put_overlap_mute(&sessions, 500).await.unwrap();
        }

        store
            .put_superseded_session("s-gone", "s-other", 500)
            .await
            .unwrap();
        store
            .put_workstream_session("s-gone", Some("ws-any"), 500)
            .await
            .unwrap();
        store
            .put_triage_state(&TriageRecord {
                item_key: "old-item".into(),
                disposition: TriageDisposition::Seen,
                state_digest: "d".into(),
                updated_at: 100,
            })
            .await
            .unwrap();
        store
            .put_raw_watch_event("wev-old", "w-keep", 100, r#"{"id":"wev-old"}"#)
            .await
            .unwrap();

        let pruned = store.prune(400, &HashSet::new()).await.unwrap();
        assert_eq!(pruned.transcripts, 1);
        assert_eq!(pruned.triage_states, 1);
        assert_eq!(pruned.watch_events, 1);
        assert!(store.pinned_edges().await.unwrap().is_empty());
        assert_eq!(store.overlap_mutes().await.unwrap(), [apart]);
        assert!(store.superseded_sessions().await.unwrap().is_empty());
        assert!(store.workstream_sessions().await.unwrap().is_empty());
        assert!(store.triage_states().await.unwrap().is_empty());
        assert!(store.raw_watch_events(50).await.unwrap().is_empty());
    }
}

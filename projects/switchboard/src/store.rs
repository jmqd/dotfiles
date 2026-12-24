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
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use turso::transaction::TransactionBehavior;
use turso::{Builder, Connection, Database};

use crate::diagram::ProjectDiagram;
use crate::engine::ProjectPhase;
use crate::github::Resolution;
use crate::harness::HarnessKind;
use crate::object::{KindHint, ObjectKey};
use crate::transcript::{FACTS_VERSION, Facts};

/// Schema steps in order; `PRAGMA user_version` counts the ones applied.
/// `{now}` in a step stands for the time it is applied.
const MIGRATIONS: [&str; 11] = [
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
    // One row for each change that was read, named by
    // `leverage::ReviewTarget::id`.
    "
CREATE TABLE leverage_readings (
    id         TEXT PRIMARY KEY,
    record     TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);
",
    "
CREATE INDEX IF NOT EXISTS idx_watch_events_watch_id ON watch_events (watch_id);
",
    "
CREATE TABLE entity_overrides (
    uri        TEXT PRIMARY KEY,
    record     TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE TABLE project_dashboard_overrides (
    project_id TEXT PRIMARY KEY,
    record     TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE TABLE suggestions (
    id         TEXT PRIMARY KEY,
    status     TEXT NOT NULL,
    record     TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_suggestions_status ON suggestions (status, updated_at DESC);
CREATE TABLE orchestrator_sessions (
    session_id      TEXT PRIMARY KEY,
    harness         TEXT NOT NULL,
    title           TEXT,
    cwd             TEXT NOT NULL,
    transcript_path TEXT,
    active          INTEGER NOT NULL DEFAULT 0,
    created_at      INTEGER NOT NULL,
    updated_at      INTEGER NOT NULL
);
",
    // Where unfinished plans are, so that one is still listed when no session
    // is open in its repository. The files hold everything else.
    "
CREATE TABLE plan_files (
    path       TEXT PRIMARY KEY,
    created_at INTEGER NOT NULL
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TriageRecord {
    pub item_key: String,
    pub disposition: TriageDisposition,
    pub state_digest: String,
    pub updated_at: i64,
}

/// Durable user or orchestrator overrides on any Switchboard entity URI
/// (`session:*`, `project:*`, `object:*`, `workstream:*`, `worktree:*`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EntityOverride {
    pub uri: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<ProjectPhase>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_step: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hue: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    pub updated_at: i64,
}

impl EntityOverride {
    pub fn is_empty(&self) -> bool {
        self.title.is_none()
            && self.topic.is_none()
            && self.short_summary.is_none()
            && self.summary.is_none()
            && self.phase.is_none()
            && self.phase_reason.is_none()
            && self.next_step.is_none()
            && self.hue.is_none()
            && self.note.is_none()
    }
}

/// Durable overrides layered over a project's cached or generated dashboard
/// brief and interactive diagrams.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectDashboardOverride {
    pub project_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overview: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_action: Option<String>,
    #[serde(default)]
    pub clear_next_action: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_points: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub risks_or_missed: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagrams: Option<Vec<ProjectDiagram>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    pub updated_at: i64,
}

impl ProjectDashboardOverride {
    pub fn is_empty(&self) -> bool {
        self.overview.is_none()
            && self.next_action.is_none()
            && !self.clear_next_action
            && self.status_points.is_none()
            && self.risks_or_missed.is_none()
            && self.diagrams.is_none()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SuggestionBucket {
    QuickWin,
    ReadyToClose,
    Missed,
    #[default]
    Insight,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SuggestionKind {
    NextStep,
    Warning,
    Cleanup,
    Workflow,
    Summary,
    Diagram,
    #[default]
    Custom,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SuggestionStatus {
    #[default]
    Open,
    Applied,
    Dismissed,
}

impl SuggestionStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            SuggestionStatus::Open => "open",
            SuggestionStatus::Applied => "applied",
            SuggestionStatus::Dismissed => "dismissed",
        }
    }
}

/// A durable recommendation surfaced in Switchboard, optionally carrying an
/// executable typed `DaemonAction` JSON payload.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SuggestionRecord {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_uri: Option<String>,
    #[serde(default)]
    pub bucket: SuggestionBucket,
    #[serde(default)]
    pub kind: SuggestionKind,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default)]
    pub status: SuggestionStatus,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Persisted metadata for a dedicated Switchboard orchestrator thread.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrchestratorSessionRecord {
    pub session_id: String,
    pub harness: HarnessKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript_path: Option<String>,
    pub active: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

/// What a model reply answers.
#[derive(Clone)]
pub struct ReplyMeta {
    /// The kind of question, such as `session-summary`.
    pub task: &'static str,
    /// The session asked about; absent when the question spans sessions.
    pub session_id: Option<String>,
}

/// A row that a build needed.
pub enum CacheKey<'a> {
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
pub struct PruneCounts {
    pub transcripts: u64,
    pub objects: u64,
    pub branches: u64,
    pub model_replies: u64,
    pub triage_states: u64,
    pub watch_events: u64,
    pub readings: u64,
}

impl PruneCounts {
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
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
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

    /// Stores a batch of lookups in one transaction. An object is used when it
    /// is looked up, so the time of the lookup is also when it was last used
    /// and, if new, created.
    pub async fn put_resolutions(&mut self, batch: &[StoredResolution]) -> Result<(), Error> {
        if batch.is_empty() {
            return Ok(());
        }

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;

        for stored in batch {
            tx.execute(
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
        }

        tx.commit().await?;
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

    pub async fn put_pinned_edges(&mut self, edges: &[PinnedEdge], now: i64) -> Result<(), Error> {
        if edges.is_empty() {
            return Ok(());
        }

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;

        for edge in edges {
            let hint = edge.hint.as_ref().map(to_json).transpose()?;
            tx.execute(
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
        }

        tx.commit().await?;
        Ok(())
    }

    pub async fn delete_pinned_edge_and_link(
        &mut self,
        session_id: &str,
        key: &ObjectKey,
    ) -> Result<bool, Error> {
        let session_uri = format!("session:{session_id}");
        let object_uri = format!("object:{}", key.id());
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;
        let removed_pin = tx
            .execute(
                "DELETE FROM pinned_edges WHERE session_id = ?1 AND key = ?2",
                (session_id, to_json(key)?),
            )
            .await?;
        let removed_edge = tx
            .execute(
                "DELETE FROM node_edges WHERE (a_uri = ?1 AND b_uri = ?2) OR (a_uri = ?2 AND b_uri = ?1)",
                (session_uri.as_str(), object_uri.as_str()),
            )
            .await?;
        tx.commit().await?;
        Ok(removed_pin > 0 || removed_edge > 0)
    }

    pub async fn muted_overlaps(&self) -> Result<Vec<[String; 2]>, Error> {
        let mut rows = self
            .conn
            .query("SELECT session_a, session_b FROM muted_overlaps", ())
            .await?;
        let mut pairs = Vec::new();
        while let Some(row) = rows.next().await? {
            pairs.push([row.get(0)?, row.get(1)?]);
        }
        Ok(pairs)
    }

    pub async fn put_muted_overlap(&self, a: &str, b: &str, now: i64) -> Result<(), Error> {
        let (first, second) = if a <= b { (a, b) } else { (b, a) };
        self.conn
            .execute(
                "INSERT INTO muted_overlaps (session_a, session_b, created_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT (session_a, session_b) DO NOTHING",
                (first, second, now),
            )
            .await?;
        Ok(())
    }

    pub async fn delete_muted_overlap(&self, a: &str, b: &str) -> Result<bool, Error> {
        let (first, second) = if a <= b { (a, b) } else { (b, a) };
        let removed = self
            .conn
            .execute(
                "DELETE FROM muted_overlaps WHERE session_a = ?1 AND session_b = ?2",
                (first, second),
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

    /// The paths of the unfinished plans last seen.
    pub async fn plan_files(&self) -> Result<Vec<String>, Error> {
        let mut rows = self.conn.query("SELECT path FROM plan_files", ()).await?;
        let mut out = Vec::new();

        while let Some(row) = rows.next().await? {
            out.push(row.get(0)?);
        }

        Ok(out)
    }

    pub async fn update_plan_files(
        &mut self,
        remember: &[PathBuf],
        forget: &[PathBuf],
        now: i64,
    ) -> Result<(), Error> {
        if remember.is_empty() && forget.is_empty() {
            return Ok(());
        }

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;

        // A path that is not UTF-8 is found again while a session is open in
        // its repository, and not after.
        for path in remember.iter().filter_map(|path| path.to_str()) {
            tx.execute(
                "INSERT INTO plan_files (path, created_at) VALUES (?1, ?2)
                 ON CONFLICT (path) DO NOTHING",
                (path, now),
            )
            .await?;
        }

        for path in forget.iter().filter_map(|path| path.to_str()) {
            tx.execute("DELETE FROM plan_files WHERE path = ?1", (path,))
                .await?;
        }

        tx.commit().await?;
        Ok(())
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

    pub async fn put_workstream_sessions(
        &mut self,
        sessions: &[&str],
        workstream_id: Option<&str>,
        now: i64,
    ) -> Result<(), Error> {
        if sessions.is_empty() {
            return Ok(());
        }

        let target = workstream_id.filter(|w| !w.trim().is_empty());
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;

        for &session_id in sessions {
            match target {
                Some(ws_id) => {
                    tx.execute(
                        "INSERT INTO workstream_sessions (session_id, workstream_id, created_at)
                         VALUES (?1, ?2, ?3)
                         ON CONFLICT (session_id) DO UPDATE SET workstream_id = excluded.workstream_id",
                        (session_id, ws_id, now),
                    )
                    .await?;
                }
                None => {
                    tx.execute(
                        "DELETE FROM workstream_sessions WHERE session_id = ?1",
                        (session_id,),
                    )
                    .await?;
                }
            }
        }

        tx.commit().await?;
        Ok(())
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

    pub async fn put_triage_states_batch(
        &mut self,
        puts: &[TriageRecord],
        deletes: &[&str],
    ) -> Result<(), Error> {
        if puts.is_empty() && deletes.is_empty() {
            return Ok(());
        }

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;

        for record in puts {
            tx.execute(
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
        }

        for &item_key in deletes {
            tx.execute("DELETE FROM triage_states WHERE item_key = ?1", (item_key,))
                .await?;
        }

        tx.commit().await?;
        Ok(())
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

    pub async fn put_raw_watch_and_event(
        &mut self,
        id: &str,
        record_json: &str,
        created_at: i64,
        updated_at: i64,
        event: Option<(&str, i64, &str)>,
    ) -> Result<(), Error> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;

        if let Some((ev_id, fired_at, ev_json)) = event {
            tx.execute(
                "INSERT INTO watch_events (id, watch_id, fired_at, record)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (id) DO UPDATE SET record = excluded.record",
                (ev_id, id, fired_at, ev_json),
            )
            .await?;
        }

        tx.execute(
            "INSERT INTO watches (id, record, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (id) DO UPDATE SET
                 record = excluded.record,
                 updated_at = excluded.updated_at",
            (id, record_json, created_at, updated_at),
        )
        .await?;
        tx.commit().await?;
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

    pub async fn put_node_edge_and_pin(
        &mut self,
        a_uri: &str,
        b_uri: &str,
        kind: &str,
        note: Option<&str>,
        pin: Option<&PinnedEdge>,
        now: i64,
    ) -> Result<(), Error> {
        let (first, second) = if a_uri <= b_uri {
            (a_uri, b_uri)
        } else {
            (b_uri, a_uri)
        };
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;

        if let Some(edge) = pin {
            let hint = edge.hint.as_ref().map(to_json).transpose()?;
            tx.execute(
                "INSERT INTO pinned_edges (session_id, key, hint, note, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (session_id, key) DO UPDATE SET
                     hint = excluded.hint,
                     note = COALESCE(excluded.note, pinned_edges.note)",
                (
                    edge.session_id.as_str(),
                    to_json(&edge.key)?,
                    hint,
                    edge.note.as_deref(),
                    now,
                ),
            )
            .await?;
        }

        tx.execute(
            "INSERT INTO node_edges (a_uri, b_uri, kind, note, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (a_uri, b_uri, kind) DO UPDATE SET
                 note = COALESCE(excluded.note, node_edges.note)",
            (first, second, kind, note, now),
        )
        .await?;
        tx.commit().await?;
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
        about: &ReplyMeta,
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

    pub async fn delete_replies_for_session(&self, session_id: &str) -> Result<Vec<String>, Error> {
        let mut rows = self
            .conn
            .query(
                "SELECT digest FROM model_replies WHERE session_id = ?1",
                (session_id,),
            )
            .await?;
        let mut digests = Vec::new();

        while let Some(row) = rows.next().await? {
            digests.push(row.get::<String>(0)?);
        }

        drop(rows);

        if !digests.is_empty() {
            self.conn
                .execute(
                    "DELETE FROM model_replies WHERE session_id = ?1",
                    (session_id,),
                )
                .await?;
        }

        Ok(digests)
    }

    pub async fn delete_replies_by_task(&self, task: &str) -> Result<Vec<String>, Error> {
        let mut rows = self
            .conn
            .query("SELECT digest FROM model_replies WHERE task = ?1", (task,))
            .await?;
        let mut digests = Vec::new();

        while let Some(row) = rows.next().await? {
            digests.push(row.get::<String>(0)?);
        }

        drop(rows);

        if !digests.is_empty() {
            self.conn
                .execute("DELETE FROM model_replies WHERE task = ?1", (task,))
                .await?;
        }

        Ok(digests)
    }

    pub async fn entity_overrides(&self) -> Result<Vec<EntityOverride>, Error> {
        let mut rows = self
            .conn
            .query(
                "SELECT record FROM entity_overrides ORDER BY updated_at DESC, uri",
                (),
            )
            .await?;
        let mut out = Vec::new();

        while let Some(row) = rows.next().await? {
            let raw: String = row.get(0)?;

            if let Ok(rec) = serde_json::from_str::<EntityOverride>(&raw) {
                out.push(rec);
            }
        }

        Ok(out)
    }

    pub async fn put_entity_override(&self, record: &EntityOverride) -> Result<(), Error> {
        self.conn
            .execute(
                "INSERT INTO entity_overrides (uri, record, updated_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT (uri) DO UPDATE SET
                     record = excluded.record,
                     updated_at = excluded.updated_at",
                (record.uri.as_str(), to_json(record)?, record.updated_at),
            )
            .await?;

        Ok(())
    }

    pub async fn delete_entity_override(&self, uri: &str) -> Result<bool, Error> {
        let removed = self
            .conn
            .execute("DELETE FROM entity_overrides WHERE uri = ?1", (uri,))
            .await?;

        Ok(removed > 0)
    }

    pub async fn project_dashboard_overrides(
        &self,
    ) -> Result<Vec<ProjectDashboardOverride>, Error> {
        let mut rows = self
            .conn
            .query(
                "SELECT record FROM project_dashboard_overrides ORDER BY updated_at DESC, project_id",
                (),
            )
            .await?;
        let mut out = Vec::new();

        while let Some(row) = rows.next().await? {
            let raw: String = row.get(0)?;

            if let Ok(rec) = serde_json::from_str::<ProjectDashboardOverride>(&raw) {
                out.push(rec);
            }
        }

        Ok(out)
    }

    pub async fn put_project_dashboard_override(
        &self,
        record: &ProjectDashboardOverride,
    ) -> Result<(), Error> {
        self.conn
            .execute(
                "INSERT INTO project_dashboard_overrides (project_id, record, updated_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT (project_id) DO UPDATE SET
                     record = excluded.record,
                     updated_at = excluded.updated_at",
                (
                    record.project_id.as_str(),
                    to_json(record)?,
                    record.updated_at,
                ),
            )
            .await?;

        Ok(())
    }

    pub async fn delete_project_dashboard_override(&self, project_id: &str) -> Result<bool, Error> {
        let removed = self
            .conn
            .execute(
                "DELETE FROM project_dashboard_overrides WHERE project_id = ?1",
                (project_id,),
            )
            .await?;

        Ok(removed > 0)
    }

    pub async fn suggestions(&self) -> Result<Vec<SuggestionRecord>, Error> {
        let mut rows = self
            .conn
            .query(
                "SELECT record FROM suggestions ORDER BY updated_at DESC, id",
                (),
            )
            .await?;
        let mut out = Vec::new();

        while let Some(row) = rows.next().await? {
            let raw: String = row.get(0)?;

            if let Ok(rec) = serde_json::from_str::<SuggestionRecord>(&raw) {
                out.push(rec);
            }
        }

        Ok(out)
    }

    pub async fn put_suggestion(&self, record: &SuggestionRecord) -> Result<(), Error> {
        self.conn
            .execute(
                "INSERT INTO suggestions (id, status, record, updated_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (id) DO UPDATE SET
                     status = excluded.status,
                     record = excluded.record,
                     updated_at = excluded.updated_at",
                (
                    record.id.as_str(),
                    record.status.as_str(),
                    to_json(record)?,
                    record.updated_at,
                ),
            )
            .await?;

        Ok(())
    }

    pub async fn delete_suggestion(&self, id: &str) -> Result<bool, Error> {
        let removed = self
            .conn
            .execute("DELETE FROM suggestions WHERE id = ?1", (id,))
            .await?;

        Ok(removed > 0)
    }

    pub async fn orchestrator_sessions(&self) -> Result<Vec<OrchestratorSessionRecord>, Error> {
        let mut rows = self
            .conn
            .query(
                "SELECT session_id, harness, title, cwd, transcript_path, active, created_at, updated_at
                 FROM orchestrator_sessions
                 ORDER BY active DESC, updated_at DESC, session_id",
                (),
            )
            .await?;
        let mut out = Vec::new();

        while let Some(row) = rows.next().await? {
            let harness_raw: String = row.get(1)?;
            let harness = match harness_raw.as_str() {
                "claude" => HarnessKind::Claude,
                "agy" | "antigravity" => HarnessKind::Antigravity,
                "gemini" => HarnessKind::Gemini,
                "codex" => HarnessKind::Codex,
                "pi" => HarnessKind::Pi,
                _ => HarnessKind::Omp,
            };
            let active: i64 = row.get(5)?;
            out.push(OrchestratorSessionRecord {
                session_id: row.get(0)?,
                harness,
                title: row.get(2)?,
                cwd: row.get(3)?,
                transcript_path: row.get(4)?,
                active: active != 0,
                created_at: row.get(6)?,
                updated_at: row.get(7)?,
            });
        }

        Ok(out)
    }

    pub async fn put_orchestrator_session(
        &mut self,
        record: &OrchestratorSessionRecord,
    ) -> Result<(), Error> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;

        if record.active {
            tx.execute("UPDATE orchestrator_sessions SET active = 0", ())
                .await?;
        }

        let harness = match record.harness {
            HarnessKind::Omp => "omp",
            HarnessKind::Claude => "claude",
            HarnessKind::Antigravity => "agy",
            HarnessKind::Gemini => "gemini",
            HarnessKind::Codex => "codex",
            HarnessKind::Pi => "pi",
        };
        tx.execute(
            "INSERT INTO orchestrator_sessions
                 (session_id, harness, title, cwd, transcript_path, active, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT (session_id) DO UPDATE SET
                 harness = excluded.harness,
                 title = COALESCE(excluded.title, orchestrator_sessions.title),
                 cwd = excluded.cwd,
                 transcript_path = COALESCE(excluded.transcript_path, orchestrator_sessions.transcript_path),
                 active = excluded.active,
                 updated_at = excluded.updated_at",
            (
                record.session_id.as_str(),
                harness,
                record.title.as_deref(),
                record.cwd.as_str(),
                record.transcript_path.as_deref(),
                i64::from(record.active),
                record.created_at,
                record.updated_at,
            ),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn set_active_orchestrator_session(
        &mut self,
        session_id: Option<&str>,
        now: i64,
    ) -> Result<(), Error> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;
        tx.execute("UPDATE orchestrator_sessions SET active = 0", ())
            .await?;

        if let Some(sid) = session_id {
            tx.execute(
                "UPDATE orchestrator_sessions SET active = 1, updated_at = ?2 WHERE session_id = ?1",
                (sid, now),
            )
            .await?;
        }

        tx.commit().await?;
        Ok(())
    }

    /// Records that a build needed `row` at `now`. A row that does not exist
    /// is left absent. Callers space these out: once a day per row is enough
    /// for [`Store::prune`].
    pub async fn mark_used(&self, row: CacheKey<'_>, now: i64) -> Result<(), Error> {
        match row {
            // The transcript's owner is set too, which fills it in on rows
            // written before the column existed.
            CacheKey::Transcript { path, session_id } => {
                self.conn
                    .execute(
                        "UPDATE transcripts SET used_at = ?1, session_id = ?2 WHERE path = ?3",
                        (now, session_id, path),
                    )
                    .await?
            }
            CacheKey::Object(key) => {
                self.conn
                    .execute(
                        "UPDATE objects SET used_at = ?1 WHERE key = ?2",
                        (now, to_json(key)?),
                    )
                    .await?
            }
            CacheKey::Branch(session_id) => {
                self.conn
                    .execute(
                        "UPDATE branches SET used_at = ?1 WHERE session_id = ?2",
                        (now, session_id),
                    )
                    .await?
            }
            CacheKey::Reply(digest) => {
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

    pub async fn mark_used_batch(&mut self, rows: &[CacheKey<'_>], now: i64) -> Result<(), Error> {
        if rows.is_empty() {
            return Ok(());
        }

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;

        for row in rows {
            match *row {
                CacheKey::Transcript { path, session_id } => {
                    tx.execute(
                        "UPDATE transcripts SET used_at = ?1, session_id = ?2 WHERE path = ?3",
                        (now, session_id, path),
                    )
                    .await?;
                }
                CacheKey::Object(key) => {
                    tx.execute(
                        "UPDATE objects SET used_at = ?1 WHERE key = ?2",
                        (now, to_json(key)?),
                    )
                    .await?;
                }
                CacheKey::Branch(session_id) => {
                    tx.execute(
                        "UPDATE branches SET used_at = ?1 WHERE session_id = ?2",
                        (now, session_id),
                    )
                    .await?;
                }
                CacheKey::Reply(digest) => {
                    tx.execute(
                        "UPDATE model_replies SET used_at = ?1 WHERE digest = ?2",
                        (now, digest),
                    )
                    .await?;
                }
            }
        }

        tx.commit().await?;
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
    pub async fn prune(
        &mut self,
        cutoff: i64,
        sessions: &HashSet<&str>,
    ) -> Result<PruneCounts, Error> {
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

        let mut branches = tx
            .execute("DELETE FROM branches WHERE used_at < ?1", (cutoff,))
            .await?;
        let mut model_replies = tx
            .execute("DELETE FROM model_replies WHERE used_at < ?1", (cutoff,))
            .await?;

        for session_id in &deleted {
            tx.execute(
                "DELETE FROM pinned_edges WHERE session_id = ?1",
                (session_id.as_str(),),
            )
            .await?;
            tx.execute(
                "DELETE FROM muted_overlaps WHERE session_a = ?1 OR session_b = ?1",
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
            let session_uri = format!("session:{session_id}");
            tx.execute(
                "DELETE FROM node_edges WHERE a_uri = ?1 OR b_uri = ?1",
                (session_uri.as_str(),),
            )
            .await?;
            branches += tx
                .execute(
                    "DELETE FROM branches WHERE session_id = ?1",
                    (session_id.as_str(),),
                )
                .await?;
            model_replies += tx
                .execute(
                    "DELETE FROM model_replies WHERE session_id = ?1",
                    (session_id.as_str(),),
                )
                .await?;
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
        let objects = tx
            .execute("DELETE FROM objects WHERE used_at < ?1", (cutoff,))
            .await?;
        tx.commit().await?;

        Ok(PruneCounts {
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

fn to_json<T: serde::Serialize>(value: &T) -> Result<String, Error> {
    serde_json::to_string(value).map_err(|err| Error::Corrupt(err.to_string()))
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

    async fn looked_up(store: &mut Store, number: u64, at: i64) {
        let stored = StoredResolution {
            key: object(number),
            fetched_at: at,
            resolution: Resolution::Unresolved {
                reason: "not found".into(),
            },
        };
        store.put_resolutions(&[stored]).await.unwrap();
    }

    fn about(task: &'static str, session: Option<&str>) -> ReplyMeta {
        ReplyMeta {
            task,
            session_id: session.map(str::to_owned),
        }
    }

    #[tokio::test]
    async fn a_row_says_when_it_was_made_rewritten_and_last_used_and_for_which_session() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(&dir.path().join("s.db"), 50).await.unwrap();
        let facts = Facts::default();

        store
            .put_facts("/t/a.jsonl", "s1", &facts, 100)
            .await
            .unwrap();
        store
            .put_facts("/t/a.jsonl", "s1", &facts, 200)
            .await
            .unwrap();
        let transcript = CacheKey::Transcript {
            path: "/t/a.jsonl",
            session_id: "s1",
        };
        store.mark_used(transcript, 300).await.unwrap();
        store.put_branch("s1", "main", 100).await.unwrap();
        store.put_branch("s1", "feature", 200).await.unwrap();
        store.mark_used(CacheKey::Branch("s1"), 300).await.unwrap();
        looked_up(&mut store, 7, 100).await;
        looked_up(&mut store, 7, 200).await;
        store
            .mark_used(CacheKey::Object(&object(7)), 300)
            .await
            .unwrap();
        let summary = about("session-summary", Some("s1"));
        store
            .put_reply("d1", &summary, "a reply", 100)
            .await
            .unwrap();
        store.mark_used(CacheKey::Reply("d1"), 300).await.unwrap();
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
            PruneCounts::default()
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
        let used = CacheKey::Transcript {
            path: &revived,
            session_id: "kept",
        };
        store.mark_used(used, current).await.unwrap();

        looked_up(&mut store, 1, old).await;
        looked_up(&mut store, 2, current).await;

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
            PruneCounts {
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
            PruneCounts::default()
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
            .put_workstream_sessions(&["s1"], Some("ws-1"), 100)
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
            .put_raw_watch_and_event(
                "w-1",
                r#"{"id":"w-1"}"#,
                100,
                100,
                Some(("wev-1", 100, r#"{"id":"wev-1"}"#)),
            )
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
        store
            .put_muted_overlap("s-gone", "s-other", 500)
            .await
            .unwrap();
        store
            .put_superseded_session("s-gone", "s-other", 500)
            .await
            .unwrap();
        store
            .put_workstream_sessions(&["s-gone"], Some("ws-any"), 500)
            .await
            .unwrap();
        store
            .put_node_edge_and_pin("session:s-gone", "object:abc", "linked", None, None, 500)
            .await
            .unwrap();
        store
            .put_triage_states_batch(
                &[TriageRecord {
                    item_key: "old-item".into(),
                    disposition: TriageDisposition::Seen,
                    state_digest: "d".into(),
                    updated_at: 100,
                }],
                &[],
            )
            .await
            .unwrap();
        store
            .put_raw_watch_and_event(
                "w-keep",
                r#"{"id":"w-keep"}"#,
                500,
                500,
                Some(("wev-old", 100, r#"{"id":"wev-old"}"#)),
            )
            .await
            .unwrap();

        let pruned = store.prune(400, &HashSet::new()).await.unwrap();
        assert_eq!(pruned.transcripts, 1);
        assert_eq!(pruned.triage_states, 1);
        assert_eq!(pruned.watch_events, 1);
        assert!(store.pinned_edges().await.unwrap().is_empty());
        assert!(store.node_edges().await.unwrap().is_empty());
        assert!(store.muted_overlaps().await.unwrap().is_empty());
        assert!(store.superseded_sessions().await.unwrap().is_empty());
        assert!(store.workstream_sessions().await.unwrap().is_empty());
        assert!(store.triage_states().await.unwrap().is_empty());
        assert!(store.raw_watch_events(50).await.unwrap().is_empty());
    }
}

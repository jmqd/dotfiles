//! Work the engine wants done outside its loop: asking the harnesses which
//! sessions are open, probing git worktrees, and looking objects up on
//! GitHub. A fetch borrows nothing of the engine, so it runs on any task;
//! the engine applies what it came to.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use tokio::task::JoinSet;

use crate::discover;
use crate::engine::{Trouble, unix_millis};
use crate::github::{self, BatchResult, Discovery, Lookup, LookupError};
use crate::harness::{self, HarnessKind};
use crate::worktree;

/// The programs fetches run.
pub struct Tools {
    pub omp: PathBuf,
    pub claude: PathBuf,
    pub lsof: PathBuf,
    pub git: PathBuf,
    pub gh: PathBuf,
}

/// Which kind of fetch; at most one of each is under way.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FetchKind {
    Liveness,
    Worktrees,
    GitHub,
}

/// Work the engine wants done outside its loop.
pub enum Fetch {
    Liveness(LivenessRequest),
    Worktrees(worktree::Request),
    GitHub(GitHubRequest),
}

impl Fetch {
    pub fn kind(&self) -> FetchKind {
        match self {
            Fetch::Liveness(_) => FetchKind::Liveness,
            Fetch::Worktrees(_) => FetchKind::Worktrees,
            Fetch::GitHub(_) => FetchKind::GitHub,
        }
    }
}

/// What a fetch came to.
pub enum Fetched {
    Liveness(LivenessReading),
    Worktrees(worktree::Reading),
    GitHub(GitHubReading),
    /// The task of a fetch of this kind stopped before it ended.
    Stopped(FetchKind),
}

/// Which harnesses to ask about which sessions.
#[derive(Debug, Default)]
pub struct LivenessRequest {
    /// Every session listed when the request was made: the reading covers
    /// them, and no other.
    pub ids: HashSet<String>,
    /// Sessions of roots with an omp lease.
    pub leased: Vec<String>,
    /// Whether to ask `claude agents`.
    pub claude: bool,
    /// Antigravity presence directories, whose open lock files name the
    /// open sessions.
    pub presence: Vec<PathBuf>,
    /// Session directories of roots (by index) whose open transcripts are
    /// the open sessions.
    pub transcripts: Vec<(usize, PathBuf)>,
}

/// What the harnesses said about which sessions are open. A source that
/// was not asked is `None`; one that failed holds why.
#[derive(Debug)]
pub struct LivenessReading {
    pub covered: HashSet<String>,
    pub leases: Result<HashSet<String>, String>,
    pub claude: Option<Result<HashSet<String>, String>>,
    pub antigravity: Option<Result<HashSet<String>, String>>,
    pub transcripts: HashMap<usize, Result<HashSet<PathBuf>, String>>,
}

/// GitHub requests to send: the light discovery of the user's open pull
/// requests, then lookups in requests of `batch` items, at most
/// [`GITHUB_REQUESTS`] of them.
#[derive(Debug)]
pub struct GitHubRequest {
    pub discover: bool,
    pub lookups: Vec<Lookup>,
    pub batch: usize,
}

/// Lookup requests one GitHub fetch sends, so its results land and are
/// shown while more wait.
pub const GITHUB_REQUESTS: usize = 3;

/// A lookup request that failed, and how many items it held.
#[derive(Debug)]
pub struct Failure {
    pub items: usize,
    pub error: LookupError,
}

/// What GitHub said: the discovery when it was asked for, and each lookup
/// request in order. Requests stop at the first that fails, which leaves
/// the rest to the next fetch.
#[derive(Debug, Default)]
pub struct GitHubReading {
    pub discovery: Option<Result<Discovery, LookupError>>,
    pub lookups: Vec<Result<BatchResult, Failure>>,
}

/// Items in the first lookup request, and the most in any. GitHub stops a
/// query at 10 s, and pull requests with all their fields take most of a
/// second each when it is busy.
const FIRST_BATCH: usize = 16;
const MAX_BATCH: usize = 32;
/// Items a batch grows by after a request that succeeded.
const BATCH_STEP: usize = 4;
/// The pause after a failed request, doubled after each one that follows,
/// up to the longest.
const FIRST_BACKOFF: Duration = Duration::from_secs(5);
const MAX_BACKOFF: Duration = Duration::from_secs(5 * 60);

/// Which kind of GitHub request a success or failure was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GitHubCall {
    /// The light listing of the user's open pull requests.
    Discovery,
    /// A lookup request of `items` objects and branches.
    Lookup { items: usize },
}

impl GitHubCall {
    fn name(self) -> &'static str {
        match self {
            GitHubCall::Discovery => "discovery",
            GitHubCall::Lookup { .. } => "lookup",
        }
    }
}

/// How requests of one kind have been going: every failure pauses them
/// for longer, and a success ends the pause.
#[derive(Debug, Default)]
pub struct Pace {
    pub last_success: Option<SystemTime>,
    /// Requests that failed since the last that succeeded.
    pub failures: u32,
    pub last_error: Option<(SystemTime, String)>,
    /// No request is sent before this.
    pub retry_at: Option<Instant>,
    /// `retry_at` as a wall-clock time, for the page.
    retry_wall: Option<SystemTime>,
    /// The first failure since the last request that succeeded.
    failing_since: Option<SystemTime>,
}

impl Pace {
    /// Whether a request may be sent at `now`.
    pub fn ready(&self, now: Instant) -> bool {
        self.retry_at.is_none_or(|at| now >= at)
    }

    fn trouble(&self, about: &str) -> Option<Trouble> {
        let (since, (_, error)) = self.failing_since.zip(self.last_error.as_ref())?;

        Some(Trouble {
            since: unix_millis(since),
            failures: self.failures,
            error: crate::transcript::clip(&format!("{about}{error}"), 300),
            retry_at: self.retry_wall.map(unix_millis),
            last_ok: self.last_success.map(unix_millis),
        })
    }

    fn succeeded(&mut self, call: GitHubCall) {
        if self.failures > 0 {
            tracing::info!(
                request = call.name(),
                failures = self.failures,
                error = self.last_error.as_ref().map_or("", |(_, e)| e.as_str()),
                "GitHub requests recovered"
            );
        }

        *self = Pace {
            last_success: Some(SystemTime::now()),
            ..Pace::default()
        };
    }

    /// Notes a failure at `now` and returns the pause it calls for.
    fn failed(&mut self, now: Instant, error: &LookupError) -> Duration {
        self.failures = self.failures.saturating_add(1);
        let pause = FIRST_BACKOFF
            .saturating_mul(1 << self.failures.saturating_sub(1).min(16))
            .min(MAX_BACKOFF);
        let wall = SystemTime::now();
        self.retry_at = Some(now + pause);
        self.retry_wall = Some(wall + pause);
        self.failing_since.get_or_insert(wall);
        self.last_error = Some((wall, error.message().to_owned()));

        pause
    }
}

/// How GitHub requests have been going, and so how they are paced.
/// Lookups and discovery are paced apart: a discovery that gets through
/// says nothing of lookups, which carry heavier fields. A transient
/// lookup failure halves the batch; a lookup success grows it again.
#[derive(Debug)]
pub struct GitHubHealth {
    /// Items per lookup request.
    pub batch: usize,
    pub lookups: Pace,
    pub discovery: Pace,
}

impl Default for GitHubHealth {
    fn default() -> GitHubHealth {
        GitHubHealth {
            batch: FIRST_BATCH,
            lookups: Pace::default(),
            discovery: Pace::default(),
        }
    }
}

impl GitHubHealth {
    /// What the page is told while requests fail: lookups first, as titles,
    /// states and checks go stale with them.
    pub fn trouble(&self) -> Option<Trouble> {
        self.lookups
            .trouble("")
            .or_else(|| self.discovery.trouble("Listing your open pull requests: "))
    }

    fn pace(&mut self, call: GitHubCall) -> &mut Pace {
        match call {
            GitHubCall::Discovery => &mut self.discovery,
            GitHubCall::Lookup { .. } => &mut self.lookups,
        }
    }

    /// Notes a request that succeeded.
    pub fn succeeded(&mut self, call: GitHubCall) {
        self.pace(call).succeeded(call);

        match call {
            GitHubCall::Lookup { .. } => {
                self.batch = (self.batch + BATCH_STEP).min(MAX_BATCH);
            }
            GitHubCall::Discovery => {}
        }
    }

    /// Notes a request that failed at `now`.
    pub fn failed(&mut self, now: Instant, call: GitHubCall, error: &LookupError) {
        let pause = self.pace(call).failed(now, error);

        let items = match call {
            GitHubCall::Lookup { items } => {
                if error.is_transient() {
                    self.batch = (self.batch.min(items) / 2).max(1);
                }

                Some(items)
            }
            GitHubCall::Discovery => None,
        };

        let batch = self.batch;
        let pace = self.pace(call);
        tracing::warn!(
            request = call.name(),
            items,
            batch,
            failures = pace.failures,
            retry_in_s = pause.as_secs(),
            last_success = ?pace.last_success,
            error = error.message(),
            "a GitHub request failed"
        );
    }
}

/// Runs one fetch.
pub async fn run(tools: &Tools, fetch: Fetch) -> Fetched {
    let kind = fetch.kind();
    let started = Instant::now();
    let fetched = match fetch {
        Fetch::Liveness(request) => Fetched::Liveness(liveness(tools, request).await),
        Fetch::Worktrees(request) => Fetched::Worktrees(worktree::probe(&tools.git, request).await),
        Fetch::GitHub(request) => Fetched::GitHub(github(tools, request).await),
    };
    tracing::debug!(
        ?kind,
        ms = started.elapsed().as_millis() as u64,
        "a fetch ended"
    );

    fetched
}

async fn liveness(tools: &Tools, request: LivenessRequest) -> LivenessReading {
    let LivenessRequest {
        ids,
        leased,
        claude,
        presence,
        transcripts,
    } = request;
    let leases = async {
        if leased.is_empty() {
            Ok(HashSet::new())
        } else {
            let leased: Vec<&str> = leased.iter().map(String::as_str).collect();
            discover::held_leases(&tools.omp, &leased).await
        }
    };
    let claude = async {
        if claude {
            Some(harness::active_claude_sessions(&tools.claude).await)
        } else {
            None
        }
    };
    let antigravity = async {
        if presence.is_empty() {
            return None;
        }

        let mut set = JoinSet::new();

        for dir in presence {
            let lsof = tools.lsof.clone();
            set.spawn(async move { harness::open_files_in_dir(&lsof, &dir, false).await });
        }

        let mut ids = HashSet::new();
        let mut failed = None;

        while let Some(joined) = set.join_next().await {
            match joined {
                Ok(Ok(paths)) => {
                    for path in paths {
                        if path.extension().is_some_and(|e| e == "lock")
                            && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
                        {
                            ids.insert(HarnessKind::Antigravity.format_id(stem));
                        }
                    }
                }
                Ok(Err(err)) => failed = Some(err),
                Err(err) => failed = Some(err.to_string()),
            }
        }

        Some(match failed {
            Some(err) if ids.is_empty() => Err(err),
            _ => Ok(ids),
        })
    };
    let open = async {
        let mut set = JoinSet::new();

        for (root, dir) in transcripts {
            let lsof = tools.lsof.clone();
            set.spawn(async move { (root, harness::open_files_in_dir(&lsof, &dir, true).await) });
        }

        let mut open = HashMap::new();

        while let Some(joined) = set.join_next().await {
            if let Ok((root, found)) = joined {
                open.insert(root, found);
            }
        }

        open
    };
    let (leases, claude, antigravity, transcripts) =
        tokio::join!(leases, claude, antigravity, open);

    LivenessReading {
        covered: ids,
        leases,
        claude,
        antigravity,
        transcripts,
    }
}

async fn github(tools: &Tools, request: GitHubRequest) -> GitHubReading {
    let mut reading = GitHubReading::default();

    // Discovery is a request of its own: a failure there leaves lookups to
    // go ahead.
    if request.discover {
        reading.discovery = Some(github::discover(&tools.gh).await);
    }

    for chunk in request
        .lookups
        .chunks(request.batch.max(1))
        .take(GITHUB_REQUESTS)
    {
        match github::resolve_batch(&tools.gh, chunk).await {
            Ok(batch) => reading.lookups.push(Ok(batch)),
            Err(error) => {
                reading.lookups.push(Err(Failure {
                    items: chunk.len(),
                    error,
                }));
                break;
            }
        }
    }

    reading
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_failure_pauses_lookups_twice_as_long_up_to_five_minutes_and_a_success_ends_it() {
        let mut health = GitHubHealth::default();
        let start = Instant::now();
        let gave_out = LookupError::Transient("HTTP 502".into());
        let pauses: Vec<u64> = (0..9)
            .map(|_| {
                let items = health.batch;
                health.failed(start, GitHubCall::Lookup { items }, &gave_out);
                health
                    .lookups
                    .retry_at
                    .unwrap()
                    .duration_since(start)
                    .as_secs()
            })
            .collect();
        assert_eq!(pauses, [5, 10, 20, 40, 80, 160, 300, 300, 300]);
        assert_eq!(health.batch, 1);
        assert!(!health.lookups.ready(start + Duration::from_secs(299)));

        health.succeeded(GitHubCall::Lookup { items: 1 });
        assert!(health.lookups.ready(start));
        assert_eq!(health.lookups.failures, 0);
        assert_eq!(health.batch, 1 + BATCH_STEP);

        // A failure that is not GitHub giving out pauses lookups but keeps
        // the batch.
        let signed_out = LookupError::Failed("gh: not logged in".into());
        health.failed(start, GitHubCall::Lookup { items: 5 }, &signed_out);
        assert_eq!(health.batch, 1 + BATCH_STEP);
        assert!(!health.lookups.ready(start));
    }

    #[test]
    fn lookups_grow_no_larger_than_the_most_github_answers_in_time() {
        let mut health = GitHubHealth::default();

        for _ in 0..20 {
            health.succeeded(GitHubCall::Lookup {
                items: health.batch,
            });
        }

        assert_eq!(health.batch, MAX_BATCH);

        // Discoveries that get through grow nothing.
        let mut health = GitHubHealth::default();

        for _ in 0..3 {
            health.succeeded(GitHubCall::Discovery);
        }

        assert_eq!(health.batch, FIRST_BATCH);
    }

    #[test]
    fn a_discovery_that_gets_through_does_not_end_the_pause_of_failing_lookups() {
        let mut health = GitHubHealth::default();
        let start = Instant::now();
        let gave_out = LookupError::Transient("HTTP 502".into());

        for _ in 0..3 {
            health.failed(start, GitHubCall::Lookup { items: 16 }, &gave_out);
        }

        health.succeeded(GitHubCall::Discovery);

        assert_eq!(health.lookups.failures, 3);
        assert!(!health.lookups.ready(start + Duration::from_secs(19)));
        assert!(health.lookups.ready(start + Duration::from_secs(20)));
        assert!(health.trouble().is_some());

        // And a failing discovery pauses only discovery, and leaves the
        // lookup batch as it was.
        let mut health = GitHubHealth::default();
        health.failed(start, GitHubCall::Discovery, &gave_out);
        assert!(health.lookups.ready(start));
        assert!(!health.discovery.ready(start));
        assert_eq!(health.batch, FIRST_BATCH);
        let trouble = health.trouble().unwrap();
        assert!(trouble.error.starts_with("Listing your open pull requests"));
    }
}

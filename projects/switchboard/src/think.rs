//! The model-backed parts of the graph: session names and summaries, groups
//! of sessions, and Slack threads inferred from links and pasted text.
//!
//! A build never waits for the model. It uses the replies already stored and
//! records the questions it still wants answered; the daemon's loop asks them
//! and the next build picks the replies up. Everything the model contributes
//! to an object is marked as inferred.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::acp;
use crate::engine::{
    Activity, DiscoveredSession, Engine, LlmPolicy, MergedEdge, MergedSession, ObjectDetail,
    ObjectKind, OverlapView, ProjectPhase, ProjectView, SessionView, SightingRef, StateView,
    Summary, SummaryOrigin, TitleOrigin,
};
use crate::github::{CiState, Resolution, ReviewDecision};
use crate::harness::{self, HarnessKind};
use crate::llm::{
    self, CandidateObject, LlmRunner, PastedThread, PreviousProject, ProjectPrInput,
    ProjectSessionInput, SessionDigest, SessionObjects,
};
use crate::object::{EdgeKind, ObjectKey, ellipsize, hex};
use crate::relate::{self, OverlapSeverity, Reason};
use crate::review_queue::{self, Blocks, ReviewBadge};
use crate::store::{self, ReplyMeta};
use crate::transcript::{EvidenceError, Sighting, clip};

/// Which configured model answers a queued question.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelSlot {
    Main,
    Project,
}

/// A queued model prompt ready to run on the slot named by [`Self::slot`].
pub struct PendingAsk {
    pub digest: String,
    pub slot: ModelSlot,
    pub prompt: String,
}

/// Pause after a model call fails outright.
const MODEL_BACKOFF: Duration = Duration::from_secs(300);

/// A question for the model. The Slack questions quote a transcript entry,
/// which is read only when the question is actually asked.
pub(crate) enum Ask {
    Ready(String),
    SlackThread {
        harness: HarnessKind,
        path: PathBuf,
        place: Sighting,
    },
    SlackTitle {
        harness: HarnessKind,
        path: PathBuf,
        place: Sighting,
        url: String,
    },
}

/// Title, topic tag, and summaries produced for one session.
#[derive(Clone)]
pub(crate) struct Narration {
    pub(crate) title: String,
    pub(crate) title_origin: TitleOrigin,
    pub(crate) topic: Option<String>,
    pub(crate) short_summary: Option<String>,
    pub(crate) summary: Option<Summary>,
    pub(crate) pending: bool,
}

/// What the model said about an object.
pub(crate) struct Inference {
    pub(crate) title: String,
    pub(crate) basis: &'static str,
    pub(crate) participants: Vec<String>,
    pub(crate) channel: Option<String>,
}

/// Most objects put to the model as what a session may be about. The
/// strongest evidence comes first, so the ones cut are the least likely.
const OFFERED_OBJECTS: usize = 12;
/// Of those, the most that the session only mentions, and how often it must
/// have mentioned one. An agent that works on a pull request through git
/// never touches it with a tool: the session only names it, again and again.
const OFFERED_MENTIONS: usize = 6;
const MENTIONS_TO_OFFER: u32 = 3;
/// Longest object title quoted in that question, in characters.
const OFFERED_TITLE_CHARS: usize = 120;

/// The objects a session only mentions, but often enough that it may be
/// about them, the most mentioned first. They are pull requests and issues
/// of the repository the session works in: what it names from elsewhere is
/// reading matter, such as the addresses in a test it wrote.
pub(crate) fn often_named(parts: &MergedSession) -> Vec<ObjectKey> {
    let Some(repository) = parts.repository.as_deref() else {
        return Vec::new();
    };
    let mut named: Vec<(&ObjectKey, &MergedEdge)> = parts
        .edges
        .iter()
        .filter(|(key, edge)| {
            edge.kind == EdgeKind::Mentioned
                && edge.count >= MENTIONS_TO_OFFER
                && matches!(key, ObjectKey::GitHub { repo, .. } if repo == repository)
        })
        .collect();
    named.sort_by(|(a_key, a), (b_key, b)| b.count.cmp(&a.count).then_with(|| a_key.cmp(b_key)));
    named
        .into_iter()
        .take(OFFERED_MENTIONS)
        .map(|(key, _)| key.clone())
        .collect()
}

/// An object a session links strongly, as the question of what the session
/// is about describes it.
pub(crate) struct Linked {
    key: ObjectKey,
    evidence: EdgeKind,
    count: u32,
    kind: ObjectKind,
    title: String,
    state: StateView,
}

impl Linked {
    pub(crate) fn of(key: &ObjectKey, edge: &MergedEdge, detail: &ObjectDetail) -> Linked {
        Linked {
            key: key.clone(),
            evidence: edge.kind,
            count: edge.count,
            kind: detail.view.kind,
            title: clip(&detail.title, OFFERED_TITLE_CHARS),
            state: detail.view.state,
        }
    }
}

/// What the model has said about which offered objects a session is about.
enum Pick {
    /// Its answer to the question as it stands: the objects, by position.
    Made(Vec<usize>),
    /// The question has been put and is not answered yet.
    Awaited,
    /// Nothing to go by: the question may not be put, or the answer is
    /// unusable.
    None,
}

fn kind_words(kind: ObjectKind) -> &'static str {
    match kind {
        ObjectKind::PullRequest => "pull request",
        ObjectKind::Issue => "issue",
        ObjectKind::IssueOrPullRequest => "issue or pull request",
        ObjectKind::Commit => "commit",
        ObjectKind::SlackThread => "Slack thread",
        ObjectKind::Link => "link",
    }
}

fn state_words(state: StateView) -> Option<&'static str> {
    match state {
        StateView::Open => Some("open"),
        StateView::Draft => Some("draft"),
        StateView::Merged => Some("merged"),
        StateView::Closed => Some("closed"),
        StateView::Unknown => None,
    }
}

/// A pasted Slack thread the model recognized in one user message.
#[derive(Clone)]
pub(crate) struct PasteFacts {
    thread: PastedThread,
    /// Hashes of the pasted lines, which tell two pastes of one thread apart
    /// from two threads.
    hashes: BTreeSet<String>,
    first_line: String,
}

impl Engine {
    /// How to reach the model; `None` when model use is off.
    pub fn runner(&self) -> Option<LlmRunner> {
        self.cfg.model.clone().map(|model| self.reach(model))
    }

    /// How to reach the model that suggests what might be typed into a box;
    /// `None` when model use is off.
    pub fn suggester(&self) -> Option<LlmRunner> {
        let model = self.cfg.model.as_ref()?;
        let model = self.cfg.suggest_model.as_ref().unwrap_or(model);
        Some(self.reach(model.clone()))
    }

    /// How to reach the model that compiles projects and writes project
    /// dashboards; `None` when model use is off.
    pub fn project_runner(&self) -> Option<LlmRunner> {
        let model = self.cfg.model.as_ref()?;
        let model = self.cfg.project_model.as_ref().unwrap_or(model);
        Some(self.reach(model.clone()))
    }

    fn reach(&self, model: String) -> LlmRunner {
        LlmRunner {
            omp: self.cfg.omp.clone(),
            model,
            cwd: self.cfg.state_dir.clone(),
        }
    }

    fn want(
        &mut self,
        digest: String,
        about: ReplyMeta,
        slot: ModelSlot,
        ask: Ask,
        thinking: LlmPolicy,
    ) {
        if thinking == LlmPolicy::Ask {
            self.wanted.insert(digest, (about, slot, ask));
        }
    }

    /// Up to `room` unanswered questions, marked in flight.
    pub fn next_asks(&mut self, room: usize) -> Vec<PendingAsk> {
        if self.cfg.model.is_none() || self.model_after.is_some_and(|until| Instant::now() < until)
        {
            return Vec::new();
        }
        let digests: Vec<String> = self
            .wanted
            .keys()
            .filter(|digest| {
                !self.in_flight.contains_key(*digest)
                    && !self.replies.contains_key(*digest)
                    && !self.unanswerable.contains(*digest)
            })
            .cloned()
            .collect();
        let mut asks = Vec::new();
        for digest in digests {
            if asks.len() >= room {
                break;
            }

            let (about, slot, ask) = &self.wanted[&digest];
            let slot = *slot;
            let prompt = match ask {
                Ask::Ready(prompt) => Ok(prompt.clone()),
                Ask::SlackThread {
                    harness,
                    path,
                    place,
                } => harness::read_entry(*harness, path, place)
                    .map(|entry| llm::paste_prompt(&entry.text)),
                Ask::SlackTitle {
                    harness,
                    path,
                    place,
                    url,
                } => harness::read_entry(*harness, path, place)
                    .map(|entry| llm::link_title_prompt(url, &entry.text)),
            };
            match prompt {
                Ok(prompt) => {
                    self.in_flight.insert(digest.clone(), about.clone());
                    asks.push(PendingAsk {
                        digest,
                        slot,
                        prompt,
                    });
                }
                // The entry was rewritten away; the question cannot be put.
                Err(EvidenceError::Unavailable) => {
                    self.unanswerable.insert(digest);
                }
                // Transient I/O error: retry on a future pass instead of
                // poisoning.
                Err(EvidenceError::Io(_)) => {}
            }
        }
        asks
    }

    /// Records the outcome of a question from [`Engine::next_asks`]. A reply
    /// is kept whatever it says, so an unusable one is not asked for again
    /// until the question changes. A failed call pauses model use instead.
    pub async fn answered(
        &mut self,
        digest: String,
        reply: Result<String, String>,
    ) -> Result<(), store::Error> {
        // Only a question handed out by `next_asks` has an answer to record.
        let Some(about) = self.in_flight.remove(&digest) else {
            return Ok(());
        };
        match reply {
            Ok(reply) => {
                let now = crate::engine::unix_seconds();
                self.store.put_reply(&digest, &about, &reply, now).await?;
                self.replies.insert(digest, reply);
            }
            Err(reason) => {
                eprintln!("{reason}; pausing model calls");
                self.model_after = Some(Instant::now() + MODEL_BACKOFF);
            }
        }
        Ok(())
    }

    /// A session's name, topic tag, short summary, and detail summary, plus
    /// whether a summary question is still waiting for its model reply.
    pub(crate) fn narrate(
        &mut self,
        session: &DiscoveredSession,
        strong_objects: &[(String, String)],
        thinking: LlmPolicy,
    ) -> Narration {
        let (base_title, origin, topic) = self.base_title(session);
        let recap = self.facts(session).and_then(|facts| {
            facts.recap.as_ref().map(|recap| Summary {
                text: recap.text.clone(),
                origin: SummaryOrigin::Recap,
                // ISO-8601 UTC timestamps of one format order as text.
                stale: recap.at < facts.last_user_at,
            })
        });
        let need_name = !matches!(origin, TitleOrigin::Omp | TitleOrigin::Session);
        let need_summary = recap.as_ref().is_none_or(|recap| recap.stale);
        let question = match (&self.cfg.model, self.facts(session)) {
            (Some(model), Some(facts)) if facts.first_prompt.is_some() => {
                let digest = SessionDigest {
                    title: facts.title.as_deref().or(session.head.title.as_deref()),
                    first_prompt: facts.first_prompt.as_deref(),
                    recent_prompts: &facts.recent_prompts,
                    last_assistant: facts.last_assistant.as_deref(),
                    objects: strong_objects
                        .iter()
                        .map(|(k, l)| (k.as_str(), l.as_str()))
                        .collect(),
                };
                let key = digest.key(model);
                let prompt = (!self.replies.contains_key(&key)).then(|| digest.prompt());
                Some((key, prompt))
            }
            _ => None,
        };
        let Some((key, prompt)) = question else {
            return Narration {
                title: base_title,
                title_origin: origin,
                topic,
                short_summary: None,
                summary: recap,
                pending: false,
            };
        };
        self.uses_reply(&key);
        let pending = prompt.is_some() && thinking == LlmPolicy::Ask;

        if let Some(prompt) = prompt {
            let about = ReplyMeta {
                task: "session-summary",
                session_id: Some(session.head.header.id.clone()),
            };
            self.want(
                key.clone(),
                about,
                ModelSlot::Main,
                Ask::Ready(prompt),
                thinking,
            );
        }
        match self
            .replies
            .get(&key)
            .and_then(|reply| llm::session_summary(reply))
        {
            Some(written) => {
                let (title, title_origin) = if need_name {
                    (written.name, TitleOrigin::Model)
                } else {
                    (base_title, origin)
                };
                let summary = if need_summary {
                    Some(Summary {
                        text: written.summary,
                        origin: SummaryOrigin::Model,
                        stale: false,
                    })
                } else {
                    recap
                };
                Narration {
                    title,
                    title_origin,
                    topic,
                    short_summary: Some(written.short_summary),
                    summary,
                    pending: false,
                }
            }
            None => {
                let waiting = pending && recap.is_none();
                Narration {
                    title: base_title,
                    title_origin: origin,
                    topic,
                    short_summary: None,
                    summary: recap,
                    pending: waiting,
                }
            }
        }
    }

    /// The objects a session is about, among those it links strongly and
    /// those it keeps naming. A pin is the user's word and always counts. For
    /// the rest the model's pick stands once it has made one, and stays
    /// while it is asked again about other links. Before its first pick, and
    /// when its reply is unusable, the objects with the strongest evidence
    /// are; a mention is never evidence enough.
    pub(crate) fn main_objects(
        &mut self,
        session: &DiscoveredSession,
        mut linked: Vec<Linked>,
        thinking: LlmPolicy,
    ) -> BTreeSet<ObjectKey> {
        // Strongest evidence first, then most touched.
        linked.sort_by(|a, b| {
            b.evidence
                .cmp(&a.evidence)
                .then(b.count.cmp(&a.count))
                .then_with(|| a.key.cmp(&b.key))
        });
        let (pinned, mut offered): (Vec<&Linked>, Vec<&Linked>) = linked
            .iter()
            .partition(|object| object.evidence == EdgeKind::Pinned);
        offered.truncate(OFFERED_OBJECTS);
        let mut main: BTreeSet<ObjectKey> =
            pinned.iter().map(|object| object.key.clone()).collect();
        let strongest = offered
            .first()
            .map(|object| object.evidence)
            .filter(|evidence| *evidence >= EdgeKind::Viewed);
        let by_evidence: Vec<ObjectKey> = offered
            .iter()
            .take_while(|object| Some(object.evidence) == strongest)
            .take(llm::MAIN_OBJECTS)
            .map(|object| object.key.clone())
            .collect();
        // The question numbers the objects in an order that stays when one
        // is touched again, so that it is not put again for that alone.
        offered.sort_by(|a, b| b.evidence.cmp(&a.evidence).then_with(|| a.key.cmp(&b.key)));
        let id = &session.head.header.id;
        match self.picked(session, &offered, thinking) {
            Pick::Made(picked) => {
                let keys: Vec<ObjectKey> = picked
                    .into_iter()
                    .map(|index| offered[index].key.clone())
                    .collect();
                main.extend(keys.iter().cloned());

                if thinking == LlmPolicy::Ask {
                    self.last_main.insert(id.clone(), keys);
                }
            }
            // What the model said last stands, for the objects still on
            // offer, until it answers. Falling back on the evidence would
            // show other objects for the seconds the answer takes.
            Pick::Awaited => match self.last_main.get(id) {
                Some(previous) => main.extend(
                    previous
                        .iter()
                        .filter(|key| offered.iter().any(|object| object.key == **key))
                        .cloned(),
                ),
                None => main.extend(by_evidence),
            },
            Pick::None => {
                if thinking == LlmPolicy::Ask {
                    self.last_main.remove(id);
                }
                main.extend(by_evidence);
            }
        }
        main
    }

    /// What the model says about which of `offered` the session is about.
    fn picked(
        &mut self,
        session: &DiscoveredSession,
        offered: &[&Linked],
        thinking: LlmPolicy,
    ) -> Pick {
        // One strongly-linked object leaves nothing to choose, whereas a
        // single frequently-mentioned PR still needs the model to confirm it.
        if offered.is_empty() || (offered.len() == 1 && offered[0].evidence >= EdgeKind::Viewed) {
            return Pick::None;
        }
        let (Some(model), Some(facts)) = (self.cfg.model.as_ref(), self.facts(session)) else {
            return Pick::None;
        };
        let Some(first_prompt) = facts.first_prompt.as_deref() else {
            return Pick::None;
        };
        let names: Vec<String> = offered
            .iter()
            .map(|object| object.key.canonical())
            .collect();
        let question = SessionObjects {
            title: facts.title.as_deref().or(session.head.title.as_deref()),
            first_prompt,
            recent_prompts: &facts.recent_prompts,
            offered: offered
                .iter()
                .zip(&names)
                .map(|(object, name)| CandidateObject {
                    key: name,
                    what: kind_words(object.kind),
                    title: &object.title,
                    state: state_words(object.state),
                    evidence: object.evidence,
                    count: object.count,
                })
                .collect(),
        };
        let key = question.key(model);
        let answer = self
            .replies
            .get(&key)
            .map(|reply| llm::main_objects(reply, offered.len()));
        // Written only for a question that is going to be put.
        let prompt = (answer.is_none() && thinking == LlmPolicy::Ask).then(|| question.prompt());
        self.uses_reply(&key);
        match (answer, prompt) {
            (Some(Some(picked)), _) => Pick::Made(picked),
            (None, Some(prompt)) => {
                let about = ReplyMeta {
                    task: "session-objects",
                    session_id: Some(session.head.header.id.clone()),
                };
                self.want(key, about, ModelSlot::Main, Ask::Ready(prompt), thinking);
                Pick::Awaited
            }
            // The answer is unusable, or the question may not be put.
            (Some(None), _) | (None, None) => Pick::None,
        }
    }

    /// Compiles live sessions and eligible open PRs into a smaller set of
    /// summarized projects using the configured project model, falling back to
    /// deterministic grouping when model use is off, waiting, or unusable.
    /// Returns `(projects, pending)`.
    pub(crate) fn compile_projects(
        &mut self,
        sessions: &[&SessionView],
        prs: &[&ObjectDetail],
        grouping_overlaps: &[OverlapView],
        ctx: &ProjectContext<'_>,
        narrations_pending: bool,
    ) -> (Vec<ProjectView>, bool) {
        if sessions.is_empty() && prs.is_empty() {
            return (Vec::new(), false);
        }

        let Some(model) = self
            .cfg
            .model
            .as_ref()
            .map(|m| self.cfg.project_model.as_deref().unwrap_or(m).to_owned())
        else {
            return (
                fallback_projects(sessions, prs, grouping_overlaps, ctx),
                false,
            );
        };

        // Wait for initial per-session summaries before asking the model to
        // compile projects, so the first grouping has real session context.
        if narrations_pending {
            let carried = carry_or_fallback(
                &self.last_compiled_projects,
                sessions,
                prs,
                grouping_overlaps,
                ctx,
            );
            return (carried, true);
        }

        let review_by_session: HashMap<&str, &review_queue::Entry> = ctx
            .review_queue
            .iter()
            .map(|e| (e.session.as_str(), e))
            .collect();

        let mut parts: Vec<String> = Vec::new();
        parts.push("sessions".to_owned());

        for s in sessions {
            parts.push(s.id.clone());
            parts.push(s.title.clone());
            parts.push(
                if s.summary.is_some() || s.short_summary.is_some() {
                    "1"
                } else {
                    "0"
                }
                .to_owned(),
            );
            parts.push(s.repository.clone().unwrap_or_default());
            parts.push(s.branch.clone().unwrap_or_default());
            let dirty_flag = s.worktree.as_ref().is_some_and(|wt| wt.dirty_count > 0);
            let ahead_flag = s.worktree.as_ref().is_some_and(|wt| wt.ahead > 0);
            let review_flag = review_by_session.get(s.id.as_str()).is_some_and(|entry| {
                matches!(entry.work.blocks, Blocks::Counted { pending, .. } if pending > 0)
                    || matches!(entry.reading, ReviewBadge::Ready { open, .. } if open > 0)
            });
            parts.push(format!(
                "d{}a{}r{}s:{}",
                u8::from(dirty_flag),
                u8::from(ahead_flag),
                u8::from(review_flag),
                s.last_stop_reason.as_deref().unwrap_or(""),
            ));
            parts.extend(
                s.objects
                    .iter()
                    .filter(|e| e.kind >= EdgeKind::Viewed)
                    .map(|e| {
                        let state_tag = ctx
                            .details
                            .get(&e.object)
                            .and_then(|d| state_words(d.view.state))
                            .unwrap_or("");

                        format!("{}:{state_tag}", e.object)
                    }),
            );
            parts.push(String::new());
        }

        parts.push("prs".to_owned());

        for pr in prs {
            parts.push(pr.key.clone());
            parts.push(pr.title.clone());
            parts.push(state_words(pr.view.state).unwrap_or("unknown").to_owned());
            parts.push(pr.view.head_branch.clone().unwrap_or_default());
            parts.push(pr.view.base_branch.clone().unwrap_or_default());
            parts.push(ci_words(pr.view.ci_state).unwrap_or_default().to_owned());
            parts.push(
                review_words(pr.view.review_decision)
                    .unwrap_or_default()
                    .to_owned(),
            );
            parts.push(pr.view.unresolved_threads.to_string());
            parts.push(String::new());
        }

        if self.project_refresh_epoch > 0 {
            parts.push(format!("refresh:{}", self.project_refresh_epoch));
        }

        let part_refs: Vec<&str> = parts.iter().map(String::as_str).collect();
        let key = llm::digest(&model, "project-compile-v2", &part_refs);
        self.uses_reply(&key);

        let session_pos: HashMap<&str, usize> = sessions
            .iter()
            .enumerate()
            .map(|(i, s)| (s.id.as_str(), i))
            .collect();
        let pr_pos: HashMap<&str, usize> = prs
            .iter()
            .enumerate()
            .map(|(i, p)| (p.view.id.as_str(), i))
            .collect();

        // Previous compiled projects that still overlap at least one current
        // session or PR, in stable order for `sameAs` ID preservation.
        let prev_entries: Vec<(&ProjectView, Vec<usize>, Vec<usize>)> = self
            .last_compiled_projects
            .iter()
            .filter_map(|p| {
                let ps: Vec<usize> = p
                    .sessions
                    .iter()
                    .filter_map(|id| session_pos.get(id.as_str()).copied())
                    .collect();
                let pp: Vec<usize> = p
                    .prs
                    .iter()
                    .filter_map(|id| pr_pos.get(id.as_str()).copied())
                    .collect();

                (!ps.is_empty() || !pp.is_empty()).then_some((p, ps, pp))
            })
            .collect();

        match self.replies.get(&key) {
            Some(reply) => {
                let Some(compiled) =
                    llm::compiled_projects(reply, sessions.len(), prs.len(), prev_entries.len())
                else {
                    return (
                        fallback_projects(sessions, prs, grouping_overlaps, ctx),
                        false,
                    );
                };

                if compiled.is_empty() {
                    return (
                        fallback_projects(sessions, prs, grouping_overlaps, ctx),
                        false,
                    );
                }

                let mut used_ids: HashSet<String> = HashSet::new();
                let mut claimed_prev: HashSet<usize> = HashSet::new();
                let mut covered_sessions: HashSet<usize> = HashSet::new();
                let mut covered_prs: HashSet<usize> = HashSet::new();
                let mut out: Vec<ProjectView> = Vec::new();

                for group in compiled {
                    for &si in &group.sessions {
                        covered_sessions.insert(si);
                    }

                    for &pi in &group.prs {
                        covered_prs.insert(pi);
                    }

                    let matched_prev = group
                        .same_as
                        .filter(|idx| claimed_prev.insert(*idx))
                        .or_else(|| {
                            prev_entries
                                .iter()
                                .position(|(prev, _, _)| {
                                    prev.name.eq_ignore_ascii_case(&group.name)
                                })
                                .filter(|idx| claimed_prev.insert(*idx))
                        });
                    let mut id = matched_prev
                        .map(|idx| prev_entries[idx].0.id.clone())
                        .unwrap_or_else(|| {
                            let digest = Sha256::digest(
                                format!("proj:{}", group.name.to_lowercase()).as_bytes(),
                            );

                            format!("p-{}", hex(&digest[..6]))
                        });

                    if !used_ids.insert(id.clone()) {
                        let mut suffix = 2usize;

                        loop {
                            let candidate = format!("{id}-{suffix}");

                            if used_ids.insert(candidate.clone()) {
                                id = candidate;
                                break;
                            }

                            suffix += 1;
                        }
                    }

                    let member_sessions: Vec<&SessionView> =
                        group.sessions.iter().map(|&i| sessions[i]).collect();
                    let member_prs: Vec<&ObjectDetail> =
                        group.prs.iter().map(|&i| prs[i]).collect();
                    out.push(build_project_view(
                        ProjectMeta {
                            id,
                            name: group.name,
                            summary: Some(group.summary),
                            hue: None,
                            durable: false,
                            inferred: true,
                            status_hint: group.status,
                            llm_next_step: group.next_step,
                            created_at: None,
                            updated_at: None,
                        },
                        &member_sessions,
                        &member_prs,
                        ctx,
                    ));
                }

                // Never silently drop an open session or PR omitted by the
                // model.
                let leftover_sessions: Vec<&SessionView> = sessions
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| !covered_sessions.contains(i))
                    .map(|(_, s)| *s)
                    .collect();
                let leftover_prs: Vec<&ObjectDetail> = prs
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| !covered_prs.contains(i))
                    .map(|(_, p)| *p)
                    .collect();

                if !leftover_sessions.is_empty() || !leftover_prs.is_empty() {
                    out.extend(fallback_projects(
                        &leftover_sessions,
                        &leftover_prs,
                        grouping_overlaps,
                        ctx,
                    ));
                }

                (out, false)
            }
            None => {
                let mut pr_sessions: Vec<Vec<String>> = vec![Vec::new(); prs.len()];
                let session_inputs: Vec<ProjectSessionInput<'_>> = sessions
                    .iter()
                    .enumerate()
                    .map(|(s_idx, s)| {
                        let mut pr_aliases = Vec::new();
                        let mut merged_prs = Vec::new();
                        let mut other_objects = Vec::new();

                        for edge in &s.objects {
                            if edge.kind < EdgeKind::Viewed {
                                continue;
                            }

                            if let Some(&p_idx) = pr_pos.get(edge.object.as_str()) {
                                let p_alias = format!("p{}", p_idx + 1);

                                if !pr_aliases.contains(&p_alias) {
                                    pr_aliases.push(p_alias);
                                }

                                let s_alias = format!("s{}", s_idx + 1);

                                if !pr_sessions[p_idx].contains(&s_alias) {
                                    pr_sessions[p_idx].push(s_alias);
                                }
                            } else if let Some(detail) = ctx.details.get(&edge.object) {
                                if detail.view.kind == ObjectKind::PullRequest
                                    && matches!(
                                        detail.view.state,
                                        StateView::Merged | StateView::Closed
                                    )
                                {
                                    merged_prs.push(detail.view.label.as_str());
                                } else {
                                    other_objects.push(detail.view.label.as_str());
                                }
                            }
                        }

                        let (review_blocks, leverage_flags) = review_by_session
                            .get(s.id.as_str())
                            .map_or((0, 0), |entry| {
                                let blocks = match entry.work.blocks {
                                    Blocks::Counted { pending, .. } => pending as u32,
                                    Blocks::Unknown { .. } => 0,
                                };
                                let flags = match entry.reading {
                                    ReviewBadge::Ready { open, .. } => open as u32,
                                    _ => 0,
                                };

                                (blocks, flags)
                            });

                        ProjectSessionInput {
                            title: &s.title,
                            summary: s
                                .summary
                                .as_ref()
                                .map(|sum| sum.text.as_str())
                                .or(s.short_summary.as_deref()),
                            repository: s.repository.as_deref(),
                            branch: s.branch.as_deref(),
                            activity: activity_words(s.activity),
                            dirty_files: s.worktree.as_ref().map_or(0, |wt| wt.dirty_count),
                            commits_ahead: s.worktree.as_ref().map_or(0, |wt| wt.ahead),
                            last_stop_reason: s.last_stop_reason.as_deref(),
                            review_blocks,
                            leverage_flags,
                            merged_prs,
                            pr_aliases,
                            other_objects,
                        }
                    })
                    .collect();

                let pr_inputs: Vec<ProjectPrInput<'_>> = prs
                    .iter()
                    .enumerate()
                    .map(|(p_idx, pr)| {
                        let body = match &pr.resolution {
                            Some(Resolution::Resolved(rec)) => rec.body.as_deref(),
                            _ => None,
                        };

                        ProjectPrInput {
                            label: &pr.view.label,
                            repository: pr.view.repository.as_deref(),
                            state: state_words(pr.view.state).unwrap_or("open"),
                            head_branch: pr.view.head_branch.as_deref(),
                            base_branch: pr.view.base_branch.as_deref(),
                            ci_state: ci_words(pr.view.ci_state),
                            review_decision: review_words(pr.view.review_decision),
                            unresolved_threads: pr.view.unresolved_threads,
                            body,
                            session_aliases: std::mem::take(&mut pr_sessions[p_idx]),
                        }
                    })
                    .collect();

                let previous: Vec<PreviousProject<'_>> = prev_entries
                    .iter()
                    .map(|(prev, ps, pp)| PreviousProject {
                        name: &prev.name,
                        sessions: ps.clone(),
                        prs: pp.clone(),
                    })
                    .collect();

                let prompt = llm::project_compile_prompt(&session_inputs, &pr_inputs, &previous);
                let about = ReplyMeta {
                    task: "project-compile",
                    session_id: None,
                };
                let pending = !self.unanswerable.contains(&key);
                self.want(
                    key,
                    about,
                    ModelSlot::Project,
                    Ask::Ready(prompt),
                    LlmPolicy::Ask,
                );
                let carried = carry_or_fallback(
                    &self.last_compiled_projects,
                    sessions,
                    prs,
                    grouping_overlaps,
                    ctx,
                );

                (carried, pending)
            }
        }
    }

    /// The pasted thread the model found in one candidate message, if any.
    fn paste(
        &mut self,
        harness: HarnessKind,
        digest: &str,
        path: &Path,
        place: &Sighting,
    ) -> Option<PasteFacts> {
        if let Some(known) = self.pastes.get(digest) {
            return known.clone();
        }

        let reply = self.replies.get(digest)?;
        let entry = match harness::read_entry(harness, path, place) {
            Ok(entry) => entry,
            Err(EvidenceError::Io(_)) => return None,
            Err(EvidenceError::Unavailable) => {
                self.pastes.insert(digest.to_owned(), None);
                return None;
            }
        };
        let lines = llm::numbered_lines(&entry.text);
        let facts = llm::pasted_thread(reply, lines.len())
            .flatten()
            .map(|thread| {
                let pasted = &lines[thread.first_line..=thread.last_line];

                PasteFacts {
                    hashes: llm::line_hashes(pasted),
                    first_line: pasted.first().copied().unwrap_or_default().to_owned(),
                    thread,
                }
            });
        self.pastes.insert(digest.to_owned(), facts.clone());
        facts
    }

    /// Finds Slack threads in pasted text and titles for linked ones. Adds an
    /// edge to `assembled` for each pasted thread that has no link, and
    /// returns what was inferred per object.
    pub(crate) fn infer_slack(
        &mut self,
        participants: &[&DiscoveredSession],
        shown: &[bool],
        assembled: &mut [MergedSession],
        thinking: LlmPolicy,
    ) -> BTreeMap<ObjectKey, Inference> {
        let mut inferences = BTreeMap::new();
        let Some(model) = self.cfg.model.clone() else {
            return inferences;
        };

        struct Pasted {
            session: usize,
            place: Sighting,
            facts: PasteFacts,
        }
        let mut loose: Vec<Pasted> = Vec::new();
        // Messages whose paste question has no reply yet.
        let mut undecided: HashSet<(usize, String)> = HashSet::new();
        for (index, session) in participants.iter().enumerate() {
            let harness = self.cfg.roots[session.file.root].harness;
            let path = session.file.path.clone();
            let Some(path_text) = path.to_str() else {
                continue;
            };
            let candidates = self
                .facts(session)
                .map(|facts| facts.slack_candidates.clone())
                .unwrap_or_default();
            for candidate in candidates {
                let entry = &candidate.place.entry_id;
                let digest = llm::digest(&model, "slack-thread", &[path_text, entry]);
                self.uses_reply(&digest);
                if !self.replies.contains_key(&digest) {
                    if !self.unanswerable.contains(&digest) {
                        undecided.insert((index, entry.clone()));
                    }

                    if shown[index] {
                        let place = candidate.place.clone();
                        let about = ReplyMeta {
                            task: "slack-thread",
                            session_id: Some(session.head.header.id.clone()),
                        };
                        self.want(
                            digest,
                            about,
                            ModelSlot::Main,
                            Ask::SlackThread {
                                harness,
                                path: path.clone(),
                                place,
                            },
                            thinking,
                        );
                    }
                    continue;
                }
                let Some(facts) = self.paste(harness, &digest, &path, &candidate.place) else {
                    continue;
                };
                match candidate.link {
                    // Pasted beside its link: the paste describes that thread.
                    Some(key) => {
                        inferences.entry(key).or_insert_with(|| Inference {
                            title: facts.thread.title.clone(),
                            basis: "the thread text pasted beside the link",
                            participants: facts.thread.participants.clone(),
                            channel: facts.thread.channel.clone(),
                        });
                    }
                    None => loose.push(Pasted {
                        session: index,
                        place: candidate.place,
                        facts,
                    }),
                }
            }
        }

        // Pastes of one thread, in any sessions, are one object.
        let mut leader: Vec<usize> = (0..loose.len()).collect();
        fn lead(leader: &mut [usize], mut at: usize) -> usize {
            while leader[at] != at {
                leader[at] = leader[leader[at]];
                at = leader[at];
            }
            at
        }
        for a in 0..loose.len() {
            for b in a + 1..loose.len() {
                if llm::same_thread(&loose[a].facts.hashes, &loose[b].facts.hashes) {
                    let (a_lead, b_lead) = (lead(&mut leader, a), lead(&mut leader, b));
                    leader[a_lead.max(b_lead)] = a_lead.min(b_lead);
                }
            }
        }
        let mut clusters: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for at in 0..loose.len() {
            clusters.entry(lead(&mut leader, at)).or_default().push(at);
        }
        for members in clusters.values() {
            let fingerprint = members
                .iter()
                .map(|member| llm::fingerprint(&loose[*member].facts.hashes))
                .min()
                .unwrap_or_default();
            let key = ObjectKey::SlackPaste { fingerprint };
            let first = &loose[members[0]].facts.thread;
            let mut participants_named: Vec<String> = Vec::new();
            for member in members {
                for name in &loose[*member].facts.thread.participants {
                    if !participants_named.contains(name) {
                        participants_named.push(name.clone());
                    }
                }
            }
            inferences.insert(
                key.clone(),
                Inference {
                    title: first.title.clone(),
                    basis: "thread text pasted into a session",
                    participants: participants_named,
                    channel: members
                        .iter()
                        .find_map(|member| loose[*member].facts.thread.channel.clone()),
                },
            );
            for member in members {
                let pasted = &loose[*member];
                let edge = assembled[pasted.session]
                    .edges
                    .entry(key.clone())
                    .or_insert_with(|| MergedEdge::of(EdgeKind::Pasted));
                edge.count += 1;
                edge.sightings.push(SightingRef {
                    harness: self.cfg.roots[participants[pasted.session].file.root].harness,
                    transcript: participants[pasted.session].file.path.clone(),
                    kind: EdgeKind::Pasted,
                    sighting: Sighting {
                        needle: pasted.facts.first_line.clone(),
                        ..pasted.place.clone()
                    },
                });
            }
        }

        // A linked thread nothing has described yet: ask what the message
        // around the link says about it.
        for (index, session) in participants.iter().enumerate() {
            let harness = self.cfg.roots[session.file.root].harness;
            let path = &session.file.path;
            let Some(path_text) = path.to_str() else {
                continue;
            };
            for (key, edge) in &assembled[index].edges {
                let (ObjectKey::Slack { .. }, Some(url)) = (key, key.url()) else {
                    continue;
                };
                if inferences.contains_key(key) {
                    continue;
                }
                let Some(seen) = edge
                    .sightings
                    .iter()
                    .find(|s| s.kind == EdgeKind::Pasted && s.transcript == *path)
                else {
                    continue;
                };
                let entry = &seen.sighting.entry_id;
                // The paste question about this message is answered first; a
                // paste beside the link names the thread better.
                if undecided.contains(&(index, entry.clone())) {
                    continue;
                }
                let digest =
                    llm::digest(&model, "slack-title", &[&key.canonical(), path_text, entry]);
                self.uses_reply(&digest);
                match self
                    .replies
                    .get(&digest)
                    .map(|reply| llm::link_title(reply))
                {
                    Some(Some(Some(title))) => {
                        inferences.insert(
                            key.clone(),
                            Inference {
                                title,
                                basis: "the message around the link",
                                participants: Vec::new(),
                                channel: None,
                            },
                        );
                    }
                    // The message says nothing usable; the key names the thread.
                    Some(_) => {}
                    None if shown[index] => {
                        let ask = Ask::SlackTitle {
                            harness,
                            path: path.clone(),
                            place: seen.sighting.clone(),
                            url,
                        };
                        let about = ReplyMeta {
                            task: "slack-title",
                            session_id: Some(participants[index].head.header.id.clone()),
                        };
                        self.want(digest, about, ModelSlot::Main, ask, thinking);
                    }
                    None => {}
                }
            }
        }
        inferences
    }
}

pub(crate) fn activity_words(activity: Activity) -> &'static str {
    match activity {
        Activity::WaitingOnUser => "waiting on user",
        Activity::Working => "working",
        Activity::Idle => "idle",
        Activity::Unknown => "unknown",
        Activity::Interrupted => "interrupted",
        Activity::Closed => "closed",
    }
}

pub(crate) fn ci_words(ci: Option<CiState>) -> Option<&'static str> {
    match ci? {
        CiState::Success => Some("passing"),
        CiState::Pending => Some("pending"),
        CiState::Failure => Some("failing"),
    }
}

pub(crate) fn review_words(decision: Option<ReviewDecision>) -> Option<&'static str> {
    match decision? {
        ReviewDecision::Approved => Some("approved"),
        ReviewDecision::ChangesRequested => Some("changes requested"),
        ReviewDecision::ReviewRequired => Some("review required"),
    }
}

const STALL_IDLE_MS: u64 = 24 * 60 * 60 * 1000;

/// Snapshot-wide context shared across all projects assembled in one pass.
pub(crate) struct ProjectContext<'a> {
    pub(crate) details: &'a BTreeMap<String, ObjectDetail>,
    /// Unmuted overlaps for operational attention & phase classification.
    pub(crate) overlaps: &'a [OverlapView],
    pub(crate) review_queue: &'a [review_queue::Entry],
    pub(crate) pending_permissions: &'a [acp::PermissionView],
    /// Current wall-clock time in unix milliseconds (passed explicitly so stall
    /// thresholds stay deterministic in tests).
    pub(crate) now_ms: u64,
}

/// Identifying metadata and optional model hints for one project view.
pub(crate) struct ProjectMeta {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) summary: Option<String>,
    pub(crate) hue: Option<String>,
    pub(crate) durable: bool,
    pub(crate) inferred: bool,
    pub(crate) status_hint: Option<ProjectPhase>,
    pub(crate) llm_next_step: Option<String>,
    pub(crate) created_at: Option<i64>,
    pub(crate) updated_at: Option<i64>,
}

fn short_pr_ref(pr: &ObjectDetail) -> String {
    if let Some(num) = pr
        .view
        .label
        .strip_prefix('#')
        .and_then(|rest| rest.split_whitespace().next())
        && num.chars().all(|c| c.is_ascii_digit())
    {
        return format!("#{num}");
    }

    if let Some((_, num)) = pr.key.rsplit_once('#') {
        return format!("#{num}");
    }

    pr.view.label.clone()
}

pub(crate) fn pr_is_ready_to_ship(pr: &ObjectDetail) -> bool {
    pr.view.state == StateView::Open
        && pr.view.ci_state == Some(CiState::Success)
        && pr.view.review_decision == Some(ReviewDecision::Approved)
        && pr.view.unresolved_threads == 0
        && !matches!(
            pr.view.merge_state.as_deref(),
            Some("dirty" | "behind" | "blocked")
        )
}

#[allow(clippy::too_many_arguments)]
fn classify_project_phase(
    sessions: &[&SessionView],
    prs: &[&ObjectDetail],
    merged_prs: &[&ObjectDetail],
    perm_sessions: &HashSet<&str>,
    has_high_overlap: bool,
    dirty_files: usize,
    commits_ahead: u32,
    review_blocks: u32,
    review_minutes: u32,
    leverage_flags: u32,
    status_hint: Option<ProjectPhase>,
    now_ms: u64,
) -> (ProjectPhase, Option<String>, Option<String>) {
    let waiting_sessions: Vec<&SessionView> = sessions
        .iter()
        .copied()
        .filter(|s| s.activity == Activity::WaitingOnUser || perm_sessions.contains(s.id.as_str()))
        .collect();
    let working_count = sessions
        .iter()
        .filter(|s| s.activity == Activity::Working)
        .count();
    let has_working = working_count > 0;
    let all_quiet = !sessions.is_empty()
        && sessions.iter().all(|s| {
            matches!(
                s.activity,
                Activity::Idle | Activity::Unknown | Activity::Interrupted | Activity::Closed
            )
        });
    let aborted_session = sessions
        .iter()
        .copied()
        .find(|s| s.activity != Activity::Working && s.last_stop_reason.is_some());

    let failing_pr = prs
        .iter()
        .copied()
        .find(|p| p.view.ci_state == Some(CiState::Failure));
    let changes_req_pr = prs
        .iter()
        .copied()
        .find(|p| p.view.review_decision == Some(ReviewDecision::ChangesRequested));
    let conflict_pr = prs
        .iter()
        .copied()
        .find(|p| p.view.merge_state.as_deref() == Some("dirty"));
    let unresolved_pr = prs.iter().copied().find(|p| p.view.unresolved_threads > 0);
    let ready_prs: Vec<&ObjectDetail> = prs
        .iter()
        .copied()
        .filter(|p| pr_is_ready_to_ship(p))
        .collect();

    // 1. NeedsYou: blocked on human answer, critical collision, leverage flags,
    // or an unworked broken/contested PR.
    if let Some(waiter) = waiting_sessions.first() {
        let n = waiting_sessions.len();
        let reason = if n == 1 {
            "1 session waiting on you".to_owned()
        } else {
            format!("{n} sessions waiting on you")
        };
        let next = format!("Answer waiting session “{}”", ellipsize(&waiter.title, 56));
        return (ProjectPhase::NeedsYou, Some(reason), Some(next));
    }

    if has_high_overlap {
        return (
            ProjectPhase::NeedsYou,
            Some("Critical session overlap".to_owned()),
            Some("Resolve overlapping edits across sessions".to_owned()),
        );
    }

    if leverage_flags > 0 {
        let noun = if leverage_flags == 1 {
            "decision"
        } else {
            "decisions"
        };
        return (
            ProjectPhase::NeedsYou,
            Some(format!("{leverage_flags} review {noun} to answer")),
            Some(format!("Answer {leverage_flags} flagged {noun} in Review")),
        );
    }

    if !has_working {
        if let Some(pr) = failing_pr {
            let tag = short_pr_ref(pr);
            return (
                ProjectPhase::NeedsYou,
                Some(format!("CI failing on {tag}")),
                Some(format!("Fix failing CI on {tag}")),
            );
        }

        if let Some(pr) = changes_req_pr {
            let tag = short_pr_ref(pr);
            return (
                ProjectPhase::NeedsYou,
                Some(format!("Changes requested on {tag}")),
                Some(format!("Address review feedback on {tag}")),
            );
        }

        if let Some(pr) = conflict_pr {
            let tag = short_pr_ref(pr);
            return (
                ProjectPhase::NeedsYou,
                Some(format!("Merge conflict on {tag}")),
                Some(format!("Rebase and resolve conflicts on {tag}")),
            );
        }

        if let Some(pr) = unresolved_pr {
            let tag = short_pr_ref(pr);
            let n = pr.view.unresolved_threads;
            let noun = if n == 1 { "thread" } else { "threads" };
            return (
                ProjectPhase::NeedsYou,
                Some(format!("{n} unresolved {noun} on {tag}")),
                Some(format!("Resolve {n} review {noun} on {tag}")),
            );
        }
    }

    // 2. ReadyToShip: approved, green, clean open PR ready to merge.
    if let Some(pr) = ready_prs.first() {
        let tag = short_pr_ref(pr);
        let reason = if ready_prs.len() == 1 {
            format!("{tag} approved · CI passing")
        } else {
            format!("{} PRs ready to merge", ready_prs.len())
        };
        return (
            ProjectPhase::ReadyToShip,
            Some(reason),
            Some(format!("Merge {tag}")),
        );
    }

    // 3. Actively running sessions stay InFlight.
    if has_working {
        let reason = if working_count == 1 {
            "1 session working".to_owned()
        } else {
            format!("{working_count} sessions working")
        };
        return (ProjectPhase::InFlight, Some(reason), None);
    }

    // 4. LikelyDone: trusted boundary enforces strict safety invariants. The
    // model hint can never mark dirty, unpushed, open-PR, unreviewed, or
    // abnormally-stopped work as likely done.
    let clean_finishable = prs.is_empty()
        && dirty_files == 0
        && commits_ahead == 0
        && review_blocks == 0
        && all_quiet
        && aborted_session.is_none();

    if clean_finishable {
        if let Some(shipped) = merged_prs.first() {
            let tag = short_pr_ref(shipped);
            let verb = if shipped.view.state == StateView::Merged {
                "merged"
            } else {
                "closed"
            };
            let sess_noun = if sessions.len() == 1 {
                "session"
            } else {
                "sessions"
            };
            return (
                ProjectPhase::LikelyDone,
                Some(format!("{tag} {verb} · clean tree")),
                Some(format!("Close finished {sess_noun}")),
            );
        }

        if status_hint == Some(ProjectPhase::LikelyDone) {
            let sess_noun = if sessions.len() == 1 {
                "session"
            } else {
                "sessions"
            };
            return (
                ProjectPhase::LikelyDone,
                Some("Idle and clean · likely finished".to_owned()),
                Some(format!("Review and close idle {sess_noun}")),
            );
        }
    }

    // 5. Stalled: aborted turn, unshipped idle changes, unreviewed local
    // commits, unattended draft PR, or stale idle work.
    if let Some(aborted) = aborted_session {
        let stop = aborted.last_stop_reason.as_deref().unwrap_or("stopped");
        return (
            ProjectPhase::Stalled,
            Some(format!("Session stopped ({stop})")),
            Some(format!(
                "Inspect stopped session “{}”",
                ellipsize(&aborted.title, 56)
            )),
        );
    }

    if prs.is_empty() && (dirty_files > 0 || commits_ahead > 0) {
        let mut parts = Vec::new();

        if dirty_files > 0 {
            let noun = if dirty_files == 1 { "file" } else { "files" };
            parts.push(format!("{dirty_files} uncommitted {noun}"));
        }

        if commits_ahead > 0 {
            let noun = if commits_ahead == 1 {
                "commit"
            } else {
                "commits"
            };
            parts.push(format!("{commits_ahead} unpushed {noun}"));
        }

        let reason = format!("{} · no PR", parts.join(", "));
        let next = if dirty_files > 0 {
            "Commit or clean uncommitted changes".to_owned()
        } else {
            "Push commits or open a PR".to_owned()
        };
        return (ProjectPhase::Stalled, Some(reason), Some(next));
    }

    if review_blocks > 0 && all_quiet {
        let noun = if review_blocks == 1 {
            "block"
        } else {
            "blocks"
        };
        let time = if review_minutes > 0 {
            format!(" (~{review_minutes}m)")
        } else {
            String::new()
        };
        return (
            ProjectPhase::Stalled,
            Some(format!("{review_blocks} {noun} waiting for review{time}")),
            Some(format!("Review {review_blocks} {noun}{time}")),
        );
    }

    if sessions.is_empty()
        && let Some(draft) = prs
            .iter()
            .copied()
            .find(|p| p.view.state == StateView::Draft)
    {
        let tag = short_pr_ref(draft);
        return (
            ProjectPhase::Stalled,
            Some(format!("Draft {tag} with no active session")),
            Some(format!("Finish or close draft {tag}")),
        );
    }

    let latest_modified = sessions.iter().map(|s| s.modified).max().unwrap_or(0);
    let stale_idle = all_quiet
        && now_ms > 0
        && latest_modified > 0
        && now_ms.saturating_sub(latest_modified) >= STALL_IDLE_MS;

    if stale_idle && (!prs.is_empty() || dirty_files > 0 || commits_ahead > 0) {
        return (
            ProjectPhase::Stalled,
            Some("Idle over 24h".to_owned()),
            Some("Check status or close out".to_owned()),
        );
    }

    if status_hint == Some(ProjectPhase::Stalled) {
        return (
            ProjectPhase::Stalled,
            Some("Idle · possibly stalled".to_owned()),
            Some("Check status or close out".to_owned()),
        );
    }

    // 6. Calm InFlight default.
    if let Some(pr) = prs
        .iter()
        .copied()
        .find(|p| p.view.ci_state == Some(CiState::Pending))
    {
        let tag = short_pr_ref(pr);
        return (
            ProjectPhase::InFlight,
            Some(format!("CI running on {tag}")),
            None,
        );
    }

    if let Some(pr) = prs
        .iter()
        .copied()
        .find(|p| p.view.review_decision == Some(ReviewDecision::ReviewRequired))
    {
        let tag = short_pr_ref(pr);
        return (
            ProjectPhase::InFlight,
            Some(format!("Awaiting review on {tag}")),
            None,
        );
    }

    if let Some(pr) = prs.first() {
        let tag = short_pr_ref(pr);
        return (ProjectPhase::InFlight, Some(format!("{tag} open")), None);
    }

    if !sessions.is_empty() {
        return (
            ProjectPhase::InFlight,
            Some("Idle · clean tree".to_owned()),
            None,
        );
    }

    (ProjectPhase::InFlight, None, None)
}

pub(crate) fn build_project_view(
    meta: ProjectMeta,
    sessions: &[&SessionView],
    prs: &[&ObjectDetail],
    ctx: &ProjectContext<'_>,
) -> ProjectView {
    let pr_set: HashSet<&str> = prs.iter().map(|p| p.view.id.as_str()).collect();
    let session_set: HashSet<&str> = sessions.iter().map(|s| s.id.as_str()).collect();
    let perm_sessions: HashSet<&str> = ctx
        .pending_permissions
        .iter()
        .map(|p| p.session.as_str())
        .collect();
    let review_by_session: HashMap<&str, &review_queue::Entry> = ctx
        .review_queue
        .iter()
        .map(|e| (e.session.as_str(), e))
        .collect();

    let mut repos: BTreeSet<String> = BTreeSet::new();
    let mut extra_objects: BTreeSet<String> = BTreeSet::new();
    let mut merged_pr_ids: BTreeSet<String> = BTreeSet::new();
    let mut seen_worktrees: HashSet<&str> = HashSet::new();
    let mut seen_subjects: HashSet<String> = HashSet::new();
    let mut attention = 0usize;
    let mut dirty_files = 0usize;
    let mut commits_ahead = 0u32;
    let mut commits_behind = 0u32;
    let mut review_blocks = 0u32;
    let mut review_seconds = 0u64;
    let mut leverage_flags = 0u32;

    for s in sessions {
        if let Some(ref repo) = s.repository {
            repos.insert(repo.clone());
        }

        if s.activity == Activity::WaitingOnUser || perm_sessions.contains(s.id.as_str()) {
            attention += 1;
        }

        if let Some(ref wt) = s.worktree
            && seen_worktrees.insert(wt.id.as_str())
        {
            dirty_files = dirty_files.saturating_add(wt.dirty_count);
            commits_ahead = commits_ahead.saturating_add(wt.ahead);
            commits_behind = commits_behind.saturating_add(wt.behind);
        }

        if let Some(entry) = review_by_session.get(s.id.as_str())
            && seen_subjects.insert(entry.work.subject.id())
        {
            if let Blocks::Counted { pending, seconds } = entry.work.blocks {
                review_blocks = review_blocks.saturating_add(pending as u32);
                review_seconds = review_seconds.saturating_add(seconds);
            }

            if let ReviewBadge::Ready { open, .. } = entry.reading {
                leverage_flags = leverage_flags.saturating_add(open as u32);
            }
        }

        for edge in &s.objects {
            if edge.kind >= EdgeKind::Viewed && !pr_set.contains(edge.object.as_str()) {
                if let Some(detail) = ctx.details.get(&edge.object)
                    && detail.view.kind == ObjectKind::PullRequest
                    && matches!(detail.view.state, StateView::Merged | StateView::Closed)
                {
                    merged_pr_ids.insert(edge.object.clone());
                } else {
                    extra_objects.insert(edge.object.clone());
                }
            }
        }
    }

    let mut by_canonical: HashMap<&str, &str> = HashMap::new();

    for (oid, detail) in ctx.details {
        by_canonical.insert(detail.key.as_str(), oid.as_str());
    }

    for pr in prs {
        if let Some(ref repo) = pr.view.repository {
            repos.insert(repo.clone());
        }

        if pr.view.ci_state == Some(CiState::Failure)
            || pr.view.review_decision == Some(ReviewDecision::ChangesRequested)
            || pr.view.merge_state.as_deref() == Some("dirty")
            || pr.view.unresolved_threads > 0
        {
            attention += 1;
        }

        if let Some(Resolution::Resolved(source)) = &pr.resolution {
            for (issue_repo, issue_num) in &source.closing_issues {
                let key = format!("{issue_repo}#{issue_num}");

                if let Some(oid) = by_canonical.get(key.as_str())
                    && !pr_set.contains(*oid)
                    && !merged_pr_ids.contains(*oid)
                {
                    extra_objects.insert((*oid).to_owned());
                }
            }
        }
    }

    let has_high_overlap = ctx.overlaps.iter().any(|ov| {
        ov.severity == OverlapSeverity::High
            && (session_set.contains(ov.sessions[0].as_str())
                || session_set.contains(ov.sessions[1].as_str()))
    });

    if has_high_overlap {
        attention += 1;
    }

    if leverage_flags > 0 {
        attention += 1;
    }

    let merged_prs: Vec<String> = merged_pr_ids.into_iter().collect();
    let merged_pr_details: Vec<&ObjectDetail> = merged_prs
        .iter()
        .filter_map(|id| ctx.details.get(id))
        .collect();
    let review_minutes = if review_seconds == 0 {
        0
    } else {
        review_seconds.div_ceil(60) as u32
    };

    let (phase, phase_reason, deterministic_next) = classify_project_phase(
        sessions,
        prs,
        &merged_pr_details,
        &perm_sessions,
        has_high_overlap,
        dirty_files,
        commits_ahead,
        review_blocks,
        review_minutes,
        leverage_flags,
        meta.status_hint,
        ctx.now_ms,
    );
    // Only prefer the model's `nextStep` when its status hint does not
    // contradict a stricter deterministic classification (e.g. a dirty tree or
    // failing CI overrides an LLM "likelyDone" close-out suggestion).
    let trust_llm_next = match meta.status_hint {
        Some(hint) => hint == phase,
        None => true,
    };
    let next_step = if trust_llm_next {
        meta.llm_next_step.or(deterministic_next)
    } else {
        deterministic_next.or(meta.llm_next_step)
    };

    ProjectView {
        id: meta.id,
        name: meta.name,
        summary: meta.summary,
        hue: meta.hue,
        durable: meta.durable,
        inferred: meta.inferred,
        phase,
        phase_reason,
        next_step,
        quest_map: None,
        sessions: sessions.iter().map(|s| s.id.clone()).collect(),
        prs: prs.iter().map(|p| p.view.id.clone()).collect(),
        merged_prs,
        objects: extra_objects.into_iter().collect(),
        repositories: repos.into_iter().collect(),
        attention,
        review_blocks,
        review_minutes,
        leverage_flags,
        dirty_files,
        commits_ahead,
        commits_behind,
        created_at: meta.created_at,
        updated_at: meta.updated_at,
    }
}

/// Projects previous compiled groups onto the current eligible items so tiles
/// stay steady while a fresh compilation call is in flight, adding fallback
/// tiles for any newly arrived sessions or PRs.
fn carry_or_fallback(
    previous: &[ProjectView],
    sessions: &[&SessionView],
    prs: &[&ObjectDetail],
    grouping_overlaps: &[OverlapView],
    ctx: &ProjectContext<'_>,
) -> Vec<ProjectView> {
    if previous.is_empty() {
        return fallback_projects(sessions, prs, grouping_overlaps, ctx);
    }

    let session_by_id: HashMap<&str, &SessionView> =
        sessions.iter().map(|s| (s.id.as_str(), *s)).collect();
    let pr_by_id: HashMap<&str, &ObjectDetail> =
        prs.iter().map(|p| (p.view.id.as_str(), *p)).collect();
    let mut covered_sessions: HashSet<&str> = HashSet::new();
    let mut covered_prs: HashSet<&str> = HashSet::new();
    let mut out = Vec::new();

    for prev in previous {
        let member_sessions: Vec<&SessionView> = prev
            .sessions
            .iter()
            .filter_map(|id| session_by_id.get(id.as_str()).copied())
            .filter(|s| covered_sessions.insert(s.id.as_str()))
            .collect();
        let member_prs: Vec<&ObjectDetail> = prev
            .prs
            .iter()
            .filter_map(|id| pr_by_id.get(id.as_str()).copied())
            .filter(|p| covered_prs.insert(p.view.id.as_str()))
            .collect();

        if member_sessions.is_empty() && member_prs.is_empty() {
            continue;
        }

        out.push(build_project_view(
            ProjectMeta {
                id: prev.id.clone(),
                name: prev.name.clone(),
                summary: prev.summary.clone(),
                hue: prev.hue.clone(),
                durable: false,
                inferred: prev.inferred,
                status_hint: Some(prev.phase),
                llm_next_step: prev.next_step.clone(),
                created_at: None,
                updated_at: None,
            },
            &member_sessions,
            &member_prs,
            ctx,
        ));
    }

    let remaining_sessions: Vec<&SessionView> = sessions
        .iter()
        .copied()
        .filter(|s| !covered_sessions.contains(s.id.as_str()))
        .collect();
    let remaining_prs: Vec<&ObjectDetail> = prs
        .iter()
        .copied()
        .filter(|p| !covered_prs.contains(p.view.id.as_str()))
        .collect();

    if !remaining_sessions.is_empty() || !remaining_prs.is_empty() {
        out.extend(fallback_projects(
            &remaining_sessions,
            &remaining_prs,
            grouping_overlaps,
            ctx,
        ));
    }

    out
}

/// Deterministic project grouping used under `--no-llm`, before the first
/// model reply arrives, or for items omitted by an LLM reply. Connects live
/// sessions and open PRs by shared PR links, stacked PRs, overlaps, lineage,
/// and shared non-trunk branches.
fn fallback_projects(
    sessions: &[&SessionView],
    prs: &[&ObjectDetail],
    grouping_overlaps: &[OverlapView],
    ctx: &ProjectContext<'_>,
) -> Vec<ProjectView> {
    let n = sessions.len();
    let m = prs.len();

    if n == 0 && m == 0 {
        return Vec::new();
    }

    let mut parent: Vec<usize> = (0..n + m).collect();

    fn find(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }

        x
    }
    let mut union = |a: usize, b: usize| {
        let (ra, rb) = (find(&mut parent, a), find(&mut parent, b));
        parent[ra.max(rb)] = ra.min(rb);
    };

    let session_idx: HashMap<&str, usize> = sessions
        .iter()
        .enumerate()
        .map(|(i, s)| (s.id.as_str(), i))
        .collect();
    let pr_idx: HashMap<&str, usize> = prs
        .iter()
        .enumerate()
        .map(|(j, p)| (p.view.id.as_str(), n + j))
        .collect();

    // Session <-> PR links (>= Viewed) and checked-out branch match.
    for (i, s) in sessions.iter().enumerate() {
        for edge in &s.objects {
            if edge.kind >= EdgeKind::Viewed
                && let Some(&p_node) = pr_idx.get(edge.object.as_str())
            {
                union(i, p_node);
            }
        }

        if let (Some(repo), Some(branch)) = (s.repository.as_deref(), s.branch.as_deref())
            && !relate::TRUNKS.contains(&branch)
        {
            for (j, pr) in prs.iter().enumerate() {
                if pr.view.repository.as_deref() == Some(repo)
                    && pr.view.head_branch.as_deref() == Some(branch)
                {
                    union(i, n + j);
                }
            }
        }
    }

    // PR <-> PR stacked branches in the same repo.
    for (j1, p1) in prs.iter().enumerate() {
        let (Some(repo1), Some(base1)) = (
            p1.view.repository.as_deref(),
            p1.view.base_branch.as_deref(),
        ) else {
            continue;
        };

        for (j2, p2) in prs.iter().enumerate() {
            if j1 != j2
                && p2.view.repository.as_deref() == Some(repo1)
                && p2.view.head_branch.as_deref() == Some(base1)
            {
                union(n + j1, n + j2);
            }
        }
    }

    // Session <-> Session overlaps, lineage, or shared non-trunk branch.
    for ov in grouping_overlaps {
        if let (Some(&a), Some(&b)) = (
            session_idx.get(ov.sessions[0].as_str()),
            session_idx.get(ov.sessions[1].as_str()),
        ) {
            union(a, b);
        }
    }

    for (i, s) in sessions.iter().enumerate() {
        for rel in &s.related {
            let linked = rel
                .reasons
                .iter()
                .any(|r| matches!(r, Reason::Lineage { .. } | Reason::SameBranch { .. }));

            if linked && let Some(&j) = session_idx.get(rel.session.as_str()) {
                union(i, j);
            }
        }
    }

    let mut groups: BTreeMap<usize, (Vec<&SessionView>, Vec<&ObjectDetail>)> = BTreeMap::new();

    for (i, s) in sessions.iter().enumerate() {
        groups.entry(find(&mut parent, i)).or_default().0.push(*s);
    }

    for (j, p) in prs.iter().enumerate() {
        groups
            .entry(find(&mut parent, n + j))
            .or_default()
            .1
            .push(*p);
    }

    let mut out = Vec::new();

    for (member_sessions, member_prs) in groups.into_values() {
        let mut key_parts: Vec<&str> = Vec::new();

        for s in &member_sessions {
            key_parts.push(&s.id);
        }

        for p in &member_prs {
            key_parts.push(&p.key);
        }

        key_parts.sort_unstable();
        let id = format!(
            "d-{}",
            hex(&Sha256::digest(format!("det:{}", key_parts.join(",")).as_bytes())[..6])
        );
        let name = if member_sessions.len() == 1 && member_prs.is_empty() {
            member_sessions[0].title.clone()
        } else if let Some(pr) = member_prs.first() {
            pr.title.clone()
        } else {
            member_sessions[0].title.clone()
        };
        let summary = if member_sessions.len() == 1 && member_prs.is_empty() {
            member_sessions[0]
                .summary
                .as_ref()
                .map(|s| s.text.clone())
                .or_else(|| member_sessions[0].short_summary.clone())
        } else if member_sessions.is_empty() && member_prs.len() == 1 {
            match &member_prs[0].resolution {
                Some(Resolution::Resolved(rec)) if rec.body.is_some() => {
                    rec.body.as_deref().map(|b| clip(b, 260))
                }
                _ => member_prs[0]
                    .view
                    .head_branch
                    .as_ref()
                    .map(|b| format!("Open pull request on branch {b}.")),
            }
        } else {
            let s_label = if member_sessions.len() == 1 {
                "1 live session".to_owned()
            } else {
                format!("{} live sessions", member_sessions.len())
            };
            let p_label = if member_prs.len() == 1 {
                "1 open PR".to_owned()
            } else {
                format!("{} open PRs", member_prs.len())
            };
            let parts: Vec<String> = [
                (!member_sessions.is_empty()).then_some(s_label),
                (!member_prs.is_empty()).then_some(p_label),
            ]
            .into_iter()
            .flatten()
            .collect();

            Some(format!("{}.", parts.join(" and ")))
        };
        out.push(build_project_view(
            ProjectMeta {
                id,
                name,
                summary,
                hue: None,
                durable: false,
                inferred: false,
                status_hint: None,
                llm_next_step: None,
                created_at: None,
                updated_at: None,
            },
            &member_sessions,
            &member_prs,
            ctx,
        ));
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{Liveness, ObjectView, SessionEdge, TitleSource};
    use crate::harness::ControlMode;
    use crate::leverage::ReviewTarget;
    use crate::review::Oid;
    use crate::review_queue::SessionWork;
    use crate::worktree::WorktreeView;

    fn sample_session(id: &str, activity: Activity) -> SessionView {
        SessionView {
            id: id.to_owned(),
            harness: HarnessKind::Omp,
            root: "omp".into(),
            control_mode: ControlMode::AcpHosted,
            resume_command: None,
            cwd: "/work/repo".into(),
            folder: "~/work/repo".into(),
            repository: Some("acme/widgets".into()),
            branch: Some("feat/x".into()),
            worktree: Some(WorktreeView {
                id: format!("wt-{id}"),
                path: format!("/work/{id}"),
                folder: format!("~/work/{id}"),
                head_oid: Some("deadbeef".into()),
                ahead: 0,
                behind: 0,
                dirty_count: 0,
                modified_files: Vec::new(),
            }),
            title: format!("Session {id}"),
            title_origin: TitleOrigin::Prompt,
            topic: None,
            short_summary: None,
            summary: None,
            project_id: None,
            project: None,
            workstream_id: None,
            unread: false,
            liveness: Liveness::Live,
            activity,
            last_stop_reason: None,
            tty: None,
            subagents: 0,
            created: None,
            modified: 1_000_000,
            unsupported: false,
            superseded_by: None,
            objects: Vec::new(),
            related: Vec::new(),
        }
    }

    fn sample_pr(id: &str, number: u32, state: StateView) -> ObjectDetail {
        ObjectDetail {
            view: ObjectView {
                id: id.to_owned(),
                kind: ObjectKind::PullRequest,
                label: format!("#{number} Fix race"),
                url: Some(format!("https://github.com/acme/widgets/pull/{number}")),
                repository: Some("acme/widgets".into()),
                author: Some("jmq".into()),
                updated_at: None,
                state,
                ci_state: None,
                review_decision: None,
                merge_state: None,
                unresolved_threads: 0,
                head_branch: Some("feat/x".into()),
                base_branch: Some("main".into()),
                anchors: Vec::new(),
                authored: true,
                review_requested: false,
                inferred: false,
            },
            key: format!("acme/widgets#{number}"),
            title: "Fix race".into(),
            title_source: TitleSource::Source,
            inference: None,
            fetched_at: None,
            resolution: None,
            sessions: Vec::new(),
        }
    }

    fn meta(status_hint: Option<ProjectPhase>) -> ProjectMeta {
        ProjectMeta {
            id: "p-1".into(),
            name: "Test".into(),
            summary: Some("Summary.".into()),
            hue: None,
            durable: false,
            inferred: true,
            status_hint,
            llm_next_step: None,
            created_at: None,
            updated_at: None,
        }
    }

    #[test]
    fn project_phase_classifies_needs_you_ready_to_ship_stalled_likely_done_and_in_flight() {
        let empty_details = BTreeMap::new();
        let base_ctx = ProjectContext {
            details: &empty_details,
            overlaps: &[],
            review_queue: &[],
            pending_permissions: &[],
            now_ms: 1_000_000,
        };

        // 1. Waiting session -> NeedsYou.
        let waiting = sample_session("s1", Activity::WaitingOnUser);
        let pv = build_project_view(meta(None), &[&waiting], &[], &base_ctx);
        assert_eq!(pv.phase, ProjectPhase::NeedsYou);
        assert_eq!(pv.phase_reason.as_deref(), Some("1 session waiting on you"));

        // 2. Approved green PR -> ReadyToShip.
        let mut green_pr = sample_pr("pr-1", 42, StateView::Open);
        green_pr.view.ci_state = Some(CiState::Success);
        green_pr.view.review_decision = Some(ReviewDecision::Approved);
        green_pr.view.merge_state = Some("clean".into());
        let idle = sample_session("s2", Activity::Idle);
        let pv = build_project_view(meta(None), &[&idle], &[&green_pr], &base_ctx);
        assert_eq!(pv.phase, ProjectPhase::ReadyToShip);
        assert_eq!(pv.next_step.as_deref(), Some("Merge #42"));

        // 3. Unworked failing CI -> NeedsYou, but working session keeps it
        //    InFlight.
        let mut red_pr = sample_pr("pr-2", 43, StateView::Open);
        red_pr.view.ci_state = Some(CiState::Failure);
        let pv_idle = build_project_view(meta(None), &[&idle], &[&red_pr], &base_ctx);
        assert_eq!(pv_idle.phase, ProjectPhase::NeedsYou);
        let working = sample_session("s3", Activity::Working);
        let pv_work = build_project_view(meta(None), &[&working], &[&red_pr], &base_ctx);
        assert_eq!(pv_work.phase, ProjectPhase::InFlight);

        // 4. Merged PR + clean idle tree -> LikelyDone.
        let merged_pr = sample_pr("pr-merged", 7, StateView::Merged);
        let mut details = BTreeMap::new();
        details.insert("pr-merged".into(), merged_pr);
        let mut done_sess = sample_session("s4", Activity::Idle);
        done_sess.objects.push(SessionEdge {
            object: "pr-merged".into(),
            kind: EdgeKind::Acted,
            main: true,
            count: 1,
            anchors: Vec::new(),
            anchor_details: Vec::new(),
            deep_url: None,
        });
        let merged_ctx = ProjectContext {
            details: &details,
            ..base_ctx
        };
        let pv_done = build_project_view(meta(None), &[&done_sess], &[], &merged_ctx);
        assert_eq!(pv_done.phase, ProjectPhase::LikelyDone);
        assert_eq!(pv_done.merged_prs, vec!["pr-merged"]);

        // 5. Trust boundary: model hint `LikelyDone` MUST NOT override dirty
        // worktree or unpushed commits; those surface as `Stalled`.
        let mut dirty_sess = sample_session("s5", Activity::Idle);
        dirty_sess.worktree.as_mut().unwrap().dirty_count = 3;
        let pv_dirty = build_project_view(
            meta(Some(ProjectPhase::LikelyDone)),
            &[&dirty_sess],
            &[],
            &base_ctx,
        );
        assert_eq!(pv_dirty.phase, ProjectPhase::Stalled);
        assert_eq!(pv_dirty.dirty_files, 3);

        // 6. Clean idle session with LLM `LikelyDone` hint is accepted.
        let pv_hint = build_project_view(
            meta(Some(ProjectPhase::LikelyDone)),
            &[&idle],
            &[],
            &base_ctx,
        );
        assert_eq!(pv_hint.phase, ProjectPhase::LikelyDone);

        // 7. Aborted turn -> Stalled.
        let mut aborted = sample_session("s6", Activity::Idle);
        aborted.last_stop_reason = Some("aborted".into());
        let pv_aborted = build_project_view(
            meta(Some(ProjectPhase::LikelyDone)),
            &[&aborted],
            &[],
            &base_ctx,
        );
        assert_eq!(pv_aborted.phase, ProjectPhase::Stalled);

        // 8. Review queue rollups deduplicate shared subjects and flag open
        //    decisions.
        let entry = review_queue::Entry {
            session: "s2".into(),
            work: SessionWork {
                subject: ReviewTarget {
                    worktree: "/work/s2".into(),
                    base: None,
                    head: Oid::parse("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb").unwrap(),
                    paths: Vec::new(),
                },
                branch: Some("feat/x".into()),
                mixed: false,
                commits: Some(2),
                changed: None,
                blocks: Blocks::Counted {
                    pending: 4,
                    seconds: 95,
                },
            },
            reading: ReviewBadge::Ready { flags: 2, open: 1 },
        };
        let rev_ctx = ProjectContext {
            review_queue: &[entry],
            ..base_ctx
        };
        let pv_rev = build_project_view(meta(None), &[&idle], &[], &rev_ctx);
        assert_eq!(pv_rev.phase, ProjectPhase::NeedsYou);
        assert_eq!(pv_rev.review_blocks, 4);
        assert_eq!(pv_rev.review_minutes, 2);
        assert_eq!(pv_rev.leverage_flags, 1);
    }
}

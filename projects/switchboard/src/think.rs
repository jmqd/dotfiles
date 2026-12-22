//! The model-backed parts of the graph: session names and summaries, groups
//! of sessions, and Slack threads inferred from links and pasted text.
//!
//! A build never waits for the model. It uses the replies already stored and
//! records the questions it still wants answered; the daemon's loop asks them
//! and the next build picks the replies up. Everything the model contributes
//! to an object is marked as inferred.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::engine::{
    DiscoveredSession, Engine, InitiativeView, LlmPolicy, MergedEdge, MergedSession, ObjectDetail,
    ObjectKind, SightingRef, StateView, Summary, SummaryOrigin, TitleOrigin,
};
use crate::harness::{self, HarnessKind};
use crate::llm::{
    self, CandidateObject, Initiative, LlmRunner, Member, PastedThread, SessionDigest,
    SessionObjects,
};
use crate::object::{EdgeKind, ObjectKey};
use crate::store::{self, ReplyMeta};
use crate::transcript::{EvidenceError, Sighting, clip};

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

    fn reach(&self, model: String) -> LlmRunner {
        LlmRunner {
            omp: self.cfg.omp.clone(),
            model,
            cwd: self.cfg.state_dir.clone(),
        }
    }

    fn want(&mut self, digest: String, about: ReplyMeta, ask: Ask, thinking: LlmPolicy) {
        if thinking == LlmPolicy::Ask {
            self.wanted.insert(digest, (about, ask));
        }
    }

    /// Up to `room` unanswered questions as (digest, prompt), marked in flight.
    pub fn next_asks(&mut self, room: usize) -> Vec<(String, String)> {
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

            let (about, ask) = &self.wanted[&digest];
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
                    asks.push((digest, prompt));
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
            self.want(key.clone(), about, Ask::Ready(prompt), thinking);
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
                self.want(key, about, Ask::Ready(prompt), thinking);
                Pick::Awaited
            }
            // The answer is unusable, or the question may not be put.
            (Some(None), _) | (None, None) => Pick::None,
        }
    }

    /// Groups of sessions that serve one goal, by position in `participants`.
    /// While a new grouping or a session's initial summary is being asked for,
    /// the previous grouping stands for the sessions still present.
    pub(crate) fn group(
        &mut self,
        participants: &[&DiscoveredSession],
        assembled: &[MergedSession],
        narrations: &[Narration],
        inferences: &BTreeMap<ObjectKey, Inference>,
    ) -> Vec<Initiative> {
        let Some(model) = self.cfg.model.clone() else {
            return Vec::new();
        };
        if participants.len() < 2 {
            return Vec::new();
        }
        let position = |id: &str| participants.iter().position(|s| s.head.header.id == id);
        let previous: Vec<Initiative> = self
            .last_initiatives
            .iter()
            .map(
                |InitiativeView {
                     name,
                     summary,
                     sessions,
                 }| Initiative {
                    name: name.clone(),
                    summary: summary.clone(),
                    members: sessions.iter().filter_map(|id| position(id)).collect(),
                },
            )
            .filter(|initiative| initiative.members.len() >= 2)
            .collect();
        // Wait for initial per-session summaries before asking the model to
        // group sessions, so the grouping is not cached without them.
        if narrations.iter().any(|n| n.pending) {
            return previous;
        }

        // The grouping is asked for again when a session comes or goes, is
        // renamed, gains its summary, or links a new object.
        let mut parts: Vec<String> = Vec::new();

        for ((session, narration), parts_of) in participants.iter().zip(narrations).zip(assembled) {
            parts.push(session.head.header.id.clone());
            parts.push(narration.title.clone());
            parts.push(
                if narration.summary.is_some() || narration.short_summary.is_some() {
                    "1"
                } else {
                    "0"
                }
                .to_owned(),
            );
            parts.push(parts_of.repository.clone().unwrap_or_default());
            parts.extend(
                parts_of
                    .edges
                    .iter()
                    .filter(|(_, edge)| edge.kind >= EdgeKind::Viewed)
                    .map(|(key, _)| key.canonical()),
            );
            parts.push(String::new());
        }
        let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
        let key = llm::digest(&model, "initiatives", &parts);
        self.uses_reply(&key);

        match self.replies.get(&key) {
            // An unusable reply groups nothing.
            Some(reply) => llm::initiatives(reply, participants.len()).unwrap_or_default(),
            None => {
                let labels: Vec<Vec<String>> = assembled
                    .iter()
                    .map(|parts| {
                        parts
                            .edges
                            .iter()
                            .filter(|(_, edge)| edge.kind >= EdgeKind::Viewed)
                            .map(|(key, edge)| {
                                self.object_detail(key, edge.hint, inferences.get(key))
                                    .view
                                    .label
                            })
                            .collect()
                    })
                    .collect();
                let members: Vec<Member<'_>> = participants
                    .iter()
                    .enumerate()
                    .map(|(index, _)| Member {
                        title: &narrations[index].title,
                        summary: narrations[index]
                            .summary
                            .as_ref()
                            .map(|summary| summary.text.as_str())
                            .or(narrations[index].short_summary.as_deref()),
                        repository: assembled[index].repository.as_deref(),
                        objects: labels[index].iter().map(String::as_str).collect(),
                    })
                    .collect();
                let prompt = llm::initiatives_prompt(&members, &previous);
                let about = ReplyMeta {
                    task: "initiatives",
                    session_id: None,
                };
                self.want(key, about, Ask::Ready(prompt), LlmPolicy::Ask);
                previous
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
                        self.want(digest, about, ask, thinking);
                    }
                    None => {}
                }
            }
        }
        inferences
    }
}

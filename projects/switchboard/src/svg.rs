//! Draws the graph as SVG, read left to right: the folder a session runs in,
//! the session, and the objects it links.
//!
//! The page inserts this markup into its DOM, so every piece of text is
//! escaped and all styling is left to the page's stylesheet.

use std::collections::BTreeMap;

use crate::engine::{Activity, Graph, ObjectKind, SessionView, StateView};
use crate::object::{EdgeKind, ellipsize};
use crate::relate::{Reason, Relation, TRUNKS};

const WIDTH: f64 = 980.0;
const MARGIN: f64 = 16.0;
/// Height of the row that names the two columns.
const HEADING: f64 = 26.0;
/// Room left of the folder boxes for session-to-session arcs.
const ARC_ROOM: f64 = 36.0;
const GROUP_X: f64 = MARGIN + ARC_ROOM;
const GROUP_PAD: f64 = 10.0;
/// Height of a folder box's title row.
const GROUP_HEAD: f64 = 30.0;
const GROUP_GAP: f64 = 14.0;
const SESSION_X: f64 = GROUP_X + GROUP_PAD;
const SESSION_W: f64 = 330.0;
const SESSION_H: f64 = 46.0;
const SESSION_GAP: f64 = 8.0;
const GROUP_W: f64 = SESSION_W + 2.0 * GROUP_PAD;
const OBJECT_W: f64 = 410.0;
const OBJECT_X: f64 = WIDTH - MARGIN - OBJECT_W;
const OBJECT_H: f64 = 28.0;
const OBJECT_GAP: f64 = 10.0;
/// Characters that fit each line at its font size.
const SESSION_TITLE_CHARS: usize = 40;
const SESSION_META_CHARS: usize = 36;
const REPOSITORY_CHARS: usize = 26;
/// A folder box's title: the name, then the folder and branch in what is left.
const FOLDER_TITLE_CHARS: usize = 50;

pub struct Filter<'a> {
    /// Weakest link drawn.
    pub min: EdgeKind,
    /// Only sessions in this folder group; see [`group_key`].
    pub group: Option<&'a str>,
    /// Group boxes by workstream instead of repository/folder.
    pub by_workstream: bool,
}

/// What sessions are grouped by: the repository, or the folder outside one.
pub fn group_key(session: &SessionView) -> &str {
    session.repository.as_deref().unwrap_or(&session.folder)
}

/// Text safe inside an XML element or attribute. XML 1.0 forbids most
/// control characters even when escaped, so they are dropped.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\t' | '\n' | '\r' => out.push(' '),
            c if (c as u32) < 0x20 || matches!(c as u32, 0x7F..=0x9F | 0xFFFE | 0xFFFF) => {}
            c => out.push(c),
        }
    }
    out
}

/// (CSS class, words shown) for a session's activity.
fn activity_words(activity: Activity) -> (&'static str, &'static str) {
    match activity {
        Activity::WaitingOnUser => ("is-waitingOnUser", "waiting on you"),
        Activity::Failed => ("is-failed", "failed"),
        Activity::Working => ("is-working", "working"),
        Activity::Idle => ("is-idle", "idle"),
        Activity::Unknown => ("is-unknown", "state unknown"),
        Activity::Interrupted => ("is-interrupted", "interrupted"),
        Activity::Closed => ("is-closed", "closed"),
    }
}

fn state_class(state: StateView) -> &'static str {
    match state {
        StateView::Open => "open",
        StateView::Draft => "draft",
        StateView::Merged => "merged",
        StateView::Closed => "closed",
        StateView::Unknown => "unknown",
    }
}

/// (CSS class, what the link means) for an edge kind.
fn kind_words(kind: EdgeKind) -> (&'static str, &'static str) {
    match kind {
        EdgeKind::Mentioned => ("mentioned", "mentioned in the session's output"),
        EdgeKind::Viewed => ("viewed", "looked at by the session"),
        EdgeKind::Pasted => ("pasted", "pasted by you"),
        EdgeKind::Acted => ("acted", "changed by the session"),
        EdgeKind::Branch => ("branch", "the pull request of the session's branch"),
        EdgeKind::Created => ("created", "created by the session"),
        EdgeKind::Pinned => ("pinned", "pinned to the session"),
    }
}

fn object_tag(kind: ObjectKind, inferred: bool) -> &'static str {
    match (kind, inferred) {
        (ObjectKind::PullRequest, _) => "PR",
        (ObjectKind::Issue, _) => "issue",
        (ObjectKind::IssueOrPullRequest, _) => "PR or issue",
        (ObjectKind::Commit, _) => "commit",
        (ObjectKind::SlackThread, false) => "Slack",
        (ObjectKind::SlackThread, true) => "Slack · inferred",
        (ObjectKind::Link, _) => "link",
    }
}

fn reasons_text(session: &SessionView, other: &str, labels: &BTreeMap<&str, &str>) -> String {
    let related = session.related.iter().find(|r| r.session == other);
    let mut parts = Vec::new();
    for reason in related.map(|r| r.reasons.as_slice()).unwrap_or_default() {
        parts.push(match reason {
            Reason::Lineage {
                relation: Relation::Parent,
            } => "continues it".to_owned(),
            Reason::Lineage {
                relation: Relation::Child,
            } => "continued by it".to_owned(),
            Reason::SharedObject { object } => {
                format!(
                    "both link {}",
                    labels.get(object.as_str()).unwrap_or(&"an object")
                )
            }
            Reason::SameBranch { branch } => format!("same branch {branch}"),
            Reason::FileOverlap { shared, .. } => format!("{shared} files in common"),
            Reason::Initiative { name } => format!("same initiative, {name} (inferred)"),
        });
    }
    parts.join("; ")
}

/// The sessions of one repository or folder.
struct Group<'a> {
    repository: Option<&'a str>,
    /// Distinct folders of its sessions, in order of appearance.
    folders: Vec<&'a str>,
    sessions: Vec<&'a SessionView>,
}

impl Group<'_> {
    /// The branch every session in the group is on, when they share a folder.
    fn branch(&self) -> Option<&str> {
        let first = self.sessions.first()?.branch.as_deref()?;
        (self.folders.len() == 1
            && self
                .sessions
                .iter()
                .all(|s| s.branch.as_deref() == Some(first)))
        .then_some(first)
    }

    /// The line under a session's title: what it is doing and where. The
    /// folder and branch appear only when the box's title does not say them.
    fn session_meta(&self, session: &SessionView) -> String {
        let mut parts = vec![activity_words(session.activity).1.to_owned()];
        if self.folders.len() > 1 {
            parts.push(session.folder.clone());
        }
        if self.branch().is_none()
            && let Some(branch) = session.branch.as_deref().filter(|b| !TRUNKS.contains(b))
        {
            parts.push(format!("on {branch}"));
        }
        if let Some(tty) = &session.tty {
            parts.push(format!("terminal {tty}"));
        }
        ellipsize(&parts.join(" · "), SESSION_META_CHARS)
    }
}

/// The graph as one `<svg>` element.
pub fn render(graph: &Graph, filter: &Filter<'_>) -> String {
    let mut ws_of: BTreeMap<&str, (&str, &str)> = BTreeMap::new();
    if filter.by_workstream {
        for ws in &graph.workstreams {
            for sid in &ws.sessions {
                ws_of.insert(sid.as_str(), (ws.id.as_str(), ws.name.as_str()));
            }
        }
    }
    // Folder or workstream groups in order of their most pressing session.
    let mut groups: Vec<Group<'_>> = Vec::new();
    let mut group_of: BTreeMap<&str, usize> = BTreeMap::new();
    for session in &graph.sessions {
        let folder_key = group_key(session);
        if filter.group.is_some_and(|wanted| wanted != folder_key) {
            continue;
        }
        let (key, label_override) = if filter.by_workstream {
            match ws_of.get(session.id.as_str()).copied() {
                Some((ws_id, ws_name)) => (ws_id, Some(ws_name)),
                None => (folder_key, None),
            }
        } else {
            (folder_key, None)
        };
        let index = *group_of.entry(key).or_insert_with(|| {
            groups.push(Group {
                repository: label_override.or(session.repository.as_deref()),
                folders: Vec::new(),
                sessions: Vec::new(),
            });
            groups.len() - 1
        });
        let group = &mut groups[index];
        if !group.folders.contains(&session.folder.as_str()) {
            group.folders.push(&session.folder);
        }
        group.sessions.push(session);
    }
    let sessions: Vec<&SessionView> = groups
        .iter()
        .flat_map(|g| g.sessions.iter().copied())
        .collect();
    let labels: BTreeMap<&str, &str> = graph
        .objects
        .iter()
        .map(|o| (o.id.as_str(), o.label.as_str()))
        .collect();

    // Objects ordered by the mean position of the sessions that link them,
    // which keeps most links short and uncrossed.
    let mut linked: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (index, session) in sessions.iter().enumerate() {
        for edge in session.objects.iter().filter(|e| e.kind >= filter.min) {
            linked.entry(edge.object.as_str()).or_default().push(index);
        }
    }
    let mut objects: Vec<_> = graph
        .objects
        .iter()
        .filter_map(|object| {
            let rows = linked.get(object.id.as_str())?;
            let mean = rows.iter().sum::<usize>() as f64 / rows.len() as f64;
            Some((mean, object))
        })
        .collect();
    objects.sort_by(|(a_mean, a), (b_mean, b)| {
        a_mean
            .total_cmp(b_mean)
            .then_with(|| (&a.label, &a.id).cmp(&(&b.label, &b.id)))
    });

    // Rows from the top down: a folder box holds a title row and its sessions.
    let top = MARGIN + HEADING;
    let mut session_tops = Vec::new();
    let mut boxes: Vec<(f64, f64)> = Vec::new();
    let mut cursor = top;
    for group in &groups {
        let box_top = cursor;
        cursor += GROUP_HEAD;
        for _ in &group.sessions {
            session_tops.push(cursor);
            cursor += SESSION_H + SESSION_GAP;
        }
        cursor += GROUP_PAD - SESSION_GAP;
        boxes.push((box_top, cursor));
        cursor += GROUP_GAP;
    }
    let sessions_height = (cursor - GROUP_GAP - top).max(SESSION_H);
    let objects_height = (objects.len() as f64 * (OBJECT_H + OBJECT_GAP) - OBJECT_GAP).max(0.0);
    let height = top + sessions_height.max(objects_height) + MARGIN;
    // A short object column sits level with the middle of the sessions.
    let objects_top = top + ((sessions_height - objects_height) / 2.0).max(0.0);
    let object_y = |index: usize| objects_top + index as f64 * (OBJECT_H + OBJECT_GAP);
    let object_row: BTreeMap<&str, usize> = objects
        .iter()
        .enumerate()
        .map(|(row, (_, object))| (object.id.as_str(), row))
        .collect();
    let session_row: BTreeMap<&str, usize> = sessions
        .iter()
        .enumerate()
        .map(|(row, session)| (session.id.as_str(), row))
        .collect();

    let mut svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {WIDTH} {height}" role="group" aria-label="Open sessions by folder, and the objects they link">"#
    );
    if sessions.is_empty() {
        svg.push_str(&format!(
            r#"<text class="empty" x="{}" y="{}" text-anchor="middle">No open sessions</text></svg>"#,
            WIDTH / 2.0,
            height / 2.0
        ));
        return svg;
    }
    let group_heading = if filter.by_workstream {
        "Open sessions, by workstream"
    } else {
        "Open sessions, by folder"
    };
    svg.push_str(&format!(
        r#"<text class="heading" x="{GROUP_X}" y="{y}">{group_heading}</text><text class="heading" x="{OBJECT_X}" y="{y}">Linked PRs, issues, commits, Slack threads</text>"#,
        y = MARGIN + 12.0,
    ));
    if objects.is_empty() {
        svg.push_str(&format!(
            r#"<text class="empty" x="{}" y="{}" text-anchor="middle">No links this strong; widen “Links shown” to see weaker ones</text>"#,
            OBJECT_X + OBJECT_W / 2.0,
            top + sessions_height / 2.0
        ));
    }

    for (group, (box_top, box_bottom)) in groups.iter().zip(&boxes) {
        let mut place = match group.folders.as_slice() {
            [only] => (*only).to_owned(),
            several => format!("{} folders", several.len()),
        };
        // A folder outside a repository is its own name.
        let name = match group.repository {
            Some(repository) => ellipsize(repository, REPOSITORY_CHARS),
            None => ellipsize(&std::mem::take(&mut place), REPOSITORY_CHARS),
        };
        if let Some(branch) = group.branch() {
            place.push_str(if place.is_empty() { "on " } else { " · on " });
            place.push_str(branch);
        }
        let room = FOLDER_TITLE_CHARS
            .saturating_sub(name.chars().count())
            .max(12);
        let place = ellipsize(&place, room);
        svg.push_str(&format!(
            r#"<rect class="folder" x="{GROUP_X}" y="{box_top}" width="{GROUP_W}" height="{box_height}" rx="10"/><text class="folder-name" x="{text_x}" y="{text_y}">{name}<tspan class="folder-path" dx="8">{place}</tspan></text>"#,
            box_height = box_bottom - box_top,
            text_x = GROUP_X + GROUP_PAD,
            text_y = box_top + 20.0,
            name = escape(&name),
            place = escape(&place),
        ));
    }

    for (row, session) in sessions.iter().enumerate() {
        let y = session_tops[row] + SESSION_H / 2.0;
        for other in &session.related {
            // Each pair once, from its upper session.
            let Some(&other_row) = session_row.get(other.session.as_str()) else {
                continue;
            };
            if other_row <= row {
                continue;
            }
            let other_y = session_tops[other_row] + SESSION_H / 2.0;
            let reach = (12.0 + 6.0 * (other_row - row) as f64).min(ARC_ROOM - 4.0);
            svg.push_str(&format!(
                r#"<path class="rel" data-session="{}" data-other="{}" d="M{GROUP_X} {y} C{bend} {y} {bend} {other_y} {GROUP_X} {other_y}"><title>Related: {}</title></path>"#,
                escape(&session.id),
                escape(&other.session),
                escape(&reasons_text(session, &other.session, &labels)),
                bend = GROUP_X - reach,
            ));
        }
        for edge in session.objects.iter().filter(|e| e.kind >= filter.min) {
            let Some(&target) = object_row.get(edge.object.as_str()) else {
                continue;
            };
            let (from, to) = (SESSION_X + SESSION_W, OBJECT_X);
            let target_y = object_y(target) + OBJECT_H / 2.0;
            let middle = (from + to) / 2.0;
            let (class, words) = kind_words(edge.kind);
            svg.push_str(&format!(
                r#"<path class="edge {class}" data-session="{}" data-object="{}" d="M{from} {y} C{middle} {y} {middle} {target_y} {to} {target_y}"><title>{words}</title></path>"#,
                escape(&session.id),
                escape(&edge.object),
            ));
        }
    }

    let mut row = 0;
    for group in &groups {
        for session in &group.sessions {
            let y = session_tops[row];
            row += 1;
            let (activity, _) = activity_words(session.activity);
            let meta = group.session_meta(session);
            let hidden: Vec<EdgeKind> = session
                .objects
                .iter()
                .map(|edge| edge.kind)
                .filter(|kind| *kind < filter.min)
                .collect();
            let hidden = if hidden.is_empty() {
                String::new()
            } else {
                // Mentions are the usual hidden kind; say so when they all are.
                let what = if hidden.iter().all(|kind| *kind == EdgeKind::Mentioned) {
                    "mentioned"
                } else {
                    "weaker"
                };
                format!(
                    r#"<text class="more" x="{}" y="{}" text-anchor="end">+{} {what}</text>"#,
                    SESSION_X + SESSION_W - 10.0,
                    y + 37.0,
                    hidden.len()
                )
            };
            svg.push_str(&format!(
                r#"<g class="node session" data-session="{id}" tabindex="0" role="button" aria-label="{title}, {meta}"><rect x="{SESSION_X}" y="{y}" width="{SESSION_W}" height="{SESSION_H}" rx="8"/><circle class="dot {activity}" cx="{dot_x}" cy="{dot_y}" r="5"/><text class="name" x="{text_x}" y="{name_y}">{name}</text><text class="meta" x="{text_x}" y="{meta_y}">{meta}</text>{hidden}</g>"#,
                id = escape(&session.id),
                title = escape(&session.title),
                meta = escape(&meta),
                dot_x = SESSION_X + 15.0,
                dot_y = y + 16.0,
                text_x = SESSION_X + 28.0,
                name_y = y + 20.0,
                meta_y = y + 37.0,
                name = escape(&ellipsize(&session.title, SESSION_TITLE_CHARS)),
            ));
        }
    }
    for (row, (_, object)) in objects.iter().enumerate() {
        let y = object_y(row);
        let state = state_class(object.state);
        svg.push_str(&format!(
            r#"<g class="node object{inferred}" data-object="{id}" tabindex="0" role="button" aria-label="{label}, {tag}"><rect x="{OBJECT_X}" y="{y}" width="{OBJECT_W}" height="{OBJECT_H}" rx="14"/><circle class="dot {state}" cx="{dot_x}" cy="{middle}" r="4"/><text x="{text_x}" y="{baseline}">{label}</text><text class="kind" x="{tag_x}" y="{baseline}" text-anchor="end">{tag}</text></g>"#,
            inferred = if object.inferred { " inferred" } else { "" },
            id = escape(&object.id),
            label = escape(&object.label),
            tag = object_tag(object.kind, object.inferred),
            dot_x = OBJECT_X + 14.0,
            middle = y + OBJECT_H / 2.0,
            text_x = OBJECT_X + 26.0,
            tag_x = OBJECT_X + OBJECT_W - 12.0,
            baseline = y + OBJECT_H / 2.0 + 4.0,
        ));
    }
    svg.push_str("</svg>");
    svg
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escaped_text_has_no_markup_and_no_forbidden_characters() {
        let mut state = 0x1234_5678_9abc_def0_u64;
        let alphabet = [
            '<', '>', '&', '"', '\'', '\u{0}', '\u{b}', '\u{7f}', '\n', 'a', 'é', '漢', '\u{ffff}',
        ];
        for _ in 0..500 {
            let mut text = String::new();
            for _ in 0..40 {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                text.push(alphabet[(state % alphabet.len() as u64) as usize]);
            }
            let escaped = escape(&text);
            assert!(!escaped.contains(['<', '>', '"', '\'']), "{escaped:?}");
            assert!(
                escaped
                    .chars()
                    .all(|c| c as u32 >= 0x20 && c != '\u{7f}' && c != '\u{ffff}'),
                "{escaped:?}"
            );
            // Every ampersand starts one of the five entities.
            for (at, _) in escaped.match_indices('&') {
                let rest = &escaped[at..];
                assert!(
                    ["&amp;", "&lt;", "&gt;", "&quot;", "&apos;"]
                        .iter()
                        .any(|e| rest.starts_with(e)),
                    "{escaped:?}"
                );
            }
        }
    }
}

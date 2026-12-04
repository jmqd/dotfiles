//! Draws the graph as SVG: sessions in the left column, objects in the right.
//!
//! The page inserts this markup into its DOM, so every piece of text is
//! escaped and all styling is left to the page's stylesheet.

use std::collections::BTreeMap;

use crate::engine::{Activity, Graph, SessionView, StateView};
use crate::object::{EdgeKind, ellipsize};
use crate::relate::{Reason, Relation};

const WIDTH: f64 = 920.0;
const MARGIN: f64 = 16.0;
/// Room left of the session column for session-to-session arcs.
const ARC_ROOM: f64 = 44.0;
const SESSION_X: f64 = MARGIN + ARC_ROOM;
const SESSION_W: f64 = 300.0;
const SESSION_H: f64 = 40.0;
const SESSION_GAP: f64 = 14.0;
const OBJECT_W: f64 = 370.0;
const OBJECT_X: f64 = WIDTH - MARGIN - OBJECT_W;
const OBJECT_H: f64 = 28.0;
const OBJECT_GAP: f64 = 10.0;
const SESSION_TITLE_CHARS: usize = 38;
/// Room above an initiative's first session for its name, and around its box.
const GROUP_LABEL: f64 = 18.0;
const GROUP_PAD: f64 = 6.0;

pub struct Filter<'a> {
    /// Weakest link drawn.
    pub min: EdgeKind,
    /// Only sessions in this repository.
    pub repository: Option<&'a str>,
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

fn activity_class(activity: Activity) -> &'static str {
    match activity {
        Activity::WaitingOnUser => "waitingOnUser",
        Activity::Working => "working",
        Activity::Idle => "idle",
        Activity::Unknown => "unknown",
        Activity::Interrupted => "interrupted",
        Activity::Closed => "closed",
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

fn kind_class(kind: EdgeKind) -> &'static str {
    match kind {
        EdgeKind::Mentioned => "mentioned",
        EdgeKind::Viewed => "viewed",
        EdgeKind::Pasted => "pasted",
        EdgeKind::Acted => "acted",
        EdgeKind::Branch => "branch",
        EdgeKind::Created => "created",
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

/// The graph as one `<svg>` element.
pub fn render(graph: &Graph, filter: &Filter<'_>) -> String {
    let listed: Vec<&SessionView> = graph
        .sessions
        .iter()
        .filter(|s| {
            filter
                .repository
                .is_none_or(|repo| s.repository.as_deref() == Some(repo))
        })
        .collect();
    // Members of one initiative sit together, where its first member stands.
    let mut sessions: Vec<&SessionView> = Vec::new();
    for session in &listed {
        if sessions.iter().any(|placed| placed.id == session.id) {
            continue;
        }
        match &session.initiative {
            Some(name) => sessions.extend(
                listed
                    .iter()
                    .copied()
                    .filter(|other| other.initiative.as_ref() == Some(name)),
            ),
            None => sessions.push(session),
        }
    }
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

    // Session rows from the top down; an initiative adds room for its name
    // above its first member and a little below its last.
    let mut session_tops = Vec::new();
    let mut groups: Vec<(&str, f64, f64)> = Vec::new();
    let mut cursor = 0.0;
    for (row, session) in sessions.iter().enumerate() {
        let initiative = session.initiative.as_deref();
        let continues = row > 0
            && initiative.is_some()
            && sessions[row - 1].initiative.as_deref() == initiative;
        if row > 0 {
            cursor += SESSION_GAP;
            if !continues && sessions[row - 1].initiative.is_some() {
                cursor += GROUP_PAD;
            }
        }
        if let Some(name) = initiative {
            if continues {
                if let Some(group) = groups.last_mut() {
                    group.2 = cursor + SESSION_H;
                }
            } else {
                cursor += GROUP_LABEL;
                groups.push((name, cursor, cursor + SESSION_H));
            }
        }
        session_tops.push(cursor);
        cursor += SESSION_H;
    }
    if sessions
        .last()
        .is_some_and(|last| last.initiative.is_some())
    {
        cursor += GROUP_PAD;
    }
    let sessions_height = cursor;
    let objects_height = (objects.len() as f64 * (OBJECT_H + OBJECT_GAP) - OBJECT_GAP).max(0.0);
    let inner = sessions_height.max(objects_height).max(SESSION_H);
    let height = inner + 2.0 * MARGIN;
    let sessions_top = MARGIN + (inner - sessions_height) / 2.0;
    let session_y = |index: usize| sessions_top + session_tops[index];
    let object_y = |index: usize| {
        MARGIN + (inner - objects_height) / 2.0 + index as f64 * (OBJECT_H + OBJECT_GAP)
    };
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
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {WIDTH} {height}" role="group" aria-label="Open sessions and their related objects">"#
    );
    if sessions.is_empty() {
        svg.push_str(&format!(
            r#"<text class="empty" x="{}" y="{}" text-anchor="middle">No open sessions</text>"#,
            WIDTH / 2.0,
            height / 2.0
        ));
    }
    for (name, top, bottom) in &groups {
        svg.push_str(&format!(
            r#"<rect class="initiative" x="{x}" y="{y}" width="{width}" height="{height}" rx="10"/><text class="initiative-name" x="{text_x}" y="{text_y}">{name} · inferred</text>"#,
            x = SESSION_X - GROUP_PAD,
            y = sessions_top + top - GROUP_LABEL,
            width = SESSION_W + 2.0 * GROUP_PAD,
            height = bottom - top + GROUP_LABEL + GROUP_PAD,
            text_x = SESSION_X,
            text_y = sessions_top + top - 6.0,
            name = escape(name),
        ));
    }

    for (row, session) in sessions.iter().enumerate() {
        let y = session_y(row) + SESSION_H / 2.0;
        for other in &session.related {
            // Each pair once, from its upper session.
            let Some(&other_row) = session_row.get(other.session.as_str()) else {
                continue;
            };
            if other_row <= row {
                continue;
            }
            let other_y = session_y(other_row) + SESSION_H / 2.0;
            let reach = (14.0 + 8.0 * (other_row - row) as f64).min(ARC_ROOM - 4.0);
            svg.push_str(&format!(
                r#"<path class="rel" data-session="{}" data-other="{}" d="M{SESSION_X} {y} C{bend} {y} {bend} {other_y} {SESSION_X} {other_y}"><title>{}</title></path>"#,
                escape(&session.id),
                escape(&other.session),
                escape(&reasons_text(session, &other.session, &labels)),
                bend = SESSION_X - reach,
            ));
        }
        for edge in session.objects.iter().filter(|e| e.kind >= filter.min) {
            let Some(&target) = object_row.get(edge.object.as_str()) else {
                continue;
            };
            let (from, to) = (SESSION_X + SESSION_W, OBJECT_X);
            let target_y = object_y(target) + OBJECT_H / 2.0;
            let middle = (from + to) / 2.0;
            svg.push_str(&format!(
                r#"<path class="edge {}" data-session="{}" data-object="{}" d="M{from} {y} C{middle} {y} {middle} {target_y} {to} {target_y}"><title>{}</title></path>"#,
                kind_class(edge.kind),
                escape(&session.id),
                escape(&edge.object),
                kind_class(edge.kind),
            ));
        }
    }

    for (row, session) in sessions.iter().enumerate() {
        let y = session_y(row);
        let activity = activity_class(session.activity);
        svg.push_str(&format!(
            r#"<g class="node session" data-session="{id}" tabindex="0" role="button" aria-label="{title}, {activity}"><rect x="{SESSION_X}" y="{y}" width="{SESSION_W}" height="{SESSION_H}" rx="8"/><circle class="dot {activity}" cx="{dot_x}" cy="{middle}" r="5"/><text x="{text_x}" y="{baseline}">{name}</text></g>"#,
            id = escape(&session.id),
            title = escape(&session.title),
            dot_x = SESSION_X + 16.0,
            middle = y + SESSION_H / 2.0,
            text_x = SESSION_X + 30.0,
            baseline = y + SESSION_H / 2.0 + 4.5,
            name = escape(&ellipsize(&session.title, SESSION_TITLE_CHARS)),
        ));
    }
    for (row, (_, object)) in objects.iter().enumerate() {
        let y = object_y(row);
        let state = state_class(object.state);
        svg.push_str(&format!(
            r#"<g class="node object{inferred}" data-object="{id}" tabindex="0" role="button" aria-label="{label}"><rect x="{OBJECT_X}" y="{y}" width="{OBJECT_W}" height="{OBJECT_H}" rx="14"/><circle class="dot {state}" cx="{dot_x}" cy="{middle}" r="4"/><text x="{text_x}" y="{baseline}">{label}</text></g>"#,
            inferred = if object.inferred { " inferred" } else { "" },
            id = escape(&object.id),
            label = escape(&object.label),
            dot_x = OBJECT_X + 14.0,
            middle = y + OBJECT_H / 2.0,
            text_x = OBJECT_X + 26.0,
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

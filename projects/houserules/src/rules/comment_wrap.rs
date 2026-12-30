//! `comment-wrap`: line comments (`//`, `///`, `//!`) fit in 80 columns.
//!
//! Only a paragraph with an overlong line is reflowed, so short lines that
//! were broken on purpose stay as they are. A paragraph is a run of prose
//! lines; blank comment lines, Markdown code fences, indented code, headings,
//! tables, quotes, HTML, and link definitions are left verbatim and end it.
//! A list item wraps with a hanging indent under its text. Comments after
//! code on the same line and block comments are not touched. A word longer
//! than the width stays whole on its own line.

use std::{borrow::Cow, ops::Range};

use ra_ap_syntax::{SyntaxKind, SyntaxToken};

use super::{Edit, Finding, Rule, RuleError, Source};

const WIDTH: usize = 80;
const MESSAGE: &str = "comment exceeds 80 columns";
/// Columns a tab counts for, matching rustfmt's default `tab_spaces`.
const TAB_WIDTH: usize = 4;

pub(super) fn check(source: &Source<'_>) -> Result<Vec<Finding>, RuleError> {
    let root = source.rust(Rule::CommentWrap)?;
    let comments: Vec<CommentLine<'_>> = root
        .descendants_with_tokens()
        .filter_map(|element| element.into_token())
        .filter(|token| {
            matches!(
                token.kind(),
                SyntaxKind::COMMENT | SyntaxKind::OUTER_DOC_COMMENT | SyntaxKind::INNER_DOC_COMMENT
            )
        })
        .filter_map(|token| CommentLine::parse(source, &token))
        .collect();

    let mut findings = Vec::new();

    for group in comments
        .chunk_by(|a, b| b.line == a.line + 1 && b.indent == a.indent && b.prefix == a.prefix)
    {
        for paragraph in paragraphs(group) {
            if let Some(finding) = reflow(source, group, &paragraph) {
                findings.push(finding);
            }
        }
    }

    Ok(findings)
}

/// A `//` comment that is the only thing on its line.
struct CommentLine<'a> {
    line: u32,
    indent: &'a str,
    prefix: &'static str,
    /// Text after the prefix, without trailing whitespace.
    body: &'a str,
    /// The comment's bytes, without a trailing `\r`.
    range: Range<usize>,
}

impl<'a> CommentLine<'a> {
    fn parse(source: &Source<'a>, token: &SyntaxToken) -> Option<Self> {
        let text = source.text();
        let start = usize::from(token.text_range().start());
        let end = usize::from(token.text_range().end());
        let comment = text[start..end].trim_end_matches('\r');

        if !comment.starts_with("//") {
            return None;
        }

        let line = source.line_of(start);
        let indent = &text[source.lines.start_of(line)..start];

        if !indent.chars().all(|c| c == ' ' || c == '\t') {
            return None;
        }

        let prefix = if comment.starts_with("///") && !comment.starts_with("////") {
            "///"
        } else if comment.starts_with("//!") {
            "//!"
        } else {
            "//"
        };
        Some(CommentLine {
            line,
            indent,
            prefix,
            body: comment[prefix.len()..].trim_end(),
            range: start..start + comment.len(),
        })
    }

    /// The prose after the single space that follows the prefix, or `None`
    /// for a line that is not prose, such as `//~ ERROR` or `//-----`.
    fn content(&self) -> Option<&'a str> {
        self.body.strip_prefix(' ')
    }
}

/// Lines `first..=last` of a comment group that reflow together.
struct Paragraph<'a> {
    first: usize,
    last: usize,
    /// List marker such as `- ` or `1. `, empty for plain prose.
    marker: &'a str,
    words: Vec<&'a str>,
}

fn paragraphs<'a>(group: &[CommentLine<'a>]) -> Vec<Paragraph<'a>> {
    let mut done = Vec::new();
    let mut open: Option<Paragraph<'a>> = None;
    let mut in_fence = false;

    for (index, comment) in group.iter().enumerate() {
        let Some(content) = comment.content() else {
            done.extend(open.take());
            continue;
        };

        let trimmed = content.trim_start();
        let leading = content.len() - trimmed.len();
        let fence = trimmed.starts_with("```") || trimmed.starts_with("~~~");

        if in_fence || fence {
            in_fence ^= fence;
            done.extend(open.take());
            continue;
        }

        if let Some(paragraph) = &mut open
            && continues(paragraph, leading, trimmed)
        {
            paragraph.last = index;
            paragraph.words.extend(trimmed.split_whitespace());
            continue;
        }

        done.extend(open.take());

        if leading > 0 || trimmed.is_empty() || is_verbatim(trimmed) {
            continue;
        }

        let marker = list_marker(trimmed).unwrap_or("");
        open = Some(Paragraph {
            first: index,
            last: index,
            marker,
            words: trimmed[marker.len()..].split_whitespace().collect(),
        });
    }

    done.extend(open);
    done
}

/// Whether a line with `leading` spaces before `trimmed` continues
/// `paragraph`: plain prose continues at the same margin, a list item at its
/// hanging indent.
fn continues(paragraph: &Paragraph<'_>, leading: usize, trimmed: &str) -> bool {
    if trimmed.is_empty() || is_verbatim(trimmed) {
        return false;
    }

    match paragraph.marker.len() {
        0 => leading == 0 && list_marker(trimmed).is_none(),
        hang => leading == hang,
    }
}

/// Markdown that reflowing would break.
fn is_verbatim(trimmed: &str) -> bool {
    trimmed.starts_with(['#', '|', '>', '<'])
        || (trimmed.starts_with('[') && trimmed.contains("]:"))
}

/// `- `, `* `, `+ `, `1. ` or `1) ` at the start of `trimmed`.
fn list_marker(trimmed: &str) -> Option<&str> {
    if trimmed.starts_with("- ") || trimmed.starts_with("* ") || trimmed.starts_with("+ ") {
        return Some(&trimmed[..2]);
    }

    let digits = trimmed.bytes().take_while(u8::is_ascii_digit).count();
    let rest = &trimmed[digits..];
    (digits > 0 && (rest.starts_with(". ") || rest.starts_with(") ")))
        .then(|| &trimmed[..digits + 2])
}

fn reflow(
    source: &Source<'_>,
    group: &[CommentLine<'_>],
    paragraph: &Paragraph<'_>,
) -> Option<Finding> {
    let lines = &group[paragraph.first..=paragraph.last];
    let indent_width = columns(lines[0].indent);
    let overlong = lines
        .iter()
        .find(|line| indent_width + line.prefix.len() + line.body.chars().count() > WIDTH)?;

    let first = &lines[0];
    let hang = " ".repeat(paragraph.marker.len());
    let line_ending = source.line_ending();
    let mut out = String::new();
    let mut line_width = 0;
    let mut line_has_word = false;

    for word in &paragraph.words {
        let word_width = word.chars().count();

        if line_has_word && line_width + 1 + word_width > WIDTH {
            out.push_str(line_ending);
            line_has_word = false;
        }

        if line_has_word {
            out.push(' ');
            line_width += 1;
        } else {
            let lead = if out.is_empty() {
                paragraph.marker
            } else {
                &hang
            };

            if !out.is_empty() {
                out.push_str(first.indent);
            }

            out.push_str(first.prefix);
            out.push(' ');
            out.push_str(lead);
            line_width = indent_width + first.prefix.len() + 1 + lead.len();
        }

        out.push_str(word);
        line_width += word_width;
        line_has_word = true;
    }

    let range = first.range.start..lines[lines.len() - 1].range.end;

    if source.text()[range.clone()] == out {
        return None;
    }

    Some(Finding {
        rule: Rule::CommentWrap,
        line: overlong.line,
        lines: first.line..=lines[lines.len() - 1].line,
        message: Cow::Borrowed(MESSAGE),
        edits: vec![Edit {
            range,
            replacement: Cow::Owned(out),
        }],
    })
}

fn columns(indent: &str) -> usize {
    indent
        .chars()
        .map(|c| if c == '\t' { TAB_WIDTH } else { 1 })
        .sum()
}

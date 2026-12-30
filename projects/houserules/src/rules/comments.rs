//! Line comments as the comment rules see them: runs of `//`, `///`, or `//!`
//! lines, split into the paragraphs that Markdown makes of them.

use std::ops::Range;

use ra_ap_syntax::{SyntaxKind, SyntaxNode, SyntaxToken};

use super::Source;

/// Columns a comment line may fill.
pub(super) const WIDTH: usize = 80;

/// Columns a tab counts for, matching rustfmt's default `tab_spaces`.
const TAB_WIDTH: usize = 4;

/// Every line comment under `root` that has its line to itself.
pub(super) fn comment_lines<'a>(source: &Source<'a>, root: &SyntaxNode) -> Vec<CommentLine<'a>> {
    root.descendants_with_tokens()
        .filter_map(|element| element.into_token())
        .filter(|token| {
            matches!(
                token.kind(),
                SyntaxKind::COMMENT | SyntaxKind::OUTER_DOC_COMMENT | SyntaxKind::INNER_DOC_COMMENT
            )
        })
        .filter_map(|token| CommentLine::parse(source, &token))
        .collect()
}

/// Splits `comments` into runs of adjacent lines with one indent and prefix.
pub(super) fn groups<'c, 'a>(
    comments: &'c [CommentLine<'a>],
) -> impl Iterator<Item = &'c [CommentLine<'a>]> {
    comments.chunk_by(|a, b| b.line == a.line + 1 && b.indent == a.indent && b.prefix == a.prefix)
}

/// A `//` comment that is the only thing on its line.
pub(super) struct CommentLine<'a> {
    pub(super) line: u32,
    pub(super) indent: &'a str,
    pub(super) prefix: &'static str,
    /// Text after the prefix, without trailing whitespace.
    pub(super) body: &'a str,

    /// The comment's bytes, without a trailing `\r`.
    pub(super) range: Range<usize>,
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

    /// Columns up to the end of the text.
    pub(super) fn width(&self) -> usize {
        columns(self.indent) + self.prefix.len() + self.body.chars().count()
    }

    /// The prose after the single space that follows the prefix, or `None`
    /// for a line that is not prose, such as `//~ ERROR` or `//-----`.
    fn content(&self) -> Option<&'a str> {
        self.body.strip_prefix(' ')
    }
}

/// Lines `first..=last` of a comment group that reflow together.
pub(super) struct Paragraph<'a> {
    pub(super) first: usize,
    pub(super) last: usize,
    /// List marker such as `- ` or `1. `, empty for plain prose.
    pub(super) marker: &'a str,

    pub(super) words: Vec<&'a str>,
}

pub(super) fn paragraphs<'a>(group: &[CommentLine<'a>]) -> Vec<Paragraph<'a>> {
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

pub(super) fn columns(indent: &str) -> usize {
    indent
        .chars()
        .map(|c| if c == '\t' { TAB_WIDTH } else { 1 })
        .sum()
}

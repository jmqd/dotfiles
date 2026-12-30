//! `comment-wrap`: line comments (`//`, `///`, `//!`) fit in 80 columns.
//!
//! Only a paragraph with an overlong line is reflowed, so short lines that
//! were broken on purpose stay as they are. A paragraph is a run of prose
//! lines; blank comment lines, Markdown code fences, indented code, headings,
//! tables, quotes, HTML, and link definitions are left verbatim and end it.
//! A list item wraps with a hanging indent under its text. Comments after
//! code on the same line and block comments are not touched. A word longer
//! than the width stays whole on its own line.

use std::borrow::Cow;

use super::{
    Edit, Finding, Rule, RuleError, Source,
    comments::{CommentLine, Paragraph, WIDTH, columns, comment_lines, groups, paragraphs},
};

const MESSAGE: &str = "comment exceeds 80 columns";

pub(super) fn check(source: &Source<'_>) -> Result<Vec<Finding>, RuleError> {
    let root = source.rust(Rule::CommentWrap)?;
    let comments = comment_lines(source, &root);
    let mut findings = Vec::new();

    for group in groups(&comments) {
        for paragraph in paragraphs(group) {
            if let Some(finding) = reflow(source, group, &paragraph) {
                findings.push(finding);
            }
        }
    }

    Ok(findings)
}

fn reflow(
    source: &Source<'_>,
    group: &[CommentLine<'_>],
    paragraph: &Paragraph<'_>,
) -> Option<Finding> {
    let lines = &group[paragraph.first..=paragraph.last];
    let indent_width = columns(lines[0].indent);
    let overlong = lines.iter().find(|line| line.width() > WIDTH)?;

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

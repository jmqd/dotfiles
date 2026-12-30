//! `comment-period`: a `//` comment written as a sentence ends like one.
//!
//! Syntax cannot tell a sentence from a label such as `// Table frames`, so
//! the rule covers only paragraphs of at least [`MIN_WORDS`] words that start
//! with a capital letter or inline code. It leaves alone
//!
//! - list items, and paragraphs that introduce the list, code, or table right
//!   below them;
//! - labels such as `GIVEN:`, except the tags in [`TAGS`];
//! - text that looks like code, ends in a URL, or states a copyright.
//!
//! Doc comments are clippy's: `doc_paragraphs_missing_punctuation`.
//!
//! A period that would pass the width limit takes the last word with it to a
//! new line, unless `comment-wrap` is about to reflow the paragraph anyway.

use std::borrow::Cow;

use super::{
    Edit, Finding, Rule, RuleError, Source,
    comments::{CommentLine, Paragraph, WIDTH, comment_lines, groups, paragraphs},
};

/// Shorter comments are mostly labels.
const MIN_WORDS: usize = 6;

/// Words that may open a sentence with a colon after them.
const TAGS: &[&str] = &[
    "FIXME",
    "HACK",
    "INVARIANT",
    "NOTE",
    "PANICS",
    "SAFETY",
    "TODO",
    "XXX",
];

/// Characters that may close a sentence after its punctuation.
const CLOSERS: &[char] = &[')', ']', '"', '\'', '`', '*', '_'];

pub(super) fn check(source: &Source<'_>) -> Result<Vec<Finding>, RuleError> {
    let root = source.rust(Rule::CommentPeriod)?;
    let comments = comment_lines(source, &root);
    let mut findings = Vec::new();

    for group in groups(&comments).filter(|group| group[0].prefix == "//") {
        for paragraph in paragraphs(group) {
            let introduces_next_line = group
                .get(paragraph.last + 1)
                .is_some_and(|next| !next.body.is_empty());

            if paragraph.marker.is_empty()
                && !introduces_next_line
                && lacks_final_punctuation(&paragraph.words)
            {
                findings.push(add_period(source, group, &paragraph));
            }
        }
    }

    Ok(findings)
}

/// Whether `words` read as a sentence that nothing ends.
fn lacks_final_punctuation(words: &[&str]) -> bool {
    let [first, .., last] = words else {
        return false;
    };

    words.len() >= MIN_WORDS
        && opens_sentence(first)
        && !last.contains("://")
        && !last
            .trim_end_matches(CLOSERS)
            .ends_with(['.', '!', '?', ':', ';', ',', '…'])
        && last.ends_with(|c: char| c.is_alphanumeric() || CLOSERS.contains(&c))
        && !words.contains(&"Copyright")
        && !has_code(words)
}

fn opens_sentence(word: &str) -> bool {
    match word.strip_suffix(':') {
        // `TODO(name):` is a `TODO`.
        Some(label) => label
            .split('(')
            .next()
            .is_some_and(|tag| TAGS.contains(&tag.to_uppercase().as_str())),
        None => word.starts_with(|c: char| c.is_uppercase() || c == '`'),
    }
}

/// Whether `words` hold `=` or braces outside inline code.
fn has_code(words: &[&str]) -> bool {
    words
        .join(" ")
        .split('`')
        .step_by(2)
        .any(|prose| prose.contains(['=', '{', '}']))
}

fn add_period(
    source: &Source<'_>,
    group: &[CommentLine<'_>],
    paragraph: &Paragraph<'_>,
) -> Finding {
    let lines = &group[paragraph.first..=paragraph.last];
    let last = &group[paragraph.last];
    let body_start = last.range.start + last.prefix.len();
    let end = body_start + last.body.len();
    let mut edits = vec![];

    if last.width() == WIDTH
        && lines.iter().all(|line| line.width() <= WIDTH)
        && let Some((rest, word)) = last.body.rsplit_once(' ')
        && !rest.trim().is_empty()
    {
        edits.push(Edit {
            range: body_start + rest.trim_end().len()..end - word.len(),
            replacement: Cow::Owned(format!(
                "{}{}{} ",
                source.line_ending(),
                last.indent,
                last.prefix
            )),
        });
    }

    edits.push(Edit {
        range: end..end,
        replacement: Cow::Borrowed("."),
    });

    Finding {
        rule: Rule::CommentPeriod,
        line: last.line,
        lines: lines[0].line..=last.line,
        message: Cow::Borrowed("comment sentence has no final punctuation"),
        edits,
    }
}

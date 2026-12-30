//! `markdown-table`: the columns of a Markdown table line up in the source.
//!
//! It covers Markdown files and `///` and `//!` comments. Every row gets
//! outer pipes, one space inside each cell, and padding to the widest cell in
//! its column. Padding follows the column's own alignment, and the delimiter
//! row fills the column, which is also how Prettier lays tables out. Widths
//! are terminal columns, so a Japanese character counts for two.
//!
//! A Markdown parser finds the tables, so one inside a code block is text.
//! Cells are copied as written, and rendering stays the same.
//!
//! A row with more cells than the header is only reported: Markdown drops
//! the extra cells, and the usual cause is a `|` that should be escaped.

use std::{borrow::Cow, iter, ops::Range};

use pulldown_cmark::{Alignment, Event, Options, Parser, Tag};
use unicode_width::UnicodeWidthStr;

use super::{
    Edit, Finding, Rule, RuleError, Source,
    comments::{comment_lines, groups},
};
use crate::Language;

/// The narrowest column whose delimiter can show any alignment, as `:-:`.
const MIN_WIDTH: usize = 3;

/// What Markdown strips around a cell. `str::trim` would also remove
/// no-break and ideographic spaces, which are content.
const BLANKS: [char; 2] = [' ', '\t'];

pub(super) fn check(source: &Source<'_>) -> Result<Vec<Finding>, RuleError> {
    match source.language() {
        Language::Markdown => Ok(check_file(source)),
        Language::Rust => check_doc_comments(source),
    }
}

fn check_file(source: &Source<'_>) -> Vec<Finding> {
    let text = source.text();

    tables(text)
        .into_iter()
        .filter_map(|table| {
            let first_line = source.line_of(table.range.start);

            finding(source, &table, first_line, table.range.clone(), |rows| {
                rows.join(source.line_ending())
            })
        })
        .collect()
}

fn check_doc_comments(source: &Source<'_>) -> Result<Vec<Finding>, RuleError> {
    let root = source.rust(Rule::MarkdownTable)?;
    let comments = comment_lines(source, &root);
    let mut findings = Vec::new();

    for group in groups(&comments).filter(|group| group[0].prefix != "//") {
        let bodies: Vec<&str> = group
            .iter()
            .map(|comment| comment.body.strip_prefix(' ').unwrap_or(comment.body))
            .collect();

        let text = bodies.join("\n");

        for table in tables(&text) {
            let first = text[..table.range.start].matches('\n').count();
            let lines = &group[first..=first + text[table.range.clone()].matches('\n').count()];
            let (opening, closing) = (&lines[0], &lines[lines.len() - 1]);
            let end = closing.range.start + closing.prefix.len() + closing.body.len();
            let separator = format!("{}{}", source.line_ending(), opening.indent);

            findings.extend(finding(
                source,
                &table,
                opening.line,
                opening.range.start..end,
                |rows| {
                    let rows: Vec<String> = rows
                        .iter()
                        .map(|row| format!("{} {row}", opening.prefix))
                        .collect();

                    rows.join(&separator)
                },
            ));
        }
    }

    Ok(findings)
}

/// Reports `table`, which starts on `first_line` and fills the bytes `range`
/// of the source, unless it equals what `render` makes of its aligned rows.
fn finding(
    source: &Source<'_>,
    table: &Table,
    first_line: u32,
    range: Range<usize>,
    render: impl FnOnce(&[String]) -> String,
) -> Option<Finding> {
    let lines = first_line..=source.line_of(range.end);

    match &table.layout {
        Layout::ExcessCells { row } => Some(Finding {
            rule: Rule::MarkdownTable,
            line: (first_line..).nth(*row)?,
            lines,
            message: Cow::Borrowed(
                "table row has more cells than its header; write a literal `|` as `\\|`",
            ),
            edits: vec![],
        }),
        Layout::Aligned(rows) => {
            let replacement = render(rows);

            (source.text()[range.clone()] != replacement).then(|| Finding {
                rule: Rule::MarkdownTable,
                line: first_line,
                lines,
                message: Cow::Borrowed("table columns are not aligned"),
                edits: vec![Edit {
                    range,
                    replacement: Cow::Owned(replacement),
                }],
            })
        }
    }
}

struct Table {
    /// The table's bytes, from the start of its first line.
    range: Range<usize>,

    layout: Layout,
}

enum Layout {
    /// The table's lines with aligned columns.
    Aligned(Vec<String>),

    /// The line at index `row` of the table has more cells than the header.
    ExcessCells { row: usize },
}

fn tables(text: &str) -> Vec<Table> {
    // Front matter and alerts change what counts as a table.
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_GFM | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS;

    Parser::new_ext(text, options)
        .into_offset_iter()
        .filter_map(|(event, range)| match event {
            Event::Start(Tag::Table(alignments)) => {
                let start = text[..range.start].rfind('\n').map_or(0, |i| i + 1);
                let block = text[start..range.end].trim_end_matches([' ', '\t', '\r', '\n']);
                let row = &text[range.start..];
                let indent = row.len() - row.trim_start_matches(BLANKS).len();

                Some(Table {
                    range: start..start + block.len(),
                    layout: lay_out(block, range.start - start + indent, &alignments),
                })
            }
            _ => None,
        })
        .collect()
}

/// Aligns the table `block`, whose first row starts `prefix_len` bytes into
/// it, after the markers of the lists and quotes that hold the table.
fn lay_out(block: &str, prefix_len: usize, alignments: &[Alignment]) -> Layout {
    let (first_prefix, _) = block.split_at(prefix_len);
    // A list marker appears once; the lines below are indented to match.
    let next_prefix: String = first_prefix
        .chars()
        .map(|c| {
            if c == '>' || BLANKS.contains(&c) {
                c
            } else {
                ' '
            }
        })
        .collect();

    let rows: Vec<Vec<&str>> = block
        .lines()
        .enumerate()
        .map(|(index, line)| match index {
            0 => cells(&line[prefix_len..]),
            _ => cells(line.trim_start_matches([' ', '\t', '>'])),
        })
        .collect();

    if let Some(row) = rows.iter().position(|row| row.len() > alignments.len()) {
        return Layout::ExcessCells { row };
    }

    let mut widths = vec![MIN_WIDTH; alignments.len()];

    for (_, row) in rows.iter().enumerate().filter(|(index, _)| *index != 1) {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = cell.width().max(*width);
        }
    }

    let aligned = rows
        .iter()
        .enumerate()
        .map(|(index, row)| {
            let prefix = if index == 0 {
                first_prefix
            } else {
                &next_prefix
            };
            // Markdown fills short rows with empty cells.
            let row = row.iter().copied().chain(iter::repeat(""));
            let cells: Vec<String> = alignments
                .iter()
                .zip(&widths)
                .zip(row)
                .map(|((alignment, &width), cell)| match index {
                    1 => delimiter(*alignment, width),
                    _ => pad(cell, *alignment, width),
                })
                .collect();

            format!("{prefix}| {} |", cells.join(" | "))
        })
        .collect();

    Layout::Aligned(aligned)
}

/// Splits a row at its pipes. Only a backslash right before a pipe escapes
/// it; code spans do not.
fn cells(row: &str) -> Vec<&str> {
    let row = row.trim_matches(BLANKS);
    let row = row.strip_prefix('|').unwrap_or(row);
    let row = match row.strip_suffix('|') {
        Some(rest) if !rest.ends_with('\\') => rest,
        _ => row,
    };

    let mut cells = Vec::new();
    let mut start = 0;

    for (pipe, _) in row.match_indices('|') {
        if !row[..pipe].ends_with('\\') {
            cells.push(row[start..pipe].trim_matches(BLANKS));
            start = pipe + 1;
        }
    }

    cells.push(row[start..].trim_matches(BLANKS));
    cells
}

fn delimiter(alignment: Alignment, width: usize) -> String {
    match alignment {
        Alignment::None => "-".repeat(width),
        Alignment::Left => format!(":{}", "-".repeat(width - 1)),
        Alignment::Center => format!(":{}:", "-".repeat(width - 2)),
        Alignment::Right => format!("{}:", "-".repeat(width - 1)),
    }
}

fn pad(cell: &str, alignment: Alignment, width: usize) -> String {
    let padding = width - cell.width();
    let left = match alignment {
        Alignment::None | Alignment::Left => 0,
        Alignment::Center => padding / 2,
        Alignment::Right => padding,
    };

    format!("{}{cell}{}", " ".repeat(left), " ".repeat(padding - left))
}

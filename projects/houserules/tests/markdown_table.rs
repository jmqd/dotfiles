use houserules::{Finding, Language, Rule, apply_fixes, check, diff::ChangedLines};
use proptest::prelude::*;
use pulldown_cmark::{Event, Options, Parser};
use unicode_width::UnicodeWidthStr;

fn findings(language: Language, source: &str) -> Vec<Finding> {
    check(language, source, &[Rule::MarkdownTable], &ChangedLines::All).expect("test input parses")
}

fn fix(language: Language, source: &str) -> String {
    apply_fixes(source, &findings(language, source))
}

#[test]
fn columns_are_padded_to_their_widest_cell_and_follow_their_alignment() {
    let input = "# Players

|Name|Rank | Points|Note|
|---|:-:|--:|:--|
| Efren | 1 | 1200 | `a \\| b` |
|高木 | 12|9
";
    let expected = "# Players

| Name  | Rank | Points | Note     |
| ----- | :--: | -----: | :------- |
| Efren |  1   |   1200 | `a \\| b` |
| 高木  |  12  |      9 |          |
";
    assert_eq!(fix(Language::Markdown, input), expected);
}

#[test]
fn table_without_outer_pipes_gets_them() {
    let input = "a | b\n--|--\nlonger | c\n";
    let expected = "| a      | b   |\n| ------ | --- |\n| longer | c   |\n";
    assert_eq!(fix(Language::Markdown, input), expected);
}

#[test]
fn tables_inside_lists_and_quotes_keep_their_place() {
    let input = "1. | a | b |
   |---|---|
   | long cell | c |

- item

  | a | b |
  |---|---|
  | long cell | c |

> [!NOTE]
> | a | b |
> |---|---|
> | long cell | c |
";
    let expected = "1. | a         | b   |
   | --------- | --- |
   | long cell | c   |

- item

  | a         | b   |
  | --------- | --- |
  | long cell | c   |

> [!NOTE]
> | a         | b   |
> | --------- | --- |
> | long cell | c   |
";
    assert_eq!(fix(Language::Markdown, input), expected);
}

#[test]
fn text_that_only_looks_like_a_table_is_left_alone() {
    let input = "---
title: a
b: |
  | x | y |
  |---|---|
---

```
| a | b |
|---|---|
| long cell | c |
```

    | a | b |
    |---|---|
    | long cell | c |

A | B in prose, and `x | y` in code.
";
    assert_eq!(fix(Language::Markdown, input), input);
}

#[test]
fn row_with_more_cells_than_the_header_is_reported_and_not_changed() {
    let input = "| a | b |\n|---|---|\n| 1 | 2 |\n| `x | y` | 2 |\n";
    let found = findings(Language::Markdown, input);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].line, 4);
    assert_eq!(fix(Language::Markdown, input), input);
}

#[test]
fn tables_in_doc_comments_are_aligned_and_other_comments_are_not() {
    let input = "mod m {
    /// Units:
    ///
    /// | unit | inches |
    /// |---|--:|
    /// | diamond | 12.5 |
    ///
    /// ```text
    /// | a | b |
    /// |---|---|
    /// ```
    fn f() {}

    // | a | b |
    // |---|---|
    fn g() {}
}
";
    let expected = "mod m {
    /// Units:
    ///
    /// | unit    | inches |
    /// | ------- | -----: |
    /// | diamond |   12.5 |
    ///
    /// ```text
    /// | a | b |
    /// |---|---|
    /// ```
    fn f() {}

    // | a | b |
    // |---|---|
    fn g() {}
}
";
    assert_eq!(fix(Language::Rust, input), expected);
}

#[test]
fn crlf_files_keep_crlf_line_endings() {
    let input = "|a|b|\r\n|-|-|\r\n|c|d|\r\n";
    let expected = "| a   | b   |\r\n| --- | --- |\r\n| c   | d   |\r\n";
    assert_eq!(fix(Language::Markdown, input), expected);
}

const CELLS: &[&str] = &[
    "",
    "a",
    "two words",
    "`x \\| y`",
    "**bold**",
    "日本語",
    "no-break\u{a0}",
    "\u{3000}全角",
    "é",
    "[link](https://example.com)",
    "back\\",
    "-",
    "1",
];

/// A table with ragged spacing and row lengths, in one of several containers.
fn table() -> impl Strategy<Value = String> {
    let delimiter = prop::sample::select(vec!["---", ":--", "--:", ":-:", "-"]);
    let spaces = prop::sample::select(vec!["", " ", "  "]);
    let container = prop::sample::select(vec![("", ""), ("> ", "> "), ("- ", "  "), ("  ", "")]);

    (1..5_usize)
        .prop_flat_map(move |columns| {
            let cell = (prop::sample::select(CELLS), spaces.clone());
            let row = move |sizes| prop::collection::vec(cell.clone(), sizes);

            (
                row(columns..=columns),
                prop::collection::vec(delimiter.clone(), columns),
                prop::collection::vec(row(1..=columns), 0..5),
                container.clone(),
            )
        })
        .prop_map(|(header, delimiters, rows, (first, next))| {
            // A space before each pipe keeps `back\` from escaping it.
            let line = |row: &[(&str, &str)]| {
                let cells: String = row
                    .iter()
                    .map(|(cell, space)| format!("{space}{cell} |"))
                    .collect();

                format!("|{cells}\n")
            };

            let mut source = format!("Intro.\n\n{first}{}", line(&header));
            source.push_str(&format!("{next}|{}|\n", delimiters.join("|")));

            for row in &rows {
                source.push_str(next);
                source.push_str(&line(row));
            }

            source.push_str("\nOutro.\n");
            source
        })
}

fn events(source: &str) -> Vec<Event<'_>> {
    Parser::new_ext(source, Options::ENABLE_TABLES).collect()
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 512, rng_seed: proptest::test_runner::RngSeed::Fixed(0x7461_626c_6573), ..ProptestConfig::default() })]

    #[test]
    fn aligning_does_not_change_what_a_table_renders(source in table()) {
        let fixed = fix(Language::Markdown, &source);
        prop_assert_eq!(events(&fixed), events(&source), "{}", fixed);
    }

    #[test]
    fn aligned_tables_have_lines_of_one_width_and_stay_as_they_are(source in table()) {
        let fixed = fix(Language::Markdown, &source);
        let widths: Vec<usize> = fixed
            .lines()
            .filter(|line| line.contains('|'))
            .map(UnicodeWidthStr::width)
            .collect();
        prop_assert!(widths.windows(2).all(|pair| pair[0] == pair[1]), "{fixed}");
        prop_assert!(findings(Language::Markdown, &fixed).is_empty(), "{fixed}");
    }
}

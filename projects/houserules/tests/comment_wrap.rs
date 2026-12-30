use houserules::{Language, Rule, apply_fixes, check, diff::ChangedLines};
use proptest::prelude::*;

fn fix(source: &str) -> String {
    let findings = check(
        Language::Rust,
        source,
        &[Rule::CommentWrap],
        &ChangedLines::All,
    )
    .expect("test input parses");

    apply_fixes(source, &findings)
}

#[test]
fn overlong_paragraph_is_reflowed_to_80_columns() {
    let input = "fn f() {
    // A token raises GitHub's anonymous rate limit. Pass it on stdin so it never appears
    // in the process list.
    a();
}
";
    let expected = "fn f() {
    // A token raises GitHub's anonymous rate limit. Pass it on stdin so it
    // never appears in the process list.
    a();
}
";
    assert_eq!(fix(input), expected);
}

#[test]
fn doc_comment_list_items_wrap_under_their_text() {
    let input = "/// Steps:
///
/// - Read the configuration file from disk and fail when it is missing or malformed.
/// 1. Then validate every entry against the schema before applying anything at all.
fn f() {}
";
    let expected = "/// Steps:
///
/// - Read the configuration file from disk and fail when it is missing or
///   malformed.
/// 1. Then validate every entry against the schema before applying anything at
///    all.
fn f() {}
";
    assert_eq!(fix(input), expected);
}

#[test]
fn short_lines_code_fences_and_trailing_comments_are_left_alone() {
    let input = "/// Short line one.
/// Short line two.
///
/// ```
/// let value = some_function_with_a_long_name(first_argument, second_argument, third);
/// ```
///
///     indented_code_that_is_much_too_long_for_eighty_columns(first, second, third);
///
/// | a table row that is far too long to fit inside eighty columns of text | x |
fn f() {
    a(); // a trailing comment after code that runs well past the eighty column limit
    let s = \"
    // not a comment but a string line that runs well past the eighty column limit
    \";
}
";
    assert_eq!(fix(input), input);
}

#[test]
fn overlong_unbreakable_word_is_not_reported() {
    let input =
        "// See https://example.com/a/very/long/path/that/cannot/be/broken/anywhere/at/all/ok
fn f() {}
";
    let expected = "// See
// https://example.com/a/very/long/path/that/cannot/be/broken/anywhere/at/all/ok
fn f() {}
";
    let fixed = fix(input);
    assert_eq!(fixed, expected);
    let findings = check(
        Language::Rust,
        &fixed,
        &[Rule::CommentWrap],
        &ChangedLines::All,
    )
    .expect("parses");
    assert!(findings.is_empty(), "{findings:?}");
}

#[test]
fn comment_kinds_and_indents_wrap_separately() {
    let input = "//! Module docs that are long enough to need wrapping once they pass eighty cols.
// A plain comment directly below, which must not be merged into the docs.
fn f() {}
";
    let expected = "//! Module docs that are long enough to need wrapping once they pass eighty
//! cols.
// A plain comment directly below, which must not be merged into the docs.
fn f() {}
";
    assert_eq!(fix(input), expected);
}

const WORDS: &[&str] = &[
    "a",
    "word",
    "longer",
    "`code`",
    "https://example.com/a/very/long/path/that/cannot/be/broken/anywhere/at/all/ok",
];

fn commented_function() -> impl Strategy<Value = String> {
    let line = prop::collection::vec(0..WORDS.len(), 0..30).prop_map(|words| {
        words
            .iter()
            .map(|&i| WORDS[i])
            .collect::<Vec<_>>()
            .join(" ")
    });
    let prefix = prop::sample::select(vec!["// ", "/// ", "    // ", "// - ", "// 1. "]);
    prop::collection::vec((prefix, line), 0..8).prop_map(|lines| {
        let mut source = String::from("mod m {\n");

        for (prefix, line) in lines {
            source.push_str(prefix);
            source.push_str(&line);
            source.push('\n');
        }

        source.push_str("fn f() {}\n}\n");
        source
    })
}

fn words_of(source: &str) -> Vec<&str> {
    source
        .split_whitespace()
        .filter(|word| !word.starts_with("//"))
        .collect()
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 512, rng_seed: proptest::test_runner::RngSeed::Fixed(0x636f_6d6d_656e), ..ProptestConfig::default() })]

    #[test]
    fn wrapping_twice_changes_nothing_more(source in commented_function()) {
        let once = fix(&source);
        prop_assert_eq!(fix(&once), once);
    }

    #[test]
    fn wrapping_keeps_every_word_in_order(source in commented_function()) {
        let fixed = fix(&source);
        prop_assert_eq!(words_of(&fixed), words_of(&source));
    }

    #[test]
    fn wrapped_lines_fit_unless_one_word_is_too_long(source in commented_function()) {
        let fixed = fix(&source);
        for line in fixed.lines() {
            let words = line
                .split_whitespace()
                .filter(|word| !word.starts_with("//") && *word != "-" && *word != "1.")
                .count();
            prop_assert!(line.chars().count() <= 80 || words == 1, "{line:?}");
        }
    }
}

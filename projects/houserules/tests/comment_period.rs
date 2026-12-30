use houserules::{Language, Rule, apply_fixes, check, diff::ChangedLines};
use proptest::prelude::*;

fn fix_with(rules: &[Rule], source: &str) -> String {
    let findings =
        check(Language::Rust, source, rules, &ChangedLines::All).expect("test input parses");

    apply_fixes(source, &findings)
}

fn fix(source: &str) -> String {
    fix_with(&[Rule::CommentPeriod], source)
}

#[test]
fn unfinished_sentences_get_a_period() {
    let input = "fn f() {
    // The cache is warm by now
    // because every caller loads it
    a();
    // TODO(jmq): drop this once the server sorts
    b();
    // SAFETY: `index` is below the length (checked above)
    c();
    // First paragraph of the comment here
    //
    // `second` paragraph calls the function `d()`
    d();
}
";
    let expected = "fn f() {
    // The cache is warm by now
    // because every caller loads it.
    a();
    // TODO(jmq): drop this once the server sorts.
    b();
    // SAFETY: `index` is below the length (checked above).
    c();
    // First paragraph of the comment here.
    //
    // `second` paragraph calls the function `d()`.
    d();
}
";
    assert_eq!(fix(input), expected);
}

#[test]
fn comments_that_are_finished_or_are_not_sentences_are_left_alone() {
    let input = "// Copyright 2024 The Example Project Authors and others
/// Doc comments belong to clippy, not here
fn f() {
    // Edits through the apps
    a();
    // lowercase notes are not treated as sentences
    b();
    // GIVEN: a revision that changes one file
    c();
    // Is this the end of it all?
    d();
    // (It ends inside the closing parenthesis here.)
    e();
    // Bytes on the wire = header plus body length
    f();
    // The format is described at https://example.com/spec
    g();
    // The steps to follow here are
    // - first load every row from the file
    // - then sort all of the loaded rows
    h();
    i(); // Trailing comments after code are left alone
}
";
    assert_eq!(fix(input), input);
}

#[test]
fn period_that_does_not_fit_takes_the_last_word_to_a_new_line() {
    let input = "fn f() {
    // This comment line was written so that it comes out exactly eighty columns
    a();
}
";
    let expected = "fn f() {
    // This comment line was written so that it comes out exactly eighty
    // columns.
    a();
}
";
    assert_eq!(input.lines().nth(1).map(str::len), Some(80));
    assert_eq!(fix(input), expected);
}

#[test]
fn overlong_sentence_is_wrapped_and_finished_in_one_pass() {
    let input = "fn f() {
    // A token raises GitHub's anonymous rate limit. Pass it on stdin so it never appears
    // in the process list
    a();
}
";
    let expected = "fn f() {
    // A token raises GitHub's anonymous rate limit. Pass it on stdin so it
    // never appears in the process list.
    a();
}
";
    assert_eq!(
        fix_with(&[Rule::CommentPeriod, Rule::CommentWrap], input),
        expected
    );
}

const WORDS: &[&str] = &["A", "word", "longer", "`code`", "end.", "TODO:", "(aside)"];

fn commented_function() -> impl Strategy<Value = String> {
    let line =
        prop::collection::vec(prop::sample::select(WORDS), 0..14).prop_map(|words| words.join(" "));
    let prefix = prop::sample::select(vec!["// ", "/// ", "    // ", "// - "]);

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

proptest! {
    #![proptest_config(ProptestConfig { cases: 512, rng_seed: proptest::test_runner::RngSeed::Fixed(0x7065_7269_6f64), ..ProptestConfig::default() })]

    #[test]
    fn fixing_twice_changes_nothing_more(source in commented_function()) {
        let once = fix(&source);
        prop_assert_eq!(fix(&once), once);
    }

    #[test]
    fn fixing_adds_only_periods_and_never_makes_a_fitting_comment_overlong(source in commented_function()) {
        let fixed = fix(&source);
        let text = |source: &str| source.replace(['.', '/', ' ', '\n'], "");
        prop_assert_eq!(text(&fixed), text(&source));

        let fits = |source: &str| source.lines().all(|line| line.chars().count() <= 80);
        prop_assert!(fits(&fixed) || !fits(&source), "{fixed}");
    }
}

use houserules::{Rule, apply_fixes, check, diff::ChangedLines};
use proptest::prelude::*;

fn findings(source: &str) -> Vec<houserules::Finding> {
    check(source, &[Rule::Blanklines], &ChangedLines::All).expect("test input parses")
}

fn fix(source: &str) -> String {
    apply_fixes(source, &findings(source))
}

#[test]
fn early_return_before_tail_expression_gets_blank_line() {
    let input = r#"/// Fails if the statement is compiled for a role that is not a superuser,
/// which may not create a relation named `name` in its schema.
pub(crate) fn check_create_in_schema(resolver: &Resolver, name: &ast::QualifiedName) -> Result<()> {
    if !resolver.role_is_not_superuser {
        return Ok(());
    }
    Err(permission_denied(create_in_schema_denial(name)))
}
"#;
    let expected = r#"/// Fails if the statement is compiled for a role that is not a superuser,
/// which may not create a relation named `name` in its schema.
pub(crate) fn check_create_in_schema(resolver: &Resolver, name: &ast::QualifiedName) -> Result<()> {
    if !resolver.role_is_not_superuser {
        return Ok(());
    }

    Err(permission_denied(create_in_schema_denial(name)))
}
"#;
    assert_eq!(fix(input), expected);
}

#[test]
fn every_block_construct_gets_blank_line_before_next_statement() {
    let input = "fn f() {
    if a {
        b();
    } else {
        c();
    }
    match x {
        _ => {}
    }
    for i in 0..3 {
        d(i);
    }
    while e() {
        f();
    }
    'outer: loop {
        break 'outer;
    }
    let Some(y) = z else {
        return;
    };
    unsafe {
        g();
    }
    let x = match y {
        _ => 1,
    };
    h();
}
";
    let expected = "fn f() {
    if a {
        b();
    } else {
        c();
    }

    match x {
        _ => {}
    }

    for i in 0..3 {
        d(i);
    }

    while e() {
        f();
    }

    'outer: loop {
        break 'outer;
    }

    let Some(y) = z else {
        return;
    };

    unsafe {
        g();
    }

    let x = match y {
        _ => 1,
    };
    h();
}
";
    assert_eq!(fix(input), expected);
}

#[test]
fn blank_line_goes_above_comment_that_follows_block() {
    let input = "fn f() {
    if a {
        b();
    } // trailing note stays on the brace line
    // explains the next call
    c();
}
";
    let expected = "fn f() {
    if a {
        b();
    } // trailing note stays on the brace line

    // explains the next call
    c();
}
";
    assert_eq!(fix(input), expected);
}

#[test]
fn blank_line_goes_above_nested_item_and_its_doc_comment() {
    let input = "fn f() {
    if a {
        b();
    }
    /// helper
    fn g() {}
}
";
    let expected = "fn f() {
    if a {
        b();
    }

    /// helper
    fn g() {}
}
";
    assert_eq!(fix(input), expected);
}

#[test]
fn already_spaced_code_and_single_line_blocks_are_left_alone() {
    let input = "fn f() {
    let Some(a) = x else { return };
    let Some(b) = y else { return };
    if a { b() } else { c() };
    d();
    if a {
        b();
    }

    e();
    match x {
        _ => {}
    }
}
";
    assert_eq!(fix(input), input);
}

#[test]
fn statements_inside_macro_invocations_are_left_alone() {
    let input = "fn f() {
    tokio::select! {
        _ = a => {
            if x {
                y();
            }
            z();
        }
    }
}

macro_rules! m {
    () => {
        if x {
            y();
        }
        z();
    };
}
";
    assert_eq!(fix(input), input);
}

#[test]
fn crlf_files_keep_crlf_line_endings() {
    let input = "fn f() {\r\n    if a {\r\n        b();\r\n    }\r\n    c();\r\n}\r\n";
    let expected = "fn f() {\r\n    if a {\r\n        b();\r\n    }\r\n\r\n    c();\r\n}\r\n";
    assert_eq!(fix(input), expected);
}

#[test]
fn source_with_syntax_errors_is_refused() {
    let err = check("fn f() {\n    if a {\n}\n", Rule::ALL, &ChangedLines::All)
        .expect_err("unbalanced braces");
    assert_eq!(err.rule, Rule::Blanklines);
}

fn fix_before(source: &str) -> String {
    let findings =
        check(source, &[Rule::BlanklinesBefore], &ChangedLines::All).expect("test input parses");

    apply_fixes(source, &findings)
}

#[test]
fn block_after_other_code_gets_blank_line_above_it_and_its_comment() {
    let input = "fn f() -> u8 {
    let x = a();
    // decide
    if x {
        b();
    }
    c();
    match x {
        _ => 1,
    }
}
";
    let expected = "fn f() -> u8 {
    let x = a();

    // decide
    if x {
        b();
    }
    c();

    match x {
        _ => 1,
    }
}
";
    assert_eq!(fix_before(input), expected);
}

#[test]
fn block_that_opens_its_enclosing_block_needs_no_blank_line_above() {
    let input = "fn f() {
    if a {
        b();
    }
}
";
    assert_eq!(fix_before(input), input);
}

#[test]
fn adjacent_blocks_get_one_shared_blank_line_from_both_rules() {
    let input = "fn f() {
    if a {
        b();
    }
    for i in x {
        c(i);
    }
}
";
    let expected = "fn f() {
    if a {
        b();
    }

    for i in x {
        c(i);
    }
}
";
    assert_eq!(fix_both(input), expected);
}

#[test]
fn tail_expression_after_multiline_code_gets_blank_line_above() {
    let input = "fn f() -> Result<Indexes> {
    let read_as_child = s
        .fks()?
        .iter()
        .any(|fk| fk.is_self_referencing());
    Ok(if read_as_child {
        Indexes::MayBeRead
    } else {
        Indexes::Unread
    })
}

fn g() -> u8 {
    let x = a()
        .b();
    x
}

fn h() -> u8 {
    let x = a();
    x
}
";
    let expected = "fn f() -> Result<Indexes> {
    let read_as_child = s
        .fks()?
        .iter()
        .any(|fk| fk.is_self_referencing());

    Ok(if read_as_child {
        Indexes::MayBeRead
    } else {
        Indexes::Unread
    })
}

fn g() -> u8 {
    let x = a()
        .b();

    x
}

fn h() -> u8 {
    let x = a();
    x
}
";
    assert_eq!(fix_before(input), expected);
}

#[test]
fn function_after_other_code_gets_blank_line_above_its_first_attribute() {
    let input = "impl Flags {
    #[inline]
    /// Whether rows are deleted.
    pub(crate) const fn deletes(self) -> bool {
        self.get(Self::DELETES)
    }
    #[inline]
    const fn set_deletes(&mut self, v: bool) {
        self.set(Self::DELETES, v)
    }
    /// Unset.
    fn clear(&mut self) {}
}
const X: u8 = 1;
fn top() {}
";
    let expected = "impl Flags {
    #[inline]
    /// Whether rows are deleted.
    pub(crate) const fn deletes(self) -> bool {
        self.get(Self::DELETES)
    }

    #[inline]
    const fn set_deletes(&mut self, v: bool) {
        self.set(Self::DELETES, v)
    }

    /// Unset.
    fn clear(&mut self) {}
}
const X: u8 = 1;

fn top() {}
";
    assert_eq!(fix_before(input), expected);
}

#[test]
fn body_less_signatures_stay_together_but_definitions_after_them_are_spaced() {
    let input = "trait T {
    fn a(&self);
    fn b(&self);
    fn c(&self) {}
}
extern \"C\" {
    fn x();
    fn y();
}
";
    let expected = "trait T {
    fn a(&self);
    fn b(&self);

    fn c(&self) {}
}
extern \"C\" {
    fn x();
    fn y();
}
";
    assert_eq!(fix_before(input), expected);
}

/// Statements a generated function body is built from. Each is a complete,
/// rustfmt-shaped statement at four spaces of indent.
const STATEMENTS: &[&str] = &[
    "    a();",
    "    let x = 1;",
    "    // note",
    "    if a {\n        b();\n    }",
    "    if a {\n        b();\n    } else {\n        c();\n    }",
    "    match x {\n        _ => {}\n    }",
    "    for i in 0..3 {\n        d(i);\n    }",
    "    while e() {\n        f();\n    }",
    "    loop {\n        break;\n    }",
    "    let Some(y) = z else {\n        return;\n    };",
    "    let Some(y) = z else { return };",
    "    unsafe {\n        g();\n    }",
    "    m! {\n        if a {\n            b();\n        }\n        c();\n    }",
    "    fn nested() {}",
    "    #[inline]\n    /// doc\n    fn nested_with_attrs() {\n        a();\n    }",
];

/// Tail expressions a generated function body may end with.
const TAILS: &[&str] = &[
    "    x",
    "    Ok(if a {\n        1\n    } else {\n        2\n    })",
];

fn function_body() -> impl Strategy<Value = String> {
    let parts = prop::collection::vec((0..STATEMENTS.len(), any::<bool>()), 0..12);
    let tail = prop::option::of((0..TAILS.len(), any::<bool>()));

    (parts, tail).prop_map(|(parts, tail)| {
        let mut body = String::from("fn f() {\n");
        let tail = tail.map(|(index, blank_before)| (TAILS[index], blank_before));

        for (line, blank_before) in parts
            .into_iter()
            .map(|(index, blank_before)| (STATEMENTS[index], blank_before))
            .chain(tail)
        {
            if blank_before {
                body.push('\n');
            }

            body.push_str(line);
            body.push('\n');
        }

        body.push_str("}\n");
        body
    })
}

fn without_blank_lines(source: &str) -> String {
    source
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Fixes `source` with both blank-line rules.
fn fix_both(source: &str) -> String {
    let rules = [Rule::Blanklines, Rule::BlanklinesBefore];
    let findings = check(source, &rules, &ChangedLines::All).expect("test input parses");
    apply_fixes(source, &findings)
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 512, rng_seed: proptest::test_runner::RngSeed::Fixed(0x626c_616e_6b6c), ..ProptestConfig::default() })]

    #[test]
    fn fixing_twice_changes_nothing_more(source in function_body()) {
        let once = fix_both(&source);
        prop_assert_eq!(fix_both(&once), once);
    }

    #[test]
    fn fixing_only_adds_blank_lines(source in function_body()) {
        let fixed = fix_both(&source);
        prop_assert_eq!(without_blank_lines(&fixed), without_blank_lines(&source));
        prop_assert!(fixed.lines().count() >= source.lines().count());
    }

    #[test]
    fn one_fix_leaves_nothing_to_report(source in function_body()) {
        let fixed = fix_both(&source);
        let rules = [Rule::Blanklines, Rule::BlanklinesBefore];
        let left = check(&fixed, &rules, &ChangedLines::All).expect("fixed output parses");
        prop_assert!(left.is_empty(), "{left:?}");
    }
}

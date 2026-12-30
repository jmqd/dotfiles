use houserules::{Language, Rule, apply_fixes, check, diff::ChangedLines};
use proptest::prelude::*;

fn findings(source: &str) -> Vec<houserules::Finding> {
    check(
        Language::Rust,
        source,
        &[Rule::Blanklines],
        &ChangedLines::All,
    )
    .expect("test input parses")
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
    let err = check(
        Language::Rust,
        "fn f() {\n    if a {\n}\n",
        Rule::ALL,
        &ChangedLines::All,
    )
    .expect_err("unbalanced braces");
    assert_eq!(err.rule, Rule::Blanklines);
}

fn fix_before(source: &str) -> String {
    let findings = check(
        Language::Rust,
        source,
        &[Rule::BlanklinesBefore],
        &ChangedLines::All,
    )
    .expect("test input parses");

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
    assert_eq!(fix_all(input), expected);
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

fn fix_doc(source: &str) -> String {
    let findings = check(
        Language::Rust,
        source,
        &[Rule::BlanklinesDoc],
        &ChangedLines::All,
    )
    .expect("test input parses");

    apply_fixes(source, &findings)
}

#[test]
fn documented_fields_and_variants_are_separated_from_the_next_one() {
    let input = "struct S {
    a: u8,
    /// Covers only b.
    #[serde(default)]
    b: u8, // trailing note
    c: u8,
    d: u8,
    /** Covers only e. */
    e: u8,
    // heads f and g
    f: u8,
    g: u8,
    /// Last.
    h: u8,
}

struct T(
    /// First.
    u8,
    u8,
);

union U {
    /// First.
    a: u8,
    b: u8,
}

enum E {
    /// First.
    A,
    /// Second.
    B {
        /// Inner.
        x: u8,
        y: u8,
    },
    C,
    D,
}
";
    let expected = "struct S {
    a: u8,
    /// Covers only b.
    #[serde(default)]
    b: u8, // trailing note

    c: u8,
    d: u8,
    /** Covers only e. */
    e: u8,

    // heads f and g
    f: u8,
    g: u8,
    /// Last.
    h: u8,
}

struct T(
    /// First.
    u8,

    u8,
);

union U {
    /// First.
    a: u8,

    b: u8,
}

enum E {
    /// First.
    A,

    /// Second.
    B {
        /// Inner.
        x: u8,

        y: u8,
    },

    C,
    D,
}
";
    assert_eq!(fix_doc(input), expected);
}

#[test]
fn documented_items_are_separated_from_the_next_one() {
    let input = "//! Module docs.
use a::b;
/// Limit.
const X: u8 = 1;
const Y: u8 = 2;
const Z: u8 = 3;
trait T {
    /// Kind.
    type A;
    /// Size.
    const N: usize;
    /// Reads.
    fn read(&self);
    fn write(&self);
    fn flush(&self);
}
extern \"C\" {
    /// Opens.
    fn open();
    fn close();
}
fn f() {
    /// Local.
    const L: u8 = 1;
    g(L);
}
";
    let expected = "//! Module docs.
use a::b;
/// Limit.
const X: u8 = 1;

const Y: u8 = 2;
const Z: u8 = 3;
trait T {
    /// Kind.
    type A;

    /// Size.
    const N: usize;

    /// Reads.
    fn read(&self);

    fn write(&self);
    fn flush(&self);
}
extern \"C\" {
    /// Opens.
    fn open();

    fn close();
}
fn f() {
    /// Local.
    const L: u8 = 1;

    g(L);
}
";
    assert_eq!(fix_doc(input), expected);
}

#[test]
fn documented_members_sharing_a_line_are_left_alone() {
    let input = "struct S { /** A. */ a: u8, /** B. */ b: u8 }\n";
    assert_eq!(fix_doc(input), input);
}

#[test]
fn documenting_an_existing_field_counts_as_changing_its_spacing() {
    let source = "struct S {\n    /// New.\n    a: u8,\n    b: u8,\n}\n";
    let comment = 2..=2;
    let only_comment_changed = ChangedLines::Ranges(vec![comment]);
    let findings = check(
        Language::Rust,
        source,
        &[Rule::BlanklinesDoc],
        &only_comment_changed,
    )
    .expect("test input parses");
    assert_eq!(
        apply_fixes(source, &findings),
        "struct S {\n    /// New.\n    a: u8,\n\n    b: u8,\n}\n"
    );
}

fn fix_with(rule: Rule, source: &str) -> String {
    let findings =
        check(Language::Rust, source, &[rule], &ChangedLines::All).expect("test input parses");

    apply_fixes(source, &findings)
}

#[test]
fn multiline_let_is_separated_from_a_let_that_uses_it() {
    let input = r#"fn f() {
    let rows = load()
        .rows();
    // Rows are sorted.
    let first = rows[0];
    let (low, high) = split(
        first,
    );
    let text = format!("{low}");
    let Bounds { top, .. } = bounds(
        text,
    );
    let label = format!("{}", top);
    let label = trim(
        label,
    );
    let point = Point { label };
}
"#;
    let expected = r#"fn f() {
    let rows = load()
        .rows();

    // Rows are sorted.
    let first = rows[0];
    let (low, high) = split(
        first,
    );

    let text = format!("{low}");
    let Bounds { top, .. } = bounds(
        text,
    );

    let label = format!("{}", top);
    let label = trim(
        label,
    );

    let point = Point { label };
}
"#;
    assert_eq!(fix_with(Rule::BlanklinesLet, input), expected);
}

#[test]
fn lets_that_do_not_use_a_multiline_let_above_them_stay_together() {
    let input = r#"fn f() {
    let dx = Inches {
        magnitude: a,
    };
    let dy = Inches {
        magnitude: b,
    };
    let x = 1;
    let y = x;
    let id = make(
        y,
    );
    let other = row.id;
    let id = make(
        y,
    );
    let other = Row { id: 1 }.id();
    let id = make(
        y,
    );
    let other = format!("{} id {idle}", row.id);
    let sim = Simulation::new(
        y,
    );
    sim.run();
}
"#;
    assert_eq!(fix_with(Rule::BlanklinesLet, input), input);
}

#[test]
fn multiline_items_are_separated_from_their_neighbours() {
    let input = "const A: u8 = 1;
#[derive(Debug)]
struct Attributed;
struct S {
    a: u8,
} // trailing note
// Explains the impl.
impl S {
    const B: u8 = 1;
}
macro_rules! m {
    () => {};
}
const C: u8 = 1;
mod inline {
    enum E {
        A,
    }
    type T = E;
}
fn f() {
    struct Local {
        a: u8,
    }
    let x = Local { a: 1 };
}
";
    let expected = "const A: u8 = 1;

#[derive(Debug)]
struct Attributed;

struct S {
    a: u8,
} // trailing note

// Explains the impl.
impl S {
    const B: u8 = 1;
}

macro_rules! m {
    () => {};
}

const C: u8 = 1;

mod inline {
    enum E {
        A,
    }

    type T = E;
}

fn f() {
    struct Local {
        a: u8,
    }

    let x = Local { a: 1 };
}
";
    assert_eq!(fix_with(Rule::BlanklinesItems, input), expected);
}

#[test]
fn runs_of_mod_and_use_declarations_are_separated_from_other_code() {
    let input = "//! Module docs.
extern crate self as simul;
mod a;
mod b;
use std::{
    fmt,
    io,
};
pub use other::X;
const A: u8 = 1;
const B: u8 = 2;
#[cfg(test)]
mod tests;
fn f() {
    use std::fmt::Write;
    g();
}
";
    let expected = "//! Module docs.
extern crate self as simul;
mod a;
mod b;

use std::{
    fmt,
    io,
};
pub use other::X;

const A: u8 = 1;
const B: u8 = 2;

#[cfg(test)]
mod tests;

fn f() {
    use std::fmt::Write;

    g();
}
";
    assert_eq!(fix_with(Rule::BlanklinesItems, input), expected);
}

#[test]
fn use_of_a_module_declared_above_stays_with_its_declaration() {
    let input = "mod a;
pub use a::*;
mod b;
use self::b::{C, D};
mod c;
";
    assert_eq!(fix_with(Rule::BlanklinesItems, input), input);
}

#[test]
fn adjacent_uses_stay_together_whether_or_not_they_name_a_declared_module() {
    let input = "mod assets;

use crate::assets::pixel;
use assets::ball_size;
use core::fmt;
";
    assert_eq!(fix_with(Rule::BlanklinesItems, input), input);
}

#[test]
fn one_line_items_under_a_comment_stay_together() {
    let input = "// Heads both markers.
struct A;
struct B;
type C = A;
";
    assert_eq!(fix_with(Rule::BlanklinesItems, input), input);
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
    "    /// doc\n    const X: u8 = 1;",
    "    #[inline]\n    /// doc\n    fn nested_with_attrs() {\n        a();\n    }",
    "    let x = g(\n        x,\n    );",
    "    let z = x;",
    "    use a::b;",
    "    mod m;",
    "    /// doc\n    struct S {\n        a: u8,\n    }",
    "    // note\n    impl S {\n        fn g() {}\n    }",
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

const BLANK_LINE_RULES: &[Rule] = &[
    Rule::Blanklines,
    Rule::BlanklinesBefore,
    Rule::BlanklinesDoc,
    Rule::BlanklinesItems,
    Rule::BlanklinesLet,
];

/// Fixes `source` with every blank-line rule.
fn fix_all(source: &str) -> String {
    let findings = check(Language::Rust, source, BLANK_LINE_RULES, &ChangedLines::All)
        .expect("test input parses");

    apply_fixes(source, &findings)
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 512, rng_seed: proptest::test_runner::RngSeed::Fixed(0x626c_616e_6b6c), ..ProptestConfig::default() })]

    #[test]
    fn fixing_twice_changes_nothing_more(source in function_body()) {
        let once = fix_all(&source);
        prop_assert_eq!(fix_all(&once), once);
    }

    #[test]
    fn fixing_only_adds_blank_lines(source in function_body()) {
        let fixed = fix_all(&source);
        prop_assert_eq!(without_blank_lines(&fixed), without_blank_lines(&source));
        prop_assert!(fixed.lines().count() >= source.lines().count());
    }

    #[test]
    fn one_fix_leaves_nothing_to_report(source in function_body()) {
        let fixed = fix_all(&source);
        let left = check(Language::Rust, &fixed, BLANK_LINE_RULES, &ChangedLines::All).expect("fixed output parses");
        prop_assert!(left.is_empty(), "{left:?}");
    }
}

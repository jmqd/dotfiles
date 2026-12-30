//! `error-message`: error messages start lowercase and do not end with a
//! period, as the Rust API Guidelines ask, because callers embed them in
//! longer messages such as `cannot start: failed to read config: …`.
//!
//! It checks the string literals in
//!
//! - `anyhow!`, `bail!`, `ensure!`, `eyre!`, and `format_err!`;
//! - `context`, `with_context`, `wrap_err`, and `wrap_err_with` calls,
//!   directly or through `format!`;
//! - `#[error("…")]` attributes;
//! - `write!` and `write_str` in a `Display` impl of a type whose name ends in
//!   `Error`.
//!
//! Panic messages, such as those of `expect`, are not error messages.
//!
//! A final period is removed. A message with several sentences keeps it, and
//! so does a `write!` followed by `?`, since more text may come after it.
//!
//! A capital is only reported, because the text may be asserted on or parsed
//! elsewhere. It is reported only when the first word is in [`OPENERS`]: a
//! rule cannot tell other capitalized words from names such as `Git`.

use std::borrow::Cow;

use ra_ap_syntax::{
    AstNode, SyntaxKind, SyntaxNode, SyntaxToken,
    ast::{self, Expr, HasArgList, Meta},
};

use super::{Edit, Finding, Rule, RuleError, Source};

/// Ordinary words that open error messages.
const OPENERS: &[&str] = &[
    "A",
    "Aborted",
    "All",
    "An",
    "Another",
    "At",
    "Attempted",
    "Bad",
    "Can",
    "Cannot",
    "Could",
    "Couldn't",
    "Did",
    "Duplicate",
    "Each",
    "Either",
    "Empty",
    "Error",
    "Every",
    "Expected",
    "Failed",
    "Failure",
    "Found",
    "Illegal",
    "Incompatible",
    "Incorrect",
    "Insufficient",
    "Internal",
    "Invalid",
    "Malformed",
    "Mismatched",
    "Missing",
    "Multiple",
    "Must",
    "No",
    "Not",
    "Nothing",
    "One",
    "Only",
    "Refusing",
    "Several",
    "The",
    "There",
    "This",
    "Too",
    "Tried",
    "Unable",
    "Unexpected",
    "Unhandled",
    "Unknown",
    "Unrecognized",
    "Unresolved",
    "Unsupported",
    "Wrong",
];

/// Endings whose period belongs to the word.
const ABBREVIATIONS: &[&str] = &["..", "e.g.", "etc.", "i.e.", "a.m.", "p.m."];

/// A string literal that is an error message or part of one.
struct Message {
    literal: SyntaxToken,

    /// Whether the message may go on after the literal.
    continues: bool,
}

impl Message {
    fn whole(literal: SyntaxToken) -> Self {
        Message {
            literal,
            continues: false,
        }
    }
}

pub(super) fn check(source: &Source<'_>) -> Result<Vec<Finding>, RuleError> {
    let root = source.rust(Rule::ErrorMessage)?;
    let mut findings = Vec::new();

    for node in root.descendants() {
        let message = if let Some(call) = ast::MacroCall::cast(node.clone()) {
            message_of_macro(&call)
        } else if let Some(call) = ast::MethodCallExpr::cast(node.clone()) {
            message_of_method(&call)
        } else if let Some(attribute) = ast::Attr::cast(node) {
            message_of_attribute(&attribute)
        } else {
            None
        };

        if let Some(message) = message {
            findings.extend(check_capital(source, &message));
            findings.extend(check_period(source, &message));
        }
    }

    Ok(findings)
}

fn message_of_macro(call: &ast::MacroCall) -> Option<Message> {
    let arguments = call.token_tree()?;
    let name = call.path()?.segment()?.name_ref()?;

    match name.text() {
        "anyhow" | "bail" | "eyre" | "format_err" => first_string(&arguments).map(Message::whole),
        "ensure" => string_after_comma(&arguments).map(Message::whole),
        "write" if displays_error(call.syntax()) => Some(Message {
            literal: string_after_comma(&arguments)?,
            // The macro call sits in a macro expression, which `?` wraps.
            continues: call.syntax().parent().is_some_and(|expr| is_tried(&expr)),
        }),
        _ => None,
    }
}

fn message_of_method(call: &ast::MethodCallExpr) -> Option<Message> {
    let argument = call.arg_list()?.args().next()?;

    match call.name_ref()?.text() {
        "context" | "with_context" | "wrap_err" | "wrap_err_with" => {
            string_of(argument).map(Message::whole)
        }
        "write_str" if displays_error(call.syntax()) => Some(Message {
            literal: string_of(argument)?,
            continues: is_tried(call.syntax()),
        }),
        _ => None,
    }
}

fn message_of_attribute(attribute: &ast::Attr) -> Option<Message> {
    let Meta::TokenTreeMeta(meta) = attribute.meta()? else {
        return None;
    };

    if meta.path()?.as_single_name_ref()?.text() != "error" {
        return None;
    }

    first_string(&meta.token_tree()?).map(Message::whole)
}

/// The literal in `"…"`, `format!("…")`, or a closure that returns either.
fn string_of(expr: Expr) -> Option<SyntaxToken> {
    match expr {
        Expr::Literal(literal) => {
            Some(literal.token()).filter(|token| token.kind() == SyntaxKind::STRING)
        }
        Expr::ClosureExpr(closure) => string_of(closure.body()?),
        Expr::MacroExpr(expr) => {
            let call = expr.macro_call()?;
            let is_format = call.path()?.as_single_name_ref()?.text() == "format";
            is_format.then(|| first_string(&call.token_tree()?))?
        }
        _ => None,
    }
}

/// The tokens directly inside `tree`, without its delimiters and trivia.
fn arguments_of(tree: &ast::TokenTree) -> impl Iterator<Item = SyntaxToken> {
    tree.syntax()
        .children_with_tokens()
        .skip(1)
        .filter_map(|element| element.into_token())
        .filter(|token| !token.kind().is_trivia())
}

/// The string literal that opens `tree`.
fn first_string(tree: &ast::TokenTree) -> Option<SyntaxToken> {
    arguments_of(tree)
        .next()
        .filter(|token| token.kind() == SyntaxKind::STRING)
}

/// The first string literal in `tree` that opens an argument after the first.
fn string_after_comma(tree: &ast::TokenTree) -> Option<SyntaxToken> {
    let mut after_comma = false;

    arguments_of(tree).find(|token| {
        let opens_argument = after_comma;
        after_comma = token.kind() == SyntaxKind::COMMA;
        opens_argument && token.kind() == SyntaxKind::STRING
    })
}

fn is_tried(expr: &SyntaxNode) -> bool {
    expr.parent()
        .is_some_and(|parent| parent.kind() == SyntaxKind::TRY_EXPR)
}

/// Whether `node` is inside `impl Display for …Error`.
fn displays_error(node: &SyntaxNode) -> bool {
    let name_of = |ty: Option<ast::Type>| match ty? {
        ast::Type::PathType(ty) => ty.path()?.segment()?.name_ref(),
        _ => None,
    };

    node.ancestors()
        .find_map(ast::Impl::cast)
        .is_some_and(|block| {
            name_of(block.trait_()).is_some_and(|name| name.text() == "Display")
                && name_of(block.self_ty()).is_some_and(|name| name.text().ends_with("Error"))
        })
}

/// The text between the quotes of a plain or raw string literal, and its
/// offset in the literal.
fn contents(literal: &SyntaxToken) -> Option<(usize, &str)> {
    let text = literal.text();
    let start = text.find('"')? + 1;

    Some((start, text.get(start..text.rfind('"')?)?))
}

fn check_capital(source: &Source<'_>, message: &Message) -> Option<Finding> {
    let (_, text) = contents(&message.literal)?;
    let word = text
        .split(|c: char| !c.is_alphabetic() && c != '\'')
        .next()?;

    if !OPENERS.contains(&word) {
        return None;
    }

    Some(finding(
        source,
        &message.literal,
        Cow::Owned(format!(
            "error message should start lowercase: `{}`",
            word.to_lowercase()
        )),
        vec![],
    ))
}

fn check_period(source: &Source<'_>, message: &Message) -> Option<Finding> {
    let (start, text) = contents(&message.literal)?;
    let sentence = text.strip_suffix('.')?;

    if message.continues
        || !sentence.contains(' ')
        || has_sentence_break(sentence)
        || ABBREVIATIONS.iter().any(|ending| text.ends_with(ending))
    {
        return None;
    }

    let period = usize::from(message.literal.text_range().start()) + start + sentence.len();

    Some(finding(
        source,
        &message.literal,
        Cow::Borrowed("error message ends with a period"),
        vec![Edit {
            range: period..period + 1,
            replacement: Cow::Borrowed(""),
        }],
    ))
}

/// Whether `text`, as written in the source, holds more than one sentence or
/// line. A backslash starts a `\n` or continues the literal on the next line.
fn has_sentence_break(text: &str) -> bool {
    text.contains("\\n")
        || text.as_bytes().windows(2).any(|pair| {
            matches!(pair[0], b'.' | b'!' | b'?')
                && (pair[1].is_ascii_whitespace() || pair[1] == b'\\')
        })
}

fn finding(
    source: &Source<'_>,
    literal: &SyntaxToken,
    message: Cow<'static, str>,
    edits: Vec<Edit>,
) -> Finding {
    let range = literal.text_range();
    let line = source.line_of(range.start().into());

    Finding {
        rule: Rule::ErrorMessage,
        line,
        lines: line..=source.line_of(range.end().into()),
        message,
        edits,
    }
}

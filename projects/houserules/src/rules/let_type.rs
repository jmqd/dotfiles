//! `let-type`: the type of a `let` goes on the `let`, not in a turbofish at
//! the end of its initializer.
//!
//! `let names = rows.map(name).collect::<Vec<_>>();` becomes
//! `let names: Vec<_> = rows.map(name).collect();`, so the reader knows the
//! type before reading the chain.
//!
//! This covers only methods whose one type parameter is their return type, and
//! only when the call is the whole initializer. `parse::<T>()`, for example,
//! returns a `Result`. The rule goes by method name, so an unrelated `collect`
//! that returns something else would stop compiling. A `let … else` is left
//! alone, because its pattern names only part of the type.

use std::borrow::Cow;

use ra_ap_syntax::{
    AstNode, SyntaxKind,
    ast::{self, Expr, GenericArg, HasGenericArgs},
};

use super::{Edit, Finding, Rule, RuleError, Source};

/// `Iterator` methods declared as `fn name<T>(self) -> T`.
const METHODS: &[&str] = &["collect", "product", "sum"];

pub(super) fn check(source: &Source<'_>) -> Result<Vec<Finding>, RuleError> {
    let root = source.rust(Rule::LetType)?;

    Ok(root
        .descendants()
        .filter_map(ast::LetStmt::cast)
        .filter_map(|statement| check_let(source, &statement))
        .collect())
}

fn check_let(source: &Source<'_>, statement: &ast::LetStmt) -> Option<Finding> {
    if statement.ty().is_some() || statement.let_else().is_some() {
        return None;
    }

    let Expr::MethodCallExpr(call) = statement.initializer()? else {
        return None;
    };

    if !METHODS.contains(&call.name_ref()?.text()) {
        return None;
    }

    let turbofish = call.generic_arg_list()?;
    let mut arguments = turbofish.generic_args();

    let (Some(GenericArg::TypeArg(argument)), None) = (arguments.next(), arguments.next()) else {
        return None;
    };

    let ty = argument.ty()?;

    if matches!(ty, ast::Type::InferType(_)) {
        return None;
    }

    // Moving only the type would drop a comment beside it.
    let has_comment = turbofish
        .syntax()
        .descendants_with_tokens()
        .any(|element| element.kind() == SyntaxKind::COMMENT);

    if has_comment {
        return None;
    }

    let range = statement.syntax().text_range();
    let pattern_end = usize::from(statement.pat()?.syntax().text_range().end());
    let line = source.line_of(range.start().into());

    Some(Finding {
        rule: Rule::LetType,
        line,
        lines: line..=source.line_of(range.end().into()),
        message: Cow::Borrowed("type belongs on the `let`, not in a turbofish"),
        edits: vec![
            Edit {
                range: pattern_end..pattern_end,
                replacement: Cow::Owned(format!(": {}", ty.syntax().text())),
            },
            Edit {
                range: turbofish.syntax().text_range().into(),
                replacement: Cow::Borrowed(""),
            },
        ],
    })
}

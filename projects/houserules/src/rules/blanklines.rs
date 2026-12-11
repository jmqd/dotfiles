//! `blanklines` and `blanklines-before`: a multi-line block statement must
//! be separated by a blank line from the code after it and before it.
//!
//! A statement qualifies when it spans several lines and ends in a block:
//! `if`, `match`, `for`, `while`, `loop`, `unsafe { }`, or `let … else { }`.
//! The neighbour may be a statement or the block's tail expression. A block
//! that opens its enclosing block needs no blank line before it. Statements
//! inside macro invocations are token trees, not syntax, so they are never
//! touched.
//!
//! `blanklines-before` also separates a block's tail expression, the value
//! it returns, from the statement before it when either spans several lines,
//! and puts a blank line above every function definition that follows other
//! code, above its first attribute or doc comment.

use std::borrow::Cow;

use ra_ap_syntax::{
    AstNode, SyntaxKind, SyntaxNode, SyntaxToken,
    ast::{self, Expr, Stmt},
};

use super::{Edit, Finding, Rule, RuleError, Source};

#[derive(Debug, Clone, Copy)]
pub(super) enum Side {
    /// Blank line between the block and the code after it.
    After,
    /// Blank line between the code before the block and the block.
    Before,
}

pub(super) fn check(source: &Source<'_>, side: Side) -> Result<Vec<Finding>, RuleError> {
    let rule = match side {
        Side::After => Rule::Blanklines,
        Side::Before => Rule::BlanklinesBefore,
    };
    let root = source.rust(rule)?;

    let mut findings = Vec::new();

    for list in root.descendants().filter_map(ast::StmtList::cast) {
        let tail = list.tail_expr().map(|expr| expr.syntax().clone());
        let mut siblings = list
            .statements()
            .map(|stmt| stmt.syntax().clone())
            .chain(tail.clone())
            .peekable();

        while let Some(current) = siblings.next() {
            let Some(next) = siblings.peek() else { break };
            let message = match side {
                Side::After if is_multiline_block(&current) => "missing blank line after block",
                Side::After => continue,
                Side::Before if is_multiline_block(next) => "missing blank line before block",
                Side::Before
                    if tail.as_ref() == Some(next)
                        && (is_multiline(&current) || is_multiline(next)) =>
                {
                    "missing blank line before tail expression"
                }
                Side::Before => continue,
            };

            if let Some(finding) = missing_blank_line(source, side, message, &current, next) {
                findings.push(finding);
            }
        }
    }

    if let Side::Before = side {
        // Only definitions: runs of body-less signatures in traits and
        // `extern` blocks read as one list.
        for function in root
            .descendants()
            .filter_map(ast::Fn::cast)
            .filter(|function| function.body().is_some())
        {
            let function = function.syntax();

            // No previous node: the function opens its file or item list.
            let Some(previous) = function.prev_sibling() else {
                continue;
            };

            if let Some(finding) = missing_blank_line(
                source,
                side,
                "missing blank line before function",
                &previous,
                function,
            ) {
                findings.push(finding);
            }
        }
    }

    Ok(findings)
}

fn is_multiline(node: &SyntaxNode) -> bool {
    node.text().contains_char('\n')
}

fn is_multiline_block(node: &SyntaxNode) -> bool {
    // One-line forms such as `let Some(x) = y else { return };` read as a
    // single statement; spacing out a run of them adds noise.
    if !is_multiline(node) {
        return false;
    }

    if let Some(stmt) = Stmt::cast(node.clone()) {
        return match stmt {
            Stmt::ExprStmt(stmt) => stmt.expr().is_some_and(|expr| is_block_construct(&expr)),
            Stmt::LetStmt(stmt) => stmt.let_else().is_some(),
            Stmt::Item(_) => false,
        };
    }

    // A tail expression is an `Expr`, not a `Stmt`.
    Expr::cast(node.clone()).is_some_and(|expr| is_block_construct(&expr))
}

fn is_block_construct(expr: &Expr) -> bool {
    match expr {
        Expr::IfExpr(_)
        | Expr::MatchExpr(_)
        | Expr::ForExpr(_)
        | Expr::WhileExpr(_)
        | Expr::LoopExpr(_) => true,
        Expr::BlockExpr(block) => block.unsafe_token().is_some(),
        _ => false,
    }
}

/// Checks the first line break after `current`. Comments on the same line as
/// `current` stay with it; a comment on its own line belongs to `next`, so
/// the blank line goes above that comment. Both sides use this gap, so the
/// two rules agree on where a shared blank line goes.
fn missing_blank_line(
    source: &Source<'_>,
    side: Side,
    message: &'static str,
    current: &SyntaxNode,
    next: &SyntaxNode,
) -> Option<Finding> {
    let code_start = first_code_token(next)?.text_range().start();
    let mut token = current.last_token()?.next_token();

    while let Some(tok) = token {
        if tok.text_range().start() >= code_start {
            return None;
        }

        if tok.kind() == SyntaxKind::WHITESPACE
            && let Some(newline) = tok.text().find('\n')
        {
            if tok.text()[newline + 1..].contains('\n') {
                return None;
            }

            let token_start = usize::from(tok.text_range().start());
            let (insert_at, line_ending) = match tok.text()[..newline].strip_suffix('\r') {
                Some(_) => (token_start + newline - 1, "\r\n"),
                None => (token_start + newline, "\n"),
            };
            let current_end = source.line_of(current.text_range().end().into());
            let next_start = source.line_of(code_start.into());
            let (rule, line) = match side {
                Side::After => (Rule::Blanklines, current_end),
                Side::Before => (Rule::BlanklinesBefore, next_start),
            };
            return Some(Finding {
                rule,
                line,
                lines: current_end..=next_start,
                message: Cow::Borrowed(message),
                edit: Some(Edit {
                    range: insert_at..insert_at,
                    replacement: Cow::Borrowed(line_ending),
                }),
            });
        }

        token = tok.next_token();
    }

    None
}

fn first_code_token(node: &SyntaxNode) -> Option<SyntaxToken> {
    node.descendants_with_tokens()
        .filter_map(|element| element.into_token())
        .find(|token| !token.kind().is_trivia())
}

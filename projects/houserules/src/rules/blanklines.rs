//! `blanklines`: a multi-line block statement must be followed by a blank
//! line before the next line of code.
//!
//! A statement qualifies when it spans several lines and ends in a block:
//! `if`, `match`, `for`, `while`, `loop`, `unsafe { }`, or `let … else { }`.
//! The next sibling may be a statement or the block's tail expression.
//! Statements inside macro invocations are token trees, not syntax, so they
//! are never touched.

use std::borrow::Cow;

use ra_ap_syntax::{
    AstNode, Edition, SourceFile, SyntaxKind, SyntaxNode, SyntaxToken,
    ast::{self, Expr, Stmt},
};

use super::{Edit, Finding, LineStarts, Rule, RuleError};

const MESSAGE: &str = "missing blank line after block";

pub(super) fn check(source: &str) -> Result<Vec<Finding>, RuleError> {
    let parse = SourceFile::parse(source, Edition::Edition2024);
    let lines = LineStarts::new(source);
    if let Some(error) = parse.errors().first() {
        return Err(RuleError {
            rule: Rule::Blanklines,
            message: format!(
                "syntax error at line {}: {error}",
                lines.line_of(error.range().start().into())
            ),
        });
    }

    let mut findings = Vec::new();
    for list in parse
        .tree()
        .syntax()
        .descendants()
        .filter_map(ast::StmtList::cast)
    {
        let mut siblings = list
            .statements()
            .map(|stmt| stmt.syntax().clone())
            .chain(list.tail_expr().map(|expr| expr.syntax().clone()))
            .peekable();
        while let Some(current) = siblings.next() {
            let Some(next) = siblings.peek() else { break };
            if !ends_in_multiline_block(&current) {
                continue;
            }

            if let Some(finding) = missing_blank_line(&lines, &current, next) {
                findings.push(finding);
            }
        }
    }

    Ok(findings)
}

fn ends_in_multiline_block(node: &SyntaxNode) -> bool {
    // One-line forms such as `let Some(x) = y else { return };` read as a
    // single statement; spacing out a run of them adds noise.
    if !node.text().contains_char('\n') {
        return false;
    }

    match Stmt::cast(node.clone()) {
        Some(Stmt::ExprStmt(stmt)) => stmt.expr().is_some_and(|expr| is_block_construct(&expr)),
        Some(Stmt::LetStmt(stmt)) => stmt.let_else().is_some(),
        Some(Stmt::Item(_)) | None => false,
    }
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
/// the closing brace stay with it; a comment on its own line belongs to
/// `next`, so the blank line goes above that comment.
fn missing_blank_line(
    lines: &LineStarts,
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
            let block_end_line = lines.line_of(current.text_range().end().into());
            return Some(Finding {
                rule: Rule::Blanklines,
                line: block_end_line,
                lines: block_end_line..=lines.line_of(code_start.into()),
                message: Cow::Borrowed(MESSAGE),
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

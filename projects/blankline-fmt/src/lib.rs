//! Finds block statements that run straight into the next line of code and
//! inserts the missing blank line.
//!
//! A statement qualifies when it spans several lines and ends in a block:
//! `if`, `match`, `for`, `while`, `loop`, `unsafe { }`, or `let … else { }`.
//! The next sibling may be a statement or the block's tail expression.
//! Statements inside macro invocations are token trees, not syntax, so they
//! are never touched.

use std::fmt;

use ra_ap_syntax::{
    AstNode, Edition, SourceFile, SyntaxKind, SyntaxNode, SyntaxToken, TextSize,
    ast::{self, Expr, Stmt},
};

pub mod diff;

/// A missing blank line between a block statement and its next sibling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gap {
    insert_at: usize,
    line_ending: LineEnding,
    /// 1-based line holding the end of the block statement.
    pub block_end_line: u32,
    /// 1-based line where the next sibling's code starts.
    pub next_line: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LineEnding {
    Lf,
    CrLf,
}

impl LineEnding {
    fn as_str(self) -> &'static str {
        match self {
            LineEnding::Lf => "\n",
            LineEnding::CrLf => "\r\n",
        }
    }
}

/// The source does not parse as Rust, so rewriting it could corrupt it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxErrors {
    /// 1-based line of the first error.
    pub line: u32,
    pub message: String,
}

impl fmt::Display for SyntaxErrors {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "syntax error at line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for SyntaxErrors {}

/// Returns every missing blank line in `source`, in source order.
pub fn find_gaps(source: &str) -> Result<Vec<Gap>, SyntaxErrors> {
    let parse = SourceFile::parse(source, Edition::Edition2024);
    let lines = LineStarts::new(source);
    if let Some(error) = parse.errors().first() {
        return Err(SyntaxErrors {
            line: lines.line_of(error.range().start()),
            message: error.to_string(),
        });
    }

    let mut gaps = Vec::new();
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

            if let Some(gap) = missing_blank_line(source, &lines, &current, next) {
                gaps.push(gap);
            }
        }
    }

    gaps.sort_by_key(|gap| gap.insert_at);
    Ok(gaps)
}

/// Inserts one blank line for each gap. `gaps` must come from
/// [`find_gaps`] on the same `source`.
pub fn insert_blank_lines(source: &str, gaps: &[Gap]) -> String {
    let mut out = String::with_capacity(source.len() + gaps.len() * 2);
    let mut copied = 0;
    for gap in gaps {
        out.push_str(&source[copied..gap.insert_at]);
        out.push_str(gap.line_ending.as_str());
        copied = gap.insert_at;
    }

    out.push_str(&source[copied..]);
    out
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
    source: &str,
    lines: &LineStarts,
    current: &SyntaxNode,
    next: &SyntaxNode,
) -> Option<Gap> {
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
                Some(_) => (token_start + newline - 1, LineEnding::CrLf),
                None => (token_start + newline, LineEnding::Lf),
            };
            debug_assert!(source.is_char_boundary(insert_at));
            return Some(Gap {
                insert_at,
                line_ending,
                block_end_line: lines.line_of(current.text_range().end()),
                next_line: lines.line_of(code_start),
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

struct LineStarts(Vec<usize>);

impl LineStarts {
    fn new(source: &str) -> Self {
        let starts = std::iter::once(0)
            .chain(source.match_indices('\n').map(|(i, _)| i + 1))
            .collect();
        LineStarts(starts)
    }

    fn line_of(&self, offset: TextSize) -> u32 {
        let offset = usize::from(offset);
        let index = self.0.partition_point(|&start| start <= offset);
        u32::try_from(index).expect("a source file larger than u32::MAX lines cannot parse")
    }
}

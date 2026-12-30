//! `blanklines`, `blanklines-before`, `blanklines-doc`, `blanklines-items`,
//! and `blanklines-let`: blank lines separate code that does not belong
//! together.
//!
//! `blanklines` and `blanklines-before` separate a multi-line block statement
//! from the code after it and before it.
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
//!
//! `blanklines-doc` puts a blank line after every documented item, enum
//! variant, and field that something follows. A comment reads as covering all
//! the lines below it up to a blank line, but a doc comment documents only
//! one member. Items include trait, impl, and `extern` block members. Plain
//! `//` comments are exempt because they may head a group on purpose.
//!
//! `blanklines-items` puts a blank line on both sides of every multi-line
//! struct, enum, union, trait, impl, inline module, and macro definition, and
//! between runs of `mod` declarations, `use` declarations, and other code. A
//! `use` that starts from a module declared above it, as in
//! `mod a; pub use a::B;`, may join either run.
//!
//! `blanklines-let` puts a blank line after a multi-line `let` when the next
//! statement is a `let` that uses a name the first one binds: the second
//! starts a new step. Independent `let`s may be parallel, so they are left
//! alone.

use std::{borrow::Cow, collections::HashSet};

use ra_ap_syntax::{
    AstNode, SyntaxKind, SyntaxNode, SyntaxToken,
    ast::{self, Expr, HasModuleItem, HasName, Item, Stmt},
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

            if let Some(gap) = missing_blank_line(source, &current, next) {
                findings.push(side_finding(side, message, gap));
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

            if let Some(gap) = missing_blank_line(source, &previous, function) {
                findings.push(side_finding(
                    side,
                    "missing blank line before function",
                    gap,
                ));
            }
        }
    }

    Ok(findings)
}

pub(super) fn check_doc(source: &Source<'_>) -> Result<Vec<Finding>, RuleError> {
    let root = source.rust(Rule::BlanklinesDoc)?;
    let mut findings = Vec::new();

    for member in root.descendants().filter(is_member) {
        let Some(doc) = outer_doc_comment(&member) else {
            continue;
        };

        let Some(next) = member.next_sibling() else {
            continue;
        };

        if let Some(gap) = missing_blank_line(source, &member, &next) {
            // Start at the comment: adding one to an existing member is what
            // makes the blank line necessary, so `--base` must see it.
            let doc_start = source.line_of(doc.text_range().start().into());
            findings.push(Finding {
                rule: Rule::BlanklinesDoc,
                line: gap.current_end,
                lines: doc_start..=gap.next_start,
                message: Cow::Borrowed("missing blank line after documented member"),
                edits: vec![gap.edit],
            });
        }
    }

    Ok(findings)
}

pub(super) fn check_items(source: &Source<'_>) -> Result<Vec<Finding>, RuleError> {
    let root = source.rust(Rule::BlanklinesItems)?;
    let mut findings = Vec::new();

    for list in root.descendants() {
        let siblings: Vec<SyntaxNode> = if let Some(file) = ast::SourceFile::cast(list.clone()) {
            file.items().map(|item| item.syntax().clone()).collect()
        } else if let Some(items) = ast::ItemList::cast(list.clone()) {
            items.items().map(|item| item.syntax().clone()).collect()
        } else if let Some(block) = ast::StmtList::cast(list) {
            let tail = block.tail_expr().map(|expr| expr.syntax().clone());

            block
                .statements()
                .map(|stmt| stmt.syntax().clone())
                .chain(tail)
                .collect()
        } else {
            continue;
        };

        let mut declared = HashSet::new();
        let mut previous: Option<(SyntaxNode, Group)> = None;

        for current in siblings {
            let group = Group::of(&current, &mut declared);

            if let Some((previous, previous_group)) = &previous
                && let Some(message) = previous_group.separation(group)
                && let Some(gap) = missing_blank_line(source, previous, &current)
            {
                findings.push(gap.finding_after(Rule::BlanklinesItems, message));
            }

            previous = Some((current, group));
        }
    }

    Ok(findings)
}

/// What a statement or item counts as when `blanklines-items` compares it
/// with its neighbour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Group {
    /// `mod name;` or `extern crate name;`.
    Module,

    /// A `use` of a module declared above it.
    ModuleUse,

    /// Any other `use`.
    Use,

    /// A multi-line type, trait, impl, inline module, or macro definition.
    Definition,

    Other,
}

impl Group {
    /// Classifies `node`, adding the module it declares to `declared`.
    fn of(node: &SyntaxNode, declared: &mut HashSet<String>) -> Group {
        let Some(item) = Item::cast(node.clone()) else {
            return Group::Other;
        };

        match item {
            Item::ExternCrate(_) => Group::Module,
            Item::Module(module) if module.item_list().is_none() => {
                declared.extend(module.name().map(|name| name.text().to_string()));
                Group::Module
            }
            Item::Use(import) if imports_from(&import, declared) => Group::ModuleUse,
            Item::Use(_) => Group::Use,
            Item::Struct(_)
            | Item::Enum(_)
            | Item::Union(_)
            | Item::Trait(_)
            | Item::Impl(_)
            | Item::Module(_)
            | Item::MacroRules(_)
            | Item::MacroDef(_)
                if is_multiline_code(node) =>
            {
                Group::Definition
            }
            _ => Group::Other,
        }
    }

    /// Why a blank line belongs between `self` and `next`, if one does.
    fn separation(self, next: Group) -> Option<&'static str> {
        match (self, next) {
            (Group::Definition, _) | (_, Group::Definition) => {
                Some("missing blank line around multi-line item")
            }
            (Group::Module | Group::ModuleUse, Group::Module | Group::ModuleUse)
            | (Group::ModuleUse | Group::Use, Group::ModuleUse | Group::Use)
            | (Group::Other, Group::Other) => None,
            (Group::Module, _) => Some("missing blank line after `mod` declarations"),
            (Group::ModuleUse | Group::Use, _) => {
                Some("missing blank line after `use` declarations")
            }
            (Group::Other, Group::Module) => Some("missing blank line before `mod` declarations"),
            (Group::Other, Group::ModuleUse | Group::Use) => {
                Some("missing blank line before `use` declarations")
            }
        }
    }
}

/// Whether `import` starts from one of the `declared` modules, as `a::B` or
/// `self::a::B`.
fn imports_from(import: &ast::Use, declared: &HashSet<String>) -> bool {
    import
        .use_tree()
        .and_then(|tree| tree.path())
        .and_then(|path| {
            path.segments()
                .find(|segment| segment.self_token().is_none())
        })
        .and_then(|segment| segment.name_ref())
        .is_some_and(|name| declared.contains(name.text()))
}

pub(super) fn check_let(source: &Source<'_>) -> Result<Vec<Finding>, RuleError> {
    let root = source.rust(Rule::BlanklinesLet)?;
    let mut findings = Vec::new();

    for list in root.descendants().filter_map(ast::StmtList::cast) {
        let mut statements = list.statements().peekable();

        while let Some(current) = statements.next() {
            let (Stmt::LetStmt(current), Some(Stmt::LetStmt(next))) = (current, statements.peek())
            else {
                continue;
            };

            if is_multiline_code(current.syntax())
                && uses_binding_of(next, &current)
                && let Some(gap) = missing_blank_line(source, current.syntax(), next.syntax())
            {
                findings.push(gap.finding_after(
                    Rule::BlanklinesLet,
                    "missing blank line before `let` that uses this one",
                ));
            }
        }
    }

    Ok(findings)
}

/// Whether `next` mentions a name that `current` binds. This goes by name
/// alone, so a closure parameter in `next` that shadows the name counts too.
fn uses_binding_of(next: &ast::LetStmt, current: &ast::LetStmt) -> bool {
    let Some(pattern) = current.pat() else {
        return false;
    };

    let names: Vec<_> = pattern
        .syntax()
        .descendants()
        .filter_map(ast::IdentPat::cast)
        .filter_map(|binding| binding.name())
        .collect();

    next.syntax()
        .descendants_with_tokens()
        .filter_map(|element| element.into_token())
        .any(|token| {
            names
                .iter()
                .any(|name| mentions_variable(&token, name.text()))
        })
}

/// Whether `token` reads the variable `name`. Macro arguments are bare
/// tokens, so there an identifier counts unless it follows a `.`, and so does
/// a `{name}` capture in a format string.
fn mentions_variable(token: &SyntaxToken, name: &str) -> bool {
    let in_macro = token
        .parent()
        .is_some_and(|parent| parent.kind() == SyntaxKind::TOKEN_TREE);

    match token.kind() {
        SyntaxKind::IDENT if token.text() != name => false,
        SyntaxKind::IDENT if in_macro => token
            .prev_token()
            .is_none_or(|previous| previous.kind() != SyntaxKind::DOT),
        SyntaxKind::IDENT => token
            .parent_ancestors()
            .find_map(ast::PathExpr::cast)
            .and_then(|expr| expr.path())
            .and_then(|path| path.as_single_name_ref())
            .is_some_and(|reference| reference.syntax().text_range() == token.text_range()),
        SyntaxKind::STRING if in_macro => token.text().split('{').skip(1).any(|capture| {
            capture
                .strip_prefix(name)
                .is_some_and(|rest| rest.starts_with(['}', ':']))
        }),
        _ => false,
    }
}

fn is_member(node: &SyntaxNode) -> bool {
    let kind = node.kind();

    ast::Item::can_cast(kind)
        || ast::Variant::can_cast(kind)
        || ast::RecordField::can_cast(kind)
        || ast::TupleField::can_cast(kind)
}

fn outer_doc_comment(node: &SyntaxNode) -> Option<SyntaxNode> {
    node.children()
        .filter(|child| ast::DocComment::can_cast(child.kind()))
        .find(|doc| {
            doc.first_token()
                .is_some_and(|token| token.kind() == SyntaxKind::OUTER_DOC_COMMENT)
        })
}

fn is_multiline(node: &SyntaxNode) -> bool {
    node.text().contains_char('\n')
}

/// Like [`is_multiline`], but ignores comments above the code, which the
/// syntax tree makes part of an item.
fn is_multiline_code(node: &SyntaxNode) -> bool {
    let mut tokens = node
        .descendants_with_tokens()
        .filter_map(|element| element.into_token())
        .skip_while(|token| token.kind().is_trivia());

    tokens.any(|token| token.text().contains('\n'))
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

/// Two neighbours that need a blank line between them.
struct Gap {
    /// Line the first neighbour ends on.
    current_end: u32,

    /// Line the second neighbour's code starts on.
    next_start: u32,

    /// Inserts the blank line.
    edit: Edit,
}

impl Gap {
    /// Reports the gap on the line the first neighbour ends on.
    fn finding_after(self, rule: Rule, message: &'static str) -> Finding {
        Finding {
            rule,
            line: self.current_end,
            lines: self.current_end..=self.next_start,
            message: Cow::Borrowed(message),
            edits: vec![self.edit],
        }
    }
}

fn side_finding(side: Side, message: &'static str, gap: Gap) -> Finding {
    let (rule, line) = match side {
        Side::After => (Rule::Blanklines, gap.current_end),
        Side::Before => (Rule::BlanklinesBefore, gap.next_start),
    };

    Finding {
        rule,
        line,
        lines: gap.current_end..=gap.next_start,
        message: Cow::Borrowed(message),
        edits: vec![gap.edit],
    }
}

/// Checks the first line break after `current`. Comments on the same line as
/// `current` stay with it; a comment on its own line belongs to `next`, so
/// the blank line goes above that comment. Every rule here uses this gap, so
/// they agree on where a shared blank line goes.
fn missing_blank_line(source: &Source<'_>, current: &SyntaxNode, next: &SyntaxNode) -> Option<Gap> {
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
            return Some(Gap {
                current_end: source.line_of(current.text_range().end().into()),
                next_start: source.line_of(code_start.into()),
                edit: Edit {
                    range: insert_at..insert_at,
                    replacement: Cow::Borrowed(line_ending),
                },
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

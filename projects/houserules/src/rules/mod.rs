//! The set of rules houserules runs. Each rule lives in its own module; this
//! module names them, dispatches to them, and gives them a shared view of
//! the file so the source is parsed at most once.
//!
//! To add a rule: add a module, a [`Rule`] variant, and its arms in
//! [`Rule::name`], [`Rule::covers`], and [`Rule::check`].

use std::{borrow::Cow, cell::OnceCell, fmt, ops::Range, ops::RangeInclusive};

use ra_ap_syntax::{AstNode, Edition, SourceFile, SyntaxNode};

use crate::Language;

mod blanklines;
mod comment_period;
mod comment_wrap;
mod comments;
mod error_message;
mod let_type;
mod markdown_table;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Rule {
    Blanklines,
    BlanklinesBefore,
    BlanklinesDoc,
    BlanklinesItems,
    BlanklinesLet,
    CommentPeriod,
    CommentWrap,
    ErrorMessage,
    LetType,
    MarkdownTable,
}

impl Rule {
    /// Every rule, in the order houserules runs them.
    pub const ALL: &[Rule] = &[
        Rule::Blanklines,
        Rule::BlanklinesBefore,
        Rule::BlanklinesDoc,
        Rule::BlanklinesItems,
        Rule::BlanklinesLet,
        Rule::CommentPeriod,
        Rule::CommentWrap,
        Rule::ErrorMessage,
        Rule::LetType,
        Rule::MarkdownTable,
    ];

    /// The name used on the command line and in reports.
    pub fn name(self) -> &'static str {
        match self {
            Rule::Blanklines => "blanklines",
            Rule::BlanklinesBefore => "blanklines-before",
            Rule::BlanklinesDoc => "blanklines-doc",
            Rule::BlanklinesItems => "blanklines-items",
            Rule::BlanklinesLet => "blanklines-let",
            Rule::CommentPeriod => "comment-period",
            Rule::CommentWrap => "comment-wrap",
            Rule::ErrorMessage => "error-message",
            Rule::LetType => "let-type",
            Rule::MarkdownTable => "markdown-table",
        }
    }

    pub fn from_name(name: &str) -> Option<Rule> {
        Rule::ALL.iter().copied().find(|rule| rule.name() == name)
    }

    /// Whether this rule has anything to check in `language`.
    pub fn covers(self, language: Language) -> bool {
        match self {
            Rule::MarkdownTable => true,
            Rule::Blanklines
            | Rule::BlanklinesBefore
            | Rule::BlanklinesDoc
            | Rule::BlanklinesItems
            | Rule::BlanklinesLet
            | Rule::CommentPeriod
            | Rule::CommentWrap
            | Rule::ErrorMessage
            | Rule::LetType => language == Language::Rust,
        }
    }

    /// Runs this rule over one file.
    pub(crate) fn check(self, source: &Source<'_>) -> Result<Vec<Finding>, RuleError> {
        match self {
            Rule::Blanklines => blanklines::check(source, blanklines::Side::After),
            Rule::BlanklinesBefore => blanklines::check(source, blanklines::Side::Before),
            Rule::BlanklinesDoc => blanklines::check_doc(source),
            Rule::BlanklinesItems => blanklines::check_items(source),
            Rule::BlanklinesLet => blanklines::check_let(source),
            Rule::CommentPeriod => comment_period::check(source),
            Rule::CommentWrap => comment_wrap::check(source),
            Rule::ErrorMessage => error_message::check(source),
            Rule::LetType => let_type::check(source),
            Rule::MarkdownTable => markdown_table::check(source),
        }
    }
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// One rule violation in one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub rule: Rule,
    /// 1-based line to report.
    pub line: u32,
    /// 1-based lines the violation spans; `--base` keeps the finding when any
    /// of them changed.
    pub lines: RangeInclusive<u32>,
    pub message: Cow<'static, str>,
    /// The edits that together fix it, empty when the rule cannot.
    pub edits: Vec<Edit>,
}

/// Replaces the byte `range` of the source with `replacement`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    pub range: Range<usize>,
    pub replacement: Cow<'static, str>,
}

/// A rule could not run on a file, for example because it does not parse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleError {
    pub rule: Rule,
    pub message: String,
}

impl fmt::Display for RuleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.rule, self.message)
    }
}

impl std::error::Error for RuleError {}

/// One file as the rules see it.
pub(crate) struct Source<'a> {
    language: Language,
    text: &'a str,
    lines: LineStarts,
    /// The syntax tree, or the first syntax error, built on first use.
    syntax: OnceCell<Result<SyntaxNode, String>>,
}

impl<'a> Source<'a> {
    pub(crate) fn new(language: Language, text: &'a str) -> Self {
        Source {
            language,
            text,
            lines: LineStarts::new(text),
            syntax: OnceCell::new(),
        }
    }

    fn language(&self) -> Language {
        self.language
    }

    fn text(&self) -> &'a str {
        self.text
    }

    fn line_of(&self, offset: usize) -> u32 {
        self.lines.line_of(offset)
    }

    /// The Rust syntax tree. Rules refuse files that do not parse, since
    /// rewriting them could corrupt them.
    fn rust(&self, rule: Rule) -> Result<SyntaxNode, RuleError> {
        let parsed = self.syntax.get_or_init(|| {
            let parse = SourceFile::parse(self.text, Edition::Edition2024);

            match parse.errors().first() {
                Some(error) => Err(format!(
                    "syntax error at line {}: {error}",
                    self.line_of(error.range().start().into())
                )),
                None => Ok(parse.tree().syntax().clone()),
            }
        });
        parsed
            .clone()
            .map_err(|message| RuleError { rule, message })
    }

    /// The line ending the file uses, judged by its first line break.
    fn line_ending(&self) -> &'static str {
        match self.text.find('\n') {
            Some(i) if self.text[..i].ends_with('\r') => "\r\n",
            _ => "\n",
        }
    }
}

/// Byte offsets of line starts, for turning offsets into 1-based lines.
struct LineStarts(Vec<usize>);

impl LineStarts {
    fn new(source: &str) -> Self {
        let starts = std::iter::once(0)
            .chain(source.match_indices('\n').map(|(i, _)| i + 1))
            .collect();
        LineStarts(starts)
    }

    fn line_of(&self, offset: usize) -> u32 {
        let index = self.0.partition_point(|&start| start <= offset);
        u32::try_from(index).expect("a source file larger than u32::MAX lines cannot parse")
    }

    /// Byte offset where 1-based `line` starts.
    fn start_of(&self, line: u32) -> usize {
        self.0[line as usize - 1]
    }
}

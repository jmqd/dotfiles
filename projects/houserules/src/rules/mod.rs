//! The set of rules houserules runs. Each rule lives in its own module and
//! owns its parsing; this module only names them and dispatches to them.
//!
//! To add a rule: add a module, a [`Rule`] variant, and its arms in
//! [`Rule::name`] and [`Rule::check`].

use std::{borrow::Cow, fmt, ops::Range, ops::RangeInclusive};

mod blanklines;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Rule {
    Blanklines,
}

impl Rule {
    /// Every rule, in the order houserules runs them.
    pub const ALL: &[Rule] = &[Rule::Blanklines];

    /// The name used on the command line and in reports.
    pub fn name(self) -> &'static str {
        match self {
            Rule::Blanklines => "blanklines",
        }
    }

    pub fn from_name(name: &str) -> Option<Rule> {
        Rule::ALL.iter().copied().find(|rule| rule.name() == name)
    }

    /// Runs this rule over one file's source.
    pub fn check(self, source: &str) -> Result<Vec<Finding>, RuleError> {
        match self {
            Rule::Blanklines => blanklines::check(source),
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
    /// The fix, when the rule can make one.
    pub edit: Option<Edit>,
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
}

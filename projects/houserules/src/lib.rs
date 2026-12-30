//! houserules checks and fixes source code against personal conventions.
//!
//! It is a driver: [`rules`] holds the set of independent rules, and this
//! module runs the selected ones over a file, keeps the findings on changed
//! lines, and applies their fixes.
//!
//! Rules cover only personal style. General tools such as rustfmt and
//! clippy stay out: each repository pins its own versions. Run houserules
//! first, then the repository's tools, so they have the final word.

pub mod diff;
pub mod rules;

use std::path::Path;

use diff::ChangedLines;
pub use rules::{Edit, Finding, Rule, RuleError};

/// A kind of file that rules can check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    Markdown,
    Rust,
}

impl Language {
    /// The file extensions of each language.
    pub const EXTENSIONS: &[(&str, Language)] = &[
        ("markdown", Language::Markdown),
        ("md", Language::Markdown),
        ("rs", Language::Rust),
    ];

    /// The language of the file at `path`, judged by its extension.
    pub fn of(path: &Path) -> Option<Language> {
        let extension = path.extension()?;

        Language::EXTENSIONS
            .iter()
            .find(|(known, _)| extension == *known)
            .map(|&(_, language)| language)
    }
}

/// Runs the `rules` that cover `language` over `source` and returns the
/// findings on `changed` lines, ordered by line, then by rule order.
pub fn check(
    language: Language,
    source: &str,
    rules: &[Rule],
    changed: &ChangedLines,
) -> Result<Vec<Finding>, RuleError> {
    let source = rules::Source::new(language, source);
    let mut findings = Vec::new();

    for rule in rules.iter().filter(|rule| rule.covers(language)) {
        findings.extend(
            rule.check(&source)?
                .into_iter()
                .filter(|finding| changed.touches(*finding.lines.start(), *finding.lines.end())),
        );
    }

    findings.sort_by_key(|finding| (finding.line, finding.rule));
    Ok(findings)
}

/// Applies the fixes in `findings`, which must come from [`check`] on the
/// same `source`. All rules see the original source, so identical edits
/// from different rules (such as one blank line several `blanklines` rules
/// want) apply once, and an edit that overlaps an earlier one is skipped;
/// running again picks it up.
pub fn apply_fixes(source: &str, findings: &[Finding]) -> String {
    let mut edits: Vec<&Edit> = findings.iter().flat_map(|f| &f.edits).collect();
    edits.sort_by_key(|edit| (edit.range.start, edit.range.end));
    edits.dedup();

    let mut out = String::with_capacity(source.len());
    let mut copied = 0;

    for edit in edits {
        if edit.range.start < copied {
            continue;
        }

        out.push_str(&source[copied..edit.range.start]);
        out.push_str(&edit.replacement);
        copied = edit.range.end;
    }

    out.push_str(&source[copied..]);
    out
}

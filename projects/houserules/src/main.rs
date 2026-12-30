use std::{
    collections::BTreeSet,
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::ExitCode,
};

use clap::Parser;
use houserules::{
    Finding, Language, Rule,
    diff::{self, ChangedLines},
};

/// Check and fix code against house rules. Runs every rule unless --only
/// picks some.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// Report findings and exit 1 instead of fixing them.
    #[arg(long)]
    check: bool,

    /// Only consider lines changed since the merge base of REV and HEAD,
    /// including uncommitted and untracked files. Use `origin/main` for a
    /// branch, `HEAD` for uncommitted work.
    #[arg(long, value_name = "REV")]
    base: Option<String>,

    /// Run only this rule; repeat for several. Defaults to every rule.
    #[arg(long = "only", value_name = "RULE", value_parser = parse_rule)]
    only: Vec<Rule>,

    /// Files or directories. Defaults to the current directory, or to the
    /// whole repository with --base.
    paths: Vec<PathBuf>,
}

#[derive(Clone, Copy)]
enum Mode {
    Check,
    Fix,
}

fn parse_rule(name: &str) -> Result<Rule, String> {
    Rule::from_name(name).ok_or_else(|| {
        let known: Vec<_> = Rule::ALL.iter().map(|rule| rule.name()).collect();
        format!("unknown rule; known rules: {}", known.join(", "))
    })
}

fn main() -> ExitCode {
    let mut cli = Cli::parse();
    cli.only.sort();
    cli.only.dedup();
    let mode = if cli.check { Mode::Check } else { Mode::Fix };
    let rules = if cli.only.is_empty() {
        Rule::ALL
    } else {
        &cli.only[..]
    };
    let targets = match collect_targets(&cli) {
        Ok(targets) => targets,
        Err(message) => {
            eprintln!("houserules: {message}");
            return ExitCode::from(2);
        }
    };

    let cwd = std::env::current_dir()
        .and_then(fs::canonicalize)
        .unwrap_or_default();
    let mut failed = false;
    let mut reported = 0;
    let mut fixed = 0;
    let mut fixed_files = 0;

    for target in &targets {
        let path = &target.path;
        let shown = path.strip_prefix(&cwd).unwrap_or(path).display();

        match process(target, rules, mode) {
            Ok(outcome) => {
                for finding in &outcome.unfixed {
                    println!(
                        "{shown}:{}: {}: {}",
                        finding.line, finding.rule, finding.message
                    );
                }

                reported += outcome.unfixed.len();
                fixed += outcome.fixed;
                fixed_files += usize::from(outcome.fixed > 0);
            }
            Err(message) => {
                eprintln!("houserules: {shown}: {message}");
                failed = true;
            }
        }
    }

    if fixed > 0 {
        eprintln!("houserules: fixed {fixed} findings in {fixed_files} files");
    }

    if failed {
        ExitCode::from(2)
    } else if reported > 0 {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

/// A file to process and the lines that may change in it.
struct Target {
    path: PathBuf,
    language: Language,
    changed: ChangedLines,
}

/// The files to process, in path order.
fn collect_targets(cli: &Cli) -> Result<Vec<Target>, String> {
    let files = match &cli.base {
        Some(base) => diff::changed_since(base, &cli.paths).map_err(|err| err.to_string())?,
        None => walk(&cli.paths)?
            .into_iter()
            .map(|path| (path, ChangedLines::All))
            .collect(),
    };

    Ok(files
        .into_iter()
        .filter(|(path, _)| is_regular_file(path))
        .filter_map(|(path, changed)| {
            Some(Target {
                language: Language::of(&path)?,
                path,
                changed,
            })
        })
        .collect())
}

/// Files under `paths` in a known language, skipping anything git or
/// `.ignore` files ignore. Unreadable entries, such as a database's data
/// directory, are skipped with a warning: houserules could not read or fix
/// files there anyway.
fn walk(paths: &[PathBuf]) -> Result<BTreeSet<PathBuf>, String> {
    let current = [PathBuf::from(".")];
    let paths = if paths.is_empty() {
        &current[..]
    } else {
        paths
    };
    let mut files = BTreeSet::new();

    for root in paths {
        if !root.exists() {
            return Err(format!("{}: no such file or directory", root.display()));
        }

        for entry in ignore::WalkBuilder::new(root).build() {
            let entry = match entry {
                Ok(entry) => entry,
                Err(err) if is_permission_denied(&err) => {
                    eprintln!("houserules: skipped, {err}");
                    continue;
                }
                Err(err) => return Err(err.to_string()),
            };
            let path = entry.path();

            if is_regular_file(path) && Language::of(path).is_some() {
                files.insert(fs::canonicalize(path).map_err(|err| err.to_string())?);
            }
        }
    }

    Ok(files)
}

/// True only for non-symlink regular files so a symlink cannot direct edits
/// outside the tree or be replaced with its target's contents.
fn is_regular_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_file())
}

fn is_permission_denied(err: &ignore::Error) -> bool {
    err.io_error()
        .is_some_and(|io| io.kind() == std::io::ErrorKind::PermissionDenied)
}

struct Outcome {
    /// Findings left in the file: all of them in check mode, the ones
    /// without a fix in fix mode.
    unfixed: Vec<Finding>,
    fixed: usize,
}

fn process(target: &Target, rules: &[Rule], mode: Mode) -> Result<Outcome, String> {
    let source = fs::read_to_string(&target.path).map_err(|err| err.to_string())?;
    let findings = houserules::check(target.language, &source, rules, &target.changed)
        .map_err(|err| format!("skipped, {err}"))?;

    match mode {
        Mode::Check => Ok(Outcome {
            unfixed: findings,
            fixed: 0,
        }),
        Mode::Fix => {
            let (fixable, unfixed): (Vec<_>, Vec<_>) = findings
                .into_iter()
                .partition(|finding| !finding.edits.is_empty());

            if !fixable.is_empty() {
                write_atomically(&target.path, &houserules::apply_fixes(&source, &fixable))?;
            }

            Ok(Outcome {
                unfixed,
                fixed: fixable.len(),
            })
        }
    }
}

fn write_atomically(path: &Path, contents: &str) -> Result<(), String> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let permissions = fs::metadata(path)
        .map_err(|err| err.to_string())?
        .permissions();
    let mut file = tempfile::NamedTempFile::new_in(dir).map_err(|err| err.to_string())?;
    file.write_all(contents.as_bytes())
        .map_err(|err| err.to_string())?;
    fs::set_permissions(file.path(), permissions).map_err(|err| err.to_string())?;
    file.persist(path).map_err(|err| err.to_string())?;
    Ok(())
}

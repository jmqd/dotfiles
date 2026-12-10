use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::ExitCode,
};

use blankline_fmt::{
    diff::{self, ChangedLines},
    find_gaps, insert_blank_lines,
};
use clap::Parser;

/// Insert a blank line after multi-line `if`, `match`, loop, `unsafe`, and
/// `let … else` statements that run straight into the next line of code.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// Report missing blank lines and exit 1 instead of fixing them.
    #[arg(long)]
    check: bool,

    /// Only consider lines changed since the merge base of REV and HEAD,
    /// including uncommitted and untracked files. Use `origin/main` for a
    /// branch, `HEAD` for uncommitted work.
    #[arg(long, value_name = "REV")]
    base: Option<String>,

    /// Files or directories. Defaults to the current directory, or to the
    /// whole repository with --base.
    paths: Vec<PathBuf>,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let targets = match collect_targets(&cli) {
        Ok(targets) => targets,
        Err(message) => {
            eprintln!("blankline-fmt: {message}");
            return ExitCode::from(2);
        }
    };

    let cwd = std::env::current_dir()
        .and_then(fs::canonicalize)
        .unwrap_or_default();
    let mut failed = false;
    let mut gap_count = 0;
    let mut file_count = 0;
    for (path, changed) in &targets {
        let shown = path.strip_prefix(&cwd).unwrap_or(path).display();
        match process(path, changed, cli.check) {
            Ok(lines) if lines.is_empty() => {}
            Ok(lines) => {
                if cli.check {
                    for line in &lines {
                        println!("{shown}:{line}: missing blank line after block");
                    }
                }

                gap_count += lines.len();
                file_count += 1;
            }
            Err(message) => {
                eprintln!("blankline-fmt: {shown}: {message}");
                failed = true;
            }
        }
    }

    if !cli.check && gap_count > 0 {
        eprintln!("blankline-fmt: inserted {gap_count} blank lines in {file_count} files");
    }

    if failed {
        ExitCode::from(2)
    } else if cli.check && gap_count > 0 {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

/// Rust files to process and the lines each may change, in path order.
fn collect_targets(cli: &Cli) -> Result<Vec<(PathBuf, ChangedLines)>, String> {
    let mut targets: Vec<(PathBuf, ChangedLines)> = match &cli.base {
        Some(base) => diff::changed_since(base, &cli.paths)
            .map_err(|err| err.to_string())?
            .into_iter()
            .filter(|(path, _)| is_rust(path) && path.is_file())
            .collect(),
        None => walk(&cli.paths)?
            .into_iter()
            .map(|path| (path, ChangedLines::All))
            .collect(),
    };
    targets.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(targets)
}

/// Rust files under `paths`, skipping anything git or `.ignore` files ignore.
fn walk(paths: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    let current = [PathBuf::from(".")];
    let paths = if paths.is_empty() {
        &current[..]
    } else {
        paths
    };
    let mut files = Vec::new();
    for root in paths {
        if !root.exists() {
            return Err(format!("{}: no such file or directory", root.display()));
        }

        for entry in ignore::WalkBuilder::new(root).build() {
            let entry = entry.map_err(|err| err.to_string())?;
            let path = entry.path();
            if path.is_file() && is_rust(path) {
                files.push(fs::canonicalize(path).map_err(|err| err.to_string())?);
            }
        }
    }

    files.dedup();
    Ok(files)
}

fn is_rust(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "rs")
}

/// Returns the line of each gap found; fixes them unless `check_only`.
fn process(path: &Path, changed: &ChangedLines, check_only: bool) -> Result<Vec<u32>, String> {
    let source = fs::read_to_string(path).map_err(|err| err.to_string())?;
    let gaps: Vec<_> = find_gaps(&source)
        .map_err(|err| format!("skipped, {err}"))?
        .into_iter()
        .filter(|gap| changed.touches(gap.block_end_line, gap.next_line))
        .collect();
    if !check_only && !gaps.is_empty() {
        write_atomically(path, &insert_blank_lines(&source, &gaps))?;
    }

    Ok(gaps.iter().map(|gap| gap.block_end_line).collect())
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

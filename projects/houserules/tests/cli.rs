use std::{fs, path::Path, process::Command};

const OLD_VIOLATION: &str = "fn old() {
    if a {
        b();
    }
    c();
}
";

const SPACED: &str = "fn spaced() {
    if a {
        b();
    }

    c();
}
";

const NEW_VIOLATION: &str = "fn new() {
    match x {
        _ => {}
    }
    d();
}
";

fn git(repo: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(args)
        .current_dir(repo)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .status()
        .expect("git runs");
    assert!(status.success(), "git {args:?} failed");
}

/// A repository whose committed `lib.rs` holds an old violation and a spaced
/// function; the working tree then removes that blank line, appends a new
/// violation, and adds an untracked file with another.
fn repo_with_changes() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("temp dir");
    let repo = dir.path();
    git(repo, &["init", "--quiet", "--initial-branch=main"]);
    fs::create_dir(repo.join("src")).expect("mkdir");
    fs::write(
        repo.join("src/lib.rs"),
        format!("{OLD_VIOLATION}\n{SPACED}"),
    )
    .expect("write");
    fs::write(repo.join("latin1.txt"), b"caf\xe9\n").expect("write");
    git(repo, &["add", "."]);
    git(repo, &["commit", "--quiet", "-m", "base"]);

    let edited = format!(
        "{OLD_VIOLATION}\n{}\n{NEW_VIOLATION}",
        SPACED.replace("}\n\n", "}\n")
    );
    fs::write(repo.join("src/lib.rs"), edited).expect("write");
    fs::write(repo.join("src/untracked.rs"), OLD_VIOLATION).expect("write");
    fs::write(repo.join("latin1.txt"), b"caf\xe9s\n").expect("write");
    dir
}

fn run(repo: &Path, args: &[&str]) -> (i32, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_houserules"))
        .args(args)
        .current_dir(repo)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("binary runs");
    let stdout = String::from_utf8(output.stdout).expect("utf-8");
    (output.status.code().expect("exit code"), stdout)
}

#[test]
fn base_mode_reports_only_changed_lines_and_untracked_files() {
    let dir = repo_with_changes();
    let (code, stdout) = run(dir.path(), &["--check", "--base", "HEAD"]);
    assert_eq!(code, 1);
    assert_eq!(
        stdout,
        "src/lib.rs:11: blanklines: missing blank line after block\n\
         src/lib.rs:18: blanklines: missing blank line after block\n\
         src/untracked.rs:4: blanklines: missing blank line after block\n"
    );
}

#[test]
fn whole_project_mode_reports_every_file() {
    let dir = repo_with_changes();
    let (code, stdout) = run(dir.path(), &["--check"]);
    assert_eq!(code, 1);
    assert_eq!(
        stdout,
        "src/lib.rs:4: blanklines: missing blank line after block\n\
         src/lib.rs:11: blanklines: missing blank line after block\n\
         src/lib.rs:18: blanklines: missing blank line after block\n\
         src/untracked.rs:4: blanklines: missing blank line after block\n"
    );
}

#[test]
fn markdown_files_are_checked_in_both_modes() {
    let dir = tempfile::tempdir().expect("temp dir");
    let repo = dir.path();
    git(repo, &["init", "--quiet", "--initial-branch=main"]);
    let table = "| a | b |\n|---|---|\n| c | d |\n";
    fs::write(repo.join("old.md"), table).expect("write");
    git(repo, &["add", "."]);
    git(repo, &["commit", "--quiet", "-m", "base"]);
    fs::write(repo.join("new.md"), table).expect("write");

    let message = "markdown-table: table columns are not aligned";
    let (code, stdout) = run(repo, &["--check", "--base", "HEAD"]);
    assert_eq!((code, stdout), (1, format!("new.md:1: {message}\n")));

    let (code, stdout) = run(repo, &["--check"]);
    assert_eq!(
        (code, stdout),
        (1, format!("new.md:1: {message}\nold.md:1: {message}\n"))
    );
}

#[test]
fn whole_project_mode_skips_unreadable_directories() {
    use std::os::unix::fs::PermissionsExt;

    let dir = repo_with_changes();
    let data = dir.path().join("pgdata");
    fs::create_dir(&data).expect("mkdir");
    fs::set_permissions(&data, fs::Permissions::from_mode(0o000)).expect("chmod");
    let (code, stdout) = run(dir.path(), &["--check"]);
    fs::set_permissions(&data, fs::Permissions::from_mode(0o755)).expect("chmod");
    assert_eq!(code, 1);
    assert_eq!(stdout.lines().count(), 4);
}

#[test]
fn base_mode_fix_leaves_unchanged_lines_alone() {
    let dir = repo_with_changes();
    let (code, _) = run(dir.path(), &["--base", "HEAD"]);
    assert_eq!(code, 0);
    let fixed = fs::read_to_string(dir.path().join("src/lib.rs")).expect("read");
    let new_fixed = NEW_VIOLATION.replace("    }\n    d", "    }\n\n    d");
    assert_eq!(fixed, format!("{OLD_VIOLATION}\n{SPACED}\n{new_fixed}"));

    let (code, stdout) = run(dir.path(), &["--check", "--base", "HEAD"]);
    assert_eq!((code, stdout.as_str()), (0, ""));
}

#[test]
fn base_mode_rejects_unknown_revision() {
    let dir = repo_with_changes();
    let (code, _) = run(dir.path(), &["--check", "--base", "no-such-branch"]);
    assert_eq!(code, 2);
}

#[test]
fn base_mode_before_first_commit_covers_every_file() {
    let dir = tempfile::tempdir().expect("temp dir");
    let repo = dir.path();
    git(repo, &["init", "--quiet", "--initial-branch=main"]);
    fs::write(repo.join("staged.rs"), OLD_VIOLATION).expect("write");
    fs::write(repo.join("untracked.rs"), NEW_VIOLATION).expect("write");
    git(repo, &["add", "staged.rs"]);
    let (code, stdout) = run(repo, &["--check", "--base", "HEAD"]);
    assert_eq!(code, 1);
    assert_eq!(
        stdout,
        "staged.rs:4: blanklines: missing blank line after block\n\
         untracked.rs:4: blanklines: missing blank line after block\n"
    );
}

#[test]
fn base_mode_tolerates_non_utf8_files_in_the_diff() {
    let dir = repo_with_changes();
    let (code, stdout) = run(dir.path(), &["--check", "--base", "HEAD", "."]);
    assert_eq!(code, 1);
    assert_eq!(stdout.lines().count(), 3);
}

#[test]
fn overlapping_paths_report_each_file_once() {
    let dir = repo_with_changes();
    let (code, stdout) = run(
        dir.path(),
        &["--check", "src/lib.rs", "src/untracked.rs", "src/lib.rs"],
    );
    assert_eq!(code, 1);
    assert_eq!(stdout.lines().count(), 4);
}

#[test]
fn selecting_a_rule_runs_it_once() {
    let dir = repo_with_changes();
    let (code, stdout) = run(
        dir.path(),
        &["--check", "--only", "blanklines", "--only", "blanklines"],
    );
    assert_eq!(code, 1);
    assert_eq!(stdout.lines().count(), 4);
}

#[test]
fn unknown_rule_is_rejected() {
    let dir = repo_with_changes();
    let (code, _) = run(dir.path(), &["--check", "--only", "no-such-rule"]);
    assert_eq!(code, 2);
}

#[test]
fn base_mode_rejects_option_like_revision_without_writing_files() {
    let dir = repo_with_changes();
    let victim = dir.path().join("must-not-exist");
    let flag = format!("--base=--output={}", victim.display());
    let (code, _) = run(dir.path(), &["--check", &flag]);
    assert_eq!(code, 2);
    assert!(
        !victim.exists(),
        "git --output created {}",
        victim.display()
    );
}

#[test]
fn walk_and_base_modes_ignore_symlinks() {
    use std::os::unix::fs::symlink;

    let outside = tempfile::tempdir().expect("outside dir");
    let external = outside.path().join("external.rs");
    fs::write(&external, OLD_VIOLATION).expect("write external");

    let dir = repo_with_changes();
    let link = dir.path().join("src/link.rs");
    symlink(&external, &link).expect("symlink");

    let (code, stdout) = run(dir.path(), &["--check"]);
    assert_eq!(code, 1);
    assert!(!stdout.contains("link.rs"), "{stdout}");
    assert!(!stdout.contains("external.rs"), "{stdout}");

    let (code, stdout) = run(dir.path(), &["--check", "--base", "HEAD"]);
    assert_eq!(code, 1);
    assert!(!stdout.contains("link.rs"), "{stdout}");

    let (code, _) = run(dir.path(), &["--base", "HEAD"]);
    assert_eq!(code, 0);
    assert!(
        fs::symlink_metadata(&link)
            .expect("lstat")
            .file_type()
            .is_symlink(),
        "symlink was replaced"
    );
    assert_eq!(
        fs::read_to_string(&external).expect("read external"),
        OLD_VIOLATION
    );
}

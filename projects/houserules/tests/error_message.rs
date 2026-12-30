use houserules::{Finding, Language, Rule, apply_fixes, check, diff::ChangedLines};

fn findings(source: &str) -> Vec<Finding> {
    check(
        Language::Rust,
        source,
        &[Rule::ErrorMessage],
        &ChangedLines::All,
    )
    .expect("test input parses")
}

fn fix(source: &str) -> String {
    apply_fixes(source, &findings(source))
}

#[test]
fn final_period_is_removed_wherever_an_error_message_is_written() {
    let input = r##"#[derive(Error)]
enum LoadError {
    #[error("no rows in {0}.")]
    Empty(String),
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Field(name) => write!(f, "bad field {name}."),
            Self::End => f.write_str("input ended early."),
        }
    }
}

fn f() -> Result<()> {
    ensure!(rows.len() > 1, "need two rows, got {}.", rows.len());
    let text = read(path).context("cannot read rows.")?;
    let rows = parse(text).with_context(|| format!("cannot parse {path}."))?;
    let first = rows.first().ok_or_else(|| anyhow!(r#"no "first" row."#))?;
    bail!("cannot use {first}.");
}
"##;
    let expected = r##"#[derive(Error)]
enum LoadError {
    #[error("no rows in {0}")]
    Empty(String),
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Field(name) => write!(f, "bad field {name}"),
            Self::End => f.write_str("input ended early"),
        }
    }
}

fn f() -> Result<()> {
    ensure!(rows.len() > 1, "need two rows, got {}", rows.len());
    let text = read(path).context("cannot read rows")?;
    let rows = parse(text).with_context(|| format!("cannot parse {path}"))?;
    let first = rows.first().ok_or_else(|| anyhow!(r#"no "first" row"#))?;
    bail!("cannot use {first}");
}
"##;
    assert_eq!(fix(input), expected);
}

#[test]
fn period_stays_when_it_is_not_the_end_of_a_one_sentence_message() {
    let input = r#"impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "bad field.")?;
        f.write_str(" Check the header.")
    }
}

fn f() -> Result<()> {
    bail!("no rows. Run `load` first.");
    bail!("no rows.\nrun `load` first.");
    bail!("still loading rows...");
    bail!("rows need ids, names, etc.");
}
"#;

    let expected = input.replace("the header.", "the header");
    assert_eq!(fix(input), expected);
}

#[test]
fn strings_that_are_not_error_messages_are_left_alone() {
    let input = r#"impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "The report is done.")
    }
}

fn f() {
    println!("Failed to load, using defaults.");
    let rows = load().expect("The fixture loads.");
    ensure!(name == "The first.", "wrong name");
}
"#;
    assert!(findings(input).is_empty(), "{:?}", findings(input));
}

#[test]
fn ordinary_capitalized_openers_are_reported_but_not_changed() {
    let input = r#"fn f() -> Result<()> {
    run().context("Failed to run")?;
    run().context("Git is not installed")?;
    run().context("GitHub refused the token")?;
    run().context("Couldn't run")?;
    bail!("No: stop");
}
"#;

    let found: Vec<(u32, String)> = findings(input)
        .into_iter()
        .map(|finding| (finding.line, finding.message.into_owned()))
        .collect();
    let expected = [
        (2, "error message should start lowercase: `failed`"),
        (5, "error message should start lowercase: `couldn't`"),
        (6, "error message should start lowercase: `no`"),
    ];
    assert_eq!(
        found,
        expected.map(|(line, message)| (line, message.to_string()))
    );
    assert_eq!(fix(input), input);
}

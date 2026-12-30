use houserules::{Language, Rule, apply_fixes, check, diff::ChangedLines};

fn fix(source: &str) -> String {
    let findings = check(Language::Rust, source, &[Rule::LetType], &ChangedLines::All)
        .expect("test input parses");

    apply_fixes(source, &findings)
}

#[test]
fn type_moves_from_the_final_turbofish_to_the_let() {
    let input = "fn f() {
    let names = rows.iter().map(name).collect::<Vec<_>>();
    let mut by_id = rows
        .iter()
        .map(|row| (row.id, row))
        .collect::<HashMap<u32, &Row>>();
    let (odd, even) = rows.collect::<(Vec<_>, Vec<_>)>();
    let total = weights.sum::<f64>();
    let scale = weights.product::<f64>();
}
";
    let expected = "fn f() {
    let names: Vec<_> = rows.iter().map(name).collect();
    let mut by_id: HashMap<u32, &Row> = rows
        .iter()
        .map(|row| (row.id, row))
        .collect();
    let (odd, even): (Vec<_>, Vec<_>) = rows.collect();
    let total: f64 = weights.sum();
    let scale: f64 = weights.product();
}
";
    assert_eq!(fix(input), expected);
}

#[test]
fn a_let_inside_the_chain_of_another_is_fixed_in_the_same_pass() {
    let input = "fn f() {
    let rows = lines
        .map(|line| {
            let cells = line.split(',').collect::<Vec<_>>();
            cells.len()
        })
        .collect::<Vec<_>>();
}
";
    let expected = "fn f() {
    let rows: Vec<_> = lines
        .map(|line| {
            let cells: Vec<_> = line.split(',').collect();
            cells.len()
        })
        .collect();
}
";
    assert_eq!(fix(input), expected);
}

#[test]
fn turbofish_that_is_not_the_type_of_the_let_stays() {
    let input = "fn f() -> Option<()> {
    let typed: Vec<u8> = bytes.collect::<Vec<u8>>();
    let port = text.parse::<u16>();
    let names = rows.collect::<Result<Vec<_>, _>>()?;
    let count = rows.collect::<Vec<_>>().len();
    let half = weights.sum::<f64>() / 2.0;
    let inferred = rows.collect::<_>();
    let noted = rows.collect::<Vec<_> /* sorted */>();
    let Ok(all) = rows.collect::<Result<Vec<_>, _>>() else {
        return None;
    };
    rows.collect::<Vec<_>>();
    None
}
";
    assert_eq!(fix(input), input);
}

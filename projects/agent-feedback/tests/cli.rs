//! Drives the native messaging host and the CLI as Chrome and a user would,
//! sharing one temporary HOME.
#![expect(
    clippy::unwrap_used,
    reason = "helpers outside #[test] fns; a panic fails the test"
)]

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::Duration;

use serde_json::{Value, json};
use tempfile::TempDir;

fn frame(value: &Value) -> Vec<u8> {
    let body = value.to_string();
    let mut out = (body.len() as u32).to_ne_bytes().to_vec();
    out.extend_from_slice(body.as_bytes());
    out
}

/// Sends each request in one host session and returns its replies.
fn host(home: &TempDir, requests: &[Value]) -> Vec<Value> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_agent-feedback-host"))
        .arg("chrome-extension://dnmbmpladojdfamhgopjbjjccooocmjl/")
        .env("HOME", home.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for request in requests {
        stdin.write_all(&frame(request)).unwrap();
    }
    drop(stdin);
    let mut stdout = Vec::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_end(&mut stdout)
        .unwrap();
    assert!(child.wait().unwrap().success());

    let mut replies = Vec::new();
    let mut rest = stdout.as_slice();
    while !rest.is_empty() {
        let (header, body) = rest.split_at(4);
        let len = u32::from_ne_bytes(header.try_into().unwrap()) as usize;
        replies.push(serde_json::from_slice(&body[..len]).unwrap());
        rest = &body[len..];
    }
    replies
}

fn cli(home: &TempDir, args: &[&str]) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_agent-feedback"))
        .args(args)
        .env("HOME", home.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn save(id: &str, url: &str, feedback: &str) -> Value {
    json!({
        "type": "save",
        "note": {
            "id": id,
            "url": url,
            "feedback": feedback,
            "created_at": "2026-12-01T10:00:00.000Z",
            "element": { "selector": "main > h1" },
        },
    })
}

fn feedback_of(export: &Value) -> Vec<&str> {
    export["notes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|note| note["feedback"].as_str().unwrap())
        .collect()
}

#[test]
fn take_returns_a_sites_pending_notes_once() {
    let home = TempDir::new().unwrap();
    let replies = host(
        &home,
        &[
            save("a1", "https://a.example/page?q=1", "Title is too long"),
            save("b1", "https://b.example/", "Button misaligned"),
            save("a2", "https://a.example/other", "Typo in footer"),
        ],
    );
    assert_eq!(replies[2]["pending"], 2);
    assert_eq!(replies[2]["site"], "https://a.example");

    let taken = cli(&home, &["take", "--site", "https://a.example"]);
    assert_eq!(taken["format"], "agent-feedback/v2");
    assert_eq!(feedback_of(&taken), ["Title is too long", "Typo in footer"]);
    assert_eq!(taken["notes"][0]["element"]["selector"], "main > h1");

    assert_eq!(
        cli(&home, &["take", "--site", "https://a.example"])["count"],
        0
    );
    assert_eq!(feedback_of(&cli(&home, &["list"])), ["Button misaligned"]);

    let history = cli(
        &home,
        &["list", "--site", "https://a.example", "--include-consumed"],
    );
    assert_eq!(history["count"], 2);
    assert!(history["notes"][0]["consumed_at"].is_string());
}

#[test]
fn resending_a_note_stores_it_once() {
    let home = TempDir::new().unwrap();
    let first = host(&home, &[save("n1", "https://a.example/", "Fix spacing")]);
    let second = host(&home, &[save("n1", "https://a.example/", "Fix spacing")]);
    assert_eq!(first[0]["duplicate"], false);
    assert_eq!(second[0]["duplicate"], true);
    assert_eq!(second[0]["pending"], 1);
    assert_eq!(cli(&home, &["list"])["count"], 1);
}

#[test]
fn invalid_note_is_rejected_and_not_stored() {
    let home = TempDir::new().unwrap();
    let replies = host(
        &home,
        &[
            save("n1", "https://a.example/", "   "),
            save("n2", "not a url", "Broken link"),
            save("n3", "https://a.example/", "Valid"),
        ],
    );
    assert_eq!(replies[0]["ok"], false);
    assert_eq!(replies[1]["ok"], false);
    assert_eq!(replies[2]["ok"], true);
    assert_eq!(feedback_of(&cli(&home, &["list"])), ["Valid"]);
}

#[test]
fn local_files_are_separate_sites() {
    let home = TempDir::new().unwrap();
    host(
        &home,
        &[
            save("f1", "file:///tmp/a.html?x=1#top", "A"),
            save("f2", "file:///tmp/b.html", "B"),
        ],
    );
    let a = cli(&home, &["list", "--site", "file:///tmp/a.html"]);
    assert_eq!(feedback_of(&a), ["A"]);
}

#[test]
fn a_save_during_take_waits_and_stays_pending() {
    let home = TempDir::new().unwrap();
    // Enough output to fill the pipe, so `take` blocks mid-print while it
    // holds the database open.
    let long = "x".repeat(2000);
    let seeds: Vec<Value> = (0..100)
        .map(|i| save(&format!("s{i}"), "https://a.example/", &long))
        .collect();
    host(&home, &seeds);

    let mut take = Command::new(env!("CARGO_BIN_EXE_agent-feedback"))
        .arg("take")
        .env("HOME", home.path())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = take.stdout.take().unwrap();
    let mut output = vec![0u8; 1];
    stdout.read_exact(&mut output).unwrap();

    std::thread::scope(|scope| {
        let late = scope.spawn(|| host(&home, &[save("late", "https://a.example/", "Late note")]));
        std::thread::sleep(Duration::from_millis(300));
        stdout.read_to_end(&mut output).unwrap();
        assert!(take.wait().unwrap().success());
        let taken: Value = serde_json::from_slice(&output).unwrap();
        assert_eq!(taken["count"], 100);
        assert_eq!(late.join().unwrap()[0]["ok"], true);
    });
    assert_eq!(feedback_of(&cli(&home, &["list"])), ["Late note"]);
}

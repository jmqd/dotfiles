//! Drives `switchboard dump` and the HTTP API against synthetic session
//! directories. `omp`, `gh` and `git` are replaced by stand-ins that print
//! fixture files.
#![expect(
    clippy::unwrap_used,
    reason = "helpers outside #[test] fns; a panic fails the test"
)]

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};

use serde_json::{Value, json};
use tempfile::TempDir;

/// A home directory with one omp agent directory and stand-in programs.
struct World {
    dir: TempDir,
}

impl World {
    fn new() -> World {
        let world = World {
            dir: TempDir::new().unwrap(),
        };
        fs::create_dir_all(world.path("agent/sessions/-proj")).unwrap();
        fs::create_dir_all(world.path("proj")).unwrap();
        fs::create_dir_all(world.path("bin")).unwrap();
        world.hold(&[]);
        world.github(json!({ "data": {} }));
        fs::write(world.path("remote"), "git@github.com:Acme/Widgets.git\n").unwrap();
        for (program, fixture) in [("omp", "lease.json"), ("gh", "gh.json"), ("git", "remote")] {
            let script = world.path(&format!("bin/{program}"));
            fs::write(
                &script,
                format!("#!/bin/sh\nexec cat '{}'\n", world.path(fixture).display()),
            )
            .unwrap();
            fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        }
        world
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.dir.path().join(relative)
    }

    /// Sets which sessions omp reports as owned by a running process.
    fn hold(&self, ids: &[&str]) {
        fs::write(
            self.path("lease.json"),
            json!({ "held": ids, "unknown": [] }).to_string(),
        )
        .unwrap();
    }

    /// Sets the body `gh api graphql` prints.
    fn github(&self, body: Value) {
        fs::write(self.path("gh.json"), body.to_string()).unwrap();
    }

    fn session_path(&self, id: &str) -> PathBuf {
        self.path(&format!(
            "agent/sessions/-proj/2026-01-01T00-00-00-000Z_{id}.jsonl"
        ))
    }

    /// Writes a session file: title slot, header, then `entries`.
    fn session(&self, id: &str, title: &str, entries: &[Value]) -> PathBuf {
        let path = self.session_path(id);
        let mut lines = vec![
            json!({"type": "title", "v": 1, "title": title, "source": "auto", "pad": "    "}),
            json!({"type": "session", "version": 3, "id": id, "timestamp": "2026-01-01T00:00:00.000Z",
                   "cwd": self.path("proj")}),
        ];
        lines.extend_from_slice(entries);
        write_lines(&path, &lines);
        path
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_switchboard"));
        command
            .env("HOME", self.dir.path())
            .env_remove("XDG_STATE_HOME")
            .arg("--agent-dir")
            .arg(self.path("agent"))
            .arg("--state-dir")
            .arg(self.path("state"))
            .arg("--omp-bin")
            .arg(self.path("bin/omp"))
            .arg("--gh-bin")
            .arg(self.path("bin/gh"))
            .arg("--git-bin")
            .arg(self.path("bin/git"));
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command().args(args).output().unwrap()
    }

    fn dump(&self) -> Value {
        let output = self.run(&["dump"]);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn serve(&self) -> Server {
        let mut child = self
            .command()
            .args(["serve", "--port", "0", "--poll-seconds", "3600"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let port = line
            .trim()
            .rsplit(':')
            .next()
            .and_then(|port| port.parse().ok())
            .unwrap_or_else(|| panic!("no port in {line:?}"));
        Server { child, port }
    }
}

struct Server {
    child: Child,
    port: u16,
}

impl Server {
    /// Sends one request and returns the status and body.
    fn request(&self, method: &str, path: &str, headers: &[(&str, &str)]) -> (u16, String) {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        let mut request = format!("{method} {path} HTTP/1.1\r\nConnection: close\r\n");
        if !headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("host"))
        {
            request.push_str(&format!("Host: switchboard.localhost:{}\r\n", self.port));
        }
        for (name, value) in headers {
            request.push_str(&format!("{name}: {value}\r\n"));
        }
        request.push_str("\r\n");
        stream.write_all(request.as_bytes()).unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        let status = response
            .split_whitespace()
            .nth(1)
            .and_then(|code| code.parse().ok())
            .unwrap();
        let body = response
            .split_once("\r\n\r\n")
            .map(|(_, body)| body.to_owned())
            .unwrap_or_default();
        (status, body)
    }

    fn get(&self, path: &str) -> Value {
        let (status, body) = self.request("GET", path, &[]);
        assert_eq!(status, 200, "{path}: {body}");
        serde_json::from_str(&body).unwrap()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
    }
}

fn write_lines(path: &Path, lines: &[Value]) {
    let mut text = String::new();
    for line in lines {
        text.push_str(&line.to_string());
        text.push('\n');
    }
    fs::write(path, text).unwrap();
}

fn append_lines(path: &Path, lines: &[Value]) {
    let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
    for line in lines {
        writeln!(file, "{line}").unwrap();
    }
}

fn user(id: &str, text: &str) -> Value {
    json!({"type": "message", "id": id, "timestamp": "2026-01-01T00:01:00.000Z",
           "message": {"role": "user", "content": text}})
}

fn says(id: &str, text: &str) -> Value {
    json!({"type": "message", "id": id, "timestamp": "2026-01-01T00:02:00.000Z",
           "message": {"role": "assistant", "stopReason": "stop",
                       "content": [{"type": "text", "text": text}]}})
}

fn calls(id: &str, call: &str, tool: &str, arguments: Value) -> Value {
    json!({"type": "message", "id": id, "timestamp": "2026-01-01T00:03:00.000Z",
           "message": {"role": "assistant", "stopReason": "toolUse",
                       "content": [{"type": "toolCall", "id": call, "name": tool, "arguments": arguments}]}})
}

fn result(id: &str, call: &str, tool: &str, text: &str) -> Value {
    json!({"type": "message", "id": id, "timestamp": "2026-01-01T00:04:00.000Z",
           "message": {"role": "toolResult", "toolCallId": call, "toolName": tool, "isError": false,
                       "content": [{"type": "text", "text": text}]}})
}

/// The edge kinds of a session's objects, keyed by object label.
fn edges(graph: &Value, session: &str) -> Vec<(String, String)> {
    let labels: std::collections::HashMap<&str, &str> = graph["objects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| (o["id"].as_str().unwrap(), o["label"].as_str().unwrap()))
        .collect();
    let session = graph["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == session)
        .unwrap_or_else(|| panic!("session {session} is not in the graph"));
    let mut edges: Vec<(String, String)> = session["objects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                labels[e["object"].as_str().unwrap()].to_owned(),
                e["kind"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    edges.sort();
    edges
}

fn pair(label: &str, kind: &str) -> (String, String) {
    (label.to_owned(), kind.to_owned())
}

#[test]
fn a_pull_request_opened_with_gh_is_linked_as_created_and_described_by_github() {
    let world = World::new();
    world.session(
        "s1",
        "LEASE: Fix the lease probe",
        &[
            user("u1", "open a PR"),
            calls(
                "a1",
                "c1",
                "bash",
                json!({"command": "gh pr create --fill"}),
            ),
            result(
                "r1",
                "c1",
                "bash",
                "https://github.com/acme/widgets/pull/12\n",
            ),
        ],
    );
    world.hold(&["s1"]);
    world.github(json!({"data": {"r0": {"t12": {
        "__typename": "PullRequest", "number": 12, "prState": "OPEN", "isDraft": false,
        "title": "Fix the lease probe so that a moved session is still reported as held by its owner",
        "url": "https://github.com/acme/widgets/pull/12",
        "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-02T00:00:00Z",
        "author": {"login": "jmq"}}}}}));

    let graph = world.dump();
    let object = &graph["objects"][0];
    assert_eq!(object["kind"], "pullRequest");
    assert_eq!(object["state"], "open");
    assert_eq!(object["inferred"], false);
    assert_eq!(object["url"], "https://github.com/acme/widgets/pull/12");
    let label = object["label"].as_str().unwrap();
    assert_eq!(label, "#12 Fix the lease probe so that a moved session i…");
    assert!(label.chars().count() <= 50);
    assert_eq!(edges(&graph, "s1"), [pair(label, "created")]);
    assert_eq!(graph["sessions"][0]["title"], "LEASE: Fix the lease probe");
    assert_eq!(graph["sessions"][0]["repository"], "acme/widgets");
}

#[test]
fn references_are_graded_by_who_wrote_them_and_what_the_agent_did() {
    let world = World::new();
    world.session(
        "s1",
        "Work",
        &[
            user("u1", "see https://github.com/acme/widgets/issues/1"),
            calls("a1", "c1", "bash", json!({"command": "gh pr list"})),
            result("r1", "c1", "bash", "2\thttps://github.com/acme/widgets/pull/2"),
            calls("a2", "c2", "read", json!({"path": "pr://3"})),
            result("r2", "c2", "read", "diff"),
            calls("a3", "c3", "bash", json!({"command": "gh pr merge 4 --squash"})),
            result("r3", "c3", "bash", "merged"),
            calls("a4", "c4", "bash", json!({"command": "gh pr view"})),
            result("r4", "c4", "bash", "url:\thttps://github.com/acme/widgets/pull/5\n--\nrelated to https://github.com/acme/widgets/pull/6"),
        ],
    );
    world.hold(&["s1"]);

    assert_eq!(
        edges(&world.dump(), "s1"),
        [
            pair("acme/widgets#1", "pasted"),
            pair("acme/widgets#2", "mentioned"),
            pair("acme/widgets#3", "viewed"),
            pair("acme/widgets#4", "acted"),
            pair("acme/widgets#5", "viewed"),
            pair("acme/widgets#6", "mentioned"),
        ]
    );
}

#[test]
fn only_sessions_whose_lease_is_held_are_open() {
    let world = World::new();
    world.session("live", "Live", &[user("u1", "hi"), says("a1", "hello")]);
    world.session("gone", "Gone", &[user("u1", "hi"), says("a1", "hello")]);
    world.hold(&["live"]);

    let graph = world.dump();
    let ids: Vec<&str> = graph["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["live"]);
    assert_eq!(graph["sessions"][0]["liveness"], "live");
    assert_eq!(graph["leaseError"], Value::Null);
}

#[test]
fn a_failed_lease_query_shows_no_session_as_open_and_says_why() {
    let world = World::new();
    world.session("s1", "One", &[user("u1", "hi")]);
    fs::write(world.path("lease.json"), "not json").unwrap();

    let graph = world.dump();
    assert_eq!(graph["sessions"], json!([]));
    assert!(
        graph["leaseError"]
            .as_str()
            .unwrap()
            .contains("unexpected output")
    );
}

#[test]
fn activity_tells_a_blocked_session_from_a_working_and_an_idle_one() {
    let world = World::new();
    world.session("idle", "Idle", &[user("u1", "hi"), says("a1", "done")]);
    world.session(
        "working",
        "Working",
        &[
            user("u1", "go"),
            calls("a1", "c1", "bash", json!({"command": "sleep 100"})),
        ],
    );
    world.session(
        "blocked",
        "Blocked",
        &[
            user("u1", "go"),
            calls("a1", "c1", "bash", json!({"command": "rm x"})),
            json!({"type": "custom", "id": "x1", "customType": "tool_approval_requested",
                   "data": {"toolCallId": "c1", "toolName": "bash"}}),
        ],
    );
    world.hold(&["idle", "working", "blocked"]);

    let graph = world.dump();
    let by_id: Vec<(&str, &str)> = graph["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| (s["id"].as_str().unwrap(), s["activity"].as_str().unwrap()))
        .collect();
    // Sessions that need the user come first.
    assert_eq!(
        by_id,
        [
            ("blocked", "waitingOnUser"),
            ("working", "working"),
            ("idle", "idle")
        ]
    );
}

#[test]
fn subagent_work_belongs_to_its_session_and_its_task_text_is_not_a_paste() {
    let world = World::new();
    let session = world.session("s1", "Parent", &[user("u1", "delegate it")]);
    let artifacts = session.with_extension("");
    fs::create_dir_all(&artifacts).unwrap();
    write_lines(
        &artifacts.join("Worker.jsonl"),
        &[
            json!({"type": "session", "version": 3, "id": "child", "cwd": world.path("proj")}),
            user("u1", "context: https://github.com/acme/widgets/issues/8"),
            calls(
                "a1",
                "c1",
                "bash",
                json!({"command": "gh issue create --title x"}),
            ),
            result(
                "r1",
                "c1",
                "bash",
                "https://github.com/acme/widgets/issues/9",
            ),
        ],
    );
    write_lines(
        &artifacts.join("__advisor.jsonl"),
        &[user("u1", "https://github.com/acme/widgets/issues/10")],
    );
    world.hold(&["s1"]);

    let graph = world.dump();
    assert_eq!(
        edges(&graph, "s1"),
        [
            pair("acme/widgets#8", "mentioned"),
            pair("acme/widgets#9", "created")
        ]
    );
    assert_eq!(graph["sessions"][0]["subagents"], 1);
}

#[test]
fn a_slack_reply_link_names_its_thread_and_keeps_the_reply_as_an_anchor() {
    let world = World::new();
    let reply = "https://acme.slack.com/archives/C0123ABCD/p1773312180000300?thread_ts=1773312120.000200&cid=C0123ABCD";
    world.session("s1", "Thread", &[user("u1", &format!("context: {reply}"))]);
    world.hold(&["s1"]);

    let graph = world.dump();
    let object = &graph["objects"][0];
    assert_eq!(object["kind"], "slackThread");
    assert_eq!(object["label"], "Slack C0123ABCD · 12 Mar 10:42");
    assert_eq!(
        object["url"],
        "https://acme.slack.com/archives/C0123ABCD/p1773312120000200"
    );
    assert_eq!(graph["sessions"][0]["objects"][0]["kind"], "pasted");
    assert_eq!(
        graph["sessions"][0]["objects"][0]["anchors"],
        json!([reply])
    );
}

#[test]
fn appended_entries_are_picked_up_and_a_rewrite_replaces_what_was_known() {
    let world = World::new();
    let path = world.session(
        "s1",
        "Grow",
        &[user("u1", "https://github.com/acme/widgets/issues/1")],
    );
    world.hold(&["s1"]);
    assert_eq!(
        edges(&world.dump(), "s1"),
        [pair("acme/widgets#1", "pasted")]
    );

    append_lines(
        &path,
        &[user("u2", "https://github.com/acme/widgets/issues/2")],
    );
    assert_eq!(
        edges(&world.dump(), "s1"),
        [
            pair("acme/widgets#1", "pasted"),
            pair("acme/widgets#2", "pasted")
        ]
    );

    world.session(
        "s1",
        "Grow",
        &[user(
            "u9",
            "https://github.com/acme/widgets/issues/3, rewritten and longer than before",
        )],
    );
    assert_eq!(
        edges(&world.dump(), "s1"),
        [pair("acme/widgets#3", "pasted")]
    );
}

#[test]
fn a_session_from_a_newer_omp_is_listed_by_title_only() {
    let world = World::new();
    write_lines(
        &world.session_path("s1"),
        &[
            json!({"type": "title", "v": 1, "title": "From the future"}),
            json!({"type": "session", "version": 4, "id": "s1", "cwd": world.path("proj")}),
            user("u1", "https://github.com/acme/widgets/issues/1"),
        ],
    );
    world.hold(&["s1"]);

    let graph = world.dump();
    assert_eq!(graph["sessions"][0]["title"], "From the future");
    assert_eq!(graph["sessions"][0]["unsupported"], true);
    assert_eq!(graph["sessions"][0]["objects"], json!([]));
}

#[test]
fn dump_can_narrow_to_one_session_and_rejects_an_unknown_one() {
    let world = World::new();
    world.session(
        "aaa1",
        "A",
        &[user("u1", "https://github.com/acme/widgets/issues/1")],
    );
    world.session(
        "bbb1",
        "B",
        &[user("u1", "https://github.com/acme/widgets/issues/2")],
    );
    world.hold(&["aaa1", "bbb1"]);

    let output = world.run(&["dump", "--session", "bbb"]);
    let graph: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(graph["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(graph["objects"][0]["label"], "acme/widgets#2");
    assert_eq!(graph["objects"].as_array().unwrap().len(), 1);

    let missing = world.run(&["dump", "--session", "zzz"]);
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("no open session matches zzz"));
}

#[test]
fn the_api_answers_only_the_loopback_origin_and_same_site_requests() {
    let world = World::new();
    world.session("s1", "One", &[user("u1", "hi")]);
    world.hold(&["s1"]);
    let server = world.serve();

    assert_eq!(server.request("GET", "/api/graph", &[]).0, 200);
    assert_eq!(
        server.request("GET", "/", &[("Sec-Fetch-Site", "none")]).0,
        200
    );
    assert_eq!(
        server
            .request("GET", "/api/graph", &[("Sec-Fetch-Site", "same-origin")])
            .0,
        200
    );
    // A rebound DNS name reaches the port with its own Host.
    assert_eq!(
        server
            .request("GET", "/api/graph", &[("Host", "evil.example")])
            .0,
        403
    );
    // Another site's page fetching or embedding the API.
    for site in ["cross-site", "same-site"] {
        assert_eq!(
            server
                .request("GET", "/api/graph", &[("Sec-Fetch-Site", site)])
                .0,
            403
        );
    }
    assert_eq!(server.request("POST", "/api/graph", &[]).0, 405);
}

#[test]
fn an_object_opens_to_its_metadata_source_record_and_the_text_that_named_it() {
    let world = World::new();
    let filler = "x".repeat(10_000);
    let prompt = format!(
        "{filler} please review https://github.com/acme/widgets/pull/12#discussion_r77 {filler}"
    );
    let path = world.session("s1", "Evidence", &[user("u1", &prompt)]);
    world.hold(&["s1"]);
    world.github(json!({"data": {"r0": {"t12": {
        "__typename": "PullRequest", "number": 12, "prState": "MERGED", "isDraft": false,
        "title": "Fix it", "url": "https://github.com/acme/widgets/pull/12",
        "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-02T00:00:00Z",
        "author": {"login": "jmq"}}}}}));
    let server = world.serve();

    let graph = server.get("/api/graph");
    let id = graph["objects"][0]["id"].as_str().unwrap();
    let detail = server.get(&format!("/api/objects/{id}"));
    assert_eq!(detail["key"], "acme/widgets#12");
    assert_eq!(detail["title"], "#12 Fix it");
    assert_eq!(detail["titleSource"], "source");
    assert_eq!(detail["state"], "merged");
    assert_eq!(detail["resolution"]["resolved"]["author"], "jmq");
    assert_eq!(
        detail["resolution"]["resolved"]["record"]["prState"],
        "MERGED"
    );
    let linked = &detail["sessions"][0];
    assert_eq!(
        (&linked["session"], &linked["kind"]),
        (&json!("s1"), &json!("pasted"))
    );
    assert_eq!(
        linked["anchors"],
        json!(["https://github.com/acme/widgets/pull/12#discussion_r77"])
    );

    let sighting = format!("/api/objects/{id}/sightings/0");
    let excerpt = server.get(&sighting);
    let text = excerpt["text"].as_str().unwrap();
    assert!(text.contains("please review https://github.com/acme/widgets/pull/12"));
    assert!(text.len() <= 4096);
    assert_eq!(excerpt["partial"], true);
    let whole = server.get(&format!("{sighting}?full=true"));
    assert_eq!(whole["text"], json!(prompt));
    assert_eq!(whole["partial"], false);

    assert_eq!(server.request("GET", "/api/objects/nope", &[]).0, 404);
    assert_eq!(
        server
            .request("GET", &format!("/api/objects/{id}/sightings/9"), &[])
            .0,
        404
    );

    // The transcript is rewritten without that entry before the next scan.
    world.session("s1", "Evidence", &[user("u2", "something else")]);
    assert!(path.exists());
    let (status, body) = server.request("GET", &sighting, &[]);
    assert_eq!(status, 410);
    assert!(body.contains("evidenceUnavailable"));
}

#[test]
fn a_second_process_on_the_same_state_directory_is_refused_with_a_reason() {
    let world = World::new();
    let _server = world.serve();
    let output = world.run(&["dump"]);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("another switchboard process has the database open")
    );
}

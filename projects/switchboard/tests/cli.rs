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
        fs::create_dir_all(world.path("archive/sessions/--proj--")).unwrap();
        fs::create_dir_all(world.path("proj")).unwrap();
        fs::create_dir_all(world.path("bin")).unwrap();
        world.hold(&[]);
        world.github(json!({ "data": {} }));
        world.branch("main", json!({ "data": {} }));
        fs::write(world.path("remote"), "git@github.com:Acme/Widgets.git\n").unwrap();
        // Each stand-in prints a fixture file, chosen by one word of its arguments.
        for (program, word, matched, otherwise) in [
            ("omp", "lease", "lease.json", "lease.json"),
            ("gh", "headRefName", "gh-branch.json", "gh.json"),
            ("git", "rev-parse", "branch", "remote"),
        ] {
            let script = world.path(&format!("bin/{program}"));
            fs::write(
                &script,
                format!(
                    "#!/bin/sh\ncase \"$*\" in\n*{word}*) exec cat '{}' ;;\n*) exec cat '{}' ;;\nesac\n",
                    world.path(matched).display(),
                    world.path(otherwise).display()
                ),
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

    /// Sets the checked-out branch git reports and the body `gh` prints when
    /// asked for that branch's pull request.
    fn branch(&self, name: &str, pull_request: Value) {
        fs::write(self.path("branch"), format!("{name}\n")).unwrap();
        fs::write(self.path("gh-branch.json"), pull_request.to_string()).unwrap();
    }

    fn session_path(&self, id: &str) -> PathBuf {
        self.path(&format!(
            "agent/sessions/-proj/2026-01-01T00-00-00-000Z_{id}.jsonl"
        ))
    }

    /// Writes a session file: title slot, header, then `entries`.
    fn session(&self, id: &str, title: &str, entries: &[Value]) -> PathBuf {
        self.session_with_header(id, title, json!({}), entries)
    }

    /// As [`World::session`], with extra header fields.
    fn session_with_header(
        &self,
        id: &str,
        title: &str,
        extra: Value,
        entries: &[Value],
    ) -> PathBuf {
        let path = self.session_path(id);
        let mut header = json!({"type": "session", "version": 3, "id": id,
                                "timestamp": "2026-01-01T00:00:00.000Z", "cwd": self.path("proj")});
        for (name, value) in extra.as_object().unwrap() {
            header[name] = value.clone();
        }
        let mut lines = vec![
            json!({"type": "title", "v": 1, "title": title, "source": "auto", "pad": "    "}),
            header,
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
            .arg("--archive-dir")
            .arg(self.path("archive"))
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
        self.dump_with(&[])
    }

    fn dump_with(&self, flags: &[&str]) -> Value {
        let mut args = vec!["dump"];
        args.extend_from_slice(flags);
        let output = self.run(&args);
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

/// For one session, each related session id with its reason kinds.
fn related(graph: &Value, session: &str) -> Vec<(String, Vec<String>)> {
    let session = graph["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == session)
        .unwrap_or_else(|| panic!("session {session} is not in the graph"));
    session["related"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["session"].as_str().unwrap().to_owned(),
                r["reasons"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|reason| reason["kind"].as_str().unwrap().to_owned())
                    .collect(),
            )
        })
        .collect()
}

fn writes(id: &str, call: &str, path: &str) -> Value {
    calls(id, call, "write", json!({"path": path, "content": "x"}))
}

#[test]
fn sessions_relate_through_shared_objects_common_files_and_lineage() {
    let world = World::new();
    let views = |call: &str| {
        [
            calls("a1", call, "bash", json!({"command": "gh pr view 7"})),
            result("r1", call, "bash", "title: x"),
        ]
    };
    world.session("view1", "V1", &views("c1"));
    world.session("view2", "V2", &views("c1"));
    // Ten files against four: three in common is most of the smaller set but
    // little of the union.
    let mut big: Vec<Value> = ["a", "b", "c", "e", "f", "g", "h", "i", "j", "k"]
        .iter()
        .enumerate()
        .map(|(n, name)| {
            writes(
                &format!("a{n}"),
                &format!("c{n}"),
                &format!("src/{name}.rs"),
            )
        })
        .collect();
    big.push(says("z", "done"));
    world.session("edit1", "E1", &big);
    world.session(
        "edit2",
        "E2",
        &[
            writes("a1", "c1", "./src/a.rs"),
            calls(
                "a2",
                "c2",
                "edit",
                json!({"input": "[src/b.rs#1A2B]\nPUT 1.=1:\n+x\n"}),
            ),
            writes("a3", "c3", "docs/../src/c.rs"),
            writes("a4", "c4", "src/d.rs"),
        ],
    );
    // Two common files are too few to mean anything.
    world.session(
        "edit3",
        "E3",
        &[
            writes("a1", "c1", "src/a.rs"),
            writes("a2", "c2", "src/b.rs"),
        ],
    );
    world.session_with_header(
        "child",
        "Child",
        json!({"parentSession": "view1"}),
        &[user("u1", "go on")],
    );
    // A reference that only tool output mentions links nobody.
    let mentions = [
        calls("a1", "c1", "bash", json!({"command": "gh pr list"})),
        result(
            "r1",
            "c1",
            "bash",
            "https://github.com/acme/widgets/pull/99",
        ),
    ];
    world.session("noise1", "N1", &mentions);
    world.session("noise2", "N2", &mentions);
    world.hold(&[
        "view1", "view2", "edit1", "edit2", "edit3", "child", "noise1", "noise2",
    ]);

    let graph = world.dump();
    let reasons = |kinds: &[&str]| kinds.iter().map(|k| (*k).to_owned()).collect::<Vec<_>>();
    assert_eq!(
        related(&graph, "view1"),
        [
            ("child".to_owned(), reasons(&["lineage"])),
            ("view2".to_owned(), reasons(&["sharedObject"]))
        ]
    );
    assert_eq!(
        related(&graph, "child"),
        [("view1".to_owned(), reasons(&["lineage"]))]
    );
    assert_eq!(
        related(&graph, "edit1"),
        [("edit2".to_owned(), reasons(&["fileOverlap"]))]
    );
    assert_eq!(related(&graph, "edit3"), []);
    assert_eq!(related(&graph, "noise1"), []);

    let child = graph["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "child")
        .unwrap();
    assert_eq!(child["related"][0]["reasons"][0]["relation"], "parent");
    assert_eq!(child["related"][0]["title"], "V1");
    let edit1 = graph["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "edit1")
        .unwrap();
    assert_eq!(edit1["related"][0]["reasons"][0]["shared"], 3);
}

#[test]
fn a_session_on_a_feature_branch_links_to_that_branch_s_pull_request() {
    let world = World::new();
    world.session("s1", "One", &[user("u1", "hi"), says("a1", "ok")]);
    world.session("s2", "Two", &[user("u1", "hi"), says("a1", "ok")]);
    world.hold(&["s1", "s2"]);

    // On the trunk, sharing the branch says nothing.
    let graph = world.dump();
    assert_eq!(graph["sessions"][0]["branch"], "main");
    assert_eq!(related(&graph, "s1"), []);
    assert_eq!(graph["objects"], json!([]));

    world.branch(
        "fix-lease",
        json!({"data": {"repository": {"pullRequests": {"nodes": [{
            "__typename": "PullRequest", "number": 12, "prState": "OPEN", "isDraft": true,
            "title": "Fix lease", "url": "https://github.com/acme/widgets/pull/12",
            "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-02T00:00:00Z",
            "author": {"login": "jmq"}}]}}}}),
    );
    let graph = world.dump();
    assert_eq!(edges(&graph, "s1"), [pair("#12 Fix lease", "branch")]);
    assert_eq!(graph["objects"][0]["state"], "draft");
    assert_eq!(
        related(&graph, "s1"),
        [(
            "s2".to_owned(),
            vec!["sharedObject".to_owned(), "sameBranch".to_owned()]
        )]
    );
}

#[test]
fn history_lists_recent_sessions_that_are_not_open_and_nothing_older() {
    let world = World::new();
    let pasted = [user("u1", "https://github.com/acme/widgets/issues/1")];
    world.session("open", "Open", &pasted);
    world.session("recent", "Recent", &pasted);
    let old = world.session("old", "Old", &pasted);
    fs::File::options()
        .write(true)
        .open(&old)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(30 * 86_400))
        .unwrap();
    // The archive root has no lease: its sessions are never open.
    write_lines(
        &world.path("archive/sessions/--proj--/2026-01-01T00-00-00-000Z_arch.jsonl"),
        &[
            json!({"type": "session", "version": 3, "id": "arch", "cwd": world.path("proj")}),
            user("u1", "\nrefactor the parser\nand more"),
        ],
    );
    world.hold(&["open"]);

    let live = world.dump();
    let ids = |graph: &Value| -> Vec<String> {
        let mut ids: Vec<String> = graph["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["id"].as_str().unwrap().to_owned())
            .collect();
        ids.sort();
        ids
    };
    assert_eq!(ids(&live), ["open"]);
    assert_eq!(live["historyCount"], 2);
    assert_eq!(live["historyDays"], 7);
    // Sessions outside the open list are not relation targets of it.
    assert_eq!(related(&live, "open"), []);

    let history = world.dump_with(&["--history"]);
    assert_eq!(ids(&history), ["arch", "recent"]);
    let session = |id: &str| {
        history["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == id)
            .unwrap()
    };
    assert_eq!(session("recent")["liveness"], "notLive");
    assert_eq!(session("recent")["activity"], "interrupted");
    assert_eq!(session("recent")["related"][0]["session"], "open");
    assert_eq!(session("recent")["related"][0]["live"], true);
    assert_eq!(session("arch")["liveness"], "unknown");
    assert_eq!(session("arch")["title"], "refactor the parser");
    assert_eq!(session("arch")["titleOrigin"], "prompt");
    assert_eq!(session("arch")["root"], "archive");

    let wider = world.dump_with(&["--history", "--history-days", "60"]);
    assert_eq!(ids(&wider), ["arch", "old", "recent"]);
}

#[test]
fn the_drawn_graph_escapes_titles_and_honours_the_strength_filter() {
    let world = World::new();
    world.session(
        "s1",
        "<script>alert(1)</script> & \"co\"",
        &[
            user("u1", "https://github.com/acme/widgets/issues/1"),
            calls("a1", "c1", "bash", json!({"command": "gh pr view 2"})),
            result("r1", "c1", "bash", "title: x"),
        ],
    );
    world.hold(&["s1"]);
    let server = world.serve();

    let (status, drawing) = server.request("GET", "/graph.svg", &[]);
    assert_eq!(status, 200);
    assert!(drawing.starts_with("<svg "));
    assert!(!drawing.contains("<script"));
    assert!(drawing.contains("&lt;script&gt;alert(1)&lt;/script&gt; &amp; &quot;co&quot;"));
    assert!(drawing.contains(r#"data-session="s1""#));
    assert_eq!(drawing.matches(r#"class="node object""#).count(), 2);
    assert_eq!(drawing.matches(r#"class="edge "#).count(), 2);

    let (_, pasted_only) = server.request("GET", "/graph.svg?min=pasted", &[]);
    assert_eq!(pasted_only.matches(r#"class="node object""#).count(), 1);
    assert!(pasted_only.contains("acme/widgets#1"));
    let (_, other_repo) = server.request("GET", "/graph.svg?repo=other/repo", &[]);
    assert!(other_repo.contains("No open sessions"));
    assert_eq!(server.request("GET", "/graph.svg?min=bogus", &[]).0, 400);
}

#[test]
fn history_objects_open_to_their_evidence_like_open_ones() {
    let world = World::new();
    world.session(
        "past",
        "Past",
        &[user("u1", "see https://github.com/acme/widgets/issues/5")],
    );
    let server = world.serve();

    assert_eq!(server.get("/api/graph")["sessions"], json!([]));
    let history = server.get("/api/history");
    assert_eq!(history["sessions"][0]["id"], "past");
    let id = history["objects"][0]["id"].as_str().unwrap();
    // The open list does not know the object; the history list does.
    assert_eq!(
        server.request("GET", &format!("/api/objects/{id}"), &[]).0,
        404
    );
    let detail = server.get(&format!("/api/objects/{id}?scope=history"));
    assert_eq!(detail["sessions"][0]["session"], "past");
    let excerpt = server.get(&format!("/api/objects/{id}/sightings/0?scope=history"));
    assert_eq!(
        excerpt["text"],
        "see https://github.com/acme/widgets/issues/5"
    );
}

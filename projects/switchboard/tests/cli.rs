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
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};

use serde_json::{Value, json};
use tempfile::TempDir;

/// How long a test waits for something that must happen before it calls that
/// a hang. A machine busy with other builds can take many times as long as an
/// idle one, so this says nothing about how fast the daemon should be.
const PATIENCE: std::time::Duration = std::time::Duration::from_secs(120);

/// A home directory with one omp agent directory and stand-in programs.
struct World {
    /// When the last written of the new sessions counts as written. Each new
    /// session steps it back.
    session_time: std::cell::Cell<std::time::SystemTime>,
    dir: TempDir,
    /// Whether commands may call the model stand-in.
    llm: std::cell::Cell<bool>,
    /// Whether a daemon looks at open sessions' commits in the background,
    /// which asks git and trueflow more than a test's own requests do.
    queue: std::cell::Cell<bool>,
}

/// The model's tasks, as named on the first line of each prompt.
const MODEL_TASKS: [&str; 19] = [
    "session-summary",
    "session-objects",
    "project-compile",
    "project-dashboard",
    "project-diagram-plan",
    "project-diagram-architecture",
    "project-diagram-flow",
    "project-diagram-sequence",
    "project-diagram-state",
    "project-diagram-repair",
    "slack-thread",
    "slack-title",
    "watch-compile",
    "watch-evaluate",
    "prompt-transform",
    "review-plan",
    "review-suggestions",
    "leverage-read",
    "leverage-merge",
];

impl World {
    fn new() -> World {
        let world = World {
            session_time: std::cell::Cell::new(std::time::SystemTime::now()),
            dir: TempDir::new().unwrap(),
            llm: std::cell::Cell::new(false),
            queue: std::cell::Cell::new(false),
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
            ("gh", "headRefName:", "gh-branch.json", "gh.json"),
            ("git", "rev-parse", "branch", "remote"),
        ] {
            let script = format!(
                "#!/bin/sh\ncase \"$*\" in\n*{word}*) exec cat '{}' ;;\n*) exec cat '{}' ;;\nesac\n",
                world.path(matched).display(),
                world.path(otherwise).display()
            );
            world.program(program, &script);
        }
        // omp answers the lease query from a file. Asked as a model, it logs
        // the prompt and what it was run with, and prints the reply file of
        // the task the prompt names: the one kept for the model it was run
        // as, when there is one.
        let mut omp = format!(
            "#!/bin/sh\ncase \"$*\" in\n*lease*) exec cat '{}' ;;\nesac\nprompt=$(cat)\n\
             printf '%s\\n=====\\n' \"$prompt\" >>'{}'\n\
             printf '%s\\t%s\\n' \"$(printf '%s\\n' \"$prompt\" | head -n 1)\" \"$*\" >>'{}'\n\
             model=\nprevious=\nfor argument in \"$@\"; do\n\
             [ \"$previous\" = --model ] && model=$argument\nprevious=$argument\ndone\n\
             model=$(printf '%s' \"$model\" | tr '/:' '__')\n\
             case \"$prompt\" in\n",
            world.path("lease.json").display(),
            world.path("model.log").display(),
            world.path("model-runs.log").display()
        );
        for task in MODEL_TASKS {
            let reply = world.path(&format!("model-{task}")).display().to_string();
            let asked = world.path(&format!("asked-{task}")).display().to_string();
            // Model processes that run at the same time write the log a
            // line at a time, so their prompts come out interleaved there.
            // The last prompt of each task is therefore also kept by
            // itself, whole, by the model it was put to.
            omp.push_str(&format!(
                "*'Task: {task}'*) printf '%s\\n' \"$prompt\" >'{asked}'@\"$model\"\n\
                 [ ! -e '{reply}'@\"$model\" ] || exec cat '{reply}'@\"$model\"\n\
                 exec cat '{reply}' ;;\n"
            ));
        }
        omp.push_str("esac\nexit 3\n");
        world.program("omp", &omp);
        // Replies that decide nothing, so a test states only the one it is about.
        world.model("session-summary", "{}");
        world.model("session-objects", "{}");
        world.model("project-compile", r#"{"projects": []}"#);
        world.model("project-dashboard", "{}");
        world.model(
            "project-diagram-plan",
            r#"{"complexity": "low", "rationale": "Simple project.", "diagrams": []}"#,
        );
        world.model("project-diagram-architecture", "{}");
        world.model("project-diagram-flow", "{}");
        world.model("project-diagram-sequence", "{}");
        world.model("project-diagram-state", "{}");
        world.model("project-diagram-repair", "{}");
        world.model("slack-thread", r#"{"slackThread": false}"#);
        world.model("slack-title", r#"{"title": null}"#);
        world.model("watch-compile", "{}");
        world.model("watch-evaluate", r#"{"triggered": false}"#);
        world.model("prompt-transform", r#"{"transformed": "unchanged"}"#);
        world.model("review-plan", r#"{"unclear": "no reply was set"}"#);
        world.model("review-suggestions", r#"{"suggestions": []}"#);
        world.model("leverage-read", "Queue: none.");
        world.model("leverage-merge", r#"{"flags": []}"#);
        world.llm.set(false);
        world
    }

    fn program(&self, name: &str, script: &str) {
        let path = self.path(&format!("bin/{name}"));
        fs::write(&path, script).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// Lets commands call the model and sets its reply for one task.
    fn model(&self, task: &str, reply: &str) {
        assert!(MODEL_TASKS.contains(&task));
        fs::write(self.path(&format!("model-{task}")), reply).unwrap();
        self.llm.set(true);
    }

    /// Sets the reply for one task that the model named `model` gives.
    fn model_as(&self, task: &str, model: &str, reply: &str) {
        assert!(MODEL_TASKS.contains(&task));
        fs::write(self.path(&format!("model-{task}@{model}")), reply).unwrap();
        self.llm.set(true);
    }

    /// The last prompt that asked the model named `model` to do `task`.
    fn prompt(&self, task: &str, model: &str) -> String {
        fs::read_to_string(self.path(&format!("asked-{task}@{model}"))).unwrap()
    }

    /// How many times the model was asked to do `task`.
    fn asked(&self, task: &str) -> usize {
        fs::read_to_string(self.path("model.log"))
            .unwrap_or_default()
            .matches(&format!("Task: {task}"))
            .count()
    }

    /// What omp was run with each time it was asked to do `task`.
    fn asked_with(&self, task: &str) -> Vec<Vec<String>> {
        fs::read_to_string(self.path("model-runs.log"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| line.strip_prefix(&format!("Task: {task}\t")))
            .map(|args| args.split(' ').map(str::to_owned).collect())
            .collect()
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
    ///
    /// Switchboard lists the latest written session first. Each new session
    /// counts as written just before the one made before it, so that sessions
    /// are listed in the order a test makes them, however slowly it runs.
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
        let is_new = !path.exists();
        write_lines(&path, &lines);

        // A rewrite keeps its real time: that is how the daemon notices it.
        if is_new {
            let at = self.session_time.get() - std::time::Duration::from_millis(1);
            self.session_time.set(at);
            fs::File::options()
                .append(true)
                .open(&path)
                .unwrap()
                .set_modified(at)
                .unwrap();
        }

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
            .arg(self.path("bin/git"))
            .arg("--trueflow-bin")
            .arg(self.path("bin/trueflow"));
        if !self.llm.get() {
            command.arg("--no-llm");
        }
        if !self.queue.get() {
            command.arg("--no-review-queue");
        }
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
        self.serve_with(&[])
    }

    fn serve_with(&self, flags: &[&str]) -> Server {
        self.serve_polling("3600", flags)
    }

    fn serve_polling(&self, seconds: &str, flags: &[&str]) -> Server {
        let mut child = self
            .command()
            .args(["serve", "--port", "0", "--poll-seconds", seconds])
            .args(flags)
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
        // The address a user would open carries the token.
        let printed = self.run(&["login-url", "--port", &format!("{port}")]);
        let address = String::from_utf8(printed.stdout).unwrap();
        let (page, token) = address.trim().split_once("/#token=").unwrap();
        assert_eq!(page, format!("http://switchboard.localhost:{port}"));
        Server {
            child,
            port,
            token: token.to_owned(),
        }
    }

    /// Connects to a running daemon the way a session's extension does.
    fn extension(&self) -> Extension {
        let stream = UnixStream::connect(self.path("state/extension.sock")).unwrap();
        stream.set_read_timeout(Some(PATIENCE)).unwrap();

        Extension {
            lines: BufReader::new(stream),
        }
    }
}

struct Server {
    child: Child,
    port: u16,
    token: String,
}

/// What the server answered.
struct Reply {
    status: u16,
    /// The status line and headers.
    head: String,
    body: String,
}

impl Server {
    /// Sends one request as given, without signing in. A body is sent as JSON.
    fn send(&self, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> Reply {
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
        if !body.is_empty() {
            request.push_str(&format!(
                "Content-Type: application/json\r\nContent-Length: {}\r\n",
                body.len()
            ));
        }
        request.push_str("\r\n");
        request.push_str(body);
        stream.write_all(request.as_bytes()).unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        let status = response
            .split_whitespace()
            .nth(1)
            .and_then(|code| code.parse().ok())
            .unwrap();
        let (head, body) = response
            .split_once("\r\n\r\n")
            .map(|(head, body)| (head.to_owned(), body.to_owned()))
            .unwrap_or_default();
        Reply { status, head, body }
    }

    /// Sends one signed-in request and returns the status and body.
    fn request(&self, method: &str, path: &str, headers: &[(&str, &str)]) -> (u16, String) {
        let bearer = format!("Bearer {}", self.token);
        let mut signed = vec![("Authorization", bearer.as_str())];
        signed.extend_from_slice(headers);
        let reply = self.send(method, path, &signed, "");
        (reply.status, reply.body)
    }

    fn get(&self, path: &str) -> Value {
        let (status, body) = self.request("GET", path, &[]);
        assert_eq!(status, 200, "{path}: {body}");
        serde_json::from_str(&body).unwrap()
    }

    /// The graph once `ready` holds; the daemon asks the model in the background.
    fn wait_for(&self, ready: impl Fn(&Value) -> bool) -> Value {
        let deadline = std::time::Instant::now() + PATIENCE;

        loop {
            let graph = self.get("/api/graph");
            if ready(&graph) {
                return graph;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the graph never became ready: {graph}"
            );
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    /// Sends a signed-in request with a JSON body, as the page does; the
    /// error text is returned when the server gives one.
    fn post(&self, path: &str, body: Value) -> (u16, String) {
        let bearer = format!("Bearer {}", self.token);
        let headers = [("Authorization", bearer.as_str())];
        let reply = self.send("POST", path, &headers, &body.to_string());
        let error = serde_json::from_str::<Value>(&reply.body)
            .ok()
            .and_then(|body| body["error"].as_str().map(str::to_owned))
            .unwrap_or_default();
        (reply.status, error)
    }

    /// Opens the stream of events the page listens to.
    fn events(&self) -> Events {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        stream.set_read_timeout(Some(PATIENCE)).unwrap();
        write!(
            stream,
            "GET /api/events HTTP/1.1\r\nHost: switchboard.localhost:{}\r\nAuthorization: Bearer {}\r\n\r\n",
            self.port, self.token
        )
        .unwrap();
        Events {
            lines: BufReader::new(stream),
        }
    }
}

struct Events {
    lines: BufReader<TcpStream>,
}

impl Events {
    /// The data of the next event named `name` that `wanted` accepts.
    fn next(&mut self, name: &str, wanted: impl Fn(&Value) -> bool) -> Value {
        let mut line = String::new();
        let mut named = false;
        loop {
            line.clear();
            assert_ne!(self.lines.read_line(&mut line).unwrap(), 0, "events ended");
            let line = line.trim_end();
            if let Some(event) = line.strip_prefix("event: ") {
                named = event == name;
            } else if let (true, Some(data)) = (named, line.strip_prefix("data: ")) {
                let data = serde_json::from_str(data).unwrap();
                if wanted(&data) {
                    return data;
                }
            }
        }
    }
}

/// A stand-in for the extension that runs inside an omp session.
struct Extension {
    lines: BufReader<UnixStream>,
}

impl Extension {
    fn say(&mut self, frame: Value) {
        writeln!(self.lines.get_mut(), "{frame}").unwrap();
    }

    /// The next frame from the daemon that is not a ping.
    fn hear(&mut self) -> Value {
        loop {
            let mut line = String::new();
            self.lines.read_line(&mut line).unwrap();
            let frame: Value = serde_json::from_str(&line).unwrap();
            if frame["type"] != "ping" {
                return frame;
            }
        }
    }

    /// Answers the next command with `result` and returns the command.
    fn answer(&mut self, result: Value) -> Value {
        let command = self.hear();
        let mut frame = result;
        frame["type"] = json!("result");
        frame["requestId"] = command["requestId"].clone();
        self.say(frame);
        command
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
    assert_eq!(graph["sessions"][0]["title"], "Fix the lease probe");
    assert_eq!(graph["sessions"][0]["topic"], "lease");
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
fn every_pull_request_one_call_opens_is_created_but_one_already_known_is_not() {
    let world = World::new();
    world.session(
        "s1",
        "Stack",
        &[
            user("u1", "split https://github.com/acme/widgets/pull/1 into a stack"),
            calls(
                "a1",
                "c1",
                "bash",
                json!({"command": "for b in one two; do gh pr create --head $b --fill; done; gh pr view 1 --json url -q .url"}),
            ),
            result(
                "r1",
                "c1",
                "bash",
                "https://github.com/acme/widgets/pull/21\nhttps://github.com/acme/widgets/pull/22\nhttps://github.com/acme/widgets/pull/1",
            ),
        ],
    );
    world.hold(&["s1"]);

    assert_eq!(
        edges(&world.dump(), "s1"),
        [
            pair("acme/widgets#1", "pasted"),
            pair("acme/widgets#21", "created"),
            pair("acme/widgets#22", "created"),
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
    assert_eq!(graph["sessions"][0]["objects"][0]["deepUrl"], reply);
    assert_eq!(
        graph["sessions"][0]["objects"][0]["anchors"],
        json!([reply])
    );
    assert_eq!(
        graph["sessions"][0]["objects"][0]["anchorDetails"][0]["kind"],
        "slackReply"
    );
}

#[test]
fn thread_links_and_gh_commands_keep_their_kind_and_comment_anchors_offline() {
    let world = World::new();
    let comment = "https://github.com/acme/widgets/pull/42#discussion_r99";
    world.session(
        "s1",
        "Review",
        &[
            user("u1", &format!("address {comment}")),
            calls("a1", "c1", "bash", json!({"command": "gh issue view 7"})),
            result("r1", "c1", "bash", "ok"),
        ],
    );
    world.hold(&["s1"]);

    let graph = world.dump_with(&["--no-network"]);
    let by_label: std::collections::HashMap<&str, &Value> = graph["objects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| (o["label"].as_str().unwrap(), o))
        .collect();
    let pr = by_label["acme/widgets#42"];
    assert_eq!(pr["kind"], "pullRequest");
    assert_eq!(pr["url"], "https://github.com/acme/widgets/pull/42");
    let issue = by_label["acme/widgets#7"];
    assert_eq!(issue["kind"], "issue");
    assert_eq!(issue["url"], "https://github.com/acme/widgets/issues/7");

    let pr_edge = &graph["sessions"][0]["objects"][0];
    assert_eq!(pr_edge["deepUrl"], comment);
    assert_eq!(
        pr_edge["anchorDetails"],
        json!([{
            "kind": "reviewComment",
            "url": comment,
            "label": "review comment #99",
        }])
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
fn serve_refuses_a_port_that_is_taken_on_the_other_loopback_address() {
    // A port that someone holds on `::1` and nobody holds on `127.0.0.1`.
    // Not every machine has the first address; then there is nothing to
    // refuse.
    let held = (0..8).find_map(|_| {
        let held = std::net::TcpListener::bind("[::1]:0").ok()?;
        let port = held.local_addr().ok()?.port();
        std::net::TcpListener::bind(("127.0.0.1", port)).ok()?;
        Some((held, port))
    });
    let Some((_held, port)) = held else {
        return;
    };
    let world = World::new();
    let mut child = world
        .command()
        .args(["serve", "--poll-seconds", "3600", "--port"])
        .arg(port.to_string())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + PATIENCE;
    let exit = loop {
        if let Some(exit) = child.try_wait().unwrap() {
            break exit;
        }
        if std::time::Instant::now() >= deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            // Some browsers try `::1` first for a name under `localhost`,
            // and would send the sign-in cookie to whoever listens there.
            panic!("serve runs beside whoever holds [::1]:{port}");
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    assert!(!exit.success());
    let mut why = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut why)
        .unwrap();
    assert!(why.contains(&format!("[::1]:{port}")), "{why}");
    // Nothing is left that says a daemon serves this state directory.
    assert!(!world.path("state/daemon.json").exists());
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
fn nothing_private_is_served_until_the_token_is_shown() {
    let world = World::new();
    world.session("s1", "One", &[user("u1", "hi")]);
    world.hold(&["s1"]);
    let server = world.serve();

    // The page loads, so that it can say how to sign in; its data does not.
    for path in ["/", "/app.js", "/style.css"] {
        assert_eq!(server.send("GET", path, &[], "").status, 200, "{path}");
    }
    for path in [
        "/api/graph",
        "/graph.svg",
        "/api/events",
        "/api/history",
        "/api/sessions/s1/conversation",
    ] {
        assert_eq!(server.send("GET", path, &[], "").status, 401, "{path}");
    }
    let wrong = [("Authorization", "Bearer 0000")];
    assert_eq!(server.send("GET", "/api/graph", &wrong, "").status, 401);

    // A wrong token signs nobody in; the right one is traded for a cookie
    // that scripts cannot read and other sites cannot send.
    let refused = server.send("POST", "/api/login", &[], r#"{"token":"0000"}"#);
    assert_eq!(refused.status, 401);
    assert!(!refused.head.to_lowercase().contains("set-cookie"));
    let body = json!({"token": server.token}).to_string();
    let accepted = server.send("POST", "/api/login", &[], &body);
    assert_eq!(accepted.status, 204);
    let cookie = accepted
        .head
        .lines()
        .find_map(|line| line.strip_prefix("set-cookie: "))
        .unwrap();
    assert!(cookie.contains("HttpOnly") && cookie.contains("SameSite=Strict"));
    let pair = cookie.split(';').next().unwrap();
    assert_eq!(
        server
            .send("GET", "/api/graph", &[("Cookie", pair)], "")
            .status,
        200
    );

    // Another site's page cannot sign in on the user's behalf, even with
    // the token, nor can a link or a form that only opens the address.
    let origin = [("Origin", "https://evil.example")];
    assert_eq!(
        server.send("POST", "/api/login", &origin, &body).status,
        403
    );
    let typed = [("Sec-Fetch-Site", "none")];
    assert_eq!(server.send("POST", "/api/login", &typed, &body).status, 403);
}

/// Where the test's own `PATH` has `program`.
fn on_path(program: &str) -> PathBuf {
    std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|dir| dir.join(program))
        .find(|path| path.is_file())
        .unwrap()
}

/// A stand-in browser named `name`: it records its process id and its
/// arguments, one to a line, then stays open as the first instance of a real
/// browser does. Returns the two files.
fn stand_in_browser(world: &World, name: &str) -> (PathBuf, PathBuf) {
    // Runs for longer than any command that starts it should take, so one
    // that has ended was waited for or killed.
    let pid = world.path(&format!("{name}.pid"));
    let args = world.path(&format!("{name}.args"));
    world.program(
        name,
        &format!(
            "#!/bin/sh\necho $$ >'{}'\nprintf '%s\\n' \"$@\" >'{}'\nexec '{}' {}\n",
            pid.display(),
            args.display(),
            on_path("sleep").display(),
            PATIENCE.as_secs()
        ),
    );
    (pid, args)
}

/// What a stand-in wrote to `path`, once it has written a whole line there.
/// The command that started the stand-in may return before it gets that far.
fn written(path: &Path) -> String {
    let deadline = std::time::Instant::now() + PATIENCE;

    loop {
        let text = fs::read_to_string(path).unwrap_or_default();
        if text.ends_with('\n') {
            return text;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "nothing was written to {}",
            path.display()
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// Whether the process a stand-in recorded is still running; ends it.
fn end_stand_in(pid: &Path) -> bool {
    let pid = written(pid);
    let signal = |args: &[&str]| Command::new("kill").args(args).status().unwrap().success();
    let alive = signal(&["-0", pid.trim()]);
    signal(&[pid.trim()]);
    alive
}

#[test]
fn open_leaves_the_browser_it_started_running() {
    let world = World::new();
    let (pid, _) = stand_in_browser(&world, "chromium");
    let called = world.path("opener.called");
    world.program("opener", &format!("#!/bin/sh\n: >'{}'\n", called.display()));

    let output = world
        .command()
        // Only the stand-ins: a real browser on this machine must not open.
        .env("PATH", world.path("bin"))
        .arg("--open-bin")
        .arg(world.path("bin/opener"))
        .args(["open", "--port", "1"])
        .output()
        .unwrap();
    let alive = end_stand_in(&pid);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    // Waiting for the browser to exit meant killing its window at the time
    // limit and then opening the page a second time some other way.
    assert!(alive);
    assert!(!called.exists());
}

#[test]
fn the_app_window_signs_in_with_nothing_secret_among_its_arguments() {
    let world = World::new();
    let server = world.serve();
    let (pid, args) = stand_in_browser(&world, "chromium");
    let output = world
        .command()
        .env("PATH", world.path("bin"))
        // Were the stand-in not started, nothing real would open instead.
        .arg("--open-bin")
        .arg(world.path("bin/absent"))
        .args(["open", "--port", &server.port.to_string()])
        .output()
        .unwrap();
    let args = written(&args);
    let alive = end_stand_in(&pid);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(alive);

    // The browser is started with a page that only the user can read, and
    // the page leads to an address on the daemon that signs in.
    let page = args
        .lines()
        .find_map(|arg| arg.strip_prefix("--app=file://"))
        .unwrap();
    let page = Path::new(page);
    assert_eq!(
        fs::metadata(page).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let text = fs::read_to_string(page).unwrap();
    let daemon = format!("http://switchboard.localhost:{}", server.port);
    let path = text
        .split('"')
        .find_map(|quoted| quoted.strip_prefix(daemon.as_str()))
        .unwrap();
    let ticket = path.strip_prefix("/login/").unwrap();
    // Every user of the machine can read the arguments of a running process
    // for as long as the window stays open, so nothing among them signs in.
    // The token is not handed over at all.
    assert!(
        !args.contains(ticket) && !args.contains(&server.token),
        "{args}"
    );
    assert!(!text.contains(&server.token));

    // A wrong ticket, or the right one under a rebound DNS name, signs
    // nobody in and leaves the ticket to the browser it was made for.
    // Chromium reports the visit as begun on another site, which the page
    // it was started with is.
    let arriving = [("Sec-Fetch-Site", "cross-site")];
    let refused = server.send("GET", "/login/0000", &arriving, "");
    assert_eq!(refused.status, 403);
    assert!(!refused.head.to_lowercase().contains("set-cookie"));
    let rebound = [("Host", "evil.example")];
    assert_eq!(server.send("GET", path, &rebound, "").status, 403);
    // Nor does a look at the address that does not ask for the page, as a
    // tool that checks a link takes.
    assert_eq!(server.send("HEAD", path, &arriving, "").status, 403);
    assert_eq!(server.send("HEAD", path, &[], "").status, 401);

    let accepted = server.send("GET", path, &arriving, "");
    // A page that moves on to the dashboard, not a redirect: a browser would
    // follow a redirect without the cookie it was just given.
    assert_eq!(accepted.status, 200);
    assert!(
        accepted.body.contains(r#"content="0;url=/""#),
        "{}",
        accepted.body
    );
    let cookie = accepted
        .head
        .lines()
        .find_map(|line| line.strip_prefix("set-cookie: "))
        .unwrap();
    assert!(cookie.contains("HttpOnly") && cookie.contains("SameSite=Strict"));
    let pair = cookie.split(';').next().unwrap();
    assert_eq!(
        server
            .send("GET", "/api/graph", &[("Cookie", pair)], "")
            .status,
        200
    );

    // The ticket worked once, and the page that held it is gone.
    assert_eq!(server.send("GET", path, &arriving, "").status, 403);
    assert!(!page.exists());
}

#[test]
fn without_an_app_browser_the_opener_gets_an_address_that_works_once_and_runs_out() {
    let world = World::new();
    let server = world.serve();
    let given = world.path("opener.args");
    world.program(
        "opener",
        &format!("#!/bin/sh\nprintf '%s\\n' \"$@\" >'{}'\n", given.display()),
    );
    // Runs `switchboard open`; returns the path of the address the opener got.
    let open = || {
        drop(fs::remove_file(&given));
        let output = world
            .command()
            // No browser to start here, real or stand-in.
            .env("PATH", world.path("bin"))
            .arg("--open-bin")
            .arg(world.path("bin/opener"))
            .args(["open", "--port", &server.port.to_string()])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let address = written(&given);
        assert!(!address.contains(&server.token), "{address}");
        address
            .trim()
            .strip_prefix(&format!("http://switchboard.localhost:{}", server.port))
            .unwrap()
            .to_owned()
    };
    // A browser reports an address it was handed as begun on no site.
    let arriving = [("Sec-Fetch-Site", "none")];

    // A ticket nobody used in time signs nobody in later.
    let stale = open();
    let long_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(600);
    fs::File::options()
        .write(true)
        .open(world.path("state/login.ticket"))
        .unwrap()
        .set_modified(long_ago)
        .unwrap();
    assert_eq!(server.send("GET", &stale, &arriving, "").status, 403);

    // Asking again gives another, which works once.
    let fresh = open();
    assert_ne!(fresh, stale);
    assert_eq!(server.send("GET", &fresh, &arriving, "").status, 200);
    assert_eq!(server.send("GET", &fresh, &arriving, "").status, 403);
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
    let second = world.run(&["serve", "--port", "0"]);
    assert!(!second.status.success());
    assert!(
        String::from_utf8_lossy(&second.stderr)
            .contains("another switchboard process has the database open")
    );
    // Without daemon discovery metadata, `dump` reports the database lock too.
    fs::remove_file(world.path("state/daemon.json")).unwrap();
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

    // Files every session touches in passing relate nothing.
    let housekeeping = [
        writes("a1", "c1", "README.md"),
        writes("a2", "c2", "flake.nix"),
        writes("a3", "c3", "Cargo.lock"),
        writes("a4", "c4", "docs/README.md"),
    ];
    world.session("hub1", "H1", &housekeeping);
    world.session("hub2", "H2", &housekeeping);
    world.hold(&["hub1", "hub2"]);
    assert_eq!(related(&world.dump(), "hub1"), []);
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

    // A branch name is reused: a pull request that merged before the session
    // began is not this session's, and one that merged since is.
    let merged = |updated: &str| {
        json!({"data": {"repository": {"pullRequests": {"nodes": [{
            "__typename": "PullRequest", "number": 12, "prState": "MERGED", "isDraft": false,
            "title": "Fix lease", "url": "https://github.com/acme/widgets/pull/12",
            "createdAt": "2025-06-01T00:00:00Z", "updatedAt": updated,
            "author": {"login": "jmq"}}]}}}})
    };
    world.branch("fix-lease", merged("2025-06-02T00:00:00Z"));
    let graph = world.dump();
    assert_eq!(graph["objects"], json!([]));
    assert_eq!(
        related(&graph, "s1"),
        [("s2".to_owned(), vec!["sameBranch".to_owned()])]
    );
    world.branch("fix-lease", merged("2026-01-03T00:00:00Z"));
    assert_eq!(
        edges(&world.dump(), "s1"),
        [pair("#12 Fix lease", "branch")]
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
fn a_history_window_too_long_to_count_is_refused() {
    let world = World::new();
    world.session("s1", "Kept", &[user("u1", "edit the api")]);
    // Past about a hundred million million days the cleaning cutoff wrapped
    // around and every stored row counted as stale.
    let output = world.run(&["dump", "--history-days", "150000000000000"]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("--history-days"), "{stderr}");

    let widest = world.run(&["dump", "--history-days", "36500"]);
    assert!(widest.status.success());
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
    let (_, other_folder) = server.request("GET", "/graph.svg?group=other/repo", &[]);
    assert!(other_folder.contains("No open sessions"));
    assert_eq!(server.request("GET", "/graph.svg?min=bogus", &[]).0, 400);
}

#[test]
fn sessions_are_grouped_by_the_repository_or_folder_they_run_in() {
    let world = World::new();
    world.session("s1", "One", &[user("u1", "hi")]);
    world.session("s2", "Two", &[user("u1", "hi")]);
    // A folder that is not a repository is its own group.
    world.session_with_header(
        "s3",
        "Three",
        json!({"cwd": world.path("scratch")}),
        &[user("u1", "hi")],
    );
    world.hold(&["s1", "s2", "s3"]);

    let graph = world.dump();
    assert_eq!(
        (
            &session(&graph, "s1")["repository"],
            &session(&graph, "s1")["folder"]
        ),
        (&json!("acme/widgets"), &json!("~/proj"))
    );
    assert_eq!(
        (
            &session(&graph, "s3")["repository"],
            &session(&graph, "s3")["folder"]
        ),
        (&Value::Null, &json!("~/scratch"))
    );

    let server = world.serve();
    let (_, drawing) = server.request("GET", "/graph.svg", &[]);
    assert_eq!(drawing.matches(r#"class="folder""#).count(), 2);
    assert!(
        drawing
            .contains(r#">acme/widgets<tspan class="folder-path" dx="8">~/proj · on main</tspan>"#)
    );
    assert!(drawing.contains(r#">~/scratch<tspan"#));
    let (_, one_folder) = server.request("GET", "/graph.svg?group=~%2Fscratch", &[]);
    assert!(one_folder.contains(r#"data-session="s3""#));
    assert!(!one_folder.contains(r#"data-session="s1""#));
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

/// `entry` as the child of the entry with id `parent`.
fn after(parent: &str, mut entry: Value) -> Value {
    entry["parentId"] = json!(parent);
    entry
}

#[test]
fn a_session_opens_to_its_conversation_a_page_at_a_time() {
    let world = World::new();
    world.session(
        "s1",
        "Chatty",
        &[
            user("u1", "first question"),
            after("u1", says("a1", "first answer")),
            after("a1", user("u2", "run the tests")),
            after(
                "u2",
                calls("a2", "c1", "bash", json!({"command": "cargo test"})),
            ),
            after("a2", result("r1", "c1", "bash", "ok")),
            after("r1", says("a3", "They pass.")),
        ],
    );
    world.hold(&["s1"]);
    let server = world.serve();
    server.wait_for(|graph| graph["sessions"].as_array().is_some_and(|s| s.len() == 1));

    let latest = server.get("/api/sessions/s1/conversation?limit=2");
    assert_eq!(latest["turns"][0]["text"], "run the tests");
    assert_eq!(
        latest["turns"][1]["steps"],
        json!([
            {"kind": "tool", "name": "bash", "intent": null, "detail": "cargo test",
             "result": "ok", "failed": false},
            {"kind": "text", "text": "They pass.", "truncated": false},
        ])
    );
    let cursor = latest["earlier"].as_str().unwrap();
    let earlier = server.get(&format!("/api/sessions/s1/conversation?before={cursor}"));
    assert_eq!(earlier["turns"][0]["text"], "first question");
    assert_eq!(earlier["turns"][1]["steps"][0]["text"], "first answer");
    assert_eq!(earlier["earlier"], Value::Null);

    assert_eq!(
        server
            .request("GET", "/api/sessions/nope/conversation", &[])
            .0,
        404
    );
}

#[test]
fn what_is_typed_on_the_page_reaches_the_session_only_through_its_extension() {
    let world = World::new();
    world.session("s1", "One", &[user("u1", "hi")]);
    world.hold(&["s1"]);
    let server = world.serve();
    let prompt = |text: &str| server.post("/api/sessions/s1/prompt", json!({"text": text}));

    // A session without the extension can be read but not answered.
    assert_eq!(prompt("go").0, 409);

    let mut extension = world.extension();
    extension.say(json!({"type": "hello", "session": "s1", "working": false}));
    let mut events = server.events();
    events.next("links", |links| {
        *links == json!([{"session": "s1", "working": false}])
    });

    std::thread::scope(|scope| {
        // The session says it took the message, and the page is told so.
        // The message's id travels with it, so a resend can be recognised.
        let sent = scope.spawn(|| {
            let body = json!({"text": "run the tests", "id": "msg-1"});
            server.post("/api/sessions/s1/prompt", body)
        });
        let command = extension.answer(json!({"ok": true}));
        assert_eq!(
            command,
            json!({"type": "command", "requestId": command["requestId"], "session": "s1",
                   "action": "prompt", "text": "run the tests", "promptId": "msg-1"})
        );
        assert_eq!(sent.join().unwrap().0, 204);

        // The session's reason for not acting reaches the page.
        let sent = scope.spawn(|| prompt("again"));
        extension.answer(json!({"ok": false, "error": "Session no longer connected"}));
        assert_eq!(
            sent.join().unwrap(),
            (502, "Session no longer connected".to_owned())
        );

        let stopped = scope.spawn(|| server.post("/api/sessions/s1/abort", json!({})));
        let command = extension.answer(json!({"ok": true}));
        assert_eq!(command["action"], "abort");
        assert_eq!(stopped.join().unwrap().0, 204);
    });

    // Nothing is sent for an empty message, an overlong one, a message id
    // that is not a plain name, or a session that is not listed.
    assert_eq!(prompt("  \n").0, 400);
    assert_eq!(prompt(&"x".repeat(32_001)).0, 400);
    let odd = json!({"text": "go", "id": "../1"});
    assert_eq!(server.post("/api/sessions/s1/prompt", odd).0, 400);
    let elsewhere = server.post("/api/sessions/nope/prompt", json!({"text": "go"}));
    assert_eq!(elsewhere.0, 404);

    // A terminal that closes after taking a command, without saying what it
    // did, may have acted: the page must not be told the message was unsent.
    std::thread::scope(|scope| {
        let sent = scope.spawn(|| prompt("one last thing"));
        extension.hear();
        drop(extension);
        assert_eq!(sent.join().unwrap().0, 504);
    });
    // The closed terminal's session is off the list, and nothing more is sent.
    events.next("links", |links| *links == json!([]));
    assert_eq!(prompt("go").0, 409);
}

#[test]
fn slash_commands_typed_for_a_terminal_session_become_controls_or_are_refused() {
    let world = World::new();
    world.session("s1", "One", &[user("u1", "hi")]);
    world.hold(&["s1"]);
    let server = world.serve();
    let mut extension = world.extension();
    extension.say(json!({"type": "hello", "session": "s1", "working": false,
                         "modes": {"plan": "active", "goal": "inactive"}}));
    extension.say(json!({"type": "catalog",
                         "commands": [{"name": "suggest", "source": "prompt"}],
                         "magicWords": [{"word": "ultrathink", "hue": [0, 330]}]}));
    let mut events = server.events();
    events.next("links", |links| links[0]["modes"]["plan"] == "active");
    let say = |text: &str| {
        let bearer = format!("Bearer {}", server.token);
        let body = json!({"type": "sessionPrompt", "session": "s1", "text": text});
        let reply = server.send(
            "POST",
            "/api/actions",
            &[("Authorization", bearer.as_str())],
            &body.to_string(),
        );
        let body: Value = serde_json::from_str(&reply.body).unwrap_or_default();
        (reply.status, body)
    };

    std::thread::scope(|scope| {
        // omp's extension API would send `/compact` to the model as text, so
        // Switchboard has the terminal compact, focused on the words typed:
        // a mention stays as typed rather than becoming its context.
        let sent = scope.spawn(|| say("/compact keep @session:s1 notes"));
        let command = extension.answer(json!({"ok": true}));
        assert_eq!(command["action"], "control");
        assert_eq!(
            command["control"],
            json!({"kind": "compact", "instructions": "keep @session:s1 notes"})
        );
        assert_eq!(sent.join().unwrap().0, 200);

        // Plan mode is on, so `/plan` turns it off.
        let sent = scope.spawn(|| say("/plan"));
        let command = extension.answer(json!({"ok": true}));
        assert_eq!(
            command["control"],
            json!({"kind": "mode", "mode": "plan", "op": "exit"})
        );
        assert_eq!(sent.join().unwrap().0, 200);

        // A message that starts with a path is a message.
        let sent = scope.spawn(|| say("/etc/hosts is wrong"));
        let command = extension.answer(json!({"ok": true}));
        assert_eq!(command["action"], "prompt");
        assert_eq!(command["text"], "/etc/hosts is wrong");
        assert_eq!(sent.join().unwrap().0, 200);
    });

    // A command the session knows that only its terminal can run is not
    // sent: the page is told so, and offers to paste it there.
    let (status, body) = say("/suggest pr");
    assert_eq!(status, 409);
    assert_eq!(body["code"], "terminalOnly");
    assert_eq!(body["command"], "suggest");
    // This world's omp cannot list its commands, so any other `/word` may
    // be one of its built-ins, and is not sent to the model as text either.
    let (status, body) = say("/context");
    assert_eq!((status, &body["code"]), (409, &json!("terminalOnly")));
    // A command Switchboard carries out, missing what it needs, or in a
    // form only the terminal offers (a picker, a compaction method).
    assert_eq!(say("/effort huge").0, 400);
    assert_eq!(say("/effort").0, 409);
    assert_eq!(say("/compact soft").0, 409);

    // The page learns who runs each command, and the user's magic words.
    let catalog = server.get("/api/sessions/s1/commands");
    let runs = |name: &str| {
        catalog["commands"]
            .as_array()
            .unwrap()
            .iter()
            .find(|command| command["name"] == name)
            .map(|command| command["runs"].clone())
    };
    assert_eq!(runs("compact"), Some(json!("switchboard")));
    assert_eq!(runs("suggest"), Some(json!("terminal")));
    let words = server.get("/api/magic-words");
    assert_eq!(words["magicWords"][0]["word"], "ultrathink");

    // Pasting goes to the terminal's composer as a control, under the id the
    // page gave it, so a retry after an unknown outcome pastes once.
    std::thread::scope(|scope| {
        let sent = scope.spawn(|| {
            server.post(
                "/api/sessions/s1/control",
                json!({"kind": "paste", "text": "/suggest pr", "id": "paste-1"}),
            )
        });
        let command = extension.answer(json!({"ok": true}));
        assert_eq!(
            command["control"],
            json!({"kind": "paste", "text": "/suggest pr"})
        );
        assert_eq!(command["promptId"], "paste-1");
        assert_eq!(sent.join().unwrap().0, 204);
    });
    let malformed = server.post("/api/sessions/s1/control", json!({"kind": "reboot"}));
    assert_eq!(malformed.0, 400);
}

#[test]
fn a_terminal_session_runs_omps_commands_by_their_aliases_and_sends_other_words_as_text() {
    let world = World::new();
    world.session("s1", "One", &[user("u1", "hi")]);
    world.hold(&["s1"]);
    // This omp lists its commands when asked in RPC mode.
    let listed = json!({"type": "response", "id": "switchboard-commands", "success": true,
    "data": {"commands": [
        {"name": "model", "aliases": ["models"], "source": "builtin"},
        {"name": "context", "source": "builtin"},
    ]}});
    world.program(
        "omp",
        &format!(
            "#!/bin/sh\ncase \"$*\" in\n*lease*) exec cat '{}' ;;\n*'--mode rpc'*) cat >/dev/null; printf '%s\\n' '{listed}' ;;\n*) exit 3 ;;\nesac\n",
            world.path("lease.json").display()
        ),
    );
    let server = world.serve();
    let mut extension = world.extension();
    extension.say(json!({"type": "hello", "session": "s1", "working": false}));
    let mut events = server.events();
    events.next("links", |links| links[0]["session"] == "s1");
    let prompt = |text: &str| server.post("/api/sessions/s1/prompt", json!({"text": text}));

    std::thread::scope(|scope| {
        // omp's `/models` is its `/model`, which Switchboard carries out.
        let sent = scope.spawn(|| prompt("/models anthropic/claude-opus-5"));
        let command = extension.answer(json!({"ok": true}));
        assert_eq!(
            command["control"],
            json!({"kind": "setModel", "model": "anthropic/claude-opus-5"})
        );
        assert_eq!(sent.join().unwrap().0, 204);

        // omp listed its commands, so a word it does not have is a message.
        let sent = scope.spawn(|| prompt("/notacommand look at this"));
        let command = extension.answer(json!({"ok": true}));
        assert_eq!(command["action"], "prompt");
        assert_eq!(command["text"], "/notacommand look at this");
        assert_eq!(sent.join().unwrap().0, 204);
    });

    // One of omp's own runs only in the terminal.
    let (status, why) = prompt("/context");
    assert_eq!(status, 409);
    assert_eq!(why, "/context runs only in the session's terminal");

    let catalog = server.get("/api/sessions/s1/commands");
    let model = catalog["commands"]
        .as_array()
        .unwrap()
        .iter()
        .find(|command| command["name"] == "model")
        .unwrap();
    assert_eq!(
        (&model["runs"], &model["aliases"]),
        (&json!("switchboard"), &json!(["models"]))
    );
}

#[test]
fn a_session_shows_its_unfinished_text_and_says_when_its_transcript_changed() {
    let world = World::new();
    let path = world.session("s1", "One", &[user("u1", "hi")]);
    world.hold(&["s1"]);
    let server = world.serve();
    let mut events = server.events();
    let mut extension = world.extension();
    extension.say(json!({"type": "hello", "session": "s1", "working": true}));
    events.next("links", |links| {
        *links == json!([{"session": "s1", "working": true}])
    });

    extension.say(json!({"type": "partial", "text": "Looking at"}));
    assert_eq!(
        events.next("partial", |_| true),
        json!({"session": "s1", "text": "Looking at"})
    );

    // The daemon looks at session files once an hour here; the session's
    // word that it changed is what brings the new entry in.
    append_lines(
        &path,
        &[user("u2", "see https://github.com/acme/widgets/issues/5")],
    );
    extension.say(json!({"type": "changed"}));
    server.wait_for(|graph| graph["objects"].as_array().is_some_and(|o| o.len() == 1));

    // A frame that is not part of the protocol ends the connection.
    extension.say(json!({"type": "hello", "session": "../x", "working": false}));
    events.next("links", |links| *links == json!([]));
}

fn recap(id: &str, at: &str, text: &str) -> Value {
    json!({"type": "model_usage", "id": id, "purpose": "recap", "timestamp": at,
           "completion": {"reply": text}})
}

fn session<'a>(graph: &'a Value, id: &str) -> &'a Value {
    graph["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == id)
        .unwrap_or_else(|| panic!("session {id} is not in the graph"))
}

#[test]
fn what_the_model_wrote_about_a_session_is_deleted_with_the_session() {
    let world = World::new();
    let path = world.session_path("bare");
    let lines = [
        json!({"type": "session", "version": 3, "id": "bare", "cwd": world.path("proj")}),
        user("u1", "why does the staging deploy fail?"),
        says("a1", "Looking at the migration step."),
    ];
    write_lines(&path, &lines);
    // A second session stays throughout so `clean` sees listed sessions.
    world.session(
        "fresh",
        "Fresh",
        &[
            user("u1", "hi"),
            says("a1", "done"),
            recap("m1", "2026-01-01T00:05:00.000Z", "All done."),
        ],
    );
    world.hold(&["bare", "fresh"]);
    world.model(
        "session-summary",
        "```json\n{\"name\": \"Staging deploy failure\", \"shortSummary\": \"Investigating staging deploy\", \"summary\": \"Finding why the deploy fails.\"}\n```",
    );

    // Each live session gets a model short summary once and keeps it between runs.
    world.dump();
    world.dump();
    assert_eq!(world.asked("session-summary"), 2);

    // Deleting `bare` deletes only `bare`'s summary: when `bare` comes back
    // with the same content it is asked about again while `fresh` is not.
    fs::remove_file(&path).unwrap();
    world.dump();
    write_lines(&path, &lines);
    let graph = world.dump();
    assert_eq!(world.asked("session-summary"), 3);
    assert_eq!(session(&graph, "bare")["title"], "Staging deploy failure");
    assert_eq!(
        session(&graph, "bare")["shortSummary"],
        "Investigating staging deploy"
    );
}

#[test]
fn the_model_writes_short_summaries_for_every_live_session_and_strips_topic_tags() {
    let world = World::new();
    // No omp title and no recap: the model writes title, shortSummary, and summary.
    write_lines(
        &world.session_path("bare"),
        &[
            json!({"type": "session", "version": 3, "id": "bare", "cwd": world.path("proj")}),
            user("u1", "why does the staging deploy fail?"),
            says("a1", "Looking at the migration step."),
        ],
    );
    // An omp `TAG: Title` session with a fresh recap: `GEMINI:` is split out as
    // `topic: "gemini"`, the recap stays as `summary`, and the model still
    // provides `shortSummary`.
    world.session(
        "fresh",
        "󰐣 GEMINI: Fix Gemini dmg hash mismatch",
        &[
            user("u1", "hi"),
            says("a1", "done"),
            recap("m1", "2026-01-01T00:05:00.000Z", "All done."),
        ],
    );
    // An omp title whose recap predates the latest prompt.
    world.session(
        "stale",
        "GRAPH: Stale",
        &[
            recap("m1", "2026-01-01T00:00:30.000Z", "Old news."),
            user("u1", "now do the next part"),
        ],
    );
    world.hold(&["bare", "fresh", "stale"]);
    world.model(
        "session-summary",
        "```json\n{\"name\": \"Staging deploy failure\", \"shortSummary\": \"Checking migration step\", \"summary\": \"Finding why the deploy fails.\"}\n```",
    );

    let graph = world.dump();
    let bare = session(&graph, "bare");
    assert_eq!(
        (&bare["title"], &bare["titleOrigin"]),
        (&json!("Staging deploy failure"), &json!("model"))
    );
    assert_eq!(bare["shortSummary"], "Checking migration step");
    assert_eq!(
        bare["summary"],
        json!({"text": "Finding why the deploy fails.", "origin": "model", "stale": false})
    );
    let fresh = session(&graph, "fresh");
    assert_eq!(
        (&fresh["title"], &fresh["titleOrigin"], &fresh["topic"]),
        (
            &json!("Fix Gemini dmg hash mismatch"),
            &json!("omp"),
            &json!("gemini")
        )
    );
    assert_eq!(fresh["shortSummary"], "Checking migration step");
    assert_eq!(
        fresh["summary"],
        json!({"text": "All done.", "origin": "recap", "stale": false})
    );
    let stale = session(&graph, "stale");
    assert_eq!(
        (&stale["title"], &stale["titleOrigin"], &stale["topic"]),
        (&json!("Stale"), &json!("omp"), &json!("graph"))
    );
    assert_eq!(stale["shortSummary"], "Checking migration step");
    assert_eq!(stale["summary"]["origin"], "model");
    assert_eq!(world.asked("session-summary"), 3);

    // The same questions are not asked twice, and history asks none at all.
    world.dump();
    world.hold(&[]);
    let history = world.dump_with(&["--history"]);
    assert_eq!(session(&history, "bare")["title"], "Staging deploy failure");
    assert_eq!(world.asked("session-summary"), 3);

    // A new prompt changes the question.
    world.hold(&["bare", "fresh", "stale"]);
    append_lines(
        &world.session_path("bare"),
        &[user("u2", "and the rollback?")],
    );
    world.dump();
    assert_eq!(world.asked("session-summary"), 4);
}

#[test]
fn a_reply_of_the_wrong_shape_changes_nothing_and_is_not_asked_for_again() {
    let world = World::new();
    write_lines(
        &world.session_path("bare"),
        &[
            json!({"type": "session", "version": 3, "id": "bare", "cwd": world.path("proj")}),
            user("u1", "why does the staging deploy fail?"),
        ],
    );
    world.hold(&["bare"]);
    world.model("session-summary", "I'm sorry, I can't help with that.");

    for _ in 0..2 {
        let graph = world.dump();
        let bare = session(&graph, "bare");
        assert_eq!(bare["title"], "why does the staging deploy fail?");
        assert_eq!(bare["titleOrigin"], "prompt");
        assert_eq!(bare["summary"], Value::Null);
    }
    assert_eq!(world.asked("session-summary"), 1);
}

#[test]
fn a_model_that_cannot_be_reached_does_not_stop_the_graph() {
    let world = World::new();
    world.session(
        "s1",
        "One",
        &[user("u1", "https://github.com/acme/widgets/issues/1")],
    );
    world.hold(&["s1"]);
    world.model("session-summary", "{}");
    fs::remove_file(world.path("model-session-summary")).unwrap();

    let graph = world.dump();
    assert_eq!(session(&graph, "s1")["title"], "One");
    assert_eq!(edges(&graph, "s1"), [pair("acme/widgets#1", "pasted")]);
}

#[test]
fn the_model_compiles_sessions_into_named_projects_and_relations() {
    let world = World::new();
    for id in ["a1", "b1", "c1"] {
        world.session(
            id,
            &format!("Session {id}"),
            &[user("u1", "hi"), says("a1", "ok")],
        );
    }
    world.hold(&["a1", "b1", "c1"]);
    world.model(
        "project-compile",
        r#"{"projects": [
            {"title": "Lease work", "summary": "Fixes worktree leases. Two sessions running.", "sessions": ["s1", "s3"], "prs": []},
            {"title": "Alone", "summary": "Standalone session on b1.", "sessions": ["s2"], "prs": []}
        ]}"#,
    );

    let graph = world.dump();
    let projects = graph["projects"].as_array().unwrap();
    let lease = projects
        .iter()
        .find(|p| p["name"] == "Lease work")
        .expect("compiled Lease work project");
    let mut lease_sessions: Vec<&str> = lease["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    lease_sessions.sort_unstable();
    assert_eq!(lease_sessions, ["a1", "c1"]);
    assert_eq!(
        lease["summary"],
        "Fixes worktree leases. Two sessions running."
    );
    assert_eq!(lease["inferred"], true);
    let alone = projects
        .iter()
        .find(|p| p["name"] == "Alone")
        .expect("single-session project is kept");
    assert_eq!(alone["sessions"], json!(["b1"]));

    assert_eq!(session(&graph, "a1")["project"], "Lease work");
    assert_eq!(session(&graph, "b1")["project"], "Alone");
    assert_eq!(
        related(&graph, "a1"),
        [("c1".to_owned(), vec!["project".to_owned()])]
    );
    assert_eq!(related(&graph, "b1"), []);
    // The question names the sessions, uses the default project model, and is
    // asked once.
    let log = fs::read_to_string(world.path("model.log")).unwrap();
    assert!(log.contains("s1 | Session a1 | idle | repo acme/widgets"));
    let runs = world.asked_with("project-compile");
    assert_eq!(runs.len(), 1);
    assert!(
        runs[0]
            .windows(2)
            .any(|w| w == ["--model", "anthropic/claude-sonnet-5-6:low"]),
        "expected default Sonnet 5.6 project model, got {:?}",
        runs[0]
    );
    world.dump();
    assert_eq!(world.asked("project-compile"), 1);

    // The drawing joins the members with an arc that says why.
    let server = world.serve();
    let (_, drawing) = server.request("GET", "/graph.svg", &[]);
    assert_eq!(drawing.matches(r#"class="rel""#).count(), 1);
    assert!(drawing.contains("Related: same project: Lease work (inferred)"));
    assert!(!drawing.contains(r#"data-other="b1""#));
}

#[test]
fn a_grouping_that_names_an_unknown_session_is_discarded_while_duplicates_keep_first() {
    let world = World::new();
    world.session("a1", "A", &[user("u1", "hi")]);
    world.session("b1", "B", &[user("u1", "hi")]);
    world.hold(&["a1", "b1"]);
    world.model(
        "project-compile",
        r#"{"projects": [{"title": "X", "summary": "Bad alias.", "sessions": ["s1", "s7"]}]}"#,
    );
    let graph = world.dump();
    // Unusable reply falls back cleanly to non-inferred deterministic projects
    // and relates nothing.
    assert!(
        graph["projects"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["inferred"] == false)
    );
    assert_eq!(related(&graph, "a1"), []);

    let world = World::new();
    world.session("a1", "A", &[user("u1", "hi")]);
    world.session("b1", "B", &[user("u1", "hi")]);
    world.hold(&["a1", "b1"]);
    world.model(
        "project-compile",
        r#"{"projects": [{"title": "X", "summary": "Shared goal.", "sessions": ["s1", "s2"]}, {"title": "Y", "summary": "Dup.", "sessions": ["s2", "s1"]}]}"#,
    );
    let graph = world.dump();
    let projects = graph["projects"].as_array().unwrap();
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0]["name"], "X");
    assert_eq!(projects[0]["summary"], "Shared goal.");
    // Members are listed most recently modified first, which depends on when
    // the files were written.
    let mut members: Vec<&str> = projects[0]["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    members.sort_unstable();
    assert_eq!(members, ["a1", "b1"]);
    assert_eq!(session(&graph, "a1")["project"], "X");
}

/// The labels of the objects a session is about, in the order it lists them.
fn mains(graph: &Value, id: &str) -> Vec<String> {
    session(graph, id)["objects"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|edge| edge["main"] == true)
        .map(|edge| {
            let object = graph["objects"]
                .as_array()
                .unwrap()
                .iter()
                .find(|object| object["id"] == edge["object"])
                .unwrap();
            object["label"].as_str().unwrap().to_owned()
        })
        .collect()
}

/// A session that reviews one pull request, looks two others up, and opens
/// one of its own.
fn review_session(world: &World, more: &[Value]) {
    let mut entries = vec![
        user(
            "u1",
            "review https://github.com/acme/widgets/pull/7 against the cache design",
        ),
        calls("a1", "c1", "read", json!({"path": "pr://3"})),
        result("r1", "c1", "read", "diff"),
        calls("a2", "c2", "read", json!({"path": "pr://4"})),
        result("r2", "c2", "read", "diff"),
        calls(
            "a3",
            "c3",
            "bash",
            json!({"command": "gh pr create --fill"}),
        ),
        result(
            "r3",
            "c3",
            "bash",
            "https://github.com/acme/widgets/pull/12\n",
        ),
    ];
    entries.extend_from_slice(more);
    world.session("s1", "Review the cache", &entries);
    world.hold(&["s1"]);
}

#[test]
fn the_model_says_which_linked_objects_a_session_is_about() {
    let world = World::new();
    review_session(&world, &[]);
    world.model("session-objects", r#"{"main": ["o2"]}"#);

    let graph = world.dump();
    // The question names the objects, strongest evidence first, and says
    // what the evidence is; the reply picks by those names.
    let log = fs::read_to_string(world.path("model.log")).unwrap();
    for offered in [
        "o1 | pull request acme/widgets#12 | created by the session",
        "o2 | pull request acme/widgets#7 | pasted by the user",
        "o3 | pull request acme/widgets#3 | viewed by the session",
        "o4 | pull request acme/widgets#4 | viewed by the session",
    ] {
        assert!(log.contains(offered), "{offered} is not in:\n{log}");
    }
    assert_eq!(mains(&graph, "s1"), ["acme/widgets#7"]);
    // Every link is still there as evidence, the main one first.
    assert_eq!(
        edges(&graph, "s1"),
        [
            pair("acme/widgets#12", "created"),
            pair("acme/widgets#3", "viewed"),
            pair("acme/widgets#4", "viewed"),
            pair("acme/widgets#7", "pasted"),
        ]
    );
    assert_eq!(session(&graph, "s1")["objects"][0]["kind"], "pasted");

    // What a session is about moves with what it links, not with each
    // prompt: the question is put again only for another set of objects.
    review_session(&world, &[user("u2", "and check the tests")]);
    assert_eq!(mains(&world.dump(), "s1"), ["acme/widgets#7"]);
    assert_eq!(world.asked("session-objects"), 1);
    review_session(
        &world,
        &[
            user("u2", "and check the tests"),
            calls("a4", "c4", "read", json!({"path": "pr://5"})),
            result("r4", "c4", "read", "diff"),
        ],
    );
    world.dump();
    assert_eq!(world.asked("session-objects"), 2);
}

#[test]
fn without_the_models_word_the_strongest_evidence_says_what_a_session_is_about() {
    // No model.
    let world = World::new();
    review_session(&world, &[]);
    assert_eq!(mains(&world.dump(), "s1"), ["acme/widgets#12"]);
    assert_eq!(world.asked("session-objects"), 0);

    // A reply that picks an object that was not offered, gives a number
    // that may be a pull request's own, or says nothing about objects,
    // decides nothing.
    for reply in [
        r#"{"main": ["o5"]}"#,
        r#"{"main": [12]}"#,
        r#"{"main": "the first"}"#,
        "none",
    ] {
        let world = World::new();
        review_session(&world, &[]);
        world.model("session-objects", reply);
        assert_eq!(mains(&world.dump(), "s1"), ["acme/widgets#12"], "{reply}");
    }

    // The model may find that a session is about none of them.
    let world = World::new();
    review_session(&world, &[]);
    world.model("session-objects", r#"{"main": []}"#);
    assert_eq!(mains(&world.dump(), "s1"), [] as [&str; 0]);

    // One linked object leaves nothing to choose, so nothing is asked.
    let world = World::new();
    world.session(
        "s1",
        "Look",
        &[
            user("u1", "what does it change?"),
            calls("a1", "c1", "read", json!({"path": "pr://3"})),
            result("r1", "c1", "read", "diff"),
            says("a2", "It is like https://github.com/acme/widgets/pull/9."),
        ],
    );
    world.hold(&["s1"]);
    world.model("session-objects", r#"{"main": []}"#);
    let graph = world.dump();
    assert_eq!(mains(&graph, "s1"), ["acme/widgets#3"]);
    assert_eq!(world.asked("session-objects"), 0);
    // An object that is only mentioned is never what a session is about.
    assert_eq!(
        edges(&graph, "s1"),
        [
            pair("acme/widgets#3", "viewed"),
            pair("acme/widgets#9", "mentioned"),
        ]
    );
}

#[test]
fn a_workstream_lists_the_objects_its_sessions_are_about() {
    let world = World::new();
    review_session(&world, &[]);
    world.session(
        "s2",
        "Cache tests",
        &[
            user("u1", "test https://github.com/acme/widgets/pull/12"),
            calls("a1", "c1", "read", json!({"path": "pr://3"})),
            result("r1", "c1", "read", "diff"),
        ],
    );
    world.hold(&["s1", "s2"]);
    world.model(
        "project-compile",
        r#"{"projects": [{"title": "Cache", "summary": "Two sessions updating cache behavior.", "sessions": ["s1", "s2"], "prs": []}]}"#,
    );

    let graph = world.dump();
    let stream = &graph["workstreams"][0];
    assert_eq!(stream["name"], "Cache");
    let listed: Vec<&str> = stream["objects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| {
            let object = graph["objects"]
                .as_array()
                .unwrap()
                .iter()
                .find(|object| object["id"] == *id)
                .unwrap();
            object["label"].as_str().unwrap()
        })
        .collect();
    // Both sessions are about #12. The pull requests they only looked at
    // stay with the sessions.
    assert_eq!(listed, ["acme/widgets#12"]);
}

#[test]
fn an_object_the_user_pinned_is_always_what_the_session_is_about() {
    let world = World::new();
    review_session(&world, &[]);
    // The model finds the session to be about none of the others.
    world.model("session-objects", r#"{"main": []}"#);
    let server = world.serve();
    let pin = world.run(&["act", "pin", "s1", "https://github.com/acme/widgets/pull/4"]);
    assert!(pin.status.success(), "{pin:?}");

    let graph = server.wait_for(|graph| mains(graph, "s1") == ["acme/widgets#4"]);
    assert!(edges(&graph, "s1").contains(&pair("acme/widgets#4", "pinned")));
}

/// A session whose agent works on a pull request through git. It never runs
/// `gh` on it, so the pull request is only named in what the agent says.
fn git_only_session(world: &World, header: Value) {
    world.session_with_header(
        "s1",
        "Fix the foreign keys",
        header,
        &[
            user("u1", "rebase the foreign key work and fix the review notes"),
            calls("a1", "c1", "read", json!({"path": "pr://3"})),
            result("r1", "c1", "read", "diff"),
            says(
                "a2",
                "Rebased https://github.com/acme/widgets/pull/21 onto main, \
                 as https://github.com/other/place/pull/9 does.",
            ),
            says(
                "a3",
                "Pushed the fix to https://github.com/acme/widgets/pull/21. \
                 https://github.com/other/place/pull/9 has the same fix.",
            ),
            says(
                "a4",
                "https://github.com/acme/widgets/pull/21 is green; see also \
                 https://github.com/acme/widgets/pull/22 and \
                 https://github.com/other/place/pull/9.",
            ),
        ],
    );
    world.hold(&["s1"]);
}

#[test]
fn an_object_a_session_keeps_naming_can_be_what_it_is_about() {
    let world = World::new();
    git_only_session(&world, json!({}));
    world.github(json!({"data": {"r0": {"t21": {
        "__typename": "PullRequest", "number": 21, "prState": "OPEN", "isDraft": false,
        "title": "Enforce foreign keys",
        "url": "https://github.com/acme/widgets/pull/21",
        "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-02T00:00:00Z",
        "author": {"login": "jmq"}}}}}));
    world.model("session-objects", r#"{"main": ["o2"]}"#);

    let graph = world.dump();
    // Named three times, the pull request is put to the model beside the one
    // the session looked at, and is looked up so that the question can give
    // its title. One named once is not, and neither is one in a repository
    // the session does not work in, however often it is named.
    let log = fs::read_to_string(world.path("model.log")).unwrap();
    let offered = "o2 | pull request #21 Enforce foreign keys (open) | \
                   mentioned in session output, 3 times";
    assert!(log.contains(offered), "{log}");
    assert!(!log.contains("widgets#22"), "{log}");
    assert!(!log.contains("other/place#9"), "{log}");
    assert_eq!(mains(&graph, "s1"), ["#21 Enforce foreign keys"]);

    // Only the model can say so: a mention is never evidence enough.
    let world = World::new();
    git_only_session(&world, json!({}));
    assert_eq!(mains(&world.dump(), "s1"), ["acme/widgets#3"]);

    // A session whose directory is gone works in no known repository, so
    // nothing it names is put to the model.
    let world = World::new();
    git_only_session(&world, json!({"cwd": world.path("gone")}));
    world.model("session-objects", r#"{"main": ["o1"]}"#);
    assert_eq!(mains(&world.dump(), "s1"), [] as [&str; 0]);
    assert_eq!(world.asked("session-objects"), 0);
}

#[test]
fn what_a_session_is_about_stands_while_the_model_is_asked_again() {
    let world = World::new();
    review_session(&world, &[]);
    world.model("session-objects", "{}");
    // The model answers the first question at once. The one that offers
    // pull request 5 waits until the test lets it go.
    world.program(
        "omp",
        &format!(
            "#!/bin/sh\ncase \"$*\" in\n*lease*) exec cat '{lease}' ;;\nesac\nprompt=$(cat)\n\
             case \"$prompt\" in\n\
             *'Task: session-objects'*'widgets#5'*)\n\
             while [ ! -e '{gate}' ]; do sleep 0.05; done\n\
             echo '{{\"main\": [\"o1\"]}}' ;;\n\
             *'Task: session-objects'*) echo '{{\"main\": [\"o2\"]}}' ;;\n\
             *'Task: project-compile'*) echo '{{\"projects\": []}}' ;;\n\
             *) echo '{{}}' ;;\nesac\n",
            lease = world.path("lease.json").display(),
            gate = world.path("gate").display(),
        ),
    );
    let server = world.serve();
    server.wait_for(|graph| mains(graph, "s1") == ["acme/widgets#7"]);

    // The session looks at another pull request, and its extension tells
    // the daemon to look again. The question is a new one.
    review_session(
        &world,
        &[
            calls("a4", "c4", "read", json!({"path": "pr://5"})),
            result("r4", "c4", "read", "diff"),
        ],
    );
    let mut extension = world.extension();
    extension.say(json!({"type": "hello", "session": "s1", "working": false}));
    extension.say(json!({"type": "changed"}));
    let waiting =
        server.wait_for(|graph| edges(graph, "s1").contains(&pair("acme/widgets#5", "viewed")));
    // Until the model answers it, the session is about what it was about,
    // not about what the evidence alone would say: pull request 12.
    assert_eq!(mains(&waiting, "s1"), ["acme/widgets#7"]);

    fs::write(world.path("gate"), "").unwrap();
    server.wait_for(|graph| mains(graph, "s1") == ["acme/widgets#12"]);
}

const THREAD: &str = "Ana  10:42 AM\n\
    the deploy to staging is failing on the migration step\n\
    Ben  10:43 AM\n\
    which migration? the one that adds the index?";

const THREAD_REPLY: &str = r#"{"slackThread": true, "title": "Staging deploy fails on migration", "participants": ["Ana", "Ben"], "channel": "deploys", "firstLine": 2, "lastLine": 5}"#;

#[test]
fn a_pasted_slack_thread_is_one_inferred_object_for_every_session_that_pasted_it() {
    let world = World::new();
    world.session(
        "s1",
        "One",
        &[user(
            "u1",
            &format!("can you look at this?\n{THREAD}\nthanks"),
        )],
    );
    world.session(
        "s2",
        "Two",
        &[user("u1", &format!("same problem here:\n{THREAD}"))],
    );
    // Times in a log line or a file position are not a chat thread.
    world.session(
        "s3",
        "Three",
        &[user(
            "u1",
            "12:30:05 INFO started\n12:30:06 INFO ready\nsrc/main.rs:12:30",
        )],
    );
    world.hold(&["s1", "s2", "s3"]);
    world.model("slack-thread", THREAD_REPLY);
    let server = world.serve();

    // The two paste questions are answered one after the other.
    let graph = server.wait_for(|graph| {
        ["s1", "s2"]
            .iter()
            .all(|id| session(graph, id)["objects"].as_array().unwrap().len() == 1)
    });
    assert_eq!(
        graph["objects"],
        json!([{"id": graph["objects"][0]["id"], "kind": "slackThread", "label": "Staging deploy fails on migration",
                "url": null, "state": "unknown", "inferred": true}])
    );
    assert_eq!(
        edges(&graph, "s1"),
        [pair("Staging deploy fails on migration", "pasted")]
    );
    assert_eq!(
        related(&graph, "s1"),
        [("s2".to_owned(), vec!["sharedObject".to_owned()])]
    );
    assert_eq!(session(&graph, "s3")["objects"], json!([]));
    assert_eq!(world.asked("slack-thread"), 2);

    let id = graph["objects"][0]["id"].as_str().unwrap();
    let detail = server.get(&format!("/api/objects/{id}"));
    assert_eq!(detail["titleSource"], "inferred");
    assert_eq!(detail["inference"]["fields"], json!(["identity", "title"]));
    assert_eq!(detail["inference"]["participants"], json!(["Ana", "Ben"]));
    assert_eq!(detail["inference"]["channel"], "deploys");
    assert_eq!(detail["sessions"].as_array().unwrap().len(), 2);
    // The original data is the pasted message itself.
    let original = server.get(&format!("/api/objects/{id}/sightings/0"));
    assert_eq!(
        original["text"],
        json!(format!("can you look at this?\n{THREAD}\nthanks"))
    );

    let (_, drawing) = server.request("GET", "/graph.svg", &[]);
    assert!(drawing.contains(r#"class="node object inferred""#));
}

#[test]
fn a_paste_the_model_rejects_or_misplaces_creates_no_object() {
    for reply in [
        r#"{"slackThread": false}"#,
        r#"{"slackThread": true, "title": "T", "participants": [], "channel": null, "firstLine": 2, "lastLine": 99}"#,
        "not json at all",
    ] {
        let world = World::new();
        world.session("s1", "One", &[user("u1", &format!("look:\n{THREAD}"))]);
        world.hold(&["s1"]);
        world.model("slack-thread", reply);

        let graph = world.dump();
        assert_eq!(graph["objects"], json!([]), "{reply}");
        assert_eq!(world.asked("slack-thread"), 1);
    }
}

#[test]
fn a_slack_link_takes_its_title_from_text_pasted_beside_it_or_from_its_message() {
    let link = "https://acme.slack.com/archives/C0123ABCD/p1773312120000200";

    // The thread is pasted beside its link: one object, the linked one.
    let world = World::new();
    world.session(
        "s1",
        "One",
        &[user("u1", &format!("from {link}:\n{THREAD}"))],
    );
    world.hold(&["s1"]);
    world.model("slack-thread", THREAD_REPLY);
    let graph = world.dump();
    assert_eq!(graph["objects"].as_array().unwrap().len(), 1);
    let object = &graph["objects"][0];
    assert_eq!(object["label"], "Staging deploy fails on migration");
    assert_eq!(
        (&object["url"], &object["inferred"]),
        (&json!(link), &json!(true))
    );
    assert_eq!(world.asked("slack-title"), 0);

    // Only the message describes the thread.
    let world = World::new();
    world.session(
        "s1",
        "One",
        &[user(
            "u1",
            &format!("the billing export bug is discussed in {link}"),
        )],
    );
    world.hold(&["s1"]);
    world.model("slack-title", r#"{"title": "Billing export bug"}"#);
    let graph = world.dump();
    let object = &graph["objects"][0];
    assert_eq!(
        (&object["label"], &object["inferred"]),
        (&json!("Billing export bug"), &json!(true))
    );
    assert_eq!(world.asked("slack-thread"), 0);
    assert!(
        fs::read_to_string(world.path("model.log"))
            .unwrap()
            .contains(link)
    );

    // The message says nothing about it: the key names the thread, and nothing is inferred.
    let world = World::new();
    world.session("s1", "One", &[user("u1", &format!("see {link}"))]);
    world.hold(&["s1"]);
    world.model("slack-title", r#"{"title": null}"#);
    let graph = world.dump();
    let object = &graph["objects"][0];
    assert_eq!(object["label"], "Slack C0123ABCD · 12 Mar 10:42");
    assert_eq!(object["inferred"], false);
}

#[test]
fn worktree_probe_resolves_subdirectory_root_and_uncommitted_files() {
    let world = World::new();
    let sub = world.path("proj/crates/api");
    fs::create_dir_all(&sub).unwrap();
    let status = [
        "# branch.oid abcdef0123456789abcdef0123456789abcdef01",
        "# branch.head feat/worktree",
        "# branch.ab +2 -1",
        "1 .M N... 100644 100644 100644 aaaaaaa bbbbbbb crates/api/src/lib.rs",
        "",
    ]
    .join("\0");
    fs::write(world.path("git-status"), status).unwrap();
    let git_script = format!(
        "#!/bin/sh\ncase \"$*\" in\n\
         *--show-toplevel*) printf '%s\\n' '{}' ;;\n\
         *--porcelain=v2*) exec cat '{}' ;;\n\
         *rev-parse*) exec cat '{}' ;;\n\
         *) exec cat '{}' ;;\n\
         esac\n",
        world.path("proj").display(),
        world.path("git-status").display(),
        world.path("branch").display(),
        world.path("remote").display(),
    );
    world.program("git", &git_script);
    world.session_with_header(
        "s1",
        "Subdir work",
        json!({ "cwd": sub }),
        &[user("u1", "edit api")],
    );
    world.hold(&["s1"]);

    let graph = world.dump_with(&["--no-network"]);
    let s1 = session(&graph, "s1");
    assert_eq!(s1["folder"], "~/proj/crates/api");
    assert_eq!(s1["branch"], "feat/worktree");
    let wt_id = s1["worktree"]["id"].as_str().unwrap();
    assert!(wt_id.starts_with("wt-"), "{wt_id}");
    assert_eq!(
        s1["worktree"],
        json!({
            "id": wt_id,
            "path": world.path("proj"),
            "folder": "~/proj",
            "headOid": "abcdef012345",
            "ahead": 2,
            "behind": 1,
            "dirtyCount": 1,
            "modifiedFiles": ["crates/api/src/lib.rs"],
        })
    );
}

#[test]
fn watching_a_worktree_asks_git_not_to_take_its_index_lock() {
    let world = World::new();
    let calls = world.path("git.calls");
    // A plain `git status` rewrites the index under `index.lock`, which makes
    // a commit the session runs at that moment fail.
    let git_script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >>'{}'\ncase \"$*\" in\n\
         *--show-toplevel*) printf '%s\\n' '{}' ;;\n\
         *rev-parse*) exec cat '{}' ;;\n\
         *status*) printf '# branch.head main\\0' ;;\n\
         *) exec cat '{}' ;;\n\
         esac\n",
        calls.display(),
        world.path("proj").display(),
        world.path("branch").display(),
        world.path("remote").display(),
    );
    world.program("git", &git_script);
    world.session("s1", "Work", &[user("u1", "edit the api")]);
    world.hold(&["s1"]);

    world.dump_with(&["--no-network"]);
    let calls = fs::read_to_string(&calls).unwrap();
    let status: Vec<&str> = calls
        .lines()
        .filter(|call| call.contains(" status "))
        .collect();
    assert!(!status.is_empty(), "{calls}");
    assert!(
        status
            .iter()
            .all(|call| call.contains("--no-optional-locks")),
        "{calls}"
    );
}

#[test]
fn branch_and_object_lookups_share_one_batch_and_surface_checks_and_reviews() {
    let world = World::new();
    let log = world.path("gh.calls");
    let reply = world.path("gh-batch.json");
    fs::write(
        &reply,
        json!({
            "data": {
                "r0": {
                    "t7": {
                        "__typename": "Issue",
                        "number": 7,
                        "issueState": "OPEN",
                        "title": "Track WAL race",
                        "url": "https://github.com/acme/widgets/issues/7"
                    },
                    "b0": {
                        "nodes": [{
                            "__typename": "PullRequest",
                            "number": 12,
                            "prState": "OPEN",
                            "isDraft": false,
                            "title": "Fix WAL race",
                            "url": "https://github.com/acme/widgets/pull/12",
                            "updatedAt": "2026-01-03T00:00:00Z",
                            "headRefName": "fix-wal",
                            "baseRefName": "main",
                            "reviewDecision": "CHANGES_REQUESTED",
                            "mergeStateStatus": "BLOCKED",
                            "reviewThreads": {
                                "totalCount": 1,
                                "nodes": [{
                                    "isResolved": false,
                                    "isOutdated": false,
                                    "comments": { "nodes": [{
                                        "url": "https://github.com/acme/widgets/pull/12#discussion_r77",
                                        "path": "src/wal.rs",
                                        "line": 42,
                                        "bodyText": "Check lock order",
                                        "author": { "login": "ana" }
                                    }] }
                                }]
                            },
                            "commits": {
                                "nodes": [{
                                    "commit": {
                                        "statusCheckRollup": {
                                            "state": "FAILURE",
                                            "contexts": { "nodes": [{
                                                "__typename": "CheckRun",
                                                "name": "test",
                                                "conclusion": "FAILURE",
                                                "status": "COMPLETED",
                                                "detailsUrl": "https://github.com/acme/widgets/actions/runs/9/job/1"
                                            }] }
                                        }
                                    }
                                }]
                            }
                        }]
                    }
                }
            }
        })
        .to_string(),
    )
    .unwrap();
    world.program(
        "gh",
        &format!(
            "#!/bin/sh\nprintf 'call\\n' >>'{}'\nexec cat '{}'\n",
            log.display(),
            reply.display()
        ),
    );
    fs::write(world.path("branch"), "fix-wal\n").unwrap();
    world.session(
        "s1",
        "WAL fix",
        &[user(
            "u1",
            "fixing https://github.com/acme/widgets/issues/7",
        )],
    );
    world.hold(&["s1"]);

    let graph = world.dump();
    let calls = fs::read_to_string(&log).unwrap();
    assert_eq!(calls.lines().count(), 1);
    assert_eq!(
        edges(&graph, "s1"),
        [
            pair("#12 Fix WAL race", "branch"),
            pair("#7 Track WAL race", "pasted"),
        ]
    );
    let pr = graph["objects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["label"] == "#12 Fix WAL race")
        .unwrap();
    assert_eq!(pr["ciState"], "failure");
    assert_eq!(pr["reviewDecision"], "changesRequested");
    assert_eq!(pr["mergeState"], "blocked");
    assert_eq!(pr["unresolvedThreads"], 1);
    assert_eq!(pr["headBranch"], "fix-wal");
    assert_eq!(pr["baseBranch"], "main");
    assert_eq!(pr["anchors"].as_array().unwrap().len(), 2);
}

#[test]
fn review_threads_still_open_are_counted_among_the_newest() {
    let world = World::new();
    // A pull request with 30 review threads, of which the 20 oldest are
    // resolved and the 10 newest are not. Like GitHub, the stand-in returns
    // 20 threads from the end the query asks for.
    let thread = |n: u32, resolved: bool| {
        json!({
            "isResolved": resolved,
            "isOutdated": false,
            "comments": { "nodes": [{
                "url": format!("https://github.com/acme/widgets/pull/42#discussion_r{n}"),
                "path": "src/wal.rs",
                "line": n,
                "bodyText": "Check lock order",
                "author": { "login": "ana" }
            }] }
        })
    };
    let reply = |threads: Vec<Value>| {
        json!({ "data": { "r0": { "t42": {
            "__typename": "PullRequest",
            "number": 42,
            "prState": "OPEN",
            "isDraft": false,
            "title": "Fix WAL race",
            "url": "https://github.com/acme/widgets/pull/42",
            "reviewThreads": { "totalCount": 30, "nodes": threads }
        } } } })
        .to_string()
    };
    let (oldest, newest) = (world.path("gh-oldest.json"), world.path("gh-newest.json"));
    fs::write(&oldest, reply((1..=20).map(|n| thread(n, true)).collect())).unwrap();
    fs::write(
        &newest,
        reply((11..=30).map(|n| thread(n, n <= 20)).collect()),
    )
    .unwrap();
    world.program(
        "gh",
        &format!(
            "#!/bin/sh\ncase \"$*\" in\n*'reviewThreads(last:'*) exec cat '{}' ;;\n\
             *) exec cat '{}' ;;\nesac\n",
            newest.display(),
            oldest.display()
        ),
    );
    world.session(
        "s1",
        "Review",
        &[user("u1", "fixing https://github.com/acme/widgets/pull/42")],
    );
    world.hold(&["s1"]);

    let graph = world.dump();
    let pr = graph["objects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["label"] == "#42 Fix WAL race")
        .unwrap();
    assert_eq!(pr["unresolvedThreads"], 10);
}

#[test]
fn overlaps_flag_shared_active_prs_without_flagging_read_only_views_and_wait_for_summaries() {
    let world = World::new();
    let pr_url = "https://github.com/acme/widgets/pull/42";
    // `s1` and `s2` both pasted PR #42; `s3` only viewed it.
    world.session(
        "s1",
        "Author",
        &[user("u1", &format!("implement {pr_url}"))],
    );
    world.session(
        "s2",
        "Second",
        &[user("u1", &format!("also edit {pr_url}"))],
    );
    world.session(
        "s3",
        "Reader",
        &[
            calls("a1", "c1", "bash", json!({"command": "gh pr view 42"})),
            result("r1", "c1", "bash", pr_url),
        ],
    );
    world.hold(&["s1", "s2", "s3"]);

    let graph = world.dump_with(&["--no-network"]);
    let overlaps = graph["overlaps"].as_array().unwrap();
    assert_eq!(overlaps.len(), 1);
    assert_eq!(overlaps[0]["sessions"], json!(["s1", "s2"]));
    // Both work in the one checkout `proj`, where the pull request is the
    // checkout's: shown, but no collision until they edit the same file.
    assert_eq!(overlaps[0]["severity"], "medium");
    assert_eq!(overlaps[0]["details"][0]["kind"], "sharedPullRequest");
    // Deterministic workstream forms around `s1` and `s2` even with `--no-llm`.
    assert_eq!(graph["workstreams"].as_array().unwrap().len(), 1);
    let mut ws_members: Vec<&str> = graph["workstreams"][0]["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    ws_members.sort_unstable();
    assert_eq!(ws_members, ["s1", "s2"]);
    assert_eq!(graph["workstreams"][0]["overlaps"], 1);

    // When model summaries are enabled, `project-compile` receives the newly
    // written summaries.
    world.model(
        "session-summary",
        r#"{"name": "Fix PR 42", "summary": "Editing the WAL path on PR 42."}"#,
    );
    world.model(
        "project-compile",
        r#"{"projects": [{"title": "WAL PR 42", "summary": "Two sessions editing PR 42.", "sessions": ["s1", "s2"], "prs": []}]}"#,
    );
    let graph = world.dump_with(&["--no-network"]);
    let log = fs::read_to_string(world.path("model.log")).unwrap();
    assert!(log.contains("Editing the WAL path on PR 42."));
    assert_eq!(
        graph["workstreams"][0]["summary"],
        "Two sessions editing PR 42."
    );
}

#[test]
fn sessions_sharing_a_worktree_need_you_only_for_files_both_left_uncommitted() {
    let world = World::new();
    fs::create_dir_all(world.path("proj/src")).unwrap();
    let status = world.path("wt-status.bin");
    fs::write(
        &status,
        "# branch.oid 1111222233334444\0# branch.head main\0\
         1 .M N... 100644 100644 100644 aaaaaaa bbbbbbb src/a.rs\0\
         1 .M N... 100644 100644 100644 aaaaaaa bbbbbbb src/b.rs\0",
    )
    .unwrap();
    world.program(
        "git",
        &format!(
            "#!/bin/sh\n\
             case \"$*\" in\n\
             *--show-toplevel*) printf '%s\\n' \"$2\" ;;\n\
             *remote\\ get-url*) printf 'git@github.com:acme/widgets.git\\n' ;;\n\
             *status*) exec cat '{}' ;;\n\
             *) exit 1 ;;\n\
             esac\n",
            status.display()
        ),
    );
    let a = world.path("proj/src/a.rs");
    let b = world.path("proj/src/b.rs");
    // All three work in `proj` on `main`; `s1` and `s3` both edited `src/a.rs`.
    world.session("s1", "Alpha", &[writes("a1", "c1", a.to_str().unwrap())]);
    world.session("s2", "Bravo", &[writes("a1", "c1", b.to_str().unwrap())]);
    world.session("s3", "Charlie", &[writes("a1", "c1", a.to_str().unwrap())]);
    world.hold(&["s1", "s2", "s3"]);

    let graph = world.dump_with(&["--no-network"]);
    let mut severities: Vec<(&str, &str, &str)> = graph["overlaps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|ov| {
            (
                ov["sessions"][0].as_str().unwrap(),
                ov["sessions"][1].as_str().unwrap(),
                ov["severity"].as_str().unwrap(),
            )
        })
        .collect();
    severities.sort_unstable();
    assert_eq!(
        severities,
        [
            ("s1", "s2", "medium"),
            ("s1", "s3", "high"),
            ("s2", "s3", "medium"),
        ]
    );
    let needs_you: Vec<(&str, &str)> = graph["inbox"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["kind"] == "criticalOverlap")
        .map(|item| {
            (
                item["title"].as_str().unwrap(),
                item["detail"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        needs_you,
        [("Alpha ↔ Charlie", "both edited src/a.rs (uncommitted)")]
    );
}

#[test]
fn observes_claude_antigravity_gemini_and_codex_sessions_with_conversations_and_overlaps() {
    let world = World::new();
    let proj = world.path("proj");
    let proj_str = proj.to_str().unwrap();
    let pr_url = "https://github.com/acme/widgets/pull/99";

    // 1. omp session pasting PR #99.
    world.session(
        "s1",
        "Omp PR 99",
        &[user("u1", &format!("Reviewing {pr_url}"))],
    );
    world.hold(&["s1"]);

    // 2. Claude Code session creating PR #99, named via custom-title and
    //    renamed after the lines the session head is read from.
    let claude_dir = world.path("claude");
    let claude_bucket = claude_dir.join("projects/-proj");
    fs::create_dir_all(&claude_bucket).unwrap();
    let claude_file = claude_bucket.join("c-live.jsonl");
    let mut claude_lines = vec![
        json!({
            "type": "custom-title",
            "sessionId": "c-live",
            "customTitle": "Claude PR 99"
        }),
        json!({
            "type": "user",
            "sessionId": "c-live",
            "uuid": "cu1",
            "cwd": proj_str,
            "timestamp": "2026-12-05T02:00:00Z",
            "message": { "role": "user", "content": "Ship the fix" }
        }),
        json!({
            "type": "assistant",
            "sessionId": "c-live",
            "uuid": "ca1",
            "timestamp": "2026-12-05T02:00:05Z",
            "message": {
                "role": "assistant",
                "stop_reason": "tool_use",
                "content": [{
                    "type": "tool_use",
                    "id": "ct1",
                    "name": "Bash",
                    "input": { "command": "gh pr create --fill" }
                }]
            }
        }),
        json!({
            "type": "user",
            "sessionId": "c-live",
            "uuid": "cu2",
            "timestamp": "2026-12-05T02:00:10Z",
            "message": {
                "role": "user",
                "content": [{
                    "type": "tool_result",
                    "tool_use_id": "ct1",
                    "content": format!("{pr_url}\n"),
                    "is_error": false
                }]
            }
        }),
        json!({
            "type": "assistant",
            "sessionId": "c-live",
            "uuid": "ca2",
            "timestamp": "2026-12-05T02:00:12Z",
            "message": {
                "role": "assistant",
                "stop_reason": "end_turn",
                "content": [{ "type": "text", "text": "Opened PR 99." }]
            }
        }),
    ];
    claude_lines
        .extend((0..70).map(|i| json!({ "type": "file-history-snapshot", "messageId": i })));
    claude_lines.push(json!({
        "type": "custom-title",
        "sessionId": "c-live",
        "customTitle": "Claude PR 99 shipped"
    }));
    fs::write(
        &claude_file,
        claude_lines
            .iter()
            .map(|l| format!("{l}\n"))
            .collect::<String>(),
    )
    .unwrap();
    world.program(
        "claude",
        r#"#!/bin/sh
printf '[{"sessionId":"c-live"}]\n'
"#,
    );

    // 3. Antigravity session editing `src/wal.rs` and pasting PR #99, with an open lockfile.
    let agy_dir = world.path("agy");
    let agy_logs = agy_dir.join("brain/a-live/.system_generated/logs");
    let agy_presence = agy_dir.join("presence");
    fs::create_dir_all(&agy_logs).unwrap();
    fs::create_dir_all(&agy_presence).unwrap();
    let agy_lock = agy_presence.join("a-live.lock");
    fs::write(&agy_lock, "").unwrap();
    fs::write(
        agy_dir.join("history.jsonl"),
        format!(
            "{}\n",
            json!({
                "conversationId": "a-live",
                "workspace": proj_str,
                "display": "Polish PR 99",
                "timestamp": 1_765_000_000_000_u64
            })
        ),
    )
    .unwrap();
    let agy_lines = [
        json!({
            "type": "USER_INPUT",
            "step_index": 0,
            "created_at": "2026-12-05T02:01:00Z",
            "content": format!(
                "<USER_REQUEST>\nPolish {pr_url}\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\n\
                 The current local time is: 2026-12-05T02:01:00Z.\n</ADDITIONAL_METADATA>"
            )
        }),
        json!({
            "type": "PLANNER_RESPONSE",
            "step_index": 1,
            "created_at": "2026-12-05T02:01:05Z",
            "content": "Updating wal.rs.",
            "tool_calls": [{
                "id": "at1",
                "name": "edit_file",
                "args": { "Path": "src/wal.rs" }
            }]
        }),
        json!({
            "type": "GENERIC",
            "step_index": 2,
            "created_at": "2026-12-05T02:01:06Z",
            "content": "Made 1 replacement."
        }),
    ];
    fs::write(
        agy_logs.join("transcript.jsonl"),
        agy_lines
            .iter()
            .map(|l| format!("{l}\n"))
            .collect::<String>(),
    )
    .unwrap();

    // 4. Codex session (live via open rollout file) editing `src/wal.rs` via apply_patch.
    let codex_dir = world.path("codex");
    let codex_day = codex_dir.join("sessions/2026/12/05");
    fs::create_dir_all(&codex_day).unwrap();
    let codex_file = codex_day.join("rollout-2026-x-live.jsonl");
    let codex_lines = [
        json!({
            "timestamp": "2026-12-05T02:02:00Z",
            "type": "session_meta",
            "payload": { "id": "x-live", "cwd": proj_str, "timestamp": "2026-12-05T02:02:00Z" }
        }),
        json!({
            "timestamp": "2026-12-05T02:02:01Z",
            "type": "response_item",
            "payload": {
                "type": "message",
                "role": "user",
                "content": [{ "type": "input_text", "text": "Patch wal.rs" }]
            }
        }),
        json!({
            "timestamp": "2026-12-05T02:02:03Z",
            "type": "response_item",
            "payload": {
                "type": "custom_tool_call",
                "call_id": "xc1",
                "name": "apply_patch",
                "input": "*** Begin Patch\n*** Update File: src/wal.rs\n@@\n*** End Patch\n"
            }
        }),
        json!({
            "timestamp": "2026-12-05T02:02:04Z",
            "type": "response_item",
            "payload": {
                "type": "custom_tool_call_output",
                "call_id": "xc1",
                "output": "Success."
            }
        }),
        json!({
            "timestamp": "2026-12-05T02:02:05Z",
            "type": "event_msg",
            "payload": { "type": "task_complete" }
        }),
    ];
    fs::write(
        &codex_file,
        codex_lines
            .iter()
            .map(|l| format!("{l}\n"))
            .collect::<String>(),
    )
    .unwrap();

    // 5. Gemini CLI session (closed, so it appears in history).
    let gemini_dir = world.path("gemini");
    let gemini_chats = gemini_dir.join("tmp/widgets/chats");
    fs::create_dir_all(&gemini_chats).unwrap();
    fs::write(
        gemini_dir.join("projects.json"),
        json!({ "projects": { proj_str: "widgets" } }).to_string(),
    )
    .unwrap();
    fs::write(
        gemini_chats.join("session-2026-g-hist.json"),
        json!({
            "sessionId": "g-hist",
            "startTime": "2026-12-05T01:30:00Z",
            "lastUpdated": "2026-12-05T01:31:00Z",
            "messages": [
                {
                    "id": "gm1",
                    "timestamp": "2026-12-05T01:30:00Z",
                    "type": "user",
                    "content": format!("Inspect {pr_url}")
                },
                {
                    "id": "gm2",
                    "timestamp": "2026-12-05T01:30:15Z",
                    "type": "gemini",
                    "content": "Looks clean."
                }
            ]
        })
        .to_string(),
    )
    .unwrap();

    // 6. Gemini CLI 0.71 session: a metadata line, then message and update records.
    let gemini_new = [
        json!({
            "sessionId": "g-new",
            "projectHash": "h-widgets",
            "startTime": "2026-12-05T01:40:00Z",
            "lastUpdated": "2026-12-05T01:40:00Z",
            "kind": "main"
        }),
        json!({
            "id": "gn1",
            "timestamp": "2026-12-05T01:40:01Z",
            "type": "user",
            "content": [{ "text": "Trace the flaky test" }]
        }),
        json!({ "$set": { "lastUpdated": "2026-12-05T01:40:01Z" } }),
        json!({
            "id": "gn2",
            "timestamp": "2026-12-05T01:40:09Z",
            "type": "gemini",
            "content": [{ "text": "It races on the clock." }]
        }),
        json!({ "$set": { "lastUpdated": "2026-12-05T01:40:09Z" } }),
    ];
    fs::write(
        gemini_chats.join("session-2026-12-05T01-40-g-new.jsonl"),
        gemini_new
            .iter()
            .map(|l| format!("{l}\n"))
            .collect::<String>(),
    )
    .unwrap();

    // Stand-in lsof reports `agy/presence/a-live.lock` and `codex/.../rollout-2026-x-live.jsonl` open.
    world.program(
        "lsof",
        &format!(
            "#!/bin/sh\ncase \"$*\" in\n*presence*) printf 'p100\\nn{}\\n' ;;\n*codex*) printf 'p101\\nn{}\\n' ;;\n*) exit 1 ;;\nesac\n",
            agy_lock.display(),
            codex_file.display()
        ),
    );

    let claude_arg = claude_dir.to_str().unwrap();
    let agy_arg = agy_dir.to_str().unwrap();
    let gemini_arg = gemini_dir.to_str().unwrap();
    let codex_arg = codex_dir.to_str().unwrap();
    let claude_bin = world.path("bin/claude");
    let lsof_bin = world.path("bin/lsof");
    let extra = [
        "--no-network",
        "--claude-dir",
        claude_arg,
        "--agy-dir",
        agy_arg,
        "--gemini-dir",
        gemini_arg,
        "--codex-dir",
        codex_arg,
        "--claude-bin",
        claude_bin.to_str().unwrap(),
        "--lsof-bin",
        lsof_bin.to_str().unwrap(),
    ];

    let graph = world.dump_with(&extra);
    let ids: Vec<&str> = graph["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids.len(), 4, "{ids:?}");
    for expected in ["s1", "claude:c-live", "agy:a-live", "codex:x-live"] {
        assert!(ids.contains(&expected), "missing {expected} in {ids:?}");
    }

    let c_view = session(&graph, "claude:c-live");
    assert_eq!(c_view["harness"], "claude");
    assert_eq!(c_view["title"], "Claude PR 99 shipped");
    assert_eq!(c_view["titleOrigin"], "session");
    assert_eq!(c_view["activity"], "idle");
    assert_eq!(c_view["controlMode"], "externalLiveTui");
    assert_eq!(c_view["resumeCommand"], "claude --resume c-live");
    assert_eq!(
        edges(&graph, "claude:c-live"),
        [pair("acme/widgets#99", "created")]
    );

    let a_view = session(&graph, "agy:a-live");
    assert_eq!(a_view["harness"], "agy");
    assert_eq!(a_view["resumeCommand"], "agy resume a-live");
    assert_eq!(a_view["title"], format!("Polish {pr_url}"));
    assert_eq!(a_view["titleOrigin"], "prompt");

    // Cross-harness shared PR #99 overlap is detected between omp, claude, and agy.
    let overlaps = graph["overlaps"].as_array().unwrap();
    assert!(
        overlaps.iter().any(|ov| {
            ov["sessions"] == json!(["agy:a-live", "claude:c-live"])
                && ov["details"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|d| d["kind"] == "sharedPullRequest")
        }),
        "{overlaps:?}"
    );

    // Closed Gemini session appears in history with resumableViaAcp.
    let mut hist_args = vec!["--history"];
    hist_args.extend_from_slice(&extra);
    let history = world.dump_with(&hist_args);
    let g_view = session(&history, "gemini:g-hist");
    assert_eq!(g_view["harness"], "gemini");
    assert_eq!(g_view["controlMode"], "resumableViaAcp");
    assert_eq!(g_view["resumeCommand"], "gemini --resume g-hist");
    let g_new = session(&history, "gemini:g-new");
    assert_eq!(g_new["cwd"], proj_str);
    assert_eq!(g_new["title"], "Trace the flaky test");
    assert_eq!(g_new["resumeCommand"], "gemini --resume g-new");

    // Serve and verify conversation & sighting evidence endpoints across harnesses.
    let mut child = world
        .command()
        .args(extra)
        .args(["serve", "--port", "0", "--poll-seconds", "3600"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let port: u16 = line.trim().rsplit(':').next().unwrap().parse().unwrap();
    let printed = world.run(&["login-url", "--port", &format!("{port}")]);
    let address = String::from_utf8(printed.stdout).unwrap();
    let (_, token) = address.trim().split_once("/#token=").unwrap();
    let server = Server {
        child,
        port,
        token: token.to_owned(),
    };

    let c_conv = server.get("/api/sessions/claude%3Ac-live/conversation");
    assert_eq!(c_conv["turns"].as_array().unwrap().len(), 2);
    assert_eq!(c_conv["turns"][0]["text"], "Ship the fix");
    assert_eq!(
        c_conv["turns"][1]["steps"][0]["result"],
        "https://github.com/acme/widgets/pull/99"
    );

    let a_conv = server.get("/api/sessions/agy%3Aa-live/conversation");
    assert_eq!(a_conv["turns"].as_array().unwrap().len(), 2);
    assert_eq!(a_conv["turns"][1]["steps"][1]["name"], "edit_file");
    assert_eq!(a_conv["turns"][0]["text"], format!("Polish {pr_url}"));

    let _ = server.get("/api/history");
    let g_conv = server.get("/api/sessions/gemini%3Ag-hist/conversation?scope=history");
    assert_eq!(g_conv["turns"].as_array().unwrap().len(), 2);
    assert_eq!(g_conv["turns"][1]["steps"][0]["text"], "Looks clean.");
    let g_new_conv = server.get("/api/sessions/gemini%3Ag-new/conversation?scope=history");
    assert_eq!(g_new_conv["turns"].as_array().unwrap().len(), 2);
    assert_eq!(g_new_conv["turns"][0]["text"], "Trace the flaky test");
    assert_eq!(
        g_new_conv["turns"][1]["steps"][0]["text"],
        "It races on the clock."
    );

    let pr_id = graph["objects"][0]["id"].as_str().unwrap();
    let detail = server.get(&format!("/api/objects/{pr_id}"));
    assert_eq!(detail["sessions"].as_array().unwrap().len(), 3);
    let sight = server.get(&format!("/api/objects/{pr_id}/sightings/0"));
    assert!(sight["text"].as_str().unwrap().contains("99"));
}

#[test]
fn daemon_routes_dump_curation_and_allowlisted_host_actions() {
    let world = World::new();
    let open_log = world.path("open.log");
    let editor_log = world.path("editor.log");
    world.program(
        "opener",
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >>'{}'\n",
            open_log.display()
        ),
    );
    world.program(
        "editor",
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >>'{}'\n",
            editor_log.display()
        ),
    );
    let pr_url = "https://github.com/acme/widgets/pull/55";
    world.session("s1", "Author", &[user("u1", &format!("work on {pr_url}"))]);
    world.session("s2", "Reviewer", &[user("u1", &format!("review {pr_url}"))]);
    world.hold(&["s1", "s2"]);

    let open_bin = world.path("bin/opener");
    let editor_bin = world.path("bin/editor");
    let mut child = world
        .command()
        .args([
            "--no-network",
            "--open-bin",
            open_bin.to_str().unwrap(),
            "--editor-bin",
            editor_bin.to_str().unwrap(),
            "serve",
            "--port",
            "0",
            "--poll-seconds",
            "3600",
        ])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let port: u16 = line.trim().rsplit(':').next().unwrap().parse().unwrap();
    let printed = world.run(&["login-url", "--port", &format!("{port}")]);
    let (_, token) = String::from_utf8(printed.stdout)
        .unwrap()
        .trim()
        .split_once("/#token=")
        .map(|(a, b)| (a.to_owned(), b.to_owned()))
        .unwrap();
    let server = Server { child, port, token };

    // `switchboard dump` succeeds while `serve` holds the database lock.
    let before = world.dump_with(&["--no-network"]);
    assert_eq!(before["overlaps"].as_array().unwrap().len(), 1);

    // Pin an external design doc URL and a GitHub PR via `switchboard act`.
    let pin = world.run(&[
        "act",
        "pin",
        "s1",
        "https://linear.app/acme/issue/ENG-99",
        "--note",
        "Spec ticket",
    ]);
    assert!(pin.status.success(), "{:?}", pin);
    let after_pin = world.dump_with(&["--session", "s1"]);
    assert!(
        edges(&after_pin, "s1").contains(&pair("linear.app/acme/issue/ENG-99", "pinned")),
        "{after_pin}"
    );

    // Mute the intentional author+reviewer overlap and mark s2 superseded by s1.
    assert!(
        world
            .run(&["act", "mute-overlap", "s1", "s2"])
            .status
            .success()
    );
    assert!(
        world
            .run(&["act", "supersede", "s2", "s1"])
            .status
            .success()
    );
    let curated = world.dump();
    assert_eq!(curated["overlaps"].as_array().unwrap().len(), 0);
    assert_eq!(curated["mutedOverlaps"], json!([["s1", "s2"]]));
    assert_eq!(session(&curated, "s2")["supersededBy"], "s1");

    // Host OpenUrl strictly allows https:// and slack:// and rejects file:// / javascript:.
    let (code_ok, _) = server.post(
        "/api/actions",
        json!({"type": "openUrl", "url": "https://github.com/acme/widgets/pull/55"}),
    );
    assert_eq!(code_ok, 200);
    let (code_slack, _) = server.post(
        "/api/actions",
        json!({"type": "openUrl", "url": "slack://channel?team=T1&id=C1"}),
    );
    assert_eq!(code_slack, 200);
    for forbidden in [
        "file:///etc/passwd",
        "javascript:alert(1)",
        "http://github.com/acme/widgets/pull/55",
    ] {
        let (status, err) =
            server.post("/api/actions", json!({"type": "openUrl", "url": forbidden}));
        assert_eq!(status, 400, "{forbidden}: {err}");
    }

    // The daemon answers once an opener has run for two seconds, without
    // waiting for it to finish, so a slow one may still be writing, and two
    // may finish out of order.
    let deadline = std::time::Instant::now() + PATIENCE;
    let mut opened = loop {
        let log = fs::read_to_string(&open_log).unwrap_or_default();
        if log.lines().count() >= 2 || std::time::Instant::now() >= deadline {
            break log.lines().map(str::to_owned).collect::<Vec<_>>();
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    opened.sort();
    assert_eq!(
        opened,
        [
            "https://github.com/acme/widgets/pull/55",
            "slack://channel?team=T1&id=C1",
        ]
    );
    // A failed opener is named, not given by its full path, and one that
    // printed nothing leaves no dangling colon.
    world.program("opener", "#!/bin/sh\nexit 1\n");
    let (status, err) = server.post("/api/actions", json!({"type": "openUrl", "url": pr_url}));
    assert_eq!((status, err.as_str()), (502, "opener failed"));

    // OpenEditor passes `-n +42 -- /abs/path`.
    let target_file = world.path("proj/wal.rs");
    let (ed_status, _) = server.post(
        "/api/actions",
        json!({"type": "openEditor", "path": target_file.to_str().unwrap(), "line": 42}),
    );
    assert_eq!(ed_status, 200);
    let edited = fs::read_to_string(&editor_log).unwrap();
    assert_eq!(
        edited.trim(),
        format!("-n +42 -- {}", target_file.display())
    );
    // Emacs reads a first part with a colon in it as a file on another
    // machine, and connects to that machine.
    for remote in ["/ssh:host.example:/etc/passwd", "/sudo::/etc/shadow"] {
        let (status, why) = server.post(
            "/api/actions",
            json!({"type": "openEditor", "path": remote}),
        );
        assert_eq!(status, 400, "{remote}: {why}");
    }
    let edited = fs::read_to_string(&editor_log).unwrap();
    assert_eq!(edited.lines().count(), 1, "{edited}");

    // Nothing focuses a terminal yet, and the daemon does not claim to.
    let (focus_status, _) = server.post(
        "/api/actions",
        json!({"type": "focusTerminal", "tty": "ttys003"}),
    );
    assert_eq!(focus_status, 501);
}

/// How the stand-in agents that `World::acp_agent` and `World::agy_agent`
/// install behave.
#[derive(Clone, Copy, Default)]
struct AcpAgent {
    /// Says that it takes messages during a turn, as omp's ACP server did.
    /// Only the ACP agent says so: omp in RPC mode always takes them.
    steering: bool,
    /// Refuses to make a session and keeps running.
    refuses_sessions: bool,
    /// Takes a moment to start.
    slow_start: bool,
    /// Holds a session it resumes, as the lease query then says, and takes
    /// a second to say that it is ready. Only omp says who holds a session.
    holds_resumed: bool,
}

/// What the stand-in agents write.
struct AcpFiles {
    /// Every line an agent was sent, and how each omp was started.
    log: PathBuf,
    /// The process id of each agent started, one to a line.
    pids: PathBuf,
    /// A line for each time the daemon asked omp which sessions are open,
    /// which it does whenever it looks at all the sessions again.
    looks: PathBuf,
}

/// A POSIX sh omp: the lease query, and RPC mode with one frame to a line
/// in and out. It reads a line only when no turn is running, and while a
/// turn waits for the answer to its question.
const OMP_RPC_AGENT: &str = r#"#!/bin/sh
case "$*" in
*lease*) echo look >>'@LOOKS@'; exec cat '@LEASE@' ;;
*'--mode rpc'*) ;;
*) exit 3 ;;
esac
echo $$ >>'@PIDS@'
printf 'started %s in %s\n' "$*" "$(pwd -P)" >>'@LOG@'
sid=acp-new-1
for arg; do last=$arg; done
case "$*" in
*--resume*)
  sid=${last#--resume=}
  @RESUMED@
  ;;
*--fork*) sid=acp-fork-1 ;;
esac
@START@
reply() { printf '{"id":"%s","type":"response","command":"%s","success":true,"data":%s}\n' "$1" "$2" "$3"; }
refuse() { printf '{"id":"%s","type":"response","command":"%s","success":false,"error":"%s"}\n' "$1" "$2" "$3"; }
number() { printf '%s\n' "$1" | sed -n 's/.*"id":"\(sb-[0-9]*\)".*/\1/p'; }
say() { printf '{"type":"message_update","messageId":"m-1","message":{"role":"assistant"},"assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":"%s"}}\n' "$1"; }
printf '{"type":"ready","protocolVersion":1}\n'
while IFS= read -r line; do
  printf '%s\n' "$line" >>'@LOG@'
  id=$(number "$line")
  case "$line" in
  *'"type":"set_event_filter"'*) reply "$id" set_event_filter '{}' ;;
  *'"type":"get_state"'*) @STATE@ ;;
  *'"type":"get_available_commands"'*) reply "$id" get_available_commands '{"commands":[{"name":"compact","source":"builtin"},{"name":"context","source":"builtin"}]}' ;;
  *'"type":"compact"'*)
    printf '{"type":"manual_compaction_end","aborted":false,"result":{"summary":"kept"}}\n'
    reply "$id" compact '{}'
    ;;
  *'"type":"abort_and_restore_queue"'*) reply "$id" abort_and_restore_queue '{"steering":[],"followUp":[]}' ;;
  *'"type":"prompt"'*)
    reply "$id" prompt '{}'
    printf '{"type":"agent_start"}\n'
    status=completed
    case "$line" in
    *'"need-perm"'*)
      say 'Checking permission...'
      printf '{"type":"extension_ui_request","id":"ui-1","method":"select","title":"Run test suite","options":["Approve","Deny"]}\n'
      # The turn waits for the answer; other lines may come before it.
      while IFS= read -r during; do
        printf '%s\n' "$during" >>'@LOG@'
        case "$during" in
        *'"id":"ui-1"'*) break ;;
        *'"refuse this"'*) refuse "$(number "$during")" prompt 'the queue is full' ;;
        *'"type":"prompt"'*) reply "$(number "$during")" prompt '{}' ;;
        *'"type":"abort_and_restore_queue"'*) reply "$(number "$during")" abort_and_restore_queue '{"steering":[],"followUp":[]}' ;;
        esac
      done
      case "$during" in
      *'"cancelled":true'*) status=aborted ;;
      *'"value":"Approve"'*) say ' Approved!' ;;
      esac
      ;;
    *'"think"'*)
      n=0
      while [ "$n" -lt 40 ]; do
        printf '{"type":"message_update","messageId":"m-1","message":{"role":"assistant"},"assistantMessageEvent":{"type":"thinking_delta","contentIndex":0,"delta":"hm"}}\n'
        sleep 0.02
        n=$((n + 1))
      done
      ;;
    esac
    printf '{"type":"message_end","messageId":"m-1","message":{"role":"assistant","content":[]}}\n'
    printf '{"type":"agent_end","messages":[],"isTerminal":true,"yielded":true}\n'
    printf '{"type":"prompt_result","id":"%s","agentInvoked":true,"status":"%s","sessionSettled":true}\n' "$id" "$status"
    ;;
  esac
done
printf 'closed %s\n' "$sid" >>'@LOG@'
"#;

/// A POSIX sh ACP agent: one request to a line in, one answer to a line out.
const ACP_AGENT: &str = r#"#!/bin/sh
case "$*" in
*acp*) ;;
*) exit 3 ;;
esac
echo $$ >>'@PIDS@'
reply() { printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$1" "$2"; }
number() { printf '%s\n' "$1" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p'; }
say() { printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"%s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"%s"}}}}\n' "$sid" "$1"; }
while IFS= read -r line; do
  printf '%s\n' "$line" >>'@LOG@'
  id=$(number "$line")
  sid=$(printf '%s\n' "$line" | sed -n 's/.*"sessionId":"\([^"]*\)".*/\1/p')
  case "$line" in
  *'"method":"initialize"'*)
    @START@
    reply "$id" '@INIT@'
    ;;
  *'"method":"session/new"'*) @NEW@ ;;
  *'"method":"session/resume"'*) reply "$id" '{}' ;;
  *'"method":"session/fork"'*) reply "$id" '{"sessionId":"acp-fork-1"}' ;;
  # This loop reads a line only when no turn is running.
  *'"method":"_session/steering"'*) reply "$id" '{"outcome":"promptRequired"}' ;;
  *'"method":"session/prompt"'*)
    stop=end_turn
    case "$line" in
    *'"need-perm"'*)
      say 'Checking permission...'
      printf '{"jsonrpc":"2.0","id":"srv-perm-1","method":"session/request_permission","params":{"sessionId":"%s","toolCall":{"toolCallId":"tc-1","title":"Run test suite"},"options":[{"optionId":"allow_once","name":"Allow once","kind":"allow_once"},{"optionId":"reject_once","name":"Reject","kind":"reject_once"}]}}\n' "$sid"
      # The turn waits for the answer; other lines may come before it.
      while IFS= read -r during; do
        printf '%s\n' "$during" >>'@LOG@'
        case "$during" in
        *'"id":"srv-perm-1"'*) break ;;
        *'"refuse this"'*) reply "$(number "$during")" '{"outcome":"failed","reason":"the queue is full"}' ;;
        *'"method":"_session/steering"'*) reply "$(number "$during")" '{"outcome":"injected"}' ;;
        esac
      done
      case "$during" in
      *'"outcome":"cancelled"'*) stop=cancelled ;;
      *'"optionId":"allow_once"'*) say ' Approved!' ;;
      esac
      ;;
    esac
    reply "$id" "{\"stopReason\":\"$stop\"}"
    ;;
  *'"method":"session/close"'*) reply "$id" '{}'; exit 0 ;;
  esac
done
"#;

impl World {
    /// Replaces omp by a stand-in that is also an agent when run as
    /// `omp --mode rpc`.
    fn acp_agent(&self, agent: AcpAgent) -> AcpFiles {
        let files = AcpFiles {
            log: self.path("acp.log"),
            pids: self.path("acp.pids"),
            looks: self.path("omp.looks"),
        };
        let state = if agent.refuses_sessions {
            r#"refuse "$id" get_state 'no credentials'"#
        } else {
            r#"reply "$id" get_state "{\"sessionId\":\"$sid\",\"isStreaming\":false}""#
        };
        let resumed = if agent.holds_resumed {
            "printf '{\"held\":[\"%s\"],\"unknown\":[]}' \"$sid\" >'@LEASE@.new'\n  \
             mv '@LEASE@.new' '@LEASE@'\n  sleep 1"
        } else {
            ":"
        };
        let script = OMP_RPC_AGENT
            .replace("@RESUMED@", resumed)
            .replace("@LEASE@", &self.path("lease.json").display().to_string())
            .replace("@LOOKS@", &files.looks.display().to_string())
            .replace("@LOG@", &files.log.display().to_string())
            .replace("@PIDS@", &files.pids.display().to_string())
            .replace("@START@", if agent.slow_start { "sleep 0.3" } else { ":" })
            .replace("@STATE@", state);
        self.program("omp", &script);
        files
    }

    /// Installs a stand-in ACP agent as agy, an agent when run as `agy acp`.
    fn agy_agent(&self, agent: AcpAgent) -> AcpFiles {
        let files = AcpFiles {
            log: self.path("agy.log"),
            pids: self.path("agy.pids"),
            looks: self.path("omp.looks"),
        };
        let new = if agent.refuses_sessions {
            r#"printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32603,"message":"no credentials"}}\n' "$id""#
        } else {
            r#"reply "$id" '{"sessionId":"acp-new-1"}'"#
        };
        // omp's ACP server said so beside its capabilities, not among them.
        let initialized = if agent.steering {
            r#"{"protocolVersion":1,"agentCapabilities":{"loadSession":true},"_meta":{"steering":{"supported":true}}}"#
        } else {
            r#"{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}"#
        };
        let script = ACP_AGENT
            .replace("@LOG@", &files.log.display().to_string())
            .replace("@PIDS@", &files.pids.display().to_string())
            .replace("@START@", if agent.slow_start { "sleep 0.3" } else { ":" })
            .replace("@INIT@", initialized)
            .replace("@NEW@", new);
        self.program("agy", &script);
        files
    }

    /// Serves a daemon that starts agy sessions with `bin/agy`.
    fn serve_with_agy(&self) -> Server {
        let agy = self.path("bin/agy");
        self.serve_with(&["--agy-bin", agy.to_str().unwrap()])
    }
}

/// The stand-in a test runs its session on, and how that agent's protocol
/// shows in what it is sent.
#[derive(Clone, Copy)]
struct StandIn {
    harness: &'static str,
    /// The id the daemon lists the stand-in's new session under.
    session: &'static str,
    /// The options of its permission request that approve and reject.
    approve: &'static str,
    reject: &'static str,
    /// What the agent is sent for those answers.
    approved: &'static str,
    rejected: &'static str,
    /// What the agent is sent when its turn is cancelled, and when its
    /// question is withdrawn.
    cancel: &'static str,
    withdrawn: &'static str,
}

/// omp in RPC mode, which asks by a `select` dialog.
const OMP: StandIn = StandIn {
    harness: "omp",
    session: "acp-new-1",
    approve: "0",
    reject: "1",
    approved: r#""value":"Approve""#,
    rejected: r#""value":"Deny""#,
    cancel: r#""type":"abort_and_restore_queue""#,
    withdrawn: r#""cancelled":true"#,
};

/// agy, an ACP agent.
const AGY: StandIn = StandIn {
    harness: "agy",
    session: "agy:acp-new-1",
    approve: "allow_once",
    reject: "reject_once",
    approved: r#""optionId":"allow_once""#,
    rejected: r#""optionId":"reject_once""#,
    cancel: r#""method":"session/cancel""#,
    withdrawn: r#""outcome":"cancelled""#,
};

impl StandIn {
    /// Installs the stand-in, behaving as `agent`, and serves a daemon that
    /// runs it.
    fn serve(self, world: &World, agent: AcpAgent) -> (AcpFiles, Server) {
        if self.harness == "omp" {
            (world.acp_agent(agent), world.serve())
        } else {
            (world.agy_agent(agent), world.serve_with_agy())
        }
    }
}

fn running(pid: &str) -> bool {
    Command::new("kill")
        .args(["-0", pid])
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success()
}

/// How many of `pids` are running, once that is `expected` or [`PATIENCE`]
/// has run out: a process the daemon ends is gone a moment later.
fn settled(pids: &str, expected: usize) -> usize {
    let deadline = std::time::Instant::now() + PATIENCE;

    loop {
        let count = pids.lines().filter(|pid| running(pid)).count();
        if count == expected || std::time::Instant::now() >= deadline {
            return count;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// What `path` holds once it holds `needle`: a stand-in may write a line
/// after the daemon has answered the request that caused it.
fn logged(path: &Path, needle: &str) -> String {
    logged_once(path, |log| log.contains(needle))
}

/// What `path` holds once `ready` holds of it.
fn logged_once(path: &Path, ready: impl Fn(&str) -> bool) -> String {
    let deadline = std::time::Instant::now() + PATIENCE;

    loop {
        let text = fs::read_to_string(path).unwrap_or_default();
        if ready(&text) {
            return text;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{} never held what was waited for: {text}",
            path.display()
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// Starts the stand-in's new session and waits for it to be listed.
fn start_agent_session(world: &World, server: &Server, agent: StandIn) {
    let (status, why) = server.post(
        "/api/actions",
        json!({"type": "acpSpawn", "harness": agent.harness, "cwd": world.path("proj")}),
    );
    assert_eq!(status, 200, "{why}");
    server.wait_for(|graph| {
        graph["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|listed| listed["id"] == agent.session)
    });
}

#[test]
fn an_agent_that_thinks_does_not_make_the_daemon_look_at_every_session_again() {
    let world = World::new();
    // Another session on disk: with one, each look asks omp who holds it.
    world.session("s1", "One", &[user("u1", "hi")]);
    let agent = world.acp_agent(AcpAgent::default());
    let server = world.serve();
    start_agent_session(&world, &server, OMP);
    let looks = || {
        fs::read_to_string(&agent.looks)
            .unwrap_or_default()
            .lines()
            .count()
    };
    let is = |activity: &'static str| {
        move |graph: &Value| session(graph, "acp-new-1")["activity"] == activity
    };

    let before = looks();
    let prompt = json!({"type": "sessionPrompt", "session": "acp-new-1", "text": "think"});
    assert_eq!(server.post("/api/actions", prompt).0, 200);
    server.wait_for(is("working"));
    server.wait_for(is("idle"));
    // The turn starts and ends, which the graph shows. The forty thoughts in
    // between change nothing in it, and a look runs omp, git and gh.
    let during = looks() - before;
    assert!(during <= 4, "looked {during} times");
}

#[test]
fn a_session_that_has_said_nothing_yet_has_an_empty_conversation() {
    let world = World::new();
    let _agent = world.acp_agent(AcpAgent::default());
    let server = world.serve();
    start_agent_session(&world, &server, OMP);

    // The daemon lists a session from the moment it starts one, and the
    // agent writes nothing down until something is said. That is not a
    // conversation that cannot be read.
    assert_eq!(
        server.get("/api/sessions/acp-new-1/conversation"),
        json!({"turns": [], "earlier": null})
    );
}

#[test]
fn the_page_is_told_which_harnesses_a_session_can_be_started_on() {
    let world = World::new();
    world.program("agy", "#!/bin/sh\n");
    // A file nothing can run.
    fs::write(world.path("bin/gemini"), "").unwrap();
    let (omp, agy, gemini) = (
        world.path("bin/omp"),
        world.path("bin/agy"),
        world.path("bin/gemini"),
    );
    let server = world.serve_with(&[
        "--agy-bin",
        agy.to_str().unwrap(),
        "--gemini-bin",
        gemini.to_str().unwrap(),
        "--claude-acp-bin",
        "no-such-claude-adapter",
    ]);

    // In the order they are offered, each with the command that starts it.
    // A program named by its path is looked for there, a bare name along
    // the daemon's PATH.
    assert_eq!(
        server.get("/api/config")["harnesses"],
        json!([
            {"harness": "omp", "program": format!("{} --mode rpc", omp.display()), "missing": null},
            {"harness": "claude", "program": "no-such-claude-adapter",
             "missing": "no-such-claude-adapter is not on the daemon's PATH"},
            {"harness": "gemini", "program": format!("{} --acp", gemini.display()),
             "missing": format!("there is no program at {}", gemini.display())},
            {"harness": "agy", "program": format!("{} acp", agy.display()), "missing": null},
        ])
    );
}

#[test]
fn an_agent_starts_only_in_a_directory_named_in_full() {
    let world = World::new();
    world.session("s-closed", "Closed work", &[user("u1", "start")]);
    let agent = world.acp_agent(AcpAgent::default());
    let server = world.serve();

    // The daemon runs somewhere else than whoever asks, in `/` under
    // launchd. A relative path names another place there, and an agent
    // started in a directory that is not there works on the wrong files.
    let gone = world.path("gone");
    for cwd in ["proj", ".", "", gone.to_str().unwrap()] {
        for action in [
            json!({"type": "acpSpawn", "harness": "omp", "cwd": cwd}),
            json!({"type": "acpResume", "session": "s-closed", "cwd": cwd}),
            json!({"type": "acpFork", "session": "s-closed", "cwd": cwd}),
        ] {
            let asked = action.to_string();
            assert_eq!(server.post("/api/actions", action).0, 400, "{asked}");
        }
    }
    assert!(!agent.pids.exists(), "an agent was started");

    // `act` runs where the user is, and names the directory in full.
    let output = world
        .command()
        .current_dir(world.dir.path())
        .args(["act", "spawn", "--cwd", "proj"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let full = fs::canonicalize(world.path("proj")).unwrap();
    let log = logged(&agent.log, "started");
    assert!(log.contains(&format!(" in {}\n", full.display())), "{log}");
}

#[test]
fn a_session_that_a_terminal_took_is_not_resumed_into_a_hidden_fork() {
    let world = World::new();
    world.session("s-closed", "Closed work", &[user("u1", "start")]);
    world.hold(&[]);
    let agent = world.acp_agent(AcpAgent::default());
    let server = world.serve();
    // The daemon lists the session as closed. Since it last looked, a
    // terminal has opened it.
    let closed = server.get("/api/history");
    assert_eq!(
        session(&closed, "s-closed")["controlMode"],
        "resumableViaAcp"
    );
    world.hold(&["s-closed"]);

    // omp lets a second process resume a session that another one holds,
    // and at its first write moves it to a fork that still answers to the
    // old id. The daemon would list the original as resumed and talk to a
    // session nobody asked for. Asked to resume, it says who holds it.
    let (status, why) = server.post(
        "/api/actions",
        json!({"type": "acpResume", "session": "s-closed"}),
    );
    assert_eq!(status, 409, "{why}");
    assert!(!agent.pids.exists(), "an agent was started");

    // A reply goes the way it goes for any session a terminal holds: to a
    // fork made in the open, which takes the session's place.
    let bearer = format!("Bearer {}", server.token);
    let reply = server.send(
        "POST",
        "/api/actions",
        &[("Authorization", bearer.as_str())],
        &json!({"type": "sessionPrompt", "session": "s-closed", "text": "continue"}).to_string(),
    );
    assert_eq!(reply.status, 200, "{}", reply.body);
    let told: Value = serde_json::from_str(&reply.body).unwrap();
    assert_eq!(
        (&told["sessionId"], &told["supersededSessionId"]),
        (&json!("acp-fork-1"), &json!("s-closed"))
    );
    let log = logged(&agent.log, r#""message":"continue""#);
    assert!(log.contains("started --mode rpc --fork=s-closed"), "{log}");
    assert!(!log.contains("--resume"), "{log}");
}

/// Whether a permission request waits for the user.
fn asked(graph: &Value) -> bool {
    graph["pendingPermissions"]
        .as_array()
        .is_some_and(|asked| !asked.is_empty())
}

/// Sends `text` to `session`, to be delivered as `deliver_as`.
fn tell(server: &Server, session: &str, text: &str, deliver_as: &str) {
    let (status, why) = server.post(
        "/api/actions",
        json!({
            "type": "sessionPrompt",
            "session": session,
            "text": text,
            "deliverAs": deliver_as
        }),
    );
    assert_eq!(status, 200, "{why}");
}

/// Approves the one waiting permission request of the stand-in's session.
fn allow(server: &Server, agent: StandIn, waiting: &Value) {
    let (status, why) = server.post(
        "/api/actions",
        json!({
            "type": "resolvePermission",
            "session": agent.session,
            "requestId": waiting["pendingPermissions"][0]["requestId"],
            "optionId": agent.approve
        }),
    );
    assert_eq!(status, 200, "{why}");
}

fn prompts(log: &str) -> usize {
    log.matches(r#""method":"session/prompt""#).count()
}

#[test]
fn a_message_sent_during_a_turn_waits_for_the_turn_to_end() {
    let world = World::new();
    let (agent, server) = AGY.serve(&world, AcpAgent::default());
    start_agent_session(&world, &server, AGY);

    tell(&server, AGY.session, "need-perm", "followUp");
    let waiting = server.wait_for(asked);
    // The agent is in the middle of a turn and has not said that it takes
    // messages there. A second prompt for a session in a turn is refused by
    // some agents and cancels the turn in others.
    tell(&server, AGY.session, "and then the docs", "followUp");
    tell(&server, AGY.session, "use the staging database", "steer");
    allow(&server, AGY, &waiting);

    // Each becomes a turn of its own, in the order sent, after the turn
    // that was running.
    let log = logged_once(&agent.log, |log| prompts(log) == 3);
    let at = |needle: &str| log.find(needle).unwrap();
    assert!(
        at(r#""optionId":"allow_once""#) < at("and then the docs"),
        "{log}"
    );
    assert!(
        at("and then the docs") < at("use the staging database"),
        "{log}"
    );
}

#[test]
fn omp_is_given_a_message_sent_during_a_turn_for_the_queue_it_was_sent_to() {
    let world = World::new();
    let (agent, server) = OMP.serve(&world, AcpAgent::default());
    start_agent_session(&world, &server, OMP);

    tell(&server, OMP.session, "need-perm", "followUp");
    server.wait_for(asked);
    tell(&server, OMP.session, "and then the docs", "followUp");
    tell(&server, OMP.session, "use the staging database", "steer");

    // omp queues each itself, in the queue it was sent for.
    let log = logged(&agent.log, "use the staging database");
    let sent = |text: &str| log.lines().find(|line| line.contains(text)).unwrap();
    let follow_up = sent("and then the docs");
    assert!(
        follow_up.contains(r#""streamingBehavior":"followUp""#),
        "{follow_up}"
    );
    let steer = sent("use the staging database");
    assert!(steer.contains(r#""streamingBehavior":"steer""#), "{steer}");
}

#[test]
fn a_command_typed_for_a_hosted_omp_session_takes_its_arguments_as_typed() {
    let world = World::new();
    world.session("s1", "One", &[user("u1", "hi")]);
    let (agent, server) = OMP.serve(&world, AcpAgent::default());
    start_agent_session(&world, &server, OMP);

    // A mention in a command is the command's own text, so it is not
    // expanded into the session's context.
    let (status, why) = server.post(
        "/api/sessions/acp-new-1/prompt",
        json!({"text": "/compact keep @session:s1"}),
    );
    assert_eq!(status, 204, "{why}");
    let log = logged(&agent.log, r#""type":"compact""#);
    let compacted = log
        .lines()
        .find(|line| line.contains(r#""type":"compact""#))
        .unwrap();
    assert!(
        compacted.contains(r#""customInstructions":"keep @session:s1","#),
        "{compacted}"
    );
}

#[test]
fn a_command_only_omp_runs_reaches_a_hosted_omp_session_as_typed() {
    let world = World::new();
    world.session("s1", "One", &[user("u1", "hi")]);
    let (agent, server) = OMP.serve(&world, AcpAgent::default());
    start_agent_session(&world, &server, OMP);

    // omp knows `/context` and runs it itself, mention and all.
    let (status, why) = server.post(
        "/api/sessions/acp-new-1/prompt",
        json!({"text": "/context @session:s1"}),
    );
    assert_eq!(status, 204, "{why}");
    let log = logged(&agent.log, "/context");
    assert!(
        log.contains(r#""message":"/context @session:s1","#),
        "{log}"
    );
}

#[test]
fn an_agent_that_takes_messages_during_a_turn_is_given_them_at_once() {
    let world = World::new();
    let steering = AcpAgent {
        steering: true,
        ..AcpAgent::default()
    };
    let (agent, server) = AGY.serve(&world, steering);
    start_agent_session(&world, &server, AGY);

    tell(&server, AGY.session, "need-perm", "followUp");
    server.wait_for(asked);
    tell(&server, AGY.session, "and then the docs", "followUp");
    tell(&server, AGY.session, "use the staging database", "steer");

    // Both go to the turn in progress by the agent's method for that, each
    // to the queue it was sent for. Neither is a prompt, which would cancel
    // the turn.
    let log = logged(&agent.log, "use the staging database");
    let sent = |text: &str| log.lines().find(|line| line.contains(text)).unwrap();
    let follow_up = sent("and then the docs");
    assert!(
        follow_up.contains(r#""method":"_session/steering""#)
            && follow_up.contains(r#""queue":"followUp""#),
        "{follow_up}"
    );
    let steer = sent("use the staging database");
    assert!(
        steer.contains(r#""method":"_session/steering""#) && !steer.contains("followUp"),
        "{steer}"
    );
    assert_eq!(prompts(&log), 1, "{log}");
}

#[test]
fn a_message_the_agent_refused_can_be_sent_again() {
    for stand_in in [OMP, AGY] {
        let world = World::new();
        let steering = AcpAgent {
            steering: true,
            ..AcpAgent::default()
        };
        let (agent, server) = stand_in.serve(&world, steering);
        start_agent_session(&world, &server, stand_in);
        tell(&server, stand_in.session, "need-perm", "followUp");
        server.wait_for(asked);

        // The page sends a second try under the id of the first, so that a
        // message that did arrive is not delivered twice. This one did not.
        let send = || {
            server.post(
                "/api/actions",
                json!({
                    "type": "sessionPrompt",
                    "session": stand_in.session,
                    "text": "refuse this",
                    "id": "m-1"
                }),
            )
        };
        assert_eq!(send(), (502, "the queue is full".to_owned()));
        assert_eq!(send(), (502, "the queue is full".to_owned()));
        let log = logged(&agent.log, "refuse this");
        assert_eq!(log.matches("refuse this").count(), 2, "{log}");
    }
}

#[test]
fn a_message_that_reaches_the_agent_after_its_turn_starts_the_next_turn() {
    let world = World::new();
    let steering = AcpAgent {
        steering: true,
        ..AcpAgent::default()
    };
    let (agent, server) = AGY.serve(&world, steering);
    start_agent_session(&world, &server, AGY);

    // The stand-in reads nothing while it thinks, so the message that is
    // sent during this turn reaches it when the turn is over.
    tell(&server, AGY.session, "think", "followUp");
    tell(&server, AGY.session, "then tidy up", "followUp");

    // The agent says that there is no turn to take the message into, and
    // the message becomes a turn of its own.
    let log = logged_once(&agent.log, |log| prompts(log) == 2);
    let mut told = log.lines().filter(|line| line.contains("then tidy up"));
    let offered = told.next().unwrap();
    assert!(
        offered.contains(r#""method":"_session/steering""#),
        "{offered}"
    );
    let prompted = told.next().unwrap();
    assert!(
        prompted.contains(r#""method":"session/prompt""#),
        "{prompted}"
    );
}

#[test]
fn aborting_a_turn_withdraws_the_permission_it_waited_for() {
    for stand_in in [OMP, AGY] {
        let world = World::new();
        let (agent, server) = stand_in.serve(&world, AcpAgent::default());
        start_agent_session(&world, &server, stand_in);

        tell(&server, stand_in.session, "need-perm", "followUp");
        let waiting = server.wait_for(asked);
        assert_eq!(
            session(&waiting, stand_in.session)["activity"],
            "waitingOnUser"
        );

        let abort = json!({"type": "sessionAbort", "session": stand_in.session});
        assert_eq!(server.post("/api/actions", abort).0, 200);
        // A client that cancels a turn must tell the agent that the turn's
        // requests will not be answered.
        let log = logged(&agent.log, stand_in.withdrawn);
        assert!(log.contains(stand_in.cancel), "{log}");
        // The card is gone, and the session is the user's again. The card
        // can go a refresh before the agent reports its turn over.
        server.wait_for(|graph| {
            !asked(graph) && session(graph, stand_in.session)["activity"] == "idle"
        });
    }
}

#[test]
fn a_permission_is_answered_only_with_an_option_the_agent_offered() {
    for stand_in in [OMP, AGY] {
        let world = World::new();
        let (agent, server) = stand_in.serve(&world, AcpAgent::default());
        start_agent_session(&world, &server, stand_in);
        tell(&server, stand_in.session, "need-perm", "followUp");
        let waiting = server.wait_for(asked);
        let request = waiting["pendingPermissions"][0]["requestId"]
            .as_str()
            .unwrap();
        let answer = |option: &str| {
            server.post(
                "/api/actions",
                json!({
                    "type": "resolvePermission",
                    "session": stand_in.session,
                    "requestId": request,
                    "optionId": option
                }),
            )
        };

        // The agent asked to approve or reject this once. An answer that
        // allows it always is not one the user was shown.
        assert_eq!(answer("allow_always").0, 400);
        // The request still waits, and an answer it offered is passed on.
        assert!(asked(&server.get("/api/graph")));
        assert_eq!(answer(stand_in.reject).0, 200);
        let log = logged(&agent.log, stand_in.rejected);
        assert!(!log.contains("allow_always"), "{log}");
    }
}

#[test]
fn an_agent_that_cannot_make_a_session_is_not_left_running() {
    for stand_in in [OMP, AGY] {
        let world = World::new();
        let refuses = AcpAgent {
            refuses_sessions: true,
            ..AcpAgent::default()
        };
        let (agent, server) = stand_in.serve(&world, refuses);

        let (status, why) = server.post(
            "/api/actions",
            json!({"type": "acpSpawn", "harness": stand_in.harness, "cwd": world.path("proj")}),
        );
        assert_eq!((status, why.as_str()), (502, "no credentials"));
        // The agent waits for its next request. Nothing lists it, so nothing
        // would ever end it, and each new try would add another.
        assert_eq!(settled(&written(&agent.pids), 0), 0);
    }
}

#[test]
fn two_resumes_of_one_session_at_once_leave_one_agent_running() {
    let world = World::new();
    world.session("s-closed", "Closed work", &[user("u1", "start")]);
    // Slow enough that the second request comes while the first is resuming.
    let agent = world.acp_agent(AcpAgent {
        slow_start: true,
        ..AcpAgent::default()
    });
    let server = world.serve();

    std::thread::scope(|scope| {
        let resume = || {
            server.post(
                "/api/actions",
                json!({"type": "acpResume", "session": "s-closed"}),
            )
        };
        let first = scope.spawn(resume);
        let second = scope.spawn(resume);
        assert_eq!(first.join().unwrap().0, 200);
        assert_eq!(second.join().unwrap().0, 200);
    });
    // The session has one agent: the second resume waited for the first
    // and found the session hosted.
    assert_eq!(settled(&written(&agent.pids), 1), 1);
}

#[test]
fn a_reply_waits_for_a_resume_under_way_instead_of_forking() {
    let world = World::new();
    world.session("s-closed", "Closed work", &[user("u1", "start")]);
    world.hold(&[]);
    // Like omp, the agent holds a session from the moment it resumes it,
    // which is before the daemon hears that it has.
    let agent = world.acp_agent(AcpAgent {
        holds_resumed: true,
        ..AcpAgent::default()
    });
    let server = world.serve();
    let closed = server.get("/api/history");
    assert_eq!(
        session(&closed, "s-closed")["controlMode"],
        "resumableViaAcp"
    );

    std::thread::scope(|scope| {
        let resumed = scope.spawn(|| {
            server.post(
                "/api/actions",
                json!({"type": "acpResume", "session": "s-closed"}),
            )
        });
        // The daemon's own agent holds the session now. A reply sent at
        // this moment must not take that agent for a terminal and fork.
        logged(&world.path("lease.json"), "s-closed");
        let bearer = format!("Bearer {}", server.token);
        let reply = server.send(
            "POST",
            "/api/actions",
            &[("Authorization", bearer.as_str())],
            &json!({"type": "sessionPrompt", "session": "s-closed", "text": "continue"})
                .to_string(),
        );
        assert_eq!(reply.status, 200, "{}", reply.body);
        let told: Value = serde_json::from_str(&reply.body).unwrap();
        assert_eq!(
            (&told["sessionId"], &told["supersededSessionId"]),
            (&json!("s-closed"), &Value::Null)
        );
        assert_eq!(resumed.join().unwrap().0, 200);
    });
    let log = logged(&agent.log, r#""message":"continue""#);
    assert!(!log.contains("--fork"), "{log}");
    assert_eq!(settled(&written(&agent.pids), 1), 1);
}

#[test]
fn acp_drives_spawn_streaming_permissions_fork_and_lazy_resume() {
    let world = World::new();
    // Closed session `s-closed` sits on disk without an active terminal lease.
    world.session("s-closed", "Closed work", &[user("u1", "start")]);
    world.hold(&[]);
    let agent = world.acp_agent(AcpAgent::default());

    let server = world.serve();
    let mut events = server.events();

    // 1. Spawn a fresh omp session and verify it appears live with `acpHosted`.
    let proj = world.path("proj");
    let spawn_reply = server.send(
        "POST",
        "/api/actions",
        &[("Authorization", &format!("Bearer {}", server.token))],
        &json!({
            "type": "acpSpawn",
            "harness": "omp",
            "cwd": proj.to_str().unwrap(),
        })
        .to_string(),
    );
    assert_eq!(spawn_reply.status, 200, "{}", spawn_reply.body);
    let spawned: Value = serde_json::from_str(&spawn_reply.body).unwrap();
    assert_eq!(spawned["sessionId"], "acp-new-1");

    let graph = server.wait_for(|g| {
        g["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["id"] == "acp-new-1")
    });
    assert_eq!(session(&graph, "acp-new-1")["controlMode"], "acpHosted");

    // 2. Prompt with `need-perm`: stream partial chunk, surface WaitingOnUser + permission, then approve!
    let (status, _) = server.post(
        "/api/actions",
        json!({
            "type": "sessionPrompt",
            "session": "acp-new-1",
            "text": "need-perm",
            "deliverAs": "steer"
        }),
    );
    assert_eq!(status, 200);

    events.next("partial", |p| {
        p["session"] == "acp-new-1" && p["text"] == "Checking permission..."
    });
    let blocked_graph =
        server.wait_for(|g| !g["pendingPermissions"].as_array().is_none_or(Vec::is_empty));
    assert_eq!(
        session(&blocked_graph, "acp-new-1")["activity"],
        "waitingOnUser"
    );
    let req_id = blocked_graph["pendingPermissions"][0]["requestId"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        blocked_graph["pendingPermissions"][0]["title"],
        "Run test suite"
    );

    let (perm_status, _) = server.post(
        "/api/actions",
        json!({
            "type": "resolvePermission",
            "session": "acp-new-1",
            "requestId": req_id,
            "optionId": OMP.approve
        }),
    );
    assert_eq!(perm_status, 200);
    events.next("partial", |p| {
        p["session"] == "acp-new-1" && p["text"] == "Checking permission... Approved!"
    });

    // 3. Lazy resume: replying to closed `s-closed` wakes it into ACP automatically.
    let (wake_status, wake_err) =
        server.post("/api/sessions/s-closed/prompt", json!({"text": "continue"}));
    assert_eq!(wake_status, 204, "{wake_err}");
    let woken = server.wait_for(|g| {
        g["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["id"] == "s-closed" && s["controlMode"] == "acpHosted")
    });
    assert_eq!(session(&woken, "s-closed")["liveness"], "live");

    // 4. Fork `s-closed` and close `acp-new-1`.
    let (fork_status, _) = server.post(
        "/api/actions",
        json!({"type": "acpFork", "session": "s-closed", "prompt": "explore alternative"}),
    );
    assert_eq!(fork_status, 200);
    let _ = server.wait_for(|g| {
        g["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["id"] == "acp-fork-1")
    });

    let (close_status, _) = server.post(
        "/api/actions",
        json!({"type": "acpClose", "session": "acp-new-1"}),
    );
    assert_eq!(close_status, 200);

    let log = logged(&agent.log, "closed acp-new-1");
    assert!(log.contains(OMP.approved), "{log}");
}

#[test]
fn session_prompt_action_auto_resumes_closed_and_auto_forks_unbridged_live_sessions() {
    let world = World::new();
    world.session("s-closed", "Closed session", &[user("u1", "start")]);
    world.session("s-live-ext", "Live terminal TUI", &[user("u1", "working")]);
    world.hold(&["s-live-ext"]);
    let agent = world.acp_agent(AcpAgent::default());
    let server = world.serve();

    // 1. `sessionPrompt` on closed `s-closed` automatically wakes it via ACP in place.
    let wake_reply = server.send(
        "POST",
        "/api/actions",
        &[("Authorization", &format!("Bearer {}", server.token))],
        &json!({
            "type": "sessionPrompt",
            "session": "s-closed",
            "text": "resume seamlessly"
        })
        .to_string(),
    );
    assert_eq!(wake_reply.status, 200, "{}", wake_reply.body);
    let wake_body: Value = serde_json::from_str(&wake_reply.body).unwrap();
    assert_eq!(wake_body["sessionId"], "s-closed");
    assert!(wake_body["supersededSessionId"].is_null());

    // 2. `sessionPrompt` on unbridged live TUI `s-live-ext` automatically forks over ACP,
    // sends the prompt, and marks `s-live-ext` superseded by the new ACP session.
    let fork_reply = server.send(
        "POST",
        "/api/actions",
        &[("Authorization", &format!("Bearer {}", server.token))],
        &json!({
            "type": "sessionPrompt",
            "session": "s-live-ext",
            "text": "take over from switchboard"
        })
        .to_string(),
    );
    assert_eq!(fork_reply.status, 200, "{}", fork_reply.body);
    let fork_body: Value = serde_json::from_str(&fork_reply.body).unwrap();
    assert_eq!(fork_body["sessionId"], "acp-fork-1");
    assert_eq!(fork_body["supersededSessionId"], "s-live-ext");

    let updated = server.wait_for(|g| {
        session(g, "s-live-ext")["supersededBy"] == "acp-fork-1"
            && g["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["id"] == "acp-fork-1" && s["controlMode"] == "acpHosted")
    });
    assert_eq!(session(&updated, "s-closed")["controlMode"], "acpHosted");
    let log = logged(&agent.log, "take over from switchboard");
    assert!(log.contains("resume seamlessly"), "{log}");
}

#[test]
fn bridge_supports_steering_queue_pinning_and_full_entry_loading() {
    let world = World::new();
    let long_prompt = format!("LONG-START-{}", "x".repeat(18_000));
    world.session("s1", "Bridge session", &[user("u-long", &long_prompt)]);
    world.hold(&["s1"]);
    let server = world.serve();

    // Conversation clips at 16,000 chars; `/entries/{id}` returns the full 18,011 chars.
    let conv = server.get("/api/sessions/s1/conversation");
    assert_eq!(conv["turns"][0]["truncated"], true);
    assert_eq!(conv["turns"][0]["text"].as_str().unwrap().len(), 16_000);
    let full = server.get("/api/sessions/s1/entries/u-long");
    assert_eq!(full["truncated"], false);
    assert_eq!(full["text"].as_str().unwrap().len(), long_prompt.len());

    // Extension connects with activeTool + queued follow-up and pins via `/link`.
    let mut extension = world.extension();
    extension.say(json!({
        "type": "hello",
        "session": "s1",
        "working": true,
        "activeTool": "bash",
        "queued": ["after tests, push"]
    }));
    let mut events = server.events();
    events.next("links", |links| {
        *links
            == json!([{
                "session": "s1",
                "working": true,
                "activeTool": "bash",
                "queued": ["after tests, push"]
            }])
    });

    extension.say(json!({
        "type": "pin",
        "target": "https://github.com/acme/widgets/pull/101"
    }));
    let with_pin =
        server.wait_for(|g| edges(g, "s1").contains(&pair("acme/widgets#101", "pinned")));
    assert_eq!(session(&with_pin, "s1")["controlMode"], "bridgeAttached");

    // Steering command forwards `"deliverAs": "steer"` over extension.sock.
    std::thread::scope(|scope| {
        let sent = scope.spawn(|| {
            server.post(
                "/api/sessions/s1/prompt",
                json!({"text": "steer right now", "id": "m-steer", "deliverAs": "steer"}),
            )
        });
        let cmd = extension.answer(json!({"ok": true}));
        assert_eq!(cmd["deliverAs"], "steer");
        assert_eq!(sent.join().unwrap().0, 204);
    });
}

#[test]
fn keymap_config_defaults_to_hjkl_and_supports_ijkl_and_overrides() {
    let world = World::new();
    let default_srv = world.serve();
    let cfg = default_srv.get("/api/config");
    assert_eq!(cfg["keymap"], "hjkl");
    assert_eq!(cfg["bindings"]["normal"]["j"], "nav.down");
    assert_eq!(cfg["bindings"]["normal"]["i"], "mode.insert");
    drop(default_srv);

    let mut child = world
        .command()
        .args([
            "--keymap",
            "ijkl",
            "--bind",
            "normal:h=mode.insert",
            "serve",
            "--port",
            "0",
            "--poll-seconds",
            "3600",
        ])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let port: u16 = line.trim().rsplit(':').next().unwrap().parse().unwrap();
    let printed = world.run(&["login-url", "--port", &format!("{port}")]);
    let (_, token) = String::from_utf8(printed.stdout)
        .unwrap()
        .trim()
        .split_once("/#token=")
        .map(|(a, b)| (a.to_owned(), b.to_owned()))
        .unwrap();
    let ijkl_srv = Server { child, port, token };

    let cfg2 = ijkl_srv.get("/api/config");
    assert_eq!(cfg2["keymap"], "ijkl");
    assert_eq!(cfg2["bindings"]["normal"]["i"], "nav.up");
    assert_eq!(cfg2["bindings"]["normal"]["j"], "nav.left");
    assert_eq!(cfg2["bindings"]["normal"]["k"], "nav.down");
    assert_eq!(cfg2["bindings"]["normal"]["l"], "nav.right");
    assert_eq!(cfg2["bindings"]["normal"]["I"], "mode.insert");
    assert_eq!(cfg2["bindings"]["normal"]["h"], "mode.insert");
    assert_eq!(cfg2["bindings"]["leader"][" "], "picker.all");
    assert_eq!(cfg2["bindings"]["leader"]["s s"], "sidebar.sessions");
    assert_eq!(cfg2["bindings"]["leader"]["s r"], "review.open");
    assert_eq!(cfg2["bindings"]["leader"]["w"], "sidebar.workstreams");
    assert_eq!(cfg2["bindings"]["leader"]["p"], "sidebar.prs");
    assert_eq!(cfg2["bindings"]["leader"]["r"], "sidebar.reviews");
    assert_eq!(cfg2["bindings"]["leader"]["o"], "sidebar.objects");
    assert_eq!(cfg2["bindings"]["leader"]["g l"], "entity.link");
}

const BASE: &str = "1111111111111111111111111111111111111111";
const HEAD: &str = "2222222222222222222222222222222222222222";
const FORK: &str = "3333333333333333333333333333333333333333";
const BLOCK_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const BLOCK_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
/// When every stand-in session starts, `2026-01-01T00:00:00.000Z`, as the
/// seconds git is given.
const STARTED: &str = "--before=1767225600";

/// Replaces git, and adds trueflow, with stand-ins for what a review asks.
/// git answers each question from the file of `review/` named after it and
/// says no when there is none. trueflow prints files of the working tree it
/// is run in. Both log their arguments.
fn review_tools(world: &World) {
    fs::create_dir_all(world.path("review")).unwrap();
    let at = |name: &str| world.path(name).display().to_string();
    world.program(
        "git",
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >>'{log}'\ncase \"$*\" in\n\
             *'--quiet HEAD^{{commit}}'*) exec cat '{dir}/head' ;;\n\
             *'rev-parse --verify'*) exec cat '{dir}/revision' ;;\n\
             *symbolic-ref*) exec cat '{dir}/branch' ;;\n\
             *for-each-ref*) exec cat '{dir}/trunks' ;;\n\
             *merge-base*) exec cat '{dir}/merge-base' ;;\n\
             *'rev-list --count'*) exec cat '{dir}/count' ;;\n\
             *rev-list*) exec cat '{dir}/before' ;;\n\
             *'diff --numstat'*) exec cat '{dir}/numstat' ;;\n\
             *'diff --no-ext-diff'*) exec cat '{dir}/diff' ;;\n\
             *' log --no-color'*) exec cat '{dir}/log' ;;\n\
             *ls-files*) exec cat '{dir}/files' ;;\n\
             *cat-file*) exec cat '{dir}/in-base' ;;\n\
             *rev-parse*) exec cat '{branch}' ;;\n\
             *) exec cat '{remote}' ;;\nesac\n",
            log = at("git.log"),
            dir = at("review"),
            branch = at("branch"),
            remote = at("remote"),
        ),
    );
    world.program(
        "trueflow",
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >>'{log}'\ncase \"$*\" in\n\
             *'--pass focused'*) exec cat trueflow-focused.json ;;\n\
             *' review '*) [ -e trueflow-review.json ] || {{\n\
             printf 'warning: a.bin is not text\\n\\nError: the revision could not be resolved\\n\\nCaused by:\\n    0: x\\n' >&2\n\
             exit 1\n}}\nexec cat trueflow-review.json ;;\n\
             *' log '*) exec cat trueflow-log.json ;;\n\
             *' mark '*) [ ! -e trueflow-refuses ] || {{\n\
             echo 'Error: the store is locked' >&2\nexit 1\n}} ;;\n\
             *) exit 2 ;;\nesac\n",
            log = at("trueflow.log"),
        ),
    );
}

/// Sets the stand-in git's answer to one question of a review; without an
/// answer it says no.
fn git_says(world: &World, question: &str, answer: Option<&str>) {
    let path = world.path(&format!("review/{question}"));
    match answer {
        Some(answer) => fs::write(path, format!("{answer}\n")).unwrap(),
        None => drop(fs::remove_file(path)),
    }
}

/// Sets what the stand-in trueflow prints, run in the working tree `proj`,
/// as the blocks without an approval and as the records of the store.
fn trueflow_prints(world: &World, review: &Value, log: &Value) {
    fs::write(world.path("proj/trueflow-review.json"), review.to_string()).unwrap();
    fs::write(world.path("proj/trueflow-log.json"), log.to_string()).unwrap();
}

/// A block as `trueflow review --json` prints one.
fn block(hash: &str, kind: &str, lines: (usize, usize), content: &str) -> Value {
    json!({"hash": hash, "content": content, "kind": kind, "tags": [], "complexity": 0,
           "start_line": lines.0, "end_line": lines.1, "start_byte": 0, "end_byte": content.len()})
}

/// A record of a review of a block's text, as `trueflow log --json` prints one.
fn record(hash: &str, path: &str, verdict: &str, at: i64, note: Option<&str>) -> Value {
    json!({"id": format!("r{at}"), "version": 5, "target": {"kind": "block", "hash": hash},
           "check": "review", "verdict": verdict,
           "identity": {"type": "email", "email": "me@example.test"},
           "repo_ref": {"type": "vcs", "system": "git", "revision": HEAD},
           "block_state": "committed", "timestamp": at, "path_hint": path, "line_hint": null,
           "note": note, "comment_scope": null, "comment_context": null, "tags": null})
}

/// The lines the stand-in `program` logged that hold `word`.
fn asked_of(world: &World, program: &str, word: &str) -> Vec<String> {
    fs::read_to_string(world.path(&format!("{program}.log")))
        .unwrap_or_default()
        .lines()
        .filter(|line| line.contains(word))
        .map(str::to_owned)
        .collect()
}

/// The files of a review, in its order, each with who is taken to have
/// written it.
fn owners(review: &Value) -> Vec<(String, Value)> {
    review["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| {
            (
                file["path"].as_str().unwrap().to_owned(),
                file["owner"].clone(),
            )
        })
        .collect()
}

/// How a review names the one session that wrote a file.
fn written_by(session: &str) -> Value {
    json!({"kind": "session", "session": session})
}

/// Sends a JSON body as the page does; the status and the body come back.
fn post(server: &Server, path: &str, body: &Value) -> (u16, Value) {
    let bearer = format!("Bearer {}", server.token);
    let headers = [("Authorization", bearer.as_str())];
    let reply = server.send("POST", path, &headers, &body.to_string());
    let body = serde_json::from_str(&reply.body).unwrap_or(Value::Null);
    (reply.status, body)
}

/// Sends an action as the page does; the status and the body come back.
fn act(server: &Server, action: Value) -> (u16, Value) {
    post(server, "/api/actions", &action)
}

/// A plan as the daemon sends one: that of a review that is not narrowed,
/// with `changes` laid over it.
fn plan(changes: Value) -> Value {
    let mut plan = json!({"range": {"kind": "session"}, "files": [], "dirs": [], "only": [],
                          "exclude": [], "pass": {"kind": "full"}});
    for (part, value) in changes.as_object().unwrap() {
        plan[part] = value.clone();
    }
    plan
}

/// `text` as it rides in the query of an address.
fn in_query(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' => char::from(byte).to_string(),
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

/// The review of `session` narrowed to `plan`, as the page asks for it.
fn planned_review(server: &Server, session: &str, plan: &Value) -> Value {
    let plan = in_query(&plan.to_string());
    server.get(&format!("/api/sessions/{session}/review?plan={plan}"))
}

/// What the daemon makes of a reviewer's words about the work of `session`.
fn plan_for(server: &Server, session: &str, words: &str) -> Value {
    let path = format!("/api/sessions/{session}/review/plan");
    let (status, body) = post(server, &path, &json!({"intent": words}));
    assert_eq!(status, 200, "{body}");
    body
}

/// What follows `flag` among the arguments of one run of a program.
fn flag<'a>(run: &'a [String], flag: &str) -> &'a str {
    let at = run
        .iter()
        .position(|argument| argument == flag)
        .unwrap_or_else(|| panic!("no {flag} in {run:?}"));
    &run[at + 1]
}

/// The model each question about `task` was put to.
fn models_asked(world: &World, task: &str) -> Vec<String> {
    world
        .asked_with(task)
        .iter()
        .map(|run| flag(run, "--model").to_owned())
        .collect()
}

/// Sets the files the stand-in git says the session's commits change,
/// each with the lines added to it and removed from it.
fn git_counts(world: &World, files: &[(u32, u32, &str)]) {
    let records: String = files
        .iter()
        .map(|(added, removed, path)| format!("{added}\t{removed}\t{path}\0"))
        .collect();
    git_says(world, "numstat", Some(&records));
}

/// A verdict on the block `BLOCK_A` of `src/lib.rs`, as the page sends one.
fn verdict(session: &str, verdict: &str, note: Option<&str>) -> Value {
    json!({"type": "reviewMark", "session": session, "fingerprint": BLOCK_A,
           "path": "src/lib.rs", "startLine": 10, "endLine": 14, "kind": "function",
           "head": HEAD, "verdict": verdict, "note": note})
}

#[test]
fn a_session_s_review_lists_the_blocks_of_its_commits_with_what_was_last_said_of_each() {
    let world = World::new();
    review_tools(&world);
    let lib = world.path("proj/src/lib.rs");
    world.session(
        "s1",
        "One",
        &[user("u1", "hi"), writes("a1", "c1", lib.to_str().unwrap())],
    );
    world.hold(&["s1"]);
    git_says(&world, "head", Some(HEAD));
    git_says(&world, "branch", Some("master"));
    git_says(&world, "before", Some(BASE));
    let mut gone = block(BLOCK_B, "function", (4, 7), "fn b() {}");
    gone["change"] = json!("deleted");
    let mut removal = record(BLOCK_B, "src/lib.rs", "comment", 120, Some("why drop it?"));
    removal["block_deletion"] = json!({"head_revision": HEAD});
    let mut whole_file = record(BLOCK_A, "src/lib.rs", "rejected", 400, Some("the file"));
    whole_file["target"]["kind"] = json!("file");
    let mut other_check = record(BLOCK_A, "src/lib.rs", "rejected", 500, Some("unsafe"));
    other_check["check"] = json!("security");
    trueflow_prints(
        &world,
        &json!([
            {"path": "src/lib.rs", "language": "Rust", "blocks": [
                block(BLOCK_A, "function", (0, 1), "fn a() {}"), gone]},
            {"path": "README.md", "language": "Markdown", "blocks": [
                block(BLOCK_A, "CodeBlock", (2, 3), "fn a() {}")]},
        ]),
        // Newest first, as trueflow prints them.
        &json!([
            other_check,
            whole_file,
            record(
                BLOCK_A,
                "elsewhere.rs",
                "rejected",
                300,
                Some("another file's copy")
            ),
            record(BLOCK_A, "src/lib.rs", "rejected", 200, Some("name it")),
            // An approval of the text says nothing of its removal.
            record(BLOCK_B, "src/lib.rs", "approved", 150, None),
            removal,
            record(BLOCK_A, "src/lib.rs", "comment", 100, Some("an older word")),
        ]),
    );
    let server = world.serve();

    let said =
        |verdict: &str, note: &str, at: i64| json!({"verdict": verdict, "note": note, "at": at});
    assert_eq!(
        server.get("/api/sessions/s1/review"),
        json!({
            "state": "ready",
            "scope": {"worktree": world.path("proj"), "branch": "master", "head": HEAD,
                      "basis": "sessionStart", "base": BASE},
            "plan": plan(json!({})),
            "asked": ["--target", format!("rev:{BASE}..{HEAD}")],
            "mixed": true,
            "focus": null,
            "pending": 3,
            "omitted": 0,
            "files": [
                {"path": "src/lib.rs", "language": "Rust", "owner": written_by("s1"), "blocks": [
                    {"hash": BLOCK_A, "kind": "function", "startLine": 0, "endLine": 1,
                     "change": "content", "text": "fn a() {}", "cut": false,
                     "said": said("rejected", "name it", 200), "reading": null},
                    {"hash": BLOCK_B, "kind": "function", "startLine": 4, "endLine": 7,
                     "change": "deleted", "text": "fn b() {}", "cut": false,
                     "said": said("comment", "why drop it?", 120), "reading": null}]},
                {"path": "README.md", "language": "Markdown", "owner": {"kind": "unknown"}, "blocks": [
                    {"hash": BLOCK_A, "kind": "CodeBlock", "startLine": 2, "endLine": 3,
                     "change": "content", "text": "fn a() {}", "cut": false, "said": null,
                     "reading": null}]},
            ],
        })
    );

    // The commits are those made since the session started, and trueflow
    // is asked without leaving a log file in the session's folder.
    let since = asked_of(&world, "git", "rev-list");
    assert!(
        since[0].ends_with(&format!("rev-list -1 {STARTED} HEAD")),
        "{since:?}"
    );
    assert_eq!(
        asked_of(&world, "trueflow", " review "),
        [format!(
            "--logging-mode stderr review --json --target rev:{BASE}..{HEAD}"
        )]
    );
    assert_eq!(
        asked_of(&world, "trueflow", " log "),
        ["--logging-mode stderr log --json --all"]
    );
}

#[test]
fn a_session_s_work_is_measured_from_its_own_branch_or_from_when_it_started() {
    let world = World::new();
    review_tools(&world);
    world.session("s1", "One", &[user("u1", "hi")]);
    // Half past nine in Tokyo is the same moment as half past midnight UTC.
    world.session_with_header(
        "s2",
        "Two",
        json!({"timestamp": "2026-01-01T09:30:00.25+09:00"}),
        &[user("u1", "hi")],
    );
    world.hold(&["s1", "s2"]);
    git_says(&world, "head", Some(HEAD));
    trueflow_prints(&world, &json!([]), &json!([]));
    let server = world.serve();
    let scope = |session: &str| {
        let review = server.get(&format!("/api/sessions/{session}/review"));
        (review["state"].clone(), review["scope"].clone())
    };
    let ready = json!("ready");

    // A branch of its own: the commits no trunk has, from the newest
    // commit it shares with any of them.
    git_says(&world, "branch", Some("feature"));
    git_says(
        &world,
        "trunks",
        Some("refs/heads/master\nrefs/remotes/origin/master"),
    );
    git_says(&world, "merge-base", Some(FORK));
    let on_branch = json!({"worktree": world.path("proj"), "branch": "feature", "head": HEAD,
                           "basis": "branch", "trunk": "master", "base": FORK});
    assert_eq!(scope("s1"), (ready.clone(), on_branch));
    let merged = asked_of(&world, "git", "merge-base");
    assert!(
        merged[0].ends_with("merge-base HEAD refs/heads/master refs/remotes/origin/master"),
        "{merged:?}"
    );
    assert_eq!(
        asked_of(&world, "trueflow", " review "),
        [format!(
            "--logging-mode stderr review --json --target rev:{FORK}..{HEAD}"
        )]
    );

    // Once merged the branch has nothing the trunk lacks, so its work is
    // what was committed since the session started.
    git_says(&world, "merge-base", Some(HEAD));
    git_says(&world, "before", Some(BASE));
    let since_start = |branch: Value| {
        json!({"worktree": world.path("proj"), "branch": branch, "head": HEAD,
               "basis": "sessionStart", "base": BASE})
    };
    assert_eq!(scope("s1"), (ready.clone(), since_start(json!("feature"))));
    // The same holds on the trunk, with no branch checked out, and where
    // the repository has no trunk to measure a branch against.
    git_says(&world, "branch", Some("main"));
    assert_eq!(scope("s1"), (ready.clone(), since_start(json!("main"))));
    git_says(&world, "branch", None);
    assert_eq!(scope("s1"), (ready.clone(), since_start(Value::Null)));
    git_says(&world, "branch", Some("feature"));
    git_says(&world, "trunks", Some(""));
    assert_eq!(scope("s1"), (ready.clone(), since_start(json!("feature"))));

    // A start written with a zone and a fraction is the same moment.
    assert_eq!(scope("s2").0, ready);
    let since: Vec<String> = asked_of(&world, "git", "rev-list")
        .iter()
        .map(|line| line.rsplit_once("rev-list ").unwrap().1.to_owned())
        .collect();
    assert_eq!(since.first().unwrap(), &format!("-1 {STARTED} HEAD"));
    assert_eq!(since.last().unwrap(), "-1 --before=1767227400 HEAD");

    // No commit since the start: there is nothing to ask trueflow.
    git_says(&world, "before", Some(HEAD));
    let asked = asked_of(&world, "trueflow", " review ").len();
    assert_eq!(scope("s1").0, json!("noChanges"));
    assert_eq!(asked_of(&world, "trueflow", " review ").len(), asked);

    // No commit older than the session: all the working tree holds.
    git_says(&world, "before", Some(""));
    let fresh = json!({"worktree": world.path("proj"), "branch": "feature", "head": HEAD,
                       "basis": "newRepository"});
    assert_eq!(scope("s1"), (ready, fresh));
    assert_eq!(
        asked_of(&world, "trueflow", " review ").last().unwrap(),
        "--logging-mode stderr review --json --all"
    );
}

#[test]
fn a_review_that_cannot_be_shown_says_why() {
    let world = World::new();
    review_tools(&world);
    world.session("s1", "One", &[user("u1", "hi")]);
    world.session_with_header(
        "s2",
        "Two",
        json!({"timestamp": "soon"}),
        &[user("u1", "hi")],
    );
    world.session_with_header(
        "s3",
        "Three",
        json!({"cwd": "/nowhere"}),
        &[user("u1", "hi")],
    );
    world.hold(&["s1", "s2", "s3"]);
    let server = world.serve();
    let review = |session: &str| server.get(&format!("/api/sessions/{session}/review"));
    let failed = |program: &str, detail: &str| json!({"state": "unavailable", "reason": "failed", "program": program, "detail": detail});

    // No commit to review, and no folder to look in.
    let nothing = json!({"state": "unavailable", "reason": "noRepository"});
    assert_eq!(review("s1"), nothing);
    assert_eq!(review("s3"), nothing);

    // On the trunk, a session that does not say when it started has no
    // place its work begins.
    git_says(&world, "head", Some(HEAD));
    git_says(&world, "branch", Some("master"));
    assert_eq!(
        review("s2"),
        json!({"state": "unavailable", "reason": "noStart"})
    );

    // git or trueflow failing is told with the first thing it said.
    assert_eq!(review("s1")["program"], "git");
    git_says(&world, "before", Some(BASE));
    assert_eq!(
        review("s1"),
        failed("trueflow", "Error: the revision could not be resolved")
    );

    // Output that is not a review is not shown as one.
    trueflow_prints(&world, &json!({"files": []}), &json!([]));
    let unread = review("s1");
    assert_eq!(unread["program"], "trueflow");
    let detail = unread["detail"].as_str().unwrap();
    assert!(
        detail.starts_with("it printed what is not a review"),
        "{detail}"
    );
    let mut odd = block(BLOCK_A, "function", (0, 1), "fn a() {}");
    odd["change"] = json!("renamed");
    trueflow_prints(
        &world,
        &json!([{"path": "a.rs", "language": "Rust", "blocks": [odd]}]),
        &json!([]),
    );
    assert_eq!(review("s1")["state"], "unavailable");

    assert_eq!(
        server.request("GET", "/api/sessions/nope/review", &[]).0,
        404
    );
}

#[test]
fn a_queue_longer_than_the_page_takes_is_cut_and_keeps_the_files_the_session_wrote() {
    let world = World::new();
    review_tools(&world);
    let own = world.path("proj/b.rs");
    world.session(
        "s1",
        "One",
        &[user("u1", "hi"), writes("a1", "c1", own.to_str().unwrap())],
    );
    world.hold(&["s1"]);
    git_says(&world, "head", Some(HEAD));
    git_says(&world, "branch", Some("master"));
    git_says(&world, "before", Some(BASE));
    // One byte, then two-byte letters: the cut may not fall inside one.
    let long = format!("x{}", "é".repeat(20_000));
    let mut others = vec![block(BLOCK_B, "function", (0, 1), &long)];
    others.extend((1..400).map(|line| block(BLOCK_A, "function", (line, line + 1), "fn a() {}")));
    // trueflow reads `a.rs` first; the session's own file comes after it.
    trueflow_prints(
        &world,
        &json!([
            {"path": "a.rs", "language": "Rust", "blocks": others},
            {"path": "b.rs", "language": "Rust", "blocks": [
                block(BLOCK_A, "function", (0, 1), "fn a() {}"),
                block(BLOCK_B, "function", (2, 3), "fn b() {}")]},
        ]),
        &json!([]),
    );
    let server = world.serve();

    let review = server.get("/api/sessions/s1/review");
    assert_eq!(
        (&review["pending"], &review["omitted"]),
        (&json!(402), &json!(2))
    );
    let sizes: Vec<usize> = review["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["blocks"].as_array().unwrap().len())
        .collect();
    assert_eq!(sizes, [2, 398]);
    assert_eq!(
        owners(&review),
        [
            ("b.rs".to_owned(), written_by("s1")),
            ("a.rs".to_owned(), json!({"kind": "unknown"}))
        ]
    );
    let long = &review["files"][1]["blocks"][0];
    assert_eq!(long["cut"], true);
    assert_eq!(long["text"].as_str().unwrap().len(), 32 * 1024 - 1);
    assert_eq!(review["files"][1]["blocks"][1]["cut"], false);

    // On a branch of its own every commit is the session's, so trueflow's
    // order stands.
    git_says(&world, "branch", Some("feature"));
    git_says(&world, "trunks", Some("refs/heads/master"));
    git_says(&world, "merge-base", Some(FORK));
    let review = server.get("/api/sessions/s1/review");
    assert_eq!(review["files"][0]["path"], "a.rs");
    assert_eq!(review["files"].as_array().unwrap().len(), 1);
}

#[test]
fn a_verdict_is_recorded_through_trueflow_and_a_rejection_is_sent_to_the_session() {
    let world = World::new();
    review_tools(&world);
    let lib = world.path("proj/src/lib.rs");
    world.session(
        "s1",
        "One",
        &[user("u1", "hi"), writes("a1", "c1", lib.to_str().unwrap())],
    );
    world.hold(&["s1"]);
    git_says(&world, "head", Some(HEAD));
    git_says(&world, "branch", Some("master"));
    git_says(&world, "before", Some(BASE));
    let server = world.serve();
    let mut extension = world.extension();
    extension.say(json!({"type": "hello", "session": "s1", "working": false}));
    server.events().next("links", |links| {
        *links == json!([{"session": "s1", "working": false}])
    });
    let marks = || asked_of(&world, "trueflow", " mark ");
    let mark =
        |rest: &str| format!("--logging-mode stderr mark --fingerprint={BLOCK_A} --verdict={rest}");

    // An approval is recorded and says nothing to the session.
    let approved = act(&server, verdict("s1", "approved", None));
    assert_eq!(
        approved,
        (200, json!({"ok": true, "feedback": {"state": "none"}}))
    );
    assert_eq!(
        marks(),
        [mark("approved --path=src/lib.rs --line=10 --quiet")]
    );

    std::thread::scope(|scope| {
        // A rejection is recorded, then the session is told where the
        // block is and what was said, under the page's name for the
        // message. The note may start with a dash.
        let mut rejected = verdict("s1", "rejected", Some("- name it\n- test it"));
        rejected["id"] = json!("note-1");
        let sent = scope.spawn(|| act(&server, rejected));
        let command = extension.answer(json!({"ok": true}));
        assert_eq!(
            command,
            json!({"type": "command", "requestId": command["requestId"], "session": "s1",
            "action": "prompt", "promptId": "note-1",
            "text": format!(
                "Review feedback from trueflow via Switchboard.\n\n\
                 `src/lib.rs`, lines 11-14 (function), as of commit {}\n\
                 Verdict: rejected\n\n- name it\n- test it",
                &HEAD[..12]
            )})
        );
        assert_eq!(
            sent.join().unwrap(),
            (
                200,
                json!({"ok": true, "feedback": {"state": "delivered", "sessionId": "s1"}})
            )
        );
        // The note is one argument, its second line and all.
        assert_eq!(
            fs::read_to_string(world.path("trueflow.log"))
                .unwrap()
                .lines()
                .skip(1)
                .collect::<Vec<_>>(),
            [
                mark("rejected --path=src/lib.rs --line=10 --quiet --note=- name it").as_str(),
                "- test it",
            ]
        );

        // A comment on a removal names the commit that removes the block.
        let mut removal = verdict("s1", "comment", Some("why drop it?"));
        removal["change"] = json!("deleted");
        removal["endLine"] = json!(11);
        let sent = scope.spawn(|| act(&server, removal));
        let command = extension.answer(json!({"ok": true}));
        assert_eq!(
            command["text"],
            format!(
                "Review feedback from trueflow via Switchboard.\n\n\
                 `src/lib.rs`, line 11 (function), removed in commit {}\n\
                 Verdict on removal: comment\n\nwhy drop it?",
                &HEAD[..12]
            )
        );
        assert_eq!(sent.join().unwrap().1["feedback"]["state"], "delivered");
        assert_eq!(
            marks().last().unwrap(),
            &format!(
                "{} --note=why drop it? --deleted-in={HEAD}",
                mark("comment --path=src/lib.rs --line=10 --quiet")
            )
        );

        // What trueflow did not record is not sent on.
        fs::write(world.path("proj/trueflow-refuses"), "").unwrap();
        let refused = act(&server, verdict("s1", "rejected", Some("not kept")));
        assert_eq!(
            refused,
            (
                502,
                json!({"error": "trueflow did not record it: Error: the store is locked"})
            )
        );
        fs::remove_file(world.path("proj/trueflow-refuses")).unwrap();

        // A session that refuses the message leaves the verdict recorded,
        // and the page is given the message to send again.
        let mut unheard = verdict("s1", "comment", Some("see the test"));
        unheard["id"] = json!("note-2");
        let sent = scope.spawn(|| act(&server, unheard));
        let command =
            extension.answer(json!({"ok": false, "error": "Session no longer connected"}));
        assert_eq!(
            command["text"].as_str().unwrap().lines().last(),
            Some("see the test")
        );
        let (status, body) = sent.join().unwrap();
        assert_eq!(status, 200);
        assert_eq!(
            body["feedback"],
            json!({"state": "undelivered", "sessionId": "s1",
                   "reason": "Session no longer connected",
                   "text": command["text"], "id": "note-2"})
        );
        assert!(marks().last().unwrap().ends_with("--note=see the test"));

        // A session that takes the message and does not answer may have it.
        let sent = scope.spawn(|| act(&server, verdict("s1", "comment", Some("one more"))));
        let command = extension.hear();
        drop(extension);
        assert_eq!(
            sent.join().unwrap().1["feedback"],
            json!({"state": "unknown", "sessionId": "s1", "text": command["text"], "id": null})
        );
    });
}

#[test]
fn a_verdict_that_does_not_say_which_block_or_why_is_not_recorded() {
    let world = World::new();
    review_tools(&world);
    world.session("s1", "One", &[user("u1", "hi")]);
    world.session_with_header(
        "s3",
        "Three",
        json!({"cwd": "/nowhere"}),
        &[user("u1", "hi")],
    );
    world.hold(&["s1", "s3"]);
    let server = world.serve();
    let changed = |field: &str, value: Value| {
        let mut action = verdict("s1", "rejected", Some("why"));
        action[field] = value;
        act(&server, action).0
    };

    assert_eq!(changed("fingerprint", json!("aaaa")), 400);
    assert_eq!(changed("fingerprint", json!(BLOCK_A.to_uppercase())), 400);
    assert_eq!(changed("path", json!("../outside.rs")), 400);
    assert_eq!(changed("path", json!("/etc/passwd")), 400);
    assert_eq!(changed("path", json!("")), 400);
    assert_eq!(changed("endLine", json!(9)), 400);
    assert_eq!(changed("kind", json!("function; rm")), 400);
    assert_eq!(changed("head", json!("2222222")), 400);
    assert_eq!(changed("id", json!("../1")), 400);
    assert_eq!(changed("note", json!("  \n")), 400);
    assert_eq!(changed("note", Value::Null), 400);
    assert_eq!(changed("note", json!("x".repeat(8_001))), 400);
    assert_eq!(changed("session", json!("nope")), 404);
    // A session whose folder is gone has no store to record in.
    assert_eq!(changed("session", json!("s3")), 409);

    assert_eq!(asked_of(&world, "trueflow", " mark "), Vec::<String>::new());
}

#[test]
fn a_note_on_work_that_was_handed_on_goes_to_the_session_that_continues_it() {
    let world = World::new();
    review_tools(&world);
    let lib = world.path("proj/src/lib.rs");
    world.session(
        "s1",
        "One",
        &[user("u1", "hi"), writes("a1", "c1", lib.to_str().unwrap())],
    );
    world.session("s2", "Two", &[user("u1", "hi")]);
    world.hold(&["s1", "s2"]);
    git_says(&world, "head", Some(HEAD));
    git_says(&world, "branch", Some("master"));
    git_says(&world, "before", Some(BASE));
    let server = world.serve();
    let mut extension = world.extension();
    extension.say(json!({"type": "hello", "session": "s2", "working": false}));
    server.events().next("links", |links| {
        *links == json!([{"session": "s2", "working": false}])
    });
    let handed_on = json!({"type": "markSuperseded", "donor": "s1", "survivor": "s2"});
    assert_eq!(act(&server, handed_on).0, 200);

    std::thread::scope(|scope| {
        let sent = scope.spawn(|| act(&server, verdict("s1", "comment", Some("see the test"))));
        let command = extension.answer(json!({"ok": true}));
        assert_eq!(command["session"], "s2");
        assert_eq!(
            sent.join().unwrap().1["feedback"],
            json!({"state": "delivered", "sessionId": "s2"})
        );
    });
    // The verdict itself is recorded once, for the block it is about.
    assert_eq!(asked_of(&world, "trueflow", " mark ").len(), 1);
}

#[test]
fn a_file_a_tool_named_through_a_symlink_is_still_the_session_s_own() {
    let world = World::new();
    review_tools(&world);
    fs::create_dir_all(world.path("proj/src")).unwrap();
    fs::write(world.path("proj/src/lib.rs"), "fn a() {}\n").unwrap();
    std::os::unix::fs::symlink(world.path("proj"), world.path("link")).unwrap();
    let kept = world.path("link/src/lib.rs");
    // Written and since deleted: only its folder is left to resolve.
    let gone = world.path("link/src/gone.rs");
    world.session(
        "s1",
        "One",
        &[
            user("u1", "hi"),
            writes("a1", "c1", kept.to_str().unwrap()),
            writes("a2", "c2", gone.to_str().unwrap()),
        ],
    );
    world.hold(&["s1"]);
    git_says(&world, "head", Some(HEAD));
    git_says(&world, "branch", Some("master"));
    git_says(&world, "before", Some(BASE));
    let listed = |path: &str, change: Option<&str>| {
        let mut one = block(BLOCK_A, "function", (0, 1), "fn a() {}");
        if let Some(change) = change {
            one["change"] = json!(change);
        }
        json!({"path": path, "language": "Rust", "blocks": [one]})
    };
    trueflow_prints(
        &world,
        &json!([
            listed("src/lib.rs", None),
            listed("src/gone.rs", Some("deleted")),
            listed("src/other.rs", None),
        ]),
        &json!([]),
    );
    let server = world.serve();

    let review = server.get("/api/sessions/s1/review");
    assert_eq!(
        owners(&review),
        [
            ("src/lib.rs".to_owned(), written_by("s1")),
            ("src/gone.rs".to_owned(), written_by("s1")),
            ("src/other.rs".to_owned(), json!({"kind": "unknown"}))
        ]
    );
}

#[test]
fn a_note_goes_to_the_one_session_that_wrote_the_file_and_to_no_one_when_that_is_not_known() {
    let world = World::new();
    review_tools(&world);
    let at = |name: &str| world.path(&format!("proj/{name}")).display().to_string();
    // Two sessions in one working tree, both on the trunk.
    world.session(
        "s1",
        "One",
        &[
            user("u1", "hi"),
            writes("a1", "c1", &at("mine.rs")),
            writes("a2", "c2", &at("both.rs")),
        ],
    );
    world.session(
        "s2",
        "Two",
        &[
            user("u1", "hi"),
            writes("a1", "c1", &at("theirs.rs")),
            writes("a2", "c2", &at("both.rs")),
        ],
    );
    world.hold(&["s1", "s2"]);
    git_says(&world, "head", Some(HEAD));
    git_says(&world, "branch", Some("master"));
    git_says(&world, "before", Some(BASE));
    let one = |path: &str| {
        json!({"path": path, "language": "Rust",
               "blocks": [block(BLOCK_A, "function", (10, 14), "fn a() {}")]})
    };
    trueflow_prints(
        &world,
        &json!([
            one("theirs.rs"),
            one("both.rs"),
            one("nobody.rs"),
            one("mine.rs")
        ]),
        &json!([]),
    );
    let server = world.serve();
    let both = json!({"kind": "shared", "sessions": ["s1", "s2"]});
    let nobody = json!({"kind": "unknown"});

    // The commits since the first session started hold the second one's
    // work too. Its review names who wrote each file, its own files first.
    assert_eq!(
        owners(&server.get("/api/sessions/s1/review")),
        [
            ("mine.rs".to_owned(), written_by("s1")),
            ("theirs.rs".to_owned(), written_by("s2")),
            ("both.rs".to_owned(), both.clone()),
            ("nobody.rs".to_owned(), nobody.clone()),
        ]
    );

    let mut theirs = world.extension();
    theirs.say(json!({"type": "hello", "session": "s2", "working": false}));
    server.events().next("links", |links| {
        *links == json!([{"session": "s2", "working": false}])
    });
    let note = |path: &str, text: &str| {
        let mut action = verdict("s1", "comment", Some(text));
        action["path"] = json!(path);
        action
    };
    std::thread::scope(|scope| {
        // A note given in the first session's review on a file the second
        // wrote goes to the second.
        let sent = scope.spawn(|| act(&server, note("theirs.rs", "for the other")));
        let command = theirs.answer(json!({"ok": true}));
        assert_eq!(command["session"], "s2");
        assert_eq!(
            sent.join().unwrap().1["feedback"],
            json!({"state": "delivered", "sessionId": "s2"})
        );

        // Where both wrote the file, or neither did, the verdict is recorded
        // and no one is sent it: the answer carries the note for the
        // reviewer to send on.
        let (status, shared) = act(&server, note("both.rs", "whose is this"));
        assert_eq!(status, 200);
        assert_eq!(shared["feedback"]["state"], "unsent");
        assert_eq!(shared["feedback"]["owner"], both);
        let text = shared["feedback"]["text"].as_str().unwrap();
        assert!(text.ends_with("\n\nwhose is this"), "{text}");
        let (status, unowned) = act(&server, note("nobody.rs", "nor this"));
        assert_eq!(status, 200);
        assert_eq!(unowned["feedback"]["state"], "unsent");
        assert_eq!(unowned["feedback"]["owner"], nobody);

        // The next thing the second session hears is the next note for it.
        let sent = scope.spawn(|| act(&server, note("theirs.rs", "once more")));
        let command = theirs.answer(json!({"ok": true}));
        assert!(command["text"].as_str().unwrap().ends_with("once more"));
        assert_eq!(sent.join().unwrap().0, 200);
    });
    assert_eq!(asked_of(&world, "trueflow", " mark ").len(), 4);

    // On a branch of its own the commits are the first session's, so it
    // owns what no tool is known to have written. What another session's
    // tools wrote there is still that session's.
    git_says(&world, "branch", Some("feature"));
    git_says(&world, "trunks", Some("refs/heads/master"));
    git_says(&world, "merge-base", Some(FORK));
    assert_eq!(
        owners(&server.get("/api/sessions/s1/review")),
        [
            ("theirs.rs".to_owned(), written_by("s2")),
            ("both.rs".to_owned(), both),
            ("nobody.rs".to_owned(), written_by("s1")),
            ("mine.rs".to_owned(), written_by("s1")),
        ]
    );
    // So its note is for the first session.
    let mut mine = world.extension();
    mine.say(json!({"type": "hello", "session": "s1", "working": false}));
    server.events().next("links", |links| {
        links.as_array().is_some_and(|linked| linked.len() == 2)
    });
    std::thread::scope(|scope| {
        let sent = scope.spawn(|| act(&server, note("nobody.rs", "mine after all")));
        let command = mine.answer(json!({"ok": true}));
        assert_eq!(command["session"], "s1");
        assert_eq!(
            sent.join().unwrap().1["feedback"],
            json!({"state": "delivered", "sessionId": "s1"})
        );
    });
}

#[test]
fn durable_projects_workstreams_and_triage_inbox_persist_and_seed_acp_spawns() {
    let world = World::new();
    world.session(
        "s1",
        "Initial WAL fix",
        &[
            user("u1", "fix https://github.com/acme/widgets/pull/77"),
            says("a1", "Opened PR 77 and waiting for review."),
        ],
    );
    world.hold(&["s1"]);
    let agent = world.acp_agent(AcpAgent::default());
    let server = world.serve();

    // 1. `s1` starts with an unread idle turn in `inbox`.
    let g0 = server.get("/api/graph");
    assert_eq!(session(&g0, "s1")["unread"], true);
    let inbox_item = g0["inbox"]
        .as_array()
        .unwrap()
        .iter()
        .find(|it| it["key"] == "session:s1")
        .expect("s1 unread in inbox")
        .clone();
    assert_eq!(inbox_item["kind"], "turnUnread");

    // 2. Marking `seen` dismisses `s1` from `inbox` until a new message arrives.
    let (triage_status, _) = server.post(
        "/api/actions",
        json!({
            "type": "triageMark",
            "items": [{"key": inbox_item["key"], "stateDigest": inbox_item["stateDigest"]}],
            "disposition": "seen"
        }),
    );
    assert_eq!(triage_status, 200);
    let g1 = server.get("/api/graph");
    assert_eq!(session(&g1, "s1")["unread"], false);
    assert!(
        g1["inbox"]
            .as_array()
            .is_none_or(|arr| !arr.iter().any(|it| it["key"] == "session:s1"))
    );

    // 3. Create a durable Project and Workstream with pinned decisions, then move `s1` into it.
    let proj_reply = server.send(
        "POST",
        "/api/actions",
        &[("Authorization", &format!("Bearer {}", server.token))],
        &json!({
            "type": "upsertProject",
            "id": "proj-turso",
            "name": "Turso Core",
            "hue": "#17a673"
        })
        .to_string(),
    );
    assert_eq!(proj_reply.status, 200);

    let ws_reply = server.send(
        "POST",
        "/api/actions",
        &[("Authorization", &format!("Bearer {}", server.token))],
        &json!({
            "type": "upsertWorkstream",
            "id": "ws-wal",
            "projectId": "proj-turso",
            "name": "WAL Handshake",
            "status": "active",
            "summary": "Ensuring multi-process WAL safety.",
            "decisions": "Always fsync header before truncating."
        })
        .to_string(),
    );
    assert_eq!(ws_reply.status, 200);

    let (mv_status, _) = server.post(
        "/api/actions",
        json!({
            "type": "moveSession",
            "session": "s1",
            "workstreamId": "ws-wal"
        }),
    );
    assert_eq!(mv_status, 200);

    let g2 = server.get("/api/graph");
    assert_eq!(g2["projects"][0]["name"], "Turso Core");
    assert_eq!(session(&g2, "s1")["workstreamId"], "ws-wal");
    let ws = g2["workstreams"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["id"] == "ws-wal")
        .unwrap();
    assert_eq!(ws["durable"], true);
    assert_eq!(ws["decisions"], "Always fsync header before truncating.");
    assert_eq!(ws["sessions"], json!(["s1"]));

    // 4. Spawning a new ACP session inside `ws-wal` inherits the workstream's
    // context, decisions, linked PRs, and `cwd`, and joins `ws-wal`.
    let spawn_reply = server.send(
        "POST",
        "/api/actions",
        &[("Authorization", &format!("Bearer {}", server.token))],
        &json!({
            "type": "acpSpawn",
            "harness": "omp",
            "workstream": "ws-wal",
            "prompt": "Write benchmark suite"
        })
        .to_string(),
    );
    assert_eq!(spawn_reply.status, 200, "{}", spawn_reply.body);
    let spawned: Value = serde_json::from_str(&spawn_reply.body).unwrap();
    let new_sid = spawned["sessionId"].as_str().unwrap().to_owned();

    let g3 = server.wait_for(|g| {
        g["workstreams"].as_array().unwrap().iter().any(|w| {
            w["id"] == "ws-wal"
                && w["sessions"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|s| s == &new_sid)
        })
    });
    assert_eq!(session(&g3, &new_sid)["workstreamId"], "ws-wal");
    let log = logged(&agent.log, "Write benchmark suite");
    assert!(
        log.contains("Always fsync header before truncating."),
        "{log}"
    );
    assert!(log.contains("acme/widgets"), "{log}");

    // 5. Even after `s1` closes, `ws-wal` stays durable and remembers `s1` in `closedSessions`.
    world.hold(&[]);
    drop(server);
    let dumped = world.dump();
    let ws_after = dumped["workstreams"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["id"] == "ws-wal")
        .expect("durable workstream survives closed sessions");
    assert!(
        ws_after["closedSessions"]
            .as_array()
            .unwrap()
            .contains(&json!("s1"))
    );
}

#[test]
fn worktrees_and_artifacts_surface_as_first_class_entities_and_spawn_sibling_worktrees() {
    let world = World::new();
    let proj = world.path("proj");
    fs::create_dir_all(proj.join("src")).unwrap();
    fs::create_dir_all(proj.join("plans")).unwrap();
    let wal_rs = proj.join("src/wal.rs");
    let spec_md = proj.join("plans/wal-spec.md");
    fs::write(&wal_rs, "pub fn sync_wal() {}\n").unwrap();
    fs::write(&spec_md, "# WAL Handshake Spec\n\nStep 1: lock header.\n").unwrap();

    let status_file = world.path("wt-status.bin");
    fs::write(
        &status_file,
        "# branch.oid 1111222233334444\0# branch.head feat/wal\0# branch.ab +2 -0\0\
         1 .M N... 100644 100644 100644 aaaaaaa bbbbbbb src/wal.rs\0",
    )
    .unwrap();
    let diff_file = world.path("wt-diff.txt");
    fs::write(
        &diff_file,
        "diff --git a/src/wal.rs b/src/wal.rs\n\
         --- a/src/wal.rs\n\
         +++ b/src/wal.rs\n\
         @@ -15,2 +18,3 @@ pub fn sync_wal() {\n\
          let ok = true;\n\
         +fsync_header();\n",
    )
    .unwrap();
    world.program(
        "git",
        &format!(
            "#!/bin/sh\n\
             case \"$*\" in\n\
             *--show-toplevel*) printf '%s\\n' \"$2\" ;;\n\
             *remote\\ get-url*) printf 'git@github.com:Acme/Widgets.git\\n' ;;\n\
             *status*) exec cat '{}' ;;\n\
             *diff*) exec cat '{}' ;;\n\
             *'worktree add -b'*) mkdir -p \"$7\" && exit 0 ;;\n\
             *) exit 1 ;;\n\
             esac\n",
            status_file.display(),
            diff_file.display()
        ),
    );

    world.session(
        "s1",
        "WAL Handshake",
        &[
            user("u1", "Draft spec and implement sync_wal"),
            writes("a1", "c1", wal_rs.to_str().unwrap()),
            writes("a2", "c2", spec_md.to_str().unwrap()),
        ],
    );
    world.hold(&["s1"]);
    let agent = world.acp_agent(AcpAgent::default());
    let server = world.serve();

    let graph = server.get("/api/graph");
    let wt = &graph["worktrees"][0];
    let wt_id = wt["id"].as_str().unwrap();
    assert_eq!(wt["branch"], "feat/wal");
    assert_eq!(wt["ahead"], 2);
    assert_eq!(wt["dirtyCount"], 1);
    assert_eq!(wt["fileWriters"]["src/wal.rs"], json!(["s1"]));

    let diff = server.get(&format!("/api/worktrees/{wt_id}/diff"));
    assert_eq!(diff["files"][0]["path"], "src/wal.rs");
    assert_eq!(diff["files"][0]["writers"], json!(["s1"]));
    assert_eq!(diff["files"][0]["hunks"][0]["startLine"], 18);
    assert!(
        diff["files"][0]["hunks"][0]["text"]
            .as_str()
            .unwrap()
            .contains("+fsync_header();")
    );

    let art = &graph["artifacts"][0];
    let art_id = art["id"].as_str().unwrap();
    assert_eq!(art["title"], "WAL Handshake Spec");
    assert_eq!(art["kind"], "plan");
    assert_eq!(art["sessions"], json!(["s1"]));

    let art_detail = server.get(&format!("/api/artifacts/{art_id}"));
    assert_eq!(art_detail["title"], "WAL Handshake Spec");
    assert!(
        art_detail["content"]
            .as_str()
            .unwrap()
            .contains("Step 1: lock header.")
    );

    let spawn_reply = server.send(
        "POST",
        "/api/actions",
        &[("Authorization", &format!("Bearer {}", server.token))],
        &json!({
            "type": "spawnWorktreeSession",
            "sourceCwd": proj.to_str().unwrap(),
            "branch": "feat/wal-bench",
            "harness": "omp",
            "prompt": "Run benchmark in isolated worktree"
        })
        .to_string(),
    );
    assert_eq!(spawn_reply.status, 200, "{}", spawn_reply.body);
    let body: Value = serde_json::from_str(&spawn_reply.body).unwrap();
    let new_sid = body["sessionId"].as_str().unwrap().to_owned();
    let new_wt_path = body["detail"].as_str().unwrap().to_owned();
    assert!(
        new_wt_path.ends_with("proj-feat-wal-bench"),
        "{new_wt_path}"
    );
    assert!(Path::new(&new_wt_path).is_dir());

    let updated = server.wait_for(|g| {
        g["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["id"] == new_sid)
    });
    assert_eq!(session(&updated, &new_sid)["cwd"], new_wt_path);
    let _ = logged(&agent.log, "Run benchmark in isolated worktree");
}

#[test]
fn agent_native_freeflow_watches_compile_via_llm_evaluate_state_transitions_and_deliver_followup_prompts()
 {
    let world = World::new();
    let pr_json = |ci_state: &str, conclusion: Option<&str>| {
        let contexts = match conclusion {
            Some(c) => json!([{
                "__typename": "CheckRun",
                "name": "clippy",
                "conclusion": c,
                "status": "COMPLETED",
                "detailsUrl": "https://github.com/acme/widgets/actions/runs/88/job/1"
            }]),
            None => json!([]),
        };
        json!({"data": {"r0": {"t88": {
            "__typename": "PullRequest",
            "number": 88,
            "prState": "OPEN",
            "isDraft": false,
            "title": "Harden WAL lock handoff",
            "url": "https://github.com/acme/widgets/pull/88",
            "createdAt": "2026-01-01T00:00:00Z",
            "updatedAt": "2026-01-02T00:00:00Z",
            "author": {"login": "jmq"},
            "commits": {"nodes": [{"commit": {
                "statusCheckRollup": {
                    "state": ci_state,
                    "contexts": { "nodes": contexts }
                }
            }}]}
        }}}})
    };

    world.github(pr_json("PENDING", None));
    world.session(
        "s1",
        "WAL Lock PR",
        &[
            user("u1", "Open PR"),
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
                "https://github.com/acme/widgets/pull/88\n",
            ),
        ],
    );
    world.hold(&["s1"]);

    world.model(
        "watch-compile",
        r##"{
            "on": ["prStateChanged"],
            "subjectUri": "#88",
            "condition": "CI checks finish with a failure on PR #88",
            "promptTemplate": "Inspect the failing check on PR #88 and push a fix",
            "repeat": "once"
        }"##,
    );
    world.model(
        "watch-evaluate",
        r#"{"triggered": false, "reason": "CI is still pending", "prompt": ""}"#,
    );

    let server = world.serve();
    let mut extension = world.extension();
    extension.say(json!({"type": "hello", "session": "s1", "working": false}));
    server.events().next("links", |links| {
        *links == json!([{"session": "s1", "working": false}])
    });
    extension.say(json!({"type": "changed"}));
    let _ = server.wait_for(|g| session(g, "s1")["controlMode"] == "bridgeAttached");

    // 1. Schedule a free-flow watch over the explicit `/api/watches` HTTP API.
    let create_reply = server.send(
        "POST",
        "/api/watches",
        &[("Authorization", &format!("Bearer {}", server.token))],
        &json!({
            "session": "s1",
            "text": "When CI finishes on #88, if any check fails, inspect the failure and push a fix"
        })
        .to_string(),
    );
    assert_eq!(create_reply.status, 200, "{}", create_reply.body);
    let created_body: Value = serde_json::from_str(&create_reply.body).unwrap();
    let watch_id = created_body["watch"]["id"].as_str().unwrap().to_owned();
    assert_eq!(created_body["watch"]["trigger"]["compiledByModel"], true);
    assert!(
        created_body["watch"]["trigger"]["subjectUri"]
            .as_str()
            .unwrap()
            .starts_with("object:")
    );
    assert_eq!(world.asked("watch-compile"), 1);
    assert_eq!(world.asked("watch-evaluate"), 0);

    // `switchboard watch list` routes through the running daemon.
    let listed_out = world.run(&["watch", "list"]);
    assert!(listed_out.status.success());
    let listed_json: Value = serde_json::from_slice(&listed_out.stdout).unwrap();
    assert_eq!(listed_json["watches"][0]["id"], watch_id);
    assert_eq!(listed_json["watches"][0]["status"], "active");

    // 2. GitHub CI transitions from PENDING -> FAILURE; the LLM evaluates the
    // transition and delivers the synthesized follow-up prompt back into `s1`.
    world.github(pr_json("FAILURE", Some("FAILURE")));
    world.model(
        "watch-evaluate",
        r##"{
            "triggered": true,
            "reason": "clippy check failed on #88",
            "prompt": "CI check clippy failed on #88 (https://github.com/acme/widgets/actions/runs/88/job/1). Inspect and push a fix."
        }"##,
    );

    std::thread::scope(|scope| {
        let check_call = scope.spawn(|| {
            server.send(
                "POST",
                &format!("/api/watches/{watch_id}"),
                &[("Authorization", &format!("Bearer {}", server.token))],
                &json!({ "evaluateNow": true }).to_string(),
            )
        });
        let delivered_cmd = extension.answer(json!({"ok": true}));
        assert_eq!(delivered_cmd["session"], "s1");
        assert_eq!(delivered_cmd["action"], "prompt");
        assert!(
            delivered_cmd["text"]
                .as_str()
                .unwrap()
                .contains("CI check clippy failed on #88"),
            "{delivered_cmd}"
        );
        let reply = check_call.join().unwrap();
        assert_eq!(reply.status, 200, "{}", reply.body);
    });

    let after = server.wait_for(|g| {
        g["watchEvents"]
            .as_array()
            .is_some_and(|evs| !evs.is_empty())
    });
    assert_eq!(after["watches"][0]["status"], "triggered");
    assert_eq!(after["watches"][0]["fireCount"], 1);
    assert_eq!(after["watchEvents"][0]["deliveryStatus"], "delivered");
    assert!(
        after["inbox"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["kind"] == "watchFired"),
        "{}",
        after["inbox"]
    );

    // 3. `switchboard watch rm <id>` removes the watch cleanly.
    let rm_out = world.run(&["watch", "rm", &watch_id]);
    assert!(rm_out.status.success());
    let final_watches = server.get("/api/watches");
    assert_eq!(final_watches["watches"], json!([]));
}

#[test]
fn prompt_transforms_mention_expansion_auto_pinning_and_batch_dispatch_work_end_to_end() {
    let world = World::new();
    let proj = world.path("proj");
    fs::create_dir_all(proj.join("plans")).unwrap();
    let spec_md = proj.join("plans/spec.md");
    fs::write(
        &spec_md,
        "# WAL Spec\n\nInvariant: hold lock across checkpoint.\n",
    )
    .unwrap();

    world.github(json!({"data": {"r0": {"t42": {
        "__typename": "PullRequest",
        "number": 42,
        "prState": "OPEN",
        "isDraft": false,
        "title": "Fix WAL race",
        "url": "https://github.com/acme/widgets/pull/42",
        "createdAt": "2026-01-01T00:00:00Z",
        "updatedAt": "2026-01-02T00:00:00Z",
        "author": {"login": "jmq"},
        "commits": {"nodes": [{"commit": {
            "statusCheckRollup": {
                "state": "FAILURE",
                "contexts": { "nodes": [] }
            }
        }}]}
    }}}}));

    world.session(
        "s1",
        "WAL Primary",
        &[
            user("u1", "Work on https://github.com/acme/widgets/pull/42"),
            writes("a1", "c1", spec_md.to_str().unwrap()),
        ],
    );
    world.session("s2", "WAL Reviewer", &[user("u1", "Ready for review")]);
    world.hold(&["s1", "s2"]);

    world.model(
        "prompt-transform",
        r#"{"transformed": "Inspect PR #42 (Fix WAL race) failing CI and enforce checkpoint lock invariant."}"#,
    );

    let server = world.serve();
    let mut ext1 = world.extension();
    ext1.say(json!({"type": "hello", "session": "s1", "working": false}));
    let mut ext2 = world.extension();
    ext2.say(json!({"type": "hello", "session": "s2", "working": false}));
    server.events().next("links", |links| {
        links.as_array().is_some_and(|arr| arr.len() == 2)
    });
    ext1.say(json!({"type": "changed"}));
    let g0 = server.wait_for(|g| {
        session(g, "s1")["controlMode"] == "bridgeAttached"
            && session(g, "s2")["controlMode"] == "bridgeAttached"
    });
    let art_id = g0["artifacts"][0]["id"].as_str().unwrap().to_owned();

    // 1. `/api/config` exposes transform definitions and pipelines.
    let cfg = server.get("/api/config");
    assert!(
        cfg["pipelines"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"] == "default")
    );

    // 2. `/api/transform` runs the multi-step pipeline out-of-band with graph neighborhood context.
    let tf_reply = server.send(
        "POST",
        "/api/transform",
        &[("Authorization", &format!("Bearer {}", server.token))],
        &json!({
            "session": "s1",
            "draft": "fix the race",
            "pipeline": "default"
        })
        .to_string(),
    );
    assert_eq!(tf_reply.status, 200, "{}", tf_reply.body);
    let tf_json: Value = serde_json::from_str(&tf_reply.body).unwrap();
    assert_eq!(tf_json["original"], "fix the race");
    assert_eq!(tf_json["steps"].as_array().unwrap().len(), 2);
    assert!(
        tf_json["transformed"]
            .as_str()
            .unwrap()
            .contains("Inspect PR #42")
    );
    assert_eq!(world.asked("prompt-transform"), 1);
    let model_log = fs::read_to_string(world.path("model.log")).unwrap();
    assert!(model_log.contains("Fix WAL race"), "{model_log}");

    // 3. BatchPrompt expands `@pr#42` and `@artifact:<id>`, delivers to both
    // marked sessions, and auto-pins PR #42 onto `s2`.
    let mention_prompt = format!("Verify @pr#42 against @artifact:{art_id}");
    std::thread::scope(|scope| {
        let batch_call = scope.spawn(|| {
            server.send(
                "POST",
                "/api/actions",
                &[("Authorization", &format!("Bearer {}", server.token))],
                &json!({
                    "type": "batchPrompt",
                    "sessions": ["s1", "s2"],
                    "text": mention_prompt
                })
                .to_string(),
            )
        });
        let cmd1 = ext1.answer(json!({"ok": true}));
        let cmd2 = ext2.answer(json!({"ok": true}));
        for cmd in [&cmd1, &cmd2] {
            let sent_text = cmd["text"].as_str().unwrap();
            assert!(
                sent_text.contains("Referenced Switchboard Context:"),
                "{sent_text}"
            );
            assert!(sent_text.contains("#42 Fix WAL race"), "{sent_text}");
            assert!(
                sent_text.contains("Invariant: hold lock across checkpoint."),
                "{sent_text}"
            );
        }
        let batch_reply = batch_call.join().unwrap();
        assert_eq!(batch_reply.status, 200, "{}", batch_reply.body);
    });

    let g1 = server.wait_for(|g| !session(g, "s2")["objects"].as_array().unwrap().is_empty());
    assert_eq!(session(&g1, "s2")["objects"][0]["kind"], "pinned");
}

#[test]
fn batch_prompt_shared_repository_check_is_exact_and_order_independent() {
    let world = World::new();
    // Two repositories both have PR #42. Without a shared session repository,
    // numbered `@pr#42` tie-breaks lexicographically to `acme/alpha#42`;
    // with shared repository `acme/widgets`, it disambiguates to `acme/widgets#42`.
    world.github(json!({
        "data": {
            "r0": {
                "t42": {
                    "__typename": "PullRequest",
                    "number": 42,
                    "prState": "OPEN",
                    "isDraft": false,
                    "title": "Alpha PR",
                    "url": "https://github.com/acme/alpha/pull/42",
                    "createdAt": "2026-01-01T00:00:00Z",
                    "updatedAt": "2026-01-02T00:00:00Z",
                    "author": {"login": "jmq"}
                }
            },
            "r1": {
                "t42": {
                    "__typename": "PullRequest",
                    "number": 42,
                    "prState": "OPEN",
                    "isDraft": false,
                    "title": "Widgets PR",
                    "url": "https://github.com/acme/widgets/pull/42",
                    "createdAt": "2026-01-01T00:00:00Z",
                    "updatedAt": "2026-01-02T00:00:00Z",
                    "author": {"login": "jmq"}
                }
            }
        }
    }));

    world.session(
        "s1",
        "Widgets One",
        &[user(
            "u1",
            "Compare https://github.com/acme/alpha/pull/42 and https://github.com/acme/widgets/pull/42",
        )],
    );
    world.session_with_header(
        "s2",
        "No Repo Session",
        json!({"cwd": world.path("scratch")}),
        &[user("u1", "Working outside a git repository")],
    );
    world.session("s3", "Widgets Two", &[user("u1", "Ready in widgets")]);
    world.hold(&["s1", "s2", "s3"]);

    let server = world.serve();
    let mut ext1 = world.extension();
    ext1.say(json!({"type": "hello", "session": "s1", "working": false}));
    let mut ext2 = world.extension();
    ext2.say(json!({"type": "hello", "session": "s2", "working": false}));
    let mut ext3 = world.extension();
    ext3.say(json!({"type": "hello", "session": "s3", "working": false}));
    server.events().next("links", |links| {
        links.as_array().is_some_and(|arr| arr.len() == 3)
    });
    ext1.say(json!({"type": "changed"}));
    let g0 = server.wait_for(|g| {
        session(g, "s1")["controlMode"] == "bridgeAttached"
            && session(g, "s2")["controlMode"] == "bridgeAttached"
            && session(g, "s3")["controlMode"] == "bridgeAttached"
    });
    assert_eq!(session(&g0, "s1")["repository"], "acme/widgets");
    assert_eq!(session(&g0, "s2")["repository"], Value::Null);
    assert_eq!(session(&g0, "s3")["repository"], "acme/widgets");

    let send_batch =
        |ids: &[&str], first: &mut Extension, second: &mut Extension| -> (String, String) {
            std::thread::scope(|scope| {
                let batch_call = scope.spawn(|| {
                    server.send(
                        "POST",
                        "/api/actions",
                        &[("Authorization", &format!("Bearer {}", server.token))],
                        &json!({
                            "type": "batchPrompt",
                            "sessions": ids,
                            "text": "Review @pr#42"
                        })
                        .to_string(),
                    )
                });
                let cmd1 = first.answer(json!({"ok": true}));
                let cmd2 = second.answer(json!({"ok": true}));
                let reply = batch_call.join().unwrap();
                assert_eq!(reply.status, 200, "{}", reply.body);
                (
                    cmd1["text"].as_str().unwrap().to_owned(),
                    cmd2["text"].as_str().unwrap().to_owned(),
                )
            })
        };

    // 1. All target sessions share `acme/widgets` -> prefers `acme/widgets#42`.
    let (same_a, same_b) = send_batch(&["s1", "s3"], &mut ext1, &mut ext3);
    assert_eq!(same_a, same_b);
    assert!(same_a.contains("Widgets PR"), "{same_a}");
    assert!(!same_a.contains("Alpha PR"), "{same_a}");

    // 2. Mixed `[repo_a, None]` does NOT assume a shared repo -> falls back symmetrically.
    let (mixed_a, mixed_b) = send_batch(&["s1", "s2"], &mut ext1, &mut ext2);
    assert_eq!(mixed_a, mixed_b);
    assert!(mixed_a.contains("Alpha PR"), "{mixed_a}");
    assert!(!mixed_a.contains("Widgets PR"), "{mixed_a}");

    // 3. Reversed `[None, repo_a]` resolves identically to `[repo_a, None]`.
    let (rev_a, rev_b) = send_batch(&["s2", "s1"], &mut ext2, &mut ext1);
    assert_eq!(rev_a, rev_b);
    assert_eq!(rev_a, mixed_a);
    assert!(rev_a.contains("Alpha PR"), "{rev_a}");
    assert!(!rev_a.contains("Widgets PR"), "{rev_a}");
}

/// A session `s1` that has run on `master` since before the commit `BASE`,
/// so that its work is what was committed there since it started.
fn reviewed_on_master(world: &World, entries: &[Value]) {
    review_tools(world);
    world.session("s1", "Tidy the parser", entries);
    world.hold(&["s1"]);
    git_says(world, "head", Some(HEAD));
    git_says(world, "branch", Some("master"));
    git_says(world, "before", Some(BASE));
}

#[test]
fn a_reviewer_s_words_are_read_as_a_plan_and_the_review_follows_the_plan() {
    let world = World::new();
    let lib = world.path("proj/src/lib.rs");
    fs::create_dir_all(lib.parent().unwrap()).unwrap();
    fs::write(&lib, "fn a() {}\n").unwrap();
    reviewed_on_master(
        &world,
        &[user("u1", "hi"), writes("a1", "c1", lib.to_str().unwrap())],
    );
    git_counts(&world, &[(3, 0, "README.md"), (10, 2, "src/lib.rs")]);
    trueflow_prints(
        &world,
        &json!([{"path": "src/lib.rs", "language": "Rust",
                 "blocks": [block(BLOCK_A, "function", (0, 1), "fn a() {}")]}]),
        &json!([]),
    );
    // The model names the file loosely and wraps its answer in prose.
    world.model(
        "review-plan",
        "Here is the plan:\n```json\n\
         {\"plan\": {\"files\": [\"./src/lib.rs\"], \"only\": [\"function\"]}}\n```",
    );
    let server = world.serve();

    let narrowed = plan(json!({"files": ["src/lib.rs"], "only": ["function"]}));
    assert_eq!(
        plan_for(&server, "s1", "just the functions in lib"),
        json!({"state": "planned", "plan": narrowed})
    );
    // The model is told the words, and what the session's commits change:
    // the most changed file first, each with who wrote it.
    let asked = fs::read_to_string(world.path("model.log")).unwrap();
    assert!(asked.contains("Task: review-plan\n"), "{asked}");
    assert!(
        asked.contains("Reviewer request\njust the functions in lib\n"),
        "{asked}"
    );
    assert!(
        asked.contains(
            "- src/lib.rs (+10 -2; this session)\n- README.md (+3 -0; no recorded session)\n"
        ),
        "{asked}"
    );

    // The plan comes back with the review, which is of what the plan says.
    let review = planned_review(&server, "s1", &narrowed);
    assert_eq!(
        (&review["state"], &review["plan"]),
        (&json!("ready"), &narrowed)
    );
    let range = format!("rev:{BASE}..{HEAD}");
    let told = [
        "--target",
        &range,
        "--target",
        "file:src/lib.rs",
        "--only",
        "function",
    ];
    assert_eq!(review["asked"], json!(told));
    assert_eq!(
        asked_of(&world, "trueflow", " review "),
        [format!(
            "--logging-mode stderr review --json {}",
            told.join(" ")
        )]
    );
}

#[test]
fn words_that_do_not_come_to_a_plan_say_why_and_trueflow_is_asked_nothing() {
    let world = World::new();
    reviewed_on_master(&world, &[user("u1", "hi")]);
    git_counts(&world, &[(1, 0, "src/lib.rs")]);
    // The daemon is started with a model; each reading sets its reply.
    world.model("review-plan", "{}");
    let server = world.serve();
    let read = |reply: &str| {
        world.model("review-plan", reply);
        plan_for(&server, "s1", "the risky parts")
    };

    // The model says what the words leave open.
    assert_eq!(
        read(r#"{"unclear": "Risky in what way: security, or size?"}"#),
        json!({"state": "unclear", "why": "Risky in what way: security, or size?"})
    );
    // A file the working tree does not have, and did not have before the
    // session's commits: a review of it would list nothing.
    assert_eq!(
        read(r#"{"plan": {"files": ["src/nope.rs"]}}"#),
        json!({"state": "unclear",
               "why": "`src/nope.rs` is not a file in this working tree"})
    );
    assert_eq!(
        read(r#"{"plan": {"dirs": ["../elsewhere"]}}"#)["why"],
        "`../elsewhere` is not a path inside the working tree"
    );
    // A reply is a plan or says what is unclear, and holds nothing else.
    for reply in [
        "I would read all of it.",
        r#"{"plan": {"files": [], "shell": "rm -rf /"}}"#,
        r#"{"plan": {}, "unclear": "both at once"}"#,
        r#"{"unclear": "  "}"#,
    ] {
        assert_eq!(
            read(reply),
            json!({"state": "failed", "why": "the model's reply was not a plan"}),
            "{reply}"
        );
    }
    assert_eq!(asked_of(&world, "trueflow", " review ").len(), 0);

    // Words say something, in a thousand characters at most.
    let plan_path = "/api/sessions/s1/review/plan";
    for words in ["  ".to_owned(), "x".repeat(1001)] {
        let (status, _) = post(&server, plan_path, &json!({"intent": words}));
        assert_eq!(status, 400);
    }
    let (status, _) = post(
        &server,
        "/api/sessions/nobody/review/plan",
        &json!({"intent": "all of it"}),
    );
    assert_eq!(status, 404);
}

#[test]
fn without_a_model_words_are_not_read_and_nothing_is_suggested() {
    let world = World::new();
    reviewed_on_master(&world, &[user("u1", "hi")]);
    git_counts(&world, &[(1, 0, "src/lib.rs")]);
    trueflow_prints(&world, &json!([]), &json!([]));
    let server = world.serve();

    assert_eq!(
        plan_for(&server, "s1", "only the tests"),
        json!({"state": "off"})
    );
    assert_eq!(
        server.get("/api/sessions/s1/review/suggestions"),
        json!({"state": "off"})
    );
    assert_eq!(
        world.asked("review-plan") + world.asked("review-suggestions"),
        0
    );
    // The review itself needs no model.
    assert_eq!(server.get("/api/sessions/s1/review")["state"], "ready");
}

#[test]
fn suggestions_come_with_plans_the_working_tree_can_follow_and_are_asked_for_once() {
    let world = World::new();
    let lib = world.path("proj/src/lib.rs");
    fs::create_dir_all(lib.parent().unwrap()).unwrap();
    fs::write(&lib, "fn a() {}\n").unwrap();
    reviewed_on_master(&world, &[user("u1", "hi")]);
    git_counts(&world, &[(10, 2, "src/lib.rs")]);
    let timed = json!({"pass": {"kind": "focused", "budgetSeconds": 120}});
    world.model(
        "review-suggestions",
        &json!({"suggestions": [
            {"words": "Everything  it committed", "plan": {}},
            {"words": "everything it committed", "plan": {}},
            {"words": "Only the file that is gone", "plan": {"files": ["src/gone.rs"]}},
            {"words": "Only src/lib.rs", "plan": {"files": ["src/lib.rs"]}},
            {"words": "Something that is not a plan", "plan": {"nonsense": true}},
            {"words": "A two-minute pass", "plan": timed},
            {"words": "One more than is offered", "plan": {}},
        ]})
        .to_string(),
    );
    let server = world.serve();

    // Three at most, the likeliest first: not one said twice, nor one
    // whose plan names a file that is not there or is not a plan at all.
    let path = "/api/sessions/s1/review/suggestions";
    let suggested = server.get(path);
    assert_eq!(
        suggested,
        json!({"state": "ready", "suggestions": [
            {"words": "Everything it committed", "plan": plan(json!({}))},
            {"words": "Only src/lib.rs", "plan": plan(json!({"files": ["src/lib.rs"]}))},
            {"words": "A two-minute pass", "plan": plan(timed)},
        ]})
    );
    // The model is told what the commits change, and is asked once for
    // work that stays as it is.
    assert_eq!(server.get(path), suggested);
    assert_eq!(world.asked("review-suggestions"), 1);
    let asked = fs::read_to_string(world.path("model.log")).unwrap();
    assert!(
        asked.contains("- src/lib.rs (+10 -2; no recorded session)\n"),
        "{asked}"
    );
    git_counts(&world, &[(11, 2, "src/lib.rs")]);
    server.get(path);
    assert_eq!(world.asked("review-suggestions"), 2);

    // A reply that is not a list of suggestions is no answer.
    world.model("review-suggestions", "None come to mind.");
    git_counts(&world, &[(12, 2, "src/lib.rs")]);
    assert_eq!(
        server.get(path),
        json!({"state": "failed",
               "why": "the model's reply was not a list of suggestions"})
    );
}

#[test]
fn one_question_is_put_to_the_model_without_omps_advisor() {
    // A user's omp settings can have a second model read every turn and
    // add notes. For one question that is a second call, seconds more to
    // wait, and at times a second answer.
    let world = World::new();
    reviewed_on_master(&world, &[user("u1", "hi")]);
    git_counts(&world, &[(1, 0, "src/lib.rs")]);
    world.model("review-plan", r#"{"plan": {}}"#);
    let server = world.serve();

    assert_eq!(plan_for(&server, "s1", "all of it")["state"], "planned");

    let runs = world.asked_with("review-plan");
    let [run] = runs.as_slice() else {
        panic!("asked {runs:?}")
    };
    let settings = fs::read_to_string(flag(run, "--config")).unwrap();
    assert_eq!(settings, "advisor:\n  enabled: false\n");
}

#[test]
fn suggestions_are_asked_of_their_own_model_when_one_is_named() {
    let world = World::new();
    reviewed_on_master(&world, &[user("u1", "hi")]);
    git_counts(&world, &[(1, 0, "src/lib.rs")]);
    world.model("review-suggestions", r#"{"suggestions": []}"#);
    world.model("review-plan", r#"{"plan": {}}"#);
    let server = world.serve_with(&["--model", "slow/reader", "--suggest-model", "quick/guesser"]);

    server.get("/api/sessions/s1/review/suggestions");
    plan_for(&server, "s1", "all of it");

    assert_eq!(
        models_asked(&world, "review-suggestions"),
        ["quick/guesser"]
    );
    // The reviewer's own words are still read by the model that does the rest.
    assert_eq!(models_asked(&world, "review-plan"), ["slow/reader"]);
}

#[test]
fn suggestions_are_asked_of_the_one_model_when_no_other_is_named() {
    let world = World::new();
    reviewed_on_master(&world, &[user("u1", "hi")]);
    git_counts(&world, &[(1, 0, "src/lib.rs")]);
    world.model("review-suggestions", r#"{"suggestions": []}"#);
    let server = world.serve_with(&["--model", "slow/reader"]);

    server.get("/api/sessions/s1/review/suggestions");

    assert_eq!(models_asked(&world, "review-suggestions"), ["slow/reader"]);
}

#[test]
fn a_plan_decides_what_trueflow_is_told() {
    let world = World::new();
    fs::create_dir_all(world.path("proj/src")).unwrap();
    reviewed_on_master(&world, &[user("u1", "hi")]);
    git_says(&world, "revision", Some(FORK));
    trueflow_prints(&world, &json!([]), &json!([]));
    let server = world.serve();
    let told = |plan: Value| planned_review(&server, "s1", &plan)["asked"].clone();
    let range = format!("rev:{BASE}..{HEAD}");

    assert_eq!(told(json!({})), json!(["--target", range]));
    assert_eq!(
        told(json!({"range": {"kind": "uncommitted"}})),
        json!(["--target", "dirty"])
    );
    assert_eq!(
        told(json!({"range": {"kind": "everything"}})),
        json!(["--all"])
    );
    // A folder alone already means the whole of it.
    assert_eq!(
        told(json!({"range": {"kind": "everything"}, "dirs": ["src/"]})),
        json!(["--target", "dir:src"])
    );
    assert_eq!(
        told(json!({"dirs": ["src"], "exclude": ["comment", "gap", "comment"]})),
        json!([
            "--target",
            range,
            "--target",
            "dir:src",
            "--exclude",
            "comment",
            "--exclude",
            "gap"
        ])
    );
    // A revision is resolved when the plan is made, so that the plan the
    // page holds starts from a commit that does not move.
    let stated = json!({"range": {"kind": "since", "commit": "HEAD~2"}});
    let since = planned_review(&server, "s1", &stated);
    assert_eq!(
        since["plan"]["range"],
        json!({"kind": "since", "commit": FORK})
    );
    assert_eq!(
        since["asked"],
        json!(["--target", format!("rev:{FORK}..{HEAD}")])
    );
    let resolved = asked_of(&world, "git", "HEAD~2");
    assert!(
        resolved[0].ends_with("rev-parse --verify --quiet HEAD~2^{commit}"),
        "{resolved:?}"
    );

    // What cannot be followed is said, and trueflow is not asked.
    let asked_before = asked_of(&world, "trueflow", " review ").len();
    let refused = |plan: Value| {
        let review = planned_review(&server, "s1", &plan);
        assert_eq!(
            (&review["state"], &review["reason"]),
            (&json!("unavailable"), &json!("plan")),
            "{review}"
        );
        review["detail"].as_str().unwrap().to_owned()
    };
    let missing = "`src/gone.rs` is not a file in this working tree";
    assert_eq!(refused(json!({"files": ["src/gone.rs"]})), missing);
    assert_eq!(
        refused(json!({"dirs": ["/etc"]})),
        "`/etc` is not a path inside the working tree"
    );
    assert_eq!(
        refused(json!({"only": ["two words"]})),
        "`two words` is not a kind of block"
    );
    assert_eq!(
        refused(json!({"pass": {"kind": "focused", "budgetSeconds": 0}})),
        "a focused pass is given from 1 second to 60 minutes of reading"
    );
    // Nothing git would read as an option or as a range reaches it.
    for revision in ["--upload-pack=x", "a..b", "HEAD; echo"] {
        assert_eq!(
            refused(json!({"range": {"kind": "since", "commit": revision}})),
            format!("`{revision}` is not one git revision")
        );
    }
    git_says(&world, "revision", None);
    assert_eq!(
        refused(json!({"range": {"kind": "since", "commit": "v9"}})),
        "`v9` names no commit here"
    );
    assert_eq!(asked_of(&world, "trueflow", " review ").len(), asked_before);
    let git_log = fs::read_to_string(world.path("git.log")).unwrap();
    assert!(!git_log.contains("upload-pack") && !git_log.contains("a..b"));

    // A file that is gone may be one the commits remove: it is then in the
    // commit they start from. A plan that reads the working tree as it is
    // has no such commit.
    git_says(&world, "in-base", Some("blob"));
    assert_eq!(
        told(json!({"files": ["src/gone.rs"]})),
        json!(["--target", range, "--target", "file:src/gone.rs"])
    );
    assert!(
        asked_of(&world, "git", "cat-file")[0]
            .ends_with(&format!("cat-file -e {BASE}:src/gone.rs"))
    );
    assert_eq!(
        refused(json!({"range": {"kind": "everything"}, "files": ["src/gone.rs"]})),
        missing
    );

    // A plan is JSON in the shape of a plan.
    for plan in [
        "nonsense",
        r#"{"shell": "x"}"#,
        r#"{"range": {"kind": "since"}}"#,
    ] {
        let path = format!("/api/sessions/s1/review?plan={}", in_query(plan));
        assert_eq!(server.request("GET", &path, &[]).0, 400, "{plan}");
    }
}

#[test]
fn a_focused_pass_lists_what_trueflow_picks_and_tells_a_removed_block_from_its_text() {
    let world = World::new();
    let lib = world.path("proj/src/lib.rs");
    reviewed_on_master(
        &world,
        &[user("u1", "hi"), writes("a1", "c1", lib.to_str().unwrap())],
    );
    // The same text is removed in one place and stands in another.
    let mut gone = block(BLOCK_B, "function", (4, 7), "fn b() {}");
    gone["change"] = json!("deleted");
    trueflow_prints(
        &world,
        &json!([
            {"path": "README.md", "language": "Markdown",
             "blocks": [block(BLOCK_A, "Section", (0, 3), "# A")]},
            {"path": "src/lib.rs", "language": "Rust", "blocks": [
                block(BLOCK_A, "function", (0, 1), "fn a() {}"),
                gone,
                block(BLOCK_B, "function", (20, 23), "fn b() {}")]},
        ]),
        &json!([]),
    );
    let card = |path: &str, hash: &str, lines: (usize, usize), seconds: u64, why: &[&str]| {
        json!({"path": path, "fingerprint": hash, "kind": "function", "start_line": lines.0,
               "end_line": lines.1, "estimated_seconds": seconds, "why": why,
               "content": "fn x() {}"})
    };
    let picks = |cards: Value| {
        let pass = json!({"pass": "focused", "source": "heuristic", "budget_seconds": 300,
                          "estimated_seconds": 58, "remainder": 1, "cards": cards});
        fs::write(world.path("proj/trueflow-focused.json"), pass.to_string()).unwrap();
    };
    picks(json!([
        card("src/lib.rs", BLOCK_B, (4, 7), 34, &["3 changed lines"]),
        card("README.md", BLOCK_A, (0, 3), 6, &[]),
        card("src/lib.rs", BLOCK_A, (0, 1), 18, &["public interface"]),
    ]));
    let server = world.serve();

    let focused = plan(json!({"pass": {"kind": "focused", "budgetSeconds": 300}}));
    let review = planned_review(&server, "s1", &focused);
    assert_eq!(
        review["focus"],
        json!({"budgetSeconds": 300, "estimatedSeconds": 58, "leftOut": 1})
    );
    assert_eq!(review["pending"], 3);
    // Each file is read where the pass first comes to it, with the file
    // the session wrote ahead of the other. The pass does not say that one
    // of its blocks is a removal; the full pass, asked alongside, does.
    let listed: Vec<Value> = review["files"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|file| {
            file["blocks"].as_array().unwrap().iter().map(|block| {
                json!([
                    file["path"],
                    file["language"],
                    block["hash"],
                    block["change"],
                    block["reading"]
                ])
            })
        })
        .collect();
    assert_eq!(
        json!(listed),
        json!([
            ["src/lib.rs", "Rust", BLOCK_B, "deleted",
             {"seconds": 34, "why": ["3 changed lines"]}],
            ["src/lib.rs", "Rust", BLOCK_A, "content",
             {"seconds": 18, "why": ["public interface"]}],
            ["README.md", "Markdown", BLOCK_A, "content", {"seconds": 6, "why": []}],
        ])
    );
    let range = format!("rev:{BASE}..{HEAD}");
    assert_eq!(
        review["asked"],
        json!(["--target", range, "--pass", "focused", "--budget", "300s"])
    );
    let mut asked = asked_of(&world, "trueflow", " review ");
    asked.sort();
    assert_eq!(
        asked,
        [
            format!("--logging-mode stderr review --json --target {range}"),
            format!(
                "--logging-mode stderr review --json --target {range} --pass focused --budget 300s"
            ),
        ]
    );

    // A block the full pass does not list cannot be told from a removal,
    // and a verdict on the wrong one would be recorded without complaint.
    picks(json!([card("src/lib.rs", BLOCK_A, (40, 41), 9, &[])]));
    let lost = planned_review(&server, "s1", &focused);
    assert_eq!(
        (&lost["state"], &lost["program"], &lost["detail"]),
        (
            &json!("unavailable"),
            &json!("trueflow"),
            &json!("its focused pass lists a block of `src/lib.rs` that its full pass does not")
        )
    );
}

#[test]
fn a_note_on_what_may_not_be_the_session_s_own_work_waits_for_the_reviewer_to_pick() {
    let world = World::new();
    review_tools(&world);
    world.session("s1", "One", &[user("u1", "hi")]);
    world.hold(&["s1"]);
    git_says(&world, "head", Some(HEAD));
    git_says(&world, "branch", Some("feature"));
    git_says(&world, "trunks", Some("refs/heads/master"));
    git_says(&world, "merge-base", Some(FORK));
    trueflow_prints(
        &world,
        &json!([{"path": "src/lib.rs", "language": "Rust",
                 "blocks": [block(BLOCK_A, "function", (10, 14), "fn a() {}")]}]),
        &json!([]),
    );
    let server = world.serve();

    // On a branch of its own, what no tool is known to have written is the
    // session's in its commits, but not in a review of all the tree holds.
    let own = server.get("/api/sessions/s1/review");
    assert_eq!(
        (&own["mixed"], owners(&own)),
        (
            &json!(false),
            vec![("src/lib.rs".to_owned(), written_by("s1"))]
        )
    );
    let everything = plan(json!({"range": {"kind": "everything"}}));
    let all = planned_review(&server, "s1", &everything);
    assert_eq!(
        (&all["mixed"], owners(&all)),
        (
            &json!(true),
            vec![("src/lib.rs".to_owned(), json!({"kind": "unknown"}))]
        )
    );

    // So a note given in that review is recorded and sent to no one.
    let mut note = verdict("s1", "comment", Some("whose is this?"));
    note["plan"] = everything;
    let (status, body) = act(&server, note);
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        (&body["feedback"]["state"], &body["feedback"]["owner"]),
        (&json!("unsent"), &json!({"kind": "unknown"}))
    );
    assert_eq!(asked_of(&world, "trueflow", " mark ").len(), 1);
}

#[test]
fn direct_pr_discovery_and_bidirectional_graph_edges_work_end_to_end() {
    let world = World::new();
    world.session(
        "s1",
        "Base WAL framing",
        &[user(
            "u1",
            "Discussed https://acme.slack.com/archives/C01ENG/p1700000000000100 alongside https://github.com/acme/core/pull/100",
        )],
    );
    world.hold(&["s1"]);
    world.github(json!({
        "data": {
            "r0": {
                "t100": {
                    "__typename": "PullRequest",
                    "number": 100,
                    "title": "WAL base framing",
                    "url": "https://github.com/acme/core/pull/100",
                    "prState": "OPEN",
                    "isDraft": false,
                    "updatedAt": "2026-06-01T10:00:00Z",
                    "author": { "login": "jmq" },
                    "repository": { "nameWithOwner": "acme/core" },
                    "headRefName": "feat/wal-base",
                    "baseRefName": "main",
                    "mergeStateStatus": "CLEAN",
                    "reviewDecision": "APPROVED",
                    "commits": { "nodes": [{ "commit": { "statusCheckRollup": { "state": "SUCCESS", "contexts": { "nodes": [] } } } }] },
                    "reviewThreads": { "nodes": [] },
                    "closingIssuesReferences": { "nodes": [] }
                }
            },
            "authored": {
                "nodes": [
                    {
                        "__typename": "PullRequest",
                        "number": 101,
                        "title": "WAL child handshake",
                        "url": "https://github.com/acme/core/pull/101",
                        "prState": "OPEN",
                        "isDraft": false,
                        "updatedAt": "2026-06-02T12:00:00Z",
                        "author": { "login": "jmq" },
                        "repository": { "nameWithOwner": "acme/core" },
                        "headRefName": "feat/wal-child",
                        "baseRefName": "feat/wal-base",
                        "mergeStateStatus": "BLOCKED",
                        "reviewDecision": "CHANGES_REQUESTED",
                        "commits": { "nodes": [{ "commit": { "statusCheckRollup": { "state": "FAILURE", "contexts": { "nodes": [] } } } }] },
                        "reviewThreads": {
                            "nodes": [
                                {
                                    "isResolved": false,
                                    "isOutdated": false,
                                    "comments": { "nodes": [{ "url": "https://github.com/acme/core/pull/101#discussion_r1", "path": "src/wal.rs", "line": 42, "bodyText": "Guard EOF here", "author": { "login": "alice" } }] }
                                },
                                {
                                    "isResolved": false,
                                    "isOutdated": true,
                                    "comments": { "nodes": [{ "url": "https://github.com/acme/core/pull/101#discussion_r2", "path": "src/old.rs", "line": 7, "bodyText": "Outdated nit", "author": { "login": "bob" } }] }
                                }
                            ]
                        },
                        "closingIssuesReferences": {
                            "nodes": [
                                { "number": 50, "repository": { "nameWithOwner": "acme/core" } }
                            ]
                        }
                    }
                ]
            },
            "reviewRequested": {
                "nodes": [
                    {
                        "__typename": "PullRequest",
                        "number": 202,
                        "title": "Fix connection leak",
                        "url": "https://github.com/acme/core/pull/202",
                        "prState": "OPEN",
                        "isDraft": false,
                        "updatedAt": "2026-06-02T13:00:00Z",
                        "author": { "login": "teammate" },
                        "repository": { "nameWithOwner": "acme/core" },
                        "headRefName": "fix/conn-leak",
                        "baseRefName": "main",
                        "mergeStateStatus": "CLEAN",
                        "reviewDecision": "REVIEW_REQUIRED",
                        "commits": { "nodes": [{ "commit": { "statusCheckRollup": { "state": "SUCCESS", "contexts": { "nodes": [] } } } }] },
                        "reviewThreads": { "nodes": [] },
                        "closingIssuesReferences": { "nodes": [] }
                    }
                ]
            }
        }
    }));

    let server = world.serve();
    let g = server.wait_for(|g| {
        let objs = g["objects"].as_array().unwrap();
        objs.iter()
            .any(|o| o["url"] == "https://github.com/acme/core/pull/101")
            && objs
                .iter()
                .any(|o| o["url"] == "https://github.com/acme/core/pull/202")
    });
    let objs = g["objects"].as_array().unwrap();
    let pr100 = objs
        .iter()
        .find(|o| o["url"] == "https://github.com/acme/core/pull/100")
        .unwrap();
    let pr101 = objs
        .iter()
        .find(|o| o["url"] == "https://github.com/acme/core/pull/101")
        .unwrap();
    let pr202 = objs
        .iter()
        .find(|o| o["url"] == "https://github.com/acme/core/pull/202")
        .unwrap();
    let slack = objs.iter().find(|o| o["kind"] == "slackThread").unwrap();

    // Authored vs review-requested discovery flags + outdated thread filtering + anchor path/line
    assert_eq!(pr101["authored"], true);
    assert!(!pr101["reviewRequested"].as_bool().unwrap_or(false));
    assert_eq!(pr101["repository"], "acme/core");
    assert_eq!(pr101["unresolvedThreads"], 1);
    let anchors = pr101["anchors"].as_array().unwrap();
    assert_eq!(anchors.len(), 1);
    assert_eq!(anchors[0]["path"], "src/wal.rs");
    assert_eq!(anchors[0]["line"], 42);

    assert!(!pr202["authored"].as_bool().unwrap_or(false));
    assert_eq!(pr202["reviewRequested"], true);
    assert_eq!(pr202["author"], "teammate");

    // Bidirectional automatic graph edges: stackedOn + discussedIn
    let edges = g["edges"].as_array().unwrap();
    let pr100_uri = format!("object:{}", pr100["id"].as_str().unwrap());
    let pr101_uri = format!("object:{}", pr101["id"].as_str().unwrap());
    let slack_uri = format!("object:{}", slack["id"].as_str().unwrap());
    assert!(
        edges.iter().any(|e| {
            e["from"] == pr101_uri && e["to"] == pr100_uri && e["kind"] == "stackedOn"
        }),
        "expected stackedOn edge {pr101_uri} -> {pr100_uri} in {edges:?}"
    );
    assert!(
        edges.iter().any(|e| {
            ((e["from"] == slack_uri && e["to"] == pr100_uri)
                || (e["from"] == pr100_uri && e["to"] == slack_uri))
                && e["kind"] == "discussedIn"
        }),
        "expected discussedIn edge between {slack_uri} and {pr100_uri} in {edges:?}"
    );

    // Manual bidirectional LinkNodes from PR -> Session also pins on Session -> PR!
    let (status, resp) = act(
        &server,
        json!({
            "type": "linkNodes",
            "a": pr101_uri,
            "b": "session:s1",
            "note": "drive child PR"
        }),
    );
    assert_eq!(status, 200, "{resp}");
    let g2 = server.wait_for(|g| {
        g["edges"].as_array().unwrap().iter().any(|e| {
            e["manual"] == true
                && ((e["from"] == "session:s1" && e["to"] == pr101_uri)
                    || (e["from"] == pr101_uri && e["to"] == "session:s1"))
        })
    });
    assert!(
        session(&g2, "s1")["objects"]
            .as_array()
            .unwrap()
            .iter()
            .any(|o| o["object"] == pr101["id"] && o["kind"] == "pinned"),
        "expected PR #101 to be pinned onto s1"
    );

    // Manual UnlinkNodes removes both the manual edge and the synced pin!
    let (status, resp) = act(
        &server,
        json!({
            "type": "unlinkNodes",
            "a": pr101_uri,
            "b": "session:s1"
        }),
    );
    assert_eq!(status, 200, "{resp}");
    let g3 = server.wait_for(|g| {
        !g["edges"].as_array().unwrap().iter().any(|e| {
            e["manual"] == true
                && ((e["from"] == "session:s1" && e["to"] == pr101_uri)
                    || (e["from"] == pr101_uri && e["to"] == "session:s1"))
        })
    });
    assert!(
        !session(&g3, "s1")["objects"]
            .as_array()
            .unwrap()
            .iter()
            .any(|o| o["object"] == pr101["id"]),
        "expected PR #101 pin to be removed from s1"
    );
}

/// A session `s1` that has stopped, on the branch `feature`, which left
/// `main` at `FORK`: its three commits are its own work. The daemon looks
/// at them in the background.
fn stopped_on_a_branch(world: &World) {
    review_tools(world);
    world.queue.set(true);
    let lib = world.path("proj/src/lib.rs");
    world.session(
        "s1",
        "Add the parser",
        &[
            user("u1", "add a parser"),
            writes("a1", "c1", lib.to_str().unwrap()),
            result("r1", "c1", "write", "ok"),
            says("a2", "Done."),
        ],
    );
    world.hold(&["s1"]);
    git_says(world, "head", Some(HEAD));
    git_says(world, "branch", Some("feature"));
    git_says(world, "trunks", Some("refs/heads/main"));
    git_says(world, "merge-base", Some(FORK));
    git_says(world, "count", Some("3"));
    git_counts(world, &[(40, 2, "src/lib.rs"), (12, 0, "src/parse.rs")]);
    git_says(
        world,
        "log",
        Some("abc1234 Add the parser\ndef5678 Name the tokens"),
    );
    git_says(
        world,
        "diff",
        Some("diff --git a/src/lib.rs b/src/lib.rs\n+pub fn parse() {}"),
    );
}

/// The two blocks of `src/lib.rs` that the stand-in trueflow lists as
/// having no approval.
fn two_blocks(world: &World) {
    trueflow_prints(
        world,
        &json!([{"path": "src/lib.rs", "language": "Rust", "blocks": [
            block(BLOCK_A, "function", (10, 14), "fn a() {}"),
            block(BLOCK_B, "function", (4, 7), "fn b() {}"),
        ]}]),
        &json!([]),
    );
}

/// The sessions with work that waits to be read, as the graph lists them.
fn queue(graph: &Value) -> Vec<Value> {
    graph["reviewQueue"].as_array().cloned().unwrap_or_default()
}

/// The reading of the first session in the queue, at a glance; null when
/// the queue is empty.
fn glance(graph: &Value) -> Value {
    queue(graph)
        .first()
        .map_or(Value::Null, |entry| entry["reading"].clone())
}

/// The inbox items that say a session has work to read.
fn work_to_read(graph: &Value) -> Vec<Value> {
    let inbox = graph["inbox"].as_array().cloned().unwrap_or_default();
    inbox
        .into_iter()
        .filter(|item| item["kind"] == "reviewDue")
        .collect()
}

/// What `GET` of `path` answers once `ready` holds of it. Scans and
/// readings are made in the background.
fn answer_when(server: &Server, path: &str, ready: impl Fn(&Value) -> bool) -> Value {
    let deadline = std::time::Instant::now() + PATIENCE;

    loop {
        let answer = server.get(path);
        if ready(&answer) {
            return answer;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{path} never came to it: {answer}"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// The leverage reading of the review of `s1` once models have read it.
fn read_reading(server: &Server) -> Value {
    answer_when(server, "/api/sessions/s1/leverage", |reading| {
        reading["state"] == "read"
    })
}

/// Starts the daemon with the models `first` and `second` as readers of
/// the brief `brief.md`.
fn serve_with_readers(world: &World, more: &[&str]) -> Server {
    fs::write(
        world.path("brief.md"),
        "THE BRIEF: flag what things rest on.\n",
    )
    .unwrap();
    let brief = world.path("brief.md");
    let mut flags = vec![
        "--review-model",
        "first",
        "--review-model",
        "second",
        "--review-brief",
        brief.to_str().unwrap(),
    ];
    flags.extend_from_slice(more);
    // Readers are models, whatever replies a test sets.
    world.llm.set(true);
    world.serve_with(&flags)
}

/// What a reader returns: a map and a queue, in its own words.
const READER_SAYS: &str = "## Story\n1. Tokens are plain data.\n\n## Queue\n1. Token ids\n";

/// What the editor returns: two flags that stand, and parts that do not.
fn merged() -> Value {
    json!({
        "story": ["Tokens are plain data.", "The parser builds on tokens.", "  "],
        "calls": [{"from": "parse", "to": "next_token"}, {"from": "parse", "to": "next_token"},
                  {"from": "", "to": "lost"}],
        "names": [
            {"name": "Token", "shape": "kind, span", "path": "src/lib.rs", "line": 3, "doubt": null},
            {"name": "parse", "shape": "(text, strict, legacy, depth)", "path": "src/parse.rs:12",
             "line": null, "doubt": "Four parameters, two of them flags."},
        ],
        "flags": [
            {"title": "Token ids are array positions", "path": "src/lib.rs", "line": "41",
             "symbol": "Token", "kind": "One-way doors",
             "decided": "A token is named by its position.",
             "restsOn": "The stored cache and two callers.", "instead": "A stable id.",
             "ask": "Will tokens be stored across versions?", "readers": [1, 2, 7]},
            // Names no alternative, so it fails the brief's test.
            {"title": "Loop is long", "path": "src/lib.rs", "line": 1, "kind": "Doubt",
             "decided": "One loop.", "restsOn": "Nothing much.", "instead": "", "ask": "Split it?",
             "readers": [1]},
            // The path leaves the working tree, so the flag has no place.
            {"title": "The parser owns the cache", "path": "../outside.rs", "line": 9,
             "symbol": null, "kind": "Structure", "decided": "The parser writes the cache.",
             "restsOn": "Every reader of the cache.", "instead": "A cache module.",
             "ask": "Who should own it?", "readers": ["2"]},
        ],
        "leftClosed": "The tokenizer's inner loop.",
    })
}

/// The report that `merged` comes to.
fn report() -> Value {
    json!({
        "story": ["Tokens are plain data.", "The parser builds on tokens."],
        "calls": [{"from": "parse", "to": "next_token"}],
        "names": [
            {"name": "Token", "shape": "kind, span",
             "place": {"path": "src/lib.rs", "line": 3}, "doubt": null},
            {"name": "parse", "shape": "(text, strict, legacy, depth)",
             "place": {"path": "src/parse.rs", "line": 12},
             "doubt": "Four parameters, two of them flags."},
        ],
        "flags": [
            {"title": "Token ids are array positions",
             "place": {"path": "src/lib.rs", "line": 41}, "symbol": "Token",
             "kind": "One-way doors", "decided": "A token is named by its position.",
             "restsOn": "The stored cache and two callers.", "instead": "A stable id.",
             "ask": "Will tokens be stored across versions?", "raisedBy": [0, 1]},
            {"title": "The parser owns the cache", "place": null, "symbol": null,
             "kind": "Structure", "decided": "The parser writes the cache.",
             "restsOn": "Every reader of the cache.", "instead": "A cache module.",
             "ask": "Who should own it?", "raisedBy": [1]},
        ],
        "leftClosed": "The tokenizer's inner loop.",
    })
}

#[test]
fn a_stopped_session_s_unread_work_is_queued_and_named_in_the_inbox() {
    let world = World::new();
    stopped_on_a_branch(&world);
    two_blocks(&world);
    let server = world.serve();

    // What waits is sized by git and by trueflow: two blocks of four and
    // three lines, at ten seconds a block and two a line.
    let graph = server.wait_for(|graph| !queue(graph).is_empty());
    assert_eq!(
        queue(&graph),
        [json!({
            "session": "s1",
            "subject": {"worktree": world.path("proj"), "base": FORK, "head": HEAD, "paths": []},
            "branch": "feature",
            "mixed": false,
            "commits": 3,
            "changed": {"files": 2, "added": 52, "removed": 2},
            "blocks": {"state": "counted", "pending": 2, "seconds": 34},
            // The daemon was started without models that read.
            "reading": {"state": "off"},
        })]
    );
    // The session has stopped and the work is its own, so the inbox says
    // that there is something to read, as of the commit it stands at.
    let due = work_to_read(&graph);
    assert_eq!(due.len(), 1, "{due:?}");
    assert_eq!(
        (
            &due[0]["key"],
            &due[0]["stateDigest"],
            &due[0]["title"],
            &due[0]["detail"],
            &due[0]["targetUri"]
        ),
        (
            &json!("review:s1"),
            &json!(HEAD),
            &json!("Add the parser"),
            &json!("2 blocks, about 34 s"),
            &json!("session:s1")
        )
    );

    // Once its last block is approved nothing waits, and the session
    // leaves the queue and the inbox.
    trueflow_prints(&world, &json!([]), &json!([]));
    let (status, _) = act(&server, verdict("s1", "approved", None));
    assert_eq!(status, 200);
    let graph = server.wait_for(|graph| queue(graph).is_empty());
    assert_eq!(work_to_read(&graph), [] as [Value; 0]);
}

#[test]
fn work_on_a_shared_branch_is_queued_without_an_inbox_item_and_sized_by_git_alone() {
    let world = World::new();
    reviewed_on_master(&world, &[user("u1", "hi"), says("a1", "Done.")]);
    world.queue.set(true);
    git_says(&world, "count", Some("1"));
    git_counts(&world, &[(7, 1, "src/lib.rs")]);
    // trueflow fails: the stand-in has no review to print.
    let server = world.serve();

    let graph = server.wait_for(|graph| !queue(graph).is_empty());
    let entries = queue(&graph);
    assert_eq!(entries.len(), 1);
    assert_eq!(
        (
            &entries[0]["mixed"],
            &entries[0]["commits"],
            &entries[0]["changed"],
            &entries[0]["blocks"]
        ),
        (
            // Commits made on `master` since the session started may be
            // any session's.
            &json!(true),
            &json!(1),
            &json!({"files": 1, "added": 7, "removed": 1}),
            &json!({"state": "unknown", "why": "Error: the revision could not be resolved"})
        )
    );
    // Nothing says the work is this session's, so the inbox stays quiet.
    assert_eq!(work_to_read(&graph), [] as [Value; 0]);
}

#[test]
fn a_reading_is_made_by_every_model_alone_and_merged_by_the_first() {
    let world = World::new();
    stopped_on_a_branch(&world);
    two_blocks(&world);
    world.model("leverage-read", READER_SAYS);
    world.model("leverage-merge", &merged().to_string());
    let server = serve_with_readers(&world, &[]);

    // Nothing is read until it is asked for.
    let unread = answer_when(&server, "/api/sessions/s1/leverage", |_| true);
    let subject = json!({"worktree": world.path("proj"), "base": FORK, "head": HEAD, "paths": []});
    assert_eq!(
        (&unread["state"], &unread["subject"], &unread["models"]),
        (&json!("unread"), &subject, &json!(["first", "second"]))
    );
    let graph = server.wait_for(|graph| !queue(graph).is_empty());
    assert_eq!(queue(&graph)[0]["reading"], json!({"state": "unread"}));
    assert_eq!(world.asked("leverage-read"), 0);

    let (status, asked) = act(&server, json!({"type": "leverageRead", "session": "s1"}));
    assert_eq!((status, &asked["asked"]), (200, &json!("waiting")));
    let reading = read_reading(&server);
    let record = &reading["record"];
    assert_eq!(reading["id"], unread["id"]);
    assert_eq!(record["subject"], subject);
    assert_eq!(record["session"], "s1");
    assert_eq!(
        record["outcome"],
        json!({"state": "ready", "report": report()})
    );
    let said: Vec<(&Value, &Value, &Value)> = record["readers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|reader| (&reader["model"], &reader["state"], &reader["reply"]))
        .collect();
    let reply = json!(READER_SAYS.trim());
    assert_eq!(
        said,
        [
            (&json!("first"), &json!("answered"), &reply),
            (&json!("second"), &json!("answered"), &reply)
        ]
    );

    // Each reader ran alone in the working tree, with tools that read and
    // none that write. The first to answer merged, with no tools at all.
    let mut readers = world.asked_with("leverage-read");
    readers.sort();
    assert_eq!(readers.len(), 2);
    for (run, model) in readers.iter().zip(["first", "second"]) {
        assert_eq!(flag(run, "--model"), model);
        assert_eq!(flag(run, "--tools"), "read,grep,glob");
        assert_eq!(flag(run, "--max-time"), "600");
        assert!(!run.contains(&"--no-tools".to_owned()), "{run:?}");
    }
    let editors = world.asked_with("leverage-merge");
    assert_eq!(editors.len(), 1);
    assert_eq!(flag(&editors[0], "--model"), "first");
    assert!(editors[0].contains(&"--no-tools".to_owned()));
    // A reader is given the brief, then the change: what it is, its
    // commits and its diff.
    let asked_to_read = world.prompt("leverage-read", "second");
    for part in [
        "THE BRIEF: flag what things rest on.",
        &format!(
            "Change: commits after {} through {}.",
            &FORK[..12],
            &HEAD[..12]
        ),
        "abc1234 Add the parser\ndef5678 Name the tokens",
        "+pub fn parse() {}",
    ] {
        assert!(asked_to_read.contains(part), "{part:?} in {asked_to_read}");
    }
    // The editor is given the brief and what each reader returned.
    let asked_to_merge = world.prompt("leverage-merge", "first");
    for part in [
        "THE BRIEF: flag what things rest on.",
        "# Reader 1 (first)\n\n## Story",
        "# Reader 2 (second)\n\n## Story",
    ] {
        assert!(
            asked_to_merge.contains(part),
            "{part:?} in {asked_to_merge}"
        );
    }

    // The queue says how many flags wait on an answer.
    let graph = server.wait_for(|graph| glance(graph)["state"] == "ready");
    assert_eq!(
        queue(&graph)[0]["reading"],
        json!({"state": "ready", "flags": 2, "open": 2})
    );
    assert_eq!(
        work_to_read(&graph)[0]["detail"],
        "2 decisions to answer · 2 blocks, about 34 s"
    );

    // A change that was read is not read twice, unless asked to be.
    let (_, kept) = act(&server, json!({"type": "leverageRead", "session": "s1"}));
    assert_eq!(kept["asked"], "kept");
    assert_eq!(world.asked("leverage-read"), 2);
    drop(server);

    // The reading outlives the daemon.
    let server = serve_with_readers(&world, &[]);
    let reread = read_reading(&server);
    assert_eq!(reread["record"], reading["record"]);
    assert_eq!(world.asked("leverage-read"), 2);
    let again = json!({"type": "leverageRead", "session": "s1", "again": true});
    assert_eq!(act(&server, again).1["asked"], "waiting");
    // From the moment it is asked for until it ends, the change is being
    // read, not read.
    read_reading(&server);
    assert_eq!(world.asked("leverage-read"), 4);
}

#[test]
fn a_reading_stands_on_the_readers_that_answered_and_says_what_failed() {
    let world = World::new();
    stopped_on_a_branch(&world);
    two_blocks(&world);
    world.model("leverage-merge", &merged().to_string());
    // omp prints why its provider refused where the answer would be.
    let refused = "\nRESOURCE_EXHAUSTED (code 429): no capacity\nmore\n";
    world.model_as("leverage-read", "first", refused);
    world.model_as("leverage-read", "second", "");
    let server = serve_with_readers(&world, &[]);
    let read = |again: bool| {
        let before = world.asked("leverage-read");
        let ask = json!({"type": "leverageRead", "session": "s1", "again": again});
        assert_eq!(act(&server, ask).0, 200);
        answer_when(&server, "/api/sessions/s1/leverage", |reading| {
            reading["state"] == "read" && world.asked("leverage-read") > before
        })
    };
    let states = |reading: &Value| -> Vec<Value> {
        let readers = reading["record"]["readers"].as_array().unwrap();
        readers
            .iter()
            .map(|reader| json!([reader["state"], reader["why"]]))
            .collect()
    };
    let quota = json!(["failed", "RESOURCE_EXHAUSTED (code 429): no capacity"]);

    // No reader answered: each says why, and nothing is merged.
    let reading = read(false);
    assert_eq!(
        reading["record"]["outcome"],
        json!({"state": "failed", "why": "no reader returned a valid review"})
    );
    assert_eq!(
        states(&reading),
        [
            quota.clone(),
            json!(["failed", "reader returned an empty reply"])
        ]
    );
    assert_eq!(world.asked("leverage-merge"), 0);
    // The queue shows that it failed, and the inbox item says only what
    // trueflow counts.
    let graph = server.wait_for(|graph| glance(graph)["state"] == "failed");
    assert_eq!(work_to_read(&graph)[0]["detail"], "2 blocks, about 34 s");

    // An editor's reply that is not a report is no report.
    world.model_as("leverage-read", "second", READER_SAYS);
    world.model("leverage-merge", "I could not decide.");
    let reading = read(true);
    assert_eq!(
        reading["record"]["outcome"],
        json!({"state": "failed", "why": "merge reply did not match the report schema"})
    );

    // One reader failed: the report rests on the other, which also edits,
    // and a flag is raised by no reader that did not answer.
    world.model("leverage-merge", &merged().to_string());
    let reading = read(true);
    assert_eq!(states(&reading), [quota, json!(["answered", null])]);
    let flags = &reading["record"]["outcome"]["report"]["flags"];
    assert_eq!(
        (&flags[0]["raisedBy"], &flags[1]["raisedBy"]),
        (&json!([1]), &json!([1]))
    );
    assert_eq!(
        models_asked(&world, "leverage-merge"),
        ["second".to_owned(), "second".to_owned()]
    );
    let prompt = world.prompt("leverage-merge", "second");
    assert!(!prompt.contains("# Reader 1 (first)"), "{prompt}");
    assert!(prompt.contains("# Reader 2 (second)"), "{prompt}");

    // The reviewer answers a flag, then has the change read again, and no
    // reader answers. The report stands, with the answer, and says that
    // reading it again came to nothing.
    let answer = json!({"type": "leverageAnswer", "session": "s1", "reading": reading["id"],
                        "readAt": reading["record"]["finishedAt"], "flag": 1,
                        "verdict": "approved", "note": null});
    assert_eq!(act(&server, answer).0, 200);
    world.model_as("leverage-read", "second", "");
    let stood = read(true);
    assert_eq!(stood["record"]["outcome"], reading["record"]["outcome"]);
    assert_eq!(
        stood["record"]["finishedAt"],
        reading["record"]["finishedAt"]
    );
    assert_eq!(stood["record"]["answers"]["1"]["verdict"], "approved");
    assert_eq!(
        stood["record"]["again"]["why"],
        "no reader returned a valid review (first: RESOURCE_EXHAUSTED (code 429): no capacity; \
         second: reader returned an empty reply)"
    );
}

#[test]
fn a_change_too_large_or_empty_is_not_given_to_a_reader() {
    let world = World::new();
    stopped_on_a_branch(&world);
    two_blocks(&world);
    let server = serve_with_readers(&world, &[]);
    let outcome = |again: bool| {
        let before = asked_of(&world, "git", "diff --no-ext-diff").len();
        let ask = json!({"type": "leverageRead", "session": "s1", "again": again});
        assert_eq!(act(&server, ask).0, 200);
        let reading = answer_when(&server, "/api/sessions/s1/leverage", |reading| {
            reading["state"] == "read"
                && asked_of(&world, "git", "diff --no-ext-diff").len() > before
        });
        reading["record"]["outcome"].clone()
    };

    let large = "+a line of a very large change\n".repeat(20_000);
    git_says(&world, "diff", Some(&large));
    assert_eq!(
        outcome(false),
        json!({"state": "tooLarge", "bytes": large.len() + 1, "limit": 600_000})
    );
    git_says(&world, "diff", Some(""));
    assert_eq!(outcome(true), json!({"state": "empty"}));
    assert_eq!(world.asked("leverage-read"), 0);
    // What was asked of git: the commits after the fork, up to the head.
    let diffs = asked_of(&world, "git", "diff --no-ext-diff");
    assert!(
        diffs[0].ends_with(&format!("diff --no-ext-diff --no-color {FORK} {HEAD} --")),
        "{diffs:?}"
    );
}

#[test]
fn an_answer_to_a_flag_is_kept_and_a_rejection_is_sent_to_the_session() {
    let world = World::new();
    stopped_on_a_branch(&world);
    // trueflow fails, so the flags are all there is to say what waits.
    world.model("leverage-read", READER_SAYS);
    world.model("leverage-merge", &merged().to_string());
    let server = serve_with_readers(&world, &[]);
    let mut extension = world.extension();
    extension.say(json!({"type": "hello", "session": "s1", "working": false}));
    server.events().next("links", |links| {
        *links == json!([{"session": "s1", "working": false}])
    });
    assert_eq!(
        act(&server, json!({"type": "leverageRead", "session": "s1"})).0,
        200
    );
    let reading = read_reading(&server);
    let answer = |flag: usize, verdict: &str, note: Option<&str>| {
        json!({"type": "leverageAnswer", "session": "s1", "reading": reading["id"],
               "readAt": reading["record"]["finishedAt"], "flag": flag,
               "verdict": verdict, "note": note})
    };

    // A flag that stands is answered and no one is told.
    assert_eq!(
        act(&server, answer(1, "approved", None)),
        (200, json!({"ok": true, "feedback": {"state": "none"}}))
    );
    let graph = server.wait_for(|graph| glance(graph)["open"] == 1);
    assert_eq!(
        work_to_read(&graph)[0]["detail"],
        "1 decision to answer · 3 commits, 2 files"
    );

    // What does not say why is refused, as is an answer to a flag the
    // reading does not have, or to a reading that has been made again.
    let (status, refused) = act(&server, answer(0, "rejected", Some("  ")));
    assert_eq!(
        (status, &refused["error"]),
        (400, &json!("a rejection or a comment says why in a note"))
    );
    assert_eq!(act(&server, answer(2, "approved", None)).0, 400);
    let mut stale = answer(0, "approved", None);
    stale["readAt"] = json!(1);
    assert_eq!(act(&server, stale).0, 409);

    std::thread::scope(|scope| {
        // A rejection is kept, then the session is told which decision it
        // is about, where it is, and what was said.
        let mut rejected = answer(0, "rejected", Some("Use a stable id."));
        rejected["id"] = json!("note-1");
        let sent = scope.spawn(|| act(&server, rejected));
        let command = extension.answer(json!({"ok": true}));
        assert_eq!(
            (&command["action"], &command["promptId"], &command["text"]),
            (
                &json!("prompt"),
                &json!("note-1"),
                &json!(format!(
                    "Review feedback on a design decision via Switchboard.\n\n\
                     Token ids are array positions\n\
                     `src/lib.rs`, line 41 (Token), as of commit {}\n\
                     Decided: A token is named by its position.\n\
                     Instead: A stable id.\n\
                     Verdict: change it\n\nUse a stable id.",
                    &HEAD[..12]
                ))
            )
        );
        assert_eq!(
            sent.join().unwrap(),
            (
                200,
                json!({"ok": true, "feedback": {"state": "delivered", "sessionId": "s1"}})
            )
        );
    });

    // Both answers are kept with the reading. With every flag answered
    // and no count from trueflow, nothing waits.
    let answered = read_reading(&server);
    let answers = &answered["record"]["answers"];
    assert_eq!(
        (
            &answers["0"]["verdict"],
            &answers["0"]["note"],
            &answers["1"]["verdict"],
            &answers["1"]["note"]
        ),
        (
            &json!("rejected"),
            &json!("Use a stable id."),
            &json!("approved"),
            &json!(null)
        )
    );
    server.wait_for(|graph| queue(graph).is_empty());

    // The session commits again. The editor of the next reading is told
    // what was answered, so that the same flag is not raised twice.
    let next = "4444444444444444444444444444444444444444";
    git_says(&world, "head", Some(next));
    assert_eq!(
        act(&server, json!({"type": "leverageRead", "session": "s1"})).1["asked"],
        "waiting"
    );
    let later = answer_when(&server, "/api/sessions/s1/leverage", |reading| {
        reading["state"] == "read" && reading["subject"]["head"] == next
    });
    let merge = world.prompt("leverage-merge", "first");
    for part in [
        "# Previously answered flags",
        "- Token ids are array positions: A token is named by its position. \
         Verdict: change requested: Use a stable id.",
        "- The parser owns the cache: The parser writes the cache. Verdict: approved",
    ] {
        assert!(merge.contains(part), "{part:?} in {merge}");
    }
    // The new reading holds what was answered on the one before it.
    let settled = |reading: &Value| -> Vec<Value> {
        let settled = reading["record"]["settled"].as_array().unwrap();
        settled
            .iter()
            .map(|said| json!([said["title"], said["verdict"], said["note"]]))
            .collect()
    };
    let earlier = [
        json!([
            "Token ids are array positions",
            "rejected",
            "Use a stable id."
        ]),
        json!(["The parser owns the cache", "approved", null]),
    ];
    assert_eq!(settled(&later), earlier);

    // Reading the same commits again takes the place of their reading:
    // what was said of its flags is kept as well, the latest first.
    let stands = json!({"type": "leverageAnswer", "session": "s1", "reading": later["id"],
                        "readAt": later["record"]["finishedAt"], "flag": 1,
                        "verdict": "approved", "note": null});
    assert_eq!(act(&server, stands).0, 200);
    let again = json!({"type": "leverageRead", "session": "s1", "again": true});
    assert_eq!(act(&server, again).1["asked"], "waiting");
    let reread = answer_when(&server, "/api/sessions/s1/leverage", |reading| {
        reading["state"] == "read" && reading["record"]["answers"] == json!({})
    });
    assert_eq!(
        settled(&reread),
        [
            json!(["The parser owns the cache", "approved", null]),
            earlier[0].clone(),
            earlier[1].clone()
        ]
    );
}

/// Sets the last write of the session `s1` to `minutes` ago.
fn written_ago(world: &World, minutes: u64) {
    let at = std::time::SystemTime::now() - std::time::Duration::from_secs(minutes * 60);
    let file = fs::File::options()
        .append(true)
        .open(world.session_path("s1"))
        .unwrap();
    file.set_modified(at).unwrap();
}

/// Has the daemon apply a change that does not bear on reviews, and
/// returns the graph after it. By then it has looked once more for
/// readings to start.
fn after_another_look(server: &Server) -> Value {
    let (status, _) = act(
        server,
        json!({"type": "upsertProject", "name": "Elsewhere"}),
    );
    assert_eq!(status, 200);
    server.get("/api/graph")
}

#[test]
fn a_quiet_session_s_own_work_is_read_without_being_asked() {
    // A session that stopped ten minutes ago, on a branch of its own.
    let world = World::new();
    stopped_on_a_branch(&world);
    two_blocks(&world);
    world.model("leverage-read", READER_SAYS);
    world.model("leverage-merge", &merged().to_string());
    written_ago(&world, 10);
    let server = serve_with_readers(&world, &["--review-auto"]);
    let graph = server.wait_for(|graph| glance(graph)["state"] == "ready");
    assert_eq!(
        queue(&graph)[0]["reading"],
        json!({"state": "ready", "flags": 2, "open": 2})
    );
    assert_eq!(world.asked("leverage-read"), 2);
    // It is read once.
    assert_eq!(
        queue(&after_another_look(&server))[0]["reading"]["state"],
        "ready"
    );
    assert_eq!(world.asked("leverage-read"), 2);

    // The session commits again. Its branch was read a moment ago, so the
    // new commit waits: a session that commits before every pause would be
    // read at each of them. A verdict has the daemon look at the commits
    // again.
    let next = "4444444444444444444444444444444444444444";
    git_says(&world, "head", Some(next));
    assert_eq!(act(&server, verdict("s1", "approved", None)).0, 200);
    server.wait_for(|graph| {
        queue(graph)
            .first()
            .is_some_and(|entry| entry["subject"]["head"] == next)
    });
    assert_eq!(
        queue(&after_another_look(&server))[0]["reading"],
        json!({"state": "unread"})
    );
    assert_eq!(world.asked("leverage-read"), 2);
    // Asked for, it is read at once.
    let ask = json!({"type": "leverageRead", "session": "s1"});
    assert_eq!(act(&server, ask).1["asked"], "waiting");
    server.wait_for(|graph| glance(graph)["state"] == "ready");
    assert_eq!(world.asked("leverage-read"), 4);
    drop(server);

    // One that stopped a moment ago may be answered at once: its work is
    // left unread for now.
    let world = World::new();
    stopped_on_a_branch(&world);
    two_blocks(&world);
    let server = serve_with_readers(&world, &["--review-auto"]);
    server.wait_for(|graph| !queue(graph).is_empty());
    assert_eq!(
        queue(&after_another_look(&server))[0]["reading"],
        json!({"state": "unread"})
    );
    drop(server);

    // Work on a shared branch may be anyone's: it is read when asked.
    let world = World::new();
    reviewed_on_master(&world, &[user("u1", "hi"), says("a1", "Done.")]);
    world.queue.set(true);
    two_blocks(&world);
    written_ago(&world, 10);
    let server = serve_with_readers(&world, &["--review-auto"]);
    server.wait_for(|graph| !queue(graph).is_empty());
    assert_eq!(
        queue(&after_another_look(&server))[0]["reading"],
        json!({"state": "unread"})
    );
    assert_eq!(world.asked("leverage-read"), 0);

    // Without the flag nothing is read by itself.
    let world = World::new();
    stopped_on_a_branch(&world);
    two_blocks(&world);
    written_ago(&world, 10);
    let server = serve_with_readers(&world, &[]);
    server.wait_for(|graph| !queue(graph).is_empty());
    assert_eq!(
        queue(&after_another_look(&server))[0]["reading"],
        json!({"state": "unread"})
    );
}

#[test]
fn a_narrowed_review_is_read_as_it_is_narrowed() {
    let world = World::new();
    fs::create_dir_all(world.path("proj/src")).unwrap();
    stopped_on_a_branch(&world);
    git_says(&world, "revision", Some(BASE));
    let server = serve_with_readers(&world, &[]);
    let narrowed = json!({"range": {"kind": "since", "commit": "HEAD~2"}, "dirs": ["src"]});
    let of = |plan: &Value| {
        let plan = in_query(&plan.to_string());
        server.get(&format!("/api/sessions/s1/leverage?plan={plan}"))
    };

    // The commits after the one the plan names, under the folder it names.
    let unread = of(&narrowed);
    assert_eq!(
        (&unread["state"], &unread["subject"]),
        (
            &json!("unread"),
            &json!({"worktree": world.path("proj"), "base": BASE, "head": HEAD, "paths": ["src"]})
        )
    );
    // It is another change than all of the session's commits.
    assert_ne!(unread["id"], of(&json!({}))["id"]);
    let ask = json!({"type": "leverageRead", "session": "s1", "plan": narrowed});
    assert_eq!(act(&server, ask).1["asked"], "waiting");
    let plan = in_query(&narrowed.to_string());
    answer_when(
        &server,
        &format!("/api/sessions/s1/leverage?plan={plan}"),
        |reading| reading["state"] == "read",
    );
    let diffs = asked_of(&world, "git", "diff --no-ext-diff");
    assert!(
        diffs[0].ends_with(&format!(
            "diff --no-ext-diff --no-color {BASE} {HEAD} -- src"
        )),
        "{diffs:?}"
    );
    // The whole of the session's commits is still unread.
    assert_eq!(of(&json!({}))["state"], "unread");

    // A review of what is not committed has no commits to read, and one
    // of a session that has made none has nothing to read.
    assert_eq!(
        of(&json!({"range": {"kind": "uncommitted"}})),
        json!({"state": "notCommits", "range": "uncommitted"})
    );
    let ask = json!({"type": "leverageRead", "session": "s1",
                     "plan": {"range": {"kind": "uncommitted"}}});
    assert_eq!(act(&server, ask).0, 409);
    git_says(&world, "merge-base", Some(HEAD));
    git_says(&world, "before", Some(HEAD));
    assert_eq!(of(&json!({})), json!({"state": "noChanges"}));
}

#[test]
fn more_than_four_simultaneous_watches_all_fire_without_stranding() {
    let world = World::new();
    let pr_json = |ci_state: &str| {
        json!({"data": {"r0": {"t91": {
            "__typename": "PullRequest",
            "number": 91,
            "prState": "OPEN",
            "isDraft": false,
            "title": "Batch watch test",
            "url": "https://github.com/acme/widgets/pull/91",
            "createdAt": "2026-01-01T00:00:00Z",
            "updatedAt": "2026-01-02T00:00:00Z",
            "author": {"login": "jmq"},
            "commits": {"nodes": [{"commit": {
                "statusCheckRollup": {
                    "state": ci_state,
                    "contexts": { "nodes": [] }
                }
            }}]}
        }}}})
    };

    world.github(pr_json("PENDING"));
    world.session(
        "s1",
        "Watch batch session",
        &[
            user("u1", "Open PR"),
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
                "https://github.com/acme/widgets/pull/91\n",
            ),
        ],
    );
    world.hold(&["s1"]);
    world.model(
        "watch-compile",
        r##"{
            "on": ["prStateChanged"],
            "subjectUri": "#91",
            "predicate": "ciFailed",
            "condition": "CI fails on #91",
            "promptTemplate": "Fix CI on #91",
            "repeat": "once"
        }"##,
    );

    let server = world.serve();
    let mut extension = world.extension();
    extension.say(json!({"type": "hello", "session": "s1", "working": false}));
    server.events().next("links", |links| {
        *links == json!([{"session": "s1", "working": false}])
    });
    extension.say(json!({"type": "changed"}));
    let _ = server.wait_for(|g| session(g, "s1")["controlMode"] == "bridgeAttached");

    let bearer = format!("Bearer {}", server.token);
    let mut watch_ids = Vec::new();
    for i in 0..6 {
        let reply = server.send(
            "POST",
            "/api/watches",
            &[("Authorization", bearer.as_str())],
            &json!({
                "session": "s1",
                "text": format!("When CI fails on #91, run fix #{i}")
            })
            .to_string(),
        );
        assert_eq!(reply.status, 200, "{}", reply.body);
        let body: Value = serde_json::from_str(&reply.body).unwrap();
        watch_ids.push(body["watch"]["id"].as_str().unwrap().to_owned());
    }

    // Transition PR #91 to FAILURE; invalidate cached PR via one watch check so
    // the refresh updates the object for all 6 watches simultaneously.
    world.github(pr_json("FAILURE"));
    std::thread::scope(|scope| {
        let trigger_refresh = scope.spawn(|| {
            server.send(
                "POST",
                &format!("/api/watches/{}", watch_ids[0]),
                &[("Authorization", bearer.as_str())],
                &json!({ "evaluateNow": true }).to_string(),
            )
        });
        for _ in 0..6 {
            let cmd = extension.answer(json!({"ok": true}));
            assert_eq!(cmd["session"], "s1");
            assert_eq!(cmd["action"], "prompt");
        }
        let reply = trigger_refresh.join().unwrap();
        assert_eq!(reply.status, 200, "{}", reply.body);
    });

    let after = server.wait_for(|g| {
        g["watches"].as_array().is_some_and(|ws| {
            ws.len() == 6
                && ws
                    .iter()
                    .all(|w| w["status"] == "triggered" && w["fireCount"] == 1)
        })
    });
    assert_eq!(after["watchEvents"].as_array().unwrap().len(), 6);
}

#[test]
fn newly_closed_session_is_resumable_and_superseded_redirects_after_history_was_cached() {
    let world = World::new();
    world.session("s-live", "Will close soon", &[user("u1", "start")]);
    world.session("s-old", "Already closed", &[user("u1", "old work")]);
    world.session("s-target", "Survivor session", &[user("u1", "continue")]);
    world.hold(&["s-live", "s-target"]);
    let _agent = world.acp_agent(AcpAgent::default());
    let server = world.serve();

    let mut extension = world.extension();
    extension.say(json!({"type": "hello", "session": "s-target", "working": false}));
    server.events().next("links", |links| {
        *links == json!([{"session": "s-target", "working": false}])
    });
    extension.say(json!({"type": "changed"}));
    let _ = server.wait_for(|g| {
        session(g, "s-target")["controlMode"] == "bridgeAttached"
            && g["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["id"] == "s-live")
    });

    // Populate `shared.history` while `s-live` is still open and `s-old` is not superseded.
    let hist = server.get("/api/history");
    assert!(
        hist["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["id"] == "s-old")
    );
    assert!(
        !hist["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["id"] == "s-live")
    );

    // 1. Close `s-live`; wait until the daemon removes it from the live graph.
    world.hold(&["s-target"]);
    extension.say(json!({"type": "changed"}));
    let _ = server.wait_for(|g| {
        !g["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["id"] == "s-live")
    });

    // Without calling `/api/history` again, `acpResume` without explicit `cwd`
    // must refresh history and resolve `s-live`'s cwd instead of returning 400.
    let (status, body) = server.post(
        "/api/actions",
        json!({"type": "acpResume", "session": "s-live"}),
    );
    assert_eq!(status, 200, "{body}");

    // 2. Mark already-closed `s-old` as superseded by `s-target` (even though
    // `shared.history` previously cached `s-old` with `supersededBy: null`).
    let (status, body) = server.post(
        "/api/actions",
        json!({"type": "markSuperseded", "donor": "s-old", "survivor": "s-target"}),
    );
    assert_eq!(status, 200, "{body}");

    // Sending a prompt to `s-old` must redirect to `s-target` instead of using
    // the stale cached history entry.
    let bearer = format!("Bearer {}", server.token);
    std::thread::scope(|scope| {
        let prompt_call = scope.spawn(|| {
            server.send(
                "POST",
                "/api/actions",
                &[("Authorization", bearer.as_str())],
                &json!({"type": "sessionPrompt", "session": "s-old", "text": "follow up"})
                    .to_string(),
            )
        });
        let delivered = extension.answer(json!({"ok": true}));
        assert_eq!(delivered["session"], "s-target");
        assert_eq!(delivered["action"], "prompt");
        let reply = prompt_call.join().unwrap();
        assert_eq!(reply.status, 200, "{}", reply.body);
    });
}

#[test]
fn http_mutations_reply_promptly_without_waiting_on_slow_subprocesses() {
    let world = World::new();
    world.session("s1", "First", &[user("u1", "work on repo")]);
    world.session("s2", "Second", &[user("u1", "also work on repo")]);
    world.hold(&["s1", "s2"]);
    let server = world.serve();

    // Replace `omp` and `gh` after startup with slow stand-ins, so any HTTP
    // mutation that synchronously awaited a full `Engine::refresh()` would
    // overrun the budget. They sleep for less than the 20 seconds the daemon
    // gives omp, and the budget leaves room for a busy machine.
    const BUDGET: std::time::Duration = std::time::Duration::from_secs(10);
    world.program(
        "omp",
        &format!(
            "#!/bin/sh\nsleep 15\nexec cat '{}'\n",
            world.path("lease.json").display()
        ),
    );
    world.program(
        "gh",
        &format!(
            "#!/bin/sh\nsleep 15\nexec cat '{}'\n",
            world.path("gh.json").display()
        ),
    );

    let t0 = std::time::Instant::now();
    let (status, body) = server.post(
        "/api/actions",
        json!({"type": "upsertProject", "name": "Fast Path"}),
    );
    let elapsed_proj = t0.elapsed();
    assert_eq!(status, 200, "{body}");
    assert!(
        elapsed_proj < BUDGET,
        "upsertProject blocked for {elapsed_proj:?} on slow subprocesses"
    );

    let g1 = server.get("/api/graph");
    assert!(
        g1["projects"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["name"] == "Fast Path"),
        "project missing from immediate graph read: {g1}"
    );

    let t1 = std::time::Instant::now();
    let (status, body) = server.post(
        "/api/actions",
        json!({"type": "muteOverlap", "sessions": ["s1", "s2"]}),
    );
    let elapsed_mute = t1.elapsed();
    assert_eq!(status, 200, "{body}");
    assert!(
        elapsed_mute < BUDGET,
        "muteOverlap blocked for {elapsed_mute:?} on slow subprocesses"
    );

    let t2 = std::time::Instant::now();
    let (status, body) = server.post(
        "/api/actions",
        json!({
            "type": "pinObject",
            "session": "s1",
            "target": "https://github.com/acme/widgets/pull/77"
        }),
    );
    let elapsed_pin = t2.elapsed();
    assert_eq!(status, 200, "{body}");
    assert!(
        elapsed_pin < BUDGET,
        "pinObject blocked for {elapsed_pin:?} on slow subprocesses"
    );
    let g2 = server.get("/api/graph");
    assert!(
        edges(&g2, "s1").contains(&pair("acme/widgets#77", "pinned")),
        "pin missing from immediate graph read: {g2}"
    );
}

#[test]
fn concurrent_prompts_to_external_live_tui_spawn_only_one_fork() {
    let world = World::new();
    world.session("s-ext", "External terminal", &[user("u1", "start")]);
    world.hold(&["s-ext"]);
    // `slow_start` delays omp's start so two concurrent prompts overlap while
    // the first auto-fork is still in flight.
    let agent = world.acp_agent(AcpAgent {
        slow_start: true,
        ..AcpAgent::default()
    });
    let server = world.serve();
    let _ = server.wait_for(|g| session(g, "s-ext")["controlMode"] == "externalLiveTui");

    let bearer = format!("Bearer {}", server.token);
    let (r1, r2) = std::thread::scope(|scope| {
        let a = scope.spawn(|| {
            server.send(
                "POST",
                "/api/actions",
                &[("Authorization", bearer.as_str())],
                &json!({"type": "sessionPrompt", "session": "s-ext", "text": "first prompt"})
                    .to_string(),
            )
        });
        let b = scope.spawn(|| {
            server.send(
                "POST",
                "/api/actions",
                &[("Authorization", bearer.as_str())],
                &json!({"type": "sessionPrompt", "session": "s-ext", "text": "second prompt"})
                    .to_string(),
            )
        });
        (a.join().unwrap(), b.join().unwrap())
    });
    assert_eq!(r1.status, 200, "{}", r1.body);
    assert_eq!(r2.status, 200, "{}", r2.body);
    let b1: Value = serde_json::from_str(&r1.body).unwrap();
    let b2: Value = serde_json::from_str(&r2.body).unwrap();
    assert_eq!(b1["sessionId"], "acp-fork-1");
    assert_eq!(b2["sessionId"], "acp-fork-1");

    // Both prompts must have reached the single spawned fork agent. The two
    // requests race, so either prompt may be logged first.
    let log = logged_once(&agent.log, |log| {
        log.contains("first prompt") && log.contains("second prompt")
    });
    assert_eq!(
        log.matches("--fork=s-ext").count(),
        1,
        "expected a single fork: {log}"
    );
    let pids = fs::read_to_string(&agent.pids).unwrap();
    assert_eq!(
        pids.lines().count(),
        1,
        "expected only one ACP agent process, got: {pids}"
    );
}

#[test]
fn a_control_for_a_terminal_session_without_the_extension_is_refused_not_forked() {
    let world = World::new();
    world.session("s-ext", "External terminal", &[user("u1", "start")]);
    world.hold(&["s-ext"]);
    let agent = world.acp_agent(AcpAgent::default());
    let server = world.serve();
    let _ = server.wait_for(|g| session(g, "s-ext")["controlMode"] == "externalLiveTui");

    // Compacting a fork would leave the terminal's own session as it was,
    // and mark it superseded.
    let (status, why) = server.post(
        "/api/actions",
        json!({"type": "sessionPrompt", "session": "s-ext", "text": "/compact keep notes"}),
    );
    assert_eq!(
        (status, why.as_str()),
        (409, "the session is not connected to switchboard")
    );
    assert!(
        fs::read_to_string(&agent.pids)
            .unwrap_or_default()
            .is_empty(),
        "no omp may start for a control"
    );
}

#[test]
fn spawn_worktree_session_validates_harness_and_rolls_back_on_acp_failure() {
    let world = World::new();
    let repo = world.path("real-repo");
    fs::create_dir_all(&repo).unwrap();
    let real_git = |args: &[&str]| {
        let out = Command::new("git")
            .args(args)
            .current_dir(&repo)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    real_git(&["init", "-b", "main"]);
    fs::write(repo.join("README.md"), "hello\n").unwrap();
    real_git(&["add", "README.md"]);
    real_git(&["commit", "-m", "initial"]);
    // Create a pre-existing branch to verify rollback preserves existing branches.
    real_git(&["branch", "feat/preexisting"]);

    let _agent = world.acp_agent(AcpAgent {
        refuses_sessions: true,
        ..AcpAgent::default()
    });
    let git_path = Command::new("which")
        .arg("git")
        .output()
        .expect("which git");
    let git_bin = String::from_utf8(git_path.stdout)
        .unwrap()
        .trim()
        .to_owned();
    let server = world.serve_with(&["--git-bin", &git_bin]);

    // 1. Unsupported ACP harness (`codex`) fails before creating any worktree or branch.
    let bad_wt = world.path("wt-codex");
    let (status, body) = server.post(
        "/api/actions",
        json!({
            "type": "spawnWorktreeSession",
            "sourceCwd": repo.to_str().unwrap(),
            "branch": "feat/no-acp",
            "worktreePath": bad_wt.to_str().unwrap(),
            "harness": "codex"
        }),
    );
    assert_eq!(status, 400, "{body}");
    assert!(!bad_wt.exists(), "worktree must not be created for codex");
    let branches = real_git(&["branch", "--list", "feat/no-acp"]);
    assert!(
        branches.trim().is_empty(),
        "branch must not exist: {branches}"
    );

    // 2. An agent that cannot make a session rolls back the created worktree AND newly-created branch.
    let rollback_wt = world.path("wt-rollback");
    let (status, body) = server.post(
        "/api/actions",
        json!({
            "type": "spawnWorktreeSession",
            "sourceCwd": repo.to_str().unwrap(),
            "branch": "feat/rollback",
            "worktreePath": rollback_wt.to_str().unwrap(),
            "harness": "omp"
        }),
    );
    assert_eq!(status, 502, "{body}");
    assert!(
        !rollback_wt.exists(),
        "worktree should be removed after ACP failure"
    );
    let branches = real_git(&["branch", "--list", "feat/rollback"]);
    assert!(
        branches.trim().is_empty(),
        "newly created branch should be deleted on rollback: {branches}"
    );

    // 3. An agent that cannot make a session on a pre-existing branch removes the worktree
    // but preserves the pre-existing branch.
    let preexisting_wt = world.path("wt-preexisting");
    let (status, body) = server.post(
        "/api/actions",
        json!({
            "type": "spawnWorktreeSession",
            "sourceCwd": repo.to_str().unwrap(),
            "branch": "feat/preexisting",
            "worktreePath": preexisting_wt.to_str().unwrap(),
            "harness": "omp"
        }),
    );
    assert_eq!(status, 502, "{body}");
    assert!(
        !preexisting_wt.exists(),
        "worktree should be removed after ACP failure"
    );
    let branches = real_git(&["branch", "--list", "feat/preexisting"]);
    assert!(
        branches.contains("feat/preexisting"),
        "pre-existing branch must be preserved on rollback: {branches}"
    );
}

#[test]
fn favicons_are_served_unauthenticated_without_401_or_404() {
    let world = World::new();
    let server = world.serve();

    let svg = server.send("GET", "/favicon.svg", &[], "");
    assert_eq!(svg.status, 200, "{}", svg.body);
    assert!(
        svg.head
            .to_ascii_lowercase()
            .contains("content-type: image/svg+xml"),
        "{}",
        svg.head
    );
    assert!(svg.body.starts_with("<svg "), "{}", svg.body);

    let ico = server.send("GET", "/favicon.ico", &[], "");
    assert_eq!(ico.status, 204, "{}", ico.body);
}

#[test]
fn dump_session_filters_worktrees_and_artifacts_identically_online_and_offline() {
    let world = World::new();
    let repo_a = world.path("repo-a");
    let repo_b = world.path("repo-b");
    fs::create_dir_all(repo_a.join("plans")).unwrap();
    fs::create_dir_all(repo_b.join("plans")).unwrap();
    let plan_a = repo_a.join("plans/plan-a.md");
    let plan_b = repo_b.join("plans/plan-b.md");
    fs::write(&plan_a, "# Plan A\n\nDetails for A.\n").unwrap();
    fs::write(&plan_b, "# Plan B\n\nDetails for B.\n").unwrap();

    let status_file = world.path("wt-clean.bin");
    fs::write(&status_file, "# branch.oid 1111\0# branch.head main\0").unwrap();
    world.program(
        "git",
        &format!(
            "#!/bin/sh\n\
             case \"$*\" in\n\
             *--show-toplevel*) printf '%s\\n' \"$2\" ;;\n\
             *remote\\ get-url*) printf 'git@github.com:Acme/Widgets.git\\n' ;;\n\
             *status*) exec cat '{}' ;;\n\
             *) exit 1 ;;\n\
             esac\n",
            status_file.display()
        ),
    );

    world.session_with_header(
        "s1",
        "Session A",
        json!({"cwd": repo_a}),
        &[
            user("u1", "write plan a"),
            writes("a1", "c1", plan_a.to_str().unwrap()),
        ],
    );
    world.session_with_header(
        "s2",
        "Session B",
        json!({"cwd": repo_b}),
        &[
            user("u1", "write plan b"),
            writes("a1", "c1", plan_b.to_str().unwrap()),
        ],
    );
    world.hold(&["s1", "s2"]);

    let assert_only_s1 = |graph: &Value, label: &str| {
        let sessions = graph["sessions"].as_array().unwrap();
        assert_eq!(sessions.len(), 1, "{label}: {graph}");
        assert_eq!(sessions[0]["id"], "s1", "{label}: {graph}");
        let wts = graph["worktrees"].as_array().unwrap();
        assert_eq!(wts.len(), 1, "{label}: expected 1 worktree: {graph}");
        assert_eq!(wts[0]["sessions"], json!(["s1"]), "{label}: {graph}");
        let arts = graph["artifacts"].as_array().unwrap();
        assert_eq!(arts.len(), 1, "{label}: expected 1 artifact: {graph}");
        assert_eq!(arts[0]["title"], "Plan A", "{label}: {graph}");
    };

    // 1. Offline `dump --session s1`.
    let offline = world.dump_with(&["--session", "s1"]);
    assert_only_s1(&offline, "offline");

    // 2. Online `dump --session s1` routed through `dump_via_daemon`.
    let _server = world.serve();
    let online = world.dump_with(&["--session", "s1"]);
    assert_only_s1(&online, "online");
}

#[test]
fn cli_validates_pipelines_offline_ids_watch_check_and_resolves_relative_paths() {
    let world = World::new();

    // 1. Unknown step in `--pipeline` fails fast on startup.
    let bad_pipe = world.run(&["--pipeline", "bad=tighten,does_not_exist", "dump"]);
    assert!(!bad_pipe.status.success());
    let stderr = String::from_utf8_lossy(&bad_pipe.stderr);
    assert!(stderr.contains("does_not_exist"), "{stderr}");

    // 2. Offline `act pin` rejects malformed session IDs via `links::valid_id`.
    let bad_id = world.run(&["act", "pin", "bad/id", "acme/widgets#1"]);
    assert!(!bad_id.status.success());
    let stderr = String::from_utf8_lossy(&bad_id.stderr);
    assert!(stderr.contains("malformed session id"), "{stderr}");

    // 3. Offline `watch check` errors cleanly instead of returning `ok: true`.
    let offline_check = world.run(&["watch", "check", "w-1"]);
    assert!(!offline_check.status.success());
    let stderr = String::from_utf8_lossy(&offline_check.stderr);
    assert!(stderr.contains("not running"), "{stderr}");

    // 4. Relative path passed to `act open-editor` resolves against caller's cwd.
    let rel_dir = world.path("caller-cwd");
    fs::create_dir_all(&rel_dir).unwrap();
    let target_file = rel_dir.join("notes.md");
    fs::write(&target_file, "hello\n").unwrap();
    let editor_log = world.path("editor.log");
    world.program(
        "editor",
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\n",
            editor_log.display()
        ),
    );
    let _server = world.serve_with(&["--editor-bin", world.path("bin/editor").to_str().unwrap()]);
    let open_out = world
        .command()
        .current_dir(&rel_dir)
        .args(["act", "open-editor", "notes.md", "--line", "3"])
        .output()
        .unwrap();
    assert!(
        open_out.status.success(),
        "{}",
        String::from_utf8_lossy(&open_out.stderr)
    );
    let logged_editor = fs::read_to_string(&editor_log).unwrap();
    let canon_target = fs::canonicalize(&target_file).unwrap();
    assert!(
        logged_editor.contains(canon_target.to_str().unwrap()),
        "expected canonical path {} in {logged_editor:?}",
        canon_target.display()
    );
}

#[test]
fn project_compile_unifies_live_sessions_and_open_authored_prs_excluding_unlinked_review_requests()
{
    let world = World::new();
    world.session(
        "s1",
        "Fix WAL checkpointing",
        &[
            user(
                "u1",
                "Fix WAL checkpoint race on https://github.com/acme/widgets/pull/10",
            ),
            says("a1", "Updated checkpoint lock."),
        ],
    );
    world.session(
        "s2",
        "Add WAL fuzz test",
        &[
            user("u1", "Add fuzzing for the WAL checkpoint fix"),
            says("a1", "Fuzz test added."),
        ],
    );
    world.hold(&["s1", "s2"]);
    world.github(json!({
        "data": {
            "r0": {
                "t10": {
                    "__typename": "PullRequest",
                    "number": 10,
                    "title": "Fix WAL checkpoint race",
                    "bodyText": "Stops readers from seeing half-flushed WAL frames.",
                    "prState": "OPEN",
                    "isDraft": false,
                    "url": "https://github.com/acme/widgets/pull/10",
                    "createdAt": "2026-12-01T00:00:00Z",
                    "updatedAt": "2026-12-02T00:00:00Z",
                    "headRefName": "fix/wal-checkpoint",
                    "baseRefName": "main",
                    "repository": { "nameWithOwner": "acme/widgets" },
                    "author": { "login": "jmq" }
                }
            },
            "authored": {
                "nodes": [
                    {
                        "__typename": "PullRequest",
                        "number": 10,
                        "title": "Fix WAL checkpoint race",
                        "bodyText": "Stops readers from seeing half-flushed WAL frames.",
                        "prState": "OPEN",
                        "isDraft": false,
                        "url": "https://github.com/acme/widgets/pull/10",
                        "createdAt": "2026-12-01T00:00:00Z",
                        "updatedAt": "2026-12-02T00:00:00Z",
                        "headRefName": "fix/wal-checkpoint",
                        "baseRefName": "main",
                        "repository": { "nameWithOwner": "acme/widgets" },
                        "author": { "login": "jmq" }
                    },
                    {
                        "__typename": "PullRequest",
                        "number": 25,
                        "title": "Standalone docs cleanup",
                        "bodyText": "Rewrites installation steps for macOS.",
                        "prState": "OPEN",
                        "isDraft": false,
                        "url": "https://github.com/acme/docs/pull/25",
                        "createdAt": "2026-12-01T00:00:00Z",
                        "updatedAt": "2026-12-02T00:00:00Z",
                        "headRefName": "docs/install",
                        "baseRefName": "main",
                        "repository": { "nameWithOwner": "acme/docs" },
                        "author": { "login": "jmq" }
                    }
                ]
            },
            "reviewRequested": {
                "nodes": [
                    {
                        "__typename": "PullRequest",
                        "number": 99,
                        "title": "Someone else's unrelated PR",
                        "bodyText": "Should stay in Reviews, not Projects.",
                        "prState": "OPEN",
                        "isDraft": false,
                        "url": "https://github.com/acme/other/pull/99",
                        "createdAt": "2026-12-01T00:00:00Z",
                        "updatedAt": "2026-12-02T00:00:00Z",
                        "headRefName": "feat/other",
                        "baseRefName": "main",
                        "repository": { "nameWithOwner": "acme/other" },
                        "author": { "login": "alice" }
                    }
                ]
            }
        }
    }));
    world.model(
        "project-compile",
        r#"{"projects": [
            {"title": "WAL Checkpoint Fix", "summary": "Fixes a WAL race where readers saw partial frames. PR #10 is open and two sessions are finishing tests.", "sessions": ["s1", "s2"], "prs": ["p2"]},
            {"title": "Install Docs Cleanup", "summary": "Cleans up macOS install docs in PR #25. Ready for review.", "sessions": [], "prs": ["p1"]}
        ]}"#,
    );

    let graph = world.dump();
    let prompt = world.prompt("project-compile", "anthropic_claude-sonnet-5-6_low");
    assert!(
        prompt.contains("Rewrites installation steps for macOS."),
        "PR bodyText should feed into project-compile: {prompt}"
    );
    assert!(
        !prompt.contains("Someone else's unrelated PR"),
        "pure review-requested PR must not be compiled into projects: {prompt}"
    );

    let projects = graph["projects"].as_array().unwrap();
    assert_eq!(projects.len(), 2);
    let wal = projects
        .iter()
        .find(|p| p["name"] == "WAL Checkpoint Fix")
        .unwrap();
    assert_eq!(wal["sessions"].as_array().unwrap().len(), 2);
    assert_eq!(wal["prs"].as_array().unwrap().len(), 1);
    let docs = projects
        .iter()
        .find(|p| p["name"] == "Install Docs Cleanup")
        .unwrap();
    assert_eq!(docs["sessions"], json!([]));
    assert_eq!(docs["prs"].as_array().unwrap().len(), 1);
    // Graph edges connect sessions and PRs to their project node.
    let proj_uri = format!("project:{}", wal["id"].as_str().unwrap());
    assert!(
        graph["edges"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["to"] == proj_uri && e["from"] == "session:s1"),
        "expected session -> project edge"
    );
}

#[test]
fn project_dashboard_generates_lazily_caches_in_store_and_refreshes_on_demand() {
    let world = World::new();
    world.session(
        "s1",
        "Build project dashboard",
        &[
            user("u1", "Wire project summaries and interactive SVG diagrams"),
            says("a1", "Implementing dashboard API."),
        ],
    );
    world.hold(&["s1"]);
    world.model(
        "project-compile",
        r#"{"projects": [{"title": "Project Dashboards", "summary": "Adds tiled project summaries and clickable dashboards. Session s1 is wiring it up.", "sessions": ["s1"], "prs": []}]}"#,
    );
    world.model(
        "project-dashboard",
        r#"{"overview": "Turns open PRs and sessions into simple project tiles.\n\nClick a tile to see links and diagrams.", "nextAction": "Wire the project health strip into the UI.", "statusPoints": ["Session s1 wiring the dashboard endpoint"], "risksOrMissed": ["Remember to add mobile responsive tests"]}"#,
    );
    world.model(
        "project-diagram-plan",
        r#"{"complexity": "low", "rationale": "One pipeline flow clarifies the two-stage dashboard build.", "diagrams": [{"kind": "flow", "title": "Pipeline", "question": "How sessions become a dashboard?", "direction": "LR", "focus": "session s1 to dashboard view", "entities": ["s1"]}]}"#,
    );
    world.model(
        "project-diagram-flow",
        r#"{"title": "Pipeline", "caption": "Two-stage project flow", "spec": {"kind": "flow", "direction": "LR", "nodes": [{"id": "sessions", "label": "Sessions", "kind": "session", "status": "active", "entity": "s1"}, {"id": "dash", "label": "Dashboard", "kind": "module", "status": "changed"}], "edges": [{"from": "sessions", "to": "dash", "label": "compiles", "tone": "accent"}]}}"#,
    );

    let server = world.serve();
    let graph = server.wait_for(|g| {
        g["projects"]
            .as_array()
            .is_some_and(|ps| ps.iter().any(|p| p["name"] == "Project Dashboards"))
    });
    let proj_id = graph["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "Project Dashboards")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Stage 2 is lazy: opening the server alone has not called
    // project-dashboard or project-diagram-plan yet.
    assert_eq!(world.asked("project-dashboard"), 0);
    assert_eq!(world.asked("project-diagram-plan"), 0);

    // First GET generates & caches the dashboard + planned diagram.
    let (st1, raw1) = server.request("GET", &format!("/api/projects/{proj_id}/dashboard"), &[]);
    assert_eq!(st1, 200, "{raw1}");
    let body1: Value = serde_json::from_str(&raw1).unwrap();
    assert_eq!(body1["state"], "ready");
    assert_eq!(body1["cached"], false);
    assert_eq!(body1["model"], "anthropic/claude-sonnet-5-6:low");
    assert_eq!(
        body1["dashboard"]["nextAction"],
        "Wire the project health strip into the UI."
    );
    assert_eq!(
        body1["dashboard"]["risksOrMissed"],
        json!(["Remember to add mobile responsive tests"])
    );
    assert_eq!(body1["dashboard"]["diagramPlan"]["complexity"], "low");
    assert_eq!(body1["dashboard"]["diagrams"][0]["title"], "Pipeline");
    assert_eq!(body1["dashboard"]["diagrams"][0]["spec"]["kind"], "flow");
    assert_eq!(
        body1["dashboard"]["diagrams"][0]["spec"]["nodes"][0]["entityUri"],
        "session:s1"
    );
    assert_eq!(world.asked("project-dashboard"), 1);
    assert_eq!(world.asked("project-diagram-plan"), 1);
    assert_eq!(world.asked("project-diagram-flow"), 1);

    // Second GET returns the cached dashboard without calling any model again.
    let (st2, raw2) = server.request("GET", &format!("/api/projects/{proj_id}/dashboard"), &[]);
    assert_eq!(st2, 200, "{raw2}");
    let body2: Value = serde_json::from_str(&raw2).unwrap();
    assert_eq!(body2["state"], "ready");
    assert_eq!(body2["cached"], true);
    assert_eq!(body2["dashboard"]["diagrams"][0]["title"], "Pipeline");
    assert_eq!(world.asked("project-dashboard"), 1);
    assert_eq!(world.asked("project-diagram-plan"), 1);
    assert_eq!(world.asked("project-diagram-flow"), 1);

    // POST /dashboard/refresh forces a fresh generation and replaces the cache.
    world.model(
        "project-dashboard",
        r#"{"overview": "Refreshed overview.", "statusPoints": ["All checks green"]}"#,
    );
    world.model(
        "project-diagram-plan",
        r#"{"complexity": "low", "rationale": "No diagram is needed.", "diagrams": []}"#,
    );
    let (st3, body3) = post(
        &server,
        &format!("/api/projects/{proj_id}/dashboard/refresh"),
        &json!({}),
    );
    assert_eq!(st3, 200, "{body3}");
    assert_eq!(body3["state"], "ready");
    assert_eq!(body3["cached"], false);
    assert_eq!(body3["dashboard"]["overview"], "Refreshed overview.");
    // A planner that names no diagram still gets an overview drawn.
    assert_eq!(
        body3["dashboard"]["diagrams"].as_array().unwrap().len(),
        1,
        "{body3}"
    );
    assert_eq!(world.asked("project-diagram-flow"), 2);
    assert_eq!(world.asked("project-dashboard"), 2);
    assert_eq!(world.asked("project-diagram-plan"), 2);

    // Subsequent GET sees the refreshed cached dashboard.
    let (_, raw4) = server.request("GET", &format!("/api/projects/{proj_id}/dashboard"), &[]);
    let body4: Value = serde_json::from_str(&raw4).unwrap();
    assert_eq!(body4["cached"], true);
    assert_eq!(body4["dashboard"]["overview"], "Refreshed overview.");
    assert_eq!(world.asked("project-dashboard"), 2);

    // POST /api/projects/refresh triggers a fresh project-compile run.
    let before_compile = world.asked("project-compile");
    let (st5, _) = server.post("/api/projects/refresh", json!({}));
    assert_eq!(st5, 200);
    let _ = server.wait_for(|_| world.asked("project-compile") > before_compile);
    assert_eq!(world.asked("project-compile"), before_compile + 1);
}

#[test]
fn a_diagram_that_cannot_be_drawn_is_reported_and_drawn_again_on_the_next_visit() {
    let world = World::new();
    world.session(
        "s1",
        "Replace Bevy",
        &[
            user("u1", "Replace Bevy with WebGPU"),
            says("a1", "Building the web frontend."),
        ],
    );
    world.hold(&["s1"]);
    world.model(
        "project-compile",
        r#"{"projects": [{"title": "Bevy to WebGPU", "summary": "Replaces Bevy.", "sessions": ["s1"], "prs": []}]}"#,
    );
    world.model(
        "project-dashboard",
        r#"{"overview": "Replaces Bevy with WebGPU."}"#,
    );
    world.model(
        "project-diagram-plan",
        r#"{"rationale": "One view fits.", "diagrams": [{"kind": "architecture", "title": "Frontends"}]}"#,
    );
    let broken = r#"{"spec": {"kind": "architecture", "nodes": [{"id": "web", "label": "Web", "kind": "widget"}, {"id": "bevy", "label": "Bevy"}], "edges": [{"from": "web", "to": "bevy"}]}}"#;
    world.model("project-diagram-architecture", broken);
    world.model("project-diagram-repair", broken);

    let server = world.serve();
    let graph = server.wait_for(|g| {
        g["projects"]
            .as_array()
            .is_some_and(|ps| ps.iter().any(|p| p["name"] == "Bevy to WebGPU"))
    });
    let project = graph["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "Bevy to WebGPU")
        .unwrap();
    let path = format!(
        "/api/projects/{}/dashboard",
        project["id"].as_str().unwrap()
    );
    let visit = || {
        let (status, raw) = server.request("GET", &path, &[]);
        assert_eq!(status, 200, "{raw}");
        serde_json::from_str::<Value>(&raw).unwrap()
    };

    let failed = visit();
    assert_eq!(
        failed["dashboard"]["overview"],
        "Replaces Bevy with WebGPU."
    );
    let failure = &failed["dashboard"]["diagramPlan"]["failures"][0];
    assert_eq!(failure["title"], "Frontends");
    let reason = failure["reason"].as_str().unwrap();
    assert!(
        reason.contains("nodes[0]") && reason.contains("widget"),
        "{reason}"
    );

    // Group and edge tones the live model mixed up.
    world.model(
        "project-diagram-architecture",
        r#"{"spec": {"kind": "architecture", "groups": [{"id": "g", "label": "Native", "tone": "accent", "members": ["web"]}], "nodes": [{"id": "web", "label": "Web"}, {"id": "bevy", "label": "Bevy"}], "edges": [{"from": "web", "to": "bevy", "tone": "changed"}]}}"#,
    );
    let drawn = visit();
    assert_eq!(drawn["cached"], false);
    assert_eq!(drawn["dashboard"]["diagrams"][0]["title"], "Frontends");
    assert_eq!(drawn["dashboard"]["diagramPlan"].get("failures"), None);
    assert_eq!(world.asked("project-diagram-repair"), 1);

    assert_eq!(visit()["cached"], true);
    assert_eq!(world.asked("project-diagram-architecture"), 2);
}

#[test]
fn project_dashboard_diagram_workflow_builds_three_archetypes_and_repairs_invalid_spec() {
    let world = World::new();
    let repo_a = world.path("repo-a");
    let repo_b = world.path("repo-b");
    fs::create_dir_all(&repo_a).unwrap();
    fs::create_dir_all(&repo_b).unwrap();
    world.session_with_header(
        "s1",
        "Lease probe daemon fix",
        json!({ "cwd": repo_a }),
        &[
            user(
                "u1",
                "Fix moved worktree lease race for https://github.com/acme/widgets/pull/12",
            ),
            says("a1", "Updated discover.rs and engine.rs."),
        ],
    );
    world.session_with_header(
        "s2",
        "Stacked protocol tests",
        json!({ "cwd": repo_b }),
        &[
            user(
                "u1",
                "Stack protocol retry tests on https://github.com/acme/protocol/pull/13",
            ),
            says("a1", "Added state machine coverage."),
        ],
    );
    world.hold(&["s1", "s2"]);
    let big_desc = "Detailed architectural context explaining daemon discovery, lease lock handoff, and cross-repo protocol retries. ".repeat(14);
    world.github(json!({
        "data": {
            "authored": {
                "nodes": [
                    {
                        "__typename": "PullRequest",
                        "number": 12,
                        "title": "Fix moved worktree lease race",
                        "bodyText": big_desc,
                        "prState": "OPEN",
                        "isDraft": false,
                        "url": "https://github.com/acme/widgets/pull/12",
                        "headRefName": "feat/lease-base",
                        "baseRefName": "main",
                        "repository": { "nameWithOwner": "acme/widgets" },
                        "author": { "login": "jmq" }
                    },
                    {
                        "__typename": "PullRequest",
                        "number": 13,
                        "title": "Add stacked protocol retry tests",
                        "bodyText": "Stacked on feat/lease-base to verify recovery transitions.",
                        "prState": "OPEN",
                        "isDraft": false,
                        "url": "https://github.com/acme/protocol/pull/13",
                        "headRefName": "feat/lease-stack",
                        "baseRefName": "feat/lease-base",
                        "repository": { "nameWithOwner": "acme/protocol" },
                        "author": { "login": "jmq" }
                    }
                ]
            },
            "reviewRequested": { "nodes": [] }
        }
    }));
    world.model(
        "project-compile",
        r#"{"projects": [{"title": "Lease Recovery Stack", "summary": "Fixes worktree lease races across daemon and protocol repos with two stacked PRs.", "sessions": ["s1", "s2"], "prs": ["p1", "p2"]}]}"#,
    );
    world.model(
        "project-dashboard",
        r#"{"overview": "Coordinates lease recovery across widgets and protocol repositories.", "nextAction": "Merge #12 before #13.", "statusPoints": ["Two stacked PRs active"]}"#,
    );
    world.model(
        "project-diagram-plan",
        r#"{
            "complexity": "high",
            "rationale": "Cross-repo stacked PRs with a race condition warrant architecture, sequence, and state views.",
            "diagrams": [
                {"kind": "architecture", "title": "System Boundaries", "question": "Which repos and modules interact?", "direction": "LR", "focus": "widgets daemon and protocol tests", "entities": ["p1", "p2"]},
                {"kind": "sequence", "title": "Worktree Rename Race", "question": "Where does the lease race occur?", "focus": "worktree rename vs lease probe", "entities": ["s1"]},
                {"kind": "state", "title": "Lease Lifecycle", "question": "How does a lease recover?", "focus": "held -> lost -> recovered", "entities": ["s2"]}
            ]
        }"#,
    );
    world.model(
        "project-diagram-architecture",
        r#"{"title": "System Boundaries", "caption": "Two repos linked via stacked PRs", "spec": {"kind": "architecture", "direction": "LR", "groups": [{"id": "g1", "label": "acme/widgets", "members": ["probe", "pr12"]}, {"id": "g2", "label": "acme/protocol", "members": ["pr13"]}], "nodes": [{"id": "probe", "label": "Lease Probe", "subtitle": "src/discover.rs", "kind": "module", "status": "changed", "entity": "s1"}, {"id": "pr12", "label": "PR #12 Base", "kind": "pr", "status": "warn", "entity": "p1"}, {"id": "pr13", "label": "PR #13 Stack", "kind": "pr", "status": "active", "entity": "p2"}], "edges": [{"from": "probe", "to": "pr12", "label": "ships in"}, {"from": "pr12", "to": "pr13", "label": "base for", "tone": "accent"}]}}"#,
    );
    // Deliberately emit a dangling participant ID so Stage 2 invokes bounded
    // repair.
    world.model(
        "project-diagram-sequence",
        r#"{"title": "Worktree Rename Race", "spec": {"kind": "sequence", "participants": [{"id": "wt", "label": "Worktree"}], "steps": [{"from": "wt", "to": "ghost", "label": "broken"}]}}"#,
    );
    world.model(
        "project-diagram-repair",
        r#"{"title": "Worktree Rename Race", "caption": "Rename races lease check", "spec": {"kind": "sequence", "participants": [{"id": "wt", "label": "Worktree", "kind": "file", "entity": "s1"}, {"id": "probe", "label": "Lease Probe", "kind": "module", "status": "changed"}], "steps": [{"from": "wt", "to": "wt", "label": "rename dir", "kind": "self"}, {"from": "probe", "to": "wt", "label": "probe lease", "kind": "sync", "tone": "bad"}, {"from": "wt", "to": "probe", "label": "re-read succeeds", "kind": "reply", "tone": "ok"}], "phases": [{"label": "Race window", "fromStep": 1, "toStep": 2, "kind": "critical"}]}}"#,
    );
    world.model(
        "project-diagram-state",
        r#"{"title": "Lease Lifecycle", "caption": "Recovery transitions", "spec": {"kind": "state", "states": [{"id": "held", "label": "Held", "kind": "initial", "status": "ok"}, {"id": "lost", "label": "Lost", "kind": "error", "status": "bad"}, {"id": "recovered", "label": "Recovered", "kind": "terminal", "status": "ok", "entity": "s2"}], "transitions": [{"from": "held", "to": "lost", "label": "rename race", "style": "error"}, {"from": "lost", "to": "recovered", "label": "re-probe", "style": "recovery"}]}}"#,
    );

    let server = world.serve();
    let graph = server.wait_for(|g| {
        g["projects"]
            .as_array()
            .is_some_and(|ps| ps.iter().any(|p| p["name"] == "Lease Recovery Stack"))
    });
    let proj_id = graph["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "Lease Recovery Stack")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let (st, raw) = server.request("GET", &format!("/api/projects/{proj_id}/dashboard"), &[]);
    assert_eq!(st, 200, "{raw}");
    let body: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(body["state"], "ready");
    assert_eq!(body["dashboard"]["diagramPlan"]["complexity"], "high");
    let diagrams = body["dashboard"]["diagrams"].as_array().unwrap();
    assert_eq!(diagrams.len(), 3);
    // Planner order is preserved even though synthesis ran in parallel.
    assert_eq!(diagrams[0]["spec"]["kind"], "architecture");
    assert_eq!(diagrams[1]["spec"]["kind"], "sequence");
    assert_eq!(diagrams[2]["spec"]["kind"], "state");
    // Entity aliases resolved to real Switchboard URIs.
    assert_eq!(diagrams[0]["spec"]["nodes"][0]["entityUri"], "session:s1");
    assert!(
        diagrams[0]["spec"]["nodes"][1]["entityUri"]
            .as_str()
            .unwrap()
            .starts_with("object:")
    );
    assert_eq!(
        diagrams[1]["spec"]["participants"][0]["entityUri"],
        "session:s1"
    );
    assert_eq!(diagrams[2]["spec"]["states"][2]["entityUri"], "session:s2");
    // Repair ran exactly once for the invalid sequence reply.
    assert_eq!(world.asked("project-diagram-repair"), 1);

    // Cached read serves all 3 diagrams without re-invoking any model call.
    let (st_cached, raw_cached) =
        server.request("GET", &format!("/api/projects/{proj_id}/dashboard"), &[]);
    assert_eq!(st_cached, 200, "{raw_cached}");
    let cached_body: Value = serde_json::from_str(&raw_cached).unwrap();
    assert_eq!(cached_body["cached"], true);
    assert_eq!(
        cached_body["dashboard"]["diagrams"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert_eq!(world.asked("project-diagram-plan"), 1);
    assert_eq!(world.asked("project-diagram-repair"), 1);
}

#[test]
fn projects_expose_operational_phases_next_steps_and_merged_pr_rollups() {
    let world = World::new();
    let repo_done = world.path("repo-done");
    let repo_dirty = world.path("repo-dirty");
    fs::create_dir_all(&repo_done).unwrap();
    fs::create_dir_all(&repo_dirty).unwrap();

    let clean_status = [
        "# branch.oid 1111111111111111111111111111111111111111",
        "# branch.head feat/docs",
        "# branch.ab +0 -0",
        "",
    ]
    .join("\0");
    let dirty_status = [
        "# branch.oid 2222222222222222222222222222222222222222",
        "# branch.head feat/cache",
        "# branch.ab +0 -0",
        "1 .M N... 100644 100644 100644 aaaaaaa bbbbbbb README.md",
        "",
    ]
    .join("\0");
    fs::write(world.path("status-clean"), clean_status).unwrap();
    fs::write(world.path("status-dirty"), dirty_status).unwrap();
    let git_script = format!(
        "#!/bin/sh\n\
         dir=\"\"\n\
         if [ \"$1\" = \"-C\" ]; then dir=\"$2\"; fi\n\
         case \"$*\" in\n\
           *--show-toplevel*) printf '%s\\n' \"$dir\" ;;\n\
           *--porcelain=v2*)\n\
             case \"$dir\" in\n\
               *repo-dirty*) exec cat '{}' ;;\n\
               *) exec cat '{}' ;;\n\
             esac ;;\n\
           *worktree\\ list*) exit 0 ;;\n\
           *rev-parse*) printf 'main\\n' ;;\n\
           *) printf 'https://github.com/acme/turso.git\\n' ;;\n\
         esac\n",
        world.path("status-dirty").display(),
        world.path("status-clean").display(),
    );
    world.program("git", &git_script);
    world.program(
        "gh",
        &format!(
            "#!/bin/sh\nexec cat '{}'\n",
            world.path("gh.json").display()
        ),
    );

    // Lexicographical ID order maps s1_done -> s1, s2_dirty -> s2, s3_wait ->
    // s3.
    world.session_with_header(
        "s1_done",
        "Docs update",
        json!({ "cwd": repo_done }),
        &[
            user("u1", "Check PR https://github.com/acme/turso/pull/7"),
            calls(
                "t0",
                "c0",
                "bash",
                json!({"command": "gh pr view https://github.com/acme/turso/pull/7"}),
            ),
            result("r0", "c0", "bash", "state: MERGED"),
            says("a1", "Docs PR #7 is merged."),
        ],
    );
    world.session_with_header(
        "s2_dirty",
        "Cache prototype",
        json!({ "cwd": repo_dirty }),
        &[
            user("u1", "Draft cache eviction"),
            says("a1", "Left draft changes in README."),
        ],
    );
    world.session_with_header(
        "s3_wait",
        "Need decision",
        json!({ "cwd": repo_done }),
        &[
            user("u1", "Migrate storage"),
            calls("t1", "c1", "ask", json!({"question": "Proceed?"})),
        ],
    );
    world.hold(&["s1_done", "s2_dirty", "s3_wait"]);
    world.github(json!({
        "data": {
            "r0": {
                "t7": {
                    "__typename": "PullRequest",
                    "number": 7,
                    "title": "CLI docs",
                    "bodyText": "Updates CLI reference",
                    "prState": "MERGED",
                    "isDraft": false,
                    "url": "https://github.com/acme/turso/pull/7",
                    "createdAt": "2026-12-01T00:00:00Z",
                    "updatedAt": "2026-12-02T00:00:00Z",
                    "headRefName": "feat/docs",
                    "baseRefName": "main",
                    "repository": { "nameWithOwner": "acme/turso" },
                    "author": { "login": "jmq" }
                }
            },
            "authored": {
                "nodes": [
                    {
                        "__typename": "PullRequest",
                        "number": 9,
                        "title": "Green PR",
                        "bodyText": "Ready to merge",
                        "prState": "OPEN",
                        "isDraft": false,
                        "url": "https://github.com/acme/turso/pull/9",
                        "createdAt": "2026-12-01T00:00:00Z",
                        "updatedAt": "2026-12-02T00:00:00Z",
                        "headRefName": "feat/green",
                        "baseRefName": "main",
                        "reviewDecision": "APPROVED",
                        "mergeStateStatus": "CLEAN",
                        "commits": {
                            "nodes": [{
                                "commit": {
                                    "statusCheckRollup": { "state": "SUCCESS" }
                                }
                            }]
                        },
                        "repository": { "nameWithOwner": "acme/turso" },
                        "author": { "login": "jmq" }
                    }
                ]
            },
            "reviewRequested": { "nodes": [] }
        }
    }));

    // The model deliberately marks the dirty session `likelyDone` to verify the
    // trusted classifier overrides it to `stalled`.
    world.model(
        "project-compile",
        r#"{"projects": [
            {"title": "Merged Docs", "summary": "Docs PR #7 landed.", "status": "likelyDone", "nextStep": "Close idle session", "sessions": ["s1"], "prs": []},
            {"title": "Dirty Cache", "summary": "Cache WIP.", "status": "likelyDone", "nextStep": "Close session", "sessions": ["s2"], "prs": []},
            {"title": "Storage Migration", "summary": "Waiting on user answer.", "status": "needsYou", "nextStep": "Answer storage question", "sessions": ["s3"], "prs": []},
            {"title": "Green Ship", "summary": "Approved PR ready to land.", "status": "readyToShip", "nextStep": "Merge #9", "sessions": [], "prs": ["p1"]}
        ]}"#,
    );

    let server = world.serve();
    let graph = server.wait_for(|g| {
        g["projects"]
            .as_array()
            .is_some_and(|ps| ps.iter().any(|p| p["name"] == "Merged Docs"))
    });
    let projects = graph["projects"].as_array().unwrap();
    let phases: Vec<(&str, &str)> = projects
        .iter()
        .map(|p| (p["name"].as_str().unwrap(), p["phase"].as_str().unwrap()))
        .collect();
    // Operational urgency order: needsYou -> readyToShip -> stalled ->
    // likelyDone.
    assert_eq!(
        phases,
        vec![
            ("Storage Migration", "needsYou"),
            ("Green Ship", "readyToShip"),
            ("Dirty Cache", "stalled"),
            ("Merged Docs", "likelyDone"),
        ]
    );

    let dirty = projects
        .iter()
        .find(|p| p["name"] == "Dirty Cache")
        .unwrap();
    assert_eq!(dirty["dirtyFiles"], 1);
    assert_ne!(
        dirty["nextStep"].as_str(),
        Some("Close session"),
        "LLM close-out hint must be overridden when tree is dirty"
    );

    let merged = projects
        .iter()
        .find(|p| p["name"] == "Merged Docs")
        .unwrap();
    assert_eq!(merged["mergedPrs"].as_array().unwrap().len(), 1);
    assert_eq!(merged["nextStep"], "Close idle session");

    // Catch-Up surfaces quick wins, safe close-out for the clean merged
    // session, and unshipped dirty changes under missed; dismissing via
    // triageMark persists.
    let catch_up = &graph["catchUp"];
    assert!(
        catch_up["quickWins"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["kind"] == "sessionWaiting")
    );
    assert!(
        catch_up["quickWins"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["kind"] == "readyToMergePr")
    );
    let close_item = catch_up["readyToClose"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["kind"] == "mergedPrSession")
        .expect("merged PR session should appear in readyToClose");
    assert_eq!(close_item["safeToClose"], true);
    let missed_dirty = catch_up["missed"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["kind"] == "unshippedChanges")
        .expect("dirty idle session without PR should appear in missed");

    let (st, _) = server.post(
        "/api/actions",
        json!({
            "type": "triageMark",
            "items": [{
                "key": missed_dirty["key"],
                "stateDigest": missed_dirty["stateDigest"]
            }],
            "disposition": "seen"
        }),
    );
    assert_eq!(st, 200);
    let after = server.wait_for(|g| {
        g["catchUp"]["missed"]
            .as_array()
            .is_none_or(|arr| arr.iter().all(|i| i["key"] != missed_dirty["key"]))
    });
    assert!(
        after["catchUp"]["missed"]
            .as_array()
            .is_none_or(|arr| arr.iter().all(|i| i["key"] != missed_dirty["key"]))
    );
}

#[test]
fn mcp_server_curates_summaries_diagrams_statuses_caches_and_executable_suggestions() {
    let world = World::new();
    world.session(
        "s1",
        "Lease recovery session",
        &[
            user("u1", "Fix WAL lock recovery"),
            says("a1", "Updated lock probing."),
        ],
    );
    world.hold(&["s1"]);
    world.model(
        "project-compile",
        r#"{"projects": [{"title": "WAL Recovery", "summary": "Fixes lock probing.", "sessions": ["s1"], "prs": []}]}"#,
    );
    let server = world.serve();
    let graph = server.wait_for(|g| {
        g["projects"]
            .as_array()
            .is_some_and(|ps| ps.iter().any(|p| p["name"] == "WAL Recovery"))
    });
    let proj_id = graph["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "WAL Recovery")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Launch real `switchboard mcp` stdio server against this daemon's state
    // dir.
    let mut mcp = Command::new(env!("CARGO_BIN_EXE_switchboard"))
        .args(["--state-dir"])
        .arg(world.path("state"))
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = mcp.stdin.take().unwrap();
    let mut stdout = BufReader::new(mcp.stdout.take().unwrap());

    let mut rpc = |msg: Value| -> Value {
        writeln!(stdin, "{msg}").unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        serde_json::from_str(&line).expect("valid JSON-RPC reply")
    };

    let init = rpc(json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": { "protocolVersion": "2024-11-05" }
    }));
    assert_eq!(init["result"]["serverInfo"]["name"], "switchboard");

    // Notification produces no reply (drop closure briefly to write raw line,
    // or verify via a dedicated helper).
    drop(rpc);
    writeln!(
        stdin,
        "{}",
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"})
    )
    .unwrap();
    stdin.flush().unwrap();

    let mut rpc = |msg: Value| -> Value {
        writeln!(stdin, "{msg}").unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        serde_json::from_str(&line).expect("valid JSON-RPC reply")
    };

    let overview = rpc(json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": { "name": "graph_overview", "arguments": { "section": "projects" } }
    }));
    assert_eq!(overview["result"]["isError"], false);
    let overview_payload: Value =
        serde_json::from_str(overview["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(overview_payload["projects"][0]["name"], "WAL Recovery");

    // Override session title/summary and project status/nextStep via MCP.
    let ov_sess = rpc(json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": {
            "name": "entity_override_set",
            "arguments": {
                "uri": "session:s1",
                "title": "Curated WAL Lock Fix",
                "shortSummary": "Rewrote lock probe for moved worktrees.",
                "summary": "Full curated summary for s1."
            }
        }
    }));
    assert_eq!(ov_sess["result"]["isError"], false, "{ov_sess}");

    let ov_proj = rpc(json!({
        "jsonrpc": "2.0",
        "id": 4,
        "method": "tools/call",
        "params": {
            "name": "entity_override_set",
            "arguments": {
                "uri": format!("project:{proj_id}"),
                "phase": "readyToShip",
                "phaseReason": "Orchestrator verified green suite",
                "nextStep": "Merge WAL lock PR"
            }
        }
    }));
    assert_eq!(ov_proj["result"]["isError"], false, "{ov_proj}");

    let g_after_ov = server.wait_for(|g| {
        g["sessions"]
            .as_array()
            .is_some_and(|ss| ss.iter().any(|s| s["title"] == "Curated WAL Lock Fix"))
            && g["projects"]
                .as_array()
                .is_some_and(|ps| ps.iter().any(|p| p["phase"] == "readyToShip"))
    });
    let s1_view = g_after_ov["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "s1")
        .unwrap();
    assert_eq!(s1_view["titleOrigin"], "override");
    assert_eq!(s1_view["summary"]["origin"], "override");
    assert_eq!(s1_view["summary"]["text"], "Full curated summary for s1.");
    let p_view = g_after_ov["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == proj_id)
        .unwrap();
    assert_eq!(p_view["phase"], "readyToShip");
    assert_eq!(p_view["nextStep"], "Merge WAL lock PR");

    // Update project dashboard brief + author a validated interactive diagram.
    let dash_upd = rpc(json!({
        "jsonrpc": "2.0",
        "id": 5,
        "method": "tools/call",
        "params": {
            "name": "project_dashboard_update",
            "arguments": {
                "projectId": proj_id,
                "overview": "Curated architectural brief for WAL recovery.",
                "nextAction": "Tag release after final smoke check.",
                "statusPoints": ["All unit tests passing", "Lock race closed"]
            }
        }
    }));
    assert_eq!(dash_upd["result"]["isError"], false, "{dash_upd}");

    // Invalid diagram returns structured validation error.
    let bad_diag = rpc(json!({
        "jsonrpc": "2.0",
        "id": 6,
        "method": "tools/call",
        "params": {
            "name": "diagram_upsert",
            "arguments": {
                "projectId": proj_id,
                "diagram": {
                    "title": "Broken Flow",
                    "spec": {
                        "kind": "flow",
                        "nodes": [{ "id": "a", "label": "Only A" }],
                        "edges": [{ "from": "a", "to": "missing", "label": "oops" }]
                    }
                }
            }
        }
    }));
    assert_eq!(bad_diag["result"]["isError"], true, "{bad_diag}");

    // Valid entity-grounded architecture diagram succeeds and resolves URI.
    let good_diag = rpc(json!({
        "jsonrpc": "2.0",
        "id": 7,
        "method": "tools/call",
        "params": {
            "name": "diagram_upsert",
            "arguments": {
                "projectId": proj_id,
                "diagram": {
                    "title": "WAL Recovery Architecture",
                    "caption": "Orchestrator-curated view",
                    "spec": {
                        "kind": "architecture",
                        "direction": "LR",
                        "nodes": [
                            { "id": "probe", "label": "Lease Probe", "kind": "module", "status": "changed", "entity": "session:s1" },
                            { "id": "store", "label": "Turso Store", "kind": "store", "status": "ok" }
                        ],
                        "edges": [
                            { "from": "probe", "to": "store", "label": "verifies lock", "tone": "accent" }
                        ]
                    }
                }
            }
        }
    }));
    assert_eq!(good_diag["result"]["isError"], false, "{good_diag}");

    let (st_dash, raw_dash) = server.request(
        "GET",
        &format!("/api/projects/{proj_id}/dashboard?cachedOnly=1"),
        &[],
    );
    assert_eq!(st_dash, 200, "{raw_dash}");
    let dash_body: Value = serde_json::from_str(&raw_dash).unwrap();
    assert_eq!(dash_body["state"], "ready");
    assert_eq!(dash_body["overridden"], true);
    assert_eq!(
        dash_body["dashboard"]["overview"],
        "Curated architectural brief for WAL recovery."
    );
    assert_eq!(
        dash_body["dashboard"]["diagrams"][0]["title"],
        "WAL Recovery Architecture"
    );
    assert_eq!(
        dash_body["dashboard"]["diagrams"][0]["spec"]["nodes"][0]["entityUri"],
        "session:s1"
    );

    // Create a durable suggestion with an executable DaemonAction and apply it.
    let sug = rpc(json!({
        "jsonrpc": "2.0",
        "id": 8,
        "method": "tools/call",
        "params": {
            "name": "suggestion_create",
            "arguments": {
                "targetUri": format!("project:{proj_id}"),
                "bucket": "quickWin",
                "kind": "nextStep",
                "title": "Mark WAL project likelyDone",
                "detail": "Clean tree and verified checks.",
                "actionLabel": "Mark likelyDone",
                "action": {
                    "type": "setEntityOverride",
                    "uri": format!("project:{proj_id}"),
                    "phase": "likelyDone"
                }
            }
        }
    }));
    assert_eq!(sug["result"]["isError"], false, "{sug}");
    let sug_payload: Value =
        serde_json::from_str(sug["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let sug_id = sug_payload["suggestion"]["id"].as_str().unwrap().to_owned();

    // MCP resource read exposes the created suggestion.
    let res_sug = rpc(json!({
        "jsonrpc": "2.0",
        "id": 9,
        "method": "resources/read",
        "params": { "uri": "switchboard://suggestions" }
    }));
    assert!(
        res_sug["result"]["contents"][0]["text"]
            .as_str()
            .unwrap()
            .contains(&sug_id)
    );

    let (st_apply, apply_body) = post(
        &server,
        &format!("/api/suggestions/{sug_id}/apply"),
        &json!({}),
    );
    assert_eq!(st_apply, 200, "{apply_body}");
    assert_eq!(apply_body["suggestion"]["status"], "applied");

    // Applying the suggestion executed its embedded DaemonAction!
    let g_after_apply = server.wait_for(|g| {
        g["projects"].as_array().is_some_and(|ps| {
            ps.iter()
                .any(|p| p["id"] == proj_id && p["phase"] == "likelyDone")
        }) && g["suggestions"]
            .as_array()
            .is_none_or(|arr| arr.iter().all(|s| s["id"] != sug_id))
    });
    assert!(g_after_apply["dashboardSeq"].as_u64().unwrap() >= 2);

    // Clear override & delete diagram via MCP.
    let clr = rpc(json!({
        "jsonrpc": "2.0",
        "id": 10,
        "method": "tools/call",
        "params": { "name": "entity_override_clear", "arguments": { "uri": "session:s1" } }
    }));
    assert_eq!(clr["result"]["isError"], false);
    let del_diag = rpc(json!({
        "jsonrpc": "2.0",
        "id": 11,
        "method": "tools/call",
        "params": { "name": "diagram_delete", "arguments": { "projectId": proj_id, "index": 0 } }
    }));
    assert_eq!(del_diag["result"]["isError"], false);

    drop(stdin);
    let status = mcp.wait().unwrap();
    assert!(status.success());
}

#[test]
fn orchestrator_session_isolates_threads_mounts_mcp_and_attaches_point_context() {
    let world = World::new();
    world.session(
        "s1",
        "Auth token refactor",
        &[user("u1", "Harden auth cookies"), says("a1", "Done.")],
    );
    world.hold(&["s1"]);

    let log_path = world.path("orch-rpc.log");
    let pids_path = world.path("orch-rpc.pids");
    let counter_path = world.path("orch-rpc.counter");
    fs::write(&counter_path, "0").unwrap();
    let fake_omp = format!(
        r#"#!/bin/sh
case "$*" in
*lease*) exec cat '{}' ;;
*'--mode rpc'*) ;;
*) exit 3 ;;
esac
echo $$ >>'{}'
printf 'ARGV: %s | CWD: %s\n' "$*" "$(pwd -P)" >>'{}'
sdir=""
prev=""
for arg; do
  if [ "$prev" = "--session-dir" ]; then sdir="$arg"; fi
  prev="$arg"
done
n=$(( $(cat '{}') + 1 ))
echo "$n" >'{}'
sid="orch-thread-$n"
for arg; do last=$arg; done
case "$*" in
*--resume*) sid="${{last#--resume=}}" ;;
esac
sfile="$sdir/2026-12-23T08-00-00-000Z_${{sid}}.jsonl"
reply() {{ printf '{{"id":"%s","type":"response","command":"%s","success":true,"data":%s}}\n' "$1" "$2" "$3"; }}
number() {{ printf '%s\n' "$1" | sed -n 's/.*"id":"\(sb-[0-9]*\)".*/\1/p'; }}
printf '{{"type":"ready","protocolVersion":1}}\n'
while IFS= read -r line; do
  printf 'IN: %s\n' "$line" >>'{}'
  id=$(number "$line")
  case "$line" in
  *'"type":"set_event_filter"'*) reply "$id" set_event_filter '{{}}' ;;
  *'"type":"get_state"'*)
    reply "$id" get_state "{{\"sessionId\":\"$sid\",\"sessionFile\":\"$sfile\",\"isStreaming\":false}}"
    ;;
  *'"type":"get_available_commands"'*)
    reply "$id" get_available_commands '{{"commands":[]}}'
    ;;
  *'"type":"prompt"'*)
    reply "$id" prompt '{{}}'
    printf '{{"type":"agent_start"}}\n'
    mkdir -p "$sdir"
    if [ ! -f "$sfile" ]; then
      printf '{{"type":"session","version":3,"id":"%s","timestamp":"2026-12-23T08:00:00Z","cwd":"%s"}}\n' "$sid" "$(pwd -P)" >>"$sfile"
    fi
    printf '{{"type":"message","id":"u1","parentId":null,"timestamp":"2026-12-23T08:00:01Z","message":{{"role":"user","content":"Update summary"}}}}\n' >>"$sfile"
    printf '{{"type":"message","id":"a1","parentId":"u1","timestamp":"2026-12-23T08:00:02Z","message":{{"role":"assistant","content":[{{"type":"text","text":"Updated summary for session:s1."}}],"stopReason":"stop"}}}}\n' >>"$sfile"
    printf '{{"type":"message_update","messageId":"m-1","message":{{"role":"assistant"}},"assistantMessageEvent":{{"type":"text_delta","contentIndex":0,"delta":"Updated summary for session:s1."}}}}\n'
    printf '{{"type":"message_end","messageId":"m-1","message":{{"role":"assistant","content":[]}}}}\n'
    printf '{{"type":"agent_end","messages":[],"isTerminal":true,"yielded":true}}\n'
    printf '{{"type":"prompt_result","id":"%s","agentInvoked":true,"status":"completed","sessionSettled":true}}\n' "$id"
    ;;
  esac
done
"#,
        world.path("lease.json").display(),
        pids_path.display(),
        log_path.display(),
        counter_path.display(),
        counter_path.display(),
        log_path.display(),
    );
    world.program("omp", &fake_omp);

    let server = world.serve();
    let graph = server.wait_for(|g| {
        g["sessions"]
            .as_array()
            .is_some_and(|ss| ss.iter().any(|s| s["id"] == "s1"))
    });
    assert_eq!(graph["sessions"].as_array().unwrap().len(), 1);

    // Send a prompt with rich point/screen context.
    let (st, resp) = post(
        &server,
        "/api/orchestrator/prompt",
        &json!({
            "text": "Tighten this session summary",
            "context": {
                "view": "workspace",
                "railMode": "sessions",
                "pointUri": "session:s1",
                "targetUri": "session:s1",
                "targetTab": "chat",
                "markedUris": ["session:s1"],
                "selection": "Harden auth cookies"
            }
        }),
    );
    assert_eq!(st, 200, "{resp}");
    let first_sid = resp["sessionId"].as_str().unwrap().to_owned();
    assert_eq!(first_sid, "orch-thread-1");

    // Verify private `.mcp.json` and `SYSTEM.md` were created with mode 0600.
    let mcp_path = world.path("state/orchestrator/.mcp.json");
    assert!(mcp_path.is_file(), "orchestrator .mcp.json should exist");
    let mode = fs::metadata(&mcp_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let mcp_cfg: Value = serde_json::from_str(&fs::read_to_string(&mcp_path).unwrap()).unwrap();
    let mcp_args = mcp_cfg["mcpServers"]["switchboard"]["args"]
        .as_array()
        .unwrap();
    assert_eq!(mcp_args.last().unwrap(), "mcp");

    // Verify the prompt included enriched `<switchboard_context>` and args
    // included `--session-dir` and `--append-system-prompt`.
    let log = fs::read_to_string(&log_path).unwrap();
    assert!(log.contains("--session-dir"), "{log}");
    assert!(log.contains("--append-system-prompt"), "{log}");
    assert!(log.contains("<switchboard_context>"), "{log}");
    assert!(log.contains("Auth token refactor"), "{log}");
    assert!(log.contains("Harden auth cookies"), "{log}");

    // Verify the orchestrator session is NEVER leaked into regular
    // Graph.sessions.
    let g_after = server.wait_for(|g| g["version"].as_u64().unwrap_or(0) >= 1);
    assert!(
        g_after["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["id"] != first_sid),
        "orchestrator session must not appear in coding sessions list"
    );

    // Wait for the fake orchestrator turn to finish flushing its JSONL
    // transcript.
    let deadline = std::time::Instant::now() + PATIENCE;
    let mut conv = Value::Null;

    while std::time::Instant::now() < deadline {
        let (st_conv, raw_conv) = server.request("GET", "/api/orchestrator/conversation", &[]);
        assert_eq!(st_conv, 200, "{raw_conv}");
        let parsed: Value = serde_json::from_str(&raw_conv).unwrap();

        if parsed["turns"].as_array().is_some_and(|t| !t.is_empty()) {
            conv = parsed;
            break;
        }

        std::thread::sleep(std::time::Duration::from_millis(25));
    }

    assert_eq!(conv["turns"].as_array().unwrap().len(), 2, "{conv}");
    assert_eq!(conv["turns"][0]["role"], "user");
    assert_eq!(conv["turns"][0]["text"], "Update summary");
    assert_eq!(conv["turns"][1]["role"], "assistant");
    assert_eq!(
        conv["turns"][1]["steps"][0]["text"],
        "Updated summary for session:s1."
    );

    // Reset and start a second thread, then switch back to the first.
    let (st_reset, _) = post(&server, "/api/orchestrator/reset", &json!({}));
    assert_eq!(st_reset, 200);
    let (st2, resp2) = post(
        &server,
        "/api/orchestrator/prompt",
        &json!({ "text": "Second orchestrator thread" }),
    );
    assert_eq!(st2, 200, "{resp2}");
    let second_sid = resp2["sessionId"].as_str().unwrap().to_owned();
    assert_eq!(second_sid, "orch-thread-2");

    let (st_sw, sw_body) = post(
        &server,
        "/api/orchestrator/switch",
        &json!({ "sessionId": first_sid }),
    );
    assert_eq!(st_sw, 200, "{sw_body}");
    assert_eq!(sw_body["status"]["sessionId"], first_sid);
    assert_eq!(sw_body["status"]["threads"].as_array().unwrap().len(), 2);
}

/// A real git repository at the sessions' working directory, whose `origin`
/// is acme/widgets.
struct Repository<'a> {
    world: &'a World,
    root: PathBuf,
}

impl World {
    fn repository(&self) -> Repository<'_> {
        let found = Command::new("which").arg("git").output().unwrap();
        let git = String::from_utf8(found.stdout).unwrap().trim().to_owned();
        // Fails each command that the file `git-down` names.
        self.program(
            "git",
            &format!(
                "#!/bin/sh\nunset GIT_DIR GIT_WORK_TREE\ndown=$(cat '{}' 2>/dev/null)\n\
                 case \" $* \" in *\" ${{down:-nothing is down}} \"*) exit 128 ;; esac\n\
                 exec '{git}' \"$@\"\n",
                self.path("git-down").display()
            ),
        );
        let repository = Repository {
            world: self,
            root: self.path("proj"),
        };
        repository.git(&["init", "--quiet", "-b", "main"]);
        repository.git(&["remote", "add", "origin", "git@github.com:acme/widgets.git"]);

        repository
    }
}

impl Repository<'_> {
    fn git(&self, args: &[&str]) -> String {
        let out = Command::new(self.world.path("bin/git"))
            .args(["-c", "commit.gpgSign=false"])
            .args(args)
            .current_dir(&self.root)
            .env("HOME", self.world.path("."))
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );

        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    /// Writes each file, commits them, and returns the commit.
    fn commit(&self, files: &[(&str, &str)]) -> String {
        for (path, text) in files {
            self.write(path, text);
        }

        self.git(&["add", "--all"]);
        self.git(&["commit", "--quiet", "-m", "change"]);
        self.git(&["rev-parse", "HEAD"])
    }
}

/// A pull request of acme/widgets as GitHub returns it.
fn widgets_pull(number: u64, state: &str, extra: Value) -> Value {
    let mut pull = json!({
        "__typename": "PullRequest",
        "number": number,
        "title": format!("Change {number}"),
        "bodyText": "",
        "prState": state,
        "isDraft": false,
        "url": format!("https://github.com/acme/widgets/pull/{number}"),
        "createdAt": "2026-12-01T00:00:00Z",
        "updatedAt": "2026-12-02T00:00:00Z",
        "headRefName": format!("change-{number}"),
        "baseRefName": "main",
        "repository": { "nameWithOwner": "acme/widgets" },
        "author": { "login": "jmq" }
    });

    for (name, value) in extra.as_object().unwrap() {
        pull[name] = value.clone();
    }

    pull
}

/// The project whose quest map comes from the plan file named `file`.
fn planned<'a>(graph: &'a Value, file: &str) -> &'a Value {
    let found: Vec<&Value> = graph["projects"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|project| {
            project["questMap"]["path"]
                .as_str()
                .is_some_and(|path| path.ends_with(file))
        })
        .collect();
    assert_eq!(found.len(), 1, "one project for {file}: {graph}");
    found[0]
}

/// The label and the reason behind the tick of the step that starts with
/// `text`.
fn backing<'a>(project: &'a Value, text: &str) -> (&'a str, &'a str) {
    let step = project["questMap"]["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|step| step["text"].as_str().unwrap().starts_with(text))
        .unwrap_or_else(|| panic!("no step {text}: {project}"));

    (
        step["backing"]["label"].as_str().unwrap(),
        step["backing"]["why"].as_str().unwrap(),
    )
}

#[test]
fn a_quest_map_says_what_backs_each_tick() {
    let world = World::new();
    let repository = world.repository();
    let plan = |steps: &str| format!("# Widget parser\n\n## Quest map\n\n{steps}");
    repository.commit(&[(
        "plans/parser.md",
        &plan("- [ ] Agree on the design\n- [/] Build parser\n- [ ] Draw the page\n"),
    )]);
    let worked = repository.commit(&[
        ("src/parser.rs", "fn parse() {}\n"),
        (
            "plans/parser.md",
            &plan("- [ ] Agree on the design\n- [x] Build parser\n- [/] Draw the page\n"),
        ),
    ]);
    let ticked = repository.commit(&[(
        "plans/parser.md",
        &plan("- [x] Agree on the design\n- [x] Build parser\n- [/] Draw the page\n"),
    )]);
    // Rewording a finished step and moving it do not make it finished anew.
    repository.commit(&[(
        "plans/parser.md",
        &plan("- [x] Build the plan parser\n- [x] Agree on the design\n- [/] Draw the page\n"),
    )]);
    let short = &worked[..8];
    repository.write(
        "plans/parser.md",
        &plan(&format!(
            "- [x] Build the plan parser\n- [x] Agree on the design\n- [x] Draw the page\n\
             - [x] Name a commit (`{short}`)\n- [x] Name no commit of ours (`1234567`)\n\
             - [x] Merge (#77)\n- [x] Still open (#78)\n- [x] Given up (#79)\n\
             - [x] Close the issue (#80)\n- [x] Never looked up (#81)\n- [ ] Ship\n"
        )),
    );
    world.session(
        "s1",
        "Parser",
        &[
            user("u1", "build it"),
            writes("a1", "c1", "plans/parser.md"),
        ],
    );
    world.hold(&["s1"]);
    world.github(json!({ "data": { "r0": {
        "t77": widgets_pull(77, "MERGED", json!({})),
        "t78": widgets_pull(78, "OPEN", json!({})),
        "t79": widgets_pull(79, "CLOSED", json!({})),
        "t80": {
            "__typename": "Issue", "number": 80, "title": "Bug", "issueState": "CLOSED",
            "url": "https://github.com/acme/widgets/issues/80",
            "createdAt": "2026-12-01T00:00:00Z", "updatedAt": "2026-12-02T00:00:00Z",
            "author": { "login": "jmq" }
        }
    } } }));

    let graph = world.dump();
    let project = planned(&graph, "plans/parser.md");
    let backed = |text: &str| backing(project, text);

    let (label, why) = backed("Build the plan parser");
    assert_eq!(label, "landed");
    assert!(why.contains(&worked[..8]), "{why}");
    let (label, why) = backed("Agree on the design");
    assert_eq!(label, "marked");
    assert!(why.contains(&ticked[..8]), "{why}");
    assert_eq!(backed("Draw the page").0, "marked");
    assert_eq!(backed("Name a commit").0, "landed");
    assert_eq!(backed("Name no commit of ours").0, "broken");
    assert_eq!(backed("Merge").0, "landed");
    assert_eq!(backed("Still open").0, "marked");
    assert_eq!(backed("Given up").0, "broken");
    // A closed issue proves nothing, so the tick itself is weighed.
    assert_eq!(backed("Close the issue").0, "marked");
    assert_eq!(backed("Never looked up").0, "unknown");

    let last = project["questMap"]["steps"].as_array().unwrap().last();
    assert_eq!(last.unwrap()["state"], "ahead");
    assert_eq!(last.unwrap().get("backing"), None);
}

#[test]
fn a_tick_that_a_merge_brought_in_belongs_to_the_commit_that_made_it() {
    let world = World::new();
    let repository = world.repository();
    // Lines between the steps keep the two branches from conflicting.
    let plan = |parser: &str, page: &str, design: &str| {
        let apart = "  - one\n  - two\n  - three\n";

        format!(
            "# Widgets\n\n## Quest map\n\n- [{parser}] Build parser\n{apart}\
             - [{page}] Draw page\n{apart}- [{design}] Agree on design\n{apart}- [ ] Ship\n"
        )
    };
    repository.commit(&[("plans/widgets.md", &plan("/", "/", " "))]);
    repository.git(&["switch", "--quiet", "-c", "side"]);
    let page = repository.commit(&[
        ("src/page.rs", "fn draw() {}\n"),
        ("plans/widgets.md", &plan("/", "x", " ")),
    ]);
    let design = repository.commit(&[("plans/widgets.md", &plan("/", "x", "x"))]);
    repository.git(&["switch", "--quiet", "main"]);
    let parser = repository.commit(&[
        ("src/parser.rs", "fn parse() {}\n"),
        ("plans/widgets.md", &plan("x", "/", " ")),
    ]);
    repository.git(&["merge", "--quiet", "--no-edit", "side"]);
    world.session("s1", "Widgets", &[user("u1", "hi")]);
    world.hold(&["s1"]);

    let check = |graph: &Value| {
        let project = planned(graph, "widgets.md");

        for (step, label, commit) in [
            ("Build parser", "landed", &parser),
            ("Draw page", "landed", &page),
            ("Agree on design", "marked", &design),
        ] {
            let (found, why) = backing(project, step);
            assert_eq!(found, label, "{step}: {why}");
            assert!(why.contains(&commit[..8]), "{step}: {why}");
        }
    };
    check(&world.dump());

    // The same work merged the other way round reads the same.
    repository.git(&["switch", "--quiet", "side"]);
    repository.git(&["merge", "--quiet", "--no-edit", &parser]);
    check(&world.dump());
}

#[test]
fn a_tick_made_while_the_map_could_not_be_read_is_not_confirmed() {
    let world = World::new();
    let repository = world.repository();
    let plan = |steps: &str| format!("# Widgets\n\n## Quest map\n\n{steps}");
    repository.commit(&[(
        "plans/widgets.md",
        &plan("- [/] Agree on design\n- [ ] Build parser\n"),
    )]);
    let design = repository.commit(&[
        ("src/design.rs", "// design\n"),
        (
            "plans/widgets.md",
            &plan("- [x] Agree on design\n- [/] Build parser\n"),
        ),
    ]);
    repository.commit(&[
        ("src/other.rs", "// other\n"),
        (
            "plans/widgets.md",
            &plan("- [x] Agree on design\n- [~] Build parser\n"),
        ),
    ]);
    world.session("s1", "Widgets", &[user("u1", "hi")]);
    world.hold(&["s1"]);

    // The committed map cannot be read, so it does not say what is new.
    let mended = plan("- [x] Agree on design\n- [x] Build parser\n- [ ] Ship\n");
    repository.write("plans/widgets.md", &mended);
    let graph = world.dump();
    let project = planned(&graph, "widgets.md");
    assert_eq!(backing(project, "Build parser").0, "unknown");

    repository.commit(&[("plans/widgets.md", &mended)]);
    let graph = world.dump();
    let project = planned(&graph, "widgets.md");
    assert_eq!(backing(project, "Build parser").0, "unknown");
    // A step that was done on both sides of the gap is still traced.
    let (label, why) = backing(project, "Agree on design");
    assert_eq!(label, "landed");
    assert!(why.contains(&design[..8]), "{why}");
}

#[test]
fn a_git_failure_is_not_confirmed_and_is_asked_again() {
    let world = World::new();
    let repository = world.repository();
    repository.commit(&[(
        "plans/widgets.md",
        "# Widgets\n\n## Quest map\n\n- [ ] Build parser\n",
    )]);
    let built = repository.commit(&[
        ("src/parser.rs", "fn parse() {}\n"),
        (
            "plans/widgets.md",
            "# Widgets\n\n## Quest map\n\n- [x] Build parser\n- [ ] Ship\n",
        ),
    ]);
    repository.commit(&[(
        "plans/widgets.md",
        &format!(
            "# Widgets\n\n## Quest map\n\n- [x] Build parser\n- [x] Name it (`{}`)\n- [ ] Ship\n",
            &built[..8]
        ),
    )]);
    world.session("s1", "Widgets", &[user("u1", "hi")]);
    world.hold(&["s1"]);
    let labels = |graph: &Value| {
        let project = planned(graph, "widgets.md");
        ["Build parser", "Name it"].map(|step| backing(project, step).0.to_owned())
    };

    for (down, expected) in [
        ("log", ["unknown", "landed"]),
        ("diff-tree", ["unknown", "landed"]),
        ("merge-base", ["landed", "unknown"]),
        ("--verify", ["landed", "unknown"]),
    ] {
        fs::write(world.path("git-down"), down).unwrap();
        assert_eq!(labels(&world.dump()), expected, "{down} is down");
    }

    // Nothing in the repository changes when git comes back.
    fs::write(world.path("git-down"), "log").unwrap();
    let server = world.serve_polling("1", &[]);
    assert_eq!(labels(&server.get("/api/graph")), ["unknown", "landed"]);
    fs::write(world.path("git-down"), "").unwrap();
    server.wait_for(|graph| labels(graph) == ["landed", "landed"]);
}

#[test]
fn a_plan_keeps_its_project_through_renames_and_closed_sessions() {
    let world = World::new();
    let repository = world.repository();
    let plan = |steps: &str| {
        format!(
            "# Widget parser\n\n## Goal\n\nRead every widget\nfrom one file.\n\n\
             ## Quest map\n\n{steps}\n## Notes\n\n- [ ] not a step\n"
        )
    };
    repository.commit(&[(
        "plans/parser.md",
        &plan("- [x] Build parser\n- [/] Draw the page\n  - Waits on: a phone.\n- [ ] Ship\n"),
    )]);
    world.session(
        "s1",
        "Parser",
        &[
            user("u1", "build it"),
            writes("a1", "c1", "plans/parser.md"),
        ],
    );
    world.hold(&["s1"]);
    let compiled = |title: &str| {
        json!({"projects": [{"title": title, "summary": "Builds it.", "sessions": ["s1"], "prs": []}]})
            .to_string()
    };
    world.model("project-compile", &compiled("Parser work"));
    let first = world.dump();
    let before = planned(&first, "parser.md");
    assert_eq!(before["name"], "Widget parser");
    assert_eq!(before["sessions"], json!(["s1"]));
    assert_eq!(before["summary"], "Builds it.");

    world.model("project-compile", &compiled("Something else entirely"));
    let second = world.dump();
    assert_eq!(planned(&second, "parser.md")["id"], before["id"]);

    // No session is open in the repository, and the plan is still found.
    world.hold(&[]);
    let resting = world.dump();
    let project = planned(&resting, "parser.md");
    assert_eq!(project["id"], before["id"]);
    assert_eq!(project["phase"], "stalled");
    assert_eq!(project["nextStep"], "Continue: Draw the page");
    assert_eq!(project["summary"], "Read every widget from one file.");
    let steps = project["questMap"]["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 3, "{steps:?}");
    assert_eq!(steps[1]["waitsOn"], "a phone.");

    // A finished plan is a project only while someone works on it.
    repository.commit(&[(
        "plans/parser.md",
        &plan("- [x] Build parser\n- [x] Draw the page\n- [x] Ship\n"),
    )]);
    assert_eq!(world.dump().get("projects"), None);
    world.hold(&["s1"]);
    let done = world.dump();
    assert_eq!(planned(&done, "parser.md")["sessions"], json!(["s1"]));
}

#[test]
fn a_plan_gathers_the_pull_requests_its_steps_name_and_no_other_plan_does() {
    let world = World::new();
    let repository = world.repository();
    repository.commit(&[
        (
            "plans/first.md",
            "# First\n\n## Quest map\n\n- [/] One (#10)\n- [ ] Two (https://github.com/acme/widgets/pull/11)\n",
        ),
        (
            "plans/second.md",
            "# Second\n\n## Quest map\n\n- [ ] Also one (#10)\n",
        ),
    ]);
    // A second working tree holds a copy of both, and adds no project.
    let copy = world.path("copy");
    let copy_path = copy.to_str().unwrap();
    repository.git(&["worktree", "add", "--quiet", "--detach", copy_path]);
    world.session("s1", "Unrelated", &[user("u1", "hi")]);
    world.session_with_header(
        "s2",
        "Also unrelated",
        json!({ "cwd": copy }),
        &[user("u1", "hi")],
    );
    world.hold(&["s1", "s2"]);
    world.github(json!({ "data": { "authored": { "nodes": [
        widgets_pull(10, "OPEN", json!({})),
        widgets_pull(11, "OPEN", json!({})),
        widgets_pull(12, "OPEN", json!({})),
    ] } } }));

    let graph = world.dump();
    let first = planned(&graph, "first.md");
    assert_eq!(first["prs"].as_array().unwrap().len(), 2, "{first}");
    let second = planned(&graph, "second.md");
    assert_eq!(second["prs"], json!([]));
    assert_eq!(second["phase"], "stalled");
    let mut held: Vec<&str> = graph["projects"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|project| project["prs"].as_array().unwrap())
        .map(|id| id.as_str().unwrap())
        .collect();
    held.sort_unstable();
    let total = held.len();
    held.dedup();
    assert_eq!((held.len(), total), (3, 3), "each is in one project");
}

#[test]
fn a_quest_map_that_cannot_be_read_names_the_line() {
    let world = World::new();
    let repository = world.repository();
    repository.commit(&[(
        "plans/parser.md",
        "# Widget parser\n\n```markdown\n## Quest map\n\n- [?] an example\n```\n\n\
         ## Quest map\n\n- [x] Build parser\n- [~] Draw the page\n",
    )]);
    world.session("s1", "Parser", &[user("u1", "hi")]);
    world.hold(&["s1"]);

    let graph = world.dump();
    let map = &planned(&graph, "parser.md")["questMap"];
    assert_eq!(map["source"], "unreadable");
    assert_eq!(map["line"], 12);
    assert!(map["why"].as_str().unwrap().contains("[~]"), "{map}");
}

#[test]
fn a_private_plan_is_backed_by_pull_requests_alone() {
    let world = World::new();
    world.repository();
    fs::create_dir_all(world.path("private")).unwrap();
    fs::write(
        world.path("private/upstream.md"),
        "# Upstream fix\n\n## Quest map\n\n- [x] Land it (acme/widgets#77)\n\
         - [x] Agree on it\n- [x] Prove it (`abc1234`)\n- [ ] Announce\n",
    )
    .unwrap();
    world.github(json!({ "data": { "r0": {
        "t77": widgets_pull(77, "MERGED", json!({}))
    } } }));

    let private = world.path("private");
    let graph = world.dump_with(&["--plans-dir", private.to_str().unwrap()]);
    let project = planned(&graph, "upstream.md");
    assert_eq!(backing(project, "Land it").0, "landed");
    assert_eq!(backing(project, "Agree on it").0, "marked");
    assert_eq!(backing(project, "Prove it").0, "unknown");
}

#[test]
fn a_project_without_a_plan_maps_what_github_reports_of_its_pull_requests() {
    let world = World::new();
    let checks = |state: &str| json!({ "nodes": [{ "commit": { "statusCheckRollup": { "state": state } } }] });
    world.github(json!({ "data": { "authored": { "nodes": [
        widgets_pull(10, "OPEN", json!({
            "commits": checks("FAILURE"), "reviewDecision": "APPROVED"
        })),
        widgets_pull(11, "OPEN", json!({})),
    ] } } }));

    let graph = world.dump();
    let states = |number: u64| -> Vec<(String, String)> {
        let object = graph["objects"]
            .as_array()
            .unwrap()
            .iter()
            .find(|object| {
                object["label"]
                    .as_str()
                    .unwrap()
                    .starts_with(&format!("#{number}"))
            })
            .unwrap();
        let project = graph["projects"]
            .as_array()
            .unwrap()
            .iter()
            .find(|project| project["prs"].as_array().unwrap().contains(&object["id"]))
            .unwrap();
        assert_eq!(project["questMap"]["source"], "pullRequests");

        project["questMap"]["steps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|step| {
                let word = |name: &str| step[name].as_str().unwrap().to_owned();
                (word("text"), word("state"))
            })
            .collect()
    };
    let expect = |pairs: [(&str, &str); 4]| pairs.map(|(a, b)| (a.to_owned(), b.to_owned()));
    assert_eq!(
        states(10),
        expect([
            ("Written", "done"),
            ("Checks green", "now"),
            ("Reviewed", "done"),
            ("Merged", "ahead"),
        ])
    );
    // No checks and no review reported is not the same as none passed.
    assert_eq!(
        states(11),
        expect([
            ("Written", "done"),
            ("Checks green", "unknown"),
            ("Reviewed", "unknown"),
            ("Merged", "now"),
        ])
    );
}

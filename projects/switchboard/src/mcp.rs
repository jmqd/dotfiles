//! Built-in stdio Model Context Protocol (MCP) server (`switchboard mcp`).
//!
//! Exposes Switchboard's live graph, context, summaries, interactive diagrams,
//! statuses, suggestions, caches, and session/graph actions to both
//! Switchboard's dedicated orchestrator session and any external MCP-compatible
//! agent.
//!
//! All state reads and mutations proxy over loopback HTTP to the running
//! Switchboard daemon using `state_dir/token`, so secrets never appear in MCP
//! config files and Turso keeps a single owning process.

use std::io::{self, BufRead, Write};
use std::path::Path;

use serde_json::{Value, json};

use crate::actions::{self, LoopbackReply};

const DEFAULT_PROTOCOL_VERSION: &str = "2024-11-05";
const SERVER_NAME: &str = "switchboard";
const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Runs the newline-delimited JSON-RPC 2.0 MCP server on stdin/stdout until
/// EOF.
pub fn run_stdio(state_dir: &Path, host_name: &str) -> Result<(), String> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = stdin.lock();
    let mut writer = stdout.lock();
    let mut line = String::new();

    loop {
        line.clear();
        let bytes = reader
            .read_line(&mut line)
            .map_err(|err| format!("cannot read MCP stdin: {err}"))?;

        if bytes == 0 {
            break;
        }

        let trimmed = line.trim();

        if trimmed.is_empty() {
            continue;
        }

        let response = handle_raw_line(state_dir, host_name, trimmed);

        if let Some(reply) = response {
            let encoded = serde_json::to_string(&reply).map_err(|e| e.to_string())?;
            writeln!(writer, "{encoded}")
                .map_err(|err| format!("cannot write MCP stdout: {err}"))?;
            writer
                .flush()
                .map_err(|err| format!("cannot flush MCP stdout: {err}"))?;
        }
    }

    Ok(())
}

/// Processes one JSON-RPC line and returns `Some(response)` for requests (or
/// `None` for notifications). Exposed for unit and integration testing.
pub fn handle_raw_line(state_dir: &Path, host_name: &str, raw: &str) -> Option<Value> {
    let req: Value = match serde_json::from_str(raw) {
        Ok(v) => v,
        Err(err) => {
            return Some(rpc_error(
                Value::Null,
                -32700,
                &format!("parse error: {err}"),
            ));
        }
    };
    let id = req.get("id").cloned();
    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
    let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

    // Notifications carry no `id` and expect no reply.
    let id = id?;
    let result = match method {
        "initialize" => Ok(handle_initialize(&params)),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tool_definitions() })),
        "tools/call" => Ok(handle_tool_call(state_dir, host_name, &params)),
        "resources/list" => Ok(json!({ "resources": resource_definitions() })),
        "resources/templates/list" => Ok(json!({ "resourceTemplates": resource_templates() })),
        "resources/read" => handle_resource_read(state_dir, host_name, &params),
        _ => Err((-32601, format!("method not found: {method}"))),
    };

    Some(match result {
        Ok(res) => json!({ "jsonrpc": "2.0", "id": id, "result": res }),
        Err((code, msg)) => rpc_error(id, code, &msg),
    })
}

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message,
        }
    })
}

fn handle_initialize(params: &Value) -> Value {
    let version = params
        .get("protocolVersion")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .unwrap_or(DEFAULT_PROTOCOL_VERSION);

    json!({
        "protocolVersion": version,
        "capabilities": {
            "tools": { "listChanged": false },
            "resources": { "subscribe": false, "listChanged": false },
        },
        "serverInfo": {
            "name": SERVER_NAME,
            "version": SERVER_VERSION,
        },
        "instructions": "Switchboard server exposing live sessions, PRs, projects, UI point context, durable summary/status overrides, validated interactive diagrams, durable suggestions, watches, reviews, and direct session/graph control.",
    })
}

fn call_daemon(
    state_dir: &Path,
    host_name: &str,
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> Result<Value, String> {
    let reply =
        actions::daemon_request(state_dir, host_name, method, path, body)?.ok_or_else(|| {
            "switchboard daemon is not running for this state directory; start `switchboard serve`"
                .to_owned()
        })?;

    parse_reply(&reply)
}

fn parse_reply(reply: &LoopbackReply) -> Result<Value, String> {
    if (200..300).contains(&reply.status) {
        if reply.body.trim().is_empty() {
            return Ok(json!({ "ok": true, "status": reply.status }));
        }

        return serde_json::from_str::<Value>(&reply.body)
            .or_else(|_| Ok(json!({ "ok": true, "text": reply.body })));
    }

    Err(actions::error_message(reply))
}

fn url_encode(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());

    for byte in segment.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }

    out
}

fn req_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("missing required string argument `{key}`"))
}

fn opt_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn tool_ok(payload: Value) -> Value {
    let text = serde_json::to_string_pretty(&payload).unwrap_or_else(|_| payload.to_string());

    json!({
        "content": [{ "type": "text", "text": text }],
        "isError": false,
    })
}

fn tool_err(message: impl Into<String>) -> Value {
    json!({
        "content": [{ "type": "text", "text": message.into() }],
        "isError": true,
    })
}

fn handle_tool_call(state_dir: &Path, host_name: &str, params: &Value) -> Value {
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));

    match dispatch_tool(state_dir, host_name, name, &args) {
        Ok(val) => tool_ok(val),
        Err(why) => tool_err(why),
    }
}

fn dispatch_tool(
    state_dir: &Path,
    host_name: &str,
    name: &str,
    args: &Value,
) -> Result<Value, String> {
    match name {
        // --- Inspection & Context ---
        "context_get" => {
            let status = call_daemon(state_dir, host_name, "GET", "/api/orchestrator", None)?;

            Ok(json!({
                "latestContext": status.get("latestContext").cloned().unwrap_or(Value::Null),
                "sessionId": status.get("sessionId").cloned().unwrap_or(Value::Null),
                "harness": status.get("harness").cloned().unwrap_or(Value::Null),
            }))
        }
        "graph_overview" => {
            let graph = call_daemon(state_dir, host_name, "GET", "/api/graph", None)?;
            let section = opt_str(args, "section");
            let query = opt_str(args, "query").map(str::to_ascii_lowercase);
            Ok(compact_graph_overview(&graph, section, query.as_deref()))
        }
        "entity_get" => {
            let uri = req_str(args, "uri")?;
            fetch_entity(state_dir, host_name, uri)
        }
        "session_conversation" => {
            let sid = req_str(args, "sessionId")?;
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(20)
                .clamp(1, 100);
            let scope = opt_str(args, "scope").unwrap_or("live");
            let mut path = format!(
                "/api/sessions/{}/conversation?limit={limit}&scope={}",
                url_encode(sid),
                url_encode(scope)
            );

            if let Some(before) = opt_str(args, "before") {
                path.push_str(&format!("&before={}", url_encode(before)));
            }

            call_daemon(state_dir, host_name, "GET", &path, None)
        }
        "session_entry" => {
            let sid = req_str(args, "sessionId")?;
            let eid = req_str(args, "entryId")?;
            let scope = opt_str(args, "scope").unwrap_or("live");
            let path = format!(
                "/api/sessions/{}/entries/{}?scope={}",
                url_encode(sid),
                url_encode(eid),
                url_encode(scope)
            );

            call_daemon(state_dir, host_name, "GET", &path, None)
        }
        "session_review" => {
            let sid = req_str(args, "sessionId")?;
            let scope = opt_str(args, "scope").unwrap_or("live");
            let review_path = format!(
                "/api/sessions/{}/review?scope={}",
                url_encode(sid),
                url_encode(scope)
            );
            let leverage_path = format!(
                "/api/sessions/{}/leverage?scope={}",
                url_encode(sid),
                url_encode(scope)
            );
            let review = call_daemon(state_dir, host_name, "GET", &review_path, None)?;
            let leverage = call_daemon(state_dir, host_name, "GET", &leverage_path, None)?;
            Ok(json!({ "review": review, "leverage": leverage }))
        }
        "worktree_diff" => {
            let wid = req_str(args, "worktreeId")?;
            let path = format!("/api/worktrees/{}/diff", url_encode(wid));
            call_daemon(state_dir, host_name, "GET", &path, None)
        }
        "artifact_read" => {
            let aid = req_str(args, "artifactId")?;
            let path = format!("/api/artifacts/{}", url_encode(aid));
            call_daemon(state_dir, host_name, "GET", &path, None)
        }
        "history_list" => {
            let hist = call_daemon(state_dir, host_name, "GET", "/api/history", None)?;
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(25)
                .min(100) as usize;
            let sessions: Vec<Value> = hist
                .get("sessions")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .take(limit)
                        .map(|s| {
                            json!({
                                "id": s.get("id"),
                                "title": s.get("title"),
                                "harness": s.get("harness"),
                                "repository": s.get("repository"),
                                "branch": s.get("branch"),
                                "activity": s.get("activity"),
                                "shortSummary": s.get("shortSummary"),
                                "modified": s.get("modified"),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();

            Ok(json!({ "count": sessions.len(), "sessions": sessions }))
        }

        // --- Summaries, Statuses & Caches ---
        "entity_override_set" => {
            let mut body = args.clone();

            if let Some(obj) = body.as_object_mut() {
                obj.insert("type".to_owned(), json!("setEntityOverride"));
                obj.entry("source".to_owned())
                    .or_insert_with(|| json!("orchestrator"));
            }

            call_daemon(state_dir, host_name, "POST", "/api/actions", Some(&body))
        }
        "entity_override_clear" => {
            let uri = req_str(args, "uri")?;
            let body = json!({ "type": "clearEntityOverride", "uri": uri });
            call_daemon(state_dir, host_name, "POST", "/api/actions", Some(&body))
        }
        "project_dashboard_get" => {
            let pid = req_str(args, "projectId")?;
            let generate = args
                .get("generate")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let path = if generate {
                format!("/api/projects/{}/dashboard", url_encode(pid))
            } else {
                format!(
                    "/api/projects/{}/dashboard?cachedOnly=true",
                    url_encode(pid)
                )
            };

            call_daemon(state_dir, host_name, "GET", &path, None)
        }
        "project_dashboard_update" => {
            let clear_all = args
                .get("clearAll")
                .and_then(Value::as_bool)
                .unwrap_or(false);

            if clear_all {
                let pid = req_str(args, "projectId")?;
                let body = json!({ "type": "clearProjectDashboardOverride", "projectId": pid });
                return call_daemon(state_dir, host_name, "POST", "/api/actions", Some(&body));
            }

            let mut body = args.clone();

            if let Some(obj) = body.as_object_mut() {
                obj.insert("type".to_owned(), json!("updateProjectDashboard"));
                obj.entry("source".to_owned())
                    .or_insert_with(|| json!("orchestrator"));
            }

            call_daemon(state_dir, host_name, "POST", "/api/actions", Some(&body))
        }
        "cache_refresh" => {
            let scope = req_str(args, "scope")?;
            let target = match scope {
                "allProjects" | "projects" => json!({ "scope": "allProjects" }),
                "projectDashboard" | "dashboard" => json!({
                    "scope": "projectDashboard",
                    "projectId": req_str(args, "projectId")?,
                }),
                "sessionSummary" | "session" => json!({
                    "scope": "sessionSummary",
                    "sessionId": req_str(args, "sessionId")?,
                }),
                "allSummaries" | "all" => json!({ "scope": "allSummaries" }),
                other => {
                    return Err(format!(
                        "unknown cache scope {other:?}; expected allProjects, projectDashboard, sessionSummary, or allSummaries"
                    ));
                }
            };
            let body = json!({ "type": "invalidateCache", "target": target });
            call_daemon(state_dir, host_name, "POST", "/api/actions", Some(&body))
        }

        // --- Interactive Diagrams ---
        "diagram_upsert" => {
            let mut body = args.clone();

            if let Some(obj) = body.as_object_mut() {
                obj.insert("type".to_owned(), json!("upsertProjectDiagram"));
                obj.entry("source".to_owned())
                    .or_insert_with(|| json!("orchestrator"));
            }

            call_daemon(state_dir, host_name, "POST", "/api/actions", Some(&body))
        }
        "diagram_delete" => {
            let mut body = args.clone();

            if let Some(obj) = body.as_object_mut() {
                obj.insert("type".to_owned(), json!("deleteProjectDiagram"));
            }

            call_daemon(state_dir, host_name, "POST", "/api/actions", Some(&body))
        }
        "diagram_regenerate" => {
            let pid = req_str(args, "projectId")?;
            let clear_override = args
                .get("clearOverride")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let path = if clear_override {
                format!(
                    "/api/projects/{}/dashboard/refresh?clearOverride=true",
                    url_encode(pid)
                )
            } else {
                format!("/api/projects/{}/dashboard/refresh", url_encode(pid))
            };

            call_daemon(state_dir, host_name, "POST", &path, Some(&json!({})))
        }

        // --- Recommendations / Suggestions ---
        "suggestion_list" => {
            let mut params = Vec::new();

            if let Some(st) = opt_str(args, "status") {
                params.push(format!("status={}", url_encode(st)));
            }

            if let Some(uri) = opt_str(args, "targetUri") {
                params.push(format!("targetUri={}", url_encode(uri)));
            }

            if let Some(bucket) = opt_str(args, "bucket") {
                params.push(format!("bucket={}", url_encode(bucket)));
            }

            let path = if params.is_empty() {
                "/api/suggestions".to_owned()
            } else {
                format!("/api/suggestions?{}", params.join("&"))
            };

            call_daemon(state_dir, host_name, "GET", &path, None)
        }
        "suggestion_create" => {
            let mut body = args.clone();

            if let Some(obj) = body.as_object_mut() {
                obj.insert("type".to_owned(), json!("createSuggestion"));
                obj.entry("source".to_owned())
                    .or_insert_with(|| json!("orchestrator"));
            }

            call_daemon(state_dir, host_name, "POST", "/api/actions", Some(&body))
        }
        "suggestion_update" => {
            let mut body = args.clone();

            if let Some(obj) = body.as_object_mut() {
                obj.insert("type".to_owned(), json!("updateSuggestion"));
            }

            call_daemon(state_dir, host_name, "POST", "/api/actions", Some(&body))
        }
        "suggestion_dismiss" => {
            let id = req_str(args, "id")?;
            let delete = args.get("delete").and_then(Value::as_bool).unwrap_or(false);
            let body = if delete {
                json!({ "type": "deleteSuggestion", "id": id })
            } else {
                json!({ "type": "updateSuggestion", "id": id, "status": "dismissed" })
            };

            call_daemon(state_dir, host_name, "POST", "/api/actions", Some(&body))
        }

        // --- Direct Session, Graph, Watch & Review Control ---
        "session_prompt" => {
            let mut body = args.clone();

            if let Some(obj) = body.as_object_mut() {
                obj.insert("type".to_owned(), json!("sessionPrompt"));
            }

            call_daemon(state_dir, host_name, "POST", "/api/actions", Some(&body))
        }
        "session_abort" => {
            let session = req_str(args, "session")?;
            let body = json!({ "type": "sessionAbort", "session": session });
            call_daemon(state_dir, host_name, "POST", "/api/actions", Some(&body))
        }
        "session_control" => {
            let session = req_str(args, "session")?;
            let mut body = args.clone();

            if let Some(obj) = body.as_object_mut() {
                obj.remove("session");
            }

            let path = format!("/api/sessions/{}/control", url_encode(session));
            call_daemon(state_dir, host_name, "POST", &path, Some(&body))
        }
        "session_spawn" => {
            let mut body = args.clone();
            let is_worktree = opt_str(args, "branch").is_some();

            if let Some(obj) = body.as_object_mut() {
                obj.insert(
                    "type".to_owned(),
                    json!(if is_worktree {
                        "spawnWorktreeSession"
                    } else {
                        "acpSpawn"
                    }),
                );
            }

            call_daemon(state_dir, host_name, "POST", "/api/actions", Some(&body))
        }
        "session_lifecycle" => {
            let op = req_str(args, "operation")?;
            let mut body = args.clone();
            let action_type = match op {
                "resume" => "acpResume",
                "fork" => "acpFork",
                "close" => "acpClose",
                "resolvePermission" => "resolvePermission",
                other => {
                    return Err(format!(
                        "unknown operation {other:?}; expected resume, fork, close, or resolvePermission"
                    ));
                }
            };

            if let Some(obj) = body.as_object_mut() {
                obj.remove("operation");
                obj.insert("type".to_owned(), json!(action_type));
            }

            call_daemon(state_dir, host_name, "POST", "/api/actions", Some(&body))
        }
        "graph_curate" => {
            let op = req_str(args, "operation")?;
            let action_type = match op {
                "link" => "linkNodes",
                "unlink" => "unlinkNodes",
                "pin" => "pinObject",
                "unpin" => "unpinObject",
                "muteOverlap" => "muteOverlap",
                "unmuteOverlap" => "unmuteOverlap",
                "supersede" => "markSuperseded",
                "unsupersede" => "unmarkSuperseded",
                "triageMark" => "triageMark",
                other => {
                    return Err(format!(
                        "unknown graph operation {other:?}; expected link, unlink, pin, unpin, muteOverlap, unmuteOverlap, supersede, unsupersede, or triageMark"
                    ));
                }
            };
            let mut body = args.clone();

            if let Some(obj) = body.as_object_mut() {
                obj.remove("operation");
                obj.insert("type".to_owned(), json!(action_type));
            }

            call_daemon(state_dir, host_name, "POST", "/api/actions", Some(&body))
        }
        "workstream_manage" => {
            let op = req_str(args, "operation")?;
            let action_type = match op {
                "upsertProject" => "upsertProject",
                "deleteProject" => "deleteProject",
                "upsertWorkstream" => "upsertWorkstream",
                "deleteWorkstream" => "deleteWorkstream",
                "moveSession" => "moveSession",
                other => {
                    return Err(format!(
                        "unknown workstream operation {other:?}; expected upsertProject, deleteProject, upsertWorkstream, deleteWorkstream, or moveSession"
                    ));
                }
            };
            let mut body = args.clone();

            if let Some(obj) = body.as_object_mut() {
                obj.remove("operation");
                obj.insert("type".to_owned(), json!(action_type));
            }

            call_daemon(state_dir, host_name, "POST", "/api/actions", Some(&body))
        }
        "watch_manage" => {
            let op = req_str(args, "operation")?;

            if op == "list" {
                return call_daemon(state_dir, host_name, "GET", "/api/watches", None);
            }

            let action_type = match op {
                "create" => "createWatch",
                "update" => "updateWatch",
                "delete" => "deleteWatch",
                other => {
                    return Err(format!(
                        "unknown watch operation {other:?}; expected list, create, update, or delete"
                    ));
                }
            };
            let mut body = args.clone();

            if let Some(obj) = body.as_object_mut() {
                obj.remove("operation");
                obj.insert("type".to_owned(), json!(action_type));
            }

            call_daemon(state_dir, host_name, "POST", "/api/actions", Some(&body))
        }
        "review_act" => {
            let op = req_str(args, "operation")?;
            let action_type = match op {
                "mark" => "reviewMark",
                "leverageRead" => "leverageRead",
                "leverageAnswer" => "leverageAnswer",
                other => {
                    return Err(format!(
                        "unknown review operation {other:?}; expected mark, leverageRead, or leverageAnswer"
                    ));
                }
            };
            let mut body = args.clone();

            if let Some(obj) = body.as_object_mut() {
                obj.remove("operation");
                obj.insert("type".to_owned(), json!(action_type));
            }

            call_daemon(state_dir, host_name, "POST", "/api/actions", Some(&body))
        }
        "action_dispatch" => {
            let action = args
                .get("action")
                .ok_or_else(|| "missing required `action` object".to_owned())?;

            call_daemon(state_dir, host_name, "POST", "/api/actions", Some(action))
        }
        other => Err(format!("unknown tool {other:?}")),
    }
}

fn fetch_entity(state_dir: &Path, host_name: &str, uri: &str) -> Result<Value, String> {
    if let Some(oid) = uri.strip_prefix("object:") {
        let path = format!("/api/objects/{}", url_encode(oid));
        return call_daemon(state_dir, host_name, "GET", &path, None);
    }

    if let Some(aid) = uri.strip_prefix("artifact:") {
        let path = format!("/api/artifacts/{}", url_encode(aid));
        return call_daemon(state_dir, host_name, "GET", &path, None);
    }

    let graph = call_daemon(state_dir, host_name, "GET", "/api/graph", None)?;

    if let Some(sid) = uri.strip_prefix("session:") {
        let session = graph
            .get("sessions")
            .and_then(Value::as_array)
            .and_then(|arr| {
                arr.iter()
                    .find(|s| s.get("id").and_then(Value::as_str) == Some(sid))
            })
            .cloned()
            .ok_or_else(|| format!("unknown session {sid}"))?;
        let override_rec = graph
            .get("entityOverrides")
            .and_then(|m| m.get(uri))
            .cloned();
        return Ok(json!({ "uri": uri, "session": session, "override": override_rec }));
    }

    if let Some(pid) = uri.strip_prefix("project:") {
        let project = graph
            .get("projects")
            .and_then(Value::as_array)
            .and_then(|arr| {
                arr.iter()
                    .find(|p| p.get("id").and_then(Value::as_str) == Some(pid))
            })
            .cloned()
            .ok_or_else(|| format!("unknown project {pid}"))?;
        let override_rec = graph
            .get("entityOverrides")
            .and_then(|m| m.get(uri))
            .cloned();
        let dash_path = format!(
            "/api/projects/{}/dashboard?cachedOnly=true",
            url_encode(pid)
        );
        let dashboard = call_daemon(state_dir, host_name, "GET", &dash_path, None).ok();
        return Ok(json!({
            "uri": uri,
            "project": project,
            "override": override_rec,
            "dashboard": dashboard,
        }));
    }

    if let Some(wid) = uri.strip_prefix("worktree:") {
        let wt = graph
            .get("worktrees")
            .and_then(Value::as_array)
            .and_then(|arr| {
                arr.iter()
                    .find(|w| w.get("id").and_then(Value::as_str) == Some(wid))
            })
            .cloned()
            .ok_or_else(|| format!("unknown worktree {wid}"))?;
        return Ok(json!({ "uri": uri, "worktree": wt }));
    }

    if let Some(wsid) = uri.strip_prefix("workstream:") {
        let ws = graph
            .get("workstreams")
            .and_then(Value::as_array)
            .and_then(|arr| {
                arr.iter()
                    .find(|w| w.get("id").and_then(Value::as_str) == Some(wsid))
            })
            .cloned()
            .ok_or_else(|| format!("unknown workstream {wsid}"))?;
        return Ok(json!({ "uri": uri, "workstream": ws }));
    }

    Err(format!(
        "unsupported entity URI {uri:?}; expected session:, project:, object:, worktree:, artifact:, or workstream:"
    ))
}

fn compact_graph_overview(graph: &Value, section: Option<&str>, query: Option<&str>) -> Value {
    let matches_query = |val: &Value| -> bool {
        let Some(q) = query else {
            return true;
        };

        val.to_string().to_ascii_lowercase().contains(q)
    };

    let projects: Vec<Value> = graph
        .get("projects")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter(|p| matches_query(p))
                .map(|p| {
                    json!({
                        "uri": format!("project:{}", p.get("id").and_then(Value::as_str).unwrap_or("")),
                        "id": p.get("id"),
                        "name": p.get("name"),
                        "phase": p.get("phase"),
                        "phaseReason": p.get("phaseReason"),
                        "nextStep": p.get("nextStep"),
                        "summary": p.get("summary"),
                        "sessions": p.get("sessions"),
                        "prs": p.get("prs"),
                        "dirtyFiles": p.get("dirtyFiles"),
                        "reviewBlocks": p.get("reviewBlocks"),
                        "leverageFlags": p.get("leverageFlags"),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let sessions: Vec<Value> = graph
        .get("sessions")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter(|s| matches_query(s))
                .map(|s| {
                    json!({
                        "uri": format!("session:{}", s.get("id").and_then(Value::as_str).unwrap_or("")),
                        "id": s.get("id"),
                        "title": s.get("title"),
                        "harness": s.get("harness"),
                        "activity": s.get("activity"),
                        "repository": s.get("repository"),
                        "branch": s.get("branch"),
                        "projectId": s.get("projectId"),
                        "shortSummary": s.get("shortSummary"),
                        "summary": s.get("summary"),
                        "supersededBy": s.get("supersededBy"),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let objects: Vec<Value> = graph
        .get("objects")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter(|o| matches_query(o))
                .map(|o| {
                    json!({
                        "uri": format!("object:{}", o.get("id").and_then(Value::as_str).unwrap_or("")),
                        "id": o.get("id"),
                        "kind": o.get("kind"),
                        "label": o.get("label"),
                        "state": o.get("state"),
                        "ciState": o.get("ciState"),
                        "reviewDecision": o.get("reviewDecision"),
                        "url": o.get("url"),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    match section {
        Some("projects") => json!({ "version": graph.get("version"), "projects": projects }),
        Some("sessions") => json!({ "version": graph.get("version"), "sessions": sessions }),
        Some("objects") | Some("prs") => {
            json!({ "version": graph.get("version"), "objects": objects })
        }
        Some("inbox") => json!({ "version": graph.get("version"), "inbox": graph.get("inbox") }),
        Some("catchUp") => {
            json!({ "version": graph.get("version"), "catchUp": graph.get("catchUp") })
        }
        Some("suggestions") => {
            json!({ "version": graph.get("version"), "suggestions": graph.get("suggestions") })
        }
        Some("overlaps") => {
            json!({ "version": graph.get("version"), "overlaps": graph.get("overlaps") })
        }
        Some("watches") => {
            json!({ "version": graph.get("version"), "watches": graph.get("watches") })
        }
        _ => json!({
            "version": graph.get("version"),
            "dashboardSeq": graph.get("dashboardSeq"),
            "projects": projects,
            "sessions": sessions,
            "objects": objects,
            "overlaps": graph.get("overlaps"),
            "inbox": graph.get("inbox"),
            "catchUp": graph.get("catchUp"),
            "suggestions": graph.get("suggestions"),
            "entityOverrides": graph.get("entityOverrides"),
            "dashboardOverridden": graph.get("dashboardOverridden"),
            "watches": graph.get("watches"),
        }),
    }
}

fn handle_resource_read(
    state_dir: &Path,
    host_name: &str,
    params: &Value,
) -> Result<Value, (i64, String)> {
    let uri = params
        .get("uri")
        .and_then(Value::as_str)
        .ok_or_else(|| (-32602, "missing resource `uri`".to_owned()))?;
    let data = match uri {
        "switchboard://graph" => {
            let g = call_daemon(state_dir, host_name, "GET", "/api/graph", None)
                .map_err(|e| (-32000, e))?;

            compact_graph_overview(&g, None, None)
        }
        "switchboard://context" => {
            call_daemon(state_dir, host_name, "GET", "/api/orchestrator", None)
                .map_err(|e| (-32000, e))?
                .get("latestContext")
                .cloned()
                .unwrap_or(Value::Null)
        }
        "switchboard://projects" => {
            let g = call_daemon(state_dir, host_name, "GET", "/api/graph", None)
                .map_err(|e| (-32000, e))?;

            compact_graph_overview(&g, Some("projects"), None)
        }
        "switchboard://suggestions" => call_daemon(
            state_dir,
            host_name,
            "GET",
            "/api/suggestions?status=all",
            None,
        )
        .map_err(|e| (-32000, e))?,
        "switchboard://overrides" => {
            call_daemon(state_dir, host_name, "GET", "/api/overrides", None)
                .map_err(|e| (-32000, e))?
        }
        _ if uri.starts_with("switchboard://sessions/") => {
            let sid = &uri["switchboard://sessions/".len()..];

            fetch_entity(state_dir, host_name, &format!("session:{sid}"))
                .map_err(|e| (-32000, e))?
        }
        _ if uri.starts_with("switchboard://projects/") => {
            let pid = &uri["switchboard://projects/".len()..];

            fetch_entity(state_dir, host_name, &format!("project:{pid}"))
                .map_err(|e| (-32000, e))?
        }
        _ if uri.starts_with("switchboard://objects/") => {
            let oid = &uri["switchboard://objects/".len()..];

            fetch_entity(state_dir, host_name, &format!("object:{oid}")).map_err(|e| (-32000, e))?
        }
        _ => return Err((-32002, format!("unknown resource URI {uri:?}"))),
    };
    let text = serde_json::to_string_pretty(&data).unwrap_or_else(|_| data.to_string());

    Ok(json!({
        "contents": [{
            "uri": uri,
            "mimeType": "application/json",
            "text": text,
        }]
    }))
}

fn resource_definitions() -> Value {
    json!([
        {
            "uri": "switchboard://graph",
            "name": "Switchboard Graph Overview",
            "description": "Compact live Switchboard workspace: projects, sessions, PRs, overlaps, inbox, catch-up, suggestions, overrides, and watches.",
            "mimeType": "application/json",
        },
        {
            "uri": "switchboard://context",
            "name": "Active UI Point & Screen Context",
            "description": "Latest screen, hovered/pointed entity, open stage tab, marked entities, and highlighted text captured from Switchboard.",
            "mimeType": "application/json",
        },
        {
            "uri": "switchboard://projects",
            "name": "Switchboard Projects",
            "description": "Compiled and durable projects with operational phase, summary, next step, and session/PR membership.",
            "mimeType": "application/json",
        },
        {
            "uri": "switchboard://suggestions",
            "name": "Switchboard Suggestions",
            "description": "Durable recommendations and executable suggestions across Switchboard.",
            "mimeType": "application/json",
        },
        {
            "uri": "switchboard://overrides",
            "name": "Switchboard Curated Overrides",
            "description": "Durable entity and project dashboard/diagram overrides.",
            "mimeType": "application/json",
        },
    ])
}

fn resource_templates() -> Value {
    json!([
        {
            "uriTemplate": "switchboard://sessions/{id}",
            "name": "Session Detail",
            "description": "Metadata and active overrides for one Switchboard session.",
            "mimeType": "application/json",
        },
        {
            "uriTemplate": "switchboard://projects/{id}",
            "name": "Project Detail & Cached Dashboard",
            "description": "Project metadata, overrides, and cached dashboard brief + diagrams.",
            "mimeType": "application/json",
        },
        {
            "uriTemplate": "switchboard://objects/{id}",
            "name": "Object Detail",
            "description": "Full GitHub PR/issue/commit, Slack thread, or link metadata and sightings.",
            "mimeType": "application/json",
        },
    ])
}

fn tool_def(name: &str, description: &str, input_schema: Value) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": input_schema,
    })
}

fn tool_definitions() -> Value {
    Value::Array(vec![
        tool_def(
            "context_get",
            "Return the user's current Switchboard UI screen, point entity, hover entity, open stage tab, marked entities, and highlighted text.",
            json!({ "type": "object", "properties": {} }),
        ),
        tool_def(
            "graph_overview",
            "Return a compact overview of the live Switchboard graph (projects, sessions, PRs/objects, overlaps, inbox, catchUp, suggestions, overrides, watches). Optionally filter by `section` or substring `query`.",
            json!({
                "type": "object",
                "properties": {
                    "section": { "type": "string", "enum": ["projects", "sessions", "objects", "inbox", "catchUp", "suggestions", "overlaps", "watches"] },
                    "query": { "type": "string", "description": "Optional case-insensitive substring filter." }
                }
            }),
        ),
        tool_def(
            "entity_get",
            "Inspect full details for one Switchboard entity URI (`session:<id>`, `project:<id>`, `object:<id>`, `worktree:<id>`, `artifact:<id>`, `workstream:<id>`).",
            json!({
                "type": "object",
                "required": ["uri"],
                "properties": { "uri": { "type": "string" } }
            }),
        ),
        tool_def(
            "session_conversation",
            "Read recent or paginated conversation turns from a session.",
            json!({
                "type": "object",
                "required": ["sessionId"],
                "properties": {
                    "sessionId": { "type": "string" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100 },
                    "before": { "type": "string" },
                    "scope": { "type": "string", "enum": ["live", "history"] }
                }
            }),
        ),
        tool_def(
            "session_entry",
            "Read the full unclipped text of one transcript entry or tool result.",
            json!({
                "type": "object",
                "required": ["sessionId", "entryId"],
                "properties": {
                    "sessionId": { "type": "string" },
                    "entryId": { "type": "string" },
                    "scope": { "type": "string", "enum": ["live", "history"] }
                }
            }),
        ),
        tool_def(
            "session_review",
            "Read pending trueflow review blocks and leverage review decisions for a session.",
            json!({
                "type": "object",
                "required": ["sessionId"],
                "properties": {
                    "sessionId": { "type": "string" },
                    "scope": { "type": "string", "enum": ["live", "history"] }
                }
            }),
        ),
        tool_def(
            "worktree_diff",
            "Inspect uncommitted git changes and writer attribution for a worktree node.",
            json!({
                "type": "object",
                "required": ["worktreeId"],
                "properties": { "worktreeId": { "type": "string" } }
            }),
        ),
        tool_def(
            "artifact_read",
            "Read the content of a cataloged Switchboard artifact.",
            json!({
                "type": "object",
                "required": ["artifactId"],
                "properties": { "artifactId": { "type": "string" } }
            }),
        ),
        tool_def(
            "history_list",
            "List recent closed sessions within Switchboard's history window.",
            json!({
                "type": "object",
                "properties": { "limit": { "type": "integer", "minimum": 1, "maximum": 100 } }
            }),
        ),
        tool_def(
            "entity_override_set",
            "Durably override title, topic, shortSummary, summary, project status (`phase`, `phaseReason`, `nextStep`, `hue`), or note on any Switchboard entity URI (`session:*`, `project:*`, `object:*`, `workstream:*`). Updates UI immediately via SSE.",
            json!({
                "type": "object",
                "required": ["uri"],
                "properties": {
                    "uri": { "type": "string" },
                    "title": { "type": "string" },
                    "clearTitle": { "type": "boolean" },
                    "topic": { "type": "string" },
                    "clearTopic": { "type": "boolean" },
                    "shortSummary": { "type": "string" },
                    "clearShortSummary": { "type": "boolean" },
                    "summary": { "type": "string" },
                    "clearSummary": { "type": "boolean" },
                    "phase": { "type": "string", "enum": ["needsYou", "readyToShip", "stalled", "likelyDone", "inFlight"] },
                    "clearPhase": { "type": "boolean" },
                    "phaseReason": { "type": "string" },
                    "clearPhaseReason": { "type": "boolean" },
                    "nextStep": { "type": "string" },
                    "clearNextStep": { "type": "boolean" },
                    "hue": { "type": "string" },
                    "clearHue": { "type": "boolean" },
                    "note": { "type": "string" },
                    "clearNote": { "type": "boolean" }
                }
            }),
        ),
        tool_def(
            "entity_override_clear",
            "Remove all durable overrides for a Switchboard entity URI, reverting to automatic/model output.",
            json!({
                "type": "object",
                "required": ["uri"],
                "properties": { "uri": { "type": "string" } }
            }),
        ),
        tool_def(
            "project_dashboard_get",
            "Fetch a project's cached/overridden dashboard brief and diagrams. Pass `generate: true` to run Stage 2 LLM generation on a cache miss.",
            json!({
                "type": "object",
                "required": ["projectId"],
                "properties": {
                    "projectId": { "type": "string" },
                    "generate": { "type": "boolean" }
                }
            }),
        ),
        tool_def(
            "project_dashboard_update",
            "Patch a project's dashboard brief (`overview`, `nextAction`, `statusPoints`, `risksOrMissed`) or pass `clearAll: true` to clear all dashboard/diagram overrides. Updates open Project Dashboards immediately via SSE.",
            json!({
                "type": "object",
                "required": ["projectId"],
                "properties": {
                    "projectId": { "type": "string" },
                    "overview": { "type": "string" },
                    "clearOverview": { "type": "boolean" },
                    "nextAction": { "type": "string" },
                    "clearNextAction": { "type": "boolean" },
                    "statusPoints": { "type": "array", "items": { "type": "string" } },
                    "clearStatusPoints": { "type": "boolean" },
                    "risksOrMissed": { "type": "array", "items": { "type": "string" } },
                    "clearRisksOrMissed": { "type": "boolean" },
                    "clearAll": { "type": "boolean" }
                }
            }),
        ),
        tool_def(
            "diagram_upsert",
            "Create or replace a validated interactive diagram on a project dashboard. `diagram` must have `title`, optional `caption`/`question`, and `spec` with `kind` in `architecture|flow|sequence|state`. Nodes/participants/states may bind clickable `entity` URIs (`session:...`, `object:...`, `project:...`, or aliases `s1`, `p1`).",
            json!({
                "type": "object",
                "required": ["projectId", "diagram"],
                "properties": {
                    "projectId": { "type": "string" },
                    "index": { "type": "integer", "minimum": 0 },
                    "matchTitle": { "type": "string" },
                    "diagram": { "type": "object" }
                }
            }),
        ),
        tool_def(
            "diagram_delete",
            "Remove a diagram from a project dashboard by 0-based `index` or case-insensitive `title`.",
            json!({
                "type": "object",
                "required": ["projectId"],
                "properties": {
                    "projectId": { "type": "string" },
                    "index": { "type": "integer", "minimum": 0 },
                    "title": { "type": "string" }
                }
            }),
        ),
        tool_def(
            "diagram_regenerate",
            "Regenerate a project's dashboard brief and diagrams with the project model (by default clearing dashboard overrides first).",
            json!({
                "type": "object",
                "required": ["projectId"],
                "properties": {
                    "projectId": { "type": "string" },
                    "clearOverride": { "type": "boolean" }
                }
            }),
        ),
        tool_def(
            "cache_refresh",
            "Invalidate cached model summaries, project compilations, or project dashboards and trigger regeneration.",
            json!({
                "type": "object",
                "required": ["scope"],
                "properties": {
                    "scope": { "type": "string", "enum": ["allProjects", "projectDashboard", "sessionSummary", "allSummaries"] },
                    "projectId": { "type": "string" },
                    "sessionId": { "type": "string" }
                }
            }),
        ),
        tool_def(
            "suggestion_list",
            "List Switchboard suggestions filtered by status (`open`, `applied`, `dismissed`, `all`), `targetUri`, or `bucket`.",
            json!({
                "type": "object",
                "properties": {
                    "status": { "type": "string", "enum": ["open", "applied", "dismissed", "all"] },
                    "targetUri": { "type": "string" },
                    "bucket": { "type": "string", "enum": ["quickWin", "readyToClose", "missed", "insight"] }
                }
            }),
        ),
        tool_def(
            "suggestion_create",
            "Create a durable recommendation/suggestion surfaced in Switchboard, optionally anchored to `targetUri` and carrying an executable `DaemonAction` JSON payload (`action` + `actionLabel`).",
            json!({
                "type": "object",
                "required": ["title"],
                "properties": {
                    "id": { "type": "string" },
                    "targetUri": { "type": "string" },
                    "bucket": { "type": "string", "enum": ["quickWin", "readyToClose", "missed", "insight"] },
                    "kind": { "type": "string", "enum": ["nextStep", "warning", "cleanup", "workflow", "summary", "diagram", "custom"] },
                    "title": { "type": "string" },
                    "detail": { "type": "string" },
                    "action": { "type": "object", "description": "Optional typed DaemonAction executed when the user clicks Apply." },
                    "actionLabel": { "type": "string" }
                }
            }),
        ),
        tool_def(
            "suggestion_update",
            "Update an existing suggestion's text, bucket, kind, status, or executable action.",
            json!({
                "type": "object",
                "required": ["id"],
                "properties": {
                    "id": { "type": "string" },
                    "title": { "type": "string" },
                    "detail": { "type": "string" },
                    "bucket": { "type": "string", "enum": ["quickWin", "readyToClose", "missed", "insight"] },
                    "kind": { "type": "string", "enum": ["nextStep", "warning", "cleanup", "workflow", "summary", "diagram", "custom"] },
                    "status": { "type": "string", "enum": ["open", "applied", "dismissed"] },
                    "action": { "type": "object" },
                    "clearAction": { "type": "boolean" },
                    "actionLabel": { "type": "string" }
                }
            }),
        ),
        tool_def(
            "suggestion_dismiss",
            "Dismiss a suggestion (or permanently delete it with `delete: true`).",
            json!({
                "type": "object",
                "required": ["id"],
                "properties": {
                    "id": { "type": "string" },
                    "delete": { "type": "boolean" }
                }
            }),
        ),
        tool_def(
            "session_prompt",
            "Send a prompt, steer, or follow-up message to a live or resumable session (`@`-mentions are expanded automatically).",
            json!({
                "type": "object",
                "required": ["session", "text"],
                "properties": {
                    "session": { "type": "string" },
                    "text": { "type": "string" },
                    "deliverAs": { "type": "string", "enum": ["steer", "followUp", "aside"] },
                    "id": { "type": "string" }
                }
            }),
        ),
        tool_def(
            "session_abort",
            "Abort the active turn on a running session.",
            json!({
                "type": "object",
                "required": ["session"],
                "properties": { "session": { "type": "string" } }
            }),
        ),
        tool_def(
            "session_control",
            "Send a control command to a live session (compact, model, thinking, plan, goal).",
            json!({
                "type": "object",
                "required": ["session", "kind"],
                "properties": {
                    "session": { "type": "string" },
                    "kind": { "type": "string" }
                },
                "additionalProperties": true
            }),
        ),
        tool_def(
            "session_spawn",
            "Spawn a fresh hosted agent session (`omp`, `claude`, `gemini`, `agy`). Supply `branch` + `sourceCwd` to create a sibling git worktree first.",
            json!({
                "type": "object",
                "properties": {
                    "harness": { "type": "string", "enum": ["omp", "claude", "gemini", "agy"] },
                    "cwd": { "type": "string" },
                    "sourceCwd": { "type": "string" },
                    "branch": { "type": "string" },
                    "worktreePath": { "type": "string" },
                    "prompt": { "type": "string" },
                    "workstream": { "type": "string" }
                }
            }),
        ),
        tool_def(
            "session_lifecycle",
            "Resume, fork, or close a hosted session, or resolve a pending permission request.",
            json!({
                "type": "object",
                "required": ["operation", "session"],
                "properties": {
                    "operation": { "type": "string", "enum": ["resume", "fork", "close", "resolvePermission"] },
                    "session": { "type": "string" },
                    "cwd": { "type": "string" },
                    "prompt": { "type": "string" },
                    "requestId": { "type": "string" },
                    "optionId": { "type": "string" }
                }
            }),
        ),
        tool_def(
            "graph_curate",
            "Mutate graph relationships & triage: link/unlink nodes, pin/unpin objects, mute/unmute overlaps, mark/unmark superseded sessions, or mark inbox/catch-up triage items.",
            json!({
                "type": "object",
                "required": ["operation"],
                "properties": {
                    "operation": {
                        "type": "string",
                        "enum": ["link", "unlink", "pin", "unpin", "muteOverlap", "unmuteOverlap", "supersede", "unsupersede", "triageMark"]
                    }
                },
                "additionalProperties": true
            }),
        ),
        tool_def(
            "workstream_manage",
            "Create/update/delete durable projects and workstreams, or move sessions between workstreams.",
            json!({
                "type": "object",
                "required": ["operation"],
                "properties": {
                    "operation": {
                        "type": "string",
                        "enum": ["upsertProject", "deleteProject", "upsertWorkstream", "deleteWorkstream", "moveSession"]
                    }
                },
                "additionalProperties": true
            }),
        ),
        tool_def(
            "watch_manage",
            "List, create, update, pause, resume, check, or delete agent-native event watches.",
            json!({
                "type": "object",
                "required": ["operation"],
                "properties": {
                    "operation": { "type": "string", "enum": ["list", "create", "update", "delete"] }
                },
                "additionalProperties": true
            }),
        ),
        tool_def(
            "review_act",
            "Record a trueflow block verdict (`mark`), request a leverage reading (`leverageRead`), or answer a leverage flag (`leverageAnswer`).",
            json!({
                "type": "object",
                "required": ["operation", "session"],
                "properties": {
                    "operation": { "type": "string", "enum": ["mark", "leverageRead", "leverageAnswer"] },
                    "session": { "type": "string" }
                },
                "additionalProperties": true
            }),
        ),
        tool_def(
            "action_dispatch",
            "Execute any raw typed Switchboard `DaemonAction` JSON object directly against `POST /api/actions`.",
            json!({
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": { "type": "object" }
                }
            }),
        ),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_initialize_and_lists_return_protocol_compliant_shapes() {
        let dir = tempfile::tempdir().unwrap();
        let init = handle_raw_line(
            dir.path(),
            "switchboard.localhost",
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}"#,
        )
        .unwrap();
        assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(init["result"]["serverInfo"]["name"], "switchboard");

        let notif = handle_raw_line(
            dir.path(),
            "switchboard.localhost",
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        );
        assert!(notif.is_none());

        let tools = handle_raw_line(
            dir.path(),
            "switchboard.localhost",
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
        )
        .unwrap();
        let tool_list = tools["result"]["tools"].as_array().unwrap();
        assert!(tool_list.len() >= 25);
        assert!(tool_list.iter().any(|t| t["name"] == "diagram_upsert"));
        assert!(tool_list.iter().any(|t| t["name"] == "entity_override_set"));
        assert!(tool_list.iter().any(|t| t["name"] == "suggestion_create"));
        assert!(tool_list.iter().any(|t| t["name"] == "context_get"));

        let resources = handle_raw_line(
            dir.path(),
            "switchboard.localhost",
            r#"{"jsonrpc":"2.0","id":3,"method":"resources/list"}"#,
        )
        .unwrap();
        assert!(
            resources["result"]["resources"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["uri"] == "switchboard://context")
        );
    }
}

# OMP Session Graph Design

Status: **Proposed. Not yet agreed; implementation has not started.**

Proposal date: 2026-12-04.

## Goal

Show every open pi/omp session on this machine as one web page: what each
session is, which pull requests, issues, comments, and Slack threads it relates
to, and which sessions relate to each other. Every external object links to its
source.

## Recommendation

Build `omp-graph`, a Rust daemon in `projects/omp-graph/` that reads session
state from disk, never writes to it, and serves an embedded web page on
loopback. It calls `omp -p` for the few judgments that need a model. A thin omp
extension for manual pinning is optional and comes last.

Reasons, in order of weight:

1. **Every input is already on disk and documented.** Session JSONL, the title
   slot, idle recaps in `history.db`, the ownership lease, and terminal
   breadcrumbs are specified in omp's `session.md`. A reader needs no
   cooperation from running sessions, so it covers sessions that started before
   it was installed and sessions in other profiles.
2. **A web page needs one owning process.** An extension runs once per session,
   so no session can own the port. `omp-phone` already solved this with a
   companion daemon; this follows the same layout (`src/`, `web/`,
   `default.nix`, `home-module.nix`).
3. **A skill is the wrong tool.** It would spend a full agent turn to rebuild
   the graph on each refresh: slow, costly, and not reproducible. A skill can
   still *consume* the graph through `omp-graph dump`.

Alternatives considered:

| Option | Benefit | Cost |
| --- | --- | --- |
| Skill only | No new binary | Agent turn per refresh; no live page; output varies between runs |
| Extension only | Live events, omp's own model API | No single owner for the port; blind to sessions without the extension |
| Extend `omp-phone` | One daemon, one page | Its registry holds only connected live sessions, and it guards prompt injection into sessions behind WebAuthn; a read-only index with outbound GitHub calls is a different trust boundary |
| **Separate daemon (chosen)** | Read-only, complete, deterministic core | Couples to the on-disk format |

## Findings that shape the design

Measured on this machine on 2026-12-04 against omp 19.1.0.

- **Liveness is one cheap call.** `omp session lease --json -- <id>...` reports
  which sessions a running omp owns without claiming them. Nine ids took 64 ms
  and returned four held. The daemon must not `flock` the sidecar files in
  `~/.omp/run/session-owners` itself: holding the lock makes a concurrent omp
  writer fork its session.
- **omp already names and summarizes.** `history.db` holds 252 titles and 603
  idle recaps across 136 sessions. Current files start with a fixed 256-byte
  title slot. The model is needed only for the gaps.
- **URL text alone is a poor relationship signal.** In the 120 newest sessions,
  30 contain a GitHub PR or issue URL, giving 206 distinct (session, object)
  pairs. 186 of those appear only in tool output; two sessions carry 34 and 102
  references. Only 10 pairs come from a user message or tool-call argument.
  Provenance must grade every edge.
- **`gh` calls carry intent.** Tool calls include `gh pr view` (19), `pr list`
  (17), `pr merge` (7), `pr create` (6), `pr close` (2). The created PR's URL
  appears in the *result* of `gh pr create`, so the extractor pairs each call
  with its result.
- **No Slack permalink exists in these sessions**, and no Slack MCP server is
  configured. Slack support starts as permalink recognition only.
- **Lineage headers are rare.** None of the 120 newest headers carries
  `parentSession`. Session-to-session edges must come mostly from shared
  objects, branches, and files.
- **Subagents do real work.** 2,012 nested subagent transcripts sit under 270
  top-level sessions. Their references belong to the root session.
- **`pi` on this machine is omp.** The `pi` binary is a symlink to `omp`
  19.1.0 and `pi config path` prints `~/.omp/agent`, so a session started as
  `pi` is an omp session with a lease.
  `~/.pi/agent/sessions` is a legacy archive: 85 files, none written since
  June. Its files share the v3 header and the `user`/`assistant`/`toolResult`
  message and `toolCall` block shapes, so one parser reads both. They carry no
  title slot, recaps, lease, terminal breadcrumb, or `custom` lifecycle
  entries.
- **Headless model calls work and leave no trace.** `omp -p --no-session
  --no-tools --no-extensions --no-skills --no-rules --no-context-files
  --no-title --model smol` with the prompt on stdin returned JSON in 2.2 s and
  created no session file.

## Architecture

```text
~/.omp/agent/sessions/**.jsonl   history.db   omp session lease   git, gh
(optional extra roots)               |               |               |
            |                        |               |               |
            v                        v               v               v
   +------------------------------- omp-graph serve ----------------------+
   | discover -> extract -> resolve -> relate -> summarize                 |
   |      |          |          |          |           |                   |
   |      +----------+----------+----------+-----------+--> graph.db       |
   |                                                    (sole writer)      |
   |  GET /api/graph   GET /api/events (SSE)   embedded web page           |
   +--------------------------------------------------------------------- +
            ^                                              |
   browser on 127.0.0.1                          omp -p (summaries, clusters)
```

`graph.db` lives in `$XDG_STATE_HOME/omp-graph/` (mode 0700). The daemon is its
only writer. Nothing under `~/.omp` or `~/.pi` is ever written.

### Stages

1. **Discover.** Poll the session roots every 5 s: list buckets, stat files.
   A session is in scope when it is live or was modified within the window
   (default 7 days). Read the title slot and header. Query the lease for
   in-scope omp ids. Map terminal breadcrumbs to sessions for the tty label.
2. **Extract.** Scan each in-scope transcript and its nested subagent
   transcripts (excluding `__advisor*.jsonl`), attributing facts to the root
   session. Scans are incremental: the cursor stores device, inode, byte
   offset, and a hash of the 4 KiB before the offset. A mismatch means the file
   was rewritten and triggers a full rescan. Unknown entry types are skipped. A
   header `version` above 3 marks the session `Unsupported`: it is listed by
   title with no extracted facts.
3. **Resolve.** Fetch title, state, and author for GitHub objects through one
   batched `gh api graphql` call, cached with a TTL. An object is `Resolved`,
   `Unresolved { reason }`, or `Unsupported`; it never shows a guessed title.
4. **Relate.** Derive session-to-session edges from the stored facts.
5. **Summarize.** Fill naming and summary gaps, then cluster sessions into
   named initiatives. Both run only when their input digest changes.

### Graph model

Nodes:

- **Session**: id, root (the session store it came from), profile, cwd,
  repository, title, summary, liveness, activity, tty, subagent count, created,
  modified.
- **Object**: kind (`PullRequest`, `Issue`, `Commit`, `SlackThread`), canonical
  key, URL, resolution.
- **Initiative**: a named group of sessions. Rendered as a container.

A GitHub comment or review anchor and a Slack reply are evidence on the edge to
their parent PR or thread, not nodes. The edge keeps the anchor URLs so the
side panel links to the exact comment.

Session-to-object edge kinds, strongest first:

| Kind | Evidence |
| --- | --- |
| `Pinned` | The user linked it with `/link` (stage 4 extension) |
| `Created` | Result of `gh pr create` or `gh issue create` |
| `Branch` | The PR whose head is the branch checked out in a live session's cwd |
| `Acted` | `gh pr merge`, `close`, `comment`, `review`, `edit`, or a non-GET `gh api` call |
| `Pasted` | URL in a user message |
| `Viewed` | `gh pr view`, `diff`, `checks`; a `pr://` or `issue://` read |
| `Mentioned` | The URL appears anywhere else |

Each edge records the session entry id and time of its strongest evidence, the
first and last sighting, and a count. `Mentioned` edges are hidden by default
and never produce session-to-session edges.

Session-to-session edge kinds:

| Kind | Rule |
| --- | --- |
| `Lineage` | `parentSession` or `continuationOf` in the header (directed) |
| `SharedObject` | Both sessions hold a `Viewed`-or-stronger edge to one object |
| `SameBranch` | Same repository and branch observed while live |
| `FileOverlap` | Jaccard index of files written by `edit`/`write` is at least 0.3, with at least two shared files |
| `Initiative` | Same model-assigned cluster |

The branch is sampled with `git -C <cwd> rev-parse --abbrev-ref HEAD` while a
session is live. A session never observed live has an unknown branch.

### Liveness and activity

Liveness is `Live` (lease held), `NotLive` (lease queried and not held), or
`Unknown`. A session from a root with no lease mechanism, such as the legacy
`~/.pi` archive, is always `Unknown`: the daemon never infers an open session
from a modification time. "Open" on the page means `Live`.

Activity is derived from the transcript tail of a `Live` session; no model is
involved.

- `WaitingOnUser`: an unresolved `tool_approval_requested`, or an `ask` tool
  call with no result. omp writes the approval record for exactly this purpose.
- `Working`: the tail is a user message, a tool result, or an assistant message
  with an unanswered tool call.
- `Idle`: the tail is an assistant message with `stopReason: "stop"`.
- `Unknown`: anything else.

A `NotLive` session is `Closed`, or `Interrupted` when its last `session_exit`
is abnormal or missing after a non-terminal tail. A session with `Unknown`
liveness has `Unknown` activity.

### Model use

The model fills gaps; it never decides a link.

- **Name.** An omp title is kept verbatim so the page matches the terminal and
  the resume picker. The model names only untitled sessions.
- **Summary.** The newest idle recap is used when it postdates the last user
  message. Otherwise the model writes two sentences from a digest: title, first
  prompt, the last five user prompts, the last assistant text, and the titles
  of strongly linked objects, capped at 6,000 characters.
- **Initiatives.** One call takes every in-scope session (id, title, summary,
  repository, strong objects) plus the previous assignment, and returns named
  groups. The previous assignment keeps names stable between runs.

Contract for each call:

- Invocation as verified above, prompt on stdin, at most two concurrent calls.
- The reply is parsed into a typed value. A reply that fails to parse, names an
  unknown session, or assigns a session twice yields `Indeterminate`; the page
  shows the session unclustered or unsummarized. There is no blind retry; the
  call reruns when its input digest next changes.
- Results are cached by input digest and model.
- The model is configurable. The `smol` role resolves to Opus 5.5 at medium
  reasoning in the current config, so the default should be a cheaper explicit
  model.

### Web page

Static assets embedded in the binary; no build step. Cytoscape.js is vendored
at a pinned version with its hash recorded, because its compound nodes map
directly to initiatives and it brings layout, pan, zoom, and hit testing.

- **Graph view.** Sessions and objects as nodes inside initiative containers.
  Session color shows activity; object color shows state (open, merged,
  closed, unresolved). Edge style shows kind.
- **List view.** The same data as a table grouped by initiative. It is the
  phone and keyboard fallback, and likely the daily view.
- **Side panel.** For a session: title, summary, activity, cwd, branch, tty,
  objects grouped by edge kind with links, related sessions with the reason,
  a copy button for `omp --resume <id>`, and a link to the omp-phone page
  (`#session=<id>`) when that service is configured. For an object: title,
  state, link, and its sessions.
- **Filters.** Live only or the recent window; minimum edge strength;
  repository.

`GET /api/graph` returns the whole graph with a version number. `GET
/api/events` is a server-sent event stream that announces a new version; the
page then refetches.

### Interfaces

- `omp-graph serve`: run the daemon.
- `omp-graph dump [--session <id>]`: print the graph as JSON once and exit.
  Tests use it, and an omp session can run it to ask what else relates to its
  own work.
- Flags for roots, window, port, model, and the `omp` and `gh` binaries, plus
  `--no-llm` and `--no-network`.

## Security

- Session transcripts are untrusted input. Model calls run with `--no-tools`,
  so injected text can at worst corrupt a label. The page inserts model output
  as text, and links come only from the deterministic extractor.
- Bind `127.0.0.1` only. Reject requests whose `Host` is not the loopback
  origin, to defeat DNS rebinding. Serve GET only, with no CORS headers and a
  `default-src 'self'` content security policy.
- The API returns titles, summaries, and references, never transcript text.
- `gh` reads its token from the keyring; the daemon never sees or stores it.
- Remote access is out of scope. If wanted later, it goes through Tailscale
  Serve with the same allowlist pattern as omp-phone.

## Verification

Tests drive `omp-graph dump` against synthetic session directories, with `gh`
and `omp` replaced by scripts passed through the binary flags.

- A `gh pr create` call and its result produce a `Created` edge.
- A URL present only in tool output produces `Mentioned` and no session link.
- Two sessions that view one PR are linked by `SharedObject`.
- A rewritten transcript is rescanned; an appended one is scanned from its
  cursor.
- Property: for any split of a transcript into appends, incremental scanning
  yields the same facts as one full scan.
- An unparseable model reply yields `Indeterminate`, not a fabricated name.
- A request with a foreign `Host` header is refused.

## Stages

Each stage is one or more verified commits and is usable on its own.

1. **Deterministic core.** Discover, lease, extract, resolve through `gh`,
   `dump`, and the list view. No model.
2. **Graph view and session links.** Cytoscape page, side panel, filters,
   `SharedObject`, `SameBranch`, `FileOverlap`, `Lineage`, server-sent events.
3. **Model.** Gap summaries, names for untitled sessions, initiatives.
4. **Optional.** An extension with `/graph` (open the page) and `/link <url>`
   (append a namespaced `custom` entry that the daemon reads as `Pinned`); a
   Slack resolver behind a token; Home Manager module and launchd agent.

## Risks

- **Format drift.** The reader depends on omp's session format, pinned at
  19.1.0 in `pins/omp.json`. It parses only documented fields, skips unknown
  entry types, and marks newer header versions `Unsupported`.
- **Lease coverage.** Only a session that has written holds a lease. A freshly
  opened session with no turn is invisible until its first reply.
- **Graph clutter.** Hidden `Mentioned` edges, initiative containers, and the
  list view are the mitigations. If the graph still reads poorly at real scale,
  the list view becomes the default.
- **Model cost.** Bounded by digest caching and the gap-only rule.

## Open decisions

1. **Slack.** Recognize pasted permalinks only (default), or add a token-backed
   resolver for thread titles? A resolver that needs work credentials belongs
   outside this repository.
2. **Scope.** Live sessions plus a 7-day window (default), or live only?
3. **Model.** Which model for summaries and clustering, given that `smol` is
   Opus 5.5?
4. **Legacy pi archive.** Leave `~/.pi/agent/sessions` out (default), or index
   it as an extra root? It can never show as open, and the model would have to
   name every session in it.

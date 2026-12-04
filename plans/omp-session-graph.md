# OMP Session Graph Design

Status: **Design settled 2026-12-04. Implementation has not started.**

Proposal date: 2026-12-04.

## Goal

Show every open pi/omp session on this machine as one web page: what each
session is, which pull requests, issues, comments, and Slack threads it relates
to, and which sessions relate to each other. Every related object carries a
short label, links to its source when one exists, and opens to its full
metadata and original data.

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

## Decisions

Settled with the user on 2026-12-04.

1. **Slack threads are inferred.** A thread is recognized from a permalink or
   from pasted Slack content. There is no Slack API resolver. Any object whose
   identity or title a model produced carries `inferred: true`, and the page
   marks it.
2. **Every related object has a label of at most 50 characters** and opens to
   a detail view with all metadata and the original data.
3. **The graph shows live sessions only.** Sessions from the last 7 days sit in
   a fold-down that loads when opened.
4. **Model calls use Opus 5.5 at low reasoning.**
5. **The legacy `~/.pi` archive is indexed** as a second session root.

## Findings that shape the design

Measured on this machine on 2026-12-04 against omp 19.1.0.

- **Liveness is one cheap call.** `omp session lease --json -- <id>...` reports
  which sessions a running omp owns without claiming them. All 270 top-level
  ids took 71 ms and returned five held. One held session was last written
  more than two days earlier, so a modification-time cutoff would hide live
  sessions. The daemon must not `flock` the sidecar files in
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
- **No Slack permalink or pasted Slack thread exists in these sessions**, and
  no Slack MCP server is configured. The Slack rules below are therefore
  untested against real input.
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
  --no-title --model anthropic/claude-opus-5-5:low` with the prompt on stdin
  returned JSON in 2.3 s and created no session file.

## Architecture

```text
~/.omp/agent/sessions/**.jsonl   history.db   omp session lease   git, gh
~/.pi/agent/sessions/**.jsonl        |               |               |
            |                        |               |               |
            v                        v               v               v
   +------------------------------- omp-graph serve ----------------------+
   | discover -> extract -> resolve -> infer -> relate -> summarize        |
   |      |          |          |         |        |          |            |
   |      +----------+----------+---------+--------+----------+-> graph.db |
   |                                                       (sole writer)   |
   |  /api/graph  /api/history  /api/objects  /api/evidence  /api/events   |
   +--------------------------------------------------------------------- +
            ^                                              |
   browser on 127.0.0.1                    omp -p (summaries, clusters, Slack)
```

`graph.db` lives in `$XDG_STATE_HOME/omp-graph/` (mode 0700). The daemon is its
only writer. Nothing under `~/.omp` or `~/.pi` is ever written.

### Scope

- **Graph.** Live sessions only. The daemon extracts, resolves, infers,
  relates, and summarizes these continuously.
- **History.** Sessions that are not live and were modified in the last 7
  days. The page fetches them when the fold-down opens. The daemon keeps the
  facts it gathered while a session was live; a session it never scanned is
  scanned on that first request. History makes no model calls: a row shows the
  omp title, or else the first line of the first prompt, with the stored
  summary or newest recap when one exists.
- **Roots.** `~/.omp/agent/sessions` and, when present,
  `~/.pi/agent/sessions`. Sessions in the pi archive have no lease, so they
  can appear only in history. None of its 85 files is recent enough today.

### Stages

1. **Discover.** Poll the session roots every 5 s: list buckets, stat files,
   read the title slot and header of new files. Query the lease for every
   known omp id. Map terminal breadcrumbs to sessions for the tty label.
2. **Extract.** Scan each live transcript and its nested subagent transcripts
   (excluding `__advisor*.jsonl`), attributing facts to the root session. Scans
   are incremental: the cursor stores device, inode, byte offset, and a hash of
   the 4 KiB before the offset. A mismatch means the file was rewritten and
   triggers a full rescan. Unknown entry types are skipped. A header `version`
   above 3 marks the session `Unsupported`: it is listed by title with no
   extracted facts.
3. **Resolve.** Fetch title, state, and author for GitHub objects through one
   batched `gh api graphql` call, cached with a TTL. The raw response is kept
   as the object's source record.
4. **Infer.** Ask the model about Slack candidates: a title for a permalink
   thread, and whether pasted text is a Slack thread.
5. **Relate.** Derive session-to-session edges from the stored facts.
6. **Summarize.** Fill naming and summary gaps, then cluster live sessions into
   named initiatives. Both run only when their input digest changes.

### Graph model

Nodes:

- **Session**: id, root (the session store it came from), profile, cwd,
  repository, title, summary, liveness, activity, tty, subagent count, created,
  modified.
- **Object**: kind (`PullRequest`, `Issue`, `Commit`, `SlackThread`), identity,
  title, label, URL when anchored, state, `inferred`.
- **Initiative**: a named group of sessions. Rendered as a container.

A GitHub comment or review anchor and a Slack reply are evidence on the edge to
their parent PR or thread, not nodes. The edge keeps the anchor URLs so the
detail view links to the exact comment.

#### Object identity, title, and the `inferred` flag

An object's identity is one of:

- `Anchored { key }`: taken from a URL or a command result. GitHub keys are
  `owner/repo#number`. A Slack key is workspace, channel, and thread timestamp.
- `Inferred { fingerprint }`: reconstructed from pasted content. It has no URL.

An object's title is one of:

- `Source`: read from the source system (GitHub through `gh`).
- `Inferred`: written by the model from session text.
- `Fallback`: built from the key, such as `owner/repo#412` or
  `Slack C0123ABCD · 12 Mar 10:42`.

`inferred` is true when the identity or the title is `Inferred`. The API also
lists which of the two was inferred, and the detail view states it. The model
never produces a URL or an anchored key.

Every object has a `label` of at most 50 characters, with the ellipsis counted
and no grapheme cluster split. A `Source` title is cut to fit after its number
(`#412 Fix lease probe for moved…`). An `Inferred` title is requested at 50
characters and cut if the model exceeds it.

#### Slack threads

- **Permalink.** `https://<workspace>.slack.com/archives/<channel>/p<ts>` is
  anchored. With a `thread_ts` parameter the link is a reply: the object is the
  parent thread and the reply URL is an anchor on the edge. The title is
  inferred from the user message that holds the link; without usable context
  the title stays `Fallback` and `inferred` stays false.
- **Pasted content.** A user message is a candidate when at least two of its
  lines carry a time-of-day token. The model answers whether it holds a Slack
  thread and, if so, returns the line range, a title, the participants, and
  the channel when stated. A positive answer creates an `Inferred` object.
- **Paste beside a link.** A paste in the same user message as exactly one
  Slack permalink attaches to that anchored object as its original data. It
  does not create a second object.
- **Merging.** The fingerprint is the set of SHA-256 hashes of the normalized
  lines of at least 20 characters inside the range. Two inferred threads are
  one object when they share at least three line hashes or their Jaccard index
  is at least 0.5. Merging is deterministic; the model never merges objects.

#### Edges

Session-to-object edge kinds, strongest first:

| Kind | Evidence |
| --- | --- |
| `Pinned` | The user linked it with `/link` (stage 4 extension) |
| `Created` | Result of `gh pr create` or `gh issue create` |
| `Branch` | The PR whose head is the branch checked out in a live session's cwd |
| `Acted` | `gh pr merge`, `close`, `comment`, `review`, `edit`, or a non-GET `gh api` call |
| `Pasted` | A URL or pasted thread content in a user message |
| `Viewed` | `gh pr view`, `diff`, `checks`; a `pr://` or `issue://` read |
| `Mentioned` | The URL appears anywhere else |

Each edge records every sighting: transcript file, entry id, byte offset,
time, and kind. `Mentioned` edges are hidden by default and never produce
session-to-session edges.

Session-to-session edge kinds:

| Kind | Rule |
| --- | --- |
| `Lineage` | `parentSession` or `continuationOf` in the header (directed) |
| `SharedObject` | Both sessions hold a `Viewed`-or-stronger edge to one object |
| `SameBranch` | Same repository and branch observed while live |
| `FileOverlap` | Jaccard index of files written by `edit`/`write` is at least 0.3, with at least two shared files |
| `Initiative` | Same model-assigned cluster |

A `SharedObject` edge through an object with an inferred identity is itself
marked inferred. The branch is sampled with `git -C <cwd> rev-parse
--abbrev-ref HEAD` while a session is live. A session never observed live has
an unknown branch.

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

### Original data

`graph.db` stores where each sighting lives, not its text. The detail view
reads the transcript when asked:

- `GET /api/objects/{id}` returns the metadata, the source record, and each
  sighting with an excerpt of at most 4 KiB around the match.
- `GET /api/evidence/{session}/{entry}` returns the whole entry, capped at
  256 KiB with an explicit `truncated` flag.
- An entry that a transcript rewrite removed is reported as
  `EvidenceUnavailable`. The object and its edge remain.

For an inferred Slack thread, the original data is the pasted text itself.

### Model use

The model writes names, summaries, and clusters, and it infers Slack threads.
It never produces a URL, an anchored key, or a merge. Everything it contributes
to an object sets `inferred`.

- **Name.** An omp title is kept verbatim so the page matches the terminal and
  the resume picker. The model names only untitled live sessions.
- **Summary.** The newest idle recap is used when it postdates the last user
  message. Otherwise the model writes two sentences from a digest: title, first
  prompt, the last five user prompts, the last assistant text, and the labels
  of strongly linked objects, capped at 6,000 characters.
- **Initiatives.** One call takes every live session (id, title, summary,
  repository, strong objects) plus the previous assignment, and returns named
  groups. The previous assignment keeps names stable between runs.
- **Slack.** One call per candidate user message, as described above.

Contract for each call:

- `omp -p` with the flags verified above and `--model
  anthropic/claude-opus-5-5:low`, prompt on stdin, at most two concurrent
  calls. The model is a flag.
- The reply is parsed into a typed value. A reply that fails to parse, names an
  unknown session, assigns a session twice, or returns a line range outside
  the message yields `Indeterminate`: the session shows unclustered or
  unsummarized, and no object is created. There is no blind retry; the call
  reruns when its input digest next changes.
- Results are cached by input digest and model.

### Web page

Static assets embedded in the binary; no build step. Cytoscape.js is vendored
at a pinned version with its hash recorded, because its compound nodes map
directly to initiatives and it brings layout, pan, zoom, and hit testing.

- **Graph view.** Live sessions and their objects as nodes inside initiative
  containers. Session color shows activity; object color shows state (open,
  merged, closed, unknown). Edge style shows kind. Each object node shows its
  label. An inferred object or edge has a dashed outline and an `inferred` tag.
- **List view.** The same data as a table grouped by initiative. It is the
  phone and keyboard fallback, and likely the daily view.
- **History fold-down.** A collapsed row, `Last 7 days · N sessions`, below
  the live sessions. Opening it fetches `GET /api/history` once. Its rows open
  the same session panel; they are not drawn in the graph.
- **Session panel.** Title, summary, activity, cwd, branch, tty, objects
  grouped by edge kind, related sessions with the reason, a copy button for
  `omp --resume <id>`, and a link to the omp-phone page (`#session=<id>`) when
  that service is configured.
- **Object detail.** Opened by clicking any object, in the graph, the list, or
  a session panel. It shows every metadata field (kind, identity, URL, state,
  author, times, title origin, `inferred` and what was inferred, the model
  used), the source record, the linked sessions, and each sighting's excerpt
  with a control that loads the whole entry.
- **Filters.** Minimum edge strength; repository.

`GET /api/graph` returns the live graph with a version number and the history
count. `GET /api/events` is a server-sent event stream that announces a new
version; the page then refetches.

### Interfaces

- `omp-graph serve`: run the daemon.
- `omp-graph dump [--session <id>] [--history]`: print the graph as JSON once
  and exit. Tests use it, and an omp session can run it to ask what else
  relates to its own work.
- Flags for roots, history window, port, model, and the `omp` and `gh`
  binaries, plus `--no-llm` and `--no-network`.

## Security

- Session transcripts are untrusted input. Model calls run with `--no-tools`,
  so injected text can at worst corrupt a label or fabricate an object that is
  marked inferred. The page inserts model output and excerpts as text, and
  links come only from the deterministic extractor.
- The object and evidence endpoints return transcript text, which can hold
  secrets. Bind `127.0.0.1` only. Reject a request whose `Host` is not the
  loopback origin, to defeat DNS rebinding, and one whose `Sec-Fetch-Site` is
  neither `same-origin` nor `none`. Serve GET only, with no CORS headers and a
  `default-src 'self'` content security policy.
- `graph.db` holds titles, summaries, source records, and line hashes, but no
  transcript text.
- `gh` reads its token from the keyring; the daemon never sees or stores it.
- Remote access is out of scope. Because the page serves transcript text, any
  later exposure through Tailscale Serve needs the full omp-phone
  authentication pattern, not only an allowlist.

## Verification

Tests drive `omp-graph dump` and the HTTP API against synthetic session
directories, with `gh` and `omp` replaced by scripts passed through the binary
flags.

- A `gh pr create` call and its result produce a `Created` edge.
- A URL present only in tool output produces `Mentioned` and no session link.
- Two sessions that view one PR are linked by `SharedObject`.
- A Slack reply permalink yields its parent thread with the reply as an anchor.
- A paste the model accepts yields an object with `inferred: true`; a paste
  beside one permalink yields no second object; an invalid model reply yields
  no object.
- Two sessions with overlapping pastes share one inferred object.
- Property: every label has at most 50 characters for any title.
- The graph holds only live sessions; history holds only sessions that are not
  live and fall inside the window.
- A sighting whose entry was rewritten away reports `EvidenceUnavailable`.
- A rewritten transcript is rescanned; an appended one is scanned from its
  cursor.
- Property: for any split of a transcript into appends, incremental scanning
  yields the same facts as one full scan.
- An unparseable model reply yields `Indeterminate`, not a fabricated name.
- A request with a foreign `Host` or a cross-site `Sec-Fetch-Site` is refused.

## Stages

Each stage is one or more verified commits and is usable on its own.

1. **Deterministic core.** Discover, lease, extract, resolve through `gh`,
   Slack permalinks, labels, `dump`, the live list view, and object detail with
   evidence. No model.
2. **Graph view, history, and session links.** Cytoscape page, session panel,
   filters, history fold-down, `SharedObject`, `SameBranch`, `FileOverlap`,
   `Lineage`, server-sent events.
3. **Model.** Gap summaries, names for untitled sessions, initiatives, and
   Slack inference from pastes and link context.
4. **Optional.** An extension with `/graph` (open the page) and `/link <url>`
   (append a namespaced `custom` entry that the daemon reads as `Pinned`);
   Home Manager module and launchd agent.

## Risks

- **Slack rules are untested.** No Slack link or paste exists on this machine.
  The candidate gate, the prompt, and the merge thresholds need real pastes
  before stage 3 is trusted.
- **Format drift.** The reader depends on omp's session format, pinned at
  19.1.0 in `pins/omp.json`. It parses only documented fields, skips unknown
  entry types, and marks newer header versions `Unsupported`.
- **Lease coverage.** Only a session that has written holds a lease. A freshly
  opened session with no turn is invisible until its first reply.
- **Graph clutter.** Hidden `Mentioned` edges, initiative containers, and the
  list view are the mitigations. If the graph still reads poorly at real scale,
  the list view becomes the default.
- **Model cost.** Bounded by digest caching, the gap-only rule, the candidate
  gate for Slack, and the absence of model calls for history.

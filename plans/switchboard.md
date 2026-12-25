# Switchboard Design

Status: **v0.1–v0.3 built through Phase 11; see [v0.2 & v0.3 Design](#v02-design) below.**

The code is in [`projects/switchboard`](../projects/switchboard). The first
half of this document records the v0.1 build; the second half
specifies v0.2.

## Goal

Display every open omp session on this machine in a single web interface:
what each session is doing, which pull requests, issues, commits, and Slack
threads it touches, and how sessions relate to one another. Every related
object has a label of at most 50 characters, links to its source when
available, and opens to its full metadata and source evidence.

## Shape

`switchboard` is a Rust daemon. It reads session transcripts from disk without
modifying them and serves an embedded web interface at
`http://switchboard.localhost:8788`. It calls `omp -p` for background tasks
that require a model. Home Manager installs it from a Nix derivation and
starts it at login. A small omp extension runs inside each interactive omp
session because that is the only way to send input into a running terminal
session.

Reasons for a daemon, in order of weight:

1. **Every input is already on disk and documented.** Session JSONL, the title
   slot, idle recaps, ownership leases, and terminal breadcrumbs are specified
   in omp's `session.md`. Reading from disk requires no cooperation from
   running sessions, so it covers sessions started before Switchboard was
   installed.
2. **A web interface requires one owning process.** An extension runs once per
   session, so no single session can own the HTTP port.
3. **A skill is the wrong tool.** A skill would consume a full agent turn to
   rebuild the graph on each refresh. Skills can still query the graph through
   `switchboard dump` or the HTTP API.

Switchboard is separate from `omp-phone`. `omp-phone` tracks only connected
live sessions and serves other devices behind WebAuthn. Switchboard indexes
every session from disk, queries GitHub, and binds only to loopback.

## Decisions

Settled with the user on 2026-12-04.

1. **Slack threads are inferred** from permalinks or pasted Slack text. There
   is no Slack API resolver. Any object whose identity or title was generated
   by a model carries `inferred: true` and is marked in the UI.
2. **Every related object has a label of at most 50 characters** and opens to
   a detail view with full metadata and source evidence.
3. **The main graph shows live sessions only.** Sessions closed within the
   last 7 days appear in a collapsible History section loaded on demand.
4. **Model calls use Opus 5.5 at low reasoning** (updated to Opus 5.6 in later
   phases).
5. **The legacy `~/.pi` archive is indexed** as a second session root.
6. **The service is named `switchboard`** and served at
   `switchboard.localhost`.
7. **The v0.1 graph is server-rendered two-column SVG**, with no JavaScript
   graph library and no zoom.
8. **State is stored in a local Turso database.**
9. **Home Manager starts the daemon at login.**
10. **Sessions open to their conversation and accept replies from the web UI**
    (2026-12-04). This requires the omp extension and sign-in authentication. A
    button to focus the session's WezTerm pane was considered and dropped.

## Findings that shape the design

Measured on this machine on 2026-12-04 against omp 19.1.0.

- **Liveness checks are fast.** `omp session lease --json -- <id>...` reports
  which sessions a running omp process owns without claiming them. Checking
  all 270 top-level IDs took 71 ms and returned five held sessions. One held
  session had not been written to for more than two days, so a
  modification-time cutoff would miss live sessions. The daemon must not call
  `flock` on the sidecar files in `~/.omp/run/session-owners`, because holding
  that lock causes a concurrent omp writer to fork its session.
- **A held session cannot be joined, only forked.** If a second omp process
  resumes a held session over ACP (`session/resume` or `session/load`), it
  receives no error. On its first write, omp moves it to a new session file
  with `parentSession` set while continuing to answer under the old ID; the
  held file remains untouched. Calling `session/fork` on a held session
  returns the ID of the new fork. Forking a 23 MB session open in a terminal
  also left an unheld copy behind.
- **omp already stores titles and recaps in transcripts.** Current files begin
  with a fixed 256-byte title slot, and each idle recap appears in the
  transcript as a `model_usage` entry with purpose `recap`. The daemon
  therefore never opens omp's `history.db`.
- **URL text alone is a weak relationship signal.** Across the 120 newest
  sessions, there were 206 distinct (session, PR or issue) pairs; 186 appeared
  only in tool output, and two sessions contained 34 and 102 references.
  Provenance must grade every link.
- **`gh` calls carry intent.** The URL of a created PR appears in the *result*
  of `gh pr create`, so the extractor pairs each tool call with its result.
- **No Slack permalink or pasted Slack thread existed in these sessions.**
  Slack inference rules remain untested against real input.
- **Lineage headers are rare.** None of the 120 newest session headers
  included `parentSession`.
- **Related sessions share files, but Jaccard similarity misses them.** Pairs
  working in the same area shared 8 to 13 written files: 35 to 40% of the
  smaller session's writes, but at most 17% of the union, because one session
  is typically much larger.
- **Subagents do substantial work.** 2,012 nested subagent transcripts sat
  under 270 top-level sessions. Their references are attributed to the root
  session.
- **`pi` on this machine is omp.** The `pi` binary is a symlink to `omp`, so a
  session started as `pi` is an omp session with a lease.
  `~/.pi/agent/sessions` is a legacy archive of 85 files (none modified since
  June) with the same v3 entry shapes but no title slot, recaps, or lease.
- **Headless model calls leave no session artifacts.** Running `omp -p
  --no-session --no-tools --no-extensions --no-skills --no-rules
  --no-context-files --no-title --model anthropic/claude-opus-5-5:low` with
  the prompt on stdin creates no session file. One summary call took about
  7 s.
- **omp's advisor also runs on headless calls.** When `advisor.enabled` is set
  in the user's omp config, a second model reviews each `omp -p` turn before
  the process exits, and its notes can trigger a second turn. That added at
  least 3 s of latency and a second model call per request. Because no CLI
  flag disables the advisor, the daemon passes `--config` with an overlay file
  (`omp-model.yml` in the state directory) that turns it off. Review
  suggestions dropped from 6.6 s to 2.9 s.
- **Smaller models suggest faster but fail formatting more often.** Measured
  on 2026-12-06 through the daemon with the advisor disabled, on a sandbox
  repository with six changed files and five sessions:
  `anthropic/claude-opus-5-5:low` responded in 2.9 s (median of 5) and
  `anthropic/claude-haiku-5-5:off` in 2.1 s. Three of Haiku's 111 replies were
  not valid JSON (producing no suggestions), compared to 0 of Opus's 19. In
  manual review, 3 of Haiku's 57 suggestions had a plan that contradicted
  their description, compared to 1 of Opus's 30. With thinking enabled, Haiku
  was no faster: 3.4 s for 5.5 at `low`, and about 14 s for 4.5 at `minimal`.
  Suggestions therefore default to the main model (`--model`) unless
  `suggestModel` overrides it.
- **Turso locks its database file per process.** Only one switchboard process
  can open a state directory directly at a time.

## Architecture

```text
~/.omp/agent/sessions/**.jsonl      omp session lease      git      gh
~/.pi/agent/sessions/**.jsonl              |                |        |
            |                              |                |        |
            v                              v                v        v
   +------------------------------ switchboard serve ---------------------+
   | discover -> scan -> infer Slack -> resolve -> narrate -> relate       |
   |                                                                       |
   |   switchboard.db (Turso): transcript facts, lookups, branches,        |
   |                           model replies                               |
   |                                                                       |
   |   /  /graph.svg  /api/graph  /api/history  /api/objects/{id}          |
   |   /api/objects/{id}/sightings/{n}  /api/events                        |
   +----------------------------------------------------------------------+
            ^                                              |
   browser on loopback                     omp -p (names, summaries,
                                           initiatives, Slack inference)
```

One task owns the engine and the database. It rebuilds the graph every 5 s and
after each model response, then publishes the updated snapshot to the HTTP
handlers. The daemon never writes under `~/.omp` or `~/.pi`.

### Scope

- **Graph.** Live sessions only.
- **History.** Non-live sessions modified within the last 7 days
  (`--history-days`). Loaded on demand when the UI opens History. History
  never triggers model calls; it reuses cached replies.
- **Roots.** `~/.omp/agent`, each `~/.omp/profiles/*/agent`, and the legacy
  `~/.pi/agent`. The legacy pi archive has no leases, so its sessions appear
  only in History (and none are currently within the 7-day window).

### Transcript scan

Each transcript is scanned incrementally. The stored cursor records device,
inode, byte offset, and a hash of the 4 KiB preceding the offset; a mismatch
indicates a rewrite and triggers a full rescan. An incomplete trailing line
(without a newline) waits for the next scan. Unknown entry types are skipped.
A header `version` above 3 marks the session unsupported: it appears by title
with no extracted facts. Extracted facts are versioned by extraction rules so
a rule change triggers a one-time rescan.

Subagent transcripts under the session's artifact directory are also scanned
and attributed to the parent session. Advisor transcripts are excluded.

### Objects

An object has one of two identity types:

- **Anchored**: derived from a URL or command output. GitHub keys use
  `owner/repo#number` (because GitHub redirects between `/pull/N` and
  `/issues/N`, one key covers both until resolved) and `owner/repo@sha`. Slack
  keys use workspace, channel, and thread timestamp.
- **Inferred**: a Slack thread identified only from pasted text. It has a
  content fingerprint and no URL.

An object's title comes from the source system (GitHub via `gh`), from a
model, or from the raw key (such as `owner/repo#412` or
`Slack C0123ABCD · 12 Mar 10:42`). `inferred` is true whenever a model
produced the identity or title, and the detail view specifies which. A model
never generates a URL, an anchored key, or an object merge.

GitHub comment or review anchors and Slack replies are stored as evidence on
the edge to their parent object rather than as separate nodes; the edge
preserves the anchor URLs.

GitHub lookups run only for objects linked at `viewed` strength or stronger.
Open objects refresh after 10 minutes; closed or merged objects refresh after
one day.

### Edges from a session to an object

Ordered from strongest to weakest:

| Kind | Evidence |
| --- | --- |
| `created` | Result of `gh pr create` or `gh issue create` |
| `branch` | The PR whose head matches the checked-out branch in the session directory, if it is open or updated after the session started (branch names can be reused) |
| `acted` | `gh pr merge`, `close`, `comment`, `review`, `edit`, or a `gh api` call that sends a request body |
| `pasted` | A URL or pasted thread text in a user message |
| `viewed` | `gh pr view`, `diff`, `checks`; a `pr://` or `issue://` read |
| `mentioned` | The URL appears anywhere else |

Rules for parsing `gh` commands, derived from real session transcripts:

- The target is the first non-flag argument that is a number or URL. Boolean
  flags such as `--squash` take no value; any unknown long flag is assumed to
  take a value so `--limit 5` is not mistaken for a PR number.
- A command without a numeric or URL target (for example, a branch name, shell
  variable, or omitted argument) takes the first PR or issue URL from its
  result.
- A successful call containing `gh pr create` grades every newly printed PR
  URL as `created`. Loops can open multiple PRs, while PRs already present in
  the transcript are not treated as newly created.
- A failed `gh pr create` that prints an existing PR URL is graded `viewed`.
- Scripts passed to `sh -c` are parsed as commands; text quoted for other
  programs is not.
- `acted` records the attempt. Because individual command exit codes inside a
  compound script cannot always be separated, a rejected merge still counts as
  `acted`.
- Issue or PR number 0 is ignored (`pr://0` appeared in a real session).

Because a user message in a subagent transcript is the parent agent's task
prompt, references inside it are graded `mentioned` rather than `pasted`. Each
edge records a hit count and up to 20 sightings per transcript (entry ID, byte
offset, timestamp, and matched text). `mentioned` edges are hidden by default
and never relate two sessions.

Evidence strength shows how a session touched an object, not whether the
session is primarily about that object: a session implementing one pull
request often inspects several others. Each edge therefore includes a `main`
flag indicating primary focus. Pinned objects are always primary. For other
objects, the model chooses primary objects (see Model use) from edges graded
`viewed` or stronger, plus up to six `mentioned` objects that appear at least
three times in the session's own repository. Agents working on a PR purely
through git never invoke `gh`, so they only mention the PR; mentions from
other repositories are treated as reference material. Before the first model
selection (or if the reply is invalid), Switchboard marks up to three objects
with the strongest evidence as primary (breaking ties by hit count) and never
promotes `mentioned` objects. While a re-query runs after links change, the
previous selection remains active for still-present objects so tags do not
flicker. Sessions without a known repository receive no `mentioned`
candidates. Only primary objects appear as session tags and in workstream
summaries; all edges remain visible under Details, in the topology graph, and
in session relations.

Across 70 days of real transcripts, these rules produced 48 `created`, 7
`acted`, 8 `viewed`, 3 `pasted`, and 572 `mentioned` edges across 165
sessions, linking 57 sessions to at least one other session.

### Relations between sessions

| Kind | Rule |
| --- | --- |
| `lineage` | `parentSession` or `continuationOf` in the header references the other session |
| `sharedObject` | Both sessions link the same object at `viewed` strength or stronger |
| `sameBranch` | Same repository and branch, excluding `main`, `master`, and detached `HEAD` |
| `fileOverlap` | At least three written files in common covering at least 30% of the smaller session's writes. Housekeeping files (`README.md`, `flake.nix`, manifests, lock files) are excluded; on real sessions they caused 40% of overlap pairs |
| `initiative` | The model grouped both sessions into the same named initiative |

The branch is sampled with `git rev-parse --abbrev-ref HEAD` while a session
is live and cached afterward.

### Liveness and activity

Liveness is `live` (lease held), `notLive` (lease checked and not held), or
`unknown` (the root has no lease mechanism, or the lease query failed, in
which case the UI displays the error). The daemon never infers liveness from
file modification time.

Activity is derived directly from the transcript tail without a model:

- `waitingOnUser`: an unresolved `tool_approval_requested` entry, or an `ask`
  tool call with no result.
- `working`: the tail ends with a user message, a tool result, or an
  unfinished tool call.
- `idle`: the tail ends with a completed or aborted assistant message.
- `closed` or `interrupted`: for non-live sessions, determined from the
  `session_exit` record and whether the tail stopped mid-turn.

### Original data

The database stores sighting locations rather than transcript text. On demand,
the detail view reads the transcript and returns either a 4 KiB excerpt around
the match or the full entry up to 256 KiB. If a transcript rewrite removed the
entry, the endpoint returns `410` (`evidenceUnavailable`) while keeping the
object and edge. For an inferred Slack thread, the original data is the pasted
user message.

### Stored state

In v0.1 the database was a four-table cache that could be regenerated
completely. Later phases add user-authored state tables (`pinned_edges`,
`muted_overlaps`, `watches`) that cannot be regenerated.

| Table | Key | Stores |
|---|---|---|
| `transcripts` | file path | extracted transcript facts and extraction rules version |
| `objects` | object identity | cached GitHub record or lookup failure reason |
| `branches` | session ID | last observed branch for the session |
| `model_replies` | question digest | raw model response and task identifier |

Each row tracks pruning timestamps in Unix seconds: `created_at`,
`refreshed_at` (last content update; `fetched_at` on `objects`), and `used_at`
(last build that read the row, updated at most once per day). `transcripts`
and `model_replies` also store `session_id` when scoped to a single session;
multi-session replies and shared `objects` leave it null. Rows created before
these columns existed have a null `created_at` and are marked used on upgrade.

Once a day, and on the first refresh after startup, the daemon prunes:

- rows unused for 30 days beyond the history window;
- transcript rows whose underlying file no longer exists;
- branch rows and model replies belonging to deleted sessions, so derived
  model text is removed with its session.

A session is treated as deleted only with positive evidence: a previously
scanned transcript file is missing on disk and the session is absent from the
discovered set. Mere absence from discovery is insufficient because an
unreadable directory returns an empty listing, and stat errors are not treated
as deletions. Legacy rows without a `session_id` age out via the unused-row
TTL.

### Model use

Graph builds never block on model calls. Each build uses cached replies and
queues unanswered prompts; at most two model calls run concurrently, and each
completed reply triggers a rebuild.

- **Name.** Existing omp titles are preserved verbatim. The model titles only
  untitled sessions.
- **Summary.** An idle recap newer than the latest user message is used as is.
  Otherwise, the model writes a summary from the title, first prompt, last
  five prompts, latest assistant text, and strongly linked object labels.
- **Initiatives.** A single prompt takes all live sessions and the previous
  grouping and returns named groups of two or more sessions.
- **Main objects.** For any session with two or more candidate objects, the
  model selects up to three primary objects (or none). The prompt lists up to
  twelve candidates with kind, title, state, evidence, and hit count alongside
  the session's title, first prompt, and last five prompts. Candidates use
  short IDs (`o1`, `o2`) rather than bare indices because numeric prompts
  caused models to return PR numbers instead. The cache digest includes the
  first prompt and each candidate's key and evidence, so it re-runs when links
  change rather than on every turn. On two real sessions, the model selected
  the two `mentioned` PRs one session was rebasing and the three PRs in the
  stack the other was writing, while excluding four PRs it had only inspected.
- **Slack title.** Inferred for a linked Slack thread from the surrounding
  user message.
- **Slack thread.** For user messages containing at least two timestamped
  lines, the model checks whether the message contains a pasted thread and, if
  so, extracts its title, participants, channel, and line range.

Rules:

- Every prompt is keyed by a digest of the model identifier and its deciding
  inputs. Replies are cached under that digest regardless of validity so the
  same prompt does not repeat until inputs change.
- Every reply is parsed into a typed structure. Replies that fail parsing,
  reference unknown sessions, assign a session twice, select unoffered
  objects, or return out-of-bounds line ranges are discarded: the session
  stays untitled or ungrouped, primary objects fall back to strongest
  evidence, and no inferred object is created.
- Transport or execution failures are not cached; instead, model calls pause
  for five minutes.
- A pasted thread in the same message as a single Slack URL attaches to that
  linked thread instead of creating a duplicate object.
- Two pasted threads merge into one when they share at least three identifying
  lines or half of all identifying lines. Lines are normalized, and lines
  shorter than 20 characters are ignored unless the paste contains no longer
  lines.

### Web page

Static assets are embedded in the binary. The v0.1 page organizes sessions
hierarchically: repository or folder, session, and linked objects.

- **Map.** The server renders an SVG map. Each repository (or standalone
  folder) is a box titled with the repository, folder, and branch. Sessions
  appear as rows showing activity status and terminal. Objects appear on the
  right, ordered by the mean vertical position of their linked sessions. Edge
  color and dash style indicate evidence kind; arcs on the left connect
  related sessions, including cross-folder initiatives. A legend above the map
  explains the status dots and edge styles.
- **Detail panel.** Shows the selected item, or the first open session by
  default: summary, working directory, linked objects grouped under plain
  headings, and related sessions. `mentioned` links start collapsed.
- **Labels.** The UI displays "looked at", "changed", and "you pasted" for
  `viewed`, `acted`, and `pasted` links, and labels the filter "Links shown".
- **Narrow screens.** Below 900 px, the SVG map is hidden and sessions render
  as cards grouped by folder. History always renders as cards.
- **Conversation.** Selecting a session opens its conversation with a reply
  box below it. Details move to a second tab, and "Only this session" hides
  the map. On narrow viewports, opening a session scrolls to the conversation.

About 1,000 lines of plain JavaScript handle selection, filters, History,
conversations, and live updates via server-sent events. An earlier prototype
rendered an unlabeled diagram above a duplicate session list and was difficult
to scan.

### Conversation and replies

- **Reading.** `GET /api/sessions/{id}/conversation` scans the transcript
  backward and follows parent IDs from the final entry so abandoned branches
  are excluded and long sessions only parse requested turns. Because omp
  appends side-call `model_usage` records (such as titles or task labels) to
  the entry that triggered them, the last line does not always extend the
  active tip: across 150 recent transcripts, the last line pointed to an older
  entry 141 times in 59 files. The reader therefore skips `model_usage`
  records that do not advance the tip. An assistant turn spans everything up
  to the next user message; the API returns its latest 60 steps (with
  truncated tool outputs) and omits thinking blocks. This works for both live
  and closed sessions.
- **Memory.** The reader indexes backward in 1 MiB chunks, storing only each
  entry's ID, parent ID, and role, and parses full JSON only for entries on
  the returned path; entries over 8 MiB display their byte size instead.
  Measured on 2026-12-11 on a fresh daemon scanning a 20 MB transcript to its
  start (using an unknown `before` cursor): one request raised peak RSS from
  13 MB to 69 MB before this change, versus 11 MB to 15 MB after; 32
  concurrent requests peaked at 859 MB before versus 47 MB after with
  identical output. At most four transcript reads execute concurrently because
  canceled HTTP reads still finish scanning on disk, and the browser aborts
  in-flight requests when switching sessions. Transcript lines, agent frames,
  and subprocess outputs are capped at 32 MiB, 64 MiB, and 64 MiB
  respectively.
- **Replying.** omp has no external API for injecting messages into a running
  terminal session. The extension connects each interactive session to a Unix
  socket in the state directory and exchanges newline-delimited JSON: `hello
  {session, working, model, thinking, modes}`, `catalog {commands,
  magicWords}`, `partial {text}`, `changed`, and `result` from extension to
  daemon; `command` (prompt, abort, or a control; see Phase 10) and `ping`
  from daemon to extension. Messages sent during an active turn queue as
  follow-ups.
- **Outcomes.** The daemon waits up to 10 s for the session's response: `204`
  delivered, `409` no connected terminal (nothing sent), `502` refused by the
  session (with reason), `504` outcome unknown. Unknown covers any sent
  command that never returned an acknowledgement due to timeout or socket
  disconnect; the session may still have executed it. The daemon never retries
  automatically. The UI reports the unknown outcome (including client-side
  request failures) and allows manual retry: each message carries a
  client-generated ID reused on retry, and the extension deduplicates against
  the last 64 IDs for the lifetime of the omp process.
- **Live text.** omp writes messages to the transcript only when complete.
  In-progress output streams from the extension (the last 8,000 characters,
  four times per second) and displays below the committed turns until the
  transcript catches up.
- **Limits.** Sessions started before the extension was installed can be read
  but cannot receive messages until restarted. Sessions with no messages yet
  have no transcript file and are not listed.

### Interfaces

- `switchboard serve [--port] [--poll-seconds]`.
- `switchboard dump [--session <id>] [--history]`: print the graph as JSON
  once, completing pending model calls before printing.
- `switchboard login-url [--port]`: print the browser sign-in URL.
- CLI flags configure the state directory, session roots, history window,
  model, and paths to `omp`, `gh`, and `git`, plus `--no-llm` and
  `--no-network`.
- `services.switchboard` in Home Manager exposes `enable`, `package`, `port`,
  `model`, `ompBin`, `ghBin`, and `gitBin`, and installs the omp extension at
  `~/.omp/agent/extensions/switchboard`.
- The extension reads `SWITCHBOARD_STATE_DIR` (default
  `$XDG_STATE_HOME/switchboard`), disables itself when
  `SWITCHBOARD_DISABLED=1`, and registers `/switchboard` to report connection
  status.

## Security

- Session transcripts are untrusted input. Most model calls run with
  `--no-tools`, limiting prompt injection to corrupting a label or creating an
  object marked `inferred`. Two features have broader reach: leverage review
  models run with read-only repository tools, and watches can send
  model-generated follow-up prompts into a target session. The UI inserts
  model text and excerpts as plain text nodes, the server escapes all SVG
  output, and clickable URLs come solely from deterministic extractors.
- Because the daemon exposes transcript contents (which may contain secrets)
  and can send input to tool-using agents, local machine access alone is not
  sufficient authorization. Every endpoint except the static UI shell and
  login exchange requires a 256-bit bearer token stored in the state directory
  (mode 0600). `switchboard login-url` prints a URL with the token in its
  fragment; the page exchanges it for an `HttpOnly`, `SameSite=Strict` cookie
  scoped to the port and strips the fragment from the address bar.
  `Authorization: Bearer` headers are also accepted.
- `switchboard open` never places the long-lived token in browser command-line
  arguments (which other local users can inspect via `ps`). Instead, it writes
  a single-use login ticket (mode 0600, valid for two minutes). For Chromium
  `--app` windows, it opens a mode-0600 HTML launcher pointing to
  `/login/<ticket>`; for system openers, it passes the ticket URL directly.
  The daemon redeems the ticket, sets the cookie, returns an HTML page that
  navigates to the dashboard, and deletes the ticket and launcher file. It
  avoids an HTTP redirect because browsers treat cross-context redirects as
  external navigations and omit `SameSite=Strict` cookies.
- The server binds only to loopback, rejects requests with an unexpected
  `Host` header (blocking DNS rebinding) or a `Sec-Fetch-Site` other than
  `same-origin` or `none`, emits no CORS headers, and sets a
  `default-src 'self'` Content-Security-Policy. State-changing requests also
  require a same-origin context, rejecting `Sec-Fetch-Site: none` and foreign
  `Origin` headers. The sole exception is `GET /login/<ticket>`, where the
  unpredictable single-use ticket authenticates the request.
- The server binds both `127.0.0.1` and `::1`. Because browsers often prefer
  `::1` for `switchboard.localhost` and would send cookies or tickets to
  another listener there, startup fails if `::1` is already bound on the
  requested port (or retries with another ephemeral port when port 0 is
  requested). On hosts without IPv6 loopback, it binds `127.0.0.1` alone.
  Note that while the daemon is stopped, another local listener on that port
  could still receive the persistent cookie or bearer headers from `act` and
  `switchboard-desktop`; a Unix socket for CLI/desktop clients and
  per-instance cookies would close that gap but are not built.
- The extension socket uses mode 0600 so only the user's processes can connect
  and claim a session ID. The daemon routes commands only to the connection
  that claimed that ID, and the extension rejects commands for any session its
  terminal is no longer displaying.
- The database stores titles, summaries, GitHub metadata, model replies, file
  paths, and line hashes, but never raw transcript text. State directories are
  created with mode 0700 and state files with mode 0600.
- `gh` reads its own credentials from the system keyring; the daemon never
  handles GitHub tokens.
- Remote access is out of scope. A loopback token is insufficient for remote
  exposure; serving over Tailscale Serve would require WebAuthn and private
  tailnet checks like `omp-phone`.

## Verification

`cargo test` runs `switchboard dump` and HTTP API tests against synthetic
session directories using stub scripts for `omp`, `gh`, and `git`. Tests cover
edge grading, liveness, activity, subagents, Slack links, incremental appends
and rewrites, unsupported transcript versions, session relations, branch
edges, History, SVG rendering, object details and sightings, HTTP security
guards, authentication, conversations, replies over the real Unix socket with
a stub extension, single-process locking, and every model task (valid,
invalid, and failing responses). Seeded property tests verify the 50-character
label limit, XML escaping, and equivalence between incremental and full
transcript scans across arbitrary chunk splits. The Nix package build runs the
same suite. The omp extension has separate `node --test` tests (also a flake
check) against a stub daemon and stub omp host.

Manual verification in a browser against real sessions covered the session
list, graph, detail panels, filters, History, and related-session navigation
at desktop and mobile widths with zero console errors. Replies were tested
against a live omp session with the extension loaded. Using the Nix-built
binary and packaged extension: sending a message and receiving the reply,
displaying the unconnected-session notice, and deduplicating a retried message
ID. Using a development build: streaming output, Stop cancellation,
keyboard-only sending, mobile layout, and daemon restarts under an open tab.

## Departures from the first plan

- **File overlap** uses the fraction of the smaller session's writes (at least
  three files) rather than a 0.3 Jaccard index, which matched zero pairs on
  real sessions.
- **Recaps** are read from transcripts rather than `history.db`.
- **Summary digests** omit the latest assistant text so summaries regenerate
  once per user prompt rather than once per assistant turn.
- **Initiative digests** omit summaries for the same reason.
- **Sighting excerpts** load on demand via `/api/objects/{id}/sightings/{n}`
  rather than inline in object responses.
- **Aborted turns** map to `idle`.
- **`dump`** cannot open the database directly while the daemon holds the
  Turso lock (later phases route `dump` through the daemon).
- **The graph** is server-rendered SVG rather than Cytoscape.js.

## Risks (v0.1)

- **Untested Slack rules.** No Slack links or pastes existed on this machine;
  candidate detection, prompts, and merge thresholds require real samples.
- **Transcript format drift.** Parsing depends on omp's transcript schema,
  pinned at 19.1.0 in `pins/omp.json`.
- **Lease visibility.** Only sessions that have written to disk hold a lease,
  so newly opened sessions with no turn are invisible until their first reply.
- **Model cost.** Bounded by caching, gap-only queries, and skipping History,
  but mid-turn sessions still issue one Opus summary call per user prompt.
- **Label width.** Server-rendered SVG estimates width by character count, so
  wide glyphs can overflow a label box.

---

## v0.2 Design

Settled on 2026-12-05 after reviewing v0.1 against the real target workload:
8 to 16+ concurrent agent sessions across multiple harnesses, 8 to 16+ open pull
requests, fast modal keyboard navigation, 1-click deep linking, optional
consolidation of overlapping sessions, and full agent interaction without
leaving Switchboard.

### Why v0.1 needs to change

1. **Desktop hides every summary.** Above 900 px (`web/style.css`), `#sessions`
   is hidden, the SVG fits only a 40-character title and 36-character metadata
   line, and `#panel` opens to `Conversation`. None of the model-written
   summaries or omp recaps is visible without clicking a session and switching
   to `Details`.
2. **Repository grouping collapses multi-worktree work and hides collisions.**
   `svg::group_key` groups by `repository ?? folder`. Twelve git worktrees of
   one repository collapse into one `owner/repo · 12 folders` box, while two
   live sessions sharing one uncommitted working tree on `main` are not flagged
   until both write three non-housekeeping files.
3. **Coordinated work and accidental duplication share one flat relation list.**
   `relate::Reason` treats an intentional multi-PR initiative, a read-only
   `Viewed` reference, and two live sessions actively mutating the same PR or
   branch identically. In addition, three v0.1 bugs weaken grouping:
   - `think::group` leaves summaries out of its cache digest while passing them
     in the prompt, so the pre-summary grouping cached on first scan never
     re-runs when session summaries arrive.
   - `engine::build` sorts sessions only by `(activity, Reverse(modified), id)`
     despite its comment promising group adjacency.
   - `model::initiatives` discards every group when the model assigns one
     boundary session to two groups.
4. **Sequential branch lookups stall at 16 sessions, and PR metadata is too thin.**
   `engine::assemble` spawns one `gh api graphql` subprocess per `(repo, branch)`
   before batched resolution runs, and `github::THREAD_FIELDS` omits CI status,
   review decisions, merge conflicts, and unresolved review comment URLs.
5. **`waitingOnUser` cannot be answered from the page.** Tool approvals and
   `ask` calls trigger `WaitingOnUser`, yet `extension/index.ts` sends only
   `deliverAs: "followUp"`, which queues behind the blocked turn.

### v0.2 decisions

1. **Multi-harness from the start**, backed by a `HarnessKind` +
   `HarnessAdapter` split into a passive `TranscriptObserver` and an active
   `SessionDriver` (ACP-first).
2. **Every consequential control, data, and host action goes through the
   daemon.** The UI holds only local viewport state (`point`, folds, slots,
   modal state); outbound URL opens, editor jumps, session control, and graph
   curation are typed daemon actions (`POST /api/actions` and `switchboard act`).
3. **Keep the headless daemon + embedded HTML/CSS/JS, hosted in a dedicated
   window.** Step 1 launches a chromeless standalone `--app` window via
   `switchboard open`; Step 2 adds a separate thin WebView binary
   (`switchboard-desktop`, a `WKWebView` on macOS) packaged as its own Nix
   derivation on `PATH` via Home Manager, loading the same daemon URL with zero
   UI or auth rewrite.
4. **Modal Vi + `SPC`-leader interface with hover/point detail previews.** `Esc`
   enters `NORMAL` mode from anywhere (calling `preventDefault()` so browsers
   never drop SSE). Rows stay dense enough to show 16+ sessions at once, while
   mouse hover or pressing `K` at `point` opens a rich detail card.
5. **Default movement is `hjkl` (`i` = insert), configurable via the daemon;
   `home/switchboard.nix` sets `ijkl` movement with `Shift-I` (`I`) = insert.**
6. **Overlaps are calm signals on groups, never forced merges.** When two or
   more sessions overlap (or are marked), a user-triggered `Consolidate` action
   offers survivor handoff, distillation into a fresh ACP session, or muting an
   intentional pair.
7. **Slack stays zero-token for now** behind a pluggable `ObjectResolver` trait,
   while preserving reply permalinks, optional `slack://` URIs, and manual
   `Pinned` URLs.

### Multi-harness ACP & observer findings

Probed on this machine (2026-12-05) against ACP `initialize` (`protocolVersion: 1`):

- **`omp acp` (`19.1.0`)**: built in; advertises `loadSession`,
  `sessionCapabilities: { list, fork, resume, close }`,
  `_meta.steering.supported: true`, and `session/request_permission`
  (`allow_once`, `allow_always`, `reject_once`, `reject_always`), reusing
  `~/.omp` credentials.
- **`agy acp` (`1.5.14`)**: built in; advertises `loadSession`,
  `sessionCapabilities: { list, load, resume, close, additionalDirectories }`,
  and `--process-per-session`. Transcripts live under
  `~/.gemini/antigravity-cli/brain/*/.system_generated/logs/transcript.jsonl`.
- **`gemini --acp` (`0.71.0`)**: built in; advertises `loadSession` and
  streaming prompt capabilities. Transcripts live under `~/.gemini/tmp`.
- **`claude`**: `claude agents --json` lists active interactive and background
  sessions without a terminal; transcripts live under `~/.claude/projects`.
  Control runs through `claude-code-acp` or `--input-format stream-json` with
  `--permission-prompts host`.
- **`codex`**: rollout transcripts live under `~/.codex/sessions`.

ACP is a parent-child `stdio` protocol: the process that spawns `<agent> acp`
owns the session lock. An interactive TUI started in WezTerm holds its own lease
(`~/.omp/run/session-owners`), so a separate `omp acp` process cannot attach to
it while the TUI is open without failing the lock or forking. Each harness
therefore separates two planes:

1. **`TranscriptObserver` (read-only, per harness)**: incrementally scans disk
   transcripts and queries native liveness (`omp session lease --json`,
   `claude agents --json`, ACP process table). Covers 100% of machine sessions.
2. **`SessionDriver` (bidirectional control)**:
   - **`AcpDriver` (`src/acp.rs`)**: one shared Rust JSON-RPC client managing
     sessions spawned, forked, or resumed inside Switchboard (`session/new`,
     `resume`, `fork`, `close`, `prompt`, `cancel`, `session/update`, and
     `session/request_permission`). Closed sessions carry
     `ControlMode::ResumableViaAcp` and start lazily over ACP when answered
     from the composer. Before resuming, the daemon checks omp's lease table
     so a session claimed by a terminal since the last scan is not silently
     forked (see Findings). Resumes for the same session are serialized, and
     incoming prompts wait for an in-flight resume because the newly launched
     agent can acquire the lease before the daemon registers it as hosted.
     Sessions open in a terminal without the extension bridge are answered via
     `session/fork`: the reply goes to the fork and the terminal copy is
     marked superseded. Because a second concurrent `session/prompt` cancels
     an active `omp` turn, messages sent during a turn use `omp`'s
     `_session/steering` (`steer`, or `_meta.steering.queue: "followUp"`) when
     `initialize` advertises `_meta.steering.supported`, falling back to a
     standard prompt if the agent returns `promptRequired`. For other agents,
     follow-up messages queue in the daemon for the next turn. Aborting drops
     queued messages.
   - **`OmpTuiBridge` (`extension.sock`)**: kept and upgraded for live WezTerm
     `omp` sessions, exposing `deliverAs: "steer" | "followUp" | "aside"`,
     queued-message visibility, and approval/`ask` cards. Live external TUIs in
     other harnesses remain readable live and offer one-click `Fork via ACP`
     (or `Resume via ACP` once closed).
   - **Rex tabs (planned)**: sending input to a session's Rex tab, gated by
     harness lifecycle hooks, is designed in
     [`switchboard-rex-mode.md`](switchboard-rex-mode.md).

Session IDs carry their harness prefix (`omp:<id>`, `claude:<id>`, `agy:<id>`,
`gemini:<id>`, `codex:<id>`, `pi:<id>`).

### Worktrees, enriched GitHub resolution, and deep links

- **`Worktree` entity**: resolved per working directory via
  `git rev-parse --show-toplevel` and `git remote get-url origin`, and sampled
  with `git --no-optional-locks status --porcelain=v2 --branch -uno -z`
  (recording `branch`, `ahead`, `behind`, and uncommitted `modified_paths` in
  one call, without taking the index lock a running session's git may want).
- **Batched GitHub GraphQL**: `branch_pull_request` joins the single batched
  alias query in `src/github.rs` instead of running per session. `PullRequest`
  nodes add `headRefName`, `baseRefName` (for stacked-PR detection),
  `reviewDecision`, `mergeStateStatus`, `statusCheckRollup` (failing check names
  and `detailsUrl`), and `reviewThreads(last: 20)`, the newest (unresolved
  count plus comment `url`, `author`, `path`, `line`, and snippet).
- **Typed sub-object `ObjectAnchor`s**: replace raw `anchors: Vec<String>` with
  structured records (`PrReviewComment`, `PrReview`, `IssueComment`, `CiCheck`,
  `SlackReply`) carrying deep-link URLs and short labels.
- **Extractor fixes & pinning**: preserve `/pull/` vs `/issues/` hints on
  `EdgeFacts` before network lookup; preserve specific Slack reply permalinks
  alongside thread roots; linkify URLs, `owner/repo#N`, commit SHAs, and file
  paths inside conversation turns; add `EdgeKind::Pinned` stored in Turso and
  writable from both the UI (`SPC g l`) and `/link <url>`.

### Workstreams, graded overlaps, and consolidation

Session relationships split into two orthogonal layers:

1. **Workstreams (grouping & summarization)**: deterministic seed groups (shared
   PR stack, session lineage, or pinned group) merged by the model into named
   workstreams, each with a 1–2 sentence cross-session summary. Every live
   session belongs to a workstream or an explicit ungrouped list; `think::group`
   waits for initial per-session summaries before caching and tolerates
   duplicate model assignments by keeping the first group.
2. **Graded overlaps (collision detection)**:
   - `SameWorktree`: ≥2 live sessions in one `Worktree.root` (critical when
     working or dirty).
   - `SharedActivePr`: ≥2 live sessions linking one open PR at
     `Created | Branch | Acted` (or both `Pasted`). Read-only `Viewed` never
     raises an overlap.
   - `SameBranch`: ≥2 live sessions on the same non-trunk branch.
   - `CrossPrFileOverlap`: ≥2 live sessions on different branches/PRs editing or
     leaving dirty overlapping non-housekeeping files (predicting merge
     conflicts).

Overlaps render as calm badges on workstreams and sessions. Triggering
`Consolidate` (`SPC g c` or group menu) on overlapping or marked (`m`) sessions
offers three unforced choices:

1. **Fold into survivor**: draft a structured handoff brief (summary, prompts,
   edited/dirty files, conclusions) from donor session(s) into the survivor's
   composer, then optionally close the donor and record `superseded_by` in Turso.
2. **Distill into fresh ACP session**: start a clean `session/new` ACP session
   with a synthesized brief from the selected sessions and current PR state, and
   retire the donors.
3. **Mute overlap**: record an intentional pair (e.g. author + reviewer on one
   PR) in Turso.

### Daemon-authoritative actions & Nix packaging

- **`POST /api/actions` & CLI parity**: every consequential action runs in the
  daemon: ACP/bridge session commands, `PinObject` / `UnpinObject`,
  `MuteOverlap`, `MarkSuperseded`, `OpenUrl` (`/usr/bin/open` on Darwin,
  `xdg-open` on Linux, strictly allowlisting `https://` and `slack://`),
  `OpenEditor` (`emacsclient -n +line path`), and `FocusTerminal` (defined in
  the enum but currently unimplemented, returning `501`; Decision 10 dropped
  the button, while the workspace mockup included one, so it should either be
  implemented or removed). When `switchboard serve` holds the Turso lock,
  `switchboard dump` and `switchboard act` proxy through the daemon using
  `state_dir/token`.
- **Incremental window host**:
  - **Step 1**: `switchboard open` launches a standalone `--app` window signed
    in with a one-time ticket (`--class=switchboard` on Linux i3).
  - **Step 2**: `switchboard-desktop`, packaged as its own Nix derivation and
    installed into `home.packages` (`PATH`) by `services.switchboard`
    alongside `switchboard`. On macOS it is an Objective-C `WKWebView` window
    with a menu-bar count of waiting sessions; it displays a waiting notice
    when the daemon is offline and loads the dashboard once it responds. On
    Linux it wraps `switchboard open`. A global summon hotkey is not built.

### Modal Vi + `SPC`-leader UI & configurable keymaps

- **Keyboard first**: every action should be registered as a keyboard command
  first, with optional buttons showing the binding, so nothing requires a
  mouse or hover. One gap remains: following inline links inside the main
  pane still requires a pointer click.
- **Layout**: persistent left **Triage & Workstream** rail (`Needs You`,
  `Overlaps`, `Workstreams`, `History`) beside a **1- or 2-slot main workspace**
  (wide conversation with a pinned 3-line summary/links/overlap header strip,
  side-by-side session comparison, or full-width Workstream Board / clustered
  SVG topology).
- **Hover & point detail cards**: hovering with the mouse or pressing `K` in
  `NORMAL` mode opens a floating detail card for any session, workstream, or
  object pill.
- **State primitives**: uniform `Entity` index, declarative `CommandRegistry`,
  `slots` with logical `point` per slot, Magit-style foldable `Section` nodes,
  `marked: Set<EntityUri>`, and keyed DOM patching by `data-uri` (avoiding
  wholesale `replaceChildren` on SSE refreshes).
- **Modes & configurable keymaps**:
  - Modes: `NORMAL` (`Esc` from anywhere, including the composer, preserving
    drafts), `INSERT` (typing in any text box), `LEADER` (`SPC` with
    `which-key` hints: `SPC s s` sessions, `SPC s n` new session, `SPC p` PRs,
    `SPC o` objects, `SPC g` group/consolidate/pin, `SPC w` workstreams,
    `SPC TAB` last buffer), and `PICKER` (`Orderless`-style space-separated
    token narrowing with live slot preview).
  - **Chords (`web/keys.js`)**: a pure prefix key waits for its next key and
    shows available continuations (`SPC s` waits, then `s` opens Sessions and
    `n` starts a session). A key can also execute an action immediately while
    keeping follow-up chords open (`SPC t` opens Watches and still offers `w`
    for a new watch). Any non-matching key dismisses that follow-up menu and
    runs as a normal key, avoiding timeout heuristics. `SPC s` stays a pure
    prefix so `n` does not conflict with moving to the next review block.
  - **Shared text box (`web/textbox.js`)**: all text inputs share one
    component with uniform keys: `Enter` submits, `Ctrl+Enter` runs the
    secondary action (transform a reply or submit multiline text),
    `Shift+Enter` inserts a newline, and `Esc` returns to `NORMAL` mode. A box
    can display inline ghost-text suggestions (`→` accepts, `↓`/`↑` cycle) and
    a completion list at the caret such as `@`-mentions (`↓`/`↑` select,
    `Enter` or `Tab` inserts, `Esc` closes). The reply box keeps prompt
    history: `↑` on the first line walks backward through loaded session
    prompts, `↓` on the last line walks forward back to the current draft, and
    editing exits history mode. Truncated prompts from the transcript are
    omitted so a recalled prompt is never sent incomplete. A hint line below
    each box lists active keys.
  - **Built-in default keymap (`hjkl`)**: `h` left/fold, `j` down, `k` up, `l`
    right/unfold, `i` enter `INSERT`, `I` steer/insert at start, `K` hover card,
    `o` / `gx` `OpenUrl` daemon action, `m` mark, `Tab` fold, and `/` filter.
  - **Configurable keymap**: the daemon serves the active keymap from flags or
    config (`--keymap hjkl|ijkl` plus per-binding overrides), exposed as typed
    options in `services.switchboard` (`home-module.nix`).
  - **Dotfiles default (`home/switchboard.nix`)**: sets the `ijkl` preset (`i`
    up, `j` left/fold, `k` down, `l` right/unfold)
    with **`I` (`Shift-I`)** bound to enter `INSERT` mode.

### Build sequence

1. **Phase 1 — Multi-harness observers, worktrees, batched GitHub, workstreams &
   daemon actions**: `HarnessKind` + `TranscriptObserver` (`omp`, `claude`,
   `agy`, `gemini`, `codex`), `Worktree` status probing, batched GraphQL with
   PR checks/reviews/threads, `ObjectAnchor`s, the three grouping fixes +
   Workstream/Overlap split, `POST /api/actions` + daemon-routed `dump`, and
   `switchboard open`.
2. **Phase 2 — Universal ACP driver & upgraded `omp` TUI bridge**: `src/acp.rs`
   (`omp acp`, `agy acp`, `gemini --acp`, `claude-code-acp`) with permissions,
   steering, fork, and lazy `ResumableViaAcp`, plus `steer`/`followUp`/`aside`
   and full-entry loading on `extension.sock`.
3. **Phase 3 — Modal Vi + `SPC`-leader workspace, hover cards & consolidation**:
   `Entity` index, `CommandRegistry`, configurable `hjkl`/`ijkl` (`Shift-I`
   insert) keymaps wired through `home-module.nix` and `home/switchboard.nix`,
   1/2-slot workspace, hover/`K` cards, chat linkification, and `Consolidate`.
4. **Phase 4 — `switchboard-desktop` Nix package**: thin native WebView wrapper
   installed onto `PATH` via `services.switchboard`, with auto-token sign-in
   and waiting-session indicator. A global hotkey is still to do.
5. **Phase 5 — Graph-native entities, triage inbox, prompt transforms, watches &
   durable workstream memory**:
   - **Embark-style Act-at-Point (`.` / `SPC .`) & `@`-entity mentions**:
     contextual actions on any entity or CI/review sub-anchor, plus inline `@`
     completion (`@pr#…`, `@object:…`, `@session:…`, `@worktree:…`,
     `@workstream:…`, `@artifact:…`) that expands structured graph context and
     auto-pins referenced external objects on send.
   - **Unified Triage Inbox (`SPC n`)**: single-key `NORMAL`-mode disposition
     (`a` approve, `1..3` option choice, `x` mark seen, `z` snooze until
     `stateDigest` changes) across permissions, waiting sessions, critical
     overlaps, PR attention, fired watches, and unread turns.
   - **Graph-aware prompt transforms & batch dispatch (`SPC m p/w/x`)**:
     out-of-band multi-step transform pipelines (`POST /api/transform`,
     `services.switchboard.transforms` & `pipelines`) with inline diff preview
     and `Revert`, plus batch prompt/stream-move/close across `m`-marked
     sessions.
   - **First-class `Worktree` & `Artifact` nodes**: Magit-lite uncommitted diff
     hunk buffer (`/api/worktrees/{id}/diff`) with per-file writer attribution
     and 1-command sibling worktree + ACP spawn (`SPC a w`), plus rendered
     Markdown/data/mockup artifacts (`/api/artifacts/{id}`).
   - **Watches and automated reactions (`SPC t`, `/api/watches`,
     `switchboard watch`)**: natural-language watch descriptions compiled into
     `EventTrigger`s (`Task: watch-compile`), edge-triggered on deterministic
     entity state fingerprints, evaluated by LLM (`Task: watch-evaluate`), and
     delivered automatically as follow-up prompts into the target session.
   - **Durable projects & workstream memory**: persisted `projects`,
     `durable_workstreams` (`active` | `parked` | `done`, `summary`, pinned
     `decisions`), and `workstream_sessions` surviving closed sessions and
     seeding new ACP spawns inside a workstream.
6. **Phase 6 — Trueflow reviews with natural-language scope selection**:
   - **Review tab (`SPC s r`)**: lists unapproved code blocks from a session's
     commits via `trueflow review --json` for block-by-block review (`n`/`p`,
     `a` approve, `x` reject, `c` comment, `e` open in editor). trueflow
     records every verdict; rejections and comments also send feedback to the
     session whose edit tools modified the file, provided exactly one session
     wrote it.
   - **Review scope dialog**: `SPC s r` opens a dialog asking what to review.
     The model proposes up to three scope suggestions
     (`Task: review-suggestions`), each paired with a structured plan, and
     parses custom user input into a plan (`Task: review-plan`). A plan maps
     directly to `trueflow review` arguments: session commits, commits since a
     revision, uncommitted files, or the full tree; file/folder paths; block
     types; and a full or focused pass. The model runs without tools; the
     daemon validates the plan against the working tree, invokes trueflow, and
     displays the exact command run (`/api/sessions/{id}/review?plan=`,
     `/review/plan`, `/review/suggestions`). Suggestions can use a separate
     model (`--suggest-model`, `services.switchboard.suggestModel`) for lower
     interactive latency; otherwise the main model handles both tasks.
7. **Phase 7 — Starting sessions from the keyboard**:
   - **New session (`SPC s n`, also `SPC a n`)**: opens a harness picker, then
     a dialog for the working directory and optional initial prompt.
     `/api/config` reports each harness's command and availability error so
     missing binaries surface immediately in the picker rather than failing
     after form submission. Sessions started without an initial prompt open
     with focus in the reply box.
   - **Empty new sessions**: the daemon registers newly started sessions
     immediately, even though the agent writes no transcript until the first
     message; until then, the conversation renders as empty.
8. **Phase 8 — Decluttered UX, Direct PR/Review Discovery & Re-Topological Focus Graph (2026-12-06)**:
   - **Streamlined rail & topbar**: 5 single-row sidebar tabs: `Inbox (SPC n)`,
     `Sessions (SPC s s)` with an inline `[Flat | By Stream]` toggle,
     `PRs (SPC p)` (`Mine | All PRs`), `Reviews (SPC r)` (`review-requested:@me`),
     and `Objects (SPC o)` (Slack threads, Issues, Worktrees, Artifacts, Commits).
     Removed the redundant `Board` view, folded overlaps into `Inbox` and inline
     warnings, moved local trueflow session review to `SPC s r`, and added
     bidirectional node linking on `SPC g l`.
   - **Direct GitHub PR discovery**: `github::resolve_batch` batches
     `is:pr is:open author:@me` and `is:pr is:open review-requested:@me` alongside
     regular object lookups (every 3 minutes) so open authored PRs and review
     requests appear immediately even before any local session mentions them,
     with `+ Drive in Session` / `+ Review in Session` launching a linked local
     session on the PR's worktree and branch.
   - **Unified bidirectional graph & re-topological focus view (`web/graph.js`)**:
     `Graph.edges` exposes typed bidirectional relationships across every
     cataloged node (`Session`, `Object`, `Worktree`, `Artifact`, `Workstream`),
     including `StackedOn`, `Closes`, `CheckedOutIn`, `DiscussedIn`, `RunsIn`,
     `Produced`, `Lineage`, `Overlap`, and manual `node_edges` (`LinkNodes` /
     `UnlinkNodes`). Opening any object or session renders an interactive
     focus-centered SVG graph partitioning upstream context (left) from active
     execution (right) and 2-hop transitive links (outer); clicking any node
     pivots the graph around it with breadcrumb back-navigation.
   - **Simpler watches & prompt transforms**: multi-step prompt transforms run in
     a single composed LLM call (preserving the original draft), and watches
     compile common triggers into deterministic zero-cost `WatchPredicate` checks
     while retaining `watch-evaluate` LLM fallback for fuzzy natural-language
     conditions.
9. **Phase 9 — Review queue and leverage reviews**:
   - **Background review queue (`src/review_queue.rs`)**: for every open
     session, the daemon computes commit counts, file and line totals via git,
     and unapproved block counts with estimated reading time via trueflow.
     Sessions with pending review work populate `graph.reviewQueue`, displayed
     in the Reviews tab (`SPC r`) above pending GitHub PR reviews. When
     trueflow cannot run, the entry records the reason alongside git's diff
     counts. Scans re-run when HEAD moves, when a verdict is saved, and every
     five minutes while unapproved blocks remain; `--no-review-queue` disables
     background scanning.
   - **Change ownership**: a session's review scope covers commits on its own
     branch, or on a trunk branch all commits since the session started
     (marked `mixed` because multiple sessions may contribute). Only work
     owned by a single session creates a `reviewDue` inbox item (keyed by HEAD
     commit) or triggers automatic leverage reviews.
   - **Leverage reviews (`src/leverage.rs`)**: each configured
     `--review-model` inspects the commits independently in the session's
     working tree using read-only tools and the review brief from
     `--review-brief` (default `~/.omp/agent/skills/leverage-review/brief.md`,
     read from disk per run). The first model to complete merges all reports
     without tools into a typed output: bottom-up code walkthrough, call
     graph, notable names and data shapes with model doubts, and up to seven
     decision flags (location, decision made, downstream impact, alternatives,
     and the specific question for the reviewer). Failed review models are
     listed explicitly while the report uses the remaining outputs. Diffs over
     600 KB are skipped; narrowing the review scope narrows the diff passed to
     the models.
   - **Triggers and caching**: leverage reviews run on demand (`SPC s l`, or
     `SPC s L` to rerun), and with `--review-auto` also run automatically on a
     session's branch after three minutes of inactivity (at most once every 30
     minutes per branch). Only one leverage review runs at a time. Reports are
     cached by diff key in `leverage_readings`, so two sessions on the same
     branch share one report.
   - **Flag verdicts**: reviewers respond to flags with the standard review
     keys (accept, reject, or comment). Responses are stored with the report,
     and rejections or comments are forwarded to the session that edited the
     flagged file. Subsequent reviews receive prior verdicts during the merge
     step so resolved flags are not raised again. A failed review never
     overwrites an earlier valid report.
   - **Review UI (`web/leverage.js`)**: displays the leverage report above
     trueflow blocks in the Review tab, with `n`/`p` stepping across both
     flags and blocks. `SPC s q` jumps to the next session in the review queue.
10. **Phase 10 — omp commands and magic words in the web UI (2026-12-10)**:
   - **Two transports for omp**: terminal sessions keep the extension bridge
     (`extension.sock`), while daemon-hosted sessions switch from `omp acp` to
     omp RPC mode (`omp --mode rpc`, `--resume <id>`, `--fork <id>`). ACP
     remains in use for agy, gemini, and claude. RPC runs omp's full prompt
     pipeline (built-in, extension, file, and skill commands, prompt
     templates, and magic words), handles steer and follow-up queuing natively
     (every prompt passes `streamingBehavior`, which omp evaluates only while
     streaming), reports queue state (`queue_update`), model and thinking
     level (`get_state`), and lists commands (`get_available_commands`,
     `available_commands_update`). **Stop** sends `abort_and_restore_queue`,
     clearing queued items just as ACP does. Unacknowledged prompts time out
     with `504` (outcome unknown) while retaining the request ID to prevent
     duplicate delivery on retry. omp's stderr tail, `notice` errors, and
     `extension_error` frames surface in startup errors and logs. Interactive
     `select` and `confirm` dialogs render as UI cards; `input`, `editor`,
     `form`, and `ask` dialogs cancel immediately because the UI does not
     render them yet, failing the calling tool instead of hanging.
   - **Unified session controls (`src/control.rs`)**: compact, switch model,
     set thinking level, toggle plan mode, manage goals (start, pause, resume,
     drop), and paste into the terminal composer
     (`POST /api/sessions/{id}/control`, with an optional idempotency `id`).
     The extension executes these via `ctx.compact`, `ctx.models.resolve` +
     `pi.setModel`, `pi.setThinkingLevel`, `ctx.sessionModes.set`, and
     `ctx.ui.pasteToEditor`; RPC uses `compact`, `set_model` (`@role` via
     `get_model_picker`), `set_thinking_level`, and `goal`. Terminal
     compaction confirms once omp fires `session_before_compact` (after
     preconditions pass); earlier completion indicates omp rejected it (for
     example, nothing to compact or compaction already running), because
     `ctx.compact()` resolves in both cases. Over RPC,
     `manual_compaction_start` precedes precondition checks, so the daemon
     waits for the `compact` response or `manual_compaction_end`. Each
     transport rejects unsupported controls: plan mode and paste require a
     terminal, and ACP agents reject all controls.
   - **Slash commands for terminal sessions**: because `pi.sendUserMessage`
     skips command expansion, `/compact` would otherwise reach the model as
     plain text. Before `@`-mention expansion, the daemon parses leading
     commands and omp aliases (such as `/models` for `/model`): `/compact
     [focus]`, `/model <spec>`, `/effort <level>`, `/plan`, and `/goal
     <objective> | set … | pause | resume | drop` translate into controls.
     Terminal-only forms (bare `/model` or `/effort` pickers, `/goal show` or
     `budget`, `/compact <method>`) and all other known commands return `409
     terminalOnly`, prompting the UI to offer pasting them into the terminal
     composer. If omp's command list is unavailable, every `/word` returns
     `terminalOnly`. Non-command inputs, including file paths such as
     `/etc/hosts`, are sent as regular messages. Daemon-hosted sessions
     receive known commands verbatim without appended mention context. Because
     omp emits command output asynchronously on `command_output` without a
     request ID, Switchboard routes supported commands through typed controls
     and displays the latest output of other commands below the conversation
     (`commandOutput` in the `acp` event). `POST /api/sessions/{id}/prompt`
     follows the same dispatch path as web replies except that it never forks
     a terminal-held session.
   - **Command list (`GET /api/sessions/{id}/commands`)**: for terminal
     sessions, combines Switchboard's handled commands, omp's commands for the
     working directory (probed via `omp --mode rpc --no-session
     --no-extensions`, cached per directory for five minutes in
     `src/catalog.rs`), and extension commands from `pi.getCommands()`. For
     daemon-hosted sessions, returns the agent's own command list. Each entry
     indicates whether the agent, Switchboard, or only the terminal handles
     it. The UI fetches the list lazily when a draft starts with `/`.
   - **Magic words (`GET /api/magic-words`)**: the magic-words extension
     publishes built-in and custom words with their gradient hues on omp's
     event bus (`magic-words:catalog`, also re-emitted on
     `magic-words:request` to avoid load-order races). The Switchboard
     extension forwards the catalog to the daemon (capped at 192 KiB; unknown
     frame types are ignored), and the UI highlights matching magic words in
     omp drafts using omp's boundary rules.
   - **Limits**: TUI-only omp built-ins (`/settings`, `/tree`, etc.) are
     absent from RPC's command list and therefore reach the model as plain
     text when sent to a terminal session from the web UI. Closing this gap
     requires an upstream omp API to submit text through the composer
     pipeline; see
     [Upstream: submitting input from an extension](#upstream-submitting-input-from-an-extension).
11. **Phase 11 — LLM-compiled Projects view & per-project dashboards (2026-12-23)**:
   - **Unified project compilation (`Task: project-compile`)**: replaces the
     earlier 2+-session-only `initiatives` grouping with a single pass over all
     live sessions plus eligible open PRs (authored PRs and open PRs strongly
     linked by live sessions, leaving unlinked `review-requested:@me` PRs in
     Reviews). Runs on `--project-model` / `services.switchboard.projectModel`
     (default `anthropic/claude-sonnet-5-6:low`), enriched with clipped GitHub
     PR `bodyText`, producing plain titles and concise 2–3 line developer
     summaries with stable IDs preserved via `sameAs`. Falls back
     deterministically when `--no-llm` is set, while model calls are pending,
     or for any omitted items. Multi-session compiled projects continue to feed
     session relations (`Reason::Project`) and inferred workstreams.
   - **Top-level Projects view & Project Dashboard (`SPC v p`, `#projects`,
     `#project=<id>`)**: selecting the Home `Projects` tile or `Projects` in the
     topbar opens a responsive filterable tile grid with keyboard navigation
     and on-demand `Recompile` (`POST /api/projects/refresh`). Selecting a tile
     opens a Project Dashboard showing clickable associated PR cards, session
     cards, overlaps, related issues/threads/artifacts, and Switchboard's
     interactive focus SVG graph centered on `project:<id>`.
   - **Lazy Stage 2 dashboard brief & complexity-aware interactive SVG diagram
     workflow (`Task: project-dashboard`, `project-diagram-plan`,
     `project-diagram-{architecture,flow,sequence,state}`,
     `project-diagram-repair`)**:
     opening a project dashboard lazily fetches `GET /api/projects/{id}/dashboard`
     (single-flight deduplicated and cached in memory + Turso `model_replies`
     under a `project-dashboard-v4` content digest, with
     `POST /api/projects/{id}/dashboard/refresh` to regenerate). Rust scores
     project complexity deterministically (`Low` / `Medium` / `High`, capping
     diagrams at `1..=3`), runs the prose brief and diagram planner in
     parallel, synthesizes up to 3 complementary typed diagrams
     (`architecture`, `flow`, `sequence`, `state`) concurrently with trusted
     entity-alias grounding (`s1`/`p1`/`m1`/`o1` -> `session:...`/`object:...`)
     and at most one bounded repair pass on invalid specs. Every project gets
     at least one diagram: when the planner names none, an overview is drawn.
     A diagram that still fails is logged and shown with its reason and a
     `Retry` button, and is drawn again on the next visit. `web/diagram.js`
     lays out each archetype deterministically with overlap-free Sugiyama /
     interval-packed swimlanes, UML sequence timelines, and state machines,
     rendered natively as strict-CSP interactive SVG with hover/focus subgraph
     highlighting, clickable entity jumps, viewBox pan/zoom, fullscreen
     lightbox, and Mermaid/D2/SVG copy exports.
   - **Operational status buckets, Catch-Up panel & Dashboard health/CTA**:
     - Every project carries a deterministic operational `ProjectPhase`
       (`needsYou`, `readyToShip`, `stalled`, `likelyDone`, `inFlight`),
       `phaseReason`, `nextStep`, `mergedPrs`, worktree dirty/ahead/behind
       rollups, and trueflow/leverage review counts. Model hints in
       `project-compile-v2` refine ambiguous clean idle projects without
       ever overriding trusted safety checks (dirty files, unpushed commits,
       open PRs, active work, or unreviewed blocks).
     - The Projects grid shows status filter pills and a collapsible
       three-column **Summary & Catch-Up** panel (`Graph.catchUp`: Unblock &
       Ready to Merge, Ready to Close with clean-tree safety checks and
       one-click ACP close-out, and Needs Follow-Up) backed by persistent
       `triage_states` dismissals (`catchup:*`).
     - Each Project Dashboard surfaces a deterministic **Primary Next Action
       CTA** (answer waiting session, resolve overlap, answer flagged review
       decisions, fix failing PR, open green PR to merge, review trueflow
       blocks, inspect dirty worktree, or close finished ACP sessions) and a
       clickable **Code & Review Health strip** linking straight to worktree
       diffs, session Review tabs, and shipped/merged PR close-out actions.

### Upstream: submitting input from an extension

Switchboard can send input to a terminal session only through
`pi.sendUserMessage`, which bypasses slash commands and prompt templates
(`omp://extensions.md`: "submits text/images without slash-command or
prompt-template expansion"). Draft upstream proposal for omp (not yet filed):

```markdown
## Let extensions submit input through the composer pipeline

`pi.sendUserMessage(content, { deliverAs })` skips slash-command and
prompt-template expansion, so a bridge relaying input from a web UI or phone
cannot invoke `/compact`, `/model`, file commands, or skills: the text reaches
the model verbatim.

Proposal: add an `ExtensionAPI` method that submits text through the same
pipeline as pressing Enter in the composer, including built-in commands, for
example `pi.submitInput(text, { deliverAs })`, resolving to
`{ kind: "command", name }` when a command handled it (without starting a
turn) or `{ kind: "prompt" }` when it was sent or queued. TUI-only built-ins
that open an interactive picker would open it in the terminal, matching
direct keyboard entry.

Currently the only workarounds are reimplementing commands individually with
`ctx.compact`, `pi.setModel`, and `ctx.sessionModes`, or pasting into the
composer with `ctx.ui.pasteToEditor` and asking the user to press Enter.
```


## Completed follow-ups

- [x] **Prompt transforms before send**: add a composer button (and a
  `SPC`-leader command / `Ctrl+Enter`) that runs the current draft through an
  ordered series of transform steps before sending anything to the session.
  The user reviews the rewritten draft, then sends, edits, or reverts it.
  Example transform: "Rewrite this prompt the way an expert in the domain
  would write it. What am I not asking for that I should?"
  - Transforms are named, reusable prompt templates; a pipeline chains them in
    order, passing each output to the next step.
  - Transforms run out of band in a separate model call so the target session
    context sees only the final prompt.
  - The original draft is preserved for inline diffing and one-click revert.
  - Transforms and pipelines are configured through `services.switchboard`
    options alongside the keymap settings.

# Switchboard Design

Status: **Stages 1 to 3 are built (2026-12-04). Stage 4 has not started.**

The code is in [`projects/switchboard`](../projects/switchboard). This document
records the design and where the build departed from the first plan.

## Goal

Show every open omp session on this machine as one web page: what each session
is, which pull requests, issues, commits, and Slack threads it relates to, and
which sessions relate to each other. Every related object carries a label of
at most 50 characters, links to its source when it has one, and opens to its
full metadata and original data.

## Shape

`switchboard` is a Rust daemon. It reads session state from disk, never writes
to it, and serves an embedded page at `http://switchboard.localhost:8788`. It
calls `omp -p` for the few judgments that need a model. Home Manager installs
it from a Nix derivation and starts it at login. A small omp extension in each
session is the one part that is not Rust: it is the only way to type into a
running session.

Reasons for a daemon, in order of weight:

1. **Every input is already on disk and documented.** Session JSONL, the title
   slot, idle recaps, the ownership lease, and terminal breadcrumbs are
   specified in omp's `session.md`. A reader needs no cooperation from running
   sessions, so it covers sessions that started before it was installed.
2. **A web page needs one owning process.** An extension runs once per session,
   so no session can own the port.
3. **A skill is the wrong tool.** It would spend a full agent turn to rebuild
   the graph on each refresh. A skill can still consume the graph through
   `switchboard dump` or the HTTP API.

It is separate from `omp-phone`: that daemon knows only connected live
sessions and is reached from other devices behind WebAuthn. Switchboard
indexes every session from disk, calls GitHub, and stays on loopback.

## Decisions

Settled with the user on 2026-12-04.

1. **Slack threads are inferred** from a permalink or from pasted Slack
   content. There is no Slack API resolver. Any object whose identity or title
   a model produced carries `inferred: true`, and the page marks it.
2. **Every related object has a label of at most 50 characters** and opens to
   a detail view with all metadata and the original data.
3. **The graph shows live sessions only.** Sessions from the last 7 days sit in
   a fold-down that loads when opened.
4. **Model calls use Opus 5.5 at low reasoning.**
5. **The legacy `~/.pi` archive is indexed** as a second session root.
6. **The name is `switchboard`**, served at `switchboard.localhost`.
7. **The graph is two columns of SVG drawn by the server**, with no JavaScript
   library and no zoom.
8. **State lives in a local Turso database.**
9. **The daemon starts at login** through Home Manager.
10. **A session opens to its conversation and can be answered from the
    page** (2026-12-04). This needs the extension and a sign-in. A button
    that focuses the session's WezTerm pane was considered and dropped.

## Findings that shape the design

Measured on this machine on 2026-12-04 against omp 19.1.0.

- **Liveness is one cheap call.** `omp session lease --json -- <id>...` reports
  which sessions a running omp owns without claiming them. All 270 top-level
  ids took 71 ms and returned five held. One held session was last written
  more than two days earlier, so a modification-time cutoff would hide live
  sessions. The daemon must not `flock` the sidecar files in
  `~/.omp/run/session-owners` itself: holding the lock makes a concurrent omp
  writer fork its session.
- **omp already names and summarizes.** Current files start with a fixed
  256-byte title slot, and each idle recap is in the transcript as a
  `model_usage` entry with purpose `recap`. The daemon therefore never opens
  omp's `history.db`.
- **URL text alone is a poor relationship signal.** In the 120 newest sessions,
  206 distinct (session, PR or issue) pairs exist; 186 appear only in tool
  output, and two sessions carry 34 and 102 references. Provenance must grade
  every edge.
- **`gh` calls carry intent.** The created PR's URL appears in the *result* of
  `gh pr create`, so the extractor pairs each call with its result.
- **No Slack permalink or pasted Slack thread exists in these sessions.** The
  Slack rules are untested against real input.
- **Lineage headers are rare.** None of the 120 newest headers carries
  `parentSession`.
- **Related sessions share files, but not by Jaccard.** Pairs working in one
  area shared 8 to 13 written files: 35 to 40% of the smaller session's
  writes, but at most 17% of the union, because one session is usually much
  larger.
- **Subagents do real work.** 2,012 nested subagent transcripts sit under 270
  top-level sessions. Their references belong to the root session.
- **`pi` on this machine is omp.** The `pi` binary is a symlink to `omp`, so a
  session started as `pi` is an omp session with a lease.
  `~/.pi/agent/sessions` is a legacy archive: 85 files, none written since
  June, with the same v3 entry shapes and no title slot, recaps, or lease.
- **Headless model calls work and leave no trace.** `omp -p --no-session
  --no-tools --no-extensions --no-skills --no-rules --no-context-files
  --no-title --model anthropic/claude-opus-5-5:low` with the prompt on stdin
  creates no session file. A summary took about 7 s.
- **Turso locks its file per process.** One switchboard process owns a state
  directory at a time.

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
after each model reply, and swaps the result in for the HTTP handlers. Nothing
under `~/.omp` or `~/.pi` is ever written.

### Scope

- **Graph.** Live sessions only.
- **History.** Sessions that are not live and were modified in the last 7 days
  (`--history-days`). Built when the page opens the fold-down. It asks the
  model nothing; it uses replies already stored.
- **Roots.** `~/.omp/agent`, each `~/.omp/profiles/*/agent`, and the legacy
  `~/.pi/agent`. The pi archive has no lease, so its sessions can appear only
  in history, and none is recent enough today.

### Transcript scan

Each transcript is read incrementally. The cursor stores device, inode, byte
offset, and a hash of the 4 KiB before the offset; a mismatch means the file
was rewritten and triggers a full rescan. A line without its newline is left
for the next scan. Unknown entry types are skipped. A header `version` above 3
marks the session unsupported: it is listed by title with no extracted facts.
Facts are stored per transcript with a rules version, so a change to the
extraction rules rescans everything once.

Subagent transcripts under the session's artifact directory are scanned too
and attributed to the session. Advisor transcripts are not.

### Objects

An object's identity is one of:

- **Anchored**: taken from a URL or a command result. GitHub keys are
  `owner/repo#number` (GitHub redirects between `/pull/N` and `/issues/N`, so
  one key covers both until looked up) and `owner/repo@sha`. A Slack key is
  workspace, channel, and thread timestamp.
- **Inferred**: a Slack thread known only from pasted text. It has a
  fingerprint and no URL.

An object's title comes from the source system (GitHub, through `gh`), from the
model, or from the key alone, such as `owner/repo#412` or
`Slack C0123ABCD · 12 Mar 10:42`. `inferred` is true when the model produced
the identity or the title, and the detail view says which. The model never
produces a URL, an anchored key, or a merge.

A GitHub comment or review anchor and a Slack reply are evidence on the edge to
their parent, not nodes; the edge keeps the anchor URLs.

GitHub lookups run only for objects linked at `viewed` strength or more. Open
objects are looked up again after 10 minutes, settled ones after a day.

### Edges from a session to an object

Strongest first:

| Kind | Evidence |
| --- | --- |
| `created` | Result of `gh pr create` or `gh issue create` |
| `branch` | The PR whose head is the branch checked out in the session's directory, when it is open or changed after the session began (branch names are reused) |
| `acted` | `gh pr merge`, `close`, `comment`, `review`, `edit`, or a `gh api` call that sends a body |
| `pasted` | A URL or pasted thread text in a user message |
| `viewed` | `gh pr view`, `diff`, `checks`; a `pr://` or `issue://` read |
| `mentioned` | The URL appears anywhere else |

Rules for `gh` commands, each drawn from a command seen in real sessions:

- The target is the first argument that is not a flag or a flag's value, when
  it is a number or a URL. Switches such as `--squash` take no value; any
  unknown long flag is assumed to take one, so `--limit 5` never invents a
  target.
- A command with no such target (a branch name, a shell variable, or no
  argument) takes the first PR or issue URL of its result.
- A successful call that runs `gh pr create` creates every PR its result
  prints for the first time. A loop can open several, and a PR the transcript
  already knew was not created by it.
- A failed `gh pr create` that prints an existing PR is graded `viewed`.
- A script handed to `sh -c` is read as commands; text quoted for any other
  program is not.
- `acted` records the attempt. The result of one command inside a script
  cannot be told apart, so a refused merge still counts.
- A number 0 names nothing; `pr://0` appeared in a real session.

A user message in a subagent transcript is the parent agent's task text, so
its references are `mentioned`, not `pasted`. Each edge keeps a count and up
to 20 sightings per transcript: entry id, byte offset, time, and the matched
text. `mentioned` edges are hidden by default and never relate two sessions.

Over the last 70 days of real sessions these rules gave 48 `created`, 7
`acted`, 8 `viewed`, 3 `pasted`, and 572 `mentioned` edges across 165
sessions, and related 57 of those sessions to at least one other.

### Relations between sessions

| Kind | Rule |
| --- | --- |
| `lineage` | `parentSession` or `continuationOf` in the header names the other session |
| `sharedObject` | Both link one object at `viewed` strength or more |
| `sameBranch` | Same repository and branch, other than `main`, `master`, or a detached `HEAD` |
| `fileOverlap` | At least three written files in common, making up at least 30% of the smaller session's writes. Housekeeping files (`README.md`, `flake.nix`, manifests, lock files) do not count: on real sessions they alone made up 40% of the file-overlap pairs |
| `initiative` | The model put both in one named group |

The branch is sampled with `git rev-parse --abbrev-ref HEAD` while a session is
live and remembered afterwards.

### Liveness and activity

Liveness is `live` (lease held), `notLive` (lease queried and not held), or
`unknown` (the root has no lease, or the query failed; the page then says
why). The daemon never infers an open session from a modification time.

Activity comes from the transcript tail, with no model:

- `waitingOnUser`: an unresolved `tool_approval_requested`, or an `ask` tool
  call with no result.
- `working`: the tail is a user message, a tool result, or a tool call with no
  result.
- `idle`: the tail is an assistant message that stopped or was aborted.
- `closed` or `interrupted` for a session that is not live, by its
  `session_exit` record and whether the tail was mid-turn.

### Original data

The database stores where each sighting lives, not its text. The detail view
reads the transcript when asked: an excerpt of at most 4 KiB around the match,
or the whole entry up to 256 KiB. An entry that a transcript rewrite removed
answers `410` with `evidenceUnavailable`; the object and its edge remain. For
an inferred Slack thread, the original data is the pasted message.

### Stored state

The database is a cache of four tables; every row can be made again.

| Table | Key | Holds |
|---|---|---|
| `transcripts` | file path | facts extracted from one transcript, with the rules version |
| `objects` | object identity | the GitHub record, or why there is none |
| `branches` | session id | the branch a session was last seen on |
| `model_replies` | question digest | the model's raw reply, and the task it answers |

Each row carries what cleaning needs, in Unix seconds: `created_at`,
`refreshed_at` (when its content was last written; `fetched_at` on objects)
and `used_at` (when a build last needed it, written at most once a day).
Transcripts and model replies also carry the `session_id` they belong to; a
reply that concerns several sessions has none, and an object has none
because many sessions link it. Rows from before these columns have no
`created_at` and count as used at the upgrade.

Once a day, and on the first refresh after a start, the daemon removes:

- any row no build has used for 30 days plus the history window;
- the facts of a transcript whose file is no longer found;
- the branch and the model replies of a deleted session, so what the model
  wrote about a session is deleted with it.

A session counts as deleted on evidence only: a transcript the daemon had
scanned for it is not found, and the session is not among those listed. Not
being listed is not enough, because a directory that cannot be read lists
nothing, and a file that cannot be examined is not taken as gone. A deleted
session with no such evidence, for example one whose rows predate the
`session_id` column, ages out with the unused rows.

### Model use

A build never waits for the model. It uses the replies already stored and
records the questions it still wants answered; at most two run at a time, and
the reply triggers a rebuild.

- **Name.** An omp title is kept verbatim. The model names only untitled
  sessions.
- **Summary.** A recap written after the latest user message is used as it is.
  Otherwise the model writes a summary from the title, the first prompt, the
  last five prompts, the latest assistant text, and the labels of strongly
  linked objects.
- **Initiatives.** One question takes every live session and the previous
  grouping, and returns named groups of two or more.
- **Slack title.** For a linked thread, from the user message around the link.
- **Slack thread.** For a user message with at least two lines that carry a
  time of day, whether it holds a pasted thread, and if so its title,
  participants, channel, and line range.

Rules:

- Each question has a digest of the model and the inputs that decide it. A
  reply is stored under the digest whatever it says, so a question is asked
  again only when its inputs change.
- Each reply is parsed into a typed value. A reply that does not parse, names
  an unknown session, assigns a session twice, or gives a line range outside
  the message is no answer: the session stays unnamed or ungrouped, and no
  object is created.
- A call that fails outright is not stored; model use pauses for five minutes.
- A paste in the same message as exactly one Slack link describes that linked
  thread and creates no second object.
- Two pastes are one thread when they share three identifying lines or half of
  all their identifying lines. Lines are normalized; those under 20 characters
  identify nothing unless the paste has no longer ones.

### Web page

Static assets are embedded in the binary. The page reads as a hierarchy: the
repository or folder a session runs in, the session, and the objects it
links.

- **Map.** The server draws it as SVG. Each repository, or folder outside
  one, is a box titled with the repository, the folder, and the branch. Its
  sessions are rows that say what the session is doing and its terminal.
  Objects are on the right, ordered by the mean position of the sessions that
  link them. Link colour and dash show the kind; arcs on the left join related
  sessions, including members of one initiative, which can sit in different
  folders. A legend above the map names the dots and the lines.
- **Detail panel.** Always shows the selection, or else the first open
  session: its summary, where it runs, its linked objects under plain
  headings, and its related sessions. Mentions stay folded.
- **Words.** The page says "looked at", "changed" and "you pasted" for the
  `viewed`, `acted` and `pasted` kinds, and the filter reads "Links shown".
- **Narrow screens.** Below 900 px the map is hidden and the sessions are
  cards under folder headings. The history fold-down always uses cards.
- **Conversation.** A session opens to its conversation, with a reply box
  under it. The details are a second tab, and "Only this session" hides the
  map. On a narrow screen, opening a session scrolls to it.

About 1000 lines of plain JavaScript add selection, the two filters, the
history fold-down, the conversation, and live refresh over server-sent
events. The first version showed a bare diagram above a second list of the
same sessions, with no headings, legend or grouping, and was hard to read.

### Conversation and replies

- **Reading.** `GET /api/sessions/{id}/conversation` reads the transcript
  from its end and follows parent ids from the conversation's last entry, so
  abandoned branches are left out and a long session costs only the turns
  asked for. The last entry is not always the last line: omp appends the
  record of a side model call (a title, a task label) to the entry that
  started the call, which may be turns back. In 150 recent transcripts the
  last line pointed at a stale end 141 times, in 59 files; the reader
  therefore skips a `model_usage` record that does not extend the end.
  An assistant turn is everything up to the next user message; its latest
  60 steps are sent, tool calls with the start of their output. Thinking is
  left out. Works for every session, open or not.
- **Replying.** omp has no way to put a message into a running session from
  outside. The extension connects each interactive session to a Unix socket
  in the state directory and speaks JSON lines: `hello {session, working}`,
  `partial {text}`, `changed`, and `result` one way; `command` (prompt or
  abort) and `ping` the other. A message sent during a turn is queued as a
  follow-up.
- **Outcomes.** The daemon waits 10 s for the session's answer: 204 done,
  409 no terminal connected and nothing sent, 502 the session refused and
  why, 504 unknown. Unknown covers a command that was sent and never
  answered, whether time ran out or the terminal's connection closed: the
  session may have acted. The daemon never resends. The page says the
  outcome is unknown, as it does when its own request to the daemon fails,
  and may send again: each message carries an id the page made, a resend of
  the same text reuses it, and the extension takes a message under one id
  only once (it remembers the last 64, until its omp exits).
- **Live text.** omp writes a message to the transcript when it is complete.
  Text in progress comes from the extension (the last 8000 characters, four
  times a second) and is shown below the turns until the finished message
  is read.
- **Limits.** A session started before the extension was installed can be
  read but not answered until it restarts. A session with no message yet has
  no transcript and is not listed.

### Interfaces

- `switchboard serve [--port] [--poll-seconds]`.
- `switchboard dump [--session <id>] [--history]`: print the graph as JSON
  once. It asks the model's open questions before printing.
- `switchboard login-url [--port]`: print the address that signs a browser
  in.
- Flags for the state directory, session roots, history window, model, and the
  `omp`, `gh`, and `git` binaries, plus `--no-llm` and `--no-network`.
- `services.switchboard` in Home Manager: `enable`, `package`, `port`,
  `model`, `ompBin`, `ghBin`, `gitBin`. Enabling it also installs the
  extension at `~/.omp/agent/extensions/switchboard`.
- The extension reads `SWITCHBOARD_STATE_DIR` (default
  `$XDG_STATE_HOME/switchboard`), skips a session when
  `SWITCHBOARD_DISABLED=1`, and adds `/switchboard` to show its connection.

## Security

- Session transcripts are untrusted input. Model calls run with `--no-tools`,
  so injected text can at worst corrupt a label or fabricate an object that is
  marked inferred. The page inserts model output and excerpts as text, the SVG
  is escaped by the server, and links come only from the extractor.
- The page returns transcript text, which can hold secrets, and can type into
  sessions that run tools without asking. Being a process on this machine is
  therefore not enough: every request but the page's own three files must
  show a 256-bit token kept in the state directory (mode 0600).
  `switchboard login-url` prints an address with the token in its fragment;
  the page trades it for an `HttpOnly`, `SameSite=Strict` cookie named after
  the port, and removes it from the address. A bearer header also works.
- The server binds loopback only, refuses a request whose `Host` is not its
  own (DNS rebinding) or whose `Sec-Fetch-Site` is neither `same-origin` nor
  `none`, and sends no CORS headers and a `default-src 'self'` content
  security policy. A request that changes anything must also come from this
  origin: `Sec-Fetch-Site: none` and a foreign `Origin` are refused.
- The extension socket is mode 0600, so only the user's own processes can
  claim to be a session. A claim is a session id; the daemon sends a command
  only to the connection that claimed that id, and the extension refuses a
  command for a session its terminal no longer shows.
- The database holds titles, summaries, lookup records, model replies, file
  paths, and line hashes, but no transcript text. A directory it creates is
  mode 0700, and its files are mode 0600.
- `gh` reads its token from the keyring; the daemon never sees it.
- Remote access is out of scope. A loopback token is not enough for it: any
  exposure through Tailscale Serve needs the omp-phone pattern (WebAuthn and
  a private-tailnet check).

## Verification

`cargo test` drives `switchboard dump` and the HTTP API against synthetic
session directories, with `omp`, `gh`, and `git` replaced by stand-ins that
print fixture files. It covers edge grading, liveness, activity, subagents,
Slack links, appends and rewrites, unsupported versions, relations, the branch
edge, history, the drawn graph, object detail and evidence, the request
guards, sign-in, the conversation, replies through a stand-in extension on
the real socket, the single-process lock, and every model task with usable,
unusable, and failing replies. Seeded property tests cover the label limit,
XML escaping, and the law that incremental scans equal one full scan for any
split of a transcript into appends. The Nix build runs the same tests. The
extension has its own tests (`node --test`, a flake check) against a
stand-in daemon and a stand-in omp host.

Checked by hand in a browser against the real sessions: the list, graph,
panels, filters, history, and related-session navigation, at desktop and phone
widths, with no console errors. Replies were checked against a real omp
session with the extension loaded. With the Nix-built binary and the
packaged extension: a message typed on the page and its answer, the note on
a session that is not connected, and one message id sent twice arriving
once. With a development build: the answer streaming in, Stop, sending by
keyboard alone, the phone width, and the daemon stopping and restarting
under an open page.

## Departures from the first plan

- **File overlap** uses the share of the smaller session's writes, with at
  least three files, instead of a Jaccard index of 0.3. On real sessions the
  Jaccard rule found no pair at all.
- **Recaps** come from the transcript, not from `history.db`.
- **The summary question** leaves the latest assistant text out of its digest,
  so a summary is written once per user prompt rather than once per turn.
- **The initiative question** leaves summaries out of its digest for the same
  reason.
- **Excerpts** load per sighting through
  `/api/objects/{id}/sightings/{n}` rather than inside the object response.
- **An aborted turn** counts as idle.
- **`dump`** cannot share a state directory with a running daemon.
- **The graph** is server-drawn SVG rather than Cytoscape.js.

## Stage 4, not started

An omp extension with `/graph` (open the page) and `/link <url>`, which would
append a namespaced `custom` entry that the daemon reads as a `pinned` edge.

## Risks

- **Slack rules are untested.** No Slack link or paste exists on this machine.
  The candidate rule, the prompts, and the merge thresholds need real pastes.
- **Format drift.** The reader depends on omp's session format, pinned at
  19.1.0 in `pins/omp.json`.
- **Lease coverage.** Only a session that has written holds a lease. A freshly
  opened session with no turn is invisible until its first reply.
- **Model cost.** Bounded by stored replies, the gap-only rule, and the absence
  of model calls for history. A summary is still one Opus call per user prompt
  in each session that is mid-turn.
- **Label width.** The SVG does not measure text, so a label of wide glyphs can
  overrun its box.

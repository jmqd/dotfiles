# Switchboard Design

Status: **v0.1–v0.3 built through Phase 9; see [v0.2 & v0.3 Design](#v02-design) below.**

The code is in [`projects/switchboard`](../projects/switchboard). The first
half of this document records the v0.1 build; the second half
specifies v0.2.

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
session runs inside omp rather than the daemon: it is the only way to type
into a running session.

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
- **A held session cannot be joined, only forked.** A second omp process that
  resumes a held session over ACP (`session/resume` or `session/load`) gets no
  error. At its first write omp moves it to a new session file with
  `parentSession` set and keeps answering to the old id; the held file is
  untouched. `session/fork` of a held session returns the id of the fork it
  writes to. Forking a 23 MB session that was open in a terminal also left a
  first copy that no process holds.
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
- **omp's advisor reads headless calls too.** With `advisor.enabled` in the
  user's omp settings, a second model reads each `omp -p` turn before the
  process ends, and its notes can start a second turn. For one question
  that was 3 s or more of waiting and a second model call. No flag turns it
  off, so the daemon passes `--config` with a settings overlay that does
  (`omp-model.yml` in the state directory). A review suggestion then took
  2.9 s where it had taken 6.6 s.
- **A smaller model suggests sooner, and some of its replies break.**
  Measured on 2026-12-06 through the daemon, with the advisor off, on a
  sandbox repository of six changed files and five sessions.
  `anthropic/claude-opus-5-5:low` suggested in 2.9 s (median of 5) and
  `anthropic/claude-haiku-5-5:off` in 2.1 s. 3 of Haiku's 111 replies were
  not JSON, so nothing was suggested, against none of Opus's 19. Read
  by hand, 3 of Haiku's 57 suggestions had a plan that differed from their
  words, against 1 of Opus's 30. With thinking on, Haiku was no quicker:
  3.4 s for 5.5 at `low`, about 14 s for 4.5 at `minimal`. So suggestions are
  asked of the main model (`--model`) unless `suggestModel` names another.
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

A build waits only on local disk and the database. It gathers the session
files, transcripts, terminal breadcrumbs and artifact files, then derives the
graph from them and from what the engine holds, waiting on nothing. Every
program run for data is a fetch on a background task, at most one of each
kind at a time, whose result the task applies before the next build:

- **Liveness**: the omp lease query, `claude agents`, and `lsof` for the
  other harnesses. Asked each poll, when a session's link or hosting
  changes, and at once when a session is listed that the latest reading does
  not cover.
- **Worktrees**: `git rev-parse` and `git remote get-url` for the directory
  of each session shown, `git status` for open sessions' worktrees every
  30 s, and `git worktree list` and the status of idle sibling worktrees
  every 5 minutes, at most 16 idle ones per fetch, four git processes at a
  time.
- **GitHub**: see Objects.

A liveness reading is applied to the sessions listed; only a session that
opened calls for a new gather, so an unchanged reading costs nothing. A
fetch whose task stops is not run again for 30 s.

A transcript is scanned only once git has said whether its directory is in
a repository: bare `#123` refs resolve against that repository, and facts
are kept by byte cursor, so a scan made before would lose them. A git that
did not start or finish has said nothing; the directory is asked again
after 30 s. Until then the session shows the facts the database holds. The
daemon's first graph comes after one liveness reading, the probes of the
open sessions' directories and their scans, run side by side, so an open
session never shows as `unknown` first and reappears; the history's
directories and idle sibling worktrees follow in the background.
`switchboard dump` and the commands that work without a daemon run every
fetch the graph waits on before they print it, GitHub last.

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

The tail of each transcript also records, with no model:

- **The entry that ended the turn**, by entry id and time: the final reply,
  or for Codex its `task_complete` or `turn_aborted` event. omp appends side
  records such as `model_usage` after a turn, so the file's modification time
  cannot say when the turn ended. Codex entries have no id and Antigravity
  step numbers repeat, so for them the id is built from the line's byte
  offset.
- **A failed turn**: the latest model call ended in an error that nothing
  after it recovered from. A later user message, tool result, or reply clears
  it. omp writes `stopReason: "error"` with `errorMessage` and sometimes
  `errorStatus`. Local transcripts hold 1,285 such replies, mostly retried
  and recovered, and 65 transcripts end on one. The Antigravity CLI through
  ACP writes the error as the reply text instead
  (`⚠ RESOURCE_EXHAUSTED (code 429): …`, or `⚠ Verification Required`)
  with no output tokens. Claude Code marks its
  made-up error replies `isApiErrorMessage`, and the Antigravity CLI writes
  `ERROR_MESSAGE` steps. No Codex or Gemini CLI transcript on this machine
  records a failed call, so theirs is never set. The failure keeps provider,
  model, HTTP status when known, the error on one line (the sentence inside a
  JSON body or the heading of an HTML page), and the entry. Go error chains
  name the request before the cause (`Post "https://…": read tcp …`), so
  quoted URLs are dropped, and a message still longer than 200 characters
  keeps its head and its tail.
- **A retry in progress**: an omp error reply that carries `retryRecovery`
  with `kind: "auto-retry"` is no failure; omp is retrying, and the reply
  that recovers follows. The session is working.
- **A trailing question**: the turn ended normally with no tool call pending
  and the last line of the reply, past trailing emphasis, backticks, quotes
  and closing brackets, ends in `?`. A reply that ends in a fenced block ends
  in code. The rule misses a question followed by a closing remark and takes
  a rhetorical question for a real one.

Each transcript also sums the tokens and cost of its model calls, side calls
such as titles and recaps included, by UTC hour, provider, and model, so the
page can group the hours into the user's local days. Cost is kept in
millionths of a dollar so sums are exact. A call whose cost is not recorded
counts as uncosted, and no price is guessed:

- **omp** records each call's cost. It writes a cost of 0 when it has no
  price for the model (54,338 `openai-codex` calls and 893 Anthropic calls
  here), so a call with tokens and a cost of 0 is uncosted. A continuation
  or fork starts with its parent's entries copied verbatim, ids, times and
  usage included; their spend is the parent's, so entries older than the
  file's header are not counted again.
- **Claude Code** writes each content block of a reply as its own entry with
  the reply's usage; each reply counts once. When a run ends it writes a
  `cost-state` with the session's running cost per model. What a model's
  cost grew by since the last one is charged to the hour of the entry before
  it (a `cost-state` has no time), and a lower cost starts a new baseline, so
  nothing counts twice. The replies of that model it covers stop counting as
  uncosted. Its cost includes side calls Claude Code makes without writing a
  reply, which add cost but no calls or tokens. A model with tokens and no
  cost has no price, and its replies stay uncosted. Unverified: whether a
  `cost-state` includes the calls of subagents, whose transcripts have no
  cost of their own. No transcript on this machine has subagents, and
  third-party accounts disagree. If it does, a subagent's calls stay
  uncosted after its session's cost already paid for them, so the session
  is flagged incomplete when it is not. To check, compare a `cost-state`'s
  per-model tokens with the replies of the session and its subagents.
- **Codex** reports a running total and the call it adds. Parallel turns of
  `codex exec` interleave their totals, which go up and down, and a reading
  can repeat, so each call's own count is added once per distinct total,
  remembering the last 256. A forked rollout replays its parent's counts
  before its first turn starts; those add nothing.
- **Gemini CLI** counts each model message once at its last written value,
  including messages a rewind later removed: they were billed.
- **The Antigravity CLI** records tokens on each reply and compaction.

A session's spend on the graph (`/api/graph`, `/api/history`, `dump`) adds
its subagents' transcripts to its own, merging rows of the same hour,
provider and model. It is absent when the transcripts record no call and
every one of them was read:

```json
"spend": {
  "total": {"calls": 3, "uncosted": 1, "input": 30, "output": 60,
            "cacheRead": 300, "cacheWrite": 0, "costMicros": 750000},
  "rows": [{"hourStart": 1767225600, "provider": "anthropic",
            "model": "claude-opus-5-5", "calls": 2, "uncosted": 0,
            "input": 20, "output": 40, "cacheRead": 200, "cacheWrite": 0,
            "costMicros": 750000}],
  "unreadTranscripts": 0
}
```

Rows are sorted by hour, provider and model; `hourStart` is the start of
the UTC hour in Unix seconds. An unknown hour, provider or model is
`null`. `unreadTranscripts` counts transcripts of the session or its
subagents whose facts are not held, because a scan failed or has not run
yet. `costMicros` is a lower bound whenever `uncosted` or
`unreadTranscripts` is not zero, so the page shows both beside every cost
it sums.

A session's edge to an object carries `evidence`, the strongest kind its
transcripts gave the link, beside `kind`: a pin or the session's branch
raises `kind` to `pinned` or `branch`, and `evidence` keeps `acted` or
`created`. It is absent when only a pin or the branch links them.

A session that closed or was interrupted keeps the `failure` its last turn
ended in, with no `reason`: it needs nothing of the user, and the inbox,
alerts and the topbar's stalls count only open sessions that failed.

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

Lookups go in requests of 16 items at first and never more than 32, three
requests per fetch, through `gh` with a 20 s limit (GitHub stops a query at
10 s). A request that fails because GitHub gave out (a server error, a
timeout, a body that is not JSON, a rate limit) halves the next request;
`gh` missing or signed out does not. Any failure pauses lookups for 5 s,
doubling up to 5 minutes; a lookup that succeeds ends the pause and grows
the requests by 4 items again. Discovery is paced apart: it is light, and
its success says nothing of lookups. Requests that succeeded before one
failed are kept. Discovered pull requests are looked up again on the same
schedule as linked objects, since checks and mergeability change without
`updatedAt`. A history build's lookups are asked for once. The engine
keeps the health of lookups and of discovery (last success, failures in a
row, last error, next try) for the page.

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

Evidence says what a session touched, not what it is for: a session that
works on one pull request looks many others up. So each edge also says
whether the session is about the object (`main`). A pinned object always is.
For the rest the model picks (see Model use) among the edges of kind
`viewed` or stronger and up to six objects the session only mentions, each
at least three times and in the repository it works in. An agent that works
on a pull request through git never touches it with `gh`, so the session
only names it; what it names from other repositories is reading matter.
Before the model's first pick, and when its reply is unusable, the objects
with the strongest kind of evidence are main, most touched first, at most
three, and a `mentioned` object never is. While the model is asked again
because the links changed, its last pick stands for the objects still
offered, so the tags do not jump to the evidence and back. A session with
no known repository is offered no mentions. Only main objects show as a
session's tags and in its workstream. Every edge stays under Details, in
the topology and in the relations between sessions.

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
`unknown` (the root has no lease, the query failed, or no reading has
covered the session yet; the page then says why). The daemon never infers
an open session from a modification time.

Activity comes from the transcript tail, with no model:

- `waitingOnUser`: an unresolved `tool_approval_requested`, an `ask` tool
  call with no result, an ACP permission request, or a turn that ended on a
  question. The session's `waiting` says which.
- `failed`: the turn ended in an error nothing recovered from; `failure`
  holds the provider, model, status and message.
- `working`: the tail is a user message, a tool result, or a tool call with
  no result; or the session's omp extension says omp is retrying the failed
  call the tail ends on. omp marks such an error as retried only once the
  retries end, so the transcript alone cannot tell.
- `idle`: the tail is an assistant message that stopped or was aborted.
- `closed` or `interrupted` for a session that is not live, by its
  `session_exit` record and whether the tail was mid-turn.

Approvals and asks come before a failure, and a failure before a question.
A session's `reason` says on one line why it needs the user; rows, the
inbox and notifications show it. `stateDigest` keys its inbox item, triage
mark and alert: the activity and the entry the state stands at (the
question, the failure, the end of the turn), not the file's modification
time, which side records move. Errors in a row with nothing between them,
as when a harness retries a call several times, are one failure keyed by
the first. Two or more open sessions that failed on one provider with one
status make one of the graph's `stalls`, so the topbar can say that a
provider out of quota stopped three sessions. `R` on the page asks a
failed session to try again. No harness takes a retry command from a
client (omp's RPC mode has none), so the page sends `sessionRetry` with the
session and the `stateDigest` it shows. The daemon refuses unless the session
is open, failed, and still at that digest, words the message naming the
error, and derives its message id from the session and digest, so asking
again about one failure, from any page, is delivered once.

Alerts are the inbox items about a session that needs the user now: a
permission or approval, a question, a failure, a finished turn not yet
seen. Each carries `at`, when it was first listed, kept in the `alerts`
table across restarts and forgotten 7 days after it is last listed. A new
alert's `at` is its entry's time, but after the last graph the daemon
handed out and no later than the graph that lists it, so a client holding
that graph's `generatedAt` as its mark sees it as new, once. `generatedAt`
only grows, even when the clock steps back. Before a graph goes out, the
daemon writes down its `generatedAt` and the alerts it lists for the first
time, so a restart neither repeats nor loses one.

### Original data

The database stores where each sighting lives, not its text. The detail view
reads the transcript when asked: an excerpt of at most 4 KiB around the match,
or the whole entry up to 256 KiB. An entry that a transcript rewrite removed
answers `410` with `evidenceUnavailable`; the object and its edge remain. For
an inferred Slack thread, the original data is the pasted message.

### Stored state

In v0.1 the database was a cache of four tables; every row could be made
again. Later phases add tables, such as `pinned_edges`, `overlap_mutes` and
`watches`, that hold what the user decided and cannot be made again.

| Table | Key | Holds |
|---|---|---|
| `transcripts` | file path | facts extracted from one transcript, with the rules version |
| `objects` | object identity | the GitHub record, or why there is none |
| `branches` | session id | the branch a session was last seen on |
| `model_replies` | question digest | the model's raw reply, and the task it answers |
| `alerts` | inbox key and state digest | when the alert was first listed, and when last |
| `published` | one row | `generatedAt` of the latest live graph handed out |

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
- **Main objects.** For a session with two or more objects to choose from,
  which of them it is about: at most three, or none. The question lists up
  to twelve objects with kind, title, state, evidence and count, beside the
  session's title, first prompt and last five prompts. Each object has a
  name (`o1`, `o2`) and the reply picks by name: asked for numbers, the model
  answered with the numbers of the pull requests. Its digest holds the first
  prompt and each object's key and evidence, so it is asked again when the
  links change and not at each prompt. On two real sessions the replies
  named the two pull requests one session was rebasing, both only
  `mentioned`, and the three of the stack the other was writing, leaving out
  four it had looked up.
- **Slack title.** For a linked thread, from the user message around the link.
- **Slack thread.** For a user message with at least two lines that carry a
  time of day, whether it holds a pasted thread, and if so its title,
  participants, channel, and line range.

Rules:

- Each question has a digest of the model and the inputs that decide it. A
  reply is stored under the digest whatever it says, so a question is asked
  again only when its inputs change.
- Each reply is parsed into a typed value. A reply that does not parse, names
  an unknown session, assigns a session twice, picks an object that was not
  offered, or gives a line range outside the message is no answer: the
  session stays unnamed or ungrouped, its main objects are the ones with the
  strongest evidence, and no object is created.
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
- **Spend.** The Details tab shows a session's cost with its subagents',
  then `+ N uncosted calls` when any call had no recorded cost and
  `+ N transcripts not read` when any could not be read; a rail row adds
  the cost to its foot, as `≥$1.20` when either is so.
- **Journal** (`SPC v j`). One section per local day, newest first: today,
  and every day on which a session made a model call, began, or last wrote
  its transcript, from the first local midnight at or after the history
  window's start (now less its days of 24 hours, so a change of daylight
  saving time moves nothing). A day before that is only partly covered and
  is left out. An hourly spend row counts on the local day its UTC hour
  starts on, and a row with no hour on the day the transcript was last
  written. Where the time zone is a part of an hour off UTC (:30, :45), a
  straddling hour lands on the day it starts, and the view says day
  boundaries are approximate to the hour. Each day sums its spend by
  provider and model and by workstream, and lists its sessions, last
  written first, with harness, repository and branch, activity
  (`closed, failed` for one that closed on a failed turn), its spend that
  day, and under it the PRs and issues whose `evidence` is `created` or
  `acted`. A session with transcripts not read counts them on each of its
  days. Open sessions come from the graph; closed ones from
  `/api/history`, loaded when the view opens and again whenever the
  graph's `historyDigest` (which closed sessions the window holds, and
  when each was last written) differs from the loaded one's, or the last
  load failed. A load asked for while one is under way follows it. A note
  says while it loads, or why it failed: the daemon's error, a status it
  answered, or no answer, and, with an older copy shown, when that was
  loaded. The view is built again only when the graph, the history, its
  load state, or the date changes. With the stage focused,
  `j`/`k`/`gg`/`G` move a cursor over the session and object rows and
  `Enter` or `l` opens one in the workspace.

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
- **Memory.** The reader indexes the transcript backwards a megabyte at a
  time, keeping only each entry's id, parent and role, and parses in full
  only the entries on the path it returns; an entry over 8 MiB is shown by
  its size. Measured on 2026-12-11 on a fresh daemon, reading a 20 MB
  transcript through to its start (an unknown `before`): one read raised
  the daemon's peak from 13 MB to 69 MB before and from 11 MB to 15 MB
  after; 32 at once peaked at 859 MB before and 47 MB after, with the same
  pages returned. At most four transcript reads run at once, since a read
  the page has given up on still runs to its end, and the page aborts its
  request when another session is opened. Every transcript line, agent
  frame and subprocess output has a length limit (32 MiB, 64 MiB and
  64 MiB).
- **Replying.** omp has no way to put a message into a running session from
  outside. The extension connects each interactive session to a Unix socket
  in the state directory and speaks JSON lines: `hello {session, working,
  model, thinking, modes}`, `catalog {commands, magicWords}`,
  `partial {text}`, `changed`, and `result` one way; `command` (prompt,
  abort, or a control: see Phase 10) and `ping` the other. A message sent
  during a turn is queued as a follow-up.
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

- Session transcripts are untrusted input. Most model calls run with
  `--no-tools`, so injected text can at worst corrupt a label or fabricate an
  object that is marked inferred. Two go further: leverage readers run with
  tools that read the repository, and a watch delivers a model-written prompt
  into its target session. The page inserts model output and excerpts as text,
  the SVG is escaped by the server, and links come only from the extractor.
- The page returns transcript text, which can hold secrets, and can type into
  sessions that run tools without asking. Being a process on this machine is
  therefore not enough: every request but the page, its static files and the
  sign-in request must show a 256-bit token kept in the state directory
  (mode 0600).
  `switchboard login-url` prints an address with the token in its fragment;
  the page trades it for an `HttpOnly`, `SameSite=Strict` cookie named after
  the port, and removes it from the address. A bearer header also works.
- `switchboard open` hands the token to nobody, because what a browser is
  started with shows among its arguments, which every user of the machine can
  read while the window is open. It writes a ticket (mode 0600) that works
  once, for two minutes. A Chromium `--app` window is started with a mode-0600
  page that leads to `/login/<ticket>`; the system opener gets that address
  itself. The daemon answers a ticket with the cookie and a page that moves
  on to the dashboard, then removes the ticket and the page. It does not
  redirect: a browser follows a redirect as part of a visit begun elsewhere
  and leaves a `SameSite=Strict` cookie out.
- The server binds loopback only, refuses a request whose `Host` is not its
  own (DNS rebinding) or whose `Sec-Fetch-Site` is neither `same-origin` nor
  `none`, and sends no CORS headers and a `default-src 'self'` content
  security policy. A request that changes anything must also come from this
  origin: `Sec-Fetch-Site: none` and a foreign `Origin` are refused. The one
  exception is a `GET` of `/login/<ticket>`, which arrives from the local
  page or the opener and is its own proof.
- It listens on `127.0.0.1` and `::1`. Some browsers try `::1` first for
  `switchboard.localhost` and would send the cookie, or a ticket, to whoever
  listens there, so the daemon never serves a port that someone else holds
  on `::1`: it does not start on a port it was asked for, and picks again
  when the system picked the port. A machine without `::1` is served on
  `127.0.0.1` alone. The cookie and the bearer header of `act` and the
  desktop wrapper still go to whoever holds the port while the daemon is
  down; a Unix socket for those two and a cookie that lasts one run would
  close that, and are not built.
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

## Risks (v0.1)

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
   - **`AcpDriver` (`src/acp.rs`)**: one shared Rust JSON-RPC client driving all
     sessions spawned, forked, or resumed inside Switchboard (`session/new`,
     `resume`, `fork`, `close`, `prompt`, `cancel`, `session/update`, and
     `session/request_permission`). Closed sessions carry
     `ControlMode::ResumableViaAcp` and wake lazily into ACP when answered from
     the composer. The daemon first asks omp who holds the session: one that a
     terminal took since the last look would be resumed into a hidden fork
     (see Findings). Resumes of one session take turns, and a reply waits
     out a resume under way: the agent of that resume may hold the session
     before the daemon lists it as hosted, and would be taken for a terminal.
     A session open in a terminal without the bridge is answered through
     `session/fork`: the reply goes to the fork and the terminal's copy is
     marked superseded. A session takes one
     `session/prompt` at a time; a second
     one makes `omp` cancel the turn it is in. A message sent during a turn
     therefore goes out as `omp`'s `_session/steering` (`steer`, or
     `_meta.steering.queue: "followUp"`) when `initialize` answered
     `_meta.steering.supported` beside `agentCapabilities`, and falls back to a
     prompt when the agent answers `promptRequired`. For other agents the
     message waits in the daemon and becomes the next turn. Aborting drops
     what waits.
   - **`OmpTuiBridge` (`extension.sock`)**: kept and upgraded for live WezTerm
     `omp` sessions, exposing `deliverAs: "steer" | "followUp" | "aside"`,
     queued-message visibility, and approval/`ask` cards. Live external TUIs in
     other harnesses are readable live and offer 1-click `Fork via ACP` (or
     `Resume via ACP` once closed).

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
- **Tidying a repository's worktrees** (`src/tidy.rs`, `SPC a t`, the
  worktree view's **Tidy Worktrees** button, `GET`/`POST
  /api/worktrees/tidy`): a previewed plan, then an apply of the entries the
  user ticks. The plan reads `git worktree list --porcelain -z`, finds each
  linked worktree's administrative directory by the `gitdir` files under
  the common directory, and for each linked worktree reads
  `git status --porcelain=v2 -z --untracked-files=all` (its digest pins the
  plan), the ignored files that would go to the Trash (counted within one
  filesystem and a time limit), and whether HEAD is in the default branch
  (`origin/HEAD`, else `main`, else `master`) or, when detached, in any
  branch or tag; four worktrees are read at once. It keeps the main
  worktree, a bare repository, a locked worktree, one where a session that
  may be running works, one holding another listed worktree, one with a
  rebase, merge, cherry-pick, revert or bisect under way, one whose
  administrative directory holds submodule repositories (`modules/`), one
  with unresolved conflicts, one whose state cannot be read, and one whose
  untracked files pass 50 MB, 10 MB in one file, or 10,000 files.
- Removing moves the folder, then the administrative directory (as
  `<folder's Trash name>.git-worktree`), into `~/.Trash` or the XDG trash
  (with `.trashinfo` in local time) by `rename(2)` with `RENAME_NOREPLACE`
  after checking both are on the Trash's volume; moving both back restores
  the worktree without `git worktree repair`. A record whose directory is
  gone has only its administrative directory moved. `git worktree prune`
  never runs: it would delete every prunable record's index, reflog,
  per-worktree refs and submodule repositories, not just the chosen one's.
- A rescue builds what `git stash` would from a uniquely named copy of the
  worktree's index (a copy keeps file stamps, so only changed files are
  hashed): `write-tree` and `commit-tree` of the index when it differs from
  HEAD, then `add -A`, `write-tree` and `commit-tree -p HEAD -p <index
  commit>`, and a create-only `update-ref` of the planned
  `rescue/<directory>` (numbered when taken). No hook runs and the
  worktree's branch and index stay as they were. A record of a missing
  directory detached at a commit no ref holds is rescued the same way, at
  that commit. A merged branch that is not the default and is checked out
  nowhere else is deleted with `update-ref -d` at the planned commit.
- Apply runs in its own task, so a closed tab does not stop it. It reads
  the repository once by the plan's main worktree, then reads each entry
  again and skips it when HEAD, the branch, the status digest, liveness,
  the action, the branch deletion or the rescue name changed; liveness is
  checked again right before the move. Entries run one at a time; each
  reports done, skipped or the failed step with git's message, and every
  rescue, move and deletion is logged at info.

### Workstreams, graded overlaps, and consolidation

Session relationships split into two orthogonal layers:

1. **Workstreams (grouping & summarization)**: deterministic seed groups (shared
   PR stack, session lineage, an overlap, sessions in one checkout on one
   non-trunk branch, or pinned group) merged by the model into named
   workstreams, each with a 1–2 sentence cross-session summary. Every live
   session belongs to a workstream or an explicit ungrouped list; `think::group`
   waits for initial per-session summaries before caching and tolerates
   duplicate model assignments by keeping the first group.
2. **Graded overlaps (collision detection)**:
   - Inside one `Worktree.root` the checkout's branch, pull request, history
     and uncommitted files belong to every session in it, so sessions sharing
     a worktree on purpose stay quiet. Only a file that two or more of them
     edited and that is uncommitted now is a collision: the worktree gets one
     high `SameWorktree` overlap, whose sessions are those that collide and
     which lists, per colliding file (by its place in the repository), the
     sessions that edited it. Its id comes from the worktree path, so it
     stays while sessions join or leave it.
   - Across separate checkouts overlaps are pairs, with an id from the two
     session ids:
     - `SharedPullRequest` (high): both link one open PR at
       `Created | Branch | Acted` (or both `Pasted`). Read-only `Viewed`
       never raises an overlap.
     - `SameBranch` (high): both on the same non-trunk branch.
     - `CrossBranchFiles` (medium): overlapping non-housekeeping files
       edited or left uncommitted, by their place in the repository across
       worktrees of one repository (predicting merge conflicts).

Overlaps render as calm badges on workstreams and sessions; high ones also
enter the inbox, keyed by overlap id, and a dismissed one comes back when its
sessions or colliding files change. Triggering
`Consolidate` (`SPC g c` or group menu) on overlapping or marked (`m`) sessions
offers three unforced choices:

1. **Fold into survivor**: draft a structured handoff brief (summary, prompts,
   edited/dirty files, conclusions) from donor session(s) into the survivor's
   composer, then optionally close the donor and record `superseded_by` in Turso.
2. **Distill into fresh ACP session**: start a clean `session/new` ACP session
   with a synthesized brief from the selected sessions and current PR state, and
   retire the donors.
3. **Mute overlap**: record the exact sessions of an intentional overlap
   (e.g. author + reviewer on one PR) in Turso (`overlap_mutes`, keyed by the
   sorted session ids). A session works in one worktree, so those ids name
   one overlap; once a session joins or leaves it, it shows again.

### Daemon-authoritative actions & Nix packaging

- **`POST /api/actions` & CLI parity**: every consequential action runs in the
  daemon—ACP/bridge session commands, `PinObject` / `UnpinObject`,
  `MuteOverlap`, `MarkSuperseded`, `OpenUrl` (`/usr/bin/open` on Darwin,
  `xdg-open` on Linux, strictly allowlisting `https://` and `slack://`),
  `OpenEditor` (`emacsclient -n +line path`), and `FocusTerminal`, which is
  named but not built: the daemon answers it with 501. Decision 10 dropped
  the button that would use it, and the workspace mockup offers one again;
  build it or remove the action. When `switchboard serve` holds the Turso
  lock, `switchboard dump` and `switchboard act` route through the daemon
  using `state_dir/token`.
- **Incremental window host**:
  - **Step 1**: `switchboard open` launches a standalone `--app` window, signed
    in by a one-time ticket (`--class=switchboard` on Linux i3).
  - **Step 2**: `switchboard-desktop`, its own Nix derivation installed into
    `home.packages` (`PATH`) by `services.switchboard` alongside `switchboard`.
    On macOS it is an Objective-C `WKWebView` window in an app bundle
    (`Switchboard.app`, signed ad hoc; `bin/switchboard-desktop` runs it) with
    a menu-bar count of sessions that need the user; it says when the daemon
    does not answer and loads the dashboard once it does. The daemon decides
    what is new: each entry of the graph's `alerts` carries `at`, when the
    daemon first listed that reason, kept across restarts. The window keeps
    one mark, the `generatedAt` of the newest graph it has read (the first
    graph after launch only sets it), and posts a native notification, grouped
    per session, for each alert with `at` after the mark. A failed poll or a
    daemon restart therefore neither loses nor repeats one. A click opens
    `#session=<id>`. Its user agent names `SwitchboardDesktop/<version>`, so
    the page leaves notifications to it. On Linux it is a script around
    `switchboard open`.
    The global summon hotkey is not built.

### Modal Vi + `SPC`-leader UI & configurable keymaps

- **Keys first**: the page is driven from the keyboard. A new action is a
  command with a key before it is anything else; a button is optional and
  at most names that key, and nothing is reached only by pointing or
  hovering. Not all of the page meets this yet: following the links in the
  main pane still needs the mouse.
- **Layout**: persistent left **Triage & Workstream** rail (`Needs You`,
  `Overlaps`, `Workstreams`, `History`) beside a **1- or 2-slot main workspace**
  (wide conversation with a pinned 3-line summary/links/overlap header strip,
  side-by-side session comparison, or full-width Workstream Board / clustered
  SVG topology).
- **Hover & point detail cards**: mouse hover or pressing `K` in `NORMAL` mode
  opens a floating detail popover for any session, workstream, or object pill.
- **State primitives**: uniform `Entity` index, declarative `CommandRegistry`,
  `slots` with logical `point` per slot, Magit-style foldable `Section` nodes,
  `marked: Set<EntityUri>`, and keyed DOM patching by `data-uri` (never
  wholesale `replaceChildren` on SSE refreshes).
- **Modes & configurable keymaps**:
  - Modes: `NORMAL` (`Esc` from anywhere, including composer, keeping drafts),
    `INSERT` (typing in any text box), `LEADER` (`SPC` with
    `which-key` hints: `SPC s s` sessions, `SPC s n` a new session, `SPC p`
    PRs, `SPC o` objects, `SPC g` group/consolidate/pin, `SPC w` workstreams,
    `SPC TAB` last buffer), and `PICKER` (`Orderless`-style space-separated
    token narrowing with live slot preview).
  - **Chords (`web/keys.js`)**: a key that only begins chords opens what can
    follow it: `SPC s` waits, then `s` shows the sessions and `n` starts
    one. A key can also be bound on its own and begin longer chords. It then
    runs at once and leaves the menu open on what can follow: `SPC t` shows
    the watches and offers `w`, a new watch. Any other key closes that menu
    and is an ordinary key, so nothing waits on a timer to tell the two
    apart. `SPC s` is not bound that way: `n` would then start a session
    right after `SPC s` but move to the next review block at any other time.
  - **One text box (`web/textbox.js`)**: every place where something is
    typed is the same box, so the keys are the same everywhere: `Enter` does
    what the box is for, `Ctrl+Enter` its second thing (transform a reply,
    save long text), `Shift+Enter` a new line, `Esc` leaves. A box can show
    a suggestion in grey after what is typed (`→` takes it, `↓`/`↑` show the
    others) and list completions for the word at the caret, such as an
    `@`-mention (`↓`/`↑` choose, `Enter` or `Tab` takes one, `Esc` closes the
    list). The reply box keeps a history: `↑` on its first line steps back
    through the session's earlier prompts as far as its conversation is
    loaded, `↓` on the last line steps forward and then back to what was
    typed, and typing ends the stepping. Prompts the transcript holds only
    cut short are left out, so a recalled prompt is never sent cut. The line
    under a box names the keys that do something now.
  - **Built-in default keymap (`hjkl`)**: `h` left/fold, `j` down, `k` up, `l`
    right/unfold, `i` enter `INSERT`, `I` steer/insert at start, `K` hover card,
    `o` / `gx` `OpenUrl` daemon action, `m` mark, `Tab` fold, and `/` filter.
  - **Configurable keymap**: the daemon serves the active keymap from flags /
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
   - **Explicit agent-native watches & reactions (`SPC t`, `/api/watches`,
     `switchboard watch`)**: free-flow natural-language watch descriptions
     compiled into `EventTrigger`s (`Task: watch-compile`), edge-triggered on
     deterministic entity state fingerprints, evaluated by LLM
     (`Task: watch-evaluate`), and automatically delivered back as follow-up
     prompts into the target session.
   - **Durable projects & workstream memory**: persisted `projects`,
     `durable_workstreams` (`active` | `parked` | `done`, `summary`, pinned
     `decisions`), and `workstream_sessions` surviving closed sessions and
     seeding new ACP spawns inside a workstream.
6. **Phase 6 — Reviews through trueflow, asked for in words**:
   - **Review tab (`SPC s r`)**: the blocks of a session's commits that have no
     approval, as `trueflow review --json` lists them, read block by block
     (`n`/`p`, `a` approve, `x` reject, `c` comment, `e` editor). trueflow
     keeps every verdict; a rejection or comment also goes as a message to
     the one session whose edit tools wrote the file, and to no one when
     that is several sessions or none.
   - **Intent dialog**: `SPC s r` first asks what to read. The model suggests
     up to three answers (`Task: review-suggestions`), each with its plan,
     and reads other words as a plan (`Task: review-plan`). A plan is what
     `trueflow review` can be told: the session's commits, commits since a
     revision, uncommitted files or the whole tree; files and folders;
     kinds of block; a full or a focused pass. The model runs without
     tools: the daemon checks the plan against the working tree, makes the
     call, and the tab shows the command that was run
     (`/api/sessions/{id}/review?plan=`, `/review/plan`,
     `/review/suggestions`). Suggestions can be asked of a model of their
     own (`--suggest-model`, `services.switchboard.suggestModel`), since
     someone waits on them; without it, the main model answers both.
7. **Phase 7 — Sessions started from the keyboard**:
   - **New session (`SPC s n`, also `SPC a n`)**: a picker asks which
     harness runs it, then a dialog asks where it works and what it is told
     first. `/api/config` lists the harnesses, each with the command that
     starts its agent and, when that cannot be run, why: a harness whose
     agent is not installed says so in the picker rather than failing after
     the dialog. A session that is told nothing opens with the caret in its
     reply box.
   - **Before anything is said**: the daemon lists a session from the
     moment it starts one, and the agent writes nothing down until
     something is said. Until then its conversation reads as empty.
8. **Phase 8 — Decluttered UX, Direct PR/Review Discovery & Re-Topological Focus Graph (2026-12-06)**:
   - **Streamlined rail & topbar**: 5 single-row sidebar tabs — `Inbox (SPC n)`,
     `Sessions (SPC s s)` with an inline `[Flat | By Stream]` toggle,
     `PRs (SPC p)` (`Mine | All PRs`), `Reviews (SPC r)` (`review-requested:@me`),
     and `Objects (SPC o)` (Slack threads, Issues, Worktrees, Artifacts, Commits).
     Removed redundant `Board` view, folded overlaps into `Inbox` + inline
     warnings, moved local trueflow session review to `SPC s r`, and added
     bidirectional node linking on `SPC g l`.
   - **Direct GitHub PR discovery**: `github::discover` sends
     `is:pr is:open author:@me` and `is:pr is:open review-requested:@me` as a
     request of its own with only number, `updatedAt` and repository
     (every 3 minutes, stamped when sent so a failure is not resent at once);
     each field of the full set made the search slower, and all of them ran
     into GitHub's 10 s limit. Discovered PRs whose `updatedAt` differs from
     the held lookup are looked up in the regular batches, so open
     authored PRs and review requests surface immediately even before any
     local session mentions them, with `+ Drive in Session` /
     `+ Review in Session` spawning a backlinked local session on the PR's
     worktree/branch.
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
     a single composed LLM call (preserving the user's draft intact), and watches
     compile common triggers to deterministic zero-cost `WatchPredicate` checks
     while retaining `watch-evaluate` LLM fallback for fuzzy natural-language
     conditions.
9. **Phase 9 — A review queue, with the decisions that need a human picked out**:
   - **Work to read (`src/review_queue.rs`)**: for every open session the
     daemon works out, in the background, what its commits come to: how
     many commits, files and lines git counts, and the blocks without an
     approval with their reading time as trueflow lists them. A session
     with something left is in `graph.reviewQueue`, shown in the Reviews
     rail tab (`SPC r`) above the PRs that await a review. When trueflow
     cannot say, the entry carries why and git's sizes alone. A scan is
     made again when the session's head moves, when a verdict is recorded,
     and every five minutes while blocks are left; `--no-review-queue`
     turns scans off.
   - **Whose work it is**: a session's work is the commits of its own
     branch, or on a trunk the commits made since it started, which may be
     any session's (`mixed`). Only work that is a session's own gets an
     inbox item (`reviewDue`, named by the commit it stands at) and is
     read without being asked.
   - **Leverage reading (`src/leverage.rs`)**: each `--review-model`
     reads the commits alone, in the session's working tree, with tools
     that read and none that write, under the `leverage-review` skill's
     `brief.md`, which the daemon reads from disk for every reading
     (`--review-brief`). The first reader to answer then merges what they
     returned, without tools, into a typed report: the story of the code
     bottom first, the calls, the names and shapes with the readers'
     doubts, and at most seven flags, each with where it is, what was
     decided, what rests on it, what could be done instead and the one
     question to answer. A reader that fails is named and the report rests
     on the rest. A change over 600 KB is not read; narrowing the review
     narrows what is read.
   - **When a reading is made**: when asked for (`SPC s l`, again with
     `SPC s L`), and with `--review-auto` also for a session's own branch
     once the session has been quiet for three minutes, at most once in
     half an hour for one branch. One reading runs at a time. Readings are
     kept by the change they are of (`leverage_readings`), so two sessions
     on one branch share one.
   - **Answers**: a flag is answered with the review keys: it stands, it
     is to change, or a comment. The answer is kept with the reading, and
     the note of a rejection or a comment goes to the session that wrote
     the flagged file, as a block's does. A later reading holds what was
     answered before and the reader that merges is told, so that a flag is
     not raised twice. A reading that comes to no report does not take the
     place of one that did.
   - **Page (`web/leverage.js`)**: a session's Review tab shows the
     reading above trueflow's blocks, and `n`/`p` move over flags and
     blocks alike. `SPC s q` opens the next session in the queue.
10. **Phase 10 — omp's own commands and words from the page (2026-12-10)**:
   - **Two transports for omp**: a session in a terminal keeps the
     extension (`extension.sock`); a session the daemon runs moves from
     `omp acp` to omp's RPC mode (`omp --mode rpc`, `--resume <id>`,
     `--fork <id>`). ACP stays for agy, gemini and claude. RPC runs the
     whole prompt pipeline (built-in, extension, file and skill commands,
     prompt templates, magic words), queues steers and follow-ups itself
     (every prompt carries `streamingBehavior`, which omp reads only while
     streaming, so a turn omp starts by itself cannot refuse it), reports
     its queue (`queue_update`), model and thinking level (`get_state`),
     and lists its commands (`get_available_commands`,
     `available_commands_update`). **Stop** is omp's Esc
     (`abort_and_restore_queue`): what waited is dropped, as for ACP
     agents. A prompt omp has not acknowledged in time is an unknown
     outcome (504), and its id stays taken so a resend delivers nothing
     twice. omp's stderr tail goes into start failures and the log, as do
     its `notice` errors and `extension_error` frames. Its dialogs become
     cards: `select` and `confirm` are answered from the page; `input`,
     `editor`, `form` and `ask` are cancelled at once, since the page
     cannot render them yet, so a tool that asks fails instead of waiting
     on nobody.
   - **One set of controls (`src/control.rs`)**: compact, switch model,
     set the thinking level, plan mode on or off, goal start/pause/resume/
     drop, and paste into the terminal's composer
     (`POST /api/sessions/{id}/control`, with an optional `id` that makes
     a retry act once). The extension carries them out with `ctx.compact`,
     `ctx.models.resolve` + `pi.setModel`, `pi.setThinkingLevel`,
     `ctx.sessionModes.set` and `ctx.ui.pasteToEditor`; RPC with
     `compact`, `set_model` (`@role` through `get_model_picker`),
     `set_thinking_level` and `goal`. A compaction in a terminal is
     answered once omp asks extensions `session_before_compact`, which it
     does only after its own checks; one that ends before that was refused
     (nothing to compact, one already running), and the terminal says why,
     since omp's `ctx.compact()` resolves either way. Over RPC omp's
     `manual_compaction_start` comes before those checks, so a session the
     daemon runs is answered when omp says how the compaction ended (the
     `compact` response or `manual_compaction_end`). Each transport refuses
     what it cannot carry: plan mode and paste need a terminal, and ACP
     agents take none.
   - **Slash commands typed for a terminal session**: the extension API's
     `pi.sendUserMessage` skips command expansion, so `/compact` would reach
     the model as text. The daemon reads the message as typed, before
     `@`-mention expansion, by its name or one of omp's aliases
     (`/models` is `/model`): `/compact [focus]`, `/model <spec>`,
     `/effort <level>`, `/plan` and `/goal <objective> | set … | pause |
     resume | drop` become controls; the forms only the terminal offers
     (a bare `/model` or `/effort` picker, `/goal show` and `budget`,
     `/compact <method>`) and any other command the session knows answer
     409 `terminalOnly`, and the page offers to paste them into the
     terminal. When omp could not list its commands, every `/word` gets
     that answer, since it may be a built-in. Anything else, including a
     message that starts with a path such as `/etc/hosts`, is a message.
     A session the daemon runs gets a command it knows as typed, since
     mention context appended to it would become its arguments. omp runs
     such a command itself and reports only on a side channel
     (`command_output`, with no request id), so for an omp session the
     commands Switchboard carries out go as controls, whose outcome omp
     answers, and the latest output of the rest shows under the
     conversation (`commandOutput` in the `acp` event).
     `POST /api/sessions/{id}/prompt` goes the same way as a reply from
     the page, except that it never forks a session a terminal holds.
   - **The command list (`GET /api/sessions/{id}/commands`)**: for a
     terminal session, Switchboard's own commands, then omp's for the
     session's directory (a short `omp --mode rpc --no-session
     --no-extensions`, asked once per directory every five minutes and
     each directory on its own, `src/catalog.rs`), then the extension's
     `pi.getCommands()`; for a session the daemon runs, its agent's list.
     Each says who runs it: the agent, Switchboard, or only the terminal.
     The page asks for it only once a draft starts with `/`.
   - **Magic words (`GET /api/magic-words`)**: the magic-words extension
     publishes its list (omp's built-in words and the custom ones, with
     their hues) on omp's event bus (`magic-words:catalog`, answered again
     on `magic-words:request`, so either extension may load first). The
     Switchboard extension passes it to the daemon in its `catalog` frame
     (kept under 192 KiB; the daemon ignores frame types it does not
     know), and the page draws the words an omp session's draft holds, as
     omp matches them.
   - **Limits**: omp's TUI-only built-ins (`/settings`, `/tree`, …) are not
     in RPC's list, so typed on the page for a terminal session they reach
     the model as text. Closing that gap needs omp to let an extension
     submit text as the composer does; see
     [Upstream: submitting input from an extension](#upstream-submitting-input-from-an-extension).

### Upstream: submitting input from an extension

Switchboard can type into a terminal session only through
`pi.sendUserMessage`, which bypasses slash commands and prompt templates
(`omp://extensions.md`, "submits text/images without slash-command or
prompt-template expansion"). The proposal to omp, not yet filed:

```markdown
## Let an extension submit input through the composer's pipeline

`pi.sendUserMessage(content, { deliverAs })` skips slash-command and
prompt-template expansion, so a bridge that relays what a user typed
elsewhere (a web page, a phone) cannot run `/compact`, `/model`, a file
command or a skill: the text reaches the model verbatim.

Proposal: an `ExtensionAPI` method that submits text exactly as Enter in
the composer does, built-in commands included, for example
`pi.submitInput(text, { deliverAs })`, resolving with what happened:
`{ kind: "command", name }` when a command consumed it (no turn), or
`{ kind: "prompt" }` when it was sent or queued. TUI-only built-ins that
open a picker would open it in the terminal, as typing them does.

Today the only workarounds are re-implementing commands one by one with
`ctx.compact`, `pi.setModel`, `ctx.sessionModes`, or pasting into the
composer with `ctx.ui.pasteToEditor` and asking the user to press Enter.
```


## Completed follow-ups

- [x] **Prompt transforms before send**: add a composer button (and a
  `SPC`-leader command / `Ctrl+Enter`) that runs the draft in the input box through an
  ordered series of transform actions before anything enters the session
  context. The user reviews the rewritten draft, then sends, edits, or
  reverts it. Example transform: "Rewrite this prompt the way an expert in
  the domain would write it. What am I not asking for that I should?"
  - Transforms are named, reusable prompt templates; a pipeline chains
    them in a defined order, each one taking the previous output.
  - Run transforms out of band (a separate model call), never inside the
    target session, so the session context only sees the final prompt.
  - Keep the original draft so the user can diff against it and undo.
  - Configure transforms and pipelines through `services.switchboard`
    options alongside the keymap settings.

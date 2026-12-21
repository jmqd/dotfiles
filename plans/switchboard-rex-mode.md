# Switchboard Rex Tab Mode Plan

Status: **Proposed 2026-12-21. Nothing here is built, and Rex is not installed.**

This adds one way to reach a session to the design in
[`switchboard.md`](switchboard.md). The code is in
[`projects/switchboard`](../projects/switchboard).

## Goal

Let the page send a message to an agent that runs in a Rex terminal tab, for
any harness that has lifecycle hooks, without an ACP adapter for that harness.

Switchboard types into a tab only when the harness has reported that its turn
ended. It calls a message delivered only when the harness has reported that it
took that message. Every other case is refused or reported as unknown.

The transcript readers stay the only source of the graph. omp sessions keep
the extension bridge, which answers each command and can steer.

## Current State

Checked on this machine on 2026-12-21.

- `ControlMode` (`src/harness.rs`) has five modes. A session open in a
  terminal without the omp extension is `ExternalLiveTui`. `deliver_prompt`
  (`src/http.rs`) can only continue it in an ACP fork, or refuse.
- Claude Code sessions cannot be answered at all. The ACP path needs
  `claude-code-acp`, which `home-module.nix` does not install and which is not
  on this machine.
- Installed: Claude Code 2.1.346, Gemini CLI 0.73.0, Antigravity CLI 1.5.30,
  omp 19.8.6. The Codex CLI is not installed.
- Rex is not installed: no `rex` on `PATH` and no app in `/Applications`.
  Everything this plan says about Rex comes from its documentation and has
  not been run. Stage 1 runs it.
- No harness has a hook configured. `~/.claude/settings.json` and
  `~/.gemini/settings.json` are plain files that the harness rewrites; Home
  Manager does not own them. `~/.gemini/config/hooks.json`, which Antigravity
  reads, does not exist.
- `DaemonAction::FocusTerminal` exists and the daemon refuses it.

## What Rex and the Harnesses Provide

Rex, from its documentation:

- Every terminal gets `REX_BLOCK`, the ID of its own block, and `REX_SERVER`
  [2]. A block is one pane of a tab.
- `rex send --submit -b BLOCK` pastes the text on its stdin and presses Enter
  as one piece of input [1].
- A terminal block has the methods `process` (its child and foreground
  processes) and `modes` (each terminal mode, on or off), called with
  `rex block call` [3].
- `rex block focus`, `rex send-key`, `rex run --json` and `rex events --json`
  cover focus, key presses, new tabs and block lifecycle [1][4].
- The Program Status Protocol (OSC 7501) carries the states this plan needs:
  idle, working, blocked [5]. Whether an installed harness emits it is not
  known. A Claude Code hook cannot emit it: hooks run without a controlling
  terminal, and their `terminalSequence` output accepts only OSC 0, 1, 2, 9,
  99 and 777 [6].

Harness hooks. Each passes JSON with the session ID on stdin [6][7][8]:

| Report | Claude Code | Gemini CLI | Antigravity CLI |
| --- | --- | --- | --- |
| `sessionStarted` | `SessionStart`, except `source: compact` | `SessionStart` | `SessionStart`, for a new conversation only |
| `turnStarted` | `UserPromptSubmit` (`prompt`) | `BeforeAgent` (`prompt`) | `PreInvocation` with `invocationNum` 0 (`lastUserInput`) |
| `blocked` | `PermissionRequest`, `Elicitation` | `Notification` of type `ToolPermission` | none |
| `progressed` | `PostToolUse`, `PostToolUseFailure`, `PermissionDenied`, `ElicitationResult` | `AfterTool` | none needed |
| `turnEnded` | `Stop`, `StopFailure`, `Interrupt` | `AfterAgent` | `Stop` |
| `sessionEnded` | `SessionEnd` | `SessionEnd`, best effort | none |

Claude Code's `Notification` hook is left out. Its permission notice fires
about six seconds after the prompt appears, so it can arrive after the turn
has ended and mark an idle session as blocked.

## Architecture and Decisions

How one message travels:

1. A harness runs in a Rex tab. At each lifecycle event its hook runs
   `switchboard hook report <harness>`.
2. The reporter turns the harness's event into one report, writes it to the
   state directory, and sends it to the daemon.
3. The daemon keeps, for each session, the tab it runs in and whether it is
   idle, working or blocked.
4. The page sends a message. The daemon checks the send gate, then runs
   `rex send --submit` for that tab.
5. The harness takes the message and fires its turn-start hook. That report
   carries a digest of the prompt. The daemon matches it and answers the page.

Decisions:

1. **A new control mode, `TabAttached`**, ranked after `BridgeAttached` and
   before `ExternalLiveTui`. A session has it while a report links it to a Rex
   tab. A link ends in three ways only: a `sessionEnded` report, another
   session reporting from its block, or the session's liveness turning
   `notLive`, which means the harness exited without saying so. A refused or
   failed send never ends a link. `ControlMode::classify` takes the
   attachment as one enum, not a fifth `bool`.
2. **Hooks report to Switchboard, not through Rex.** A report must name the
   harness's session, which Rex does not know, and a hook cannot write to the
   terminal. If harnesses come to emit OSC 7501 themselves, Rex's
   `terminal.program_status_changed` event can replace the readiness part of a
   report. The link and the acknowledgement still need the hook.
3. **The reporter is a subcommand of the `switchboard` binary.** It and the
   daemon share `src/hooks.rs`, the only place that knows a harness's event
   names. It always exits 0 and prints nothing, and gives the daemon 200 ms,
   so a stopped daemon never slows or blocks an agent.
4. **Reports use a second socket, `hooks.sock`** (mode 0600), not
   `extension.sock`. A connection to `extension.sock` speaks for one session
   for as long as it stays open. A report is one frame from a process that
   then exits.
5. **Each report also replaces the session's file in `tab-reports/`**,
   atomically, before it goes to the socket. The daemon reads the directory
   once, at start. The alternative is to treat every tab as unknown after a
   restart and refuse to send until its next report. That needs no files, but
   an idle tab reports nothing until someone uses it, and the daemon restarts
   at each Home Manager switch that rebuilds it. A restored link still has to
   pass the whole send gate. The reporter is the only writer of a session's
   file. The daemon removes a file only when its session has left the history
   window.
6. **The daemon types only through the send gate below**, and only for a
   session the caller names. No request names a block.
7. **Delivered means the harness said so.** The daemon never infers delivery
   from `rex send` returning, and never sends a message twice by itself.
8. **Hook entries come from the Nix store where the harness can load them
   from there.** `services.switchboard.tabHooks` lists the harnesses.
   - Claude Code takes a settings source on its command line, `--settings`
     [6]. `pkgs/claude-code` already wraps `claude`; the wrapper adds the flag
     with a hooks file from the store. Nothing under `~/.claude` changes.
   - Gemini CLI loads hooks from installed extensions, and Antigravity CLI
     from installed plugins [7][8]. Home Manager links one in for each.
   - Where Stage 1 finds that a harness cannot do this, a merge command,
     `switchboard hook install`, adds the entries to the harness's own file,
     as `rex skill setup` does [9]. It leaves every other entry, replaces the
     file atomically, and changes nothing when its entries are current.
9. **Rex is reached through its CLI, in `src/rex.rs` alone**, run with a
   timeout by `src/run.rs` like `gh` and `git`. `--rex-bin` and
   `services.switchboard.rexBin` name it. Every call names its block with
   `-b` and the full block ID: without `-b`, `rex` acts on the focused block
   [1]. There is no trait: there is one terminal.

### Reports

One JSON line:

```json
{"harness":"claude","session":"8f2c…","event":"turnStarted",
 "promptDigest":"9dbb…","block":"block:01a1…","server":"…","pid":4321,
 "at":1797850000123}
```

- `session` is the harness's own session ID. The daemon adds the prefix.
- `block` and `server` are `REX_BLOCK` and `REX_SERVER` from the hook's
  environment. Without `REX_BLOCK` the reporter does nothing.
- `pid` is the reporter's parent, which must be the harness. Claude Code
  entries use the exec form (`args`), which starts the reporter without a
  shell [6]. Gemini and Antigravity run a command through `sh`, so their
  entries start with `exec`.
- `promptDigest` is on `turnStarted` only: SHA-256 of the prompt after the
  harness's paste markers are removed and trailing whitespace is trimmed. No
  prompt text is reported or stored.
- `at` is the reporter's clock in milliseconds. The daemon ignores a report
  older than the last one it applied for that session. Of two reports with
  the same `at`, the one that closes the gate wins: working or blocked over
  idle.
- `blocked` adds `kind`: `permission` or `question`.

How the daemon applies a report:

- `sessionStarted` and `turnEnded` make the session idle. `turnStarted` and
  `progressed` make it working. `blocked` makes it blocked. `sessionEnded`
  removes the link.
- A payload the reporter cannot read gives it no session ID. It sends
  `unreadable` with only `block`, `server`, `pid` and `at`, and the daemon
  makes the session linked to that block working. An unreadable event closes
  the gate and never opens it.
- A report from another block or `pid` replaces the session's link: it was
  resumed in another tab.
- A block holds one session. A report for another session in the same block
  removes the earlier link. This covers `/clear`, `/resume`, and Antigravity,
  which has no end event.

For a `TabAttached` session, activity comes from readiness: blocked is
`waitingOnUser`. The transcript tail lags and cannot show a permission prompt.
Liveness keeps its present sources.

### The Send Gate

All of these must hold when a message is sent, checked in this order:

1. The session has a link, and the link's server is the local Rex server.
2. Its readiness is idle.
3. Its transcript does not show a turn under way. The transcript can close the
   gate and never opens it; it covers a hook that failed to run.
4. The message does not start with a character the harness's composer treats
   as a command: `/` or `!`. Stage 1 settles the list for each harness.
5. Rex says the block is open, the foreground process of its terminal is the
   link's `pid`, and bracketed paste is on.

The foreground check stops text from reaching a shell after the harness has
exited: a shell would run it as a command. The bracketed-paste check stops
text from reaching a harness that runs without its interface, such as
`claude -p` inside a script, which goes idle just before it exits.

The daemon then records the message ID and its digest, runs
`rex send --submit -b <block>` with the text on stdin (other users can read
arguments), and waits 10 s for a `turnStarted` report with that digest. One
message is in flight for a tab at a time.

| Case | Typed? | Answer to the page |
| --- | --- | --- |
| No link, or one to another server | No | Handled as `ExternalLiveTui` is today |
| Working or blocked, by report or transcript | No | 409, with which it is |
| Starts with `/` or `!` | No | 409 `terminalOnly` |
| Check 5 fails | No | 409, with the part that failed; the link is kept |
| `rex send` fails | No | 502, with Rex's error |
| `rex send` times out | Unknown | 504 |
| Sent, and a matching report arrives | Yes | 204 |
| Sent, and none arrives in 10 s | Unknown | 504 |

A send to a session that has a link never forks or resumes it over ACP. A
passing fault in check 5 would otherwise fork the session and mark the tab's
copy superseded.

A resend under the same message ID answers 204 without typing when the
matching report arrived late. Otherwise it passes the gate like a new message.
The daemon keeps the last 64 message IDs for a session in memory, as the
extension does.

### What the Mode Does Not Carry

- **Steering and asides** are refused. A follow-up sent during a turn is
  refused until Stage 5 and held after it.
- **Controls** (model, thinking level, modes) are refused, as `control.rs`
  lets a transport refuse them.
- **Slash commands** get `terminalOnly`. From Stage 4 the page's offer to
  paste one pastes it into the tab without Enter and focuses the tab.
- **Permission prompts** are not answered from the page. The session shows as
  waiting, with an action that focuses its tab.

## Implementation Stages

Each stage ends with the checks under Acceptance and Verification that it
makes possible, and a commit.

### 1. Install Rex and settle the unknowns

No Switchboard code. Install Rex for Mac, record its version and where `rex`
lives, and record the result of each check in a Findings section of this
file. A failed check has the consequence in its row; the gate is not loosened
to pass it.

| Check | Passes when | If it fails |
| --- | --- | --- |
| Hook environment, in each harness | The hook sees `REX_BLOCK`, also under Claude Code's `CLAUDE_CODE_SUBPROCESS_ENV_SCRUB=1`, and the reporter's parent is the harness | That harness is unsupported |
| Hooks from the store | `claude --settings <file>` fires the file's hooks beside the user's own; a linked Gemini extension and a linked Antigravity plugin fire theirs | Build `switchboard hook install` for that harness |
| Rex restore | After Rex restores a Claude Code tab, its hooks still report | Record the limit: a restored tab has no link until Claude Code is restarted by hand |
| Foreground process and paste mode | For each harness idle, working and at a permission prompt, `process` gives the reporter's parent as the foreground `pid` and `modes` shows bracketed paste on. For `claude -p` and for a shell prompt, one of the two differs | That harness is unsupported |
| Addressing a block | From outside Rex, `rex send -b <full ID>` types into that block. With a closed block's ID it exits non-zero and types nowhere | Resolve the block's Rex session with `target.resolve` first. If a closed ID still types somewhere, stop: the mode is not safe |
| One paste, one prompt | A one-line, a multi-line and a 30 KB message each start one turn, and the digest of the hook's text equals the digest of the text sent | Fix the normalization or cap the size. A harness that splits lines into turns is unsupported |
| Composer commands | Every first character that changes what Enter does is found, among `/`, `!`, `#` and `@path` | None: the result is the refused list of check 4 |
| Picker and draft | With a picker open, and with a draft in the composer, a sent message produces no report with its digest | The acknowledgement is wrong. Fix it before Stage 3 |
| Composer at turn end | A message sent while the turn-end hook still runs becomes the next turn | Stage 5 holds no follow-ups for that harness |
| After a permission answer | Granting, denying, and denying with feedback are each followed by a `progressed` or `turnEnded` event | Map the event that does follow, or record the stale state as a limit |
| Interrupts | Esc during a turn fires a `turnEnded` event in Gemini CLI and Antigravity CLI. Antigravity's `invocationNum` is 0 once in each turn, and its composer is ready after a `Stop` with `fullyIdle: false` | That harness is unsupported |
| Focus | `rex block focus` brings Rex for Mac to the tab | Use a client action with Remote Control, or Stage 4 pastes without focusing |
| Reporter cost | One report takes under 20 ms at the 95th percentile | Build the reporter as a small second binary |

Also record whether any harness emits OSC 7501, which shows as a record from
the terminal's `program_status` method. It changes nothing in these stages.

### 2. Report hook state

- `switchboard hook report <harness>`, `hooks.sock`, `tab-reports/`, and the
  daemon's table of links and readiness (`src/hooks.rs`).
- `services.switchboard.tabHooks` and the hook sources of decision 8.
  `switchboard hook install`, `status` and `remove` are built only for a
  harness that Stage 1 found needs them.
- `ControlMode::TabAttached` and activity from readiness. `deliver_prompt`
  still treats the session as `ExternalLiveTui`: nothing is typed yet.

### 3. Send between turns

- `src/rex.rs`: `process`, `modes` and `send`, and `--rex-bin`.
- The send gate, the acknowledgement, and the outcomes above, as a branch of
  `deliver_prompt` between the bridge and the ACP paths.
- `scripts/tab-smoke.sh`, beside `ui-smoke.sh`: drives a real Rex and a real
  Claude Code through the acceptance cases, reading the tab with
  `rex capture`.

### 4. Focus the tab and paste commands

- `FocusTerminal` takes a session, not a `tty`, and focuses its block.
- The omp extension adds `REX_BLOCK` to its `hello` frame, so omp tabs focus
  too.
- A `terminalOnly` message is pasted without Enter (`rex send` without
  `--submit`) and its tab is focused.

### 5. Hold follow-ups, and abort

- A follow-up sent while the session works waits in the daemon and is sent at
  the next `turnEnded`, through the gate, as `acp.rs` does for agents that
  cannot steer. The page shows it as queued. Abort drops what waits.
- Abort while working or blocked sends the harness's interrupt key with
  `rex send-key`, and is done when `turnEnded` arrives. Abort while idle is
  refused.
- Do this stage only after Stage 3 has run for a week with no message typed
  into the wrong state. It is the first time the daemon types with no person
  choosing the moment, and watches use it.

### 6. Start and resume in tabs

- `rex run --json --focus=false` starts the harness, or its
  `resume_command`, in a new tab. The daemon waits 30 s for a report from
  that block, then sends the first message through the gate.
- `spawn`, `resume` and `spawn-worktree` use it for a harness with tab hooks
  and no ACP adapter, which today is Claude Code. Whether it replaces ACP for
  the others is an open question below.

## Acceptance and Verification

With a real Rex and Claude Code (`scripts/tab-smoke.sh`):

- A message sent to an idle tab appears there as a user turn, and the page
  gets 204.
- A message sent while the agent works, or while a permission prompt is open,
  is refused, and `rex capture` shows the tab unchanged.
- After `/exit`, a message is refused and the shell's screen is unchanged.
- A tab running `claude -p` never becomes `TabAttached`, or is refused at
  check 5.
- After the daemon restarts, an idle tab takes a message with nothing done in
  it first.
- With the daemon stopped, the reporter exits 0 within 250 ms and the agent's
  turn is not delayed. With `rex` missing, sessions show as `ExternalLiveTui`
  and the rest of the page works.
- `hyperfine` puts one report under 20 ms at the 95th percentile.

In `tests/cli.rs`, with a stand-in `rex` under `bin/` like the stand-in `omp`:

- Each row of the outcomes table, driven through the HTTP API and the
  reporter. A refused send to a linked session starts no ACP fork.
- A report file read at start gives the same link and readiness as the same
  report received on the socket.
- If `hook install` is built, a seeded property test: twice equals once, it
  keeps every entry it did not write, and `hook remove` after it restores the
  file's content.
- Seeded property test: over any sequence of reports, a session passes
  check 2 only when its last report is `sessionStarted` or `turnEnded`.

Then the repository's full check for the project.

## Security

- The daemon gains the ability to type into terminals. It types only the text
  of a message a caller sent to a session, only into the block that session's
  own hook named, and only after Rex confirms what runs there.
- `hooks.sock` and `tab-reports/` are mode 0600 and 0700. As with
  `extension.sock`, any process of the user can claim to be a session. A
  false claim can at worst route a message to another of the user's
  interactive terminals in bracketed-paste mode whose foreground process the
  claimant named.
- A watch delivers a model-written prompt into its target session. In this
  mode that prompt is typed into a terminal, behind the same gate.
- Reports and report files hold IDs, a digest and times. They hold no
  transcript or prompt text.

## Limits and Risks

- **What no hook reports.** A picker the user opened in the tab, or a draft
  left in the composer, is invisible. A message sent then goes into the picker
  or is joined to the draft. The digest will not match, so the page says the
  outcome is unknown; it does not say delivered.
- **The gap between check 5 and the send** is a few milliseconds, in which
  the harness can exit.
- **Another Stop hook that continues the turn** leaves a session idle in the
  table while it works, until its next tool call. None is configured today.
- **A stale blocked state.** No documented event reports the moment a
  permission is granted. A session shows as waiting until the approved tool
  finishes. Stage 1 checks what follows each answer.
- **Antigravity** reports no permission prompt and no session end, and no
  start when a conversation is resumed. Its sessions never show as waiting
  from hooks, and a resumed one is linked at its first turn.
- **Rex is new.** It opened to everyone on 2026-12-03 [10]. Its CLI may
  change; all use of it sits in `src/rex.rs`, and the daemon logs
  `rex version` at start.
- **Hook formats change.** A renamed or missing event leaves a session
  working or unlinked, which refuses messages. It cannot open the gate.

## Out of Scope

- Retiring `acp.rs`. Decide after Stage 6, from use.
- Answering a permission prompt from the page through a `PermissionRequest`
  hook's decision. It needs no ACP, but that hook runs when Claude Code is
  about to ask [6], so the terminal's own prompt would wait on the page.
- Reading the terminal's screen for state (`rex capture`).
- Following `rex events` to drop links sooner than liveness does.
- Rex servers on other machines, and other terminals.
- Codex, until its CLI is installed. It needs one column in the report table.

## Open Questions

1. **Where do new tabs go (Stage 6)?** Recommended: one Rex session for each
   repository, named after it, and one tab for each agent.
2. **Do tabs replace ACP for sessions the page starts?** Recommended: keep ACP
   for omp, Gemini and Antigravity until Stage 6 has been used for a week,
   then decide with Out of Scope item 1.

## References

1. Rex CLI commands: https://www.superlogical.com/rex/docs/reference/cli
2. Rex command targets: https://www.superlogical.com/rex/docs/automate/cli#command-targets
3. Rex Lua API, terminal methods: https://www.superlogical.com/rex/docs/reference/lua
4. Rex events: https://www.superlogical.com/rex/docs/reference/events
5. Program Status Protocol: https://www.superlogical.com/rex/docs/build/program-status
6. Claude Code hooks: https://code.claude.com/docs/en/hooks
7. Gemini CLI hooks: https://geminicli.com/docs/hooks/reference
8. Antigravity hooks: https://antigravity.google/docs/hooks
9. Rex agent setup: https://www.superlogical.com/rex/docs/automate/agent-skill
10. Rex release note: https://www.superlogical.com/updates/rex-available-to-everyone

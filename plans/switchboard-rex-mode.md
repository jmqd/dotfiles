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
| `progressed` | `PostToolUse`, `PostToolUseFailure` | `AfterTool` | none needed |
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
   tab and its liveness is not `notLive`. A link whose session is `notLive` is
   dropped: the harness exited without saying so. `ControlMode::classify`
   takes the attachment as one enum, not a fifth `bool`.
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
   once, at start. Without it, an idle tab could not be answered after a
   daemon restart until something happened in it. The reporter is the only
   writer of a session's file. The daemon removes a file only when its session
   has left the history window.
6. **The daemon types only through the send gate below**, and only for a
   session the caller names. No request names a block.
7. **Delivered means the harness said so.** The daemon never infers delivery
   from `rex send` returning, and never sends a message twice by itself.
8. **Hooks are installed by merging**, as `rex skill setup` does [9].
   `switchboard hook install` adds its entries to each harness's settings
   file, leaves every other entry, replaces the file atomically, and changes
   nothing when its entries are current. `services.switchboard.tabHooks` lists
   the harnesses and Home Manager runs the command at activation. Entries name
   `~/.nix-profile/bin/switchboard`, so they do not change with each build.
9. **Rex is reached through its CLI, in `src/rex.rs` alone**, run with a
   timeout by `src/run.rs` like `gh` and `git`. `--rex-bin` and
   `services.switchboard.rexBin` name it. There is no trait: there is one
   terminal.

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
  older than the last one it applied for that session.
- `blocked` adds `kind`: `permission` or `question`.

How the daemon applies a report:

- `sessionStarted` and `turnEnded` make the session idle. `turnStarted` and
  `progressed` make it working. `blocked` makes it blocked. `sessionEnded`
  removes the link.
- A payload the reporter cannot read is reported as `progressed`, so an
  unreadable event closes the gate and never opens it.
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
| Check 5 fails | No | The link is dropped, then as the row above |
| Working or blocked, by report or transcript | No | 409, with which it is |
| Starts with `/` or `!` | No | 409 `terminalOnly` |
| `rex send` fails | No | 502, with Rex's error |
| `rex send` times out | Unknown | 504 |
| Sent, and a matching report arrives | Yes | 204 |
| Sent, and none arrives in 10 s | Unknown | 504 |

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
lives, and answer each question below in a Findings section of this file. A
harness that fails one is marked unsupported; the gate is not loosened for it.

1. Does a hook inherit `REX_BLOCK`, and is its parent the harness, in each of
   the three harnesses?
2. What do `process` and `modes` return for a shell prompt, each harness idle,
   working and at a permission prompt, and `claude -p`? Is the foreground
   `pid` the harness's, and does bracketed paste tell the interface from `-p`?
3. Does `rex send -b <full block ID>` reach a block from outside Rex, or must
   the daemon first resolve its Rex session with `target.resolve`?
4. What does the turn-start hook receive for a one-line message, a multi-line
   one, a 30 KB one, and ones that start with `/`, `!`, `#` or hold `@path`?
   This fixes the digest's normalization and the refused first characters.
5. Which hook fires when a turn is interrupted with Esc in Gemini CLI and
   Antigravity CLI? Does Antigravity's `Stop` with `fullyIdle: false` leave
   its composer ready, and is `invocationNum` 0 once in each turn?
6. Does any installed harness emit OSC 7501?
7. Does `rex block focus` bring Rex for Mac to that tab, or does it need a
   client action and Remote Control?
8. How long does `switchboard --help` take to start? It bounds the reporter.

### 2. Report hook state

- `switchboard hook report <harness>`, `hooks.sock`, `tab-reports/`, and the
  daemon's table of links and readiness (`src/hooks.rs`).
- `switchboard hook install`, `status` and `remove`, and
  `services.switchboard.tabHooks`.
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
  reporter.
- A report file read at start gives the same link and readiness as the same
  report received on the socket.
- Seeded property test: `hook install` twice equals once, keeps every entry
  it did not write, and `hook remove` after it restores the file's content.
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
- **A stale blocked state.** Nothing reports the moment a permission is
  granted. A session shows as waiting until the approved tool finishes.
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
  hook's decision.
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

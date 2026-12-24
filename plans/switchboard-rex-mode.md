# Switchboard Rex Tab Mode Plan

Status: **Proposed 2026-12-21. Nothing here is built, and Rex is not installed.**

This plan adds Rex terminal tab delivery to the design in
[`switchboard.md`](switchboard.md). The code lives in
[`projects/switchboard`](../projects/switchboard).

## Goal

Allow Switchboard to send messages to an agent running inside a Rex terminal
tab for any harness with lifecycle hooks, without requiring an ACP adapter.

Switchboard sends input into a tab only after the harness reports that its
previous turn ended. It marks a message delivered only after the harness
reports accepting that message. Every other case is refused or reported with
an unknown outcome.

Transcript readers remain the sole source of the session graph. omp sessions
continue to use the extension bridge, which confirms each command and supports
steering.

## Current State

Checked on this machine on 2026-12-21.

- `ControlMode` (`src/harness.rs`) has five modes. A session open in a
  terminal without the omp extension is `ExternalLiveTui`. `deliver_prompt`
  (`src/http.rs`) can only continue it in an ACP fork or refuse.
- Claude Code sessions cannot be answered at all. The ACP path requires
  `claude-code-acp`, which `home-module.nix` does not install and which is not
  present on this machine.
- Installed versions: Claude Code 2.1.346, Gemini CLI 0.73.0, Antigravity CLI
  1.5.30, and omp 19.8.6. The Codex CLI is not installed.
- Rex is not installed: `rex` is not on `PATH` and no app exists in
  `/Applications`. Everything this plan states about Rex comes from its
  documentation and has not been verified locally. Stage 1 validates these
  assumptions.
- No harness has hooks configured yet. `~/.claude/settings.json` and
  `~/.gemini/settings.json` are plain files rewritten by each harness; Home
  Manager does not manage them. `~/.gemini/config/hooks.json` (read by
  Antigravity) does not exist.
- `DaemonAction::FocusTerminal` exists in the enum, and the daemon currently
  returns `501` for it.

## What Rex and the Harnesses Provide

Rex capabilities from its documentation:

- Each terminal receives `REX_BLOCK` (its block ID) and `REX_SERVER` [2]. A
  block represents one pane inside a tab.
- `rex send --submit -b BLOCK` pastes stdin text and presses Enter as a single
  input action [1].
- Each terminal block exposes `process` (child and foreground processes) and
  `modes` (active terminal modes), queried with `rex block call` [3].
- `rex block focus`, `rex send-key`, `rex run --json`, and `rex events --json`
  provide focus, key presses, new tabs, and block lifecycle events [1][4].
- The Program Status Protocol (OSC 7501) carries the exact states needed here
  (`idle`, `working`, `blocked`) [5], but it is not yet known whether any
  installed harness emits it. Claude Code hooks cannot emit OSC 7501 directly:
  they run without a controlling terminal, and their `terminalSequence` output
  accepts only OSC 0, 1, 2, 9, 99, and 777 [6].

Harness lifecycle hooks. Each hook passes JSON containing the session ID on
stdin [6][7][8]:

| Report | Claude Code | Gemini CLI | Antigravity CLI |
| --- | --- | --- | --- |
| `sessionStarted` | `SessionStart`, except `source: compact` | `SessionStart` | `SessionStart`, for a new conversation only |
| `turnStarted` | `UserPromptSubmit` (`prompt`) | `BeforeAgent` (`prompt`) | `PreInvocation` with `invocationNum` 0 (`lastUserInput`) |
| `blocked` | `PermissionRequest`, `Elicitation` | `Notification` of type `ToolPermission` | none |
| `progressed` | `PostToolUse`, `PostToolUseFailure`, `PermissionDenied`, `ElicitationResult` | `AfterTool` | none needed |
| `turnEnded` | `Stop`, `StopFailure`, `Interrupt` | `AfterAgent` | `Stop` |
| `sessionEnded` | `SessionEnd` | `SessionEnd`, best effort | none |

Claude Code's `Notification` hook is excluded. Its permission notification
fires about six seconds after the prompt appears, so it can arrive after the
turn ends and falsely mark an idle session as blocked.

## Architecture and Decisions

Message delivery flow:

1. A harness runs inside a Rex tab. On each lifecycle event, its hook invokes
   `switchboard hook report <harness>`.
2. The reporter translates the harness event into a normalized report, writes
   it to the state directory, and sends it to the daemon.
3. For each session, the daemon tracks its Rex block and readiness state
   (`idle`, `working`, or `blocked`).
4. When the web UI sends a message, the daemon verifies the send gate and then
   runs `rex send --submit` against that block.
5. The harness accepts the message and fires its turn-start hook, reporting a
   digest of the prompt. The daemon matches the digest and replies to the UI.

Decisions:

1. **Add `ControlMode::TabAttached`**, ranked below `BridgeAttached` and above
   `ExternalLiveTui`. A session stays `TabAttached` while a report binds it to
   a Rex block. A binding ends in only three ways: a `sessionEnded` report,
   another session reporting from the same block, or session liveness becoming
   `notLive` (meaning the harness exited without emitting `sessionEnded`). A
   refused or failed send never drops the binding. `ControlMode::classify`
   takes attachment state as a single enum rather than a fifth `bool`.
2. **Hooks report to Switchboard directly, not through Rex.** Reports must
   carry the harness session ID, which Rex does not know, and hooks cannot
   write directly to the terminal. If harnesses later emit OSC 7501 natively,
   Rex's `terminal.program_status_changed` event can replace readiness
   tracking, while session linking and delivery acknowledgement still require
   hooks.
3. **Implement the reporter as a `switchboard` subcommand.** It shares
   `src/hooks.rs` with the daemon as the single source of truth for harness
   event names. The reporter always exits 0 with no output and applies a
   200 ms daemon timeout so a stopped daemon never delays or blocks an agent.
4. **Use a dedicated Unix socket, `hooks.sock`** (mode 0600), separate from
   `extension.sock`. Connections to `extension.sock` stay open for the life of
   a session, whereas a hook reporter sends one frame and exits.
5. **Persist each report atomically to `tab-reports/`** before sending it over
   the socket. The daemon loads that directory once at startup. The
   alternative (treating all tabs as unknown after a restart until the next
   hook fires) avoids files, but idle tabs emit nothing and Home Manager
   restarts the daemon on every rebuild. Restored links still pass the full
   send gate before sending. Only the reporter writes session report files;
   the daemon deletes a file only when the session ages out of the history
   window.
6. **Send input only through the send gate below**, addressed strictly by
   session ID. No API endpoint accepts a raw Rex block ID.
7. **Require explicit harness confirmation for delivery.** The daemon never
   treats a zero exit code from `rex send` as proof of delivery and never
   retries a send automatically.
8. **Load hook definitions from the Nix store wherever the harness supports
   it.** `services.switchboard.tabHooks` selects the enabled harnesses.
   - Claude Code accepts `--settings` on the command line [6].
     `pkgs/claude-code` already wraps `claude`, so the wrapper can pass a
     store-backed hooks file without modifying `~/.claude`.
   - Gemini CLI loads hooks from installed extensions, and Antigravity CLI
     loads hooks from installed plugins [7][8]. Home Manager links one for
     each.
   - If Stage 1 shows that a harness cannot load store-backed hooks, a merge
     command (`switchboard hook install`) will update that harness's config
     file atomically (like `rex skill setup` [9]), preserving unrelated
     entries and acting as a no-op when already current.
9. **Isolate all Rex CLI calls in `src/rex.rs`**, invoked with timeouts via
   `src/run.rs` like `gh` and `git`, configured by `--rex-bin` and
   `services.switchboard.rexBin`. Every call passes `-b` with the full block
   ID because omitting `-b` targets the currently focused block [1]. No
   terminal abstraction trait is needed for a single terminal implementation.

### Reports

One JSON line:

```json
{"harness":"claude","session":"8f2c…","event":"turnStarted",
 "promptDigest":"9dbb…","block":"block:01a1…","server":"…","pid":4321,
 "at":1797850000123}
```

- `session` is the harness-native session ID; the daemon prepends the harness
  prefix.
- `block` and `server` come from `REX_BLOCK` and `REX_SERVER` in the hook
  environment. If `REX_BLOCK` is unset, the reporter exits immediately.
- `pid` is the reporter's parent PID, which must be the harness process.
  Claude Code hooks use the exec form (`args`) without a shell [6]. Gemini and
  Antigravity run commands via `sh`, so their hook commands begin with `exec`.
- `promptDigest` appears only on `turnStarted`: SHA-256 of the prompt after
  stripping harness paste markers and trimming trailing whitespace. No prompt
  text is transmitted or stored.
- `at` is the reporter's timestamp in milliseconds. The daemon ignores reports
  older than the last applied report for that session. When two reports share
  the same `at`, the stricter state wins (`working` or `blocked` overrides
  `idle`).
- `blocked` includes `kind`: `permission` or `question`.

How the daemon updates state from a report:

- `sessionStarted` and `turnEnded` set readiness to `idle`. `turnStarted` and
  `progressed` set readiness to `working`. `blocked` sets readiness to
  `blocked`. `sessionEnded` removes the tab link.
- If the reporter cannot parse a hook payload, it lacks a session ID and sends
  `unreadable` with only `block`, `server`, `pid`, and `at`. The daemon sets
  any session linked to that block to `working`. An unreadable event can close
  the send gate but never opens it.
- A report arriving from a different block or `pid` replaces the session's
  link (for example, after resuming the session in another tab).
- Each block holds at most one session. A report for a new session in the same
  block removes the previous link, covering `/clear`, `/resume`, and
  Antigravity (which lacks a `sessionEnded` hook).

For `TabAttached` sessions, activity reflects hook readiness (`blocked` maps
to `waitingOnUser`) because transcripts lag and do not record pending
permission prompts. Liveness keeps its existing sources.

### The Send Gate

Before sending a message, the daemon checks five conditions in order:

1. The session has an active tab link on the local Rex server.
2. Readiness is `idle`.
3. The transcript does not show a turn in progress. Transcript state can close
   the gate (covering a missed hook) but never opens it.
4. The message does not begin with a composer command prefix such as `/` or
   `!`. Stage 1 establishes the exact character set per harness.
5. Rex confirms that the block is open, its foreground process PID matches the
   linked `pid`, and bracketed paste mode is enabled.

The foreground PID check prevents sending input to a shell after the harness
exits, where the shell would execute the text as a command. The
bracketed-paste check prevents sending input to non-interactive invocations
such as `claude -p` inside a script, which briefly become idle before exiting.

Once all five checks pass, the daemon records the message ID and prompt
digest, runs `rex send --submit -b <block>` with the message on stdin (avoiding
exposure in process arguments), and waits up to 10 s for a matching
`turnStarted` report. Only one message may be in flight per tab at a time.

| Case | Sent to tab? | Response to UI |
| --- | --- | --- |
| No link, or linked to another server | No | Existing `ExternalLiveTui` behavior |
| Working or blocked (by report or transcript) | No | `409`, stating whether working or blocked |
| Starts with `/` or `!` | No | `409` `terminalOnly` |
| Check 5 fails | No | `409`, naming the failed check; link is kept |
| `rex send` exits non-zero | No | `502`, with Rex error text |
| `rex send` times out | Unknown | `504` |
| Sent, matching `turnStarted` arrives | Yes | `204` |
| Sent, no matching report within 10 s | Unknown | `504` |

A send to a linked session never forks or resumes it over ACP; otherwise, a
transient check 5 failure would fork the session and mark the live tab
superseded.

Retrying with the same message ID returns `204` without re-sending if the
matching report arrived late; otherwise it runs through the gate as a new
attempt. The daemon remembers the last 64 message IDs per session in memory,
matching the omp extension.

### Unsupported Capabilities

- **Steering and asides** are refused. Follow-ups sent during an active turn
  are refused until Stage 5, after which they are queued in the daemon.
- **Session controls** (model, thinking level, modes) are refused via
  `control.rs`.
- **Slash commands** return `terminalOnly`. Starting in Stage 4, the UI's
  paste action pastes the command into the tab without pressing Enter and
  focuses the tab.
- **Permission prompts** cannot be answered from the UI. The session displays
  as waiting with an action to focus its Rex tab.

## Implementation Stages

Each stage finishes with the relevant checks under Acceptance and Verification
and a local commit.

### 1. Install Rex and verify assumptions

No Switchboard code changes. Install Rex for Mac, record its version and
binary path, and document every result in a Findings section of this plan.
Failing a check triggers the consequence in its row; the send gate is never
weakened to work around a failure.

| Check | Passes when | If it fails |
| --- | --- | --- |
| Hook environment, in each harness | The hook sees `REX_BLOCK` (including under Claude Code's `CLAUDE_CODE_SUBPROCESS_ENV_SCRUB=1`), and the reporter's parent PID is the harness | Mark that harness unsupported |
| Hooks from the Nix store | `claude --settings <file>` fires store hooks alongside user hooks; linked Gemini extensions and Antigravity plugins fire theirs | Implement `switchboard hook install` for that harness |
| Rex session restore | After Rex restores a Claude Code tab, its hooks continue reporting | Document the limit: restored tabs have no link until Claude Code restarts manually |
| Foreground process and paste mode | When a harness is idle, working, or at a permission prompt, `process` reports the reporter's parent PID as foreground and `modes` shows bracketed paste enabled; `claude -p` and a shell prompt differ on at least one | Mark that harness unsupported |
| Block addressing | From outside Rex, `rex send -b <full ID>` types into that block; passing a closed block ID exits non-zero without typing anywhere | Resolve the Rex session with `target.resolve` first; if a closed ID still sends input anywhere, stop: tab mode is unsafe |
| Single paste per prompt | Single-line, multi-line, and 30 KB messages each trigger one turn, and the hook's prompt digest matches the sent text | Fix normalization or cap message size; harnesses that split lines into multiple turns are unsupported |
| Composer command prefixes | Identify every leading character that changes Enter behavior among `/`, `!`, `#`, and `@path` | Use the discovered characters as the refusal list in check 4 |
| Open picker and existing draft | Sending while a picker is open or a draft sits in the composer produces no matching prompt digest | Delivery acknowledgement is flawed; fix before Stage 3 |
| Composer readiness at turn end | A message sent while the turn-end hook is still executing starts the next turn | Disable Stage 5 queued follow-ups for that harness |
| Events after permission response | Granting, denying, and denying with feedback each emit `progressed` or `turnEnded` | Map the actual follow-up event, or document stale `blocked` state as a limit |
| Interrupt handling | Pressing Esc during a turn fires `turnEnded` in Gemini CLI and Antigravity CLI; Antigravity's `invocationNum` is 0 once per turn and its composer accepts input after `Stop` with `fullyIdle: false` | Mark that harness unsupported |
| Tab focus | `rex block focus` focuses the target tab in Rex for Mac | Use a Remote Control client action, or have Stage 4 paste without focusing |
| Reporter latency | Single report latency stays under 20 ms at p95 | Split the reporter into a small standalone binary |

Also check whether any harness emits OSC 7501 via the terminal's
`program_status` method. This observation does not alter Stages 2–6.

### 2. Report hook state

- Implement `switchboard hook report <harness>`, `hooks.sock`, `tab-reports/`,
  and the daemon's link and readiness table (`src/hooks.rs`).
- Add `services.switchboard.tabHooks` and the hook sources from Decision 8.
  Implement `switchboard hook install`, `status`, and `remove` only for
  harnesses that Stage 1 found require config merging.
- Add `ControlMode::TabAttached` and hook-backed activity state.
  `deliver_prompt` still falls back to `ExternalLiveTui` so nothing is typed
  yet.

### 3. Send between turns

- Implement `src/rex.rs` (`process`, `modes`, `send`) and `--rex-bin`.
- Add the send gate, digest acknowledgement, and outcome mapping as a branch
  in `deliver_prompt` between the bridge and ACP paths.
- Add `scripts/tab-smoke.sh` beside `ui-smoke.sh` to drive a real Rex and
  Claude Code instance through the acceptance cases, verifying tab state with
  `rex capture`.

### 4. Focus the tab and paste commands

- Change `FocusTerminal` to take a session ID (rather than a `tty`) and focus
  its Rex block.
- Include `REX_BLOCK` in the omp extension's `hello` frame so omp tabs also
  support focus.
- Paste `terminalOnly` messages without Enter (`rex send` without `--submit`)
  and focus the tab.

### 5. Queue follow-ups and support abort

- Queue follow-ups sent during an active turn in the daemon and send them
  through the gate on the next `turnEnded` report, matching `acp.rs` for
  non-steering agents. Display queued items in the UI; abort clears the queue.
- While working or blocked, abort sends the harness interrupt key via
  `rex send-key` and completes when `turnEnded` arrives. Abort while idle is
  refused.
- Start this stage only after Stage 3 runs for one week without misrouted
  input. This is the first stage where the daemon sends terminal input without
  direct user timing, and watches rely on it.

### 6. Start and resume sessions in tabs

- Run `rex run --json --focus=false` to start a harness (or its
  `resume_command`) in a new tab, wait up to 30 s for its initial hook report,
  and deliver the first message through the send gate.
- Use this path for `spawn`, `resume`, and `spawn-worktree` on harnesses that
  have tab hooks but no ACP adapter (currently Claude Code). Whether tabs
  replace ACP for other harnesses remains an open question below.

## Acceptance and Verification

Against real Rex and Claude Code instances (`scripts/tab-smoke.sh`):

- A message sent to an idle tab appears as a user turn and returns `204`.
- A message sent while the agent is working or showing a permission prompt is
  refused, and `rex capture` confirms the tab is unchanged.
- After `/exit`, a send is refused and the shell prompt remains unchanged.
- A tab running `claude -p` never enters `TabAttached` or is rejected by
  check 5.
- After a daemon restart, an idle tab accepts a message without manual
  interaction in that tab first.
- When the daemon is stopped, the reporter exits 0 within 250 ms without
  delaying the agent. When `rex` is missing, sessions remain
  `ExternalLiveTui` and the rest of Switchboard works normally.
- `hyperfine` confirms single-report p95 latency under 20 ms.

In `tests/cli.rs`, using a stub `rex` under `bin/` like the stub `omp`:

- Exercise every row of the outcomes table through the HTTP API and reporter,
  verifying that a refused send to a linked session never spawns an ACP fork.
- Verify that a report loaded from `tab-reports/` at startup produces the same
  link and readiness as a report received over `hooks.sock`.
- If `hook install` is built, add a seeded property test verifying idempotence
  (running twice equals running once), preservation of unrelated entries, and
  clean restoration via `hook remove`.
- Add a seeded property test verifying that across any report sequence, a
  session passes check 2 if and only if its latest applied report is
  `sessionStarted` or `turnEnded`.

Finish with the repository's full check suite for Switchboard.

## Security

- The daemon gains the ability to type into terminals. It types only user or
  watch messages targeted at a specific session, only into the block reported
  by that session's hook, and only after Rex confirms the block's foreground
  process and bracketed-paste mode.
- `hooks.sock` (mode 0600) and `tab-reports/` (mode 0700) restrict access to
  the current user. As with `extension.sock`, any process owned by the user
  can claim a session ID; a spoofed claim could at worst direct a message to
  another interactive terminal of the same user in bracketed-paste mode whose
  foreground PID the claimant named.
- Watches send model-generated prompts into target sessions; in tab mode those
  prompts pass through the same send gate.
- Hook reports and persisted report files contain only IDs, SHA-256 digests,
  and timestamps, never transcript or prompt text.

## Limits and Risks

- **Unreported terminal state.** Hooks do not report an open interactive
  picker or an unsubmitted draft in the composer. Input sent in that state
  lands in the picker or appends to the draft; the prompt digest will not
  match, so Switchboard reports an unknown outcome rather than delivered.
- **Race window between check 5 and send.** A few milliseconds separate the
  Rex state check from `rex send`, during which the harness could exit.
- **Chained Stop hooks.** Another `Stop` hook that continues a turn would
  leave the session marked `idle` until its next tool call. No such hook is
  configured today.
- **Stale blocked state.** No documented hook fires the instant a permission
  prompt is approved, so a session remains marked `waiting` until the approved
  tool finishes. Stage 1 measures actual post-approval events.
- **Antigravity hook gaps.** Antigravity lacks permission, session-end, and
  resume-start hooks, so its sessions never show hook-based `waiting` state
  and resumed conversations link only on their first turn.
- **Rex CLI stability.** Rex launched publicly on 2026-12-03 [10] and its CLI
  may evolve. All Rex invocations are isolated in `src/rex.rs`, and the daemon
  logs `rex version` at startup.
- **Hook schema drift.** Renamed or missing hook events leave sessions marked
  `working` or unlinked, failing closed by refusing messages rather than
  opening the send gate.

## Out of Scope

- Retiring `acp.rs` (evaluate after using Stage 6).
- Answering permission prompts from the UI via a `PermissionRequest` hook
  response; that hook executes before Claude Code renders its prompt [6],
  which would block the terminal prompt on the web UI.
- Scraping terminal screen contents (`rex capture`) to infer session state.
- Subscribing to `rex events` to drop links faster than liveness polling.
- Remote Rex servers or terminals other than Rex.
- Codex CLI support until Codex is installed (adds one column to the hook
  mapping table).

## Open Questions

1. **Where should new tabs open in Stage 6?** Recommended: one Rex session per
   repository (named after the repo) with one tab per agent.
2. **Should Rex tabs replace ACP for sessions started from Switchboard?**
   Recommended: keep ACP for omp, Gemini, and Antigravity until Stage 6 has
   one week of real use, then decide together with Out of Scope item 1.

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

# Switchboard Project Map Plan

Status: **Draft 2026-12-24, for review. Nothing here is built.**

This extends the Project Dashboard described in
[`switchboard.md`](switchboard.md), Phase 11. The code is in
[`projects/switchboard`](../projects/switchboard).

## Goal

Open any project and learn, in one screen, where it stands, how risky it is,
what proves it works, and what it needs from you.

Done when each project page answers these five questions, and marks every
answer it could not establish as unknown:

| Section | Question |
|---|---|
| Quest map | Where are we in the plan, and what comes next? |
| Change profile | How complex, risky and visible is this change? |
| Verification | What proves it works, how often does that run, and what could we add? |
| Decisions and unknowns | What is settled, and what is still open? |
| Landing and recovery | How does it ship, how would we notice a fault, and how do we undo it? |

The first three are the request. The last two are the proposed additions.

## Quest map

- [/] Agree on this design
  - Done when: the four open questions below have answers.
- [ ] Quest maps: file format, skill, parser, and page section
- [ ] Change profile: measured size and complexity
- [ ] Verification: the inventory of what exists
- [ ] Assessment: ratings, unguarded risks, and what to add
- [ ] Ad hoc evidence from session transcripts
- [ ] Project tiles and agent access

## Current state

| Need | What exists | Gap |
|---|---|---|
| Plan progress | `ProjectPhase` (`needsYou`, `readyToShip`, `stalled`, `likelyDone`, `inFlight`) and one next action | It says what is urgent now. Nothing records steps done or steps ahead. |
| Risk | `risksOrMissed`, up to five model-written warnings | They cover loose ends, such as unpushed work. They do not rate the change. |
| Complexity | A Low/Medium/High pill | `assess_complexity` counts sessions, PRs, branches and text to set how many diagrams to draw. It never sees the diff. |
| Visibility | [`change-classification.md`](../skills/change-classification.md) defines Visibility, Impact, Severity and Risk | Only the `changeclass` word uses it. Switchboard does not. |
| Verification | CI state, and the names of failing checks | No record of which kinds of checks exist, or how often they run. |
| Decisions | Leverage flags on a session's commits, and `decisions` on a workstream | The project page shows a count, not the decisions. |

Three facts from the live graph on 2026-12-24 shape the design:

1. **Most projects are one pull request.** Of 17 projects, 12 had only pull
   requests and no session, and 10 of those had exactly one. A page that
   needs a written plan would be empty for most of the list.
2. **A project does not outlive its work.** A compiled project is listed only
   while it has a live session or an open pull request, and a new one takes
   its ID from a hash of its model-written title. A map stored under that ID
   would be lost when the title changes or a phase merges.
3. **Plans already live in files.** This repository and `billiards` keep them
   in `plans/*.md`, each with its own way to say what is done.

## Design

### Three kinds of statement, three authorities

The page never blends these, and each looks different on it.

| Kind | Examples | Authority | Changes when |
|---|---|---|---|
| Intent | Goal, steps, decisions, landing plan | The plan file | You or an agent edits the file |
| Observed | Diff size, test suites, CI runs, merged commits | Switchboard, from git, GitHub and transcripts | The code or CI changes |
| Judged | Ratings, risks, what to add | A model, or your override | The diff or the plan changes |

A fact that could not be read is `unknown`, with the reason. It is never shown
as absent: "no fuzzing" and "could not look" are different answers.

### 1. Quest map

The plan file holds the map as a task list under `## Quest map`, as this file
does:

```markdown
## Quest map

- [x] Extract the scene crate (`97abc416`)
- [/] Wire the advanced panels into web and iOS
  - Done when: both hosts pass the shared snapshot tests.
  - Checked by: `just app-snapshots`
- [ ] Cut over and delete Bevy
  - Waits on: a run on a real phone.
```

- `[x]` is done, `[/]` is now, and `[ ]` is ahead. Parallel tracks are several
  `[/]` steps.
- The page greys out done steps, makes current steps bold, and lists the rest
  in order, with `3 of 7` at the top.
- **A tick is a claim, and the page says how far it is backed:**

  | Label | What is known |
  |---|---|
  | Marked done | The step is `[x]`, and nothing more |
  | Landed | The work is in the branch's history, or its pull request merged |
  | Checked | Landed, and the check named under `Checked by:` was seen to pass |

- **The commit comes from git, not from the file.** A commit cannot contain its
  own hash, so an agent that ticks a step in the commit that finishes it has no
  hash to write. Switchboard finds the commit that turned the step to `[x]`,
  and counts it as landed when it also changed files other than the plan. It
  follows the line with `git log -L`. `git blame` names the last commit to
  touch the line, which is the wrong one once a step is reworded.
- **A named commit or pull request overrides that.** Use one when the tick came
  later than the work, when one commit ticked several old steps, or when the
  plan is outside a repository and has no history. A name that does not
  resolve shows as an error, not as landed.
- A list that does not parse shows its line number and the reason.
- The code calls these *steps*. `phase` already means operational status.

**The plan anchors the project.** A project with an unfinished plan stays
listed when it has no session and no open pull request. A compiled project
joins a plan when a session wrote the file, or when the file links one of its
pull requests. `refs::find` already reads those links.

**A project with no plan gets a short map from facts alone:** written, checks
green, reviewed, merged. No model invents steps. A `Plan this` button starts a
session with the skill.

**A skill, `project-plan`,** teaches every harness the format: how to write a
map, to tick a step in the commit that finishes it, and to name a commit or
pull request only in the cases above.

### 2. Change profile

- **Class and rank** follow `change-classification.md`, read from disk as the
  leverage review reads its brief, so the guide and the page cannot disagree.
  Visibility is already one of its four factors. A project shows the highest
  rank among its changes, and each pull request keeps its own.
- **Complexity** is separate and does not change the rank. A one-line change to
  a stored format is simple and risky; a large rename is the reverse.
  - Measured: files, lines, and directories changed; dependencies added; and
    whether the diff touches a schema, a public interface, concurrency or
    `unsafe`.
  - Judged: one sentence on what makes it hard to reason about.
- The existing pill is renamed to say what it measures, so that the page never
  shows two meanings of "complexity".

### 3. Verification

Each approach has a **standing**, which is your ad hoc, implemented, and
continuous split:

| Standing | Meaning | Shown with |
|---|---|---|
| Continuous | Runs on each change or on a schedule | Trigger and last result |
| On demand | In the repository; someone must run it | The command |
| Ad hoc | Ran once, by hand or by an agent | When, on which commit, and whether the code has changed since |
| None | Looked for and not found | What it would catch here |
| Unknown | Could not look | Why |

Strengths and blind spots are properties of the approach, so they are fixed
text that no model writes:

| Approach | Strong at | Blind to | Upkeep |
|---|---|---|---|
| Types, lints, static analysis | Whole classes of error on every path | Logic that is wrong but well formed | Low |
| Example tests | Known cases and regressions | Inputs nobody thought of | Low |
| End-to-end and UI tests | Wiring between real parts | Most paths; a failure is hard to locate | High |
| Property tests | Edge cases across an input space; laws such as round trips | Anything the law or the generator leaves out | Low to medium |
| Fuzzing | Crashes, hangs and memory errors on hostile input | Wrong but plausible output, unless given an oracle | Medium |
| Differential tests | Wrong results, where a reference exists | Faults that both sides share | Medium |
| Simulation with fault injection | Crashes, reordering, and network or disk faults, replayed by seed | Everything outside the simulated boundary | High |
| Concurrency checkers | Races and rare orderings | Large tests; code the test never reaches | Medium |
| Sanitizers and Miri | Undefined behavior and memory errors | Paths that did not run | Low to medium |
| Model checking | Design faults, over every ordering of a small model | Differences between the model and the code | High |
| Proof | Every input within the stated bounds | A wrong or incomplete specification | Very high |
| Benchmarks | Cost regressions | Correctness | Medium |
| Ad hoc checks | Quick truth about the real thing | Everything after the next commit | None |
| Production signals | Real use at real scale | Faults before users meet them | Medium |

**The central view links risks to checks.** Each risk names the approach that
would catch it and that approach's standing. A risk that nothing on demand or
continuous would catch is **unguarded**, and the page leads with the number of
those. What to add is ranked by the risk it would guard, with the first step
to take, so a long list of missing approaches never reads as a to-do list.

Coverage here means kinds of check and risks guarded. Line coverage appears
only where CI already reports it, because measuring it means building and
running every project.

Switchboard's own row, read by hand on 2026-12-24, shows what the section
would say:

| Approach | Standing | Evidence |
|---|---|---|
| Example tests | On demand | `tests/cli.rs`, ten web test files, and the extension tests; the Nix build and `nix flake check` run them |
| Property tests | On demand | Seeded laws for labels, escaping and incremental scans |
| UI tests | On demand | `scripts/ui-smoke.sh`; no flake check or test runner calls it |
| Fuzzing | None | Best targets: the transcript scanner and the diagram parser, which both read untrusted text |
| Model checking | None | Best target: message delivery and the proposed Rex send gate |
| Continuous, any kind | None | The repository has no GitHub or GitLab CI configuration |

### 4. Decisions and unknowns

Projects stall on open questions more often than on code, and a settled
decision gets argued twice when nobody wrote down the reason.

- **Open:** the question, who can settle it, which step waits on it, and the
  cheapest way to find out. Open leverage flags appear here too.
- **Settled:** the choice, the reason, and the date.

Both come from the plan file, under `## Open questions` and `## Decisions`.

### 5. Landing and recovery

Verification covers the time before release. This covers the time after.

- **Ship:** what must happen, in what order, and who must act.
- **Notice:** the signal that would show a fault, and who would see it first.
- **Undo:** revert, flag, migration, or none. "Cannot be undone" raises Risk to
  High, as the guide says.

### Detail follows rank

Each section opens with a one-line verdict and unfolds for detail. A Low-rank
project shows five lines. A High-rank project opens with its unguarded risks
and open questions unfolded.

## Build order

Each stage is useful alone and ends in a commit.

### 1. Quest maps

- Write the `project-plan` skill and link it in `home/files.nix`.
- Add `src/plan.rs`: parse a plan file into a `QuestMap`, with typed errors
  that carry a line number. `review::Plan` already uses the shorter name.
- Find plan files in the `plans/` directory of each live worktree and in the
  private plans directory (question 1).
- Anchor projects to plans, and derive the short map for the rest.
- Draw the map in a new `web/project-map.js`. `web/app.js` is already 15,398
  lines.
- Convert this file and the `billiards` plan as the first two users.

**Check:** a seeded property test that any input parses or fails with a line
number and never panics; a round-trip law; and `tests/cli.rs` cases for a step
ticked with its work, ticked alone, ticked but not committed, and reworded
after its tick; a named commit that does not exist; a renamed project; a
finished phase with no session; and two plans that claim one pull request.

### 2. Change profile, measured

- Fetch `additions`, `deletions`, `changedFiles` and file paths for each pull
  request, and the same from git for work with no pull request.
- Compute complexity in Rust from named thresholds, and rename the pill.

**Check:** the same change gives the same profile from GitHub and from git.

### 3. Verification inventory

- Detect approaches from manifests, test files, fuzz targets, CI workflows,
  and flake checks. Use the check names already in the GitHub record where no
  checkout exists.
- Draw the standing table and the fixed strengths and blind spots.

**Check:** one fixture repository for each approach. Removing the evidence
lowers the standing, and an unreadable file gives `unknown`, never `none`.

### 4. Assessment

- Add one model task, `project-assess`. It takes the measured facts, the
  clipped diff and the plan, and returns ratings, risks with their guards,
  what to add, and landing notes. Rust rejects a risk that names a check the
  inventory does not hold.
- Key its cache on commit and plan content, not on session chatter. It runs
  when a page opens, as the dashboard brief does.
- Narrow `risksOrMissed` to loose ends, so no warning appears twice.
- Let you override any rating, using the existing override records.

**Check:** you rate ten recent changes before seeing the model's ratings. Use
the comparison to choose the model and to fix the guide. Do not ship ratings
that disagree with yours on more than two of the ten ranks.

### 5. Ad hoc evidence

- Record test and check commands from session transcripts with their result.
  The scanner already pairs tool calls with results for file writes.
- Mark the evidence out of date when a later commit or edit lands.
- Report "ran, result unclear" when a pipe or a cut-off output hides the exit
  status.
- Match passing runs to `Checked by:` lines. CI checks can match from stage 3.
  Until then no step reads "checked".

**Check:** the incremental-scan law still holds with the new facts, and an
edit after a passing run makes that run out of date.

### 6. Tiles and agent access

- Add `4 of 7`, rank, and the unguarded count to each project tile.
- Offer the sections through the MCP server and `switchboard dump`.
- Describe the format in the README.

**Check:** the UI smoke run at desktop and phone width, by keyboard, with no
console errors.

## Risks of this plan

| Risk | Rating | Guard |
|---|---|---|
| The page becomes a form nobody reads | High | One-line verdicts, detail by rank, and a trial on `billiards` before stage 2 |
| A confident wrong rating hides a real risk | High | The ten-change comparison, visible evidence, and overrides |
| Maps go stale | Medium | Steps are ticked in the commit that finishes them, and a bare tick reads only "marked done" |
| Detectors miss an unusual setup | Medium | `unknown` as its own standing |
| Model cost grows | Low | One call for each new diff, only when a page opens |

Another session was rewording Switchboard's prompts and messages while this
was written, across most files in `src/`. Let it finish before stage 1.

Undo: stages 1 to 3 add files and read-only views, so a revert removes them.
Stage 4 adds fields to stored override records, which must stay optional so
that an older build can still read them.

## Out of scope

- Editing plan files from the page. An agent or an editor does that.
- Running tests, fuzzers or coverage from Switchboard.
- Time estimates and deadlines.
- Syncing with Linear, GitHub Projects, or another tracker.

## Open questions

1. **Where do plans live for repositories you do not own?**
   Recommended: a private directory outside every repository, set by
   `services.switchboard.plansDir`. Committing them upstream exposes your
   notes. Stage 1 waits on this.
2. **Are "Decisions and unknowns" and "Landing and recovery" the right two
   additions?** Recommended: yes. "Purpose" was considered and became the
   Goal at the top of the map; "cost and effort" was left out because nothing
   here could measure it. Stage 4 waits on this.
3. **When does a project need a written plan?** Recommended: when it has more
   than one pull request, or its rank is High. Everything else uses the short
   map from facts. Stage 1 waits on this.
4. **May a step stay at "marked done"?** Recommended: yes. Research and design
   steps often change nothing but the plan, so they have no work to land.
   Stage 1 waits on this.

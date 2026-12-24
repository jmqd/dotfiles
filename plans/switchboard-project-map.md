# Switchboard Project Map Plan

Status: **Design agreed 2026-12-24. Stage 1 is built.**

This extends the Project Dashboard described in
[`switchboard.md`](switchboard.md), Phase 11. The code is in
[`projects/switchboard`](../projects/switchboard).

## Goal

Open any project and learn, in one screen, where it stands, how risky it is,
what proves it works, and what it needs from you.

Done when each project page has these five cards, and marks every answer it
could not establish as unknown:

| Card | Question |
|---|---|
| Quest map | Where are we in the plan, and what comes next? |
| Change profile | How complex, risky, visible and reversible is this change? |
| Verification | What proves it works, how often does that run, and what could we add? |
| Decisions and unknowns | What is settled, and what is still open? |
| Deployment | How does it ship, what do we watch, and how do we roll it back? |

Each card is its own small model query with its own cached answer, and may
carry one small diagram. A separate Diagrams section keeps the overview.

## Quest map

- [x] Agree on this design
- [x] Quest maps: file format, skill, parser, and page section
- [ ] Card queries and card diagrams, starting with the change profile
- [ ] Verification: the inventory, unguarded risks, and what to add
- [ ] Decisions and deployment cards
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
| Intent | Goal, steps, decisions, deployment steps | The plan file | You or an agent edits the file |
| Observed | Diff size, test suites, CI runs, merged commits | Switchboard, from git, GitHub and transcripts | The code or CI changes |
| Judged | Ratings, risks, what to add | A model, or your override | That card's inputs change |

A fact that could not be read is `unknown`, with the reason. It is never shown
as absent: "no fuzzing" and "could not look" are different answers.

### Each card is its own query

Rust gathers the facts, and each card asks the model one narrow question about
them:

| Card | Task | Reads | Skipped when |
|---|---|---|---|
| Quest map | `project-map` | Steps and their labels | There is no plan file |
| Change profile | `project-change` | The clipped diff, measured complexity, and the classification guide | Nothing has changed yet |
| Verification | `project-verification` | The inventory, and the risks from the change profile with the files each concerns | There is no change profile |
| Decisions and unknowns | `project-decisions` | Questions and decisions in the plan, open leverage flags, and unresolved review threads | There are none of these |
| Deployment | `project-deployment` | How the repository deploys, which deployment files the change touches, reversibility from the change profile, and deployment steps in the plan | There is no change profile |

```mermaid
flowchart LR
  facts[Facts from git, GitHub and the plan] --> map[Quest map]
  facts --> change[Change profile]
  facts --> decisions[Decisions and unknowns]
  change -->|risks| verification[Verification]
  change -->|reversibility| deployment[Deployment]
```

Verification and Deployment wait for the change profile, so that no two cards
disagree about the risks. The rest run side by side. A project with one pull
request and no plan needs three calls, or four with open review threads.

**Caching:**

- Each card's key is a digest of the model, the prompt version, and that
  card's inputs. A new commit re-asks about the change. An edited question in
  the plan re-asks only Decisions. A new chat message re-asks nothing.
- Answers are stored in the existing `model_replies` table, one row for each
  card, so they survive a restart and expire with the rest.
- The change query is given its previous risks and keeps the ID and wording of
  any that still hold. Those previous risks stay out of its key, or each
  answer would make the next question new.
- Verification takes only the parsed risks from the change profile, and
  Deployment only the reversibility. A new commit that leaves those, the tests
  and the deployment files alone costs one call, not three.
- Verification's key holds each approach, its standing, and its command or
  trigger. The last result, the time of a run, and whether the code has changed
  since stay out of it. Rust shows those live beside the cached answer, so a CI
  run updates the card and asks nothing.
- While a card refreshes, its last answer stays, marked with the commit it was
  written for. If the refresh fails, the card says so and keeps that mark.

**Limits:** cards load when a page opens, each with its own `Refresh`. One
question is asked once however many pages want it. At most four card calls run
at a time, across all pages. The current dashboard has no such limit, and one
key covers its overview and all its diagrams. That key includes each session's
last three prompts, so one chat message regenerates everything. Stage 2 splits
them into separate queries on this same path.

**Isolation:** each reply is parsed into its card's type. A reply that does not
fit fails that card alone. Measured facts still show when the model is off or
failing.

### Diagrams on cards

A card may carry one small diagram that shows a mechanism the text cannot show
as fast:

| Card | What it can show | Drawn from |
|---|---|---|
| Quest map | The map is itself the picture | The plan, with no model |
| Change profile | How the bug is triggered, step by step, or what the change can reach | The model |
| Verification | Each risk joined to the checks that guard it, with unguarded risks standing alone | The card's data, with no model |
| Verification | How the first check to add would catch its risk | The model |
| Decisions and unknowns | What each choice leads to, and which steps wait on it | The model |
| Deployment | The order of shipping, and the last point where a rollback is easy | The model |

**The gate has three parts,** and a card has no diagram unless all three pass:

1. **The card's own query proposes.** Its reply names the question the picture
   would answer, the kind, and the facts to draw, or `null`. This costs no
   extra call. The prompt asks for `null` when a sentence would do.
2. **Rust sets a floor.** The change must have at least Medium complexity or
   rank. The rank is known only once the change profile answers, and Decisions
   runs beside it, so every card may propose. Rust then drops proposals below
   the floor before anything is drawn. A small fix for a serious bug ranks High,
   so it keeps its picture of how the bug is triggered.
3. **The drawing must be valid and small:** at most eight nodes or
   participants, checked by the existing diagram parser with its one repair
   attempt. A drawing that fails is left out, and the card stands without it.

The guard picture in Verification needs no model and shows whenever there are
at least two risks.

Drawing is a second query, `project-card-diagram`, so the text appears first.
It reads only the card's parsed answer and the facts named in step 1, and those
are its whole key. It reuses the four existing kinds: architecture, flow,
sequence and state.

**The Diagrams section stays, for the overview.** It answers what the project is
and how its parts fit. Its planner is told that triggers, coverage, choices and
rollback belong to the cards, so that no picture appears twice.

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
  | Not backed | It names a commit the branch does not hold, or a pull request that closed unmerged |
  | Not confirmed | Git or GitHub could not say |

- **The commit comes from git, not from the file.** A commit cannot contain its
  own hash, so an agent that ticks a step in the commit that finishes it has no
  hash to write. Switchboard finds the commit that turned the step to `[x]`,
  and counts it as landed when it also changed files other than the plan. It
  reads the plan's history once, parses every version, and follows each step
  through rewording and reordering. `git blame` would name the last commit to
  touch the line, which is the wrong one once a step is reworded. A tick that a
  merge brought in is traced down the branch that made it. When git fails, or
  the map could not be read at the time, the step is "not confirmed", and a
  failure is asked again at the next refresh.
- **A named commit or pull request overrides that.** Use one when the tick came
  later than the work, when one commit ticked several old steps, or when the
  plan is outside a repository and has no history. The weakest name decides.
- A list that does not parse shows its line number and the reason.
- The code calls these *steps*. `phase` already means operational status.

**The plan anchors the project.** A project with an unfinished plan stays
listed when it has no session and no open pull request. A compiled project
joins a plan when a session wrote the file, or when a step names one of its
pull requests. Projects that join the same plan become one.

**A project with no plan gets a short map from facts alone:** written, checks
green, reviewed, merged. A `Plan this` button starts a session with the skill.

**The query writes only the headline:** where the work stands and what to do
next. It never adds, ticks or reorders a step.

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
- **Reversibility** is judged here, because it decides Risk in the guide. It has
  three levels: a revert undoes it; it needs steps, such as a flag or a
  migration; or it cannot be undone, such as deleted data or a published
  format. The last is always High risk.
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

The plan file holds both, under `## Open questions` and `## Decisions`. The
query orders them by what they block. It may add a question it finds in a
review thread, marked "suggested" until someone writes it into the plan.

### 5. Deployment

Verification covers the time before release. This covers the time after.

- **Ship:** what must happen, in what order, and who must act.
- **Watch:** the signal that would show a fault, and who would see it first.
- **Roll back:** the steps, in order. When a revert is enough, this is one line.
  When the change cannot be undone, it says what to do before shipping
  instead, such as a backup or a staged release.

For a pull request to a repository you do not deploy, the card is one line:
"Ships when merged and released."

### Detail follows rank

Each card opens with a one-line verdict and unfolds for detail. A Low-rank
project shows five lines. A High-rank project opens with its unguarded risks
and open questions unfolded.

## Build order

Each stage is useful alone and ends in a commit.

### 1. Quest maps

- Write the `project-plan` skill and link it in `home/files.nix`.
- Add `src/plan.rs`: parse a plan file into a `QuestMap`, with typed errors
  that carry a line number. `review::Plan` already uses the shorter name.
- Find plan files in the `plans/` directory of each live worktree and in the
  private plans directory.
- Anchor projects to plans, and derive the short map for the rest.
- Draw the map in a new `web/project-map.js`. `web/app.js` is already 15,398
  lines.
- Convert this file and the `billiards` plan as the first two users.

**Check:** a seeded property test that any input parses or fails with a line
number and never panics; a round-trip law; and `tests/cli.rs` cases for a step
ticked with its work, ticked alone, ticked but not committed, and reworded
after its tick; a named commit that does not exist; a renamed project; a
finished phase with no session; and two plans that claim one pull request.

### 2. Card queries and the change profile

- Add `src/cards.rs`: one path that builds a card's facts, looks up its key,
  asks, parses and stores. Serve each card at
  `/api/projects/{id}/cards/{card}`, with `/refresh` to ask again.
- Fetch `additions`, `deletions`, `changedFiles`, file paths and the diff for
  each pull request, and the same from git for work with no pull request.
- Compute complexity in Rust from named thresholds, and rename the pill.
- Add the `project-change` and `project-map` queries.
- Add the diagram gate and `project-card-diagram`, first for the change profile.
- Move the overview and the overview diagrams onto the same path, each with its
  own key. Leave chat messages out of the diagrams' key.
- Let you override any rating, using the existing override records.

**Check:** `tests/cli.rs` counts calls to the model stand-in. A new chat
message makes none; a new commit asks about the change once; two pages opened
together ask once; a restart asks nothing; one unusable reply leaves the other
cards standing. A Low change never asks for a drawing, a one-line fix ranked
High does, and an invalid drawing leaves its card intact. The same change gives
the same measurements from GitHub and from git.

Then you rate ten recent changes before seeing the model's ratings. Use the
comparison to fix the guide, and to decide whether this card needs a larger
model than the other four. Do not ship ratings that disagree with yours on
more than two of the ten ranks.

### 3. Verification

- Detect approaches from manifests, test files, fuzz targets, CI workflows,
  and flake checks. Use the check names already in the GitHub record where no
  checkout exists.
- Draw the standing table and the fixed strengths and blind spots.
- Add the `project-verification` query: a guard for each risk, and what to add.
  Rust rejects a guard that the inventory does not hold.
- Draw the guard picture from the card's data.
- Narrow `risksOrMissed` to loose ends, so no warning appears twice.

**Check:** one fixture repository for each approach. Removing the evidence
lowers the standing, and an unreadable file gives `unknown`, never `none`. A
new commit that leaves the risks unchanged does not ask this query again. A new
CI result changes the card without a model call.

### 4. Decisions and deployment

- Read `## Open questions`, `## Decisions` and `## Deployment` from the plan.
- Find deployment files: release and deploy workflows, migrations, and Nix
  host and service modules.
- Add the `project-decisions` and `project-deployment` queries, with their
  gated diagrams.

**Check:** a change marked as not reversible never shows "revert" as its
rollback, and a project whose deployment cannot be found says `unknown`.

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
- Tiles show cached answers only, so opening the grid asks nothing.
- Offer the cards through the MCP server and `switchboard dump`.
- Describe the format in the README.

**Check:** the UI smoke run at desktop and phone width, by keyboard, with no
console errors.

## Risks of this plan

| Risk | Rating | Guard |
|---|---|---|
| The page becomes a form nobody reads | High | One-line verdicts, detail by rank, and a trial on `billiards` before stage 2 |
| A confident wrong rating hides a real risk | High | The ten-change comparison, visible evidence, and overrides |
| An old answer passes for a current one | Medium | Every card names the commit it was written for |
| Maps go stale | Medium | Steps are ticked in the commit that finishes them, and a bare tick reads only "marked done" |
| Detectors miss an unusual setup | Medium | `unknown` as its own standing |
| A diagram looks right and is wrong | Medium | It draws only facts the card names, and its question is printed above it |
| Model cost grows | Low | At most five small calls for a page and four gated drawings, each asked again only when its own inputs change |

Reversibility: it needs steps. Stage 1 adds a table, `plan_files`, and an older
build refuses a database with a newer schema. Going back means stopping the
daemon and restoring a copy of `switchboard.db`, with its `-wal` file, made
before the first start of the new build. Everything else is a view over files
and cached answers. Stage 2 adds fields to stored override records, which must
stay optional so that an older build of the same schema can still read them.

## Out of scope

- Editing plan files from the page. An agent or an editor does that.
- Running tests, fuzzers or coverage from Switchboard.
- Time estimates and deadlines.
- Syncing with Linear, GitHub Projects, or another tracker.

## Decisions

- **2026-12-24: each card is its own cached model query.** A card then fails,
  refreshes and expires alone, and each prompt stays small. One combined
  `project-assess` query was the alternative.
- **2026-12-24: "Deployment" replaces "Landing and recovery".** Recovery was two
  things. How hard a change is to undo is a property of the change, so it moved
  to the change profile. The rollback steps are part of deploying, so they stay
  with it.
- **2026-12-24: five cards.** "Purpose" became the Goal at the top of the plan.
  "Cost and effort" was left out, because nothing here could measure it.
- **2026-12-24: any card may carry one small diagram, behind a gate.** The
  separate Diagrams section stays for the overview.
- **2026-12-24: plans for repositories you do not own live in a private
  directory** outside every repository, set by
  `services.switchboard.plansDir`. Committing them upstream would expose your
  notes.
- **2026-12-24: a project needs a written plan when it has more than one pull
  request, or its rank is High.** Everything else uses the short map from facts.
- **2026-12-24: a step may stay at "marked done".** Research and design steps
  often change nothing but the plan, so they have no work to land.
- **2026-12-24: the overview and its diagrams become separate cached queries**
  in stage 2.

## Open questions

None.

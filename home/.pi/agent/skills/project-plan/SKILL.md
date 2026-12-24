---
name: project-plan
description: Write or update a project's plan file with a quest map, the list of steps that shows what is done, what is happening now, and what comes next. Use when asked to plan a project, write or update a plan, roadmap or quest map, or to record progress on one, and when finishing work that a plan file lists as a step.
---

# Project plan

A plan is one Markdown file per project. Switchboard reads it and draws the
quest map on the project's page, so the format below is exact. The file is the
only record of the steps: keep it true.

## 1. Find or place the file

Look for an existing plan first: in the `plans/` directory at the root of the
repository, then in the private directory. Update it rather than start a
second one.

For a new plan:

- **The user's own repository,** or one that already has a `plans/` directory:
  `plans/<short-name>.md`.
- **Anyone else's repository:** the private directory, so that the user's notes
  never reach upstream. The request may name it. Otherwise it is
  `~/.local/state/switchboard/plans/`. Never commit such a plan.

## 2. Write it

Read the code, the pull requests and any earlier discussion before you list
steps. Ask the user only what those cannot answer.

```markdown
# Name of the project

## Goal

What is true when this is finished, in two or three sentences.

## Quest map

- [x] Agree on the file format
- [/] Draw the map on the project page
  - Done when: it reads well at phone width.
  - Checked by: `scripts/ui-smoke.sh`
- [ ] Convert the old plans
  - Waits on: a decision about archived plans.

## Decisions

- **2026-12-24: the choice.** The reason, and what was turned down.

## Open questions

1. **The question?** What you recommend, who settles it, and which step waits
   on it.
```

Only `## Quest map` is required. Add design notes in sections of their own.

### Rules for the quest map

- `[x]` is done, `[/]` is happening now, and `[ ]` is ahead. Work on parallel
  tracks is several `[/]` steps.
- Steps are top-level items. A checkbox under another step is an error: make it
  a step of its own, or a plain bullet.
- `Done when:`, `Checked by:` and `Waits on:` are optional, one of each, in
  bullets under the step. Any other bullet there is a note.
- No two steps have the same text, and there are at most 60.

### Good steps

- Three to nine steps. Each ends in something a person could look at or use.
- Name the result, not the activity: "Reads work without the lock", not "Work
  on locking".
- Put what could sink the project first.
- Give a step a `Done when:` if two people could disagree about whether it is
  finished.

## 3. Keep it true

- **Tick a step in the commit that finishes it.** Switchboard then finds that
  commit in the plan's history and shows the step as landed. A tick committed
  alone shows only as "marked done".
- **Name a commit or pull request only when that cannot work:** the tick comes
  later than the work, one commit ticks several old steps, or the plan is
  outside a repository. Write it in the step, as `` (`97abc416`) ``, `(#12)` or
  `(owner/name#12)`. A name replaces what git would say, so a wrong one shows
  as an error.
- Name the pull request in a step that is still open too, once it exists. That
  is how Switchboard knows the pull request belongs to this project.
- When you tick a step, mark the next one `[/]` if work on it starts now.
- Tick a step only when its `Done when:` holds. If it half holds, split the
  step.
- When the plan changes, change the steps. Delete a dropped step and record why
  under `## Decisions`.

Tell the user which step you ticked or changed.

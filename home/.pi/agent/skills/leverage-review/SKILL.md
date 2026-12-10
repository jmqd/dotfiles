---
name: leverage-review
description: Choose the few places where a human reviewer's judgment has leverage (decisions that are hard to reverse, foundations, dependencies, names, data shapes) and map the code bottom-up. Use when asked what a human should review, to triage or queue a review, or to find irreversible or architectural decisions in a diff, branch, PR, or path. Not a line-by-line review.
---

# Leverage review

Triage for a human reviewer. Their attention is the scarce thing, so the
result is a short queue of decisions that are costly to reverse or that turn
on taste, with a bottom-up map to read them against. Details that work and
can be changed later stay black boxes. This is a review, not an edit pass:
change nothing.

## 1. Pick the scope

Use the scope the user names: a path, a commit, a range, a PR number, or the
whole repository. Otherwise take the work in progress: on a feature branch,
everything since it left the default branch, through the working tree; on the
default branch, unpushed commits plus uncommitted work, else the last commit.
Say which scope you used.

A decision's weight lies in what depends on it, so read around the change:
its callers, the data it stores, the modules it sits between.

## 2. Read the brief

`brief.md`, beside this file, is the whole method: the test a flag must pass,
where such decisions hide, and the bottom-up map. Read it now. The steps below
are how to run it.

## 3. Get two readings

Two models that read alone disagree usefully. Unless the user wants a single
pass, pipe the change to `scripts/readers.sh`, which is in this skill's
directory, from the root of the repository:

```sh
git diff <scope> | <skill directory>/scripts/readers.sh
```

It gives the brief and the change to Claude Opus and Gemini Neon, both at
medium effort, each alone and with tools that read but cannot write, and
prints what each returned. `-m` names other models; `-h` lists the rest. For a
path rather than a diff, pipe in a line saying what to read.

Without `omp`, or for a single pass, apply the brief yourself and say that one
reader ran.

## 4. Merge

You edit the queue. You are not a third reader adding flags.

- Check every flag against the code before keeping it: the location, and what
  is said to rest on it. Find callers with the language server or a search.
- Keep a flag both readers raised. Keep a flag one reader raised only if it
  passes the brief's test when you check it. When a reader failed, every
  flag comes from one reader: say the queue rests on one reading.
- Drop what could be fixed in place, what names no alternative, and repeats.
- Join the stories, the call lists and the lists of names and shapes into
  one of each. Mark a call you could not confirm.
- Keep at most seven flags unless the user asks for more. An empty queue is a
  result: say so.

## 5. Report

1. **Scope and readers:** what was read, by which models, and any reader that
   failed.
2. **Story:** the layers, bottom first, one line each.
3. **Calls:** a `mermaid` `graph TD`, caller above callee, of the functions
   that carry the design: about twenty at most.
4. **Names and shapes:** the ones others will use, one line each, with the
   ones a reader doubted marked and why.
5. **Queue:** most leverage first. Head each flag with the decision in a few
   words, where it is (`path:line`, symbol), the brief's heading it falls
   under, and which readers raised it. Then four lines:
   - **Decided:** the choice made, in one sentence
   - **Rests on it:** what depends on it, with counts where you have them
   - **Instead:** the alternative
   - **Ask:** the one question for the human
6. **Left closed:** what was treated as a black box, in one line.

Then stop and let the human answer. Fix nothing unasked.

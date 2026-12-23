# OMP custom magic words

Standalone prose keywords recognized by the [`magic-words`](../.pi/agent/extensions/magic-words/core.ts) extension. In `omp`, each word gets animated gradient highlighting and, like `workflowz`, injects a hidden notice before the turn. Words inside code, paths and URLs are ignored.

| Word | What it does | Example |
| :--- | :--- | :--- |
| `flakenosis` | Triage failing CI job: fix if flake, suggest fix if PR bug | `flakenosis <ci-job-url>` |
| `perfhunt` | Deep perf pass via dotfiles rules; measure first, big wins | `perfhunt src/solver` |
| `netneg` | Net-negative LOC pass: cut dupes, fluff comments, bloat | `netneg src/engine` |
| `prvet` | Local-only PR review and ship verdict (never posts) | `prvet <pr-url>` |
| `retroaudit` | Audit recent commits (24h), verify in `HEAD`, commit fixes | `retroaudit 3d` |
| `repomaid` | Repo hygiene: security, deps, stale overrides, lint 1-by-1 | `repomaid workflowz` |
| `grugship` | Final sweep, logical commits, push branch, open draft PR | `grugship` |
| `testrigor` | Add behavioral/fuzz/gap tests or cut low-value tests | `testrigor src/parser` |
| `tokenburn` | Autonomous sweep for high-confidence bugs, perf, cleanups | `tokenburn workflowz` |
| `prtriage` | Rank open/draft PRs by mergeability: CI, reviews, next steps | `prtriage tursodatabase org` |
| `personareview` | Eleven-persona parallel review merged into one ordered plan | `personareview <pr-url>` |
| `writingreview` | Five-writer prose review merged into one ordered edit plan | `writingreview docs/README.md` |
| `changeclass` | Classify a change and rank it High/Med/Low via the guide | `changeclass <pr-url>` |

Notes:
- Words compose with each other and built-in `omp` keywords (for example, `flakenosis prvet <url>` or `perfhunt src/solver workflowz`).
- Run `/magicwords` inside `omp` to print this table (local only, zero tokens).
- Works in interactive TUI, Switchboard live terminal prompts, `omp acp`, RPC, and `omp -p`.

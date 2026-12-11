---
description: Ask Oracle GPT-5.6 Sol through the Oracle CLI and fold the answer into this Codex thread
argument-hint: PROMPT
---

Use the Oracle CLI as an advisory second-model consult for this request:

$ARGUMENTS

Route through `oracle` with ChatGPT browser mode and GPT-5.6 Sol:

```sh
oracle --engine browser --model gpt-5.6-sol -p "<standalone prompt>"
```

Workflow:

1. Turn the user request into a standalone Oracle prompt. Include only the repo context, constraints, commands, and exact errors Oracle needs.
2. If files are needed, choose the smallest useful file set. Never attach secrets, `.env` files, tokens, credentials, browser profiles, or unrelated whole-repo dumps.
3. For file-backed consults, preview first:

```sh
oracle --engine browser --model gpt-5.6-sol \
  --dry-run summary --files-report \
  -p "<standalone prompt>" \
  --file "<glob-or-path>"
```

4. If the preview is reasonable, run Oracle. Use a 3-5 word slug when the prompt is likely to run for a while, so step 5 can reattach to it by name:

```sh
oracle --engine browser --model gpt-5.6-sol \
  --slug "<3-5-word-slug>" \
  -p "<standalone prompt>" \
  --file "<glob-or-path>"
```

5. If Oracle detaches, times out, or reports a stored session, do not restart the same request first. Reattach:

```sh
oracle status --hours 72
oracle session <id-or-slug> --render
```

6. Present Oracle's answer under `Oracle result`. Put Codex's own interpretation, only when useful, in a separate `Codex note`.

Use API mode only if the user explicitly asks for or approves it, since it can spend API credits.

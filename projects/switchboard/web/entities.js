"use strict";

// Pure entity-@mention, Orderless filtering, prompt-transform diff preview,
// and triage-inbox helpers shared by `app.js` and `tests/entities.test.ts`.

/**
 * Finds an active `@mention` token immediately preceding `cursor` in `text`.
 * Returns `{ start, end, query }` or `null` when the cursor is not inside a
 * mention token.
 */
function findMentionSpan(text, cursor) {
  if (typeof text !== "string" || typeof cursor !== "number") return null;
  const pos = Math.max(0, Math.min(text.length, cursor));
  let start = pos;
  while (start > 0) {
    const ch = text[start - 1];
    if (/\s/.test(ch) || ch === "(" || ch === "[" || ch === ",") break;
    start -= 1;
  }
  const slice = text.slice(start, pos);
  if (!slice.startsWith("@")) return null;
  if (start > 0 && !/[\s([,]/.test(text[start - 1])) return null;
  const query = slice.slice(1);
  if (/\s/.test(query)) return null;
  return { start, end: pos, query };
}

/** Replaces `span` in `text` with `token` followed by a space. */
function applyMentionInsertion(text, span, token) {
  const before = text.slice(0, span.start);
  const after = text.slice(span.end);
  const needsSpace = !after.startsWith(" ");
  const inserted = needsSpace ? `${token} ` : token;
  return {
    text: `${before}${inserted}${after}`,
    cursor: before.length + inserted.length,
  };
}

/** Builds `@`-mention autocomplete candidates from the current `Graph`. */
function buildMentionCandidates(graph) {
  if (!graph) return [];
  const out = [];

  for (const obj of graph.objects ?? []) {
    const numMatch = /^#(\d+)\b/.exec(obj.label);
    const token =
      numMatch && (obj.kind === "pullRequest" || obj.kind === "issueOrPullRequest")
        ? `@pr#${numMatch[1]}`
        : numMatch && obj.kind === "issue"
          ? `@issue#${numMatch[1]}`
          : `@object:${obj.id}`;
    const sub = [obj.kind, obj.state, obj.ciState && `CI ${obj.ciState}`, obj.headBranch]
      .filter(Boolean)
      .join(" · ");
    out.push({
      token,
      badge: obj.kind === "pullRequest" ? "PR" : obj.kind,
      label: obj.label,
      sub,
      hay: `${token} ${obj.label} ${obj.kind} ${obj.url ?? ""} ${obj.headBranch ?? ""}`.toLowerCase(),
    });
  }

  for (const wt of graph.worktrees ?? []) {
    const token = `@worktree:${wt.id}`;
    const sub = [wt.branch, wt.dirtyCount > 0 && `${wt.dirtyCount} uncommitted`].filter(Boolean).join(" · ");
    out.push({
      token,
      badge: "worktree",
      label: wt.folder,
      sub,
      hay: `${token} worktree ${wt.folder} ${wt.path} ${wt.branch ?? ""}`.toLowerCase(),
    });
  }

  for (const art of graph.artifacts ?? []) {
    const token = `@artifact:${art.id}`;
    out.push({
      token,
      badge: art.kind,
      label: art.title,
      sub: art.displayPath,
      hay: `${token} artifact ${art.kind} ${art.title} ${art.displayPath}`.toLowerCase(),
    });
  }

  for (const ws of graph.workstreams ?? []) {
    const token = `@workstream:${ws.id}`;
    out.push({
      token,
      badge: "stream",
      label: ws.name,
      sub: ws.summary ?? `${ws.sessions.length} session${ws.sessions.length === 1 ? "" : "s"}`,
      hay: `${token} workstream stream ${ws.name} ${ws.summary ?? ""}`.toLowerCase(),
    });
  }

  for (const s of graph.sessions ?? []) {
    if (s.supersededBy) continue;
    const token = `@session:${s.id}`;
    out.push({
      token,
      badge: s.harness,
      label: s.title,
      sub: s.shortSummary ?? s.branch ?? s.folder,
      hay: `${token} session ${s.title} ${s.id} ${s.harness} ${s.branch ?? ""} ${s.shortSummary ?? ""}`.toLowerCase(),
    });
  }

  return out;
}

/** Space-separated case-insensitive `Orderless` filter over items with `.hay`. */
function filterOrderless(items, query) {
  const q = (query ?? "").trim().toLowerCase();
  if (!q) return items;
  const tokens = q.split(/\s+/).filter(Boolean);
  return items.filter((item) => tokens.every((t) => item.hay.includes(t)));
}

/**
 * Computes a compact line-level LCS diff between `original` and `transformed`
 * for the composer's out-of-band prompt transform preview.
 */
function diffTransformLines(original, transformed) {
  const a = (original ?? "").split("\n");
  const b = (transformed ?? "").split("\n");
  if (a.length * b.length > 25000) {
    return [
      ...a.map((text) => ({ kind: "del", text })),
      ...b.map((text) => ({ kind: "add", text })),
    ];
  }
  const dp = Array.from({ length: a.length + 1 }, () => new Uint16Array(b.length + 1));
  for (let i = a.length - 1; i >= 0; i -= 1) {
    for (let j = b.length - 1; j >= 0; j -= 1) {
      dp[i][j] = a[i] === b[j] ? dp[i + 1][j + 1] + 1 : Math.max(dp[i + 1][j], dp[i][j + 1]);
    }
  }
  const out = [];
  let i = 0;
  let j = 0;
  while (i < a.length && j < b.length) {
    if (a[i] === b[j]) {
      out.push({ kind: "same", text: a[i] });
      i += 1;
      j += 1;
    } else if (dp[i + 1][j] >= dp[i][j + 1]) {
      out.push({ kind: "del", text: a[i] });
      i += 1;
    } else {
      out.push({ kind: "add", text: b[j] });
      j += 1;
    }
  }
  while (i < a.length) {
    out.push({ kind: "del", text: a[i] });
    i += 1;
  }
  while (j < b.length) {
    out.push({ kind: "add", text: b[j] });
    j += 1;
  }
  return out;
}

/** Picks the primary allow option on a permission inbox item for single-key `a` approval. */
function inboxPrimaryOption(item) {
  const opts = item?.options ?? [];
  if (opts.length === 0) return null;
  return opts.find((o) => typeof o.kind === "string" && o.kind.startsWith("allow")) ?? opts[0];
}

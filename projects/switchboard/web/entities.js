"use strict";

// Pure entity-@mention, slash-command, magic-word, Orderless filtering,
// prompt-transform diff preview, and triage-inbox helpers shared by `app.js`
// and `tests/entities.test.ts`.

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

/**
 * The slash command being typed: the draft starts with `/` and the caret
 * stands in its first word. `query` is what is typed of the name before the
 * caret, and `end` where the word ends. A name holds no `/`, so a draft that
 * starts with a path is not a command, as in omp.
 */
function findSlashSpan(text, caret) {
  if (!text.startsWith("/")) return null;
  const space = text.search(/\s/);
  const end = space === -1 ? text.length : space;
  if (caret < 1 || caret > end || text.slice(1, end).includes("/")) return null;
  return { end, query: text.slice(1, caret) };
}

/**
 * The commands whose name or an alias starts with `query`, case aside, best
 * first: an exact name, an exact alias, a name that starts with it, then an
 * alias that does, each tier in the order the session lists them. `alias`
 * is the alias that matched, or null when the name did.
 */
function rankCommands(commands, query) {
  const typed = query.toLowerCase();
  const ranked = [];
  commands.forEach((command, index) => {
    const name = command.name.toLowerCase();
    const aliases = (command.aliases ?? []).map((alias) => alias.toLowerCase());
    const exactAlias = aliases.indexOf(typed);
    const startAlias = aliases.findIndex((alias) => alias.startsWith(typed));
    const tier =
      name === typed ? 0 : exactAlias !== -1 ? 1 : name.startsWith(typed) ? 2 : startAlias !== -1 ? 3 : -1;
    if (tier === -1) return;
    const alias = tier === 1 ? command.aliases[exactAlias] : tier === 3 ? command.aliases[startAlias] : null;
    ranked.push({ command, alias, tier, index });
  });
  ranked.sort((a, b) => a.tier - b.tier || a.index - b.index);
  return ranked.map(({ command, alias }) => ({ command, alias }));
}

/** Puts `/name` in place of the command word of `text`, with the caret after it and one space. */
function applySlashCommand(text, span, name) {
  const after = text.slice(span.end);
  const inserted = /^\s/.test(after) ? `/${name}` : `/${name} `;
  return { text: `${inserted}${after}`, cursor: name.length + 2 };
}

/**
 * `text` with fenced code blocks and inline code spans blanked out, its
 * lines and length kept, as omp reads a prompt for magic words.
 */
function maskCodeSpans(text) {
  let fence = null;
  return text
    .split("\n")
    .map((line) => {
      if (fence) {
        const close = /^\s{0,3}(`{3,}|~{3,})\s*$/.exec(line);
        if (close && close[1][0] === fence.char && close[1].length >= fence.length) fence = null;
        return " ".repeat(line.length);
      }
      const open = /^\s{0,3}(`{3,}|~{3,})/.exec(line);
      // A backtick fence's info string holds no backtick (CommonMark).
      if (open && (open[1][0] === "~" || !line.slice(open[0].length).includes("`"))) {
        fence = { char: open[1][0], length: open[1].length };
        return " ".repeat(line.length);
      }
      return maskInlineCode(line);
    })
    .join("\n");
}

/** `line` with each backtick span blanked out; a run of backticks with no closing run of the same length stays. */
function maskInlineCode(line) {
  let out = "";
  let at = 0;
  while (at < line.length) {
    const tick = line.indexOf("`", at);
    if (tick === -1) return out + line.slice(at);
    out += line.slice(at, tick);
    let runEnd = tick;
    while (line[runEnd] === "`") runEnd += 1;
    const run = runEnd - tick;
    const close = closingTicks(line, runEnd, run);
    if (close === -1) {
      out += line.slice(tick, runEnd);
      at = runEnd;
    } else {
      out += " ".repeat(close + run - tick);
      at = close + run;
    }
  }
  return out;
}

/** Where a run of exactly `run` backticks starts in `line` from `from`, or -1. */
function closingTicks(line, from, run) {
  let at = from;
  while (at < line.length) {
    const tick = line.indexOf("`", at);
    if (tick === -1) return -1;
    let runEnd = tick;
    while (line[runEnd] === "`") runEnd += 1;
    if (runEnd - tick === run) return tick;
    at = runEnd;
  }
  return -1;
}

// omp's boundaries for a magic word standing alone in prose: not part of a
// longer word, a path, a dotted or `::` name, or a call.
const MAGIC_PREFIX = String.raw`(?<![\p{L}\p{N}_./\\-])(?<!::)`;
const MAGIC_SUFFIX = String.raw`(?![\p{L}\p{N}_/\\-])(?!\.[\p{L}\p{N}_-])(?!\()`;

/**
 * The magic words of `words` that `text` holds in prose, outside code, in
 * the order they first appear. omp matches them exactly, in lowercase.
 */
function findMagicWords(text, words) {
  if (words.length === 0) return [];
  const prose = maskCodeSpans(text);
  return words
    .map((magic) => {
      const escaped = magic.word.replace(/[\\^$.*+?()[\]{}|]/g, "\\$&");
      return { magic, at: prose.search(new RegExp(`${MAGIC_PREFIX}${escaped}${MAGIC_SUFFIX}`, "u")) };
    })
    .filter((found) => found.at !== -1)
    .sort((a, b) => a.at - b.at)
    .map((found) => found.magic);
}

/**
 * The CSS gradient a magic word is drawn in: its hue range at omp's
 * saturation, from its first lightness to its last, or omp's 62% when it
 * names none. A range may pass 360°, so it is stepped through rather than
 * left for the browser to blend across.
 */
function magicWordGradient(magic) {
  const [hueFrom, hueTo] = magic.hue;
  const [lightFrom, lightTo] = magic.lightness ?? [62, 62];
  const steps = 4;
  const stops = [];
  for (let step = 0; step <= steps; step += 1) {
    const share = step / steps;
    const hue = Math.round(hueFrom + (hueTo - hueFrom) * share) % 360;
    const light = Math.round(lightFrom + (lightTo - lightFrom) * share);
    stops.push(`hsl(${hue} 90% ${light}%)`);
  }
  return `linear-gradient(90deg, ${stops.join(", ")})`;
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

"use strict";

// Pure entity-@mention, slash-command, magic-word, Orderless filtering,
// prompt-transform diff preview, and triage-inbox helpers shared by `app.js`
// and `tests/entities.test.ts`.

/**
 * Finds an active `@mention` token containing `cursor` in `text`.
 * Returns `{ start, end, query }` where `query` is the prefix before `cursor`
 * and `end` extends to the end of the mention token so mid-token completions
 * replace the whole token cleanly.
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
  let end = pos;
  while (end < text.length) {
    const ch = text[end];
    if (/\s/.test(ch) || ch === ")" || ch === "]" || ch === "," || ch === ";") break;
    end += 1;
  }
  return { start, end, query };
}

/** Replaces `span` in `text` with `token` followed by a space (unless a space already follows). */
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
  const hasSpace = after.startsWith(" ") || after.startsWith("\t");
  const inserted = hasSpace ? `/${name}` : `/${name} `;
  return { text: `${inserted}${after}`, cursor: name.length + 2 };
}

/**
 * `text` with fenced code blocks and inline code spans (including multi-line
 * spans within a paragraph) blanked out, its lines and length kept, as omp
 * reads a prompt for magic words.
 */
function maskCodeSpans(text) {
  let fence = null;
  const outLines = [];
  let para = [];
  const flushPara = () => {
    if (para.length === 0) return;
    outLines.push(...maskInlineCode(para.join("\n")).split("\n"));
    para = [];
  };
  for (const line of text.split("\n")) {
    if (fence) {
      const close = /^\s{0,3}(`{3,}|~{3,})\s*$/.exec(line);
      if (close && close[1][0] === fence.char && close[1].length >= fence.length) fence = null;
      outLines.push(" ".repeat(line.length));
      continue;
    }
    const open = /^\s{0,3}(`{3,}|~{3,})/.exec(line);
    // A backtick fence's info string holds no backtick (CommonMark).
    if (open && (open[1][0] === "~" || !line.slice(open[0].length).includes("`"))) {
      flushPara();
      fence = { char: open[1][0], length: open[1].length };
      outLines.push(" ".repeat(line.length));
      continue;
    }
    if (/^[ \t]*$/.test(line)) {
      flushPara();
      outLines.push(line);
      continue;
    }
    para.push(line);
  }
  flushPara();
  return outLines.join("\n");
}

/** `chunk` with each backtick span blanked out (preserving newlines); unmatched backticks stay. */
function maskInlineCode(chunk) {
  let out = "";
  let at = 0;
  while (at < chunk.length) {
    const tick = chunk.indexOf("`", at);
    if (tick === -1) return out + chunk.slice(at);
    out += chunk.slice(at, tick);
    let runEnd = tick;
    while (chunk[runEnd] === "`") runEnd += 1;
    const run = runEnd - tick;
    const close = closingTicks(chunk, runEnd, run);
    if (close === -1) {
      out += chunk.slice(tick, runEnd);
      at = runEnd;
    } else {
      out += chunk.slice(tick, close + run).replace(/[^\n]/g, " ");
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

const magicWordRegexCache = new Map();

function magicWordRegex(word) {
  let re = magicWordRegexCache.get(word);
  if (!re) {
    const escaped = word.replace(/[\\^$.*+?()[\]{}|]/g, "\\$&");
    re = new RegExp(`${MAGIC_PREFIX}${escaped}${MAGIC_SUFFIX}`, "u");
    magicWordRegexCache.set(word, re);
  }
  return re;
}

/**
 * The magic words of `words` that `text` holds in prose, outside code, in
 * the order they first appear. omp matches them exactly, in lowercase.
 */
function findMagicWords(text, words) {
  if (words.length === 0) return [];
  const prose = maskCodeSpans(text);
  return words
    .map((magic) => ({ magic, at: prose.search(magicWordRegex(magic.word)) }))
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

function mentionObjectBadge(kind) {
  switch (kind) {
    case "pullRequest":
      return "PR";
    case "issue":
      return "Issue";
    case "issueOrPullRequest":
      return "GitHub";
    case "slackThread":
      return "Slack";
    case "commit":
      return "Commit";
    case "link":
      return "Link";
    default:
      return kind;
  }
}

/** Builds `@`-mention autocomplete candidates from the current `Graph`. */
function buildMentionCandidates(graph) {
  if (!graph) return [];
  const out = [];
  const objects = graph.objects ?? [];
  const shortCounts = new Map();
  const shortTokens = objects.map((obj) => {
    const numMatch = /^#(\d+)\b/.exec(obj.label);
    const short =
      numMatch && (obj.kind === "pullRequest" || obj.kind === "issueOrPullRequest")
        ? `@pr#${numMatch[1]}`
        : numMatch && obj.kind === "issue"
          ? `@issue#${numMatch[1]}`
          : null;
    if (short) shortCounts.set(short, (shortCounts.get(short) ?? 0) + 1);
    return short;
  });

  objects.forEach((obj, idx) => {
    const short = shortTokens[idx];
    // Disambiguate duplicate `#N` across repos with the canonical `@object:<id>`.
    const token = short && shortCounts.get(short) === 1 ? short : `@object:${obj.id}`;
    const badge = mentionObjectBadge(obj.kind);
    const sub = [obj.repository, badge, obj.state, obj.ciState && `CI ${obj.ciState}`, obj.headBranch]
      .filter(Boolean)
      .join(" · ");
    out.push({
      token,
      badge,
      label: obj.label,
      sub,
      hay: `${token} ${short ?? ""} ${obj.label} ${obj.repository ?? ""} ${obj.kind} ${badge} ${obj.url ?? ""} ${obj.headBranch ?? ""}`.toLowerCase(),
    });
  });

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

/** Space-separated case-insensitive `Orderless` filter over items with `.hay`, ranked by match quality. */
function filterOrderless(items, query) {
  const q = (query ?? "").trim().toLowerCase();
  if (!q) return items;
  const tokens = q.split(/\s+/).filter(Boolean);
  const ranked = [];
  items.forEach((item, index) => {
    if (!tokens.every((t) => item.hay.includes(t))) return;
    const tok = (item.token ?? "").toLowerCase();
    const tokBody = tok.startsWith("@") ? tok.slice(1) : tok;
    const lbl = (item.label ?? "").toLowerCase();
    let tier = 4;
    if (tok === q || tokBody === q) tier = 0;
    else if (tok.startsWith(q) || tokBody.startsWith(q)) tier = 1;
    else if (lbl.startsWith(q)) tier = 2;
    else if (tokens.every((t) => lbl.includes(t))) tier = 3;
    ranked.push({ item, tier, index });
  });
  ranked.sort((a, b) => a.tier - b.tier || a.index - b.index);
  return ranked.map((r) => r.item);
}

/**
 * Computes a compact line-level LCS diff between `original` and `transformed`
 * for the composer's out-of-band prompt transform preview.
 */
function diffTransformLines(original, transformed) {
  const a = (original ?? "").split("\n");
  const b = (transformed ?? "").split("\n");
  let lead = 0;
  const minLen = Math.min(a.length, b.length);
  while (lead < minLen && a[lead] === b[lead]) lead += 1;
  let trail = 0;
  while (trail < minLen - lead && a[a.length - 1 - trail] === b[b.length - 1 - trail]) trail += 1;

  const out = [];
  for (let k = 0; k < lead; k += 1) out.push({ kind: "same", text: a[k] });

  const aMid = a.slice(lead, a.length - trail);
  const bMid = b.slice(lead, b.length - trail);
  const m = aMid.length;
  const n = bMid.length;
  if (m === 0 && n === 0) {
    // Only shared lines.
  } else if (m * n > 25000) {
    for (const text of aMid) out.push({ kind: "del", text });
    for (const text of bMid) out.push({ kind: "add", text });
  } else {
    const cols = n + 1;
    const dp = new Uint16Array((m + 1) * cols);
    for (let i = m - 1; i >= 0; i -= 1) {
      const row = i * cols;
      const nextRow = (i + 1) * cols;
      for (let j = n - 1; j >= 0; j -= 1) {
        dp[row + j] =
          aMid[i] === bMid[j] ? dp[nextRow + j + 1] + 1 : Math.max(dp[nextRow + j], dp[row + j + 1]);
      }
    }
    let i = 0;
    let j = 0;
    while (i < m && j < n) {
      if (aMid[i] === bMid[j]) {
        out.push({ kind: "same", text: aMid[i] });
        i += 1;
        j += 1;
      } else if (dp[(i + 1) * cols + j] >= dp[i * cols + j + 1]) {
        out.push({ kind: "del", text: aMid[i] });
        i += 1;
      } else {
        out.push({ kind: "add", text: bMid[j] });
        j += 1;
      }
    }
    while (i < m) {
      out.push({ kind: "del", text: aMid[i] });
      i += 1;
    }
    while (j < n) {
      out.push({ kind: "add", text: bMid[j] });
      j += 1;
    }
  }

  for (let k = a.length - trail; k < a.length; k += 1) out.push({ kind: "same", text: a[k] });
  return out;
}

/** Picks the primary allow option on a permission inbox item for single-key `a` approval. */
function inboxPrimaryOption(item) {
  const opts = item?.options ?? [];
  if (opts.length === 0) return null;
  return opts.find((o) => typeof o.kind === "string" && o.kind.startsWith("allow")) ?? opts[0];
}

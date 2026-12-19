// Parses session text into plain trees that app.js draws: Markdown blocks
// and inlines, and the links found in plain text. Nothing here touches the
// page, so tests/markdown.test.ts runs this file under Node as the browser
// loads it, as a classic script whose functions become globals.
//
// The Markdown is what agents write: CommonMark blocks and inlines plus
// GitHub tables, task items and strikethrough. Reference links, raw HTML and
// footnotes stay literal text. The trees hold text, never HTML, so a
// transcript cannot inject markup. A newline in a paragraph stays in its
// text and is drawn as a line break, as when the text was shown verbatim and
// as someone typing in the composer means it.

// --- Links in plain text ---

// A path counts only where it starts, not after a word or a scheme as in
// `origin/main`, `~/x` or `http://host`. Repo refs likewise require a
// non-path boundary so `a/b/c#1` is not linked as `b/c#1`.
const LINK_PATTERN =
  /(https:\/\/[^\s<>"'`]+|slack:\/\/[^\s<>"'`]+|(?<![\w.~/:-])[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+#\d+\b|(?<![\w.~/:-])\/(?!\/)[A-Za-z0-9_./-]+(?::\d+)?)/g;

/**
 * `text` cut into runs: `{type: "text", text}`, `{type: "url", url}` for an
 * https or slack URL, `{type: "path", path, line, text}` for an absolute
 * path with an optional `:line`, and `{type: "ref", ref}` for owner/repo#N.
 */
function linkTokens(text) {
  const out = [];
  const pushText = (piece) => {
    if (!piece) return;
    const prev = out[out.length - 1];
    if (prev?.type === "text") prev.text += piece;
    else out.push({ type: "text", text: piece });
  };
  const pattern = new RegExp(LINK_PATTERN);
  let last = 0;
  let match;
  while ((match = pattern.exec(text)) !== null) {
    pushText(text.slice(last, match.index));
    let token = match[0];
    let trailing = "";
    const isUrl = token.startsWith("https://") || token.startsWith("slack://");
    // Strip trailing sentence punctuation, keeping balanced `)` inside URLs.
    while (token.length > 0) {
      const ch = token[token.length - 1];
      if (ch === ")" && isUrl) {
        const opens = (token.match(/\(/g) ?? []).length;
        const closes = (token.match(/\)/g) ?? []).length;
        if (closes <= opens) break;
      } else if (!/[.,;:!?)\]]/.test(ch)) {
        break;
      }
      trailing = ch + trailing;
      token = token.slice(0, -1);
    }
    if (token.startsWith("https://") || token.startsWith("slack://")) {
      const schemeLen = token.startsWith("https://") ? 8 : 8;
      if (token.length > schemeLen) out.push({ type: "url", url: token });
      else pushText(token);
    } else if (token.startsWith("/")) {
      const colon = token.lastIndexOf(":");
      const hasLine = colon > 0 && /^\d+$/.test(token.slice(colon + 1));
      const path = hasLine ? token.slice(0, colon) : token;
      if (path.length > 3 && !path.startsWith("//")) {
        const line = hasLine ? Number.parseInt(token.slice(colon + 1), 10) : null;
        out.push({ type: "path", path, line, text: token });
      } else pushText(token);
    } else out.push({ type: "ref", ref: token });
    pushText(trailing);
    last = pattern.lastIndex;
  }
  pushText(text.slice(last));
  return out;
}

/**
 * Where a Markdown link may lead: `{type: "url", url}` for what the daemon
 * opens, `{type: "path", path, line}` for what the editor opens, or null
 * for anything else, which is shown and not followed.
 */
function linkTarget(url) {
  if (typeof url !== "string" || /\s/.test(url)) return null;
  if ((url.startsWith("https://") || url.startsWith("slack://")) && url.length > 8) {
    return { type: "url", url };
  }
  const local = /^(\/(?!\/)[^:#?]+)(?::(\d+))?$/.exec(url);
  if (!local) return null;
  return { type: "path", path: local[1], line: local[2] ? Number.parseInt(local[2], 10) : null };
}

// --- Markdown blocks ---
//
// Blocks are `{type: "para" | "heading", level?, content}`,
// `{type: "code", lang, text}`, `{type: "rule"}`, `{type: "quote", blocks}`,
// `{type: "list", ordered, start, loose, items: [{task, blocks}]}` with
// `task` null, true or false, and `{type: "table", align, head, rows}` whose
// cells are inline content. Inline content is a list of `{type: "text",
// text}`, `{type: "code", text}`, `{type: "em" | "strong" | "del",
// children}` and `{type: "link", url, children}`.

const MD_BLANK = /^[ \t]*$/;
const MD_FENCE = /^( {0,3})(`{3,}|~{3,})(.*)$/;
const MD_FENCE_CLOSE = /^ {0,3}(`{3,}|~{3,})[ \t]*$/;
const MD_HEADING = /^ {0,3}(#{1,6})(?:[ \t]+(.*?))?(?:[ \t]+#+)?[ \t]*$/;
const MD_SETEXT = /^ {0,3}(=+|-+)[ \t]*$/;
const MD_RULE = /^ {0,3}([-*_])(?:[ \t]*\1){2,}[ \t]*$/;
const MD_QUOTE = /^ {0,3}>/;
const MD_ITEM = /^( {0,3})([-+*]|\d{1,9}[.)])(?=[ \t]|$)/;
const MD_TASK = /^\[([ xX])\](?:[ \t]+|$)/;
const MD_TABLE_DELIM = /^ {0,3}\|?[ \t]*:?-+:?[ \t]*(?:\|[ \t]*:?-+:?[ \t]*)*\|?[ \t]*$/;

function parseMarkdown(text) {
  return mdBlocks(text.replace(/\r\n?/g, "\n").split("\n"));
}

/** Columns of leading whitespace, with tab stops every four columns. */
function mdIndent(line) {
  let col = 0;
  for (const ch of line) {
    if (ch === " ") col += 1;
    else if (ch === "\t") col += 4 - (col % 4);
    else break;
  }
  return col;
}

/** `line` without up to `cols` columns of leading whitespace. */
function mdDedent(line, cols) {
  let col = 0;
  let i = 0;
  while (i < line.length && col < cols) {
    if (line[i] === " ") col += 1;
    else if (line[i] === "\t") {
      const width = 4 - (col % 4);
      // A tab that reaches past the cut leaves its remainder as spaces.
      if (col + width > cols) return " ".repeat(col + width - cols) + line.slice(i + 1);
      col += width;
    } else break;
    i += 1;
  }
  return line.slice(i);
}

/** Length of the run of `ch` starting at `at`. */
function mdRun(text, at, ch) {
  let end = at;
  while (text[end] === ch) end += 1;
  return end - at;
}

/** Start of the first run of exactly `length` backticks at or after `from`, or -1. */
function mdBacktickRun(text, from, length, deadBacktick) {
  if (deadBacktick) {
    const deadFrom = deadBacktick.get(length);
    if (deadFrom !== undefined && from >= deadFrom) return -1;
  }
  let at = text.indexOf("`", from);
  while (at >= 0) {
    const run = mdRun(text, at, "`");
    if (run === length) return at;
    at = text.indexOf("`", at + run);
  }
  if (deadBacktick) {
    const prev = deadBacktick.get(length);
    if (prev === undefined || from < prev) deadBacktick.set(length, from);
  }
  return -1;
}

/** Index just past the code span opening at `at`, or past its backticks when it never closes. */
function mdSkipCodeSpan(text, at, deadBacktick) {
  const run = mdRun(text, at, "`");
  const close = mdBacktickRun(text, at + run, run, deadBacktick);
  return close < 0 ? at + run : close + run;
}

function mdFenceOpen(line) {
  const m = MD_FENCE.exec(line);
  if (!m || (m[2][0] === "`" && m[3].includes("`"))) return null;
  return { indent: m[1].length, marker: m[2], lang: m[3].trim().split(/\s+/)[0] };
}

function mdFenceCloses(line, fence) {
  const m = MD_FENCE_CLOSE.exec(line);
  return m !== null && m[1][0] === fence.marker[0] && m[1].length >= fence.marker.length;
}

/** Whether line `at` starts a block that ends a paragraph or a lazy continuation. */
function mdInterrupts(lines, at) {
  const line = lines[at];
  if (mdFenceOpen(line) || MD_HEADING.test(line) || MD_RULE.test(line) || MD_QUOTE.test(line)) {
    return true;
  }
  const item = MD_ITEM.exec(line);
  // Only an item with text can cut a paragraph short, and only a numbered
  // one that counts from 1, so "in\n2024. Then" stays one paragraph.
  if (item && !MD_BLANK.test(line.slice(item[0].length))) {
    if (!/\d/.test(item[2]) || Number.parseInt(item[2], 10) === 1) return true;
  }
  return mdTableAt(lines, at) !== null;
}

function mdBlocks(lines) {
  const blocks = [];
  let i = 0;
  while (i < lines.length) {
    const line = lines[i];
    if (MD_BLANK.test(line)) {
      i += 1;
      continue;
    }
    const fence = mdFenceOpen(line);
    const heading = MD_HEADING.exec(line);
    if (fence) i = mdFencedCode(lines, i, fence, blocks);
    else if (mdIndent(line) >= 4) i = mdIndentedCode(lines, i, blocks);
    else if (heading) {
      const content = parseInline((heading[2] ?? "").trim());
      blocks.push({ type: "heading", level: heading[1].length, content });
      i += 1;
    } else if (MD_RULE.test(line)) {
      blocks.push({ type: "rule" });
      i += 1;
    } else if (MD_QUOTE.test(line)) i = mdQuote(lines, i, blocks);
    else if (MD_ITEM.test(line)) i = mdList(lines, i, blocks);
    else if (mdTableAt(lines, i)) i = mdTable(lines, i, blocks);
    else i = mdParagraph(lines, i, blocks);
  }
  return blocks;
}

function mdFencedCode(lines, start, fence, blocks) {
  const code = [];
  let i = start + 1;
  // A fence left open runs to the end, as in text still streaming in.
  while (i < lines.length && !mdFenceCloses(lines[i], fence)) {
    code.push(mdDedent(lines[i], fence.indent));
    i += 1;
  }
  blocks.push({ type: "code", lang: fence.lang, text: code.join("\n") });
  return i + 1;
}

function mdIndentedCode(lines, start, blocks) {
  let i = start;
  let end = start;
  while (i < lines.length && (MD_BLANK.test(lines[i]) || mdIndent(lines[i]) >= 4)) {
    if (!MD_BLANK.test(lines[i])) end = i + 1;
    i += 1;
  }
  const code = lines.slice(start, end).map((line) => mdDedent(line, 4));
  blocks.push({ type: "code", lang: "", text: code.join("\n") });
  return end;
}

/** Whether the last inner line cannot take a lazy paragraph continuation. */
function mdBlocksLazy(prevLine) {
  return (
    MD_BLANK.test(prevLine) ||
    MD_HEADING.test(prevLine) ||
    MD_RULE.test(prevLine) ||
    mdFenceOpen(prevLine) !== null ||
    MD_FENCE_CLOSE.test(prevLine)
  );
}

function mdQuote(lines, start, blocks) {
  const inner = [];
  let i = start;
  let fence = null;
  while (i < lines.length) {
    const line = lines[i];
    if (MD_QUOTE.test(line)) {
      const stripped = line.replace(/^ {0,3}> ?/, "");
      if (fence) {
        if (mdFenceCloses(stripped, fence)) fence = null;
      } else {
        fence = mdFenceOpen(stripped);
      }
      inner.push(stripped);
    } else if (
      fence ||
      MD_BLANK.test(line) ||
      mdBlocksLazy(inner[inner.length - 1]) ||
      mdInterrupts(lines, i)
    ) {
      break;
    } else inner.push(line);
    i += 1;
  }
  blocks.push({ type: "quote", blocks: mdBlocks(inner) });
  return i;
}

function mdList(lines, start, blocks) {
  const first = MD_ITEM.exec(lines[start]);
  const ordered = /\d/.test(first[2]);
  // A different bullet or delimiter starts a new list.
  const delimiter = first[2].slice(-1);
  const list = {
    type: "list",
    ordered,
    start: ordered ? Number.parseInt(first[2], 10) : 1,
    loose: false,
    items: [],
  };
  let i = start;
  let gapBefore = false;
  while (i < lines.length) {
    const m = MD_ITEM.exec(lines[i]);
    if (!m || /\d/.test(m[2]) !== ordered || m[2].slice(-1) !== delimiter || MD_RULE.test(lines[i])) {
      break;
    }
    if (gapBefore) list.loose = true;

    const markerEnd = m[0].length;
    const rest = lines[i].slice(markerEnd);
    const gap = mdIndent(rest);
    // Text set five or more columns past the marker is indented code, and
    // the item's own indent is then one column.
    const pad = MD_BLANK.test(rest) || gap > 4 ? 1 : gap;
    const contentIndent = markerEnd + pad;
    const body = [MD_BLANK.test(rest) ? "" : mdDedent(rest, pad)];
    let fence = mdFenceOpen(body[0]);
    i += 1;
    while (i < lines.length) {
      const line = lines[i];
      let kept;
      if (MD_BLANK.test(line)) kept = "";
      else if (mdIndent(line) >= contentIndent) kept = mdDedent(line, contentIndent);
      else if (
        !fence &&
        !mdBlocksLazy(body[body.length - 1]) &&
        // Any marker here starts an item, even one that could not cut a paragraph.
        !MD_ITEM.test(line) &&
        !mdInterrupts(lines, i)
      ) {
        kept = line.trimStart();
      } else break;
      if (fence) {
        if (mdFenceCloses(kept, fence)) fence = null;
      } else fence = mdFenceOpen(kept);
      body.push(kept);
      i += 1;
    }
    gapBefore = false;
    while (body.length > 1 && body[body.length - 1] === "") {
      body.pop();
      gapBefore = true;
    }

    const task = MD_TASK.exec(body[0]);
    if (task) body[0] = body[0].slice(task[0].length);
    if (mdHasInnerGap(body)) list.loose = true;
    list.items.push({ task: task ? task[1] !== " " : null, blocks: mdBlocks(body) });
  }
  blocks.push(list);
  return i;
}

/** Whether an item's own blocks, not those of a nested list or code, are parted by a blank line. */
function mdHasInnerGap(body) {
  let fence = null;
  let seenContent = false;
  let blank = false;
  for (const line of body) {
    if (fence) {
      if (mdFenceCloses(line, fence)) fence = null;
    } else if (MD_BLANK.test(line)) {
      if (seenContent) blank = true;
    } else {
      if (blank && mdIndent(line) === 0) return true;
      seenContent = true;
      blank = false;
      fence = mdFenceOpen(line);
    }
  }
  return false;
}

/** Cells of a table row. A `|` inside a code span does not part cells. */
function mdRowCells(line) {
  let row = line.trim();
  if (row.startsWith("|")) row = row.slice(1);
  if (row.endsWith("|")) {
    let slashes = 0;
    for (let k = row.length - 2; k >= 0 && row[k] === "\\"; k -= 1) slashes += 1;
    if (slashes % 2 === 0) row = row.slice(0, -1);
  }
  const cells = [];
  const deadBacktick = new Map();
  let cur = "";
  let i = 0;
  while (i < row.length) {
    if (row[i] === "\\" && row[i + 1] === "|") {
      cur += "|";
      i += 2;
    } else if (row[i] === "\\") {
      cur += row.slice(i, i + 2);
      i += 2;
    } else if (row[i] === "`") {
      const next = mdSkipCodeSpan(row, i, deadBacktick);
      cur += row.slice(i, next);
      i = next;
    } else if (row[i] === "|") {
      cells.push(cur.trim());
      cur = "";
      i += 1;
    } else {
      cur += row[i];
      i += 1;
    }
  }
  cells.push(cur.trim());
  return cells;
}

/** The header of the table starting at line `at`, or null. */
function mdTableAt(lines, at) {
  const head = lines[at];
  const delimiter = lines[at + 1];
  if (delimiter === undefined || !head.includes("|") || !delimiter.includes("|")) return null;
  if (!MD_TABLE_DELIM.test(delimiter)) return null;
  const cells = mdRowCells(head);
  const align = mdRowCells(delimiter).map((cell) => {
    const left = cell.startsWith(":");
    const right = cell.endsWith(":");
    return left && right ? "center" : right ? "right" : left ? "left" : null;
  });
  return cells.length === align.length ? { cells, align } : null;
}

function mdTable(lines, start, blocks) {
  const { cells, align } = mdTableAt(lines, start);
  const rows = [];
  let i = start + 2;
  while (i < lines.length && lines[i].includes("|") && !MD_BLANK.test(lines[i])) {
    const line = lines[i];
    if (mdFenceOpen(line) || MD_HEADING.test(line) || MD_QUOTE.test(line) || MD_RULE.test(line) || MD_ITEM.test(line)) {
      break;
    }
    const row = mdRowCells(line).slice(0, cells.length);
    while (row.length < cells.length) row.push("");
    rows.push(row.map(parseInline));
    i += 1;
  }
  blocks.push({ type: "table", align, head: cells.map(parseInline), rows });
  return i;
}

function mdParagraph(lines, start, blocks) {
  const text = [lines[start].trim()];
  let i = start + 1;
  while (i < lines.length && !MD_BLANK.test(lines[i])) {
    const setext = MD_SETEXT.exec(lines[i]);
    if (setext) {
      const level = setext[1][0] === "=" ? 1 : 2;
      blocks.push({ type: "heading", level, content: parseInline(text.join("\n")) });
      return i + 1;
    }
    if (mdInterrupts(lines, i)) break;
    text.push(lines[i].trim());
    i += 1;
  }
  blocks.push({ type: "para", content: parseInline(text.join("\n")) });
  return i;
}

// --- Markdown inlines ---

// Characters at which an inline construct can start. `/` starts a path,
// which is kept whole so `/x/__init__.py` is not read as emphasis.
const MD_SPECIAL = /[\\`<[!*_~/]/g;
const MD_ESCAPABLE = /[!-/:-@[-`{-~]/;
const MD_PATH = /\/[A-Za-z0-9_./-]+(?::\d+)?/y;
const MD_AUTOLINK = /<((?:https?|slack):\/\/[^\s<>]+)>/y;
const MD_LINK_TAIL =
  /[ \t]*(?:<([^<>\n]*)>|((?:[^\s()\\]|\\.|\((?:[^\s()\\]|\\.)*\))*))(?:[ \t]+(?:"[^"]*"|'[^']*'|\([^()]*\)))?[ \t]*\)/y;
const MD_WORD = /[\p{L}\p{N}]/u;
const MD_SPACE = /\s/;

const MD_MAX_DEPTH = 32;

/** Inline content of `text`; see the block comment above for its nodes. */
function parseInline(text, inLink = false, depth = 0) {
  if (depth >= MD_MAX_DEPTH) return text ? [{ type: "text", text }] : [];
  const out = [];
  let plain = "";
  const push = (node) => {
    if (plain) out.push({ type: "text", text: plain });
    plain = "";
    out.push(node);
  };
  // Memoized lookahead bounds keep unmatched delimiters linear in `text.length`.
  const memo = {
    deadBacktick: new Map(),
    deadEmphasis: new Map(),
    brackets: undefined,
    lastCloseParen: undefined,
  };

  let i = 0;
  while (i < text.length) {
    MD_SPECIAL.lastIndex = i;
    const next = MD_SPECIAL.exec(text)?.index ?? text.length;
    plain += text.slice(i, next);
    i = next;
    if (i >= text.length) break;

    const ch = text[i];
    if (ch === "\\") {
      const escaped = text[i + 1];
      // Before a newline the backslash marks a hard break, which every newline already is.
      if (escaped === "\n") i += 1;
      else if (escaped !== undefined && MD_ESCAPABLE.test(escaped)) {
        plain += escaped;
        i += 2;
      } else {
        plain += ch;
        i += 1;
      }
    } else if (ch === "`") {
      const run = mdRun(text, i, "`");
      const close = mdBacktickRun(text, i + run, run, memo.deadBacktick);
      if (close < 0) plain += "`".repeat(run);
      else push({ type: "code", text: mdCodeSpanText(text.slice(i + run, close)) });
      i = close < 0 ? i + run : close + run;
    } else if (ch === "<" && !inLink) {
      MD_AUTOLINK.lastIndex = i;
      const m = MD_AUTOLINK.exec(text);
      if (m) {
        push({ type: "link", url: m[1], children: [{ type: "text", text: m[1] }] });
        i = MD_AUTOLINK.lastIndex;
      } else {
        plain += ch;
        i += 1;
      }
    } else if (!inLink && (ch === "[" || (ch === "!" && text[i + 1] === "["))) {
      const image = ch === "!";
      const link = mdLinkAt(text, image ? i + 1 : i, memo);
      if (link) {
        // Images are not fetched; their alt text links to them.
        const children = image
          ? [{ type: "text", text: link.label || link.url }]
          : parseInline(link.label, true, depth + 1);
        push({ type: "link", url: link.url, children });
        i = link.end;
      } else {
        plain += ch;
        i += 1;
      }
    } else if (ch === "*" || ch === "_" || ch === "~") {
      const span = mdEmphasisAt(text, i, memo);
      if (span) {
        push({ type: span.tag, children: parseInline(text.slice(span.from, span.to), inLink, depth + 1) });
        i = span.end;
      } else {
        const run = mdRun(text, i, ch);
        plain += ch.repeat(run);
        i += run;
      }
    } else if (ch === "/") {
      MD_PATH.lastIndex = i;
      const path = MD_PATH.exec(text)?.[0] ?? ch;
      plain += path;
      i += path.length;
    } else {
      plain += ch;
      i += 1;
    }
  }
  if (plain) out.push({ type: "text", text: plain });
  return out;
}

function mdCodeSpanText(raw) {
  const code = raw.replaceAll("\n", " ");
  const padded = code.length > 2 && code.startsWith(" ") && code.endsWith(" ") && code.trim();
  return padded ? code.slice(1, -1) : code;
}

/** Pairs every `[` in `text` with its matching `]` in one pass, skipping escapes and code spans. */
function mdBracketMatches(text, deadBacktick) {
  const matches = new Map();
  const stack = [];
  let i = 0;
  while (i < text.length) {
    const ch = text[i];
    if (ch === "\\") i += 2;
    else if (ch === "`") i = mdSkipCodeSpan(text, i, deadBacktick);
    else {
      if (ch === "[") stack.push(i);
      else if (ch === "]" && stack.length > 0) matches.set(stack.pop(), i);
      i += 1;
    }
  }
  return matches;
}

/** The inline link whose `[` is at `at`: its label, destination and end, or null. */
function mdLinkAt(text, at, memo) {
  let close;
  if (memo) {
    if (memo.brackets === undefined) {
      memo.lastCloseParen = text.lastIndexOf(")");
      memo.brackets =
        memo.lastCloseParen > at && text.indexOf("](", at) >= 0
          ? mdBracketMatches(text, memo.deadBacktick)
          : null;
    }
    if (!memo.brackets) return null;
    close = memo.brackets.get(at);
    if (close === undefined || text[close + 1] !== "(" || close + 2 > memo.lastCloseParen) {
      return null;
    }
  } else {
    let depth = 0;
    let i = at;
    while (i < text.length) {
      const ch = text[i];
      if (ch === "\\") i += 2;
      else if (ch === "`") i = mdSkipCodeSpan(text, i);
      else {
        if (ch === "[") depth += 1;
        else if (ch === "]") depth -= 1;
        if (depth === 0) break;
        i += 1;
      }
    }
    if (text[i] !== "]" || text[i + 1] !== "(") return null;
    close = i;
  }
  MD_LINK_TAIL.lastIndex = close + 2;
  const m = MD_LINK_TAIL.exec(text);
  if (!m) return null;
  const url = (m[1] ?? m[2]).replace(/\\([!-/:-@[-`{-~])/g, "$1");
  return { label: text.slice(at + 1, close), url, end: MD_LINK_TAIL.lastIndex };
}

/**
 * The emphasis, strong or strikethrough span whose opening delimiter run
 * starts at `at`, or null. Delimiters follow CommonMark's flanking rules in
 * short: an opener is followed by a non-space, a closer preceded by one, and
 * `_` does not open or close inside a word, so `snake_case_name` is plain.
 */
function mdEmphasisAt(text, at, memo) {
  const ch = text[at];
  const run = mdRun(text, at, ch);
  if (ch === "~" && run !== 2) return null;
  const width = Math.min(run, 2);
  const after = text[at + run];
  if (after === undefined || MD_SPACE.test(after)) return null;
  if (ch === "_" && MD_WORD.test(text[at - 1] ?? "")) return null;

  const deadKey = `${ch}${width}`;
  if (memo) {
    const dead = memo.deadEmphasis.get(deadKey);
    if (dead && (at + run >= dead.after || (at + run >= dead.from && at + run < dead.beforeCode))) {
      return null;
    }
  }

  let j = at + run;
  // Both `[at + run, firstCode)` (before any skipped code span) and `[safeFrom, EOF)`
  // have no closer for `deadKey`; interior bytes of a skipped span remain eligible
  // in case an autolink earlier held `` ` ``.
  let firstCode = text.length;
  let safeFrom = j;
  while (j < text.length) {
    const c = text[j];
    if (c === "\\") {
      j += 2;
      continue;
    }
    if (c === "`") {
      const next = mdSkipCodeSpan(text, j, memo?.deadBacktick);
      if (next > j + mdRun(text, j, "`")) {
        if (firstCode === text.length) firstCode = j;
        safeFrom = next;
      }
      j = next;
      continue;
    }
    if (c !== ch) {
      j += 1;
      continue;
    }
    const close = mdRun(text, j, ch);
    // A lone `*` does not close on `**`, which belongs to a strong span.
    const fits = width === 2 ? close >= 2 : close !== 2;
    const flanks =
      !MD_SPACE.test(text[j - 1]) && !(ch === "_" && MD_WORD.test(text[j + close] ?? ""));
    if (fits && flanks) {
      // Spare opener characters belong inside, so the closer's are taken
      // from the end of its run: `***x***` is strong around `*x*`.
      const to = run > width ? j + close - width : j;
      const tag = ch === "~" ? "del" : width === 2 ? "strong" : "em";
      return { tag, from: at + width, to, end: to + width };
    }
    j += close;
  }
  if (memo) {
    const prev = memo.deadEmphasis.get(deadKey);
    const nextDead = {
      from: prev ? Math.min(prev.from, at + run) : at + run,
      beforeCode: prev ? Math.max(prev.beforeCode, firstCode) : firstCode,
      after: prev ? Math.min(prev.after, safeFrom) : safeFrom,
    };
    memo.deadEmphasis.set(deadKey, nextDead);
  }
  return null;
}

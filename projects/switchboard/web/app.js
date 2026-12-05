"use strict";

// Every string from the server is inserted as text, never as markup. The sole
// exception is `/graph.svg`, which the server escapes and DOMParser validates.
// Every consequential control, curation and host action routes through the daemon.

const LINKS = {
  mentioned: { tag: "mentioned", heading: "Only mentioned in output" },
  viewed: { tag: "viewed", heading: "Looked at by the session" },
  pasted: { tag: "pasted", heading: "Pasted by you" },
  acted: { tag: "changed", heading: "Changed by the session" },
  branch: { tag: "branch PR", heading: "Pull request of the session's branch" },
  created: { tag: "created", heading: "Created by the session" },
  pinned: { tag: "pinned", heading: "Pinned to the session" },
};
const ORDER = Object.keys(LINKS);

const ACTIVITY = {
  waitingOnUser: "waiting on you",
  working: "working",
  idle: "idle",
  unknown: "state unknown",
  interrupted: "interrupted",
  closed: "closed",
};

const KIND = {
  pullRequest: "PR",
  issue: "issue",
  issueOrPullRequest: "PR/issue",
  commit: "commit",
  slackThread: "Slack",
  link: "link",
};

const CONTROL_LABELS = {
  acpHosted: "ACP",
  bridgeAttached: "TUI bridge",
  resumableViaAcp: "ACP ready",
  externalLiveTui: "terminal TUI",
  readOnly: "read-only",
};

const ACP_HARNESSES = new Set(["omp", "agy", "gemini", "claude"]);

const COMMAND_TITLES = {
  "nav.down": "Next item",
  "nav.up": "Previous item",
  "nav.left": "Collapse / back",
  "nav.right": "Open / expand",
  "nav.top": "First item",
  "nav.bottom": "Last item",
  "entity.open": "Open in main pane",
  "entity.openExternal": "Open URL / editor via daemon",
  "section.toggle": "Fold / unfold section",
  "sidebar.filter": "Filter current sidebar",
  "sidebar.sessions": "Sessions sidebar",
  "sidebar.workstreams": "Workstreams sidebar",
  "sidebar.overlaps": "Overlaps sidebar",
  "sidebar.objects": "PRs & Objects sidebar",
  "mode.insert": "Reply in composer",
  "mode.steer": "Steer active turn",
  "hover.toggle": "Detail card at point",
  "mark.toggle": "Mark / unmark session",
  "mark.clear": "Clear marks",
  "picker.all": "Jump to anything",
  "picker.sessions": "Jump to session",
  "picker.objects": "Jump to PR / issue / Slack",
  "slot.alternate": "Previous viewed item",
  "view.workspace": "Main workspace pane",
  "view.board": "Workstream board",
  "view.topology": "Topology map",
  "group.consolidate": "Consolidate overlapping sessions",
  "group.pin": "Pin PR or URL to session",
  "group.muteOverlap": "Mute intentional overlap",
  "acp.spawn": "New ACP session",
  "acp.fork": "Fork session via ACP",
  "acp.resume": "Connect session via ACP",
  "acp.abort": "Stop active turn",
  "review.open": "Review session's commits",
  "review.next": "Next block in review",
  "review.prev": "Previous block in review",
  "review.approve": "Approve block",
  "review.reject": "Reject block with a note",
  "review.comment": "Comment on block",
  "review.edit": "Open block in editor",
  "help.toggle": "Keyboard shortcuts",
};

const LEADER_GROUPS = {
  g: { title: "Groups & Links", hint: "Consolidate, pin, mute" },
  a: { title: "Agent Control", hint: "Spawn, fork, stop" },
  v: { title: "Stage Views", hint: "Workspace, board, topology" },
};

const SLOT_TABS = [
  ["chat", "Conversation", null],
  ["review", "Review", "Review this session's commits (SPC r)"],
  ["details", "Details", null],
];

/** The review commands, as the Review tab names them beside their keys. */
const REVIEW_KEYS = [
  ["review.next", "next"],
  ["review.prev", "previous"],
  ["review.approve", "approve"],
  ["review.reject", "reject"],
  ["review.comment", "comment"],
  ["review.edit", "open in editor"],
];

const DEFAULT_KEYMAP = {
  preset: "hjkl",
  normal: {
    ArrowUp: "nav.up", ArrowDown: "nav.down", ArrowLeft: "nav.left", ArrowRight: "nav.right",
    h: "nav.left", j: "nav.down", k: "nav.up", l: "nav.right",
    gg: "nav.top", G: "nav.bottom", Enter: "entity.open", Tab: "section.toggle",
    i: "mode.insert", I: "mode.steer", K: "hover.toggle",
    o: "entity.openExternal", gx: "entity.openExternal",
    m: "mark.toggle", u: "mark.clear", "/": "sidebar.filter", "?": "help.toggle",
    n: "review.next", p: "review.prev", a: "review.approve", x: "review.reject",
    c: "review.comment", e: "review.edit",
    " ": "mode.leader",
  },
  leader: {
    " ": "picker.all",
    s: "sidebar.sessions",
    w: "sidebar.workstreams",
    o: "sidebar.overlaps",
    p: "sidebar.objects",
    r: "review.open",
    Tab: "slot.alternate",
    "g c": "group.consolidate",
    "g l": "group.pin",
    "g m": "group.muteOverlap",
    "a n": "acp.spawn",
    "a f": "acp.fork",
    "a x": "acp.abort",
    "v m": "view.workspace",
    "v b": "view.board",
    "v g": "view.topology",
    "?": "help.toggle",
  },
};

const state = {
  graph: null,
  history: null,
  historyLoading: false,
  keymap: DEFAULT_KEYMAP,
  mode: "normal", // "normal" | "insert" | "steer" | "leader" | "picker" | "sheet"
  chord: "",
  view: "workspace", // "workspace" | "board" | "topology"
  railMode: "sessions", // "sessions" | "workstreams" | "overlaps" | "objects"
  slot: { target: null, tab: "chat" }, // tab: "chat" | "review" | "details"
  lastTarget: null,
  pointKey: null,
  railItems: [],
  folded: new Set(["sec:history", "sec:superseded"]),
  marked: new Set(),
  filterText: "",
  links: new Map(), // sessionId -> LinkView
  acp: { sessions: [], permissions: [] },
  partials: new Map(), // sessionId -> string
  entities: new Map(), // uri -> Entity record
  hoverPinned: false,
  hoverUri: null,
  pickerAll: [],
  pickerItems: [],
  pickerIndex: 0,
};

let paneChat = null;
const partialNode = document.createElement("div");
partialNode.className = "turn assistant partial";
const unfoldedTools = new Set();
const fullEntries = new Map(); // `${scope}:${sessionId}:${entryId}` -> string
const drafts = new Map();
const deliveryModes = new Map(); // sessionId -> "followUp" | "steer"
const attempts = new Map(); // sessionId -> { text, id }
const warmingSessions = new Map(); // sessionId -> Promise

/** Puts `text` in a session's reply box, whether the box is shown or not,
 * after anything already typed there. */
function draftInto(sessionId, text) {
  const box = [...document.querySelectorAll(".composer textarea")].find(
    (shown) => shown.dataset.sessionId === sessionId,
  );
  const held = (box ? box.value : drafts.get(sessionId)) ?? "";
  const next = held.includes(text) ? held : held.trim() ? `${held}\n\n${text}` : text;
  drafts.set(sessionId, next);
  if (box) box.value = next;
}

let hoverTimer = null;

const $ = (id) => document.getElementById(id);

function el(tag, props, ...children) {
  const node = document.createElement(tag);
  for (const [name, value] of Object.entries(props ?? {})) {
    if (value === null || value === undefined || value === false) continue;
    if (name === "class") node.className = value;
    else if (name.startsWith("on") && typeof value === "function") {
      node.addEventListener(name.slice(2).toLowerCase(), value);
    } else {
      node.setAttribute(name, value === true ? "" : String(value));
    }
  }
  for (const child of children.flat(4)) {
    if (child || child === 0) node.append(child);
  }
  return node;
}

/** Replaces a node's children with what `el` would give it: nested lists
 * are flattened, and what is absent is left out. */
function fill(node, ...children) {
  node.replaceChildren(...children.flat(4).filter((child) => child || child === 0));
}

const plural = (count, noun) => `${count} ${noun}${count === 1 ? "" : "s"}`;

function ago(millis) {
  const minutes = Math.max(0, Math.round((Date.now() - millis) / 60000));
  if (minutes < 1) return "now";
  if (minutes < 60) return `${minutes}m`;
  if (minutes < 60 * 48) return `${Math.round(minutes / 60)}h`;
  return `${Math.round(minutes / 1440)}d`;
}

function when(iso) {
  const date = new Date(iso);
  return Number.isNaN(date.getTime()) ? String(iso) : date.toLocaleString();
}

function scopeData(scope) {
  return scope === "history" ? state.history : state.graph;
}

function groupKey(session) {
  return session.repository ?? session.folder;
}

/** Prominent Opus-low short summary for a session, with fallback to detail summary. */
function sessionHeadline(session) {
  return session?.shortSummary ?? session?.summary?.text ?? null;
}

/** Short `#N` or key badge text for a pull request / object pill. */
function shortObjectRef(obj) {
  if (!obj) return "";
  const hashMatch = /#\d+/.exec(obj.label);
  if (hashMatch) return hashMatch[0];
  return obj.label.slice(0, 18);
}

/** Renders the small neutral grey pills (harness, topic tag, primary PR) for a session. */
function sessionGreyPills(session, objectsById, clickablePr = false) {
  const pills = [el("span", { class: "grey-pill", title: `Harness: ${session.harness}` }, session.harness)];
  if (session.topic && session.topic !== session.harness) {
    pills.push(el("span", { class: "grey-pill", title: `Topic: ${session.topic}` }, session.topic));
  }
  if (objectsById) {
    const prEdge = session.objects?.find((e) => {
      const obj = objectsById.get(e.object);
      return obj && (obj.kind === "pullRequest" || obj.kind === "issueOrPullRequest");
    });
    const prObj = prEdge ? objectsById.get(prEdge.object) : null;
    if (prObj) {
      const dotClass =
        prObj.ciState === "failure"
          ? "ci-failure"
          : prObj.ciState === "success"
            ? "ci-success"
            : prObj.state;
      if (clickablePr) {
        pills.push(
          el(
            "button",
            {
              type: "button",
              class: "grey-pill",
              "data-entity": `object:${prObj.id}`,
              title: prObj.label,
              onclick: (e) => {
                e.stopPropagation();
                openTarget({ type: "object", id: prObj.id, scope: "live" });
              },
            },
            el("span", { class: `dot sm ${dotClass}` }),
            shortObjectRef(prObj),
          ),
        );
      } else {
        pills.push(
          el(
            "span",
            { class: "grey-pill", title: prObj.label },
            el("span", { class: `dot sm ${dotClass}` }),
            shortObjectRef(prObj),
          ),
        );
      }
    }
  }
  return pills;
}

function canDriveSession(session) {
  if (!session) return false;
  if (
    session.controlMode === "acpHosted" ||
    session.controlMode === "bridgeAttached" ||
    session.controlMode === "resumableViaAcp"
  ) {
    return true;
  }
  if (session.controlMode === "externalLiveTui" && ACP_HARNESSES.has(session.harness)) {
    return true;
  }
  return false;
}

/** Warms ACP in the background as soon as the user enters Insert on a resumable session. */
function warmSessionAcp(session) {
  if (!session || session.controlMode !== "resumableViaAcp") return null;
  if (!ACP_HARNESSES.has(session.harness)) return null;
  if (state.acp.sessions.some((s) => s.session === session.id)) return null;
  const existing = warmingSessions.get(session.id);
  if (existing) return existing;
  const promise = daemonAction(
    { type: "acpResume", session: session.id },
    { quiet: true },
  ).finally(() => {
    warmingSessions.delete(session.id);
  });
  warmingSessions.set(session.id, promise);
  return promise;
}

// --- Daemon Actions ---

async function daemonAction(payload, opts = {}) {
  try {
    const response = await fetch("/api/actions", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(payload),
    });
    const data = await response.json().catch(() => ({}));
    if (!response.ok) {
      if (!opts.quiet) notifyError(data.error ?? `Action failed (${response.status})`);
      return { ok: false, error: data.error };
    }
    return { ok: true, data };
  } catch {
    if (!opts.quiet) notifyError("Switchboard daemon did not answer.");
    return { ok: false, error: "unreachable" };
  }
}

function openExternalUrl(url) {
  if (typeof url !== "string") return;
  if (!url.startsWith("https://") && !url.startsWith("slack://")) return;
  void daemonAction({ type: "openUrl", url });
}

function openEditorPath(path, line) {
  if (typeof path !== "string" || !path.startsWith("/")) return;
  void daemonAction({ type: "openEditor", path, line: line ?? null });
}

function notifyError(msg) {
  const notice = $("notice");
  notice.hidden = false;
  notice.textContent = msg;
  setTimeout(() => {
    if (notice.textContent === msg && !state.graph?.leaseError) {
      notice.hidden = true;
    }
  }, 4500);
}

/** Link button that delegates outbound URLs to the daemon. */
function externalLink(url, text) {
  if (typeof url !== "string" || (!url.startsWith("https://") && !url.startsWith("slack://"))) {
    return document.createTextNode(text);
  }
  return el(
    "button",
    {
      type: "button",
      class: "inline-link",
      title: `Open ${url}`,
      onclick: (e) => {
        e.stopPropagation();
        openExternalUrl(url);
      },
    },
    text,
  );
}

/** Linkifies https/slack URLs, owner/repo#N shorthand, and /abs/path:line in text (see `linkTokens`). */
function linkifyText(text) {
  if (!text) return [""];
  return linkTokens(text).map((token) => {
    switch (token.type) {
      case "text":
        return token.text;
      case "url":
        return externalLink(token.url, token.url);
      case "path": {
        const link = editorLink(token.path, token.line, token.text);
        link.classList.add("mono");
        return link;
      }
      case "ref":
        return refLink(token.ref);
      default:
        throw new Error(`unknown link token ${token.type}`);
    }
  });
}

/** A button for owner/repo#N: the object when the graph has it, else GitHub. */
function refLink(ref) {
  const lower = ref.toLowerCase();
  const known = state.graph?.objects.find(
    (o) =>
      o.url?.toLowerCase().endsWith(lower.replace("#", "/pull/")) ||
      o.url?.toLowerCase().endsWith(lower.replace("#", "/issues/")) ||
      o.label.toLowerCase().startsWith(lower),
  );
  const ghUrl = `https://github.com/${ref.replace("#", "/issues/")}`;
  return el(
    "button",
    {
      type: "button",
      class: "inline-link",
      onclick: (e) => {
        e.stopPropagation();
        if (known) openTarget({ type: "object", id: known.id, scope: "live" });
        else openExternalUrl(ghUrl);
      },
    },
    ref,
  );
}

/** A button that opens `filePath`, at `line` when given, in the editor via the daemon. */
function editorLink(filePath, line, ...children) {
  return el(
    "button",
    {
      type: "button",
      class: "inline-link",
      title: "Open in editor via daemon",
      onclick: (e) => {
        e.stopPropagation();
        openEditorPath(filePath, line);
      },
    },
    children,
  );
}

// --- Markdown ---
//
// web/markdown.js parses; this draws its trees with `el`, so text reaches
// the page only as text nodes.

/** A `div.md` holding `text` rendered as Markdown. */
function renderMarkdown(text) {
  return el("div", { class: "md" }, parseMarkdown(text ?? "").map(mdBlockNode));
}

function mdBlockNode(block) {
  switch (block.type) {
    case "para":
      return el("p", {}, mdInlineNodes(block.content));
    case "heading":
      return el(`h${block.level}`, {}, mdInlineNodes(block.content));
    case "code":
      return mdCodeBlock(block.lang, block.text);
    case "rule":
      return el("hr", {});
    case "quote":
      return el("blockquote", {}, block.blocks.map(mdBlockNode));
    case "list":
      return el(
        block.ordered ? "ol" : "ul",
        { class: block.loose ? "loose" : null, start: block.start !== 1 ? block.start : null },
        block.items.map((item) =>
          el(
            "li",
            { class: item.task === null ? null : "task" },
            item.task !== null && el("input", { type: "checkbox", disabled: true, checked: item.task }),
            item.blocks.map(mdBlockNode),
          ),
        ),
      );
    case "table": {
      const cell = (tag, content, column) =>
        // A class, not a style attribute: the page's CSP refuses inline styles.
        el(tag, { class: block.align[column] && `align-${block.align[column]}` }, mdInlineNodes(content));
      return el(
        "div",
        { class: "md-table" },
        el(
          "table",
          {},
          el("thead", {}, el("tr", {}, block.head.map((content, c) => cell("th", content, c)))),
          block.rows.length > 0 &&
            el(
              "tbody",
              {},
              block.rows.map((row) => el("tr", {}, row.map((content, c) => cell("td", content, c)))),
            ),
        ),
      );
    }
    default:
      throw new Error(`unknown Markdown block ${block.type}`);
  }
}

function mdCodeBlock(lang, code) {
  const copy = el(
    "button",
    {
      type: "button",
      class: "md-copy",
      title: "Copy code",
      onclick: async (e) => {
        e.stopPropagation();
        let label = "Copied";
        try {
          await navigator.clipboard.writeText(code);
        } catch {
          // The clipboard is refused outside a secure context or without focus.
          label = "Copy failed";
        }
        copy.textContent = label;
        setTimeout(() => {
          copy.textContent = "Copy";
        }, 1200);
      },
    },
    "Copy",
  );
  return el(
    "div",
    { class: lang ? "md-code" : "md-code bare" },
    el("div", { class: "md-code-bar" }, lang && el("span", { class: "md-code-lang" }, lang), copy),
    el("pre", {}, el("code", {}, /^(diff|patch)$/i.test(lang) ? mdDiffLines(code) : code)),
  );
}

function mdDiffLines(code) {
  const lines = code.split("\n");
  return lines.map((line, index) => {
    const kind = /^(\+\+\+|---|diff |index )/.test(line)
      ? "meta"
      : line.startsWith("@@")
        ? "hunk"
        : line.startsWith("+")
          ? "add"
          : line.startsWith("-")
            ? "del"
            : null;
    const text = index < lines.length - 1 ? `${line}\n` : line;
    return kind ? el("span", { class: `diff-${kind}` }, text) : text;
  });
}

/** DOM for inline content, flat; plain text is linkified and its newlines become line breaks. */
function mdInlineNodes(content) {
  return content.flatMap((node) => {
    switch (node.type) {
      case "text":
        return node.text
          .split("\n")
          .flatMap((line, index) => (index > 0 ? [el("br", {}), ...linkifyText(line)] : linkifyText(line)));
      case "code":
        return el("code", {}, linkifyText(node.text));
      case "em":
      case "strong":
      case "del":
        return el(node.type, {}, mdInlineNodes(node.children));
      case "link":
        return mdLink(node.url, mdInlineNodes(node.children));
      default:
        throw new Error(`unknown Markdown inline ${node.type}`);
    }
  });
}

function mdLink(url, children) {
  const target = linkTarget(url);
  if (target === null) {
    // Neither the daemon nor the editor opens it, so it is shown, not followed.
    return el("span", { class: "md-link", title: url }, children);
  }
  switch (target.type) {
    case "url":
      return externalLink(target.url, children);
    case "path":
      return editorLink(target.path, target.line, children);
    default:
      throw new Error(`unknown link target ${target.type}`);
  }
}

// --- Entity Index ---

function overlapId(ov) {
  return `${ov.sessions[0]}:${ov.sessions[1]}`;
}

function rebuildEntityIndex() {
  state.entities.clear();
  const graph = state.graph;
  if (!graph) return;
  for (const obj of graph.objects) {
    state.entities.set(`object:${obj.id}`, { kind: "object", scope: "live", data: obj });
  }
  for (const s of graph.sessions) {
    state.entities.set(`session:${s.id}`, { kind: "session", scope: "live", data: s });
  }
  for (const ws of graph.workstreams ?? []) {
    state.entities.set(`workstream:${ws.id}`, { kind: "workstream", scope: "live", data: ws });
  }
  for (const ov of graph.overlaps ?? []) {
    const key = `overlap:${overlapId(ov)}`;
    state.entities.set(key, { kind: "overlap", scope: "live", data: ov });
  }
  for (const perm of currentPermissions()) {
    state.entities.set(`perm:${perm.requestId}`, { kind: "perm", scope: "live", data: perm });
  }
  if (state.history) {
    for (const obj of state.history.objects) {
      if (!state.entities.has(`object:${obj.id}`)) {
        state.entities.set(`object:${obj.id}`, { kind: "object", scope: "history", data: obj });
      }
    }
    for (const s of state.history.sessions) {
      state.entities.set(`history:${s.id}`, { kind: "session", scope: "history", data: s });
    }
  }
}

function currentPermissions() {
  const fromAcp = state.acp?.permissions ?? [];
  if (fromAcp.length > 0) return fromAcp;
  return state.graph?.pendingPermissions ?? [];
}

// --- Selection & Single Wide Main Pane ---

function defaultTarget() {
  const active = state.graph?.sessions.find((s) => !s.supersededBy) ?? state.graph?.sessions[0];
  return active ? { type: "session", id: active.id, scope: "live" } : null;
}

function currentTarget() {
  return state.slot.target ?? defaultTarget();
}

function openTarget(target) {
  if (!target) return;
  const prev = currentTarget();
  if (prev && (prev.type !== target.type || prev.id !== target.id || prev.scope !== target.scope)) {
    state.lastTarget = prev;
  }
  state.slot.target = target;
  const hash = `#${target.type}=${encodeURIComponent(target.id)}${target.scope === "history" ? "&history" : ""}`;
  if (location.hash !== hash) history.replaceState(null, "", hash);
  if (state.view !== "workspace") state.view = "workspace";
  render();
}

function setRailMode(mode) {
  if (!["sessions", "workstreams", "overlaps", "objects"].includes(mode)) return;
  state.railMode = mode;
  state.pointKey = null;
  render();
  $("rail-list").focus();
}

function setMode(next) {
  state.mode = next;
  state.chord = "";
  $("which-key").hidden = next !== "leader";
  if (next === "leader") renderWhichKey("");
  updateModeBar();
}

function updateModeBar() {
  const pill = $("mode-pill");
  const labels = {
    normal: "NORMAL",
    insert: "INSERT",
    steer: "STEER",
    leader: state.chord ? `SPC ${state.chord}` : "SPC …",
    picker: "JUMP",
    sheet: "DIALOG",
  };
  pill.textContent = labels[state.mode] ?? "NORMAL";
  pill.className = `mode-pill mode-${state.mode}`;
  $("keymap-pill").textContent = state.keymap.preset ?? "hjkl";
  const markPill = $("mark-pill");
  markPill.hidden = state.marked.size === 0;
  markPill.textContent = `${state.marked.size} marked`;
  $("btn-view-workspace").setAttribute("aria-pressed", String(state.view === "workspace"));
  $("btn-view-board").setAttribute("aria-pressed", String(state.view === "board"));
  $("btn-view-topology").setAttribute("aria-pressed", String(state.view === "topology"));

  for (const btn of document.querySelectorAll(".rail-mode-btn")) {
    const on = btn.dataset.railMode === state.railMode;
    btn.classList.toggle("is-active", on);
    btn.setAttribute("aria-selected", String(on));
  }

  const graph = state.graph;
  if (graph) {
    const activeSessions = graph.sessions.filter((s) => !s.supersededBy);
    const waiting = activeSessions.filter((s) => s.activity === "waitingOnUser").length + currentPermissions().length;
    const wsCount = (graph.workstreams ?? []).length;
    const ovCount = (graph.overlaps ?? []).length;
    const objCount = graph.objects.length;

    const cs = $("count-sessions");
    cs.textContent = String(activeSessions.length);
    cs.classList.toggle("has-warn", waiting > 0);
    $("count-workstreams").textContent = String(wsCount);
    const co = $("count-overlaps");
    co.textContent = String(ovCount);
    co.classList.toggle("has-warn", ovCount > 0);
    $("count-objects").textContent = String(objCount);
  }
}

// --- Modal Left Sidebar (`sessions` | `workstreams` | `overlaps` | `objects`) ---

function matchesTokens(haystack) {
  const q = state.filterText.trim().toLowerCase();
  if (!q) return true;
  const hay = haystack.toLowerCase();
  return q.split(/\s+/).every((t) => hay.includes(t));
}

function matchesSessionFilter(session, objectsById) {
  return matchesTokens(
    [
      session.title,
      session.topic ?? "",
      session.id,
      session.harness,
      session.repository ?? "",
      session.folder,
      session.branch ?? "",
      session.shortSummary ?? "",
      session.summary?.text ?? "",
      ...session.objects.map((e) => objectsById.get(e.object)?.label ?? ""),
    ].join(" "),
  );
}

function buildRailModel() {
  const graph = state.graph;
  if (!graph) return [];
  const objectsById = new Map(graph.objects.map((o) => [o.id, o]));
  const sessionsById = new Map(graph.sessions.map((s) => [s.id, s]));
  const items = [];

  if (state.railMode === "sessions") {
    const perms = currentPermissions();
    for (const perm of perms) {
      const s = sessionsById.get(perm.session);
      if (!matchesTokens(`${perm.title} ${s?.title ?? perm.session}`)) continue;
      items.push({
        key: `perm:${perm.requestId}`,
        uri: `perm:${perm.requestId}`,
        kind: "perm",
        perm,
        session: s,
      });
    }

    const activeLive = graph.sessions.filter(
      (s) => !s.supersededBy && matchesSessionFilter(s, objectsById),
    );
    const supersededLive = graph.sessions.filter(
      (s) => s.supersededBy && matchesSessionFilter(s, objectsById),
    );

    for (const s of activeLive) {
      items.push({
        key: `live:${s.id}`,
        uri: `session:${s.id}`,
        kind: "session",
        scope: "live",
        session: s,
        objectsById,
      });
    }

    if (supersededLive.length > 0) {
      const secKey = "sec:superseded";
      const folded = state.folded.has(secKey);
      items.push({
        key: secKey,
        kind: "section",
        title: "Superseded",
        count: supersededLive.length,
        folded,
      });
      if (!folded) {
        for (const s of supersededLive) {
          items.push({
            key: `live:${s.id}`,
            uri: `session:${s.id}`,
            kind: "session",
            scope: "live",
            session: s,
            objectsById,
          });
        }
      }
    }

    if (graph.historyCount > 0) {
      const secKey = "sec:history";
      const folded = state.folded.has(secKey);
      items.push({
        key: secKey,
        kind: "section",
        title: `Closed (${graph.historyDays}d)`,
        count: graph.historyCount,
        folded,
      });
      if (!folded && state.history) {
        const histObjects = new Map(state.history.objects.map((o) => [o.id, o]));
        for (const s of state.history.sessions) {
          if (!matchesSessionFilter(s, histObjects)) continue;
          items.push({
            key: `hist:${s.id}`,
            uri: `history:${s.id}`,
            kind: "session",
            scope: "history",
            session: s,
            objectsById: histObjects,
          });
        }
      }
    }
    return items;
  }

  if (state.railMode === "workstreams") {
    for (const ws of graph.workstreams ?? []) {
      const members = ws.sessions.map((id) => sessionsById.get(id)).filter(Boolean);
      const hay = [
        ws.name,
        ws.summary ?? "",
        ...members.map((m) => `${m.title} ${m.shortSummary ?? ""}`),
      ].join(" ");
      if (!matchesTokens(hay)) continue;
      items.push({
        key: `ws:${ws.id}`,
        uri: `workstream:${ws.id}`,
        kind: "workstream",
        ws,
        members,
        objectsById,
      });
    }
    const grouped = new Set((graph.workstreams ?? []).flatMap((w) => w.sessions));
    const solo = graph.sessions.filter(
      (s) => !s.supersededBy && !grouped.has(s.id) && matchesSessionFilter(s, objectsById),
    );
    if (solo.length > 0) {
      const secKey = "sec:solo";
      const folded = state.folded.has(secKey);
      items.push({
        key: secKey,
        kind: "section",
        title: "Ungrouped Sessions",
        count: solo.length,
        folded,
      });
      if (!folded) {
        for (const s of solo) {
          items.push({
            key: `live:${s.id}`,
            uri: `session:${s.id}`,
            kind: "session",
            scope: "live",
            session: s,
            objectsById,
          });
        }
      }
    }
    return items;
  }

  if (state.railMode === "overlaps") {
    for (const ov of graph.overlaps ?? []) {
      const sA = sessionsById.get(ov.sessions[0]);
      const sB = sessionsById.get(ov.sessions[1]);
      const why = ov.details.map(overlapLabel).join(", ");
      const hay = `${sA?.title ?? ""} ${sB?.title ?? ""} ${why} ${ov.severity}`;
      if (!matchesTokens(hay)) continue;
      const id = overlapId(ov);
      items.push({
        key: `overlap:${id}`,
        uri: `overlap:${id}`,
        kind: "overlap",
        overlapId: id,
        overlap: ov,
        sessionsById,
      });
    }
    return items;
  }

  if (state.railMode === "objects") {
    // Count live sessions touching each object (at viewed+ or pinned)
    const sessionCounts = new Map();
    for (const s of graph.sessions) {
      if (s.supersededBy) continue;
      for (const e of s.objects) {
        if (ORDER.indexOf(e.kind) >= ORDER.indexOf("viewed")) {
          sessionCounts.set(e.object, (sessionCounts.get(e.object) ?? 0) + 1);
        }
      }
    }
    const kindRank = {
      pullRequest: 0,
      issueOrPullRequest: 1,
      issue: 2,
      slackThread: 3,
      commit: 4,
      link: 5,
    };
    const sorted = [...graph.objects].sort((a, b) => {
      const kr = (kindRank[a.kind] ?? 9) - (kindRank[b.kind] ?? 9);
      if (kr !== 0) return kr;
      const sc = (sessionCounts.get(b.id) ?? 0) - (sessionCounts.get(a.id) ?? 0);
      if (sc !== 0) return sc;
      return a.label.localeCompare(b.label);
    });
    for (const obj of sorted) {
      const hay = `${obj.label} ${obj.kind} ${obj.state} ${obj.headBranch ?? ""} ${obj.url ?? ""}`;
      if (!matchesTokens(hay)) continue;
      items.push({
        key: `obj:${obj.id}`,
        uri: `object:${obj.id}`,
        kind: "object",
        object: obj,
        sessionCount: sessionCounts.get(obj.id) ?? 0,
      });
    }
    return items;
  }

  return items;
}

function renderRail() {
  const container = $("rail-list");
  const items = buildRailModel();
  state.railItems = items;
  const active = currentTarget();

  if (items.length > 0 && !items.some((it) => it.key === state.pointKey)) {
    const match =
      active &&
      items.find(
        (it) =>
          (active.type === "session" && it.kind === "session" && it.session.id === active.id) ||
          (active.type === "workstream" && it.kind === "workstream" && it.ws.id === active.id) ||
          (active.type === "overlap" && it.kind === "overlap" && it.overlapId === active.id) ||
          (active.type === "object" && it.kind === "object" && it.object.id === active.id),
      );
    state.pointKey = match ? match.key : items[0].key;
  }

  if (items.length === 0) {
    const emptyMsg = {
      sessions: state.filterText ? "No matching sessions." : "No open sessions.",
      workstreams: state.filterText ? "No matching workstreams." : "No multi-session workstreams yet.",
      overlaps: state.filterText ? "No matching overlaps." : "No session overlaps detected.",
      objects: state.filterText ? "No matching objects." : "No PRs, issues, or links indexed yet.",
    };
    fill(container, el("p", { class: "rail-empty" }, emptyMsg[state.railMode] ?? "Nothing here."));
    return;
  }

  const existing = new Map();
  for (const child of [...container.children]) {
    if (child.dataset.key) existing.set(child.dataset.key, child);
  }

  const nextNodes = items.map((item) => {
    const node = existing.get(item.key) ?? document.createElement("div");
    patchRailNode(node, item, active);
    return node;
  });

  let idx = 0;
  for (const wanted of nextNodes) {
    const current = container.children[idx];
    if (current !== wanted) container.insertBefore(wanted, current ?? null);
    idx++;
  }
  while (container.children.length > nextNodes.length) {
    container.lastElementChild.remove();
  }
}

function patchRailNode(node, item, active) {
  node.dataset.key = item.key;
  if (item.uri) node.dataset.entity = item.uri;
  else delete node.dataset.entity;

  const isPoint = state.pointKey === item.key;

  if (item.kind === "section") {
    node.className = `rail-section-head${isPoint ? " is-point" : ""}`;
    const sig = `${item.title}:${item.count}:${item.folded}`;
    if (node.dataset.sig !== sig) {
      node.dataset.sig = sig;
      fill(
        node,
        el("span", {}, item.folded ? "▸" : "▾"),
        el("span", {}, item.title),
        el("span", { class: "count" }, String(item.count)),
      );
      node.onclick = () => {
        state.pointKey = item.key;
        toggleSectionFold(item.key);
      };
    }
    return;
  }

  if (item.kind === "perm") {
    node.className = `rail-item${isPoint ? " is-point" : ""}`;
    const perm = item.perm;
    const sig = `${perm.requestId}:${perm.title}`;
    if (node.dataset.sig !== sig) {
      node.dataset.sig = sig;
      fill(
        node,
        el(
          "div",
          { class: "rail-row" },
          el("span", { class: "dot is-waitingOnUser" }),
          el("span", { class: "rail-title" }, perm.title),
        ),
        el("div", { class: "rail-headline" }, item.session ? item.session.title : perm.session),
        el(
          "div",
          { class: "rail-foot" },
          perm.options.map((opt) =>
            el(
              "button",
              {
                type: "button",
                class: `btn ${opt.kind.startsWith("allow") ? "ok" : "bad"}`,
                onclick: (e) => {
                  e.stopPropagation();
                  void daemonAction({
                    type: "resolvePermission",
                    session: perm.session,
                    requestId: perm.requestId,
                    optionId: opt.optionId,
                  });
                },
              },
              opt.name,
            ),
          ),
        ),
      );
      node.onclick = () => {
        state.pointKey = item.key;
        openTarget({ type: "session", id: perm.session, scope: "live" });
      };
    }
    return;
  }

  if (item.kind === "workstream") {
    const ws = item.ws;
    const isActive = active?.type === "workstream" && active.id === ws.id;
    node.className = ["rail-item", isActive && "is-active", isPoint && "is-point"]
      .filter(Boolean)
      .join(" ");
    const sig = JSON.stringify([ws.name, ws.summary, ws.sessions.length, ws.overlaps]);
    if (node.dataset.sig !== sig) {
      node.dataset.sig = sig;
      fill(
        node,
        el(
          "div",
          { class: "rail-row" },
          el("span", { class: "rail-title" }, ws.name),
          ws.overlaps > 0 && el("span", { class: "badge warn" }, `${ws.overlaps} overlap`),
          el("span", { class: "grey-pill" }, plural(ws.sessions.length, "session")),
        ),
        ws.summary && el("div", { class: "rail-summary" }, ws.summary),
      );
      node.onclick = () => {
        state.pointKey = item.key;
        openTarget({ type: "workstream", id: ws.id, scope: "live" });
      };
    }
    return;
  }

  if (item.kind === "overlap") {
    const ov = item.overlap;
    const isActive = active?.type === "overlap" && active.id === item.overlapId;
    node.className = ["rail-item", isActive && "is-active", isPoint && "is-point"]
      .filter(Boolean)
      .join(" ");
    const sA = item.sessionsById.get(ov.sessions[0]);
    const sB = item.sessionsById.get(ov.sessions[1]);
    const why = ov.details.map(overlapLabel).join(" · ");
    const sig = `${item.overlapId}:${ov.severity}:${why}:${sA?.title}:${sB?.title}`;
    if (node.dataset.sig !== sig) {
      node.dataset.sig = sig;
      fill(
        node,
        el(
          "div",
          { class: "rail-row" },
          el("span", { class: `badge ${ov.severity === "high" ? "bad" : "warn"}` }, ov.severity),
          el(
            "span",
            { class: "rail-title" },
            `${sA?.title ?? ov.sessions[0]} ↔ ${sB?.title ?? ov.sessions[1]}`,
          ),
        ),
        el("div", { class: "rail-summary" }, why),
      );
      node.onclick = () => {
        state.pointKey = item.key;
        openTarget({ type: "overlap", id: item.overlapId, scope: "live" });
      };
    }
    return;
  }

  if (item.kind === "object") {
    const o = item.object;
    const isActive = active?.type === "object" && active.id === o.id;
    node.className = ["rail-item", isActive && "is-active", isPoint && "is-point"]
      .filter(Boolean)
      .join(" ");
    const dotClass =
      o.ciState === "failure"
        ? "ci-failure"
        : o.ciState === "success"
          ? "ci-success"
          : o.state;
    const sig = JSON.stringify([
      o.label,
      o.kind,
      o.state,
      o.ciState,
      o.reviewDecision,
      o.unresolvedThreads,
      item.sessionCount,
    ]);
    if (node.dataset.sig !== sig) {
      node.dataset.sig = sig;
      fill(
        node,
        el(
          "div",
          { class: "rail-row" },
          el("span", { class: `dot ${dotClass}` }),
          el("span", { class: "rail-title" }, o.label),
          el("span", { class: "grey-pill" }, KIND[o.kind] ?? o.kind),
        ),
        el(
          "div",
          { class: "rail-foot" },
          el("span", { class: "rail-sub" }, o.state),
          o.ciState &&
            el(
              "span",
              { class: `badge ${o.ciState === "failure" ? "bad" : o.ciState === "success" ? "ok" : "warn"}` },
              `CI: ${o.ciState}`,
            ),
          o.unresolvedThreads > 0 &&
            el("span", { class: "badge warn" }, `${o.unresolvedThreads} threads`),
          item.sessionCount > 0 &&
            el("span", { class: "grey-pill" }, plural(item.sessionCount, "session")),
        ),
      );
      node.onclick = () => {
        state.pointKey = item.key;
        openTarget({ type: "object", id: o.id, scope: "live" });
      };
    }
    return;
  }

  if (item.kind === "session") {
    const s = item.session;
    const isActive =
      active?.type === "session" && active.id === s.id && active.scope === item.scope;
    const marked = state.marked.has(s.id);
    node.className = [
      "rail-item",
      isActive && "is-active",
      isPoint && "is-point",
      s.supersededBy && "is-superseded",
    ]
      .filter(Boolean)
      .join(" ");

    const headline = sessionHeadline(s);
    const dirtyCount = s.worktree?.dirtyCount ?? 0;
    const linkInfo = state.links.get(s.id);
    const sig = JSON.stringify([
      s.title,
      s.topic,
      headline,
      s.activity,
      s.harness,
      s.branch,
      dirtyCount,
      s.modified,
      s.supersededBy,
      marked,
      s.objects.map((e) => e.object),
      linkInfo?.activeTool,
    ]);
    if (node.dataset.sig !== sig) {
      node.dataset.sig = sig;
      const metaBits = [
        s.branch ?? s.folder,
        dirtyCount > 0 && `${dirtyCount} dirty`,
        linkInfo?.activeTool && `running ${linkInfo.activeTool}`,
        ago(s.modified),
      ].filter(Boolean);

      fill(
        node,
        el(
          "div",
          { class: "rail-row" },
          el("span", { class: `dot is-${s.activity}`, title: ACTIVITY[s.activity] }),
          el("span", { class: "rail-title" }, s.title),
          marked && el("span", { class: "badge mark" }, "m"),
          ...sessionGreyPills(s, item.objectsById, false),
        ),
        headline && el("div", { class: "rail-headline" }, headline),
        el("div", { class: "rail-foot" }, el("span", { class: "rail-sub" }, metaBits.join(" · "))),
      );
      node.onclick = () => {
        state.pointKey = item.key;
        openTarget({ type: "session", id: s.id, scope: item.scope });
      };
    }
  }
}

function overlapLabel(d) {
  switch (d.kind) {
    case "sameWorktree":
      return `same worktree (${d.dirtyCount > 0 ? `${d.dirtyCount} dirty` : "clean"})`;
    case "sharedPullRequest":
      return "same active PR";
    case "sameBranch":
      return `branch ${d.branch}`;
    case "crossBranchFiles":
      return `${d.shared} shared edited files`;
    default:
      return d.kind;
  }
}

function toggleSectionFold(key) {
  if (state.folded.has(key)) {
    state.folded.delete(key);
    if (key === "sec:history" && !state.history && !state.historyLoading) {
      void loadHistory();
    }
  } else {
    state.folded.add(key);
  }
  renderRail();
}

// --- Object Chips & Deep Links ---

function objectChip(object, edge, scope) {
  if (!object) return null;
  const ciClass =
    object.ciState === "failure"
      ? "ci-failure"
      : object.ciState === "pending"
        ? "ci-pending"
        : object.ciState === "success"
          ? "ci-success"
          : object.state;
  const reviewBadge =
    object.reviewDecision === "changesRequested"
      ? "changes"
      : object.reviewDecision === "approved"
        ? "approved"
        : null;
  return el(
    "button",
    {
      type: "button",
      class: `chip${object.inferred ? " inferred" : ""}`,
      "data-entity": `object:${object.id}`,
      title: `${KIND[object.kind] ?? object.kind}: ${object.label} (Shift+click opens external URL)`,
      onclick: (e) => {
        e.stopPropagation();
        const url = edge?.deepUrl ?? object.url;
        if (e.shiftKey && url) {
          openExternalUrl(url);
        } else {
          openTarget({ type: "object", id: object.id, scope });
        }
      },
    },
    el("span", { class: `dot sm ${ciClass}` }),
    el("span", { class: "label" }, object.label),
    edge && el("span", { class: `tag ${edge.kind}` }, LINKS[edge.kind]?.tag ?? edge.kind),
    reviewBadge && el("span", { class: "badge" }, reviewBadge),
    object.unresolvedThreads > 0 &&
      el("span", { class: "badge warn" }, `${object.unresolvedThreads} threads`),
  );
}

// --- Main Workspace Rendering (Single Wide Pane, Board, Topology) ---

function renderWorkspace() {
  $("slots").hidden = state.view !== "workspace";
  $("board-view").hidden = state.view !== "board";
  $("topology-view").hidden = state.view !== "topology";

  if (state.view === "board") {
    renderBoard($("board-view"));
    return;
  }
  if (state.view === "topology") {
    void loadGraphDrawing();
    return;
  }

  renderMainPane($("slot-0"));
}

function emptyWorkspaceExplanation() {
  const graph = state.graph;
  if (!graph) return "Loading…";
  if (graph.leaseError) return `No open sessions shown: could not query leases (${graph.leaseError}).`;
  if (graph.historyCount > 0) {
    return `No live sessions open right now (${plural(graph.historyCount, "closed session")} in the last ${graph.historyDays} days under Closed in the sidebar).`;
  }
  return "No open sessions.";
}

function renderMainPane(container) {
  const target = currentTarget();
  if (!target) {
    container.dataset.kind = "";
    fill(container, el("div", { class: "slot-body" }, el("p", { class: "muted" }, emptyWorkspaceExplanation())));
    return;
  }

  const data = scopeData(target.scope);
  if (!data) {
    if (target.scope === "history" && !state.historyLoading) void loadHistory();
    container.dataset.kind = "";
    fill(container, el("div", { class: "slot-body" }, el("p", { class: "muted" }, "Loading…")));
    return;
  }

  if (target.type === "object") {
    void renderObjectInPane(container, target);
    return;
  }
  if (target.type === "workstream") {
    renderWorkstreamInPane(container, target);
    return;
  }
  if (target.type === "overlap") {
    renderOverlapInPane(container, target);
    return;
  }

  const session = data.sessions.find((s) => s.id === target.id);
  if (!session) {
    container.dataset.kind = "";
    fill(container, el("div", { class: "slot-body" }, el("p", { class: "muted" }, "This session is no longer listed.")));
    return;
  }

  if (container.dataset.kind !== "session") {
    container.dataset.kind = "session";
    fill(
      container,
      el("div", { class: "slot-head" }),
      el("div", { class: "perm-host" }),
      el("div", { class: "slot-body" }),
      buildComposerNode(),
    );
  }

  const head = container.querySelector(":scope > .slot-head");
  const permHost = container.querySelector(":scope > .perm-host");
  const body = container.querySelector(":scope > .slot-body");
  const composer = container.querySelector(":scope > .composer");

  patchSessionHead(head, session, target.scope, data);
  patchSessionPermissions(permHost, session);
  patchComposerNode(composer, session, target.scope);

  if (state.slot.tab === "details") {
    body.dataset.mode = "details";
    fill(body, renderSessionDetailsTab(session, target.scope, data));
    return;
  }
  if (state.slot.tab === "review") {
    renderReviewTab(body, target, session);
    return;
  }

  const key = `${target.scope}:${session.id}`;
  if (paneChat?.key !== key) {
    paneChat = {
      key,
      seen: null,
      turns: null,
      earlier: null,
      failed: null,
      drawn: null,
      loading: false,
    };
  }
  const chat = paneChat;
  if (body.dataset.mode !== `chat:${key}`) {
    body.dataset.mode = `chat:${key}`;
    chat.drawn = null;
    if (!chat.turns) fill(body, el("p", { class: "muted" }, "Loading conversation…"));
  }
  if (chat.turns) {
    drawPaneChat(body, session, target.scope, false);
    drawPanePartial(body, session);
  }
  void refreshPaneChat(target, session);
}

function chatBody(chat) {
  const body = $("slot-0")?.querySelector(":scope > .slot-body");
  return body?.dataset.mode === `chat:${chat.key}` ? body : null;
}

function patchSessionHead(head, session, scope, data) {
  const objectsById = new Map(data.objects.map((o) => [o.id, o]));
  const sessionOverlaps =
    scope === "live"
      ? (state.graph?.overlaps ?? []).filter((ov) => ov.sessions.includes(session.id))
      : [];
  const headline = sessionHeadline(session);
  const fullSummary = session.summary?.text ?? null;
  const sig = JSON.stringify([
    session.id,
    session.title,
    session.topic,
    headline,
    fullSummary,
    session.activity,
    session.controlMode,
    session.harness,
    session.repository,
    session.folder,
    session.branch,
    session.worktree,
    session.supersededBy,
    session.objects,
    sessionOverlaps.length,
    state.slot.tab,
    state.lastTarget,
  ]);
  if (head.dataset.sig === sig) return;
  head.dataset.sig = sig;

  const wt = session.worktree;
  const wtInfo = wt
    ? [
        wt.folder,
        wt.branch && `on ${wt.branch}`,
        wt.ahead > 0 && `↑${wt.ahead}`,
        wt.behind > 0 && `↓${wt.behind}`,
        wt.dirtyCount > 0 && `${wt.dirtyCount} uncommitted`,
      ]
        .filter(Boolean)
        .join(" · ")
    : `${session.repository ?? session.folder}${session.branch ? ` · ${session.branch}` : ""}`;

  const shownEdges = session.objects
    .filter((e) => ORDER.indexOf(e.kind) >= ORDER.indexOf("viewed"))
    .slice(0, 7);

  const deepAnchors = [];
  for (const edge of shownEdges) {
    const obj = objectsById.get(edge.object);
    for (const anchor of [...(edge.anchorDetails ?? []), ...(obj?.anchors ?? [])].slice(0, 3)) {
      if (!deepAnchors.some((a) => a.url === anchor.url)) deepAnchors.push(anchor);
    }
  }

  fill(
    head,
    el(
      "div",
      { class: "slot-head-top" },
      state.lastTarget &&
        el(
          "button",
          {
            type: "button",
            class: "btn",
            title: "Back to previous item (SPC Tab)",
            onclick: () => openTarget(state.lastTarget),
          },
          "← Back",
        ),
      el("span", { class: `dot is-${session.activity}`, title: ACTIVITY[session.activity] }),
      el("h2", { "data-entity": `${scope === "history" ? "history" : "session"}:${session.id}` }, session.title),
      ...sessionGreyPills(session, null, false),
      el("span", { class: "grey-pill" }, CONTROL_LABELS[session.controlMode] ?? session.controlMode),
      session.supersededBy &&
        el(
          "button",
          {
            type: "button",
            class: "btn warn",
            onclick: () => openTarget({ type: "session", id: session.supersededBy, scope: "live" }),
          },
          `Superseded → open active`,
        ),
      sessionOverlaps.length > 0 &&
        el(
          "button",
          {
            type: "button",
            class: "btn warn",
            onclick: () =>
              openTarget({
                type: "overlap",
                id: overlapId(sessionOverlaps[0]),
                scope: "live",
              }),
          },
          `${plural(sessionOverlaps.length, "overlap")} · Inspect`,
        ),
      el(
        "button",
        {
          type: "button",
          class: "btn",
          title: "Pin a PR, issue, Slack thread or URL (SPC g l)",
          onclick: () => openPinSheet(session.id),
        },
        "+ Link",
      ),
      SLOT_TABS.map(([tab, label, title]) =>
        el(
          "button",
          {
            type: "button",
            class: "btn",
            title,
            "aria-pressed": String(state.slot.tab === tab),
            onclick: () => showSlotTab(tab),
          },
          label,
        ),
      ),
    ),
    // Prominent Claude Opus low Short Summary + Full Summary Block
    (headline || fullSummary) &&
      el(
        "div",
        { class: "session-summary-card" },
        headline && el("p", { class: "session-short-summary" }, headline),
        fullSummary &&
          fullSummary !== headline &&
          el("p", { class: "session-full-summary" }, fullSummary),
      ),
    el(
      "div",
      { class: "chips" },
      el("span", { class: "slot-meta" }, wtInfo),
      shownEdges.map((edge) => objectChip(objectsById.get(edge.object), edge, scope)),
      deepAnchors.slice(0, 4).map((anchor) =>
        el(
          "button",
          {
            type: "button",
            class: `chip ${anchor.kind === "checkRun" ? "bad" : ""}`,
            title: `Deep link: ${anchor.url}`,
            onclick: () => openExternalUrl(anchor.url),
          },
          el("span", { class: `dot sm ${anchor.kind === "checkRun" ? "ci-failure" : "open"}` }),
          el("span", { class: "label" }, anchor.label ?? anchor.kind),
        ),
      ),
    ),
  );
}

function patchSessionPermissions(permHost, session) {
  const perms = currentPermissions().filter((p) => p.session === session.id);
  const sig = JSON.stringify(perms);
  if (permHost.dataset.sig === sig) return;
  permHost.dataset.sig = sig;
  fill(
    permHost,
    perms.map((perm) =>
      el(
        "div",
        { class: "perm-banner" },
        el("span", { class: "dot is-waitingOnUser" }),
        el("strong", {}, perm.title),
        perm.options.map((opt) =>
          el(
            "button",
            {
              type: "button",
              class: `btn ${opt.kind.startsWith("allow") ? "ok" : "bad"}`,
              onclick: () =>
                void daemonAction({
                  type: "resolvePermission",
                  session: perm.session,
                  requestId: perm.requestId,
                  optionId: opt.optionId,
                }),
            },
            opt.name,
          ),
        ),
      ),
    ),
  );
}

// --- Conversation & Full-Entry Loading ---

async function refreshPaneChat(target, session) {
  const current = paneChat;
  if (!current || current.loading || current.seen === session.modified) return;
  current.loading = true;
  const response = await fetch(
    `/api/sessions/${encodeURIComponent(session.id)}/conversation?scope=${target.scope}`,
  );
  const page = response.ok ? await response.json() : null;
  current.loading = false;
  if (paneChat !== current) return;
  current.seen = session.modified;
  current.failed = page ? null : response.status;
  const at = current.turns?.findIndex((t) => t.id === page?.turns[0]?.id) ?? -1;
  if (page && at > 0) {
    current.turns = [...current.turns.slice(0, at), ...page.turns];
  } else if (page) {
    current.turns = page.turns;
    current.earlier = page.earlier;
  }
  current.turns ??= [];
  const body = chatBody(current);
  if (!body) return;
  drawPaneChat(body, session, target.scope, false);
  drawPanePartial(body, session);
}

async function loadEarlierTurns(target, session) {
  const current = paneChat;
  if (!current?.earlier || current.loading) return;
  current.loading = true;
  const response = await fetch(
    `/api/sessions/${encodeURIComponent(session.id)}/conversation?scope=${target.scope}&before=${encodeURIComponent(current.earlier)}`,
  );
  const page = response.ok ? await response.json() : null;
  current.loading = false;
  if (paneChat !== current) return;
  if (page) {
    current.turns = [...page.turns, ...current.turns];
    current.earlier = page.earlier;
  }
  const body = chatBody(current);
  if (body) drawPaneChat(body, session, target.scope, true);
}

function drawPaneChat(body, session, scope, grewAbove) {
  const current = paneChat;
  if (!current?.turns) return;
  const linkInfo = state.links.get(session.id);
  const drawn = JSON.stringify([
    current.turns,
    current.earlier,
    current.failed,
    session.activity,
    linkInfo?.queued,
    linkInfo?.activeTool,
    fullEntries.size,
  ]);
  if (current.drawn === drawn) return;
  const first = current.drawn === null;
  current.drawn = drawn;

  const fromEnd = body.scrollHeight - body.scrollTop;
  const atEnd = fromEnd - body.clientHeight < 48;
  const last = current.turns[current.turns.length - 1];

  fill(
    body,
    current.earlier &&
      el(
        "button",
        {
          type: "button",
          class: "btn",
          onclick: () => void loadEarlierTurns({ scope }, session),
        },
        "Show earlier turns",
      ),
    current.turns.length === 0 &&
      !current.failed &&
      el("p", { class: "muted" }, "No messages in this transcript yet."),
    current.turns.map((turn) =>
      renderTurnNode(
        session,
        scope,
        turn,
        turn === last && session.activity === "working",
        () => {
          const shown = chatBody(current);
          current.drawn = null;
          if (shown) drawPaneChat(shown, session, scope, false);
        },
      ),
    ),
    linkInfo?.queued?.length > 0 &&
      el(
        "div",
        { class: "turn user" },
        el("div", { class: "who" }, "Queued follow-up"),
        linkInfo.queued.map((q) => renderMarkdown(q)),
      ),
    current.failed &&
      el("p", { class: "muted" }, `Could not read conversation (${current.failed}).`),
    partialNode,
  );

  if (first || atEnd) body.scrollTop = body.scrollHeight;
  else if (grewAbove) body.scrollTop = body.scrollHeight - fromEnd;
}

function renderTurnNode(session, scope, turn, running, rerender) {
  const fullKey = `${scope}:${session.id}:${turn.id}`;
  const loadedFull = fullEntries.get(fullKey);
  const expandBtn = () =>
    el(
      "button",
      {
        type: "button",
        class: "btn",
        onclick: async () => {
          const resp = await fetch(
            `/api/sessions/${encodeURIComponent(session.id)}/entries/${encodeURIComponent(turn.id)}?scope=${scope}`,
          );
          if (resp.ok) {
            const entry = await resp.json();
            fullEntries.set(fullKey, entry.text);
            rerender();
          }
        },
      },
      "Load full entry",
    );

  if (turn.role === "user") {
    const text = loadedFull ?? turn.text;
    return el(
      "div",
      { class: "turn user" },
      el("div", { class: "who" }, "You", turn.at && ` · ${when(turn.at)}`),
      renderMarkdown(text),
      turn.truncated && !loadedFull && expandBtn(),
    );
  }

  return el(
    "div",
    { class: "turn assistant" },
    turn.earlierSteps > 0 &&
      el("p", { class: "muted" }, `${plural(turn.earlierSteps, "earlier step")} omitted.`),
    turn.steps.map((step, index) => {
      if (step.kind === "text") {
        const alone = turn.steps.length === 1 && turn.earlierSteps === 0;
        const full = alone ? loadedFull : undefined;
        return [
          renderMarkdown(full ?? step.text),
          step.truncated &&
            !full &&
            (alone
              ? expandBtn()
              : el("p", { class: "muted" }, "Cut short here. The session holds the rest.")),
        ];
      }
      const key = `${session.id}:${turn.id}:${turn.earlierSteps + index}`;
      const toolNode = el(
        "details",
        {
          class: `tool${step.isError ? " failed" : ""}`,
          open: unfoldedTools.has(key),
        },
        el(
          "summary",
          {},
          el("span", { class: "tool-name" }, step.name),
          step.argument && el("span", { class: "mono" }, step.argument),
          step.isError && el("span", { class: "badge bad" }, "error"),
        ),
        step.output
          ? el("pre", {}, ...linkifyText(step.output))
          : step.pending &&
              el("p", { class: "muted" }, running ? "Running…" : "No result recorded."),
      );
      toolNode.addEventListener("toggle", () => {
        if (toolNode.open) unfoldedTools.add(key);
        else unfoldedTools.delete(key);
      });
      return toolNode;
    }),
    turn.aborted && el("p", { class: "muted" }, "Stopped."),
    turn.error && el("p", { class: "muted" }, turn.error),
  );
}

function drawPanePartial(body, session) {
  const node = partialNode;
  const text = state.partials.get(session.id) ?? "";
  const linkWorking = state.links.get(session.id)?.working === true;
  const acpWorking = state.acp.sessions.some((s) => s.session === session.id && s.working);
  const activeTool = state.links.get(session.id)?.activeTool;
  const atEnd = body.scrollHeight - body.scrollTop - body.clientHeight < 48;

  node.hidden = !text && !linkWorking && !acpWorking;
  if (!node.hidden) {
    fill(
      node,
      activeTool && el("div", { class: "who" }, `Running ${activeTool}…`),
      text
        ? renderMarkdown(text)
        : el("p", { class: "muted" }, "Working…"),
    );
    if (atEnd) body.scrollTop = body.scrollHeight;
  }
}

// --- Modal Composer with Automatic ACP Connection ---

function buildComposerNode() {
  const textarea = el("textarea", {
    rows: "2",
    maxlength: "32000",
    placeholder: "Reply (Enter sends, Shift+Enter newline, Esc returns to NORMAL)…",
  });
  const modeSelect = el(
    "select",
    { class: "btn", title: "Delivery mode during active turns" },
    el("option", { value: "followUp" }, "Follow-up"),
    el("option", { value: "steer" }, "Steer now"),
  );
  const statusEl = el("span", { class: "composer-status", role: "status" });
  const stopBtn = el("button", { type: "button", class: "btn bad", hidden: true }, "Stop");
  const sendBtn = el("button", { type: "submit", class: "btn primary" }, "Send");

  textarea.addEventListener("focus", () => {
    setMode(modeSelect.value === "steer" ? "steer" : "insert");
    const sess = activeSession();
    if (sess && sess.controlMode === "resumableViaAcp") {
      statusEl.textContent = "Connecting ACP…";
      const warm = warmSessionAcp(sess);
      if (warm) {
        void warm.then((res) => {
          if (textarea.dataset.sessionId === sess.id) {
            statusEl.textContent = res.ok ? "ACP connected." : "";
          }
        });
      }
    }
  });
  textarea.addEventListener("blur", () => {
    const sid = textarea.dataset.sessionId;
    if (sid) drafts.set(sid, textarea.value);
    if (state.mode === "insert" || state.mode === "steer") setMode("normal");
  });
  textarea.addEventListener("input", () => {
    const sid = textarea.dataset.sessionId;
    if (sid) drafts.set(sid, textarea.value);
  });
  textarea.addEventListener("keydown", (e) => {
    if (e.key === "Enter" && !e.shiftKey && !e.isComposing) {
      e.preventDefault();
      form.requestSubmit();
    }
  });
  modeSelect.addEventListener("change", () => {
    const sid = textarea.dataset.sessionId;
    if (sid) deliveryModes.set(sid, modeSelect.value);
    if (document.activeElement === textarea) {
      setMode(modeSelect.value === "steer" ? "steer" : "insert");
    }
  });
  stopBtn.addEventListener("click", async () => {
    const sid = textarea.dataset.sessionId;
    if (!sid) return;
    await daemonAction({ type: "sessionAbort", session: sid });
  });

  const form = el(
    "form",
    {
      class: "composer",
      onsubmit: async (e) => {
        e.preventDefault();
        const sid = textarea.dataset.sessionId;
        const text = textarea.value;
        if (!sid || !text.trim() || sendBtn.disabled) return;
        sendBtn.disabled = true;
        statusEl.textContent = "Sending…";

        // Wait for any background ACP warm initiated on Insert focus first.
        const inflightWarm = warmingSessions.get(sid);
        if (inflightWarm) await inflightWarm;

        let att = attempts.get(sid);
        if (!att || att.text !== text) {
          att = { text, id: crypto.randomUUID() };
          attempts.set(sid, att);
        }
        const res = await daemonAction({
          type: "sessionPrompt",
          session: sid,
          text,
          id: att.id,
          deliverAs: modeSelect.value,
        });
        const shown = textarea.dataset.sessionId === sid;
        if (shown) sendBtn.disabled = false;
        if (res.ok) {
          attempts.delete(sid);
          drafts.delete(sid);
          if (shown) {
            textarea.value = "";
            statusEl.textContent = "";
          }
          // When an unbridged terminal TUI was automatically forked & superseded
          // over ACP, follow the newly hosted session immediately.
          if (res.data?.sessionId && res.data.sessionId !== sid) {
            openTarget({ type: "session", id: res.data.sessionId, scope: "live" });
          }
        } else if (shown) {
          statusEl.textContent = res.error ? `Not sent: ${res.error}` : "Send failed.";
        }
      },
    },
    textarea,
    el("div", { class: "composer-bar" }, modeSelect, statusEl, stopBtn, sendBtn),
  );
  return form;
}

function patchComposerNode(form, session, scope) {
  const show = state.slot.tab === "chat" && Boolean(session);
  form.hidden = !show;
  if (!show) return;

  const textarea = form.querySelector("textarea");
  const modeSelect = form.querySelector("select");
  const statusEl = form.querySelector(".composer-status");
  const stopBtn = form.querySelector(".btn.bad");
  const sendBtn = form.querySelector(".btn.primary");

  if (textarea.dataset.sessionId !== session.id) {
    if (textarea.dataset.sessionId) {
      drafts.set(textarea.dataset.sessionId, textarea.value);
    }
    textarea.dataset.sessionId = session.id;
    textarea.value = drafts.get(session.id) ?? "";
    statusEl.textContent = "";
  }
  const desiredMode = deliveryModes.get(session.id) ?? "followUp";
  modeSelect.value = desiredMode;

  const replyable = canDriveSession(session);
  textarea.disabled = !replyable;
  sendBtn.disabled = !replyable;
  sendBtn.textContent = desiredMode === "steer" ? "Steer" : "Send";

  const working =
    session.activity === "working" ||
    state.links.get(session.id)?.working === true ||
    state.acp.sessions.some((s) => s.session === session.id && s.working);
  stopBtn.hidden = !working || (session.controlMode !== "acpHosted" && session.controlMode !== "bridgeAttached");

  if (!replyable) {
    statusEl.textContent =
      scope === "history"
        ? "Read-only archive session."
        : "Read-only harness transcript.";
  } else if (session.controlMode === "externalLiveTui") {
    if (!statusEl.textContent || statusEl.textContent.startsWith("Read-only")) {
      statusEl.textContent = "Sending continues in Switchboard over ACP and supersedes the terminal copy.";
    }
  } else if (
    statusEl.textContent.startsWith("Read-only") ||
    statusEl.textContent.startsWith("Sending continues")
  ) {
    statusEl.textContent = "";
  }
}

// --- Review Tab (SPC r) ---
//
// web/review.js works out what to show; this draws it and sends verdicts.
// trueflow keeps the review: every verdict goes to the daemon, which records
// it there and sends a rejection or a comment on to the session.

let paneReview = null;

function reviewBody(review) {
  const body = $("slot-0")?.querySelector(":scope > .slot-body");
  return body?.dataset.mode === `review:${review.key}` ? body : null;
}

function showSlotTab(tab) {
  state.slot.tab = tab;
  state.view = "workspace";
  render();
}

function renderReviewTab(body, target, session) {
  const key = `${target.scope}:${session.id}`;
  if (paneReview?.key !== key) {
    paneReview = {
      key,
      session: session.id,
      seen: null,
      loading: false,
      review: null, // What the daemon last sent, with verdicts given since applied.
      failed: null, // Why the last request for it failed.
      cards: [],
      current: null, // Key of the card the review keys act on.
      note: null, // `{key, verdict}` of the card whose note is being written.
      drafts: new Map(), // key -> note text typed so far
      busy: new Set(), // keys with a verdict or a note on its way to the daemon
      errors: new Map(), // key -> why a verdict was not recorded
      outcomes: new Map(), // key -> what became of the note sent to the session
      version: 0,
      drawn: null,
    };
  }
  if (body.dataset.mode !== `review:${key}`) {
    body.dataset.mode = `review:${key}`;
    paneReview.drawn = null;
  }
  drawPaneReview(body, session, target.scope);
  void refreshPaneReview(target.scope, session, false);
}

/** Takes `review` as what the tab shows, keeping the reader's place while its card is still there. */
function adoptReview(current, review) {
  current.review = review;
  current.cards = review.state === "ready" ? reviewCards(review, current.session) : [];
  const listed = (key) => current.cards.some((card) => card.key === key);
  if (!listed(current.current)) current.current = reviewStart(current.cards);
  if (current.note && !listed(current.note.key)) current.note = null;
  current.version += 1;
}

async function refreshPaneReview(scope, session, force) {
  const current = paneReview;
  // A commit by the session moves the head, and with it what there is to review.
  const stamp = `${session.worktree?.headOid ?? ""} ${session.branch ?? ""}`;
  if (!current || current.loading || (!force && current.seen === stamp)) return;
  current.loading = true;
  let review = null;
  let failed = null;
  try {
    const response = await fetch(
      `/api/sessions/${encodeURIComponent(session.id)}/review?scope=${scope}`,
    );
    if (response.ok) review = await response.json();
    else failed = `Could not read the review (${response.status}).`;
  } catch {
    failed = "Switchboard daemon did not answer.";
  }
  current.loading = false;
  current.seen = stamp;
  current.failed = failed;
  if (review) adoptReview(current, review);
  else current.version += 1;
  if (paneReview === current) renderWorkspace();
}

function drawPaneReview(body, session, scope) {
  const current = paneReview;
  const drawn = JSON.stringify([
    current.version,
    session.controlMode,
    session.supersededBy,
    session.worktree?.dirtyCount,
    session.branch,
  ]);
  if (current.drawn === drawn) return;
  current.drawn = drawn;
  const typing =
    body.contains(document.activeElement) &&
    document.activeElement.classList.contains("review-note-text");
  const top = body.scrollTop;
  fill(body, reviewNodes(current, session, scope));
  body.scrollTop = top;
  markReviewCurrent(body, current, false);
  if (typing) body.querySelector(".review-note-text")?.focus();
}

function reviewNodes(current, session, scope) {
  const review = current.review;
  if (!review) {
    return el("p", { class: "muted" }, current.failed ?? "Asking trueflow what needs review…");
  }
  const refresh = el(
    "button",
    {
      type: "button",
      class: "btn",
      title: "Ask trueflow again",
      onclick: () => void refreshPaneReview(scope, session, true),
    },
    "Refresh",
  );
  const stale = current.failed && el("p", { class: "review-outcome is-bad" }, current.failed);
  if (review.state === "unavailable") {
    return el(
      "div",
      { class: "review-head" },
      el("div", { class: "review-scope" }, el("strong", {}, "No review to show"), refresh),
      el("p", { class: "muted m0" }, reviewUnavailableText(review)),
      stale,
    );
  }

  const covered = review.scope;
  const dirty = session.worktree?.dirtyCount ?? 0;
  const notes = [
    dirty > 0 &&
      covered.basis !== "newRepository" &&
      `${plural(dirty, "uncommitted file")} ${dirty === 1 ? "is" : "are"} not in this review, which covers commits only.`,
    scope === "history" &&
      session.branch &&
      covered.branch &&
      session.branch !== covered.branch &&
      `The folder is on ${covered.branch} now; this session last worked on ${session.branch}.`,
  ];
  const head = (summary) =>
    el(
      "div",
      { class: "review-head" },
      el(
        "div",
        { class: "review-scope" },
        el("strong", {}, reviewScopeText(covered)),
        covered.base &&
          el("span", { class: "mono muted" }, `${covered.base.slice(0, 7)}..${covered.head.slice(0, 7)}`),
        refresh,
      ),
      el("p", { class: "muted m0" }, summary),
      notes.map((note) => note && el("p", { class: "muted m0" }, note)),
      stale,
    );
  if (review.state === "noChanges") return head("This session has made no commit since it started.");
  if (current.cards.length === 0) return head("Every block in these commits is approved.");

  const { open, answered } = reviewCounts(current.cards);
  const summary = [
    `${open} to review`,
    answered > 0 && `${answered} waiting on a change`,
    review.omitted > 0 && `${review.omitted} more after these`,
  ]
    .filter(Boolean)
    .join(" · ");
  const keys = REVIEW_KEYS.flatMap(([command, label]) => {
    const key = Object.keys(state.keymap.normal).find((k) => state.keymap.normal[k] === command);
    return key ? [el("span", {}, el("kbd", {}, formatKeyCap(key)), ` ${label}`)] : [];
  });

  const root = covered.worktree.replace(/\/$/, "");
  // Told apart wherever the commits may hold another session's work, even
  // when a cut queue shows only this session's files.
  const shared = covered.basis === "sessionStart";
  const cards = [];
  let own = null;
  let path = null;
  for (const card of current.cards) {
    if (shared && card.own !== own) {
      own = card.own;
      path = null;
      cards.push(
        el("h3", { class: "review-group" }, own ? "Files this session edited" : "Also changed since it started"),
      );
    }
    const file = `${root}/${card.path}`;
    if (card.path !== path) {
      path = card.path;
      const link = editorLink(file, null, path);
      link.classList.add("mono");
      cards.push(
        el(
          "div",
          { class: "review-file" },
          link,
          el("span", { class: "badge" }, card.language),
          reviewOwnerNode(card.owner, session.id),
        ),
      );
    }
    cards.push(reviewCardNode(current, session, card, file));
  }
  return [head(summary), keys.length > 0 && el("div", { class: "review-keys" }, keys), cards];
}

/** The session `id` wherever it is listed: among the open ones, else in the history. */
function listedSession(id) {
  for (const scope of ["live", "history"]) {
    const session = scopeData(scope)?.sessions.find((s) => s.id === id);
    if (session) return { session, scope };
  }
  return null;
}

/** A session's title in quotes, or the start of its id when it is not listed. */
function reviewSessionName(id) {
  const title = listedSession(id)?.session.title;
  if (!title) return id.slice(0, 12);
  return `“${title.length > 48 ? `${title.slice(0, 47)}…` : title}”`;
}

/** Who wrote a file of the review of `sessionId`, when that is not just that session. */
function reviewOwnerNode(owner, sessionId) {
  const link = (id) => {
    const found = listedSession(id);
    const name = id === sessionId ? "this session" : reviewSessionName(id);
    if (!found || id === sessionId) return name;
    return el(
      "button",
      {
        type: "button",
        class: "inline-link",
        title: "Open this session",
        onclick: (e) => {
          e.stopPropagation();
          openTarget({ type: "session", id, scope: found.scope });
        },
      },
      name,
    );
  };
  switch (owner.kind) {
    case "session":
      return owner.session !== sessionId && el("span", { class: "review-owner" }, "edited by ", link(owner.session));
    case "shared":
      return el(
        "span",
        { class: "review-owner" },
        "edited by ",
        owner.sessions.map((id, at) => [at > 0 && " and ", link(id)]),
      );
    case "unknown":
      return el("span", { class: "review-owner" }, "no session's edit tools wrote this");
    default:
      throw new Error(`unknown review owner ${owner.kind}`);
  }
}

/** What the note form says of where a note on a file of `owner` goes. */
function reviewNoteHint(owner, session) {
  switch (owner.kind) {
    case "shared":
      return "The note is recorded. Several sessions edited this file, so you then pick who gets it.";
    case "unknown":
      return "The note is recorded. No session's edit tools wrote this file, so you then pick who gets it.";
    case "session": {
      const own = owner.session === session.id;
      const to = own ? session : listedSession(owner.session)?.session;
      const name = own ? "this session" : reviewSessionName(owner.session);
      if (!to) return `The note is recorded and sent to ${name}, which wrote this file.`;
      if (to.supersededBy) return `The note is recorded and sent to the session that continues ${name}.`;
      if (!canDriveSession(to)) {
        return `The note is only recorded: ${name} cannot be sent messages.`;
      }
      if (to.controlMode === "externalLiveTui") {
        return `Sending continues ${name} in Switchboard over ACP and supersedes its terminal copy.`;
      }
      return own
        ? "The note is recorded and sent to the session."
        : `The note is recorded and sent to ${name}, which wrote this file.`;
    }
    default:
      throw new Error(`unknown review owner ${owner.kind}`);
  }
}

/**
 * The sessions a note that went to no one can be sent to, and the button
 * that sends it. `among` holds the sessions whose edit tools wrote the
 * file; when there are none, any session that runs in the working tree can
 * be picked, the one under review first.
 */
function reviewRecipientPicker(current, session, key, among) {
  const root = current.review.scope.worktree;
  const here = (state.graph?.sessions ?? [])
    .filter((s) => s.id !== session.id && s.worktree?.path === root)
    .map((s) => s.id);
  const ids = among.length > 0 ? among : [session.id, ...here];
  const select = el(
    "select",
    { class: "btn", "aria-label": "Session to send the note to" },
    ids.map((id) => el("option", { value: id }, id === session.id ? "this session" : reviewSessionName(id))),
  );
  select.value = ids.includes(session.id) ? session.id : ids[0];
  select.addEventListener("click", (e) => e.stopPropagation());
  return [
    select,
    el(
      "button",
      {
        type: "button",
        class: "btn",
        disabled: current.busy.has(key),
        onclick: (e) => {
          e.stopPropagation();
          void sendReviewNote(current, key, select.value);
        },
      },
      "Send",
    ),
  ];
}

function reviewCardNode(current, session, card, file) {
  const { key, block } = card;
  const busy = current.busy.has(key);
  const error = current.errors.get(key);
  const said = block.said;
  const outcome = current.outcomes.get(key);
  const sent = outcome ? reviewOutcome(outcome, session.id, reviewSessionName) : null;
  const verdictButton = (verdict, label, tone) =>
    el(
      "button",
      {
        type: "button",
        class: `btn ${tone}`,
        disabled: busy,
        onclick: (e) => {
          e.stopPropagation();
          setReviewCurrent(current, key, false);
          giveReviewVerdict(verdict);
        },
      },
      label,
    );
  // A removed block's lines are those of the file before the change: the
  // file as it is now has something else there, or nothing.
  const removed = block.change === "deleted";
  const place = removed
    ? el("span", { class: "muted" }, `${reviewLines(block)} before the change`)
    : editorLink(file, block.startLine + 1, reviewLines(block));
  return el(
    "section",
    {
      class: `review-card${removed ? " is-deleted" : ""}`,
      "data-review-key": key,
      onclick: () => setReviewCurrent(current, key, false),
    },
    el(
      "div",
      { class: "review-card-head" },
      el("span", { class: "badge" }, block.kind),
      place,
      removed && el("span", { class: "badge bad" }, "removed by these commits"),
      said &&
        el(
          "span",
          { class: `badge ${said.verdict === "rejected" ? "bad" : "warn"}` },
          said.verdict === "rejected" ? "rejected" : "commented",
        ),
    ),
    el("pre", { class: "review-code" }, el("code", {}, block.text)),
    block.cut && el("p", { class: "muted m0" }, "Cut short here. Open the file to read the rest of the block."),
    said &&
      el(
        "div",
        { class: `review-said${said.verdict === "rejected" ? " is-rejected" : ""}` },
        el(
          "div",
          { class: "who" },
          `${said.verdict === "rejected" ? "Rejected" : "Comment"} · ${ago(said.at * 1000)}`,
        ),
        said.note && renderMarkdown(said.note),
      ),
    sent &&
      el(
        "p",
        { class: `review-outcome${sent.again ? " is-bad" : ""}` },
        sent.text,
        sent.again &&
          el(
            "button",
            {
              type: "button",
              class: "btn",
              disabled: busy,
              onclick: (e) => {
                e.stopPropagation();
                void sendReviewNote(current, key, outcome.sessionId);
              },
            },
            "Send again",
          ),
        sent.among && reviewRecipientPicker(current, session, key, sent.among),
      ),
    error && el("p", { class: "review-outcome is-bad" }, error),
    current.note?.key === key
      ? reviewNoteForm(current, session, card)
      : el(
          "div",
          { class: "review-actions" },
          verdictButton("approved", "Approve", "ok"),
          verdictButton("rejected", "Reject…", "bad"),
          verdictButton("comment", "Comment…", ""),
          busy && el("span", { class: "muted" }, "Recording…"),
        ),
  );
}

function reviewNoteForm(current, session, card) {
  const { verdict } = current.note;
  const rejecting = verdict === "rejected";
  const text = el("textarea", {
    class: "review-note-text",
    rows: "3",
    maxlength: "8000",
    placeholder: `${rejecting ? "What must change?" : "Comment for the session"} (Enter sends, Shift+Enter newline, Esc cancels)`,
  });
  text.value = current.drafts.get(card.key) ?? "";
  const send = () => {
    const note = text.value.trim();
    if (note) void sendReviewVerdict(current, session, card, verdict, note);
  };
  const close = () => {
    current.note = null;
    current.version += 1;
    renderWorkspace();
  };
  text.addEventListener("input", () => current.drafts.set(card.key, text.value));
  text.addEventListener("focus", () => setMode("insert"));
  text.addEventListener("blur", () => {
    if (state.mode === "insert") setMode("normal");
  });
  text.addEventListener("keydown", (e) => {
    if (e.key === "Enter" && !e.shiftKey && !e.isComposing) {
      e.preventDefault();
      send();
    } else if (e.key === "Escape") {
      close();
    }
  });
  const told = reviewNoteHint(card.owner, session);
  return el(
    "div",
    { class: "review-note", onclick: (e) => e.stopPropagation() },
    text,
    el(
      "div",
      { class: "composer-bar" },
      el("span", { class: "composer-status" }, told),
      el("button", { type: "button", class: "btn", onclick: close }, "Cancel"),
      el(
        "button",
        {
          type: "button",
          class: `btn ${rejecting ? "bad" : "primary"}`,
          disabled: current.busy.has(card.key),
          onclick: send,
        },
        rejecting ? "Reject" : "Comment",
      ),
    ),
  );
}

/** Shows which card the review keys act on, scrolling to it when `reveal` is set and it is not all in view. */
function markReviewCurrent(body, current, reveal) {
  for (const node of body.querySelectorAll(".review-card.is-current")) {
    node.classList.remove("is-current");
  }
  if (!current.current) return;
  const node = body.querySelector(`[data-review-key="${CSS.escape(current.current)}"]`);
  if (!node) return;
  node.classList.add("is-current");
  if (!reveal) return;
  const box = node.getBoundingClientRect();
  const view = body.getBoundingClientRect();
  if (box.top < view.top || box.bottom > view.bottom) node.scrollIntoView({ block: "start" });
}

function setReviewCurrent(current, key, reveal) {
  current.current = key;
  const body = reviewBody(current);
  if (body) markReviewCurrent(body, current, reveal);
}

/** The review on show and the card its keys act on, when there is one. */
function shownReview() {
  const current = paneReview;
  const session = activeSession();
  if (state.view !== "workspace" || state.slot.tab !== "review" || !current || !session) return null;
  const body = reviewBody(current);
  const card = current.cards.find((c) => c.key === current.current);
  return body && card ? { current, body, card, session } : null;
}

function stepReview(step) {
  const shown = shownReview();
  if (!shown) return;
  const { current } = shown;
  setReviewCurrent(current, reviewStep(current.cards, current.current, step), true);
}

/** Gives `verdict` on the current card: an approval at once, a rejection or a comment once its note is written. */
function giveReviewVerdict(verdict) {
  const shown = shownReview();
  if (!shown) return;
  const { current, body, card, session } = shown;
  if (verdict === "approved") {
    void sendReviewVerdict(current, session, card, verdict, null);
    return;
  }
  current.note = { key: card.key, verdict };
  current.version += 1;
  renderWorkspace();
  body.querySelector(".review-note-text")?.focus();
}

async function sendReviewVerdict(current, session, card, verdict, note) {
  const { key, block } = card;
  if (current.busy.has(key) || current.review?.state !== "ready") return;
  current.busy.add(key);
  current.errors.delete(key);
  current.version += 1;
  renderWorkspace();
  const res = await daemonAction(
    {
      type: "reviewMark",
      session: session.id,
      fingerprint: block.hash,
      path: card.path,
      startLine: block.startLine,
      endLine: block.endLine,
      kind: block.kind,
      change: block.change,
      head: current.review.scope.head,
      verdict,
      note,
      // Names the message the note becomes, so sending it again cannot say it twice.
      id: note === null ? null : crypto.randomUUID(),
    },
    { quiet: true },
  );
  current.busy.delete(key);
  current.version += 1;
  if (res.ok) {
    const next = reviewAfter(current.cards, key);
    current.outcomes.delete(key);
    if (res.data.feedback.state !== "none") current.outcomes.set(key, res.data.feedback);
    current.drafts.delete(key);
    if (current.note?.key === key) current.note = null;
    // trueflow may have been asked again meanwhile: the verdict is applied to what is shown now.
    if (current.review.state === "ready") {
      adoptReview(current, reviewApplied(current.review, key, verdict, note, Math.floor(Date.now() / 1000)));
    }
    if (current.cards.some((c) => c.key === next)) current.current = next;
  } else {
    // The daemon refusing says the verdict is not recorded. Its silence does not.
    current.errors.set(
      key,
      res.error === "unreachable"
        ? "The daemon did not answer, so the verdict may not be recorded."
        : `Not recorded: ${res.error ?? "the daemon gave no reason"}`,
    );
  }
  if (paneReview !== current) return;
  renderWorkspace();
  const body = reviewBody(current);
  if (body && res.ok) markReviewCurrent(body, current, true);
}

/**
 * Sends the note of the verdict on `key` to the session `to`: once more
 * when it did not surely arrive, or for the first time when it went to no
 * one and the reviewer has picked who gets it.
 */
async function sendReviewNote(current, key, to) {
  const outcome = current.outcomes.get(key);
  if (!outcome?.text || current.busy.has(key)) return;
  current.busy.add(key);
  current.version += 1;
  renderWorkspace();
  // A session that was superseded is continued by another, which is the one to tell.
  const recipient = listedSession(to)?.session.supersededBy ?? to;
  const res = await daemonAction(
    { type: "sessionPrompt", session: recipient, text: outcome.text, id: outcome.id },
    { quiet: true },
  );
  current.busy.delete(key);
  current.outcomes.set(
    key,
    res.ok
      ? { state: "delivered", sessionId: res.data.sessionId ?? recipient }
      : {
          state: "undelivered",
          sessionId: recipient,
          reason: res.error ?? "the daemon did not answer",
          text: outcome.text,
          id: outcome.id,
        },
  );
  current.version += 1;
  if (paneReview === current) renderWorkspace();
}

// --- Session Details, Workstream Detail, Overlap Detail & Full Object Backtrace ---

function renderSessionDetailsTab(session, scope, data) {
  const objectsById = new Map(data.objects.map((o) => [o.id, o]));
  const wt = session.worktree;
  return [
    el(
      "div",
      { class: "detail-section meta-card" },
      el(
        "dl",
        { class: "kv m0" },
        el("dt", {}, "Session ID"),
        el("dd", { class: "mono" }, session.id),
        el("dt", {}, "Harness"),
        el("dd", {}, `${session.harness} (${CONTROL_LABELS[session.controlMode] ?? session.controlMode})`),
        session.topic && [el("dt", {}, "Topic tag"), el("dd", {}, session.topic)],
        el("dt", {}, "Folder"),
        el(
          "dd",
          {},
          el(
            "button",
            { type: "button", class: "inline-link mono", onclick: () => openEditorPath(session.cwd, null) },
            session.folder,
          ),
        ),
        session.branch && [el("dt", {}, "Branch"), el("dd", { class: "mono" }, session.branch)],
        session.tty && [el("dt", {}, "Terminal"), el("dd", { class: "mono" }, session.tty)],
        session.resumeCommand && [
          el("dt", {}, "CLI Resume"),
          el("dd", { class: "mono" }, session.resumeCommand),
        ],
      ),
    ),
    wt?.modifiedFiles?.length > 0 &&
      el(
        "div",
        { class: "detail-section" },
        el("h3", {}, `Uncommitted Worktree Paths (${wt.dirtyCount})`),
        el(
          "ul",
          { class: "plain" },
          wt.modifiedFiles.map((rel) => {
            // Named from the worktree's root, which a session started in a
            // subdirectory is not in.
            const abs = rel.startsWith("/") ? rel : `${wt.path.replace(/\/$/, "")}/${rel}`;
            return el(
              "li",
              {},
              el(
                "button",
                { type: "button", class: "inline-link mono", onclick: () => openEditorPath(abs, null) },
                rel,
              ),
            );
          }),
        ),
      ),
    el(
      "div",
      { class: "detail-section" },
      el("h3", {}, "Linked Objects"),
      session.objects.length === 0
        ? el("p", { class: "muted" }, "None.")
        : el(
            "div",
            { class: "chips" },
            session.objects.map((e) => objectChip(objectsById.get(e.object), e, scope)),
          ),
    ),
    el(
      "div",
      { class: "detail-section" },
      el("h3", {}, "Related Sessions"),
      session.related.length === 0
        ? el("p", { class: "muted" }, "None.")
        : el(
            "ul",
            { class: "plain" },
            session.related.map((r) =>
              el(
                "li",
                {},
                el(
                  "button",
                  {
                    type: "button",
                    class: "inline-link",
                    onclick: () =>
                      openTarget({
                        type: "session",
                        id: r.session,
                        scope: r.live ? "live" : "history",
                      }),
                  },
                  r.title,
                ),
                !r.live && el("span", { class: "muted" }, " (closed)"),
              ),
            ),
          ),
    ),
  ];
}

function renderWorkstreamInPane(container, target) {
  const graph = state.graph;
  const ws = (graph?.workstreams ?? []).find((w) => w.id === target.id);
  container.dataset.kind = `workstream:${target.id}`;
  if (!ws) {
    fill(container, el("div", { class: "slot-body" }, el("p", { class: "muted" }, "Workstream is no longer active.")));
    return;
  }
  const sessionsById = new Map(graph.sessions.map((s) => [s.id, s]));
  const objectsById = new Map(graph.objects.map((o) => [o.id, o]));
  const members = ws.sessions.map((id) => sessionsById.get(id)).filter(Boolean);
  const wsOverlaps = (graph.overlaps ?? []).filter(
    (ov) => ws.sessions.includes(ov.sessions[0]) && ws.sessions.includes(ov.sessions[1]),
  );

  fill(
    container,
    el(
      "div",
      { class: "slot-head" },
      el(
        "div",
        { class: "slot-head-top" },
        state.lastTarget &&
          el("button", { type: "button", class: "btn", onclick: () => openTarget(state.lastTarget) }, "← Back"),
        el("h2", {}, ws.name),
        el("span", { class: "grey-pill" }, plural(members.length, "session")),
        ws.inferred && el("span", { class: "grey-pill" }, "model grouped"),
        wsOverlaps.length > 0 &&
          el(
            "button",
            {
              type: "button",
              class: "btn warn",
              onclick: () => openConsolidateSheet(wsOverlaps[0].sessions),
            },
            `${plural(wsOverlaps.length, "overlap")} · Consolidate`,
          ),
      ),
      ws.summary &&
        el(
          "div",
          { class: "session-summary-card" },
          el("p", { class: "session-short-summary" }, ws.summary),
        ),
    ),
    el(
      "div",
      { class: "slot-body" },
      ws.objects.length > 0 &&
        el(
          "div",
          { class: "detail-section" },
          el("h3", {}, `Connected Objects (${ws.objects.length})`),
          el(
            "div",
            { class: "chips" },
            ws.objects.map((oid) => objectChip(objectsById.get(oid), null, "live")),
          ),
        ),
      wsOverlaps.length > 0 &&
        el(
          "div",
          { class: "detail-section" },
          el("h3", {}, "Overlaps Inside This Workstream"),
          el(
            "div",
            { class: "entity-grid" },
            wsOverlaps.map((ov) =>
              el(
                "div",
                {
                  class: "entity-card is-clickable",
                  onclick: () => openTarget({ type: "overlap", id: overlapId(ov), scope: "live" }),
                },
                el(
                  "div",
                  { class: "rail-row" },
                  el("span", { class: `badge ${ov.severity === "high" ? "bad" : "warn"}` }, ov.severity),
                  el(
                    "strong",
                    {},
                    `${sessionsById.get(ov.sessions[0])?.title ?? ov.sessions[0]} ↔ ${sessionsById.get(ov.sessions[1])?.title ?? ov.sessions[1]}`,
                  ),
                ),
                el("div", { class: "muted" }, ov.details.map(overlapLabel).join(" · ")),
              ),
            ),
          ),
        ),
      el(
        "div",
        { class: "detail-section" },
        el("h3", {}, "Sessions in Workstream"),
        el(
          "div",
          { class: "entity-grid" },
          members.map((s) => renderSessionSummaryCard(s, objectsById, "live")),
        ),
      ),
    ),
  );
}

function renderOverlapInPane(container, target) {
  const graph = state.graph;
  const ov = (graph?.overlaps ?? []).find((o) => overlapId(o) === target.id);
  container.dataset.kind = `overlap:${target.id}`;
  if (!ov) {
    fill(container, el("div", { class: "slot-body" }, el("p", { class: "muted" }, "This overlap has been resolved or muted.")));
    return;
  }
  const sessionsById = new Map(graph.sessions.map((s) => [s.id, s]));
  const objectsById = new Map(graph.objects.map((o) => [o.id, o]));
  const members = ov.sessions.map((id) => sessionsById.get(id)).filter(Boolean);
  const why = ov.details.map(overlapLabel).join(" · ");

  fill(
    container,
    el(
      "div",
      { class: "slot-head" },
      el(
        "div",
        { class: "slot-head-top" },
        state.lastTarget &&
          el("button", { type: "button", class: "btn", onclick: () => openTarget(state.lastTarget) }, "← Back"),
        el("span", { class: `badge ${ov.severity === "high" ? "bad" : "warn"}` }, ov.severity),
        el("h2", {}, members.map((m) => m.title).join(" ↔ ")),
        el(
          "button",
          { type: "button", class: "btn primary", onclick: () => openConsolidateSheet(ov.sessions) },
          "Consolidate…",
        ),
        el(
          "button",
          {
            type: "button",
            class: "btn",
            onclick: () => void daemonAction({ type: "muteOverlap", sessions: ov.sessions }),
          },
          "Mute Overlap",
        ),
      ),
      el(
        "div",
        { class: "session-summary-card" },
        el("p", { class: "session-short-summary" }, `Collision reason: ${why}`),
      ),
    ),
    el(
      "div",
      { class: "slot-body" },
      el(
        "div",
        { class: "detail-section" },
        el("h3", {}, "Overlapping Sessions"),
        el(
          "div",
          { class: "entity-grid" },
          members.map((s) => renderSessionSummaryCard(s, objectsById, "live")),
        ),
      ),
    ),
  );
}

function renderSessionSummaryCard(s, objectsById, scope, extraTag = null) {
  const headline = sessionHeadline(s);
  const dirty = s.worktree?.dirtyCount ?? 0;
  return el(
    "div",
    {
      class: "entity-card is-clickable",
      "data-entity": `${scope === "history" ? "history" : "session"}:${s.id}`,
      onclick: () => openTarget({ type: "session", id: s.id, scope }),
    },
    el(
      "div",
      { class: "rail-row" },
      el("span", { class: `dot is-${s.activity}` }),
      el("strong", { class: "rail-title" }, s.title),
      extraTag,
      ...sessionGreyPills(s, objectsById, true),
    ),
    headline && el("p", { class: "m0" }, headline),
    el(
      "div",
      { class: "slot-meta" },
      [
        s.branch ?? s.folder,
        dirty > 0 && `${dirty} uncommitted`,
        ago(s.modified),
      ]
        .filter(Boolean)
        .join(" · "),
    ),
  );
}

/** Backtraces an Object (`SPC p` -> Enter) to its self metadata, external link,
 * status/checks/threads, every connected session, and all co-referenced or
 * stacked sibling objects. */
async function renderObjectInPane(container, target) {
  const graphVer = scopeData(target.scope)?.version ?? 0;
  const key = `object:${target.scope}:${target.id}:${graphVer}`;
  if (container.dataset.kind === key) return;
  container.dataset.kind = key;
  fill(
    container,
    el("div", { class: "slot-body" }, el("p", { class: "muted" }, "Loading object backtrace…")),
  );
  const resp = await fetch(`/api/objects/${encodeURIComponent(target.id)}?scope=${target.scope}`);
  if (container.dataset.kind !== key) return;
  if (!resp.ok) {
    fill(
      container,
      el("div", { class: "slot-body" }, el("p", { class: "muted" }, "Object no longer linked.")),
    );
    return;
  }
  const detail = await resp.json();
  if (container.dataset.kind !== key) return;

  const data = scopeData(target.scope) ?? state.graph;
  const sessionsById = new Map((data?.sessions ?? []).map((s) => [s.id, s]));
  const objectsById = new Map((data?.objects ?? []).map((o) => [o.id, o]));
  const source = detail.resolution?.resolved;
  const inference = detail.inference;

  // Backtrace 1-hop connected objects:
  // 1) Stacked / parent PRs sharing branch lineage (`baseBranch` <-> `headBranch`)
  // 2) Co-referenced PRs, issues, Slack threads, and commits touched by the same sessions
  const connectedMap = new Map(); // objectId -> { obj, reasons: Set<string> }
  const noteConnected = (otherObj, why) => {
    if (!otherObj || otherObj.id === detail.id) return;
    let entry = connectedMap.get(otherObj.id);
    if (!entry) {
      entry = { obj: otherObj, reasons: new Set() };
      connectedMap.set(otherObj.id, entry);
    }
    entry.reasons.add(why);
  };

  if (detail.headBranch || detail.baseBranch) {
    for (const o of data?.objects ?? []) {
      if (o.id === detail.id) continue;
      if (detail.headBranch && o.baseBranch === detail.headBranch) {
        noteConnected(o, `stacked on ${detail.headBranch}`);
      } else if (detail.baseBranch && o.headBranch === detail.baseBranch) {
        noteConnected(o, `base PR (${detail.baseBranch})`);
      }
    }
  }

  for (const os of detail.sessions) {
    if (ORDER.indexOf(os.kind) < ORDER.indexOf("viewed")) continue;
    const sess = sessionsById.get(os.session);
    if (!sess) continue;
    for (const edge of sess.objects) {
      if (edge.object === detail.id) continue;
      if (ORDER.indexOf(edge.kind) < ORDER.indexOf("viewed")) continue;
      const other = objectsById.get(edge.object);
      if (other) noteConnected(other, `via ${sess.title}`);
    }
  }
  const connectedObjects = [...connectedMap.values()];

  // Collect any local worktree cwd among touching sessions so file:line review
  // thread anchors can also open directly in emacsclient!
  const firstSessionCwd = detail.sessions
    .map((os) => sessionsById.get(os.session)?.cwd)
    .find((cwd) => cwd?.startsWith("/"));

  let eager = 3;
  fill(
    container,
    el(
      "div",
      { class: "slot-head" },
      el(
        "div",
        { class: "slot-head-top" },
        state.lastTarget &&
          el("button", { type: "button", class: "btn", onclick: () => openTarget(state.lastTarget) }, "← Back"),
        el("span", { class: `dot ${detail.state}` }),
        el("h2", {}, detail.title),
        el("span", { class: "grey-pill" }, KIND[detail.kind] ?? detail.kind),
        el("span", { class: "grey-pill" }, detail.state),
        detail.inferred && el("span", { class: "badge warn" }, "inferred"),
        detail.ciState &&
          el(
            "span",
            { class: `badge ${detail.ciState === "failure" ? "bad" : detail.ciState === "success" ? "ok" : "warn"}` },
            `CI: ${detail.ciState}`,
          ),
        detail.reviewDecision && el("span", { class: "badge" }, detail.reviewDecision),
        detail.url &&
          el(
            "button",
            { type: "button", class: "btn primary", onclick: () => openExternalUrl(detail.url) },
            "Open in Browser (o)",
          ),
      ),
      detail.url && el("div", { class: "slot-meta" }, externalLink(detail.url, detail.url)),
      detail.anchors?.length > 0 &&
        el(
          "div",
          { class: "chips" },
          detail.anchors.map((a) => [
            el(
              "button",
              {
                type: "button",
                class: `chip ${a.kind === "checkRun" ? "bad" : ""}`,
                title: a.snippet ?? a.url,
                onclick: () => openExternalUrl(a.url),
              },
              el("span", { class: `dot sm ${a.kind === "checkRun" ? "ci-failure" : "open"}` }),
              el("span", { class: "label" }, a.label ?? a.kind),
            ),
            a.path &&
              firstSessionCwd &&
              el(
                "button",
                {
                  type: "button",
                  class: "grey-pill",
                  title: "Open file in editor via daemon",
                  onclick: () =>
                    openEditorPath(`${firstSessionCwd.replace(/\/$/, "")}/${a.path}`, a.line ?? null),
                },
                `${a.path}${a.line ? `:${a.line}` : ""}`,
              ),
          ]),
        ),
    ),
    el(
      "div",
      { class: "slot-body" },
      // 1. Self Metadata Card
      el(
        "div",
        { class: "detail-section meta-card" },
        el("h3", {}, "Object Metadata"),
        el(
          "dl",
          { class: "kv m0" },
          el("dt", {}, "Key"),
          el("dd", { class: "mono" }, detail.key),
          el("dt", {}, "Status"),
          el(
            "dd",
            {},
            [
              detail.state,
              detail.ciState && `CI ${detail.ciState}`,
              detail.reviewDecision,
              detail.mergeState && `merge: ${detail.mergeState}`,
            ]
              .filter(Boolean)
              .join(" · "),
          ),
          detail.headBranch && [
            el("dt", {}, "Branches"),
            el("dd", { class: "mono" }, `${detail.headBranch} → ${detail.baseBranch ?? "main"}`),
          ],
          detail.unresolvedThreads > 0 && [
            el("dt", {}, "Review threads"),
            el("dd", {}, `${detail.unresolvedThreads} unresolved`),
          ],
          source?.author && [el("dt", {}, "Author"), el("dd", {}, source.author)],
          source?.updatedAt && [el("dt", {}, "Updated"), el("dd", {}, when(source.updatedAt))],
          inference?.channel && [el("dt", {}, "Slack channel"), el("dd", {}, inference.channel)],
          inference?.participants?.length > 0 && [
            el("dt", {}, "Participants"),
            el("dd", {}, inference.participants.join(", ")),
          ],
          inference?.basis && [el("dt", {}, "Inferred from"), el("dd", {}, inference.basis)],
          detail.url && [el("dt", {}, "Link"), el("dd", {}, externalLink(detail.url, detail.url))],
        ),
      ),

      // 2. Backtraced Sessions Touching This Object
      el(
        "div",
        { class: "detail-section" },
        el("h3", {}, `Backtraced Sessions (${detail.sessions.length})`),
        detail.sessions.length === 0
          ? el("p", { class: "muted" }, "No sessions currently reference this object.")
          : el(
              "div",
              { class: "entity-grid" },
              detail.sessions.map((entry) => {
                const fullSess = sessionsById.get(entry.session);
                const relTag = el(
                  "span",
                  { class: `tag ${entry.kind}` },
                  LINKS[entry.kind]?.tag ?? entry.kind,
                );
                if (fullSess) {
                  return renderSessionSummaryCard(fullSess, objectsById, target.scope, relTag);
                }
                return el(
                  "div",
                  {
                    class: "entity-card is-clickable",
                    onclick: () =>
                      openTarget({ type: "session", id: entry.session, scope: target.scope }),
                  },
                  el("div", { class: "rail-row" }, el("strong", { class: "rail-title" }, entry.title), relTag),
                );
              }),
            ),
      ),

      // 3. Backtraced Connected Objects (Stack & Co-referenced Neighborhood)
      el(
        "div",
        { class: "detail-section" },
        el("h3", {}, `Connected Objects (${connectedObjects.length})`),
        connectedObjects.length === 0
          ? el("p", { class: "muted" }, "No sibling PRs, issues, or threads connected through these sessions.")
          : el(
              "div",
              { class: "entity-grid" },
              connectedObjects.map(({ obj, reasons }) =>
                el(
                  "div",
                  {
                    class: "entity-card is-clickable",
                    "data-entity": `object:${obj.id}`,
                    onclick: () => openTarget({ type: "object", id: obj.id, scope: target.scope }),
                  },
                  el(
                    "div",
                    { class: "rail-row" },
                    el("span", { class: `dot ${obj.state}` }),
                    el("strong", { class: "rail-title" }, obj.label),
                    el("span", { class: "grey-pill" }, KIND[obj.kind] ?? obj.kind),
                    obj.url &&
                      el(
                        "button",
                        {
                          type: "button",
                          class: "grey-pill",
                          title: "Open externally",
                          onclick: (e) => {
                            e.stopPropagation();
                            openExternalUrl(obj.url);
                          },
                        },
                        "↗",
                      ),
                  ),
                  el("div", { class: "slot-meta" }, [...reasons].slice(0, 2).join(" · ")),
                ),
              ),
            ),
      ),

      // 4. Transcript Evidence & Unpin Controls
      el(
        "div",
        { class: "detail-section" },
        el("h3", {}, "Transcript Evidence"),
        detail.sessions.map((entry) => [
          el(
            "div",
            { class: "rail-row mt6" },
            el(
              "button",
              {
                type: "button",
                class: "inline-link",
                onclick: () => openTarget({ type: "session", id: entry.session, scope: target.scope }),
              },
              entry.title,
            ),
            el("span", { class: `tag ${entry.kind}` }, LINKS[entry.kind]?.tag ?? entry.kind),
            entry.kind === "pinned" &&
              el(
                "button",
                {
                  type: "button",
                  class: "btn",
                  onclick: async () => {
                    await daemonAction({
                      type: "unpinObject",
                      session: entry.session,
                      object: detail.id,
                    });
                  },
                },
                "Unpin",
              ),
          ),
          entry.note && el("p", { class: "muted m0" }, entry.note),
          el(
            "ul",
            { class: "plain" },
            entry.sightings.map((s) =>
              renderSightingItem(detail.id, target.scope, s, eager-- > 0),
            ),
          ),
        ]),
      ),
    ),
  );
}

function renderSightingItem(objectId, scope, sighting, eager) {
  const holder = el("div", {});
  const load = async (full) => {
    fill(holder, el("span", { class: "muted" }, "Loading…"));
    const resp = await fetch(
      `/api/objects/${encodeURIComponent(objectId)}/sightings/${sighting.index}?scope=${scope}${full ? "&full=true" : ""}`,
    );
    if (!resp.ok) {
      fill(holder, el("span", { class: "muted" }, "Entry unavailable."));
      return;
    }
    const entry = await resp.json();
    fill(
      holder,
      el("pre", {}, ...linkifyText(entry.text)),
      entry.partial &&
        el(
          "button",
          { type: "button", class: "btn", onclick: () => void load(true) },
          "Show whole entry",
        ),
    );
  };
  if (eager) void load(false);
  else {
    holder.append(
      el("button", { type: "button", class: "btn", onclick: () => void load(false) }, "Show excerpt"),
    );
  }
  return el(
    "li",
    {},
    el(
      "div",
      { class: "slot-meta" },
      [LINKS[sighting.kind]?.tag ?? sighting.kind, sighting.at && when(sighting.at)]
        .filter(Boolean)
        .join(" · "),
    ),
    holder,
  );
}

// --- Workstream Summarization Board (SPC v b) ---

function renderBoard(container) {
  const graph = state.graph;
  if (!graph) return;
  const sessionsById = new Map(graph.sessions.map((s) => [s.id, s]));
  const objectsById = new Map(graph.objects.map((o) => [o.id, o]));
  const cards = [];

  for (const ws of graph.workstreams ?? []) {
    const wsOverlaps = (graph.overlaps ?? []).filter(
      (ov) => ws.sessions.includes(ov.sessions[0]) && ws.sessions.includes(ov.sessions[1]),
    );
    cards.push(
      el(
        "section",
        { class: "ws-card", "data-entity": `workstream:${ws.id}` },
        el(
          "h3",
          {},
          el("span", { class: "grow" }, ws.name),
          ws.inferred && el("span", { class: "grey-pill" }, "inferred"),
          wsOverlaps.length > 0 &&
            el(
              "button",
              {
                type: "button",
                class: "btn warn",
                onclick: () => openConsolidateSheet(wsOverlaps[0].sessions),
              },
              `${wsOverlaps.length} overlap · Consolidate`,
            ),
        ),
        ws.summary && el("p", { class: "slot-summary" }, ws.summary),
        ws.objects.length > 0 &&
          el(
            "div",
            { class: "chips" },
            ws.objects.slice(0, 6).map((oid) => objectChip(objectsById.get(oid), null, "live")),
          ),
        ws.sessions.map((sid) => {
          const s = sessionsById.get(sid);
          if (!s) return null;
          const headline = sessionHeadline(s);
          return el(
            "div",
            {
              class: "ws-session-row",
              "data-entity": `session:${s.id}`,
              onclick: () => openTarget({ type: "session", id: s.id, scope: "live" }),
            },
            el(
              "div",
              { class: "rail-row" },
              el("span", { class: `dot is-${s.activity}` }),
              el("span", { class: "rail-title" }, s.title),
              ...sessionGreyPills(s, objectsById, false),
            ),
            headline && el("div", { class: "rail-summary" }, headline),
          );
        }),
      ),
    );
  }

  const grouped = new Set((graph.workstreams ?? []).flatMap((w) => w.sessions));
  const solo = graph.sessions.filter((s) => !s.supersededBy && !grouped.has(s.id));
  if (solo.length > 0) {
    cards.push(
      el(
        "section",
        { class: "ws-card" },
        el("h3", {}, "Independent Sessions", el("span", { class: "grey-pill" }, String(solo.length))),
        solo.map((s) => {
          const headline = sessionHeadline(s);
          return el(
            "div",
            {
              class: "ws-session-row",
              "data-entity": `session:${s.id}`,
              onclick: () => openTarget({ type: "session", id: s.id, scope: "live" }),
            },
            el(
              "div",
              { class: "rail-row" },
              el("span", { class: `dot is-${s.activity}` }),
              el("span", { class: "rail-title" }, s.title),
              ...sessionGreyPills(s, objectsById, false),
            ),
            headline && el("div", { class: "rail-summary" }, headline),
          );
        }),
      ),
    );
  }

  fill(
    container,
    cards.length > 0 ? cards : el("p", { class: "muted" }, emptyWorkspaceExplanation()),
  );
}

// --- SVG Topology Map (SPC v g) ---

async function loadGraphDrawing() {
  if (!state.graph) return;
  const query = new URLSearchParams({
    min: $("strength").value,
    group: $("folder").value,
    cluster: $("cluster-mode").value,
  });
  const response = await fetch(`/graph.svg?${query}`);
  if (!response.ok) return;
  const parsed = new DOMParser().parseFromString(await response.text(), "image/svg+xml");
  if (parsed.querySelector("parsererror")) {
    fill($("graph"), el("p", { class: "muted" }, "Could not draw topology SVG."));
    return;
  }
  const svg = document.importNode(parsed.documentElement, true);
  for (const node of svg.querySelectorAll(".node")) {
    if (node.dataset.session) node.dataset.entity = `session:${node.dataset.session}`;
    else if (node.dataset.object) node.dataset.entity = `object:${node.dataset.object}`;
  }
  fill($("graph"), svg);
  markTopologySelection();
}

function markTopologySelection() {
  const svg = $("graph")?.querySelector("svg");
  if (!svg) return;
  const target = currentTarget();
  const key = target?.type === "session" ? "session" : "object";
  let any = false;
  for (const node of svg.querySelectorAll("[data-session], [data-object]")) {
    const hit =
      target !== null &&
      target.scope === "live" &&
      (node.dataset[key] === target.id || (key === "session" && node.dataset.other === target.id));
    node.classList.toggle("on", hit);
    any ||= hit && !node.classList.contains("node");
  }
  svg.classList.toggle("focused", any);
}

// --- Hover & `K`-at-Point Detail Card ---

function showHoverCard(uri, pinned) {
  const entity = state.entities.get(uri);
  const card = $("hover-card");
  if (!entity) {
    hideHoverCard(true);
    return;
  }
  state.hoverUri = uri;
  state.hoverPinned = pinned;
  card.hidden = false;

  const closeBtn = el(
    "button",
    { type: "button", class: "btn", onclick: () => hideHoverCard(true) },
    "Close (Esc)",
  );

  if (entity.kind === "session") {
    const s = entity.data;
    const objectsById = new Map((scopeData(entity.scope)?.objects ?? []).map((o) => [o.id, o]));
    const headline = sessionHeadline(s);
    fill(
      card,
      el(
        "div",
        { class: "rail-row" },
        el("span", { class: `dot is-${s.activity}` }),
        el("h3", { class: "grow m0" }, s.title),
        ...sessionGreyPills(s, null, false),
        closeBtn,
      ),
      el(
        "div",
        { class: "slot-meta mt6" },
        `${CONTROL_LABELS[s.controlMode] ?? s.controlMode} · ${s.repository ?? s.folder}${s.branch ? ` · ${s.branch}` : ""}`,
      ),
      headline && el("p", { class: "session-short-summary mt6" }, headline),
      s.summary?.text && s.summary.text !== headline && el("p", { class: "muted mt6 m0" }, s.summary.text),
      s.worktree?.modifiedFiles?.length > 0 &&
        el(
          "div",
          { class: "mt6" },
          el("strong", {}, `Dirty files (${s.worktree.dirtyCount}): `),
          el("span", { class: "mono muted" }, s.worktree.modifiedFiles.slice(0, 8).join(", ")),
        ),
      s.objects.length > 0 &&
        el(
          "div",
          { class: "chips mt6" },
          s.objects.slice(0, 6).map((e) => objectChip(objectsById.get(e.object), e, entity.scope)),
        ),
    );
    return;
  }

  if (entity.kind === "object") {
    const o = entity.data;
    fill(
      card,
      el(
        "div",
        { class: "rail-row" },
        el("span", { class: `dot ${o.state}` }),
        el("h3", { class: "grow m0" }, o.label),
        closeBtn,
      ),
      el(
        "div",
        { class: "slot-meta mt6" },
        [
          KIND[o.kind] ?? o.kind,
          o.state,
          o.ciState && `CI: ${o.ciState}`,
          o.reviewDecision,
          o.headBranch && `${o.headBranch} → ${o.baseBranch ?? "main"}`,
          o.unresolvedThreads > 0 && `${o.unresolvedThreads} unresolved threads`,
        ]
          .filter(Boolean)
          .join(" · "),
      ),
      el(
        "div",
        { class: "chips mt6" },
        el(
          "button",
          {
            type: "button",
            class: "btn primary",
            onclick: () => {
              hideHoverCard(true);
              openTarget({ type: "object", id: o.id, scope: entity.scope });
            },
          },
          "Inspect Backtrace",
        ),
        o.url &&
          el("button", { type: "button", class: "btn", onclick: () => openExternalUrl(o.url) }, "Open URL"),
      ),
      o.anchors?.length > 0 &&
        el(
          "div",
          { class: "chips mt6" },
          o.anchors.map((a) =>
            el(
              "button",
              { type: "button", class: "chip", onclick: () => openExternalUrl(a.url) },
              el("span", { class: "label" }, a.label ?? a.kind),
            ),
          ),
        ),
    );
    return;
  }

  if (entity.kind === "workstream") {
    const ws = entity.data;
    fill(
      card,
      el("div", { class: "rail-row" }, el("h3", { class: "grow m0" }, ws.name), closeBtn),
      ws.summary && el("p", { class: "mt6 m0" }, ws.summary),
      el("div", { class: "slot-meta mt6" }, `${plural(ws.sessions.length, "session")} · ${plural(ws.overlaps, "overlap")}`),
    );
    return;
  }

  if (entity.kind === "overlap") {
    const ov = entity.data;
    fill(
      card,
      el("div", { class: "rail-row" }, el("h3", { class: "grow m0" }, `Overlap (${ov.severity})`), closeBtn),
      el("p", { class: "mt6 m0" }, ov.details.map(overlapLabel).join(" · ")),
    );
    return;
  }

  // A permission request has no card: its row says all there is. The card
  // of what was pointed at before must not stay.
  hideHoverCard(true);
}

function hideHoverCard(force = false) {
  if (state.hoverPinned && !force) return;
  state.hoverUri = null;
  state.hoverPinned = false;
  $("hover-card").hidden = true;
}

// --- Orderless Jump Picker (SPC SPC) ---

function openPicker(kind = "all") {
  const graph = state.graph;
  if (!graph) return;
  const sessionsById = new Map(graph.sessions.map((s) => [s.id, s]));
  const items = [];

  if (kind === "sessions" || kind === "all") {
    for (const s of graph.sessions) {
      if (s.supersededBy) continue;
      const headline = sessionHeadline(s);
      items.push({
        badge: s.harness,
        topic: s.topic && s.topic !== s.harness ? s.topic : null,
        label: s.title,
        sub: headline ?? `${s.repository ?? s.folder}${s.branch ? ` · ${s.branch}` : ""} · ${ACTIVITY[s.activity]}`,
        hay: `${s.title} ${s.topic ?? ""} ${s.id} ${s.harness} ${s.repository ?? ""} ${s.folder} ${s.branch ?? ""} ${headline ?? ""} ${s.summary?.text ?? ""}`.toLowerCase(),
        run: () => openTarget({ type: "session", id: s.id, scope: "live" }),
      });
    }
  }
  if (kind === "objects" || kind === "all") {
    for (const o of graph.objects) {
      items.push({
        badge: KIND[o.kind] ?? o.kind,
        label: o.label,
        sub: `${o.state}${o.ciState ? ` · CI ${o.ciState}` : ""}${o.headBranch ? ` · ${o.headBranch}` : ""}`,
        hay: `${o.label} ${o.kind} ${o.url ?? ""} ${o.headBranch ?? ""}`.toLowerCase(),
        run: () => openTarget({ type: "object", id: o.id, scope: "live" }),
      });
    }
  }
  if (kind === "all") {
    for (const ws of graph.workstreams ?? []) {
      items.push({
        badge: "stream",
        label: ws.name,
        sub: ws.summary ?? plural(ws.sessions.length, "session"),
        hay: `workstream stream ${ws.name} ${ws.summary ?? ""}`.toLowerCase(),
        run: () => openTarget({ type: "workstream", id: ws.id, scope: "live" }),
      });
    }
    for (const ov of graph.overlaps ?? []) {
      const id = overlapId(ov);
      const title = `${sessionsById.get(ov.sessions[0])?.title ?? ov.sessions[0]} ↔ ${sessionsById.get(ov.sessions[1])?.title ?? ov.sessions[1]}`;
      const why = ov.details.map(overlapLabel).join(" · ");
      items.push({
        badge: "overlap",
        label: title,
        sub: why,
        hay: `overlap ${title} ${why}`.toLowerCase(),
        run: () => openTarget({ type: "overlap", id, scope: "live" }),
      });
    }
    for (const [keys, cmd] of Object.entries(state.keymap.leader)) {
      items.push({
        badge: `SPC ${keys === " " ? "SPC" : keys}`,
        label: COMMAND_TITLES[cmd] ?? cmd,
        sub: cmd,
        hay: `${cmd} ${COMMAND_TITLES[cmd] ?? ""} ${keys}`.toLowerCase(),
        run: () => executeCommand(cmd),
      });
    }
  }
  state.pickerAll = items;
  state.pickerIndex = 0;
  $("picker-backdrop").hidden = false;
  const input = $("picker-input");
  input.value = "";
  setMode("picker");
  filterPicker();
  input.focus();
}

function filterPicker() {
  const q = $("picker-input").value.trim().toLowerCase();
  const tokens = q ? q.split(/\s+/) : [];
  state.pickerItems = (state.pickerAll ?? []).filter((it) =>
    tokens.every((t) => it.hay.includes(t)),
  );
  state.pickerIndex = Math.min(state.pickerIndex, Math.max(0, state.pickerItems.length - 1));
  renderPickerResults();
}

function renderPickerResults() {
  const list = $("picker-results");
  fill(
    list,
    state.pickerItems.slice(0, 32).map((item, idx) =>
      el(
        "li",
        {
          class: idx === state.pickerIndex ? "is-selected" : "",
          onclick: () => {
            closePicker();
            item.run();
          },
        },
        el(
          "div",
          { class: "picker-row-top" },
          el("strong", { class: "grow" }, item.label),
          item.topic && el("span", { class: "grey-pill" }, item.topic),
          item.badge && el("span", { class: "grey-pill" }, item.badge),
        ),
        item.sub && el("div", { class: "picker-row-sub" }, item.sub),
      ),
    ),
  );
}

function closePicker() {
  $("picker-backdrop").hidden = true;
  if (state.mode === "picker") setMode("normal");
}

// --- Sheets: Consolidate, Pin Link, Spawn ACP, Keyboard Help ---

function openSheet(nodes) {
  const modal = $("sheet-modal");
  fill(modal, nodes);
  $("sheet-backdrop").hidden = false;
  setMode("sheet");
}

function closeSheet() {
  $("sheet-backdrop").hidden = true;
  if (state.mode === "sheet") setMode("normal");
}

function buildHandoffBrief(survivor, donors) {
  const lines = [
    `Consolidating work from ${plural(donors.length, "overlapping session")} into this session:`,
    "",
  ];
  for (const d of donors) {
    lines.push(`### Donor: ${d.title} (${d.id})`);
    if (d.branch) lines.push(`- Branch: ${d.branch}`);
    const summaryText = d.summary?.text ?? d.shortSummary;
    if (summaryText) lines.push(`- Summary: ${summaryText}`);
    if (d.worktree?.modifiedFiles?.length) {
      lines.push(`- Uncommitted paths: ${d.worktree.modifiedFiles.join(", ")}`);
    }
    lines.push("");
  }
  lines.push("Please review any overlapping changes above and continue from a single clean plan.");
  return lines.join("\n");
}

function openConsolidateSheet(seedSessionIds) {
  const graph = state.graph;
  if (!graph) return;
  const sessionsById = new Map(graph.sessions.map((s) => [s.id, s]));
  const candidateIds =
    seedSessionIds?.length >= 2
      ? seedSessionIds
      : state.marked.size >= 2
        ? [...state.marked]
        : graph.overlaps?.[0]?.sessions ?? [];
  const members = candidateIds.map((id) => sessionsById.get(id)).filter(Boolean);
  if (members.length < 2) {
    notifyError("Mark at least 2 sessions with `m` (or select an overlap) to consolidate.");
    return;
  }

  const survivorSelect = el(
    "select",
    {},
    members.map((m) => el("option", { value: m.id }, `${m.title} (${m.harness})`)),
  );
  const closeDonorsCheck = el("input", { type: "checkbox", checked: true });

  openSheet([
    el("h3", { class: "m0" }, "Consolidate Overlapping Sessions"),
    el(
      "p",
      { class: "muted m0" },
      "Overlaps are never merged automatically. Choose how you want to handle these sessions:",
    ),
    el(
      "ul",
      { class: "plain" },
      members.map((m) =>
        el(
          "li",
          {},
          el(
            "div",
            { class: "rail-row" },
            el("strong", {}, m.title),
            ...sessionGreyPills(m, null, false),
          ),
          sessionHeadline(m) && el("div", { class: "muted mt6" }, sessionHeadline(m)),
        ),
      ),
    ),
    el("label", { class: "field-group" }, "Survivor session (for handoff)", survivorSelect),
    el(
      "label",
      { class: "check-row" },
      closeDonorsCheck,
      "Close ACP-hosted donor sessions after marking superseded",
    ),
    el(
      "div",
      { class: "chips mt6" },
      el(
        "button",
        {
          type: "button",
          class: "btn primary",
          onclick: async () => {
            const survivorId = survivorSelect.value;
            const survivor = sessionsById.get(survivorId);
            const donors = members.filter((m) => m.id !== survivorId);
            const brief = buildHandoffBrief(survivor, donors);
            draftInto(survivorId, brief);
            for (const d of donors) {
              const marked = await daemonAction({
                type: "markSuperseded",
                donor: d.id,
                survivor: survivorId,
              });
              if (!marked.ok) return;
              if (closeDonorsCheck.checked && d.controlMode === "acpHosted") {
                const closed = await daemonAction({ type: "acpClose", session: d.id });
                if (!closed.ok) return;
              }
            }
            state.marked.clear();
            closeSheet();
            openTarget({ type: "session", id: survivorId, scope: "live" });
          },
        },
        "1. Draft Handoff into Survivor",
      ),
      el(
        "button",
        {
          type: "button",
          class: "btn",
          onclick: async () => {
            const primary = members[0];
            const brief = buildHandoffBrief(primary, members);
            const res = await daemonAction({
              type: "acpSpawn",
              harness: ACP_HARNESSES.has(primary.harness) ? primary.harness : "omp",
              cwd: primary.cwd,
              prompt: brief,
            });
            if (res.ok && res.data?.sessionId) {
              let recorded = true;
              for (const m of members) {
                const marked = await daemonAction({
                  type: "markSuperseded",
                  donor: m.id,
                  survivor: res.data.sessionId,
                });
                if (!marked.ok) {
                  recorded = false;
                  break;
                }
              }
              if (recorded) state.marked.clear();
              closeSheet();
              openTarget({ type: "session", id: res.data.sessionId, scope: "live" });
            }
          },
        },
        "2. Distill into Fresh ACP Session",
      ),
      members.length === 2 &&
        el(
          "button",
          {
            type: "button",
            class: "btn warn",
            onclick: async () => {
              const muted = await daemonAction({
                type: "muteOverlap",
                sessions: [members[0].id, members[1].id],
              });
              if (muted.ok) closeSheet();
            },
          },
          "3. Mute Intentional Overlap",
        ),
      el("button", { type: "button", class: "btn", onclick: closeSheet }, "Cancel"),
    ),
  ]);
}

function openPinSheet(sessionId) {
  const input = el("input", {
    type: "text",
    placeholder: "https://github.com/owner/repo/pull/42, owner/repo#42, or https://…",
  });
  const noteInput = el("input", { type: "text", placeholder: "Optional note" });
  openSheet([
    el("h3", { class: "m0" }, "Pin Object or Link to Session"),
    el("label", { class: "field-group" }, "Target URL or GitHub reference", input),
    el("label", { class: "field-group" }, "Note", noteInput),
    el(
      "div",
      { class: "chips" },
      el(
        "button",
        {
          type: "button",
          class: "btn primary",
          onclick: async () => {
            if (!input.value.trim()) return;
            const res = await daemonAction({
              type: "pinObject",
              session: sessionId,
              target: input.value.trim(),
              note: noteInput.value.trim() || null,
            });
            if (res.ok) closeSheet();
          },
        },
        "Pin",
      ),
      el("button", { type: "button", class: "btn", onclick: closeSheet }, "Cancel"),
    ),
  ]);
  input.focus();
}

function openSpawnSheet() {
  const current = activeSession();
  const harnessSelect = el(
    "select",
    {},
    ["omp", "agy", "gemini", "claude"].map((h) => el("option", { value: h }, h)),
  );
  const cwdInput = el("input", { type: "text", value: current?.cwd ?? "" });
  const promptInput = el("textarea", { rows: "3", placeholder: "Optional initial task prompt…" });
  openSheet([
    el("h3", { class: "m0" }, "Start New ACP Session"),
    el("label", { class: "field-group" }, "Harness", harnessSelect),
    el("label", { class: "field-group" }, "Working directory", cwdInput),
    el("label", { class: "field-group" }, "Initial prompt", promptInput),
    el(
      "div",
      { class: "chips" },
      el(
        "button",
        {
          type: "button",
          class: "btn primary",
          onclick: async () => {
            if (!cwdInput.value.trim()) return;
            const res = await daemonAction({
              type: "acpSpawn",
              harness: harnessSelect.value,
              cwd: cwdInput.value.trim(),
              prompt: promptInput.value.trim() || null,
            });
            if (res.ok && res.data?.sessionId) {
              closeSheet();
              openTarget({ type: "session", id: res.data.sessionId, scope: "live" });
            }
          },
        },
        "Spawn",
      ),
      el("button", { type: "button", class: "btn", onclick: closeSheet }, "Cancel"),
    ),
  ]);
  cwdInput.focus();
}

function formatKeyCap(k) {
  if (k === " ") return "SPC";
  if (k === "ArrowUp") return "↑";
  if (k === "ArrowDown") return "↓";
  if (k === "ArrowLeft") return "←";
  if (k === "ArrowRight") return "→";
  return k;
}

function openHelpSheet() {
  const norm = Object.entries(state.keymap.normal);
  const lead = Object.entries(state.keymap.leader);
  openSheet([
    el("h3", { class: "m0" }, `Keyboard Shortcuts (${state.keymap.preset} preset)`),
    el("p", { class: "muted m0" }, "Esc always returns to NORMAL mode without dropping live streams."),
    el("strong", {}, "NORMAL mode"),
    el(
      "dl",
      { class: "kv" },
      norm.flatMap(([k, cmd]) => [
        el("dt", {}, el("kbd", {}, formatKeyCap(k))),
        el("dd", {}, COMMAND_TITLES[cmd] ?? cmd),
      ]),
    ),
    el("strong", {}, "SPC Leader"),
    el(
      "dl",
      { class: "kv" },
      lead.flatMap(([k, cmd]) => [
        el("dt", {}, el("kbd", {}, `SPC ${k === " " ? "SPC" : k}`)),
        el("dd", {}, COMMAND_TITLES[cmd] ?? cmd),
      ]),
    ),
    el("div", { class: "chips" }, el("button", { type: "button", class: "btn primary", onclick: closeSheet }, "Done")),
  ]);
}

// --- Polished SPC Leader Popup Menu & Modal Command Dispatch ---

function wkCommandBadge(cmd) {
  const g = state.graph;
  if (!g) return null;
  if (cmd === "sidebar.sessions") return String(g.sessions.filter((s) => !s.supersededBy).length);
  if (cmd === "sidebar.workstreams") return String((g.workstreams ?? []).length);
  if (cmd === "sidebar.overlaps") return String((g.overlaps ?? []).length);
  if (cmd === "sidebar.objects") return String(g.objects.length);
  return null;
}

function wkRowButton(keyLabel, title, meta, onActivate, isPrefix = false, isCurrent = false) {
  return el(
    "button",
    {
      type: "button",
      class: ["wk-row", isPrefix && "is-prefix", isCurrent && "is-current"]
        .filter(Boolean)
        .join(" "),
      onclick: (e) => {
        e.stopPropagation();
        onActivate();
      },
    },
    el("kbd", {}, formatKeyCap(keyLabel)),
    el("span", { class: "wk-label" }, title),
    meta && el("span", { class: "wk-meta" }, meta),
  );
}

function renderWhichKey(prefix) {
  const box = $("which-key");
  const leader = state.keymap.leader;

  if (prefix) {
    const groupMeta = LEADER_GROUPS[prefix];
    const subEntries = Object.entries(leader).filter(([k]) => k.startsWith(`${prefix} `));
    fill(
      box,
      el(
        "div",
        { class: "wk-head" },
        el(
          "span",
          { class: "wk-crumb" },
          el("kbd", {}, "SPC"),
          "▸",
          el("kbd", {}, prefix),
          groupMeta ? groupMeta.title : `+${prefix}`,
        ),
        el(
          "span",
          { class: "wk-hint" },
          el("kbd", {}, "⌫"),
          "back",
          "·",
          el("kbd", {}, "Esc"),
          "cancel",
        ),
      ),
      el(
        "div",
        { class: "wk-columns" },
        el(
          "div",
          { class: "wk-col" },
          subEntries.map(([k, cmd]) => {
            const subKey = k.slice(prefix.length + 1);
            return wkRowButton(subKey, COMMAND_TITLES[cmd] ?? cmd, null, () => {
              setMode("normal");
              executeCommand(cmd);
            });
          }),
        ),
      ),
    );
    return;
  }

  // Root `SPC` menu grouped into clean, scannable columns
  const sidebarCol = [];
  const navCol = [];
  const prefixHeads = new Set();
  const extraCol = [];

  for (const [k, cmd] of Object.entries(leader)) {
    if (k.includes(" ")) {
      prefixHeads.add(k.split(" ")[0]);
      continue;
    }
    const isCurrentSidebar =
      (cmd === "sidebar.sessions" && state.railMode === "sessions") ||
      (cmd === "sidebar.workstreams" && state.railMode === "workstreams") ||
      (cmd === "sidebar.overlaps" && state.railMode === "overlaps") ||
      (cmd === "sidebar.objects" && state.railMode === "objects");
    const row = wkRowButton(
      k,
      COMMAND_TITLES[cmd] ?? cmd,
      wkCommandBadge(cmd),
      () => {
        setMode("normal");
        executeCommand(cmd);
      },
      false,
      isCurrentSidebar,
    );
    if (cmd.startsWith("sidebar.")) sidebarCol.push(row);
    else if (cmd.startsWith("picker.") || cmd === "slot.alternate" || cmd === "help.toggle") {
      navCol.push(row);
    } else {
      extraCol.push(row);
    }
  }

  const groupRows = [...prefixHeads].map((head) => {
    const info = LEADER_GROUPS[head];
    return wkRowButton(
      head,
      info ? info.title : `+${head}`,
      "›",
      () => {
        state.chord = head;
        updateModeBar();
        renderWhichKey(head);
      },
      true,
    );
  });

  fill(
    box,
    el(
      "div",
      { class: "wk-head" },
      el("span", { class: "wk-crumb" }, el("kbd", {}, "SPC"), "Leader Menu"),
      el("span", { class: "wk-hint" }, el("kbd", {}, "SPC"), "jump ·", el("kbd", {}, "Esc"), "cancel"),
    ),
    el(
      "div",
      { class: "wk-columns" },
      sidebarCol.length > 0 &&
        el("div", { class: "wk-col" }, el("div", { class: "wk-col-title" }, "Sidebar Modes"), sidebarCol),
      navCol.length > 0 &&
        el("div", { class: "wk-col" }, el("div", { class: "wk-col-title" }, "Jump & Navigate"), navCol),
      groupRows.length > 0 &&
        el(
          "div",
          { class: "wk-col" },
          el("div", { class: "wk-col-title" }, "Actions & Views"),
          groupRows,
          extraCol,
        ),
    ),
  );
}

function activeSession() {
  const target = currentTarget();
  if (target?.type !== "session") return null;
  return scopeData(target.scope)?.sessions.find((s) => s.id === target.id) ?? null;
}

function pointItem() {
  return state.railItems.find((it) => it.key === state.pointKey) ?? state.railItems[0] ?? null;
}

function movePoint(delta) {
  const items = state.railItems;
  if (items.length === 0) return;
  const idx = Math.max(0, items.findIndex((it) => it.key === state.pointKey));
  const next = Math.min(items.length - 1, Math.max(0, idx + delta));
  state.pointKey = items[next].key;
  renderRail();
  const dom = $("rail-list").children[next];
  dom?.scrollIntoView({ block: "nearest" });
  if (state.hoverPinned && items[next].uri) showHoverCard(items[next].uri, true);
}

function activateRailItem(item) {
  if (!item) return;
  if (item.kind === "section") {
    toggleSectionFold(item.key);
  } else if (item.kind === "session") {
    openTarget({ type: "session", id: item.session.id, scope: item.scope });
  } else if (item.kind === "workstream") {
    openTarget({ type: "workstream", id: item.ws.id, scope: "live" });
  } else if (item.kind === "overlap") {
    openTarget({ type: "overlap", id: item.overlapId, scope: "live" });
  } else if (item.kind === "object") {
    openTarget({ type: "object", id: item.object.id, scope: "live" });
  } else if (item.kind === "perm") {
    openTarget({ type: "session", id: item.perm.session, scope: "live" });
  }
}

function executeCommand(cmd) {
  const item = pointItem();
  switch (cmd) {
    case "nav.down":
      movePoint(1);
      break;
    case "nav.up":
      movePoint(-1);
      break;
    case "nav.top":
      if (state.railItems.length > 0) {
        state.pointKey = state.railItems[0].key;
        renderRail();
        $("rail-list").firstElementChild?.scrollIntoView({ block: "nearest" });
      }
      break;
    case "nav.bottom":
      if (state.railItems.length > 0) {
        state.pointKey = state.railItems[state.railItems.length - 1].key;
        renderRail();
        $("rail-list").lastElementChild?.scrollIntoView({ block: "nearest" });
      }
      break;
    case "nav.left":
      if (item?.kind === "section" && !item.folded) {
        toggleSectionFold(item.key);
      } else if (state.lastTarget) {
        openTarget(state.lastTarget);
      }
      break;
    case "nav.right":
    case "entity.open":
      activateRailItem(item);
      break;
    case "section.toggle":
      if (item?.kind === "section") toggleSectionFold(item.key);
      break;
    case "sidebar.filter":
      $("rail-filter").focus();
      $("rail-filter").select();
      break;
    case "sidebar.sessions":
      setRailMode("sessions");
      break;
    case "sidebar.workstreams":
      setRailMode("workstreams");
      break;
    case "sidebar.overlaps":
      setRailMode("overlaps");
      break;
    case "sidebar.objects":
      setRailMode("objects");
      break;
    case "mode.insert":
    case "mode.steer": {
      state.view = "workspace";
      state.slot.tab = "chat";
      renderWorkspace();
      const slotEl = $("slot-0");
      const ta = slotEl?.querySelector(".composer textarea");
      const sel = slotEl?.querySelector(".composer select");
      if (ta && !ta.disabled) {
        if (sel) {
          sel.value = cmd === "mode.steer" ? "steer" : "followUp";
          if (ta.dataset.sessionId) deliveryModes.set(ta.dataset.sessionId, sel.value);
        }
        ta.focus();
      }
      break;
    }
    case "hover.toggle":
      if (state.hoverPinned) hideHoverCard(true);
      else if (item?.uri) showHoverCard(item.uri, true);
      break;
    case "entity.openExternal": {
      const t = currentTarget();
      if (t?.type === "object") {
        const obj = scopeData(t.scope)?.objects.find((o) => o.id === t.id);
        if (obj?.url) {
          openExternalUrl(obj.url);
          break;
        }
      }
      if (item?.kind === "object" && item.object.url) {
        openExternalUrl(item.object.url);
      } else if (item?.kind === "session") {
        const objectsById = item.objectsById;
        const firstUrl = item.session.objects
          .map((e) => e.deepUrl ?? objectsById.get(e.object)?.url)
          .find(Boolean);
        if (firstUrl) openExternalUrl(firstUrl);
        else if (item.session.cwd?.startsWith("/")) openEditorPath(item.session.cwd, null);
      }
      break;
    }
    case "mark.toggle":
      if (item?.kind === "session") {
        if (state.marked.has(item.session.id)) state.marked.delete(item.session.id);
        else state.marked.add(item.session.id);
        updateModeBar();
        renderRail();
      }
      movePoint(1);
      break;
    case "mark.clear":
      state.marked.clear();
      updateModeBar();
      renderRail();
      break;
    case "mode.leader":
      setMode("leader");
      break;
    case "picker.all":
      openPicker("all");
      break;
    case "picker.sessions":
      openPicker("sessions");
      break;
    case "picker.objects":
      openPicker("objects");
      break;
    case "slot.alternate":
      if (state.lastTarget) openTarget(state.lastTarget);
      break;
    case "view.workspace":
      state.view = "workspace";
      render();
      break;
    case "view.board":
      state.view = state.view === "board" ? "workspace" : "board";
      render();
      break;
    case "view.topology":
      state.view = state.view === "topology" ? "workspace" : "topology";
      render();
      break;
    case "group.consolidate": {
      if (item?.kind === "overlap") openConsolidateSheet(item.overlap.sessions);
      else {
        const cur = currentTarget();
        if (cur?.type === "overlap") {
          const ov = (state.graph?.overlaps ?? []).find((o) => overlapId(o) === cur.id);
          openConsolidateSheet(ov?.sessions ?? null);
        } else {
          openConsolidateSheet(null);
        }
      }
      break;
    }
    case "group.pin": {
      const s = activeSession() ?? (item?.kind === "session" ? item.session : null);
      if (s) openPinSheet(s.id);
      break;
    }
    case "group.muteOverlap": {
      if (item?.kind === "overlap") {
        void daemonAction({ type: "muteOverlap", sessions: item.overlap.sessions });
      } else if (currentTarget()?.type === "overlap") {
        const ov = (state.graph?.overlaps ?? []).find((o) => overlapId(o) === currentTarget().id);
        if (ov) void daemonAction({ type: "muteOverlap", sessions: ov.sessions });
      }
      break;
    }
    case "acp.spawn":
      openSpawnSheet();
      break;
    case "acp.fork": {
      const s = activeSession();
      if (s) {
        void daemonAction({ type: "acpFork", session: s.id }).then((res) => {
          if (res.ok && res.data?.sessionId) {
            openTarget({ type: "session", id: res.data.sessionId, scope: "live" });
          }
        });
      }
      break;
    }
    case "acp.resume": {
      const s = activeSession();
      if (s) void daemonAction({ type: "acpResume", session: s.id });
      break;
    }
    case "acp.abort": {
      const s = activeSession();
      if (s) void daemonAction({ type: "sessionAbort", session: s.id });
      break;
    }
    case "review.open": {
      // The session at point when there is one, else the one on show.
      const shown = currentTarget();
      const target =
        item?.kind === "session"
          ? { type: "session", id: item.session.id, scope: item.scope }
          : shown?.type === "session"
            ? shown
            : null;
      if (target) {
        state.slot.tab = "review";
        openTarget(target);
      }
      break;
    }
    case "review.next":
      stepReview(1);
      break;
    case "review.prev":
      stepReview(-1);
      break;
    case "review.approve":
      giveReviewVerdict("approved");
      break;
    case "review.reject":
      giveReviewVerdict("rejected");
      break;
    case "review.comment":
      giveReviewVerdict("comment");
      break;
    case "review.edit": {
      const shown = shownReview();
      if (shown) {
        const { card, current } = shown;
        const root = current.review.scope.worktree.replace(/\/$/, "");
        const removed = card.block.change === "deleted";
        openEditorPath(`${root}/${card.path}`, removed ? null : card.block.startLine + 1);
      }
      break;
    }
    case "help.toggle":
      openHelpSheet();
      break;
  }
}

function keyToken(e) {
  if (e.key === " ") return " ";
  return e.key;
}

/** Keys that are one stroke though their name is long. */
const NAMED_KEY =
  /^(Enter|Tab|Backspace|Delete|Insert|Home|End|PageUp|PageDown|Arrow(Up|Down|Left|Right)|F\d{1,2})$/;

document.addEventListener("keydown", (e) => {
  // Escape ALWAYS prevents default so browsers never abort EventSource SSE!
  if (e.key === "Escape") {
    e.preventDefault();
    if (state.mode === "picker") {
      closePicker();
      return;
    }
    if (state.mode === "sheet") {
      closeSheet();
      return;
    }
    if (
      document.activeElement &&
      document.activeElement !== document.body &&
      document.activeElement !== $("rail-list")
    ) {
      document.activeElement.blur();
    }
    hideHoverCard(true);
    setMode("normal");
    return;
  }

  if (state.mode === "picker") {
    if (e.key === "ArrowDown" || (e.ctrlKey && (e.key === "n" || e.key === "k"))) {
      e.preventDefault();
      state.pickerIndex = Math.max(
        0,
        Math.min(state.pickerItems.length - 1, state.pickerIndex + 1),
      );
      renderPickerResults();
    } else if (e.key === "ArrowUp" || (e.ctrlKey && (e.key === "p" || e.key === "i"))) {
      e.preventDefault();
      state.pickerIndex = Math.max(0, state.pickerIndex - 1);
      renderPickerResults();
    } else if (e.key === "Enter") {
      e.preventDefault();
      const chosen = state.pickerItems[state.pickerIndex];
      closePicker();
      if (chosen) chosen.run();
    }
    return;
  }

  if (state.mode === "sheet") return;
  const tag = document.activeElement?.tagName;
  if (tag === "TEXTAREA" || tag === "INPUT" || tag === "SELECT") {
    if (document.activeElement === $("rail-filter") && e.key === "Enter") {
      e.preventDefault();
      $("rail-list").focus();
    }
    return;
  }
  if (e.metaKey || e.ctrlKey || e.altKey) return;

  const key = keyToken(e);
  if (key === "Shift" || key === "Control" || key === "Alt" || key === "Meta") return;

  if (state.mode === "leader") {
    e.preventDefault();
    if (key === "Backspace") {
      if (state.chord) {
        state.chord = "";
        updateModeBar();
        renderWhichKey("");
      } else {
        setMode("normal");
      }
      return;
    }
    const candidate = state.chord ? `${state.chord} ${key}` : key;
    const direct = state.keymap.leader[candidate];
    if (direct) {
      setMode("normal");
      executeCommand(direct);
      return;
    }
    const hasPrefix = Object.keys(state.keymap.leader).some((k) => k.startsWith(`${candidate} `));
    if (hasPrefix) {
      state.chord = candidate;
      updateModeBar();
      renderWhichKey(candidate);
    } else {
      setMode("normal");
    }
    return;
  }

  // NORMAL mode single-key and multi-key (gg, gx) dispatch
  const candidate = state.chord ? `${state.chord}${key}` : key;
  const direct = state.keymap.normal[candidate];
  if (direct) {
    e.preventDefault();
    state.chord = "";
    executeCommand(direct);
    return;
  }
  const hasPrefix = Object.keys(state.keymap.normal).some(
    (k) => !NAMED_KEY.test(k) && k.length > candidate.length && k.startsWith(candidate),
  );
  if (hasPrefix) {
    e.preventDefault();
    state.chord = candidate;
  } else {
    state.chord = "";
  }
});

// Close leader popup on outside click
document.addEventListener("click", (e) => {
  if (state.mode === "leader" && !e.target.closest?.("#which-key")) {
    setMode("normal");
  }
});

// Mouse hover detail popover (with 240ms intent delay)
document.addEventListener("mouseover", (e) => {
  if (state.hoverPinned) return;
  const target = e.target.closest?.("[data-entity]");
  if (!target) return;
  clearTimeout(hoverTimer);
  const uri = target.dataset.entity;
  hoverTimer = setTimeout(() => showHoverCard(uri, false), 240);
});
document.addEventListener("mouseout", (e) => {
  if (state.hoverPinned) return;
  const related = e.relatedTarget;
  if (related?.closest?.("#hover-card") || related?.closest?.("[data-entity]")) return;
  clearTimeout(hoverTimer);
  hoverTimer = setTimeout(() => hideHoverCard(false), 180);
});

// --- Data Loading & SSE ---

function renderFoldersMenu() {
  const menu = $("folder");
  if (!menu || !state.graph) return;
  const wanted = menu.value;
  const keys = [...new Set(state.graph.sessions.map(groupKey))];
  fill(
    menu,
    el("option", { value: "" }, "all"),
    keys.map((k) => el("option", { value: k }, k)),
  );
  menu.value = keys.includes(wanted) ? wanted : "";
}

function render() {
  const graph = state.graph;
  if (!graph) return;
  rebuildEntityIndex();
  updateModeBar();

  const activeSessions = graph.sessions.filter((s) => !s.supersededBy);
  const waitingCount = new Set([
    ...activeSessions.filter((s) => s.activity === "waitingOnUser").map((s) => s.id),
    ...currentPermissions().map((p) => p.session),
  ]).size;
  const overlaps = (graph.overlaps ?? []).length;
  $("status").textContent = [
    plural(activeSessions.length, "live session"),
    (graph.workstreams?.length ?? 0) > 0 && plural(graph.workstreams.length, "workstream"),
    plural(graph.objects.length, "object"),
    waitingCount > 0 && `${waitingCount} waiting on you`,
    overlaps > 0 && plural(overlaps, "overlap"),
  ]
    .filter(Boolean)
    .join(" · ");

  const notice = $("notice");
  if (graph.leaseError) {
    notice.hidden = false;
    notice.textContent = `Cannot query session leases: ${graph.leaseError}`;
  } else if (notice.textContent.startsWith("Cannot query")) {
    notice.hidden = true;
  }

  renderRail();
  renderWorkspace();
}

async function loadConfig() {
  try {
    const resp = await fetch("/api/config");
    if (!resp.ok) return;
    const cfg = await resp.json();
    if (cfg.bindings?.normal && cfg.bindings?.leader) {
      state.keymap = cfg.bindings;
      updateModeBar();
    }
  } catch {
    // Keep built-in default keymap until connected.
  }
}

async function loadGraph() {
  const response = await fetch("/api/graph");
  if (response.status === 401) {
    $("status").textContent = "Not signed in.";
    $("notice").hidden = false;
    $("notice").textContent =
      "Not signed in. Run `switchboard open` or `switchboard login-url` in a terminal.";
    return;
  }
  if (!response.ok) {
    $("status").textContent = `Could not load graph (${response.status}).`;
    return;
  }
  const beforeHist = state.graph?.historyCount;
  state.graph = await response.json();
  if (
    !state.folded.has("sec:history") &&
    beforeHist !== undefined &&
    beforeHist !== state.graph.historyCount
  ) {
    void loadHistory();
  }
  renderFoldersMenu();
  render();
}

async function loadHistory() {
  state.historyLoading = true;
  const response = await fetch("/api/history");
  state.historyLoading = false;
  if (!response.ok) return;
  state.history = await response.json();
  render();
}

async function signInFromHash() {
  const match = /^#token=([0-9a-f]+)$/.exec(location.hash);
  if (!match) return;
  history.replaceState(null, "", location.pathname);
  await fetch("/api/login", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ token: match[1] }),
  });
}

function adoptLocationHash() {
  const match = /^#(session|object|workstream|overlap)=([^&]+)(&history)?$/.exec(location.hash);
  if (match) {
    const scope = match[3] ? "history" : "live";
    if (scope === "history") {
      state.folded.delete("sec:history");
      if (!state.history && !state.historyLoading) void loadHistory();
    }
    state.slot.target = {
      type: match[1],
      id: decodeURIComponent(match[2]),
      scope,
    };
    render();
  }
}

// Toolbar, modal sidebar tabs & static event wiring
$("btn-view-workspace").onclick = () => executeCommand("view.workspace");
$("btn-view-board").onclick = () => executeCommand("view.board");
$("btn-view-topology").onclick = () => executeCommand("view.topology");
$("btn-picker").onclick = () => openPicker("all");
$("btn-spawn").onclick = () => openSpawnSheet();
$("btn-help").onclick = () => openHelpSheet();
for (const btn of document.querySelectorAll(".rail-mode-btn")) {
  btn.addEventListener("click", () => setRailMode(btn.dataset.railMode));
}
$("rail-filter").addEventListener("input", (e) => {
  state.filterText = e.target.value;
  renderRail();
});
$("picker-input").addEventListener("input", filterPicker);
$("picker-backdrop").addEventListener("click", (e) => {
  if (e.target === $("picker-backdrop")) closePicker();
});
$("sheet-backdrop").addEventListener("click", (e) => {
  if (e.target === $("sheet-backdrop")) closeSheet();
});
$("strength").addEventListener("change", () => void loadGraphDrawing());
$("folder").addEventListener("change", () => void loadGraphDrawing());
$("cluster-mode").addEventListener("change", () => void loadGraphDrawing());
$("graph").addEventListener("click", (e) => {
  const node = e.target.closest?.(".node");
  if (!node) return;
  if (node.dataset.session) openTarget({ type: "session", id: node.dataset.session, scope: "live" });
  else if (node.dataset.object) openTarget({ type: "object", id: node.dataset.object, scope: "live" });
});
addEventListener("hashchange", () => {
  if (!location.hash.startsWith("#token=")) adoptLocationHash();
});

signInFromHash().then(async () => {
  adoptLocationHash();
  await Promise.all([loadConfig(), loadGraph()]);
  const events = new EventSource("/api/events");
  events.addEventListener("version", (event) => {
    if (Number(event.data) !== state.graph?.version) void loadGraph();
  });
  events.addEventListener("links", (event) => {
    const list = JSON.parse(event.data);
    state.links = new Map(list.map((entry) => [entry.session, entry]));
    for (const [sid] of state.partials) {
      if (
        state.links.get(sid)?.working !== true &&
        !state.acp.sessions.some((s) => s.session === sid && s.working)
      ) {
        state.partials.delete(sid);
      }
    }
    render();
  });
  events.addEventListener("acp", (event) => {
    state.acp = JSON.parse(event.data);
    render();
  });
  events.addEventListener("partial", (event) => {
    const p = JSON.parse(event.data);
    if (p.text) state.partials.set(p.session, p.text);
    else state.partials.delete(p.session);
    const t = currentTarget();
    if (t?.type === "session" && t.id === p.session) {
      const body = $("slot-0")?.querySelector(":scope > .slot-body");
      const sess = scopeData(t.scope)?.sessions.find((s) => s.id === p.session);
      if (body && sess) drawPanePartial(body, sess);
    }
  });
});

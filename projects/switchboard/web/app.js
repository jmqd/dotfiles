"use strict";

// Every string from the server is inserted as text, never as markup. The sole
// exception is `/graph.svg`, which the server escapes and DOMParser validates.
// Every consequential control, curation and host action routes through the daemon.

const LINKS = {
  mentioned: { tag: "mentioned", heading: "Mentioned in output" },
  viewed: { tag: "viewed", heading: "Viewed by session" },
  pasted: { tag: "pasted", heading: "Pasted by you" },
  acted: { tag: "modified", heading: "Modified by session" },
  branch: { tag: "branch PR", heading: "Pull request for session branch" },
  created: { tag: "created", heading: "Created by session" },
  pinned: { tag: "pinned", heading: "Pinned to session" },
};
const ORDER = Object.keys(LINKS);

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

const REVIEW_DECISION_LABELS = {
  approved: { text: "approved", tone: "ok" },
  changesRequested: { text: "changes requested", tone: "bad" },
  reviewRequired: { text: "review required", tone: "warn" },
};

function formatReviewDecision(decision) {
  if (!decision) return null;
  return REVIEW_DECISION_LABELS[decision] ?? { text: decision, tone: "" };
}

function formatCi(ciState) {
  if (!ciState) return null;
  return { text: `CI ${ciState}`, tone: ciState === "failure" ? "bad" : ciState === "success" ? "ok" : "warn" };
}

/** What each kind of inbox item is called in a word, and its tone. */
const INBOX_BADGES = {
  permission: ["perm", "warn"],
  agentWaiting: ["waiting", "warn"],
  criticalOverlap: ["overlap", "bad"],
  prAttention: ["PR", "bad"],
  watchFired: ["watch", "ok"],
  turnUnread: ["unread", ""],
  reviewDue: ["to read", "ok"],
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
  "entity.act": "Actions for focused item",
  "entity.openExternal": "Open URL / editor via daemon",
  "section.toggle": "Fold / unfold section",
  "sidebar.filter": "Filter current sidebar",
  "sidebar.inbox": "Triage Inbox sidebar",
  "sidebar.sessions": "Sessions sidebar",
  "sidebar.workstreams": "Sessions grouped by workstream",
  "sidebar.prs": "My Pull Requests sidebar",
  "sidebar.reviews": "Local reviews and PRs awaiting your review",
  "sidebar.objects": "Objects (Slack, Issues, Worktrees, Artifacts)",
  "sidebar.watches": "Watches sidebar",
  "sidebar.overlaps": "Overlaps in Triage Inbox",
  "inbox.snooze": "Snooze inbox item until state changes",
  "mode.insert": "Reply in composer",
  "mode.steer": "Steer active turn",
  "mode.leader": "Open leader key menu",
  "hover.toggle": "Toggle detail card",
  "mark.toggle": "Mark / unmark session",
  "mark.clear": "Clear marks",
  "picker.all": "Jump to any item",
  "picker.sessions": "Jump to session",
  "picker.objects": "Jump to PR / issue / Slack",
  "orchestrator.prompt": "Open Switchboard Orchestrator",
  "slot.alternate": "Switch to previous item",
  "view.home": "Home search",
  "view.projects": "Projects overview",
  "view.workspace": "Main workspace pane",
  "view.topology": "Object graph",
  "group.consolidate": "Consolidate overlapping sessions",
  "entity.link": "Link focused item to another item or URL",
  "group.pin": "Pin PR or URL to session",
  "group.muteOverlap": "Mute intentional overlap",
  "workstream.new": "Create or edit workstream",
  "acp.spawn": "New session",
  "acp.spawnWorktree": "New sibling worktree + ACP session",
  "acp.fork": "Fork session via ACP",
  "acp.resume": "Connect session via ACP",
  "acp.abort": "Stop active turn",
  "watch.add": "Schedule event watch",
  "batch.prompt": "Prompt all marked sessions",
  "batch.moveWorkstream": "Move marked sessions to stream",
  "batch.closeAcp": "Close marked ACP sessions",
  "review.open": "Review session commits via trueflow",
  "review.leverage": "Run model review for high-impact decisions",
  "review.leverageAgain": "Re-run model review on commits",
  "review.queue": "Next session waiting for review",
  "review.next": "Next block in review",
  "review.prev": "Previous block in review",
  "review.approve": "Approve block or decision / Inbox allow",
  "review.reject": "Reject block or decision / Inbox seen",
  "review.comment": "Comment on block or decision",
  "review.edit": "Open block or decision in editor",
  "help.toggle": "Keyboard shortcuts",
};

const LEADER_GROUPS = {
  g: { title: "Graph & Streams", hint: "Link nodes, consolidate, streams" },
  a: { title: "Agent & Worktree", hint: "Spawn ACP, sibling worktree, fork" },
  m: { title: "Marked Batch", hint: "Batch prompt, move stream, close" },
  v: { title: "Views", hint: "Home, Projects, Workspace, Graph" },
  s: { title: "Sessions", hint: "List, new session, review, review queue" },
};

const SLOT_TABS = [
  ["chat", "Chat", null],
  ["details", "Details", "Summary, relationship graph, IDs, uncommitted paths & linked objects"],
  ["review", "Review", "Review local session commits (SPC s r)"],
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
    gg: "nav.top", G: "nav.bottom", Enter: "entity.open", ".": "entity.act", Tab: "section.toggle",
    i: "mode.insert", I: "mode.steer", K: "hover.toggle",
    o: "entity.openExternal", gx: "entity.openExternal",
    m: "mark.toggle", u: "mark.clear", z: "inbox.snooze", "/": "sidebar.filter", "?": "help.toggle",
    n: "review.next", p: "review.prev", a: "review.approve", x: "review.reject",
    c: "review.comment", e: "review.edit",
    " ": "mode.leader",
  },
  leader: {
    " ": "picker.all",
    "`": "orchestrator.prompt",
    ".": "entity.act",
    n: "sidebar.inbox",
    p: "sidebar.prs",
    r: "sidebar.reviews",
    o: "sidebar.objects",
    w: "sidebar.workstreams",
    t: "sidebar.watches",
    Tab: "slot.alternate",
    "g c": "group.consolidate",
    "g l": "entity.link",
    "g m": "group.muteOverlap",
    "g w": "workstream.new",
    "a n": "acp.spawn",
    "a w": "acp.spawnWorktree",
    "a f": "acp.fork",
    "a x": "acp.abort",
    "s s": "sidebar.sessions",
    "s n": "acp.spawn",
    "s r": "review.open",
    "s l": "review.leverage",
    "s L": "review.leverageAgain",
    "s q": "review.queue",
    "t w": "watch.add",
    "m p": "batch.prompt",
    "m w": "batch.moveWorkstream",
    "m x": "batch.closeAcp",
    "v h": "view.home",
    "v p": "view.projects",
    "v m": "view.workspace",
    "v g": "view.topology",
    "?": "help.toggle",
  },
};

const state = {
  graph: null,
  history: null,
  historyLoading: false,
  historyError: null,
  graphLoadSeq: 0,
  keymap: DEFAULT_KEYMAP,
  transforms: [],
  pipelines: [
    { id: "default", name: "Context + Clarify", steps: ["expert", "tighten"] },
    { id: "safe-dispatch", name: "Context + Collision Guard", steps: ["expert", "collision-guard", "tighten"] },
    { id: "tight", name: "Clarify Only", steps: ["tighten"] },
  ],
  mode: "normal", // "normal" | "insert" | "steer" | "leader" | "picker" | "sheet"
  chord: "",
  // The chord has run its own command and only waits for a key that goes on
  // from it: any other key is an ordinary one.
  chordRan: false,
  // The harnesses a session can be started on, as the daemon reports them:
  // each with the command that starts it, and why that cannot run if so.
  harnesses: ["omp", "claude", "gemini", "agy"].map((harness) => ({ harness, program: null, missing: null })),
  view: "home", // "home" | "projects" | "workspace" | "topology"
  // The home finder: what is typed, the scopes it is narrowed to (a
  // category or the neighborhood of a node, innermost last), the hits
  // ranked for them, and which hit is selected.
  home: { query: "", scopes: [], hits: [], index: 0 },
  projectModel: null,
  /** Where a plan for a repository the user does not own is written. */
  plansDir: "",
  activeProjectId: null,
  projectsPhase: "all", // "all" | "needsYou" | "readyToShip" | "stalled" | "likelyDone" | "inFlight"
  projectsFilter: "",
  projectPointId: null,
  projectsRefreshing: false,
  catchUpCollapsed: false,
  graphMode: "focus", // "focus" | "global"
  graphDepth: 2,
  graphIncludeMentioned: false,
  railMode: "sessions", // "inbox" | "sessions" | "prs" | "reviews" | "objects" | "watches"
  // Where the Watches list's Done goes back to.
  railModeBeforeWatches: "sessions",
  sessionsGrouped: false,
  prsFilter: "mine", // "mine" | "all"
  objectsFilter: "all", // "all" | "slackThread" | "issue" | "worktree" | "artifact" | "commit" | "link"
  focusPane: "rail", // "rail" | "stage"
  slot: { target: null, tab: "chat" }, // tab: "chat" | "details" | "review"
  lastTarget: null,
  navStack: [],
  pointKey: null,
  railItems: [],
  folded: new Set(["sec:history", "sec:superseded"]),
  marked: new Set(),
  filterText: "",
  railFilters: new Map(),
  links: new Map(), // sessionId -> LinkView
  acp: { sessions: [], permissions: [] },
  acpLoaded: false,
  partials: new Map(), // sessionId -> string
  entities: new Map(), // uri -> Entity record
  refObjects: new Map(), // "owner/repo#num" (lowercase) -> objectId
  hoverPinned: false,
  hoverUri: null,
  pickerAll: [],
  pickerItems: [],
  orchestrator: {
    open: false,
    mode: "bar", // "bar" | "drawer"
    status: null,
    conversation: { turns: [], earlier: null },
    convSessionId: null,
    loading: false,
    sending: false,
    error: null,
    context: null,
    contextExcluded: new Set(),
    draft: "",
    returnFocus: null,
    diagramHover: null,
    lastRunning: false,
  },
  pickerIndex: 0,
  pickerBadge: "JUMP",
  sheetTag: null,
  configLoaded: false,
  unauth: false,
  offline: false,
  stageWidth: 0,
  clockMinute: Math.floor(Date.now() / 60000),
};

const FULL_ENTRIES_MAX = 32;
/** Total characters `fullEntries` holds: one full entry can run to megabytes. */
const FULL_ENTRIES_CHARS_MAX = 8_000_000;
/** Turns a conversation pane keeps as live refreshes append. */
const PANE_TURNS_MAX = 200;
/** Turns a conversation pane keeps once the user paged back in it. */
const PANE_TURNS_PAGED_MAX = 1000;
const ENTITY_CACHE_MAX = 32;
const SIGHTING_CACHE_MAX = 64;
const SESSION_STATE_MAX = 128;
const UNFOLDED_TOOLS_MAX = 512;

function cacheGet(map, key) {
  if (!map.has(key)) return undefined;
  const value = map.get(key);
  map.delete(key);
  map.set(key, value);
  return value;
}

function cacheSet(map, key, value, max) {
  if (map.has(key)) map.delete(key);
  map.set(key, value);
  while (map.size > max) {
    map.delete(map.keys().next().value);
  }
}

function boundedAdd(set, key, max) {
  if (set.has(key)) set.delete(key);
  set.add(key);
  while (set.size > max) {
    set.delete(set.values().next().value);
  }
}

let paneChat = null;
let paneEntityAbort = null;
const partialNode = document.createElement("div");
partialNode.className = "turn assistant partial";
let partialRafId = 0;
let partialThrottleTimer = null;
let partialDrawnSig = null;
let partialDrawnSession = null;
let partialDrawnText = "";
let partialDrawnAt = 0;
const unfoldedTools = new Set();
const fullEntries = new Map(); // `${scope}:${sessionId}:${entryId}` -> string (bounded LRU)
let fullEntriesVersion = 0;
const worktreeDiffCache = new Map(); // wtId -> { stamp, diff }
const artifactDetailCache = new Map(); // artId -> { stamp, detail }
const objectDetailCache = new Map(); // `${scope}:${id}` -> { stamp, detail }
const sightingCache = new Map(); // `${scope}:${objId}:${index}:${entryId}` -> { entry, full }
const drafts = new Map();
const transformHistory = new Map(); // sessionId -> { original, transformed, steps }
const deliveryModes = new Map(); // sessionId -> "followUp" | "steer"
const attempts = new Map(); // sessionId -> { text, id }
const warmingSessions = new Map(); // sessionId -> Promise
const composerSendBusy = new Set(); // sessionId
const composerTransformBusy = new Set(); // sessionId
const composerPasteBusy = new Set(); // sessionId
let dismissedLeaseError = null;

/** The text box of each reply form on the page. */
const composerBoxes = new WeakMap();

/** The reply form whose box holds session `sessionId`'s draft, or null when none is shown. */
function shownComposer(sessionId) {
  return (
    [...document.querySelectorAll(".composer")].find(
      (form) => composerBoxes.get(form)?.input.dataset.sessionId === sessionId,
    ) ?? null
  );
}

/** Puts `text` in a session's reply box, whether the box is shown or not,
 * after anything already typed there. */
function draftInto(sessionId, text, sep = "\n\n") {
  const form = shownComposer(sessionId);
  const box = form && composerBoxes.get(form);
  const held = (box ? box.value() : drafts.get(sessionId)) ?? "";
  const next = held.includes(text)
    ? held
    : held.trim()
      ? `${held}${held.endsWith(" ") || held.endsWith("\n") ? "" : sep}${text}`
      : text;
  if (next) cacheSet(drafts, sessionId, next, SESSION_STATE_MAX);
  else drafts.delete(sessionId);
  if (box) {
    box.set(next);
    drawComposerAids(form);
  }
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

/** Says that a load failed, with a button that tries it again. */
function loadFailedNode(text, retry) {
  return el(
    "div",
    { class: "load-failed", role: "alert" },
    el("span", {}, text),
    el("button", { type: "button", class: "btn", onclick: retry }, "Retry"),
  );
}

/**
 * A text box of this page: every place where something is typed is one
 * (web/textbox.js has the keys they share). Typing in a box is the page's
 * INSERT mode, or the mode `options.mode()` names, unless the box stands
 * in a dialog, which is a mode of its own.
 */
function textBox(options) {
  const modal = () => state.mode === "picker" || state.mode === "sheet";
  return createTextBox({
    ...options,
    // A sheet's Esc closes it, which would take what was typed with it.
    keeps: () => state.mode === "sheet",
    onFocus: () => {
      if (!modal()) setMode(options.mode?.() ?? "insert");
      options.onFocus?.();
    },
    onBlur: () => {
      if (!modal()) setMode("normal");
      options.onBlur?.();
    },
  });
}

const plural = (count, noun) => `${count} ${noun}${count === 1 ? "" : "s"}`;
/** "`shown` of `total`" when a list holds only part of what it counts. */
const countShown = (shown, total) => (shown < total ? `${shown} of ${total}` : String(shown));

function ago(millis) {
  const minutes = Math.max(0, Math.round((Date.now() - millis) / 60000));
  if (minutes < 1) return "now";
  if (minutes < 60) return `${minutes}m`;
  if (minutes < 60 * 48) return `${Math.round(minutes / 60)}h`;
  return `${Math.round(minutes / 1440)}d`;
}

/** An absolute time as "Dec 6, 5:43 PM", with the year only when it is not this one. */
function when(iso) {
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return String(iso);
  return date.toLocaleString(undefined, {
    month: "short",
    day: "numeric",
    year: date.getFullYear() === new Date().getFullYear() ? undefined : "numeric",
    hour: "numeric",
    minute: "2-digit",
  });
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
    // The pill names a pull request the session is about, not one it came by.
    const prEdge = session.objects?.find((e) => {
      const obj = objectsById.get(e.object);
      return e.main && obj && (obj.kind === "pullRequest" || obj.kind === "issueOrPullRequest");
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
      // `code` names a refusal the caller may answer, such as `terminalOnly`.
      return { ok: false, error: data.error, code: data.code };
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
  showNotice(msg, msg, { error: true, ttl: 4500 });
}

function notifyInfo(msg) {
  showNotice(msg, msg, { error: false, ttl: 4000 });
}

// #notice holds one notice per key (the connection, the lease query, each
// error text), so a new message replaces only its own kind and never wipes
// out an unrelated one.
const noticeTimers = new Map();

function showNotice(key, msg, { error = false, ttl = 0 } = {}) {
  const box = $("notice");
  let item = [...box.children].find((n) => n.dataset.notice === key);
  if (!item) {
    item = el("div", { "data-notice": key });
    box.append(item);
  }
  // An unchanged alert is left alone: redrawing it would announce it again
  // on every graph update.
  if (item.firstElementChild?.textContent !== msg || item.classList.contains("is-error") !== error) {
    item.className = error ? "notice-item is-error" : "notice-item";
    item.setAttribute("role", error ? "alert" : "status");
    fill(
      item,
      el("span", { class: "grow" }, msg),
      el(
        "button",
        {
          type: "button",
          class: "notice-close",
          title: "Dismiss",
          "aria-label": "Dismiss",
          onclick: () => {
            if (key === "lease") dismissedLeaseError = state.graph?.leaseError ?? msg;
            clearNotice(key);
          },
        },
        "×",
      ),
    );
  }
  box.hidden = false;
  clearTimeout(noticeTimers.get(key));
  noticeTimers.delete(key);
  if (ttl > 0) noticeTimers.set(key, setTimeout(() => clearNotice(key), ttl));
}

function clearNotice(key) {
  const box = $("notice");
  clearTimeout(noticeTimers.get(key));
  noticeTimers.delete(key);
  [...box.children].find((n) => n.dataset.notice === key)?.remove();
  box.hidden = box.children.length === 0;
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

const URL_TEXT_MAX = 60;

/** Text for a bare URL: long ones (search redirects, signed links) shrink to their host; the link title keeps the whole URL. */
function urlText(url) {
  if (url.length <= URL_TEXT_MAX) return url;
  const host = url.startsWith("https://") ? url.slice(8).split(/[/?#]/)[0] : "";
  return host ? `${host}/…` : `${url.slice(0, URL_TEXT_MAX - 1)}…`;
}

/** Linkifies https/slack URLs, owner/repo#N shorthand, and /abs/path:line in text (see `linkTokens`). */
function linkifyText(text) {
  if (!text) return [""];
  return linkTokens(text).map((token) => {
    switch (token.type) {
      case "text":
        return token.text;
      case "url":
        return externalLink(token.url, urlText(token.url));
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
  const ghUrl = `https://github.com/${ref.replace("#", "/issues/")}`;
  return el(
    "button",
    {
      type: "button",
      class: "inline-link",
      onclick: (e) => {
        e.stopPropagation();
        const knownId = state.refObjects.get(lower);
        if (knownId) openTarget({ type: "object", id: knownId, scope: "live" });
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
    { class: "md-code" },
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

/** DOM for inline content, flat; plain text is linkified unless inside a link, and newlines become line breaks. */
function mdInlineNodes(content, inLink = false) {
  return content.flatMap((node) => {
    switch (node.type) {
      case "text":
        return node.text.split("\n").flatMap((line, index) => {
          const bits = inLink ? [line] : linkifyText(line);
          return index > 0 ? [el("br", {}), ...bits] : bits;
        });
      case "code":
        return el("code", {}, inLink ? node.text : linkifyText(node.text));
      case "em":
      case "strong":
      case "del":
        return el(node.type, {}, mdInlineNodes(node.children, inLink));
      case "link": {
        const [only] = node.children;
        const bare = node.children.length === 1 && only.type === "text" && only.text === node.url;
        return mdLink(node.url, bare ? urlText(node.url) : mdInlineNodes(node.children, true));
      }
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
  state.refObjects.clear();
  const graph = state.graph;
  if (!graph) return;
  for (const obj of graph.objects) {
    state.entities.set(`object:${obj.id}`, { kind: "object", scope: "live", data: obj });
    if (obj.url) {
      const m = /\/([^/\s]+\/[^/\s]+)\/(?:pull|issues)\/(\d+)(?:$|[/?#])/.exec(obj.url);
      if (m) state.refObjects.set(`${m[1].toLowerCase()}#${m[2]}`, obj.id);
    }
    if (obj.repository) {
      const lm = /^#(\d+)(?:\D|$)/.exec(obj.label ?? "");
      if (lm) {
        const key = `${obj.repository.toLowerCase()}#${lm[1]}`;
        if (!state.refObjects.has(key)) state.refObjects.set(key, obj.id);
      }
    }
    const direct = /^([^/\s#]+\/[^/\s#]+)#(\d+)(?:\D|$)/.exec(obj.label ?? "");
    if (direct) {
      const key = `${direct[1].toLowerCase()}#${direct[2]}`;
      if (!state.refObjects.has(key)) state.refObjects.set(key, obj.id);
    }
  }
  for (const s of graph.sessions) {
    state.entities.set(`session:${s.id}`, { kind: "session", scope: "live", data: s });
  }
  for (const ws of graph.workstreams ?? []) {
    state.entities.set(`workstream:${ws.id}`, { kind: "workstream", scope: "live", data: ws });
  }
  for (const p of graph.projects ?? []) {
    state.entities.set(`project:${p.id}`, { kind: "project", scope: "live", data: p });
  }
  for (const ov of graph.overlaps ?? []) {
    const key = `overlap:${overlapId(ov)}`;
    state.entities.set(key, { kind: "overlap", scope: "live", data: ov });
  }
  for (const wt of graph.worktrees ?? []) {
    state.entities.set(`worktree:${wt.id}`, { kind: "worktree", scope: "live", data: wt });
  }
  for (const art of graph.artifacts ?? []) {
    state.entities.set(`artifact:${art.id}`, { kind: "artifact", scope: "live", data: art });
  }
  for (const w of graph.watches ?? []) {
    state.entities.set(`watch:${w.id}`, { kind: "watch", scope: "live", data: w });
  }
  for (const it of graph.inbox ?? []) {
    state.entities.set(`inbox:${it.key}`, { kind: "inbox", scope: "live", data: it });
  }
  for (const perm of currentPermissions()) {
    state.entities.set(`perm:${perm.requestId}`, { kind: "perm", scope: "live", data: perm });
  }
  if (state.history) {
    for (const obj of state.history.objects ?? []) {
      if (!state.entities.has(`object:${obj.id}`)) {
        state.entities.set(`object:${obj.id}`, { kind: "object", scope: "history", data: obj });
      }
    }
    for (const s of state.history.sessions ?? []) {
      state.entities.set(`history:${s.id}`, { kind: "session", scope: "history", data: s });
    }
  }
}

function currentPermissions() {
  if (state.acpLoaded) return state.acp?.permissions ?? [];
  return state.graph?.pendingPermissions ?? [];
}

// --- Selection, Focus Ring & Breadcrumb Navigation History ---

function defaultTarget() {
  const active = state.graph?.sessions.find((s) => !s.supersededBy) ?? state.graph?.sessions[0];
  if (active) return { type: "session", id: active.id, scope: "live" };
  const pr = state.graph?.objects.find((o) => o.kind === "pullRequest");
  return pr ? { type: "object", id: pr.id, scope: "live" } : null;
}

function currentTarget() {
  return state.slot.target ?? defaultTarget();
}

function sameTarget(a, b) {
  return Boolean(a && b && a.type === b.type && a.id === b.id && (a.scope ?? "live") === (b.scope ?? "live"));
}

function targetLabel(target) {
  if (!target) return "";
  const data = scopeData(target.scope ?? "live") ?? state.graph;
  if (target.type === "session") {
    return data?.sessions.find((s) => s.id === target.id)?.title ?? target.id;
  }
  if (target.type === "object") {
    return data?.objects.find((o) => o.id === target.id)?.label ?? target.id;
  }
  if (target.type === "worktree") {
    return data?.worktrees?.find((w) => w.id === target.id)?.folder ?? target.id;
  }
  if (target.type === "artifact") {
    return data?.artifacts?.find((a) => a.id === target.id)?.title ?? target.id;
  }
  if (target.type === "workstream") {
    return data?.workstreams?.find((w) => w.id === target.id)?.name ?? target.id;
  }
  if (target.type === "project") {
    return data?.projects?.find((p) => p.id === target.id)?.name ?? target.id;
  }
  if (target.type === "overlap") {
    const ov = data?.overlaps?.find((o) => overlapId(o) === target.id);
    if (!ov) return "Overlap";
    return ov.sessions.map((id) => data.sessions.find((s) => s.id === id)?.title ?? id).join(" ↔ ");
  }
  return target.id;
}

function openTarget(target, opts = {}) {
  if (!target) return;
  const normalized = { type: target.type, id: target.id, scope: target.scope ?? "live" };
  const prev = currentTarget();
  if (prev && !sameTarget(prev, normalized)) {
    state.lastTarget = prev;
    if (!opts.fromHistory) {
      const top = state.navStack[state.navStack.length - 1];
      if (!sameTarget(top, prev)) {
        state.navStack.push(prev);
        if (state.navStack.length > 20) state.navStack.shift();
      }
    }
  }
  state.slot.target = normalized;
  if (normalized.type === "project") {
    state.activeProjectId = normalized.id;
    const hash = `#project=${encodeURIComponent(normalized.id)}`;
    if (location.hash !== hash) history.replaceState(null, "", hash);
    if (!opts.keepView) state.view = "projects";
    render();
    return;
  }
  const hash = `#${normalized.type}=${encodeURIComponent(normalized.id)}${normalized.scope === "history" ? "&history" : ""}`;
  if (location.hash !== hash) history.replaceState(null, "", hash);
  if (!opts.keepView && state.view !== "workspace") state.view = "workspace";
  render();
}

function goBackTarget() {
  while (state.navStack.length > 0) {
    const prev = state.navStack.pop();
    if (prev && !sameTarget(prev, currentTarget())) {
      openTarget(prev, { fromHistory: true });
      return true;
    }
  }
  if (state.lastTarget && !sameTarget(state.lastTarget, currentTarget())) {
    openTarget(state.lastTarget, { fromHistory: true });
    return true;
  }
  return false;
}

function entityUriOf(target) {
  if (!target) return null;
  if (target.type === "session") {
    return `${target.scope === "history" ? "history" : "session"}:${target.id}`;
  }
  return `${target.type}:${target.id}`;
}

function navStackSig() {
  return state.navStack.slice(-4).map((c) => `${c.type}:${c.scope ?? "live"}:${c.id}:${targetLabel(c)}`);
}

function renderBreadcrumbs(target) {
  const recent = state.navStack.slice(-4);
  if (recent.length === 0) return null;
  const nodes = [
    el(
      "button",
      {
        type: "button",
        class: "crumb-btn",
        title: "Back (SPC Tab)",
        onclick: () => goBackTarget(),
      },
      "← Back",
    ),
  ];
  for (let i = 0; i < recent.length; i += 1) {
    const crumb = recent[i];
    const stackIdx = state.navStack.length - recent.length + i;
    nodes.push(el("span", { class: "crumb-sep" }, "›"));
    nodes.push(
      el(
        "button",
        {
          type: "button",
          class: "crumb-btn",
          title: targetLabel(crumb),
          onclick: () => {
            state.navStack.splice(stackIdx);
            openTarget(crumb, { fromHistory: true });
          },
        },
        targetLabel(crumb),
      ),
    );
  }
  nodes.push(el("span", { class: "crumb-sep" }, "›"));
  nodes.push(el("span", { class: "crumb-btn is-current" }, targetLabel(target)));
  return el("div", { class: "breadcrumbs", "aria-label": "Navigation trail" }, nodes);
}

function setFocusPane(pane) {
  if (pane !== "rail" && pane !== "stage") return;
  state.focusPane = pane;
  $("rail")?.classList.toggle("is-pane-focused", pane === "rail");
  $("stage")?.classList.toggle("is-pane-focused", pane === "stage");
}

function setRailMode(mode, opts = {}) {
  if (!["inbox", "sessions", "prs", "reviews", "objects", "watches"].includes(mode)) return;
  // Save & restore per-tab filter text so switching tabs never leaves stale hidden lists.
  state.railFilters.set(state.railMode, state.filterText);
  if (mode === "watches" && state.railMode !== "watches") state.railModeBeforeWatches = state.railMode;
  state.railMode = mode;
  if (typeof opts.sessionsGrouped === "boolean") state.sessionsGrouped = opts.sessionsGrouped;
  state.filterText = state.railFilters.get(mode) ?? "";
  if (typeof railFilterBox !== "undefined" && railFilterBox) {
    railFilterBox.set(state.filterText);
  }
  state.pointKey = null;
  setFocusPane("rail");
  render();
  $("rail-list").focus();
}

function setMode(next, chord = "", ran = false) {
  state.mode = next;
  state.chord = chord;
  state.chordRan = ran;
  $("which-key").hidden = next !== "leader";
  if (next === "leader") {
    cancelHoverCard();
    renderWhichKey(chord);
  }
  updateModeBar();
}

function liveObjectSessionCounts(graph) {
  const counts = new Map();
  for (const s of graph.sessions ?? []) {
    if (s.supersededBy) continue;
    for (const e of s.objects) {
      if (ORDER.indexOf(e.kind) >= ORDER.indexOf("viewed")) {
        counts.set(e.object, (counts.get(e.object) ?? 0) + 1);
      }
    }
  }
  return counts;
}

function filterMyPrs(graph, sessionCounts = liveObjectSessionCounts(graph)) {
  const anyAuthored = (graph.objects ?? []).some((x) => x.authored);
  return (graph.objects ?? []).filter((o) => {
    if (o.kind !== "pullRequest" && o.kind !== "issueOrPullRequest") return false;
    return (
      o.authored ||
      (!o.reviewRequested && (sessionCounts.get(o.id) ?? 0) > 0) ||
      (!o.reviewRequested && !anyAuthored)
    );
  });
}

function filterReviewPrs(graph) {
  return (graph.objects ?? []).filter(
    (o) =>
      o.kind === "pullRequest" &&
      o.reviewRequested &&
      (o.state === "open" || o.state === "draft"),
  );
}

function countOtherObjects(graph) {
  return (
    (graph.objects ?? []).filter((o) => o.kind !== "pullRequest").length +
    (graph.worktrees?.length ?? 0) +
    (graph.artifacts?.length ?? 0)
  );
}

/** How many live sessions wait on you: for a reply, or to grant a permission. */
function countSessionsWaitingOnYou(graph) {
  return new Set([
    ...graph.sessions.filter((s) => !s.supersededBy && s.activity === "waitingOnUser").map((s) => s.id),
    ...currentPermissions().map((p) => p.session),
  ]).size;
}

function updateModeBar() {
  const pill = $("mode-pill");
  const labels = {
    normal: state.chord ? `NORMAL ${state.chord}` : "NORMAL",
    insert: "INSERT",
    steer: "STEER",
    leader: state.chord ? `SPC ${state.chord}` : "SPC …",
    picker: state.pickerBadge ?? "JUMP",
    sheet: "DIALOG",
  };
  pill.textContent = labels[state.mode] ?? "NORMAL";
  pill.className = `mode-pill mode-${state.mode}`;
  const markPill = $("mark-pill");
  markPill.hidden = state.marked.size === 0;
  markPill.textContent = `${state.marked.size} marked`;
  $("btn-view-projects")?.setAttribute("aria-pressed", String(state.view === "projects"));
  $("btn-view-workspace").setAttribute("aria-pressed", String(state.view === "workspace"));
  $("btn-view-topology").setAttribute("aria-pressed", String(state.view === "topology"));
  $("rail")?.classList.toggle("is-pane-focused", state.focusPane === "rail");
  $("stage")?.classList.toggle("is-pane-focused", state.focusPane === "stage");

  for (const btn of document.querySelectorAll(".rail-mode-btn")) {
    const on = btn.dataset.railMode === state.railMode;
    btn.classList.toggle("is-active", on);
    btn.setAttribute("aria-selected", String(on));
    // Watches has no tab of its own until it is open; SPC t opens it.
    if (btn.dataset.railMode === "watches") btn.hidden = !on;
  }
}

function updateModeBarCounts() {
  const graph = state.graph;
  if (!graph) return;
  const activeSessions = graph.sessions.filter((s) => !s.supersededBy);
  const waiting = countSessionsWaitingOnYou(graph);
  const inboxCount = (graph.inbox ?? []).length;
  const myPrs = filterMyPrs(graph);
  const prWarn = myPrs.some(
    (o) =>
      (o.state === "open" || o.state === "draft") &&
      (o.ciState === "failure" || o.reviewDecision === "changesRequested" || o.unresolvedThreads > 0),
  );
  const reviewPrs = filterReviewPrs(graph);
  const otherObjectsCount = countOtherObjects(graph);

  const ci = $("count-inbox");
  if (ci) {
    ci.textContent = String(inboxCount);
    ci.title = plural(inboxCount, "inbox item");
    ci.classList.toggle("has-warn", inboxCount > 0);
  }
  const cs = $("count-sessions");
  if (cs) {
    cs.textContent = String(activeSessions.length);
    cs.title = `${plural(activeSessions.length, "live session")}${waiting > 0 ? `, ${waiting} waiting on you` : ""}`;
    cs.classList.toggle("has-warn", waiting > 0);
  }
  const cp = $("count-prs");
  if (cp) {
    cp.textContent = String(myPrs.length);
    cp.title = `${plural(myPrs.length, "pull request")} under Mine`;
    cp.classList.toggle("has-warn", prWarn);
  }
  // Sessions' work to read counts with the PRs that await a review.
  const queued = graph.reviewQueue?.length ?? 0;
  const toReview = queued + reviewPrs.length;
  const cr = $("count-reviews");
  if (cr) {
    cr.textContent = String(toReview);
    cr.title = `${plural(queued, "session")} with work to read + ${plural(reviewPrs.length, "PR")} awaiting your review`;
    cr.classList.toggle("has-warn", toReview > 0);
  }
  const co = $("count-objects");
  if (co) {
    co.textContent = String(otherObjectsCount);
    co.title = `${otherObjectsCount} Slack threads, issues, worktrees, docs and other non-PR objects`;
  }
  const cw = $("count-watches");
  if (cw) cw.textContent = String((graph.watches ?? []).length);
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

function prActionRank(o) {
  if (o.state === "merged") return 50;
  if (o.state === "closed") return 60;
  if (o.ciState === "failure") return 0;
  if (o.reviewDecision === "changesRequested") return 1;
  if (o.unresolvedThreads > 0) return 2;
  if (o.mergeState === "dirty") return 3;
  if (o.state === "draft") return 10;
  if (o.reviewDecision === "approved") return 15;
  return 5;
}

function renderRailSubbar() {
  const bar = $("rail-subbar");
  if (!bar) return;
  const pill = (label, active, onclick) =>
    el(
      "button",
      {
        type: "button",
        class: "sub-pill",
        "aria-pressed": String(active),
        onclick,
      },
      label,
    );

  if (state.railMode === "sessions") {
    const sig = `sessions:${state.sessionsGrouped}`;
    bar.hidden = false;
    if (bar.dataset.sig === sig) return;
    bar.dataset.sig = sig;
    fill(
      bar,
      pill("Flat", !state.sessionsGrouped, () => {
        state.sessionsGrouped = false;
        renderRail();
      }),
      pill("By Stream", state.sessionsGrouped, () => {
        state.sessionsGrouped = true;
        renderRail();
      }),
      state.sessionsGrouped &&
        el(
          "button",
          {
            type: "button",
            class: "sub-pill rail-subbar-end",
            onclick: () => openWorkstreamSheet(null),
          },
          "+ Stream",
        ),
    );
    return;
  }

  if (state.railMode === "prs") {
    bar.hidden = false;
    // The tab counts Mine; both counts show so it never reads as all PRs.
    const objects = state.graph?.objects ?? [];
    const mine = state.graph ? filterMyPrs(state.graph).length : 0;
    const all = objects.filter((o) => o.kind === "pullRequest" || o.kind === "issueOrPullRequest").length;
    const sig = `prs:${state.prsFilter}:${mine}:${all}`;
    if (bar.dataset.sig === sig) return;
    bar.dataset.sig = sig;
    fill(
      bar,
      pill(`Mine (${mine})`, state.prsFilter === "mine", () => {
        state.prsFilter = "mine";
        renderRail();
      }),
      pill(`All PRs (${all})`, state.prsFilter === "all", () => {
        state.prsFilter = "all";
        renderRail();
      }),
    );
    return;
  }

  if (state.railMode === "reviews") {
    bar.hidden = false;
    if (bar.dataset.sig === "reviews") return;
    bar.dataset.sig = "reviews";
    fill(
      bar,
      el("span", { class: "muted" }, "Sessions' work to read, then PRs awaiting your review"),
    );
    return;
  }

  if (state.railMode === "objects") {
    const sig = `objects:${state.objectsFilter}`;
    bar.hidden = false;
    if (bar.dataset.sig === sig) return;
    bar.dataset.sig = sig;
    const kinds = [
      ["all", "All"],
      ["slackThread", "Slack"],
      ["issue", "Issues"],
      ["worktree", "Worktrees"],
      ["artifact", "Artifacts"],
      ["commit", "Commits"],
    ];
    fill(
      bar,
      kinds.map(([k, lbl]) =>
        pill(lbl, state.objectsFilter === k, () => {
          state.objectsFilter = k;
          renderRail();
        }),
      ),
    );
    return;
  }

  if (state.railMode === "watches") {
    bar.hidden = false;
    if (bar.dataset.sig === "watches") return;
    bar.dataset.sig = "watches";
    fill(
      bar,
      el("strong", { class: "grow" }, "Watches & Reactions"),
      el("button", { type: "button", class: "sub-pill", onclick: () => openWatchSheet() }, "+ Watch"),
      el(
        "button",
        { type: "button", class: "sub-pill", onclick: () => setRailMode(state.railModeBeforeWatches) },
        "Done",
      ),
    );
    return;
  }

  bar.hidden = true;
  if (bar.dataset.sig === "hidden") return;
  bar.dataset.sig = "hidden";
  fill(bar);
}

function buildRailModel() {
  const graph = state.graph;
  if (!graph) return [];
  const objectsById = new Map(graph.objects.map((o) => [o.id, o]));
  const sessionsById = new Map(graph.sessions.map((s) => [s.id, s]));
  const items = [];

  // Precompute live session counts & matching local worktrees per object.
  const sessionCounts = liveObjectSessionCounts(graph);
  const prWorktree = new Map();
  for (const edge of graph.edges ?? []) {
    if (edge.kind === "checkedOutIn" && edge.from.startsWith("object:") && edge.to.startsWith("worktree:")) {
      prWorktree.set(edge.from.slice("object:".length), edge.to.slice("worktree:".length));
    }
  }

  if (state.railMode === "inbox") {
    for (const entry of graph.inbox ?? []) {
      const hay = `${entry.kind} ${entry.title} ${entry.detail ?? ""} ${entry.targetUri}`;
      if (!matchesTokens(hay)) continue;
      items.push({
        key: `inbox:${entry.key}`,
        uri: `inbox:${entry.key}`,
        kind: "inbox",
        entry,
      });
    }
    return items;
  }

  if (state.railMode === "watches") {
    for (const w of graph.watches ?? []) {
      const sess = sessionsById.get(w.targetSession);
      const hay = `${w.rawText} ${w.trigger.condition} ${w.trigger.subjectLabel ?? ""} ${w.status} ${sess?.title ?? w.targetSession}`;
      if (!matchesTokens(hay)) continue;
      items.push({
        key: `watch:${w.id}`,
        uri: `watch:${w.id}`,
        kind: "watch",
        watch: w,
        session: sess,
      });
    }
    const events = graph.watchEvents ?? [];
    if (events.length > 0) {
      const secKey = "sec:watch-events";
      const folded = state.folded.has(secKey);
      items.push({
        key: secKey,
        kind: "section",
        title: "Triggered Actions",
        count: events.length,
        folded,
      });
      if (!folded) {
        for (const ev of events) {
          if (!matchesTokens(`${ev.reason} ${ev.promptSent}`)) continue;
          items.push({
            key: `wev:${ev.id}`,
            uri: `session:${ev.deliveredSession ?? ev.targetSession}`,
            kind: "watchEvent",
            event: ev,
          });
        }
      }
    }
    return items;
  }

  if (state.railMode === "prs" || state.railMode === "reviews") {
    const isReviews = state.railMode === "reviews";
    const basePrs = isReviews
      ? filterReviewPrs(graph)
      : state.prsFilter === "mine"
        ? filterMyPrs(graph, sessionCounts)
        : graph.objects.filter((o) => o.kind === "pullRequest" || o.kind === "issueOrPullRequest");
    const prs = basePrs
      .filter((o) =>
        matchesTokens(
          `${o.label} ${o.repository ?? ""} ${o.headBranch ?? ""} ${o.baseBranch ?? ""} ${o.author ?? ""} ${o.state} ${o.ciState ?? ""} ${o.reviewDecision ?? ""}`,
        ),
      )
      .sort((a, b) => {
        const ar = prActionRank(a) - prActionRank(b);
        if (ar !== 0) return ar;
        const sc = (sessionCounts.get(b.id) ?? 0) - (sessionCounts.get(a.id) ?? 0);
        if (sc !== 0) return sc;
        return a.label.localeCompare(b.label);
      });

    if (isReviews) {
      // A session's work to read comes first: it is the reviewer's own to
      // clear, and in the order the daemon reads it in.
      const due = (graph.reviewQueue ?? []).flatMap((entry) => {
        const session = sessionsById.get(entry.session);
        const hay = session && `${session.title} ${session.folder} ${entry.branch ?? ""} ${queueWorkText(entry)}`;
        return session && matchesTokens(hay) ? [{ entry, session }] : [];
      });
      /** Heads a list; says whether the list under it is unfolded. */
      const section = (key, title, count) => {
        const folded = state.folded.has(key);
        items.push({ key, kind: "section", title, count, folded });
        return !folded;
      };
      if (due.length > 0 && section("sec:due", "Local reviews", due.length)) {
        for (const { entry, session } of due) {
          items.push({
            key: `due:${session.id}`,
            uri: `session:${session.id}`,
            kind: "session",
            scope: "live",
            session,
            objectsById,
            due: entry,
          });
        }
      }
      if (prs.length > 0 && !section("sec:review-prs", "PRs awaiting your review", prs.length)) return items;
    }
    for (const obj of prs) {
      items.push({
        key: `obj:${obj.id}`,
        uri: `object:${obj.id}`,
        kind: "object",
        object: obj,
        sessionCount: sessionCounts.get(obj.id) ?? 0,
        hasWorktree: prWorktree.has(obj.id),
      });
    }
    return items;
  }

  if (state.railMode === "sessions") {
    const activeLive = graph.sessions.filter(
      (s) => !s.supersededBy && matchesSessionFilter(s, objectsById),
    );
    const supersededLive = graph.sessions.filter(
      (s) => s.supersededBy && matchesSessionFilter(s, objectsById),
    );

    if (state.sessionsGrouped) {
      const projectsById = new Map((graph.projects ?? []).map((p) => [p.id, p]));
      const groupedIds = new Set();
      for (const ws of graph.workstreams ?? []) {
        const members = ws.sessions
          .map((id) => sessionsById.get(id))
          .filter((s) => s && !s.supersededBy && matchesSessionFilter(s, objectsById));
        for (const m of members) groupedIds.add(m.id);
        const wsMatches = matchesTokens(`${ws.name} ${ws.summary ?? ""}`);
        if (members.length === 0 && !wsMatches) continue;
        items.push({
          key: `ws:${ws.id}`,
          uri: `workstream:${ws.id}`,
          kind: "workstream",
          ws,
          project: ws.projectId ? (projectsById.get(ws.projectId) ?? null) : null,
          members,
          objectsById,
        });
        for (const s of members) {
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
      const solo = activeLive.filter((s) => !groupedIds.has(s.id));
      if (solo.length > 0) {
        const secKey = "sec:solo";
        const folded = state.folded.has(secKey);
        items.push({
          key: secKey,
          kind: "section",
          title: "Ungrouped",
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
    } else {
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

  if (state.railMode === "objects") {
    const f = state.objectsFilter;
    const kindRank = {
      slackThread: 0,
      issue: 1,
      commit: 2,
      link: 3,
      pullRequest: 4,
      issueOrPullRequest: 5,
    };
    if (f !== "worktree" && f !== "artifact") {
      const objs = [...graph.objects]
        .filter((o) => {
          if (f === "all") return o.kind !== "pullRequest";
          return o.kind === f;
        })
        .sort((a, b) => {
          const kr = (kindRank[a.kind] ?? 9) - (kindRank[b.kind] ?? 9);
          if (kr !== 0) return kr;
          const sc = (sessionCounts.get(b.id) ?? 0) - (sessionCounts.get(a.id) ?? 0);
          if (sc !== 0) return sc;
          return a.label.localeCompare(b.label);
        });
      for (const obj of objs) {
        const hay = `${obj.label} ${obj.kind} ${obj.repository ?? ""} ${obj.state} ${obj.headBranch ?? ""} ${obj.url ?? ""}`;
        if (!matchesTokens(hay)) continue;
        items.push({
          key: `obj:${obj.id}`,
          uri: `object:${obj.id}`,
          kind: "object",
          object: obj,
          sessionCount: sessionCounts.get(obj.id) ?? 0,
          hasWorktree: prWorktree.has(obj.id),
        });
      }
    }

    if (f === "all" || f === "worktree") {
      const worktrees = (graph.worktrees ?? []).filter((wt) =>
        matchesTokens(`${wt.folder} ${wt.path} ${wt.branch ?? ""} ${wt.repository ?? ""} ${(wt.modifiedFiles ?? []).join(" ")}`),
      );
      if (worktrees.length > 0) {
        const secKey = "sec:worktrees";
        const folded = f === "all" && state.folded.has(secKey);
        if (f === "all") {
          items.push({
            key: secKey,
            kind: "section",
            title: "Git Worktrees",
            count: worktrees.length,
            folded,
          });
        }
        if (!folded) {
          for (const wt of worktrees) {
            items.push({
              key: `wt:${wt.id}`,
              uri: `worktree:${wt.id}`,
              kind: "worktree",
              worktree: wt,
            });
          }
        }
      }
    }

    if (f === "all" || f === "artifact") {
      const artifacts = (graph.artifacts ?? []).filter((art) =>
        matchesTokens(`${art.title} ${art.kind} ${art.displayPath} ${art.path}`),
      );
      if (artifacts.length > 0) {
        const secKey = "sec:artifacts";
        const folded = f === "all" && state.folded.has(secKey);
        if (f === "all") {
          items.push({
            key: secKey,
            kind: "section",
            title: "Artifacts & Plans",
            count: artifacts.length,
            folded,
          });
        }
        if (!folded) {
          for (const art of artifacts) {
            items.push({
              key: `art:${art.id}`,
              uri: `artifact:${art.id}`,
              kind: "artifact",
              artifact: art,
            });
          }
        }
      }
    }
    return items;
  }

  return items;
}

function domId(prefix, key) {
  return `${prefix}-${Array.from(String(key), (ch) =>
    /[A-Za-z0-9_-]/.test(ch) ? ch : `_${ch.codePointAt(0).toString(16)}_`,
  ).join("")}`;
}

function renderRail() {
  renderRailSubbar();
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
          (active.type === "object" && it.kind === "object" && it.object.id === active.id) ||
          (active.type === "worktree" && it.kind === "worktree" && it.worktree.id === active.id) ||
          (active.type === "artifact" && it.kind === "artifact" && it.artifact.id === active.id) ||
          (active.type === "watch" && it.kind === "watch" && it.watch.id === active.id),
      );
    state.pointKey = match ? match.key : items[0].key;
  }

  if (items.length === 0) {
    container.removeAttribute("aria-activedescendant");
    const emptyMsg = {
      inbox: state.filterText ? "No matching inbox items." : "No items require attention.",
      sessions: state.filterText ? "No matching sessions." : "No open sessions.",
      prs: state.filterText ? "No matching pull requests." : "No pull requests indexed yet.",
      reviews: state.filterText ? "No matching reviews." : "No local commits or pull requests await review.",
      objects: state.filterText ? "No matching objects." : "No Slack threads, issues, worktrees, or artifacts indexed yet.",
      watches: state.filterText ? "No matching watches." : "No scheduled watches yet.",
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
  const activeItem = items.find((it) => it.key === state.pointKey) ?? items[0];
  if (activeItem) {
    container.setAttribute("aria-activedescendant", domId("rail-item", activeItem.key));
  } else {
    container.removeAttribute("aria-activedescendant");
  }
}

function patchRailNode(node, item, active) {
  node.id = domId("rail-item", item.key);
  node.dataset.key = item.key;
  if (item.uri) node.dataset.entity = item.uri;
  else delete node.dataset.entity;

  const isPoint = state.pointKey === item.key;
  if (item.kind === "section") {
    node.setAttribute("role", "button");
    node.setAttribute("aria-expanded", String(!item.folded));
    node.removeAttribute("aria-selected");
  } else {
    node.setAttribute("role", "option");
    node.setAttribute("aria-selected", String(isPoint));
    node.removeAttribute("aria-expanded");
  }

  if (item.kind === "inbox") {
    const entry = item.entry;
    node.className = ["rail-item", isPoint && "is-point"].filter(Boolean).join(" ");
    const kindBadge = INBOX_BADGES[entry.kind] ?? [entry.kind, ""];
    const sig = JSON.stringify([entry.key, entry.stateDigest, entry.title, entry.detail]);
    if (node.dataset.sig !== sig) {
      node.dataset.sig = sig;
      fill(
        node,
        el(
          "div",
          { class: "rail-row" },
          el("span", { class: `badge ${kindBadge[1]}` }, kindBadge[0]),
          el("span", { class: "rail-title inbox-title" }, entry.title),
        ),
        entry.detail && el("div", { class: "rail-summary" }, entry.detail),
        el(
          "div",
          { class: `rail-foot${entry.options?.length ? "" : " inbox-dismiss-only"}` },
          entry.options?.map((opt, idx) =>
            el(
              "button",
              {
                type: "button",
                class: `btn ${opt.kind.startsWith("allow") ? "ok" : "bad"}`,
                title: idx < 3 ? `Shortcut: ${idx + 1}` : null,
                onclick: (e) => {
                  e.stopPropagation();
                  void resolveInboxOption(entry, opt.optionId);
                },
              },
              idx < 3 ? `${idx + 1}:${opt.name}` : opt.name,
            ),
          ),
          el(
            "button",
            {
              type: "button",
              class: "btn inbox-dismiss",
              title: "Mark seen (x)",
              onclick: (e) => {
                e.stopPropagation();
                void markTriageItem(entry, "seen");
              },
            },
            "Seen (x)",
          ),
          el(
            "button",
            {
              type: "button",
              class: "btn inbox-dismiss",
              title: "Snooze until state changes (z)",
              onclick: (e) => {
                e.stopPropagation();
                void markTriageItem(entry, "snoozed");
              },
            },
            "Snooze (z)",
          ),
        ),
      );
      node.onclick = () => {
        state.pointKey = item.key;
        openInboxEntry(entry);
      };
    }
    return;
  }

  if (item.kind === "watch") {
    const w = item.watch;
    const isActive = active?.type === "watch" && active.id === w.id;
    node.className = ["rail-item", isActive && "is-active", isPoint && "is-point"]
      .filter(Boolean)
      .join(" ");
    const tone = w.status === "active" ? "ok" : w.status === "triggered" ? "warn" : "";
    const sig = JSON.stringify([
      w.id,
      w.status,
      w.repeat,
      w.fireCount,
      w.rawText,
      w.lastReason,
      w.trigger.condition,
      w.trigger.promptTemplate,
      item.session?.title ?? null,
    ]);
    if (node.dataset.sig !== sig) {
      node.dataset.sig = sig;
      fill(
        node,
        el(
          "div",
          { class: "rail-row" },
          el("span", { class: `badge ${tone}` }, w.status),
          el("span", { class: "rail-title" }, w.trigger.condition),
          w.repeat === "standing" && el("span", { class: "grey-pill" }, "standing"),
        ),
        el(
          "div",
          { class: "rail-summary" },
          `→ ${item.session?.title ?? w.targetSession}: ${w.trigger.promptTemplate}`,
        ),
      );
      node.onclick = () => {
        state.pointKey = item.key;
        openTarget({ type: "watch", id: w.id, scope: "live" });
      };
    }
    return;
  }

  if (item.kind === "watchEvent") {
    const ev = item.event;
    node.className = ["rail-item", isPoint && "is-point"].filter(Boolean).join(" ");
    const failed = typeof ev.deliveryStatus === "string" && ev.deliveryStatus.startsWith("failed");
    const sig = `${ev.id}:${ev.deliveryStatus}`;
    if (node.dataset.sig !== sig) {
      node.dataset.sig = sig;
      fill(
        node,
        el(
          "div",
          { class: "rail-row" },
          el("span", { class: `badge ${failed ? "bad" : "ok"}` }, ev.deliveryStatus),
          el("span", { class: "rail-title" }, ev.reason),
        ),
        el("div", { class: "rail-summary" }, ev.promptSent),
      );
      node.onclick = () => {
        state.pointKey = item.key;
        openTarget({
          type: "session",
          id: ev.deliveredSession ?? ev.targetSession,
          scope: "live",
        });
      };
    }
    return;
  }

  if (item.kind === "worktree") {
    const wt = item.worktree;
    const isActive = active?.type === "worktree" && active.id === wt.id;
    node.className = ["rail-item", isActive && "is-active", isPoint && "is-point"]
      .filter(Boolean)
      .join(" ");
    const sig = JSON.stringify([wt.folder, wt.branch, wt.dirtyCount, wt.sessions.length]);
    if (node.dataset.sig !== sig) {
      node.dataset.sig = sig;
      fill(
        node,
        el(
          "div",
          { class: "rail-row" },
          el("span", { class: `dot ${wt.dirtyCount > 0 ? "draft" : "open"}` }),
          el("span", { class: "rail-title mono", title: wt.path }, wt.folder.split("/").pop()),
          wt.branch && el("span", { class: "grey-pill" }, wt.branch),
        ),
        el(
          "div",
          { class: "rail-foot" },
          wt.folder.includes("/") &&
            el("span", { class: "rail-sub mono" }, wt.folder.slice(0, wt.folder.lastIndexOf("/"))),
          wt.dirtyCount > 0 && el("span", { class: "badge warn" }, `${wt.dirtyCount} uncommitted`),
          wt.sessions.length > 0 && el("span", { class: "grey-pill" }, plural(wt.sessions.length, "session")),
        ),
      );
      node.onclick = () => {
        state.pointKey = item.key;
        openTarget({ type: "worktree", id: wt.id, scope: "live" });
      };
    }
    return;
  }

  if (item.kind === "artifact") {
    const art = item.artifact;
    const isActive = active?.type === "artifact" && active.id === art.id;
    node.className = ["rail-item", isActive && "is-active", isPoint && "is-point"]
      .filter(Boolean)
      .join(" ");
    const sig = JSON.stringify([art.title, art.kind, art.modified]);
    if (node.dataset.sig !== sig) {
      node.dataset.sig = sig;
      fill(
        node,
        el(
          "div",
          { class: "rail-row" },
          el("span", { class: "rail-title" }, art.title),
          el("span", { class: "grey-pill" }, art.kind),
        ),
        el("div", { class: "rail-sub mono" }, art.displayPath),
      );
      node.onclick = () => {
        state.pointKey = item.key;
        openTarget({ type: "artifact", id: art.id, scope: "live" });
      };
    }
    return;
  }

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

  if (item.kind === "workstream") {
    const ws = item.ws;
    const isActive = active?.type === "workstream" && active.id === ws.id;
    node.className = ["rail-item", isActive && "is-active", isPoint && "is-point"]
      .filter(Boolean)
      .join(" ");
    const sig = JSON.stringify([
      ws.name,
      item.project?.name,
      ws.status,
      ws.durable,
      ws.summary,
      ws.sessions.length,
      ws.overlaps,
    ]);
    if (node.dataset.sig !== sig) {
      node.dataset.sig = sig;
      fill(
        node,
        el(
          "div",
          { class: "rail-row" },
          el("span", { class: "rail-title" }, ws.name),
          item.project && el("span", { class: "grey-pill" }, item.project.name),
          ws.status && ws.status !== "active" && el("span", { class: "badge" }, ws.status),
          ws.overlaps > 0 && el("span", { class: "badge warn" }, plural(ws.overlaps, "overlap")),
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

  if (item.kind === "object") {
    const o = item.object;
    const isActive = active?.type === "object" && active.id === o.id;
    node.className = ["rail-item", isActive && "is-active", isPoint && "is-point"]
      .filter(Boolean)
      .join(" ");
    const dotClass = objectDotClass(o);
    const sig = JSON.stringify([
      o.label,
      o.kind,
      o.repository,
      o.author,
      o.state,
      o.ciState,
      o.reviewDecision,
      o.mergeState,
      o.unresolvedThreads,
      o.authored,
      o.reviewRequested,
      item.sessionCount,
      item.hasWorktree,
    ]);
    if (node.dataset.sig !== sig) {
      node.dataset.sig = sig;
      fill(
        node,
        el(
          "div",
          { class: "rail-row" },
          el("span", { class: `dot ${dotClass}` }),
          el("span", { class: "rail-title", title: o.label }, objectRailTitle(o)),
          o.kind !== "pullRequest" && el("span", { class: "grey-pill" }, KIND[o.kind] ?? o.kind),
          o.reviewRequested && el("span", { class: "badge warn" }, "review"),
        ),
        el(
          "div",
          { class: "rail-foot" },
          o.repository && el("span", { class: "rail-sub mono" }, o.repository.split("/").pop()),
          o.author && o.reviewRequested && el("span", { class: "rail-sub" }, `@${o.author}`),
          o.state !== "open" && o.state !== "unknown" && el("span", { class: "rail-sub" }, o.state),
          o.ciState && el("span", { class: `badge ${formatCi(o.ciState).tone}` }, formatCi(o.ciState).text),
          (o.reviewDecision === "changesRequested" || o.reviewDecision === "approved") &&
            el("span", { class: `badge ${formatReviewDecision(o.reviewDecision).tone}` }, formatReviewDecision(o.reviewDecision).text),
          o.unresolvedThreads > 0 &&
            el("span", { class: "badge warn" }, plural(o.unresolvedThreads, "unresolved thread")),
          item.sessionCount > 0 &&
            el("span", { class: "grey-pill" }, plural(item.sessionCount, "session")),
          item.hasWorktree && item.sessionCount === 0 && el("span", { class: "grey-pill" }, "worktree"),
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
    const prSig = s.objects
      .filter((e) => e.main)
      .map((e) => {
        const o = item.objectsById?.get(e.object);
        return [e.object, o?.label, o?.state, o?.ciState, o?.reviewDecision, o?.unresolvedThreads];
      });
    const due = item.due ?? null;
    const dueBadge = due && queueReadingBadge(due.reading);
    const sig = JSON.stringify([
      s.title,
      s.topic,
      headline,
      s.activity,
      s.harness,
      s.folder,
      s.branch,
      dirtyCount,
      s.modified,
      state.clockMinute,
      s.unread,
      s.supersededBy,
      marked,
      prSig,
      linkInfo?.activeTool,
      due && [queueWorkText(due), dueBadge, due.mixed],
    ]);
    if (node.dataset.sig !== sig) {
      node.dataset.sig = sig;
      const metaBits = [
        s.branch ?? s.folder,
        dirtyCount > 0 && `${dirtyCount} uncommitted`,
        linkInfo?.activeTool && `running ${linkInfo.activeTool}`,
        ago(s.modified),
      ].filter(Boolean);

      fill(
        node,
        el(
          "div",
          { class: "rail-row" },
          el("span", { class: `dot is-${s.activity}`, title: ACTIVITY[s.activity] }),
          s.unread && el("span", { class: "unread-dot", title: "Unread turn" }),
          el("span", { class: "rail-title" }, s.title),
          marked && el("span", { class: "badge mark" }, "m"),
          ...sessionGreyPills(s, item.objectsById, false),
        ),
        headline && el("div", { class: "rail-headline" }, headline),
        // A row of the review queue says what waits and where its reading
        // stands.
        due &&
          el(
            "div",
            { class: "rail-foot" },
            el("span", { class: "badge" }, queueWorkText(due)),
            dueBadge && el("span", { class: `badge ${dueBadge.tone}` }, dueBadge.text),
            due.mixed &&
              el(
                "span",
                { class: "grey-pill", title: "The session has no branch of its own, so these commits may hold other sessions' work" },
                "shared branch",
              ),
          ),
        el("div", { class: "rail-foot" }, el("span", { class: "rail-sub" }, metaBits.join(" · "))),
      );
      node.onclick = () => {
        state.pointKey = item.key;
        openSessionItem(item);
      };
    }
  }
}

/** An object's rail title: a commit nothing has described yet is labeled
 * `owner/repo@sha`, which reads the same for every commit of the repository,
 * so it leads with the hash (the row's foot names the repository). */
function objectRailTitle(o) {
  if (o.kind !== "commit") return o.label;
  return /^[^\s@]+@([0-9a-f]{7,40})$/.exec(o.label)?.[1] ?? o.label;
}

function overlapLabel(d) {
  switch (d.kind) {
    case "sameWorktree": {
      const [file, ...rest] = d.bothEdited;
      if (!file) return "same worktree";
      return `both edited ${file}${rest.length > 0 ? ` and ${rest.length} more` : ""} (uncommitted)`;
    }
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
    object.reviewDecision === "changesRequested" || object.reviewDecision === "approved"
      ? formatReviewDecision(object.reviewDecision).text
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
      el("span", { class: "badge warn" }, plural(object.unresolvedThreads, "unresolved thread")),
  );
}

// --- Main Workspace Rendering (Single Wide Pane, Board, Topology) ---

function renderWorkspace() {
  $("slots").hidden = state.view !== "workspace";
  $("topology-view").hidden = state.view !== "topology";

  if (state.view === "topology") {
    renderTopologyView();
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

function blurFocusedIn(container) {
  const active = document.activeElement;
  if (active && container?.contains(active) && active !== document.body) {
    active.blur();
    if (state.mode === "insert" || state.mode === "steer") {
      setMode("normal");
    }
  }
}

function renderMainPane(container) {
  const target = currentTarget();
  if (!target) {
    blurFocusedIn(container);
    container.dataset.kind = "";
    fill(container, el("div", { class: "slot-body" }, el("p", { class: "muted" }, emptyWorkspaceExplanation())));
    return;
  }

  const data = scopeData(target.scope);
  if (!data) {
    blurFocusedIn(container);
    container.dataset.kind = "";
    if (target.scope === "history" && state.historyError) {
      fill(
        container,
        el(
          "div",
          { class: "slot-body" },
          loadFailedNode(state.historyError, () => {
            state.historyError = null;
            render();
            void loadHistory();
          }),
        ),
      );
      return;
    }
    if (target.scope === "history" && !state.historyLoading) void loadHistory();
    fill(container, el("div", { class: "slot-body" }, el("p", { class: "muted" }, "Loading…")));
    return;
  }

  if (target.type !== "session" && container.dataset.kind === "session") {
    blurFocusedIn(container);
  }
  if (target.type === "session" || target.type === "workstream" || target.type === "overlap" || target.type === "watch") {
    paneEntityAbort?.abort();
    paneEntityAbort = null;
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
  if (target.type === "worktree") {
    void renderWorktreeInPane(container, target);
    return;
  }
  if (target.type === "artifact") {
    void renderArtifactInPane(container, target);
    return;
  }
  if (target.type === "watch") {
    renderWatchInPane(container, target);
    return;
  }

  const session = data.sessions.find((s) => s.id === target.id);
  if (!session) {
    blurFocusedIn(container);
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
    const detailEntity = `details:${target.scope}:${session.id}`;
    const detailSig = `${detailEntity}:${data.version}:${state.graphDepth}:${state.graphIncludeMentioned}:${state.stageWidth}`;
    if (body.dataset.mode !== detailSig) {
      const sameDetails = body.dataset.mode?.startsWith(`${detailEntity}:`);
      const prevScroll = sameDetails ? body.scrollTop : 0;
      body.dataset.mode = detailSig;
      fill(body, renderSessionDetailsTab(session, target.scope, data));
      if (sameDetails && prevScroll > 0) body.scrollTop = prevScroll;
    }
    return;
  }
  if (state.slot.tab === "review") {
    renderReviewTab(body, target, session);
    return;
  }

  const key = `${target.scope}:${session.id}`;
  if (paneChat?.key !== key) {
    // The old pane's conversation reads are of no use now; the daemon would
    // keep reading the transcript for them.
    paneChat?.abort.abort();
    paneChat = {
      key,
      seen: null,
      turns: null,
      turnsVersion: 0,
      turnNodes: new Map(),
      earlier: null,
      failed: null,
      drawn: null,
      loading: false,
      earlierLoading: false,
      turnsMax: PANE_TURNS_MAX,
      abort: new AbortController(),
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

/**
 * What omp says of a session's run, from its terminal or from the daemon
 * running it: the model, the thinking level, the plan and goal modes, which
 * only a terminal reports, and the follow-ups it holds until the turn ends.
 */
function sessionRun(sid) {
  const link = state.links.get(sid);
  const hosted = state.acp.sessions.find((s) => s.session === sid);
  return {
    model: link?.model ?? hosted?.model ?? null,
    thinking: link?.thinking ?? hosted?.thinking ?? null,
    modes: link?.modes ?? null,
    queued: link?.queued?.length ? link.queued : (hosted?.queued ?? []),
  };
}

/** A plan or goal mode as a badge, or null while it is off. */
function runModeBadge(mode, status) {
  switch (status) {
    case undefined:
    case "inactive":
      return null;
    case "active":
      return el("span", { class: "badge ok", title: `${mode} mode is on` }, mode);
    case "paused":
      return el("span", { class: "badge warn", title: `${mode} mode is paused` }, `${mode} paused`);
    default:
      throw new Error(`unknown ${mode} mode status ${status}`);
  }
}

/** The model and thinking level a session runs with, and its plan and goal modes, as pills. */
function sessionRunPills(run) {
  const model = run.model && run.model.slice(run.model.lastIndexOf("/") + 1);
  const title = [run.model && `Model: ${run.model}`, run.thinking && `Thinking: ${run.thinking}`].filter(Boolean);
  return [
    (model || run.thinking) &&
      el("span", { class: "grey-pill", title: title.join("\n") }, [model, run.thinking].filter(Boolean).join(" · ")),
    runModeBadge("plan", run.modes?.plan),
    runModeBadge("goal", run.modes?.goal),
  ].filter(Boolean);
}

function patchSessionHead(head, session, scope, data) {
  const objectsById = new Map(data.objects.map((o) => [o.id, o]));
  const sessionOverlaps =
    scope === "live"
      ? (state.graph?.overlaps ?? []).filter((ov) => ov.sessions.includes(session.id))
      : [];
  const headline = sessionHeadline(session);
  const shownEdges = session.objects.filter((e) => e.main);
  const edgeStates = shownEdges.map((e) => {
    const o = objectsById.get(e.object);
    return [e.object, e.kind, o?.label, o?.state, o?.ciState, o?.reviewDecision, o?.unresolvedThreads];
  });
  const run = sessionRun(session.id);
  const sig = JSON.stringify([
    scope,
    session.id,
    session.title,
    session.topic,
    headline,
    session.summary?.text ?? null,
    session.activity,
    session.controlMode,
    session.harness,
    session.repository,
    session.folder,
    session.branch,
    session.worktree,
    session.unread,
    session.supersededBy,
    edgeStates,
    session.objects.length,
    sessionOverlaps.map(overlapId),
    state.slot.tab,
    navStackSig(),
    [run.model, run.thinking, run.modes],
  ]);
  if (head.dataset.sig === sig) return;
  head.dataset.sig = sig;

  const wt = session.worktree;
  const wtInfo = wt
    ? [
        wt.folder,
        session.branch && `on ${session.branch}`,
        wt.ahead > 0 && `↑${wt.ahead}`,
        wt.behind > 0 && `↓${wt.behind}`,
        wt.dirtyCount > 0 && `${wt.dirtyCount} uncommitted`,
      ]
        .filter(Boolean)
        .join(" · ")
    : `${session.repository ?? session.folder}${session.branch ? ` · ${session.branch}` : ""}`;

  const otherEdges = session.objects.length - shownEdges.length;

  fill(
    head,
    renderBreadcrumbs({ type: "session", id: session.id, scope }),
    el(
      "div",
      { class: "slot-head-top" },
      el("span", { class: `dot is-${session.activity}`, title: ACTIVITY[session.activity] }),
      el("h2", { "data-entity": `${scope === "history" ? "history" : "session"}:${session.id}` }, session.title),
      el(
        "div",
        { class: "slot-head-controls" },
        ...sessionGreyPills(session, null, false),
        ...sessionRunPills(run),
        session.supersededBy &&
          el(
            "button",
            {
              type: "button",
              class: "btn warn",
              onclick: () => openTarget({ type: "session", id: session.supersededBy, scope: "live" }),
            },
            "Superseded → active",
          ),
        sessionOverlaps.length > 0 &&
          el(
            "button",
            {
              type: "button",
              class: "btn warn",
              onclick: () => chooseOverlap(sessionOverlaps),
            },
            `${plural(sessionOverlaps.length, "overlap")}`,
          ),
        el(
          "button",
          {
            type: "button",
            class: "btn",
            title: "Actions: link, watch, fork, mark seen (SPC .)",
            onclick: () => openActOnUri(entityUriOf({ type: "session", id: session.id, scope })),
          },
          "⋯",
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
    ),
    headline &&
      el(
        "div",
        { class: "session-headline-row" },
        el("p", { class: "session-headline-text", title: session.summary?.text ?? headline }, headline),
      ),
    el(
      "div",
      { class: "chips" },
      wt?.id
        ? el(
            "button",
            {
              type: "button",
              class: "chip",
              "data-entity": `worktree:${wt.id}`,
              title: "Open worktree focus & diff buffer",
              onclick: () => openTarget({ type: "worktree", id: wt.id, scope: "live" }),
            },
            el("span", { class: `dot sm ${wt.dirtyCount > 0 ? "draft" : "open"}` }),
            el("span", { class: "label mono" }, wtInfo),
          )
        : el("span", { class: "slot-meta" }, wtInfo),
      shownEdges.map((edge) => objectChip(objectsById.get(edge.object), edge, scope)),
      otherEdges > 0 &&
        el(
          "button",
          {
            type: "button",
            class: "chip",
            title: `${plural(otherEdges, "more linked object")} in this session's Details tab`,
            onclick: () => showSlotTab("details"),
          },
          `+${otherEdges} more`,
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

/**
 * Holds the full text of an entry in `fullEntries`, evicting the least
 * recently used past either the count or the character bound. An entry over
 * the character bound on its own is still kept: the user just asked for it.
 */
function cacheFullEntry(key, text) {
  cacheSet(fullEntries, key, text, FULL_ENTRIES_MAX);
  let chars = 0;
  for (const held of fullEntries.values()) chars += held.length;
  while (chars > FULL_ENTRIES_CHARS_MAX && fullEntries.size > 1) {
    const [oldest, held] = fullEntries.entries().next().value;
    fullEntries.delete(oldest);
    chars -= held.length;
  }
}

async function refreshPaneChat(target, session) {
  const current = paneChat;
  if (!current || current.loading || current.seen === session.modified) return;
  current.loading = true;
  const requestedModified = session.modified;
  let response = null;
  let page = null;
  try {
    response = await fetch(
      `/api/sessions/${encodeURIComponent(session.id)}/conversation?scope=${target.scope}`,
      { signal: current.abort.signal },
    );
    page = response.ok ? await response.json() : null;
  } catch {
    page = null;
  } finally {
    current.loading = false;
  }
  // A pane is aborted only once replaced, so an aborted read ends here too.
  if (paneChat !== current) return;
  if (page) {
    current.seen = requestedModified;
    current.failed = null;
    const at = current.turns?.findIndex((t) => t.id === page.turns[0]?.id) ?? -1;
    if (at > 0) {
      // Appends drop the oldest held turns past the pane's cap; `earlier`
      // then names the first kept turn, so paging back resumes from there.
      const from = Math.max(0, at + page.turns.length - current.turnsMax);
      current.turns = [...current.turns.slice(from, at), ...page.turns];
      if (from > 0) current.earlier = current.turns[0].id;
    } else {
      current.turns = page.turns;
      current.earlier = page.earlier;
    }
    current.turnsVersion += 1;
  } else {
    current.failed = response?.status ?? "network";
    current.turns ??= [];
    current.turnsVersion += 1;
  }
  const latestSession =
    scopeData(target.scope)?.sessions.find((s) => s.id === session.id) ?? session;
  const body = chatBody(current);
  if (body) {
    drawPaneChat(body, latestSession, target.scope, false);
    drawPanePartial(body, latestSession);
  }
  if (page && latestSession.modified !== requestedModified) {
    void refreshPaneChat(target, latestSession);
  }
}

async function loadEarlierTurns(target, session) {
  const current = paneChat;
  if (!current?.earlier || current.earlierLoading) return;
  current.earlierLoading = true;
  const bodyBefore = chatBody(current);
  if (bodyBefore) drawPaneChat(bodyBefore, session, target.scope, false);
  const before = current.earlier;
  let page = null;
  let status = null;
  try {
    const response = await fetch(
      `/api/sessions/${encodeURIComponent(session.id)}/conversation?scope=${target.scope}&before=${encodeURIComponent(before)}`,
      { signal: current.abort.signal },
    );
    status = response.status;
    page = response.ok ? await response.json() : null;
  } catch {
    page = null;
  } finally {
    current.earlierLoading = false;
  }
  if (paneChat !== current) return;
  const loaded = Boolean(page && current.earlier === before);
  if (loaded) {
    // Turns the user asked for are never trimmed here, and paging back lifts
    // this pane's cap so live refreshes keep them until it holds
    // `PANE_TURNS_PAGED_MAX`.
    current.turns = [...page.turns, ...(current.turns ?? [])];
    current.earlier = page.earlier;
    current.turnsMax = PANE_TURNS_PAGED_MAX;
    current.turnsVersion += 1;
  } else if (!page) {
    notifyError(
      status ? `Could not load earlier turns (${status}).` : "Could not reach the Switchboard daemon.",
    );
  }
  const latestSession =
    scopeData(target.scope)?.sessions.find((s) => s.id === session.id) ?? session;
  const body = chatBody(current);
  if (body) drawPaneChat(body, latestSession, target.scope, loaded);
}

/** The `seq` of the last omp command output the user dismissed, by session. */
const dismissedCommandOutput = new Map();

/**
 * What omp last printed for a slash command it ran itself in a session the
 * daemon runs, as `{seq, text}`, or null once the user dismissed it. omp
 * says it outside the conversation, so the transcript never holds it.
 */
function commandOutputShown(sid) {
  const output = state.acp.sessions.find((s) => s.session === sid)?.commandOutput;
  return output && output.seq > (dismissedCommandOutput.get(sid) ?? -Infinity) ? output : null;
}

function drawPaneChat(body, session, scope, grewAbove) {
  const current = paneChat;
  if (!current?.turns) return;
  const { queued } = sessionRun(session.id);
  const output = commandOutputShown(session.id);
  const redraw = () => {
    const shown = chatBody(current);
    current.drawn = null;
    if (shown) drawPaneChat(shown, session, scope, false);
  };
  const drawn = JSON.stringify([
    current.turnsVersion,
    current.earlier,
    current.earlierLoading,
    current.failed,
    session.activity,
    queued,
    output,
    fullEntriesVersion,
  ]);
  if (current.drawn === drawn) return;
  const first = current.drawn === null;
  current.drawn = drawn;

  const fromEnd = body.scrollHeight - body.scrollTop;
  const atEnd = fromEnd - body.clientHeight < 48;
  const last = current.turns[current.turns.length - 1];
  const turnNodes = current.turnNodes;
  const keptIds = new Set();
  const renderedTurns = current.turns.map((turn) => {
    const running = turn === last && session.activity === "working";
    const fullKey = `${scope}:${session.id}:${turn.id}`;
    const hasFull = fullEntries.has(fullKey);
    keptIds.add(turn.id);
    const cached = turnNodes.get(turn.id);
    if (cached && cached.turnRef === turn && cached.running === running && cached.hasFull === hasFull) {
      return cached.node;
    }
    const sig = JSON.stringify([turn, running, hasFull]);
    if (cached && cached.sig === sig) {
      cached.turnRef = turn;
      return cached.node;
    }
    const node = renderTurnNode(session, scope, turn, running, redraw);
    turnNodes.set(turn.id, { turnRef: turn, running, hasFull, sig, node });
    return node;
  });
  for (const id of [...turnNodes.keys()]) {
    if (!keptIds.has(id)) turnNodes.delete(id);
  }

  fill(
    body,
    current.earlier &&
      el(
        "button",
        {
          type: "button",
          class: "btn",
          disabled: current.earlierLoading,
          onclick: () => void loadEarlierTurns({ scope }, session),
        },
        current.earlierLoading ? "Loading earlier turns…" : "Show earlier turns",
      ),
    current.turns.length === 0 &&
      !current.failed &&
      el("p", { class: "muted" }, "No messages in this transcript yet."),
    renderedTurns,
    queued.length > 0 &&
      el(
        "div",
        { class: "turn user" },
        el("div", { class: "who" }, "Queued follow-up"),
        queued.map((q) => renderMarkdown(q)),
      ),
    output &&
      el(
        "div",
        { class: "turn command-output" },
        el(
          "div",
          { class: "who" },
          "omp:",
          el(
            "button",
            {
              type: "button",
              class: "notice-close",
              title: "Dismiss",
              "aria-label": "Dismiss omp's output",
              onclick: () => {
                cacheSet(dismissedCommandOutput, session.id, output.seq, SESSION_STATE_MAX);
                redraw();
              },
            },
            "×",
          ),
        ),
        el("pre", {}, output.text),
      ),
    current.failed &&
      loadFailedNode(`Could not read the conversation (${current.failed}).`, () =>
        void refreshPaneChat({ scope }, session),
      ),
    partialNode,
  );

  if (first || atEnd) body.scrollTop = body.scrollHeight;
  else if (grewAbove) body.scrollTop = body.scrollHeight - fromEnd;
}

function renderTurnNode(session, scope, turn, running, rerender) {
  const fullKey = `${scope}:${session.id}:${turn.id}`;
  const loadedFull = cacheGet(fullEntries, fullKey);
  const expandBtn = () => {
    const btn = el(
      "button",
      {
        type: "button",
        class: "btn",
        onclick: async () => {
          if (btn.disabled) return;
          btn.disabled = true;
          btn.textContent = "Loading…";
          try {
            const resp = await fetch(
              `/api/sessions/${encodeURIComponent(session.id)}/entries/${encodeURIComponent(turn.id)}?scope=${scope}`,
            );
            if (!resp.ok) {
              notifyError(`Could not load full entry (${resp.status}).`);
              return;
            }
            const entry = await resp.json();
            cacheFullEntry(fullKey, entry.text);
            fullEntriesVersion += 1;
            rerender();
          } catch {
            notifyError("Could not reach the Switchboard daemon.");
          } finally {
            btn.disabled = false;
            btn.textContent = "Load full entry";
          }
        },
      },
      "Load full entry",
    );
    return btn;
  };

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
    stepRuns(turn.steps).map(({ index, steps }) => {
      const step = steps[0];
      if (step.kind === "text") {
        const alone = turn.steps.length === 1 && turn.earlierSteps === 0;
        const full = alone ? loadedFull : undefined;
        return [
          renderMarkdown(full ?? step.text),
          step.truncated &&
            !full &&
            (alone
              ? expandBtn()
              : el("p", { class: "muted" }, "Truncated here. Full text is in the session transcript.")),
        ];
      }
      const nodes = steps.map((call, offset) => renderToolStep(session, turn, call, index + offset, running));
      if (nodes.length === 1) return nodes[0];
      const details = [...new Set(steps.map((call) => toolDetail(session, call).shown))].filter(Boolean);
      const failed = steps.some(toolFailed);
      return rememberFold(
        `${session.id}:${turn.id}:${turn.earlierSteps + index}:run`,
        el(
          "details",
          { class: `tool tool-run${failed ? " failed" : ""}` },
          el(
            "summary",
            {},
            el("span", { class: "tool-name" }, step.name),
            el("span", {}, `×${steps.length}`),
            details.length > 0 && el("span", { class: "mono", title: details.join("\n") }, details.join(", ")),
            failed && el("span", { class: "badge bad" }, "error"),
          ),
          nodes,
        ),
      );
    }),
    turn.stopReason &&
      turn.stopReason !== "stop" &&
      turn.stopReason !== "toolUse" &&
      el(
        "p",
        { class: "muted" },
        turn.stopReason === "aborted" ? "Stopped." : `Ended: ${turn.stopReason}`,
      ),
  );
}

/**
 * A turn's steps, with each run of consecutive calls to one tool gathered
 * into one group so a loop of reads or edits takes one row. `index` is the
 * position of the group's first step in `steps`.
 */
function stepRuns(steps) {
  const runs = [];
  steps.forEach((step, index) => {
    const last = runs.at(-1)?.steps[0];
    if (step.kind !== "text" && last && last.kind !== "text" && last.name === step.name) {
      runs.at(-1).steps.push(step);
    } else {
      runs.push({ index, steps: [step] });
    }
  });
  return runs;
}

/** Paths in `text` under the session's worktree or folder, made relative to it. */
function relativeToSession(session, text) {
  return [session.worktree?.path, session.cwd]
    .map((root) => root?.replace(/\/+$/, ""))
    .filter(Boolean)
    // The deeper root first, so a folder inside the worktree strips whole.
    .sort((a, b) => b.length - a.length)
    .reduce((out, root) => out.replaceAll(`${root}/`, ""), text);
}

function toolDetail(session, step) {
  const full = step.detail ?? step.argument ?? "";
  return { full, shown: relativeToSession(session, full) };
}

function toolFailed(step) {
  return Boolean(step.failed ?? step.isError);
}

/** Keeps `node`'s open state across redraws under `key`. */
function rememberFold(key, node) {
  node.open = unfoldedTools.has(key);
  node.addEventListener("toggle", () => {
    if (node.open) boundedAdd(unfoldedTools, key, UNFOLDED_TOOLS_MAX);
    else unfoldedTools.delete(key);
  });
  return node;
}

function renderToolStep(session, turn, step, index, running) {
  const failed = toolFailed(step);
  const detail = toolDetail(session, step);
  const output = step.result ?? step.output ?? null;
  const pending = output === null || output === undefined;
  return rememberFold(
    `${session.id}:${turn.id}:${turn.earlierSteps + index}`,
    el(
      "details",
      { class: `tool${failed ? " failed" : ""}` },
      el(
        "summary",
        {},
        el("span", { class: "tool-name" }, step.name),
        step.intent && el("span", { class: "muted" }, step.intent),
        detail.shown &&
          el("span", { class: "mono", title: detail.shown !== detail.full ? detail.full : null }, detail.shown),
        failed && el("span", { class: "badge bad" }, "error"),
      ),
      !pending
        ? el("pre", {}, ...linkifyText(String(output)))
        : el("p", { class: "muted" }, running ? "Running…" : "No result recorded."),
    ),
  );
}

function drawPanePartial(body, session) {
  if (state.slot.tab !== "chat" || !body?.dataset.mode?.startsWith("chat:")) return;
  const node = partialNode;
  const text = state.partials.get(session.id) ?? "";
  const linkWorking = state.links.get(session.id)?.working === true;
  const acpWorking = state.acp.sessions.some((s) => s.session === session.id && s.working);
  const activeTool = state.links.get(session.id)?.activeTool ?? "";
  const hidden = !text && !linkWorking && !acpWorking;
  const sig = `${session.id}\0${linkWorking ? 1 : 0}\0${acpWorking ? 1 : 0}\0${activeTool}\0${text}`;
  if (sig === partialDrawnSig && node.hidden === hidden) return;

  // Throttle repeated Markdown reparses during rapid streaming while keeping
  // first text, clears, tool changes, and session switches immediate.
  const now = Date.now();
  const sameStreamingTurn =
    !hidden &&
    text !== "" &&
    partialDrawnText !== "" &&
    partialDrawnSession === session.id &&
    partialDrawnSig?.startsWith(`${session.id}\0${linkWorking ? 1 : 0}\0${acpWorking ? 1 : 0}\0${activeTool}\0`);
  if (sameStreamingTurn && now - partialDrawnAt < 100 && typeof setTimeout === "function") {
    if (!partialThrottleTimer) {
      partialThrottleTimer = setTimeout(() => {
        partialThrottleTimer = null;
        schedulePanePartial();
      }, Math.max(16, 100 - (now - partialDrawnAt)));
    }
    return;
  }
  clearTimeout(partialThrottleTimer);
  partialThrottleTimer = null;
  partialDrawnSig = sig;
  partialDrawnSession = session.id;
  partialDrawnText = text;
  partialDrawnAt = now;

  const atEnd = body.scrollHeight - body.scrollTop - body.clientHeight < 48;
  node.hidden = hidden;
  if (!hidden) {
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

function schedulePanePartial() {
  if (partialRafId) return;
  const run = () => {
    partialRafId = 0;
    const t = currentTarget();
    if (t?.type !== "session" || state.slot.tab !== "chat") return;
    const body = $("slot-0")?.querySelector(":scope > .slot-body");
    const sess = scopeData(t.scope)?.sessions.find((s) => s.id === t.id);
    if (body && sess) drawPanePartial(body, sess);
  };
  if (typeof requestAnimationFrame === "function") {
    partialRafId = requestAnimationFrame(run);
  } else {
    run();
  }
}

// --- Modal Composer with @-Entity Autocomplete, Prompt Transforms & Automatic ACP ---

let mentionCandidatesCache = { graph: null, version: null, items: [] };

function cachedMentionCandidates(graph) {
  if (!graph) return [];
  if (mentionCandidatesCache.graph === graph && mentionCandidatesCache.version === graph.version) {
    return mentionCandidatesCache.items;
  }
  const items = buildMentionCandidates(graph);
  mentionCandidatesCache = { graph, version: graph.version, items };
  return items;
}

/**
 * What completes the @-mention at the caret: the things of the graph it
 * could name. A box whose text the daemon expands mentions in lists them
 * as the mention is typed.
 */
function mentionsAt(text, caret) {
  const span = findMentionSpan(text, caret);
  if (!span || !state.graph) return null;
  return {
    items: filterOrderless(cachedMentionCandidates(state.graph), span.query).slice(0, 12),
    take: (item) => {
      const put = applyMentionInsertion(text, span, item.token);
      return { text: put.text, caret: put.cursor };
    },
  };
}

// --- Slash Commands & Magic Words ---

/**
 * What `GET /api/sessions/{id}/commands` gave, by session, as `{at,
 * commands, loading}`: when it was loaded, the list or null before the
 * first answer, and whether a load is out.
 */
const commandCatalogs = new Map();
// How long a session's commands and the magic words are kept before they are asked for again.
const CATALOG_TTL_MS = 60_000;

/**
 * The slash commands session `sid` knows, or null until they are loaded. A
 * missing or stale list is loaded again, and the reply box of the session
 * lists it when it arrives. Asking may start an omp process for a terminal
 * session, so it is asked only while a command is being typed.
 */
function commandCatalog(sid) {
  const held = commandCatalogs.get(sid);
  const fresh = held && (held.loading || Date.now() - held.at < CATALOG_TTL_MS);
  if (!fresh) void loadCommandCatalog(sid, held?.commands ?? null);
  return held?.commands ?? null;
}

async function loadCommandCatalog(sid, stale) {
  const entry = { at: 0, commands: stale, loading: true };
  commandCatalogs.set(sid, entry);
  let data = null;
  try {
    const response = await fetch(`/api/sessions/${encodeURIComponent(sid)}/commands`);
    data = response.ok ? await response.json() : null;
  } catch {
    data = null;
  }
  // The session was opened again meanwhile, which asked for the list afresh.
  if (commandCatalogs.get(sid) !== entry) return;
  // A failed load is tried again when the list is next stale, not on every key.
  const commands = Array.isArray(data?.commands) ? data.commands : (stale ?? []);
  commandCatalogs.set(sid, { at: Date.now(), commands, loading: false });
  const form = shownComposer(sid);
  if (form) composerBoxes.get(form).refresh();
}

/**
 * The user's magic words from `GET /api/magic-words`, as `{at, words,
 * loading}` like a session's commands. They are the same for every session.
 */
let magicWordsHeld = { at: 0, words: null, loading: false };

/** The magic words omp knows, or null until they are loaded; a missing or stale list is loaded again. */
function knownMagicWords() {
  const held = magicWordsHeld;
  if (!held.loading && Date.now() - held.at >= CATALOG_TTL_MS) void loadMagicWords(held.words);
  return held.words;
}

async function loadMagicWords(stale) {
  magicWordsHeld = { at: 0, words: stale, loading: true };
  let data = null;
  try {
    const response = await fetch("/api/magic-words");
    data = response.ok ? await response.json() : null;
  } catch {
    data = null;
  }
  // A failed load is tried again when the list is next stale, not on every key.
  const words = Array.isArray(data?.magicWords) ? data.magicWords : (stale ?? []);
  magicWordsHeld = { at: Date.now(), words, loading: false };
  for (const form of document.querySelectorAll(".composer")) drawComposerAids(form);
}

/** The badge that says who runs a command typed on the page; the agent's own need none. */
function commandRunsBadge(runs) {
  switch (runs) {
    case "agent":
      return null;
    case "switchboard":
      return "Switchboard";
    case "terminal":
      return "terminal only";
    default:
      throw new Error(`unknown command runner ${runs}`);
  }
}

/**
 * What completes the slash command typed at the start of a reply to
 * session `sid`: the commands the session knows whose name or an alias
 * starts with what is typed. Nothing is listed until the session's
 * commands are loaded.
 */
function commandsAt(sid, text, caret) {
  const span = findSlashSpan(text, caret);
  const commands = span && sid ? commandCatalog(sid) : null;
  if (!commands) return null;
  return {
    items: rankCommands(commands, span.query)
      .slice(0, 12)
      .map(({ command, alias }) => ({
        name: command.name,
        token: `/${command.name}`,
        hint: [command.hint, alias && `as /${alias}`].filter(Boolean).join(" "),
        label: "",
        note: command.description,
        badge: commandRunsBadge(command.runs),
      })),
    take: (item) => {
      const put = applySlashCommand(text, span, item.name);
      return { text: put.text, caret: put.cursor };
    },
  };
}

/**
 * A command the terminal alone can run, refused when sent to a session, by
 * session: `{text, id}`, the draft that was refused and the id that names
 * its paste. The reply box offers to paste it into the terminal for as long
 * as it holds that draft.
 */
const terminalOnlyDrafts = new Map();

/**
 * Draws what the reply box `form` shows of its draft: the magic words in
 * it, each in omp's colors, and the offer to paste a command into the
 * terminal. Only omp reads magic words, so other agents' drafts show none.
 */
const composerAidsMemo = new WeakMap();

function drawComposerAids(form) {
  const box = composerBoxes.get(form);
  const sid = box.input.dataset.sessionId;
  const text = box.value();
  const reads = Boolean(sid && box.input.dataset.harness === "omp" && text.trim() && !box.input.disabled);
  const known = reads ? knownMagicWords() : null;
  const row = form.querySelector(".magic-words");
  const prev = composerAidsMemo.get(form);
  if (!prev || prev.reads !== reads || prev.text !== text || prev.known !== known) {
    composerAidsMemo.set(form, { reads, text, known });
    const words = known ? findMagicWords(text, known) : [];
    const sig = JSON.stringify(words);
    if (row.dataset.sig !== sig) {
      row.dataset.sig = sig;
      row.hidden = words.length === 0;
      fill(
        row,
        words.map((magic) => {
          const chip = el("span", { class: "magic-word", title: "Magic word: omp adds its instructions to this turn" }, magic.word);
          chip.style.backgroundImage = magicWordGradient(magic);
          return chip;
        }),
      );
    }
  }
  const offer = sid ? terminalOnlyDrafts.get(sid) : null;
  form.querySelector(".composer-paste").hidden = !offer || offer.text !== text;
}

/**
 * What was sent to session `sid`, oldest first, as far back as its
 * conversation is loaded, without a prompt repeated right after itself. A
 * prompt the transcript holds only cut short is left out unless its full
 * text was loaded: sending it again would send the cut.
 */
function sentPrompts(sid) {
  const chat = paneChat;
  if (!sid || !chat?.turns || chat.key.slice(chat.key.indexOf(":") + 1) !== sid) return [];
  const sent = [];
  for (const turn of chat.turns) {
    if (turn.role !== "user") continue;
    const text = fullEntries.get(`${chat.key}:${turn.id}`) ?? (turn.truncated ? null : turn.text);
    if (text?.trim() && text !== sent[sent.length - 1]) sent.push(text);
  }
  return sent;
}

function buildComposerNode() {
  const transformBox = el("div", { class: "transform-preview", hidden: true });
  const modeSelect = el(
    "select",
    { class: "btn composer-mode", title: "Delivery mode during active turns" },
    el("option", { value: "followUp" }, "Follow-up"),
    el("option", { value: "steer" }, "Steer now"),
  );
  const pipeSelect = el("select", {
    class: "btn transform-select",
    title: "Prompt transform pipeline",
  });
  const transformBtn = el(
    "button",
    {
      type: "button",
      class: "btn transform-run",
      title: "Rewrite draft with prompt transform (Ctrl+Enter)",
    },
    "Transform",
  );
  const revertBtn = el(
    "button",
    {
      type: "button",
      class: "btn warn",
      hidden: true,
      title: "Revert draft back to text before transform",
    },
    "Revert",
  );
  const statusEl = el("span", { class: "composer-status", role: "status" });
  const stopBtn = el("button", { type: "button", class: "btn bad", hidden: true }, "Stop");
  const sendBtn = el("button", { type: "submit", class: "btn primary" }, "Send");
  const pasteBtn = el(
    "button",
    {
      type: "button",
      class: "btn composer-paste",
      hidden: true,
      title: "Paste this command into the terminal composer",
    },
    "Paste into terminal",
  );
  const magicRow = el("div", { class: "magic-words", hidden: true, "aria-label": "Magic words in this reply" });

  const runTransform = async () => {
    const sid = textarea.dataset.sessionId;
    const draft = textarea.value.trim();
    if (!sid || !draft || composerTransformBusy.has(sid) || transformBtn.disabled) return;
    composerTransformBusy.add(sid);
    transformBtn.disabled = true;
    statusEl.textContent = "Rewriting draft…";
    try {
      const resp = await fetch("/api/transform", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          session: sid,
          draft,
          pipeline: pipeSelect.value || "default",
        }),
      });
      const data = await resp.json().catch(() => ({}));
      const stillShown = textarea.dataset.sessionId === sid;
      if (!resp.ok) {
        if (stillShown) statusEl.textContent = data.error ?? `Transform failed (${resp.status})`;
      } else {
        const currentDraft = stillShown ? textarea.value : (drafts.get(sid) ?? "");
        if (currentDraft.trim() !== draft) {
          if (stillShown) statusEl.textContent = "Transform skipped because the draft changed.";
        } else {
          const prevOriginal = transformHistory.get(sid)?.original ?? draft;
          cacheSet(
            transformHistory,
            sid,
            {
              original: prevOriginal,
              transformed: data.transformed,
              steps: data.steps ?? [],
            },
            SESSION_STATE_MAX,
          );
          if (data.transformed) cacheSet(drafts, sid, data.transformed, SESSION_STATE_MAX);
          else drafts.delete(sid);
          if (stillShown) {
            box.set(data.transformed);
            drawComposerAids(form);
            statusEl.textContent = `Transformed (${(data.steps ?? []).map((s) => s.name).join(" → ")})`;
            renderTransformPreview(transformBox, revertBtn, sid);
          }
        }
      }
    } catch {
      if (textarea.dataset.sessionId === sid) {
        statusEl.textContent = "Transform failed: daemon unreachable.";
      }
    } finally {
      composerTransformBusy.delete(sid);
      const activeSid = textarea.dataset.sessionId;
      transformBtn.disabled = textarea.disabled || (Boolean(activeSid) && composerTransformBusy.has(activeSid));
    }
  };

  const keepDraft = () => {
    const sid = textarea.dataset.sessionId;
    if (!sid) return;
    if (textarea.value) cacheSet(drafts, sid, textarea.value, SESSION_STATE_MAX);
    else drafts.delete(sid);
  };
  const onInput = () => {
    const sid = textarea.dataset.sessionId;
    keepDraft();
    if (sid && transformHistory.has(sid)) {
      transformHistory.delete(sid);
      renderTransformPreview(transformBox, revertBtn, sid);
    }
    drawComposerAids(form);
  };
  const box = textBox({
    lines: "many",
    rows: 2,
    maxLength: 32000,
    label: "Reply to the session",
    placeholder: "Reply…",
    submit: "send",
    also: { label: "transform", run: () => void runTransform() },
    hints: [
      ["/", "command"],
      ["@", "mention"],
    ],
    complete: (text, caret) => commandsAt(textarea.dataset.sessionId, text, caret) ?? mentionsAt(text, caret),
    // The reply box stands at the foot of the page.
    over: true,
    mode: () => (!modeSelect.hidden && modeSelect.value === "steer" ? "steer" : "insert"),
    onSubmit: () => form.requestSubmit(),
    onInput,
    history: () => sentPrompts(textarea.dataset.sessionId),
    onBlur: keepDraft,
    onFocus: () => {
      const sess = activeSession();
      if (sess && sess.controlMode === "resumableViaAcp") {
        const warm = warmSessionAcp(sess);
        if (warm) {
          statusEl.textContent = "Connecting ACP…";
          void warm.then((res) => {
            if (textarea.dataset.sessionId === sess.id && statusEl.textContent === "Connecting ACP…") {
              statusEl.textContent = res.ok ? "ACP connected." : "";
            }
          });
        }
      }
    },
  });
  const textarea = box.input;

  transformBtn.addEventListener("click", () => void runTransform());
  revertBtn.addEventListener("click", () => {
    const sid = textarea.dataset.sessionId;
    const held = sid ? transformHistory.get(sid) : null;
    if (!sid || !held) return;
    box.set(held.original);
    drawComposerAids(form);
    if (held.original) cacheSet(drafts, sid, held.original, SESSION_STATE_MAX);
    else drafts.delete(sid);
    transformHistory.delete(sid);
    statusEl.textContent = "Reverted to original draft.";
    renderTransformPreview(transformBox, revertBtn, sid);
  });
  modeSelect.addEventListener("change", () => {
    const sid = textarea.dataset.sessionId;
    if (sid) cacheSet(deliveryModes, sid, modeSelect.value, SESSION_STATE_MAX);
    const sess = activeSession();
    const forks = Boolean(sess && canDriveSession(sess) && sess.controlMode === "externalLiveTui");
    sendBtn.textContent = forks
      ? "Fork & send"
      : !modeSelect.hidden && modeSelect.value === "steer"
        ? "Steer"
        : "Send";
    if (document.activeElement === textarea) {
      setMode(!modeSelect.hidden && modeSelect.value === "steer" ? "steer" : "insert");
    }
  });
  stopBtn.addEventListener("click", async () => {
    const sid = textarea.dataset.sessionId;
    if (!sid) return;
    await daemonAction({ type: "sessionAbort", session: sid });
  });
  // The terminal runs a command typed into its own composer, so a command
  // only it can run is put there for the user to send.
  pasteBtn.addEventListener("click", async () => {
    const sid = textarea.dataset.sessionId;
    const text = textarea.value;
    const offer = sid ? terminalOnlyDrafts.get(sid) : null;
    if (!offer || offer.text !== text || composerPasteBusy.has(sid) || pasteBtn.disabled) return;
    composerPasteBusy.add(sid);
    pasteBtn.disabled = true;
    statusEl.textContent = "Pasting into the terminal…";
    let error = null;
    // Whether the paste may have landed although no answer said so.
    let unknown = false;
    try {
      const response = await fetch(`/api/sessions/${encodeURIComponent(sid)}/control`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ kind: "paste", text, id: offer.id }),
      });
      if (!response.ok) {
        unknown = response.status === 504;
        error = (await response.json().catch(() => ({}))).error ?? `the daemon answered ${response.status}`;
      }
    } catch {
      unknown = true;
      error = "the daemon did not answer";
    } finally {
      composerPasteBusy.delete(sid);
      const activeSid = textarea.dataset.sessionId;
      pasteBtn.disabled = textarea.disabled || (Boolean(activeSid) && composerPasteBusy.has(activeSid));
    }
    const shown = textarea.dataset.sessionId === sid;
    if (error) {
      // Trying again after an unknown outcome repeats the id, so a paste
      // that did land is not pasted twice; after a refusal it is a new paste.
      if (!unknown && terminalOnlyDrafts.get(sid) === offer) {
        cacheSet(terminalOnlyDrafts, sid, { text, id: crypto.randomUUID() }, SESSION_STATE_MAX);
      }
      if (shown) statusEl.textContent = `Not pasted: ${error}`;
      return;
    }
    terminalOnlyDrafts.delete(sid);
    attempts.delete(sid);
    const currentDraft = shown ? textarea.value : (drafts.get(sid) ?? "");
    if (currentDraft === text) {
      drafts.delete(sid);
      if (shown) box.set("");
    }
    if (shown) {
      statusEl.textContent = "Pasted into the terminal composer.";
      drawComposerAids(form);
    }
  });

  const form = el(
    "form",
    {
      class: "composer",
      onsubmit: async (e) => {
        e.preventDefault();
        const sid = textarea.dataset.sessionId;
        const text = textarea.value;
        if (!sid || !text.trim() || composerSendBusy.has(sid) || sendBtn.disabled) return;
        const deliverAs = modeSelect.hidden ? "followUp" : modeSelect.value;
        composerSendBusy.add(sid);
        sendBtn.disabled = true;
        statusEl.textContent = "Sending…";

        try {
          // Wait for any background ACP warm initiated on Insert focus first.
          const inflightWarm = warmingSessions.get(sid);
          if (inflightWarm) await inflightWarm;

          let att = attempts.get(sid);
          if (!att || att.text !== text) {
            att = { text, id: crypto.randomUUID() };
            cacheSet(attempts, sid, att, SESSION_STATE_MAX);
          }
          const res = await daemonAction({
            type: "sessionPrompt",
            session: sid,
            text,
            id: att.id,
            deliverAs,
          });
          const shown = textarea.dataset.sessionId === sid;
          if (res.ok) {
            attempts.delete(sid);
            terminalOnlyDrafts.delete(sid);
            const currentDraft = shown ? textarea.value : (drafts.get(sid) ?? "");
            if (currentDraft === text) {
              drafts.delete(sid);
              transformHistory.delete(sid);
              if (shown) {
                box.set("");
                renderTransformPreview(transformBox, revertBtn, sid);
              }
            }
            if (shown) {
              statusEl.textContent = "";
              drawComposerAids(form);
            }
            if (res.data?.sessionId && res.data.sessionId !== sid) {
              await untilListed(res.data.sessionId);
              const cur = currentTarget();
              if (cur?.type === "session" && cur.id === sid && cur.scope === "live") {
                openTarget({ type: "session", id: res.data.sessionId, scope: "live" });
              }
            }
          } else {
            // The draft stays, to be pasted into the terminal or changed.
            if (res.code === "terminalOnly") {
              cacheSet(terminalOnlyDrafts, sid, { text, id: crypto.randomUUID() }, SESSION_STATE_MAX);
            }
            if (shown) {
              statusEl.textContent = res.error ? `Not sent: ${res.error}` : "Send failed.";
              drawComposerAids(form);
            }
          }
        } finally {
          composerSendBusy.delete(sid);
          const activeSid = textarea.dataset.sessionId;
          sendBtn.disabled = textarea.disabled || (Boolean(activeSid) && composerSendBusy.has(activeSid));
        }
      },
    },
    transformBox,
    box.node,
    magicRow,
  );
  // One line under the box: how the reply is delivered and transformed,
  // what became of it, the keys, and the buttons.
  box.foot.prepend(modeSelect, pipeSelect, transformBtn, revertBtn, statusEl);
  box.foot.append(pasteBtn, stopBtn, sendBtn);
  composerBoxes.set(form, box);
  return form;
}

function renderTransformPreview(transformBox, revertBtn, sid) {
  const held = sid ? transformHistory.get(sid) : null;
  if (!held) {
    transformBox.hidden = true;
    revertBtn.hidden = true;
    fill(transformBox);
    return;
  }
  revertBtn.hidden = false;
  transformBox.hidden = false;
  const lines = diffTransformLines(held.original, held.transformed);
  fill(
    transformBox,
    el(
      "div",
      { class: "rail-row" },
      el("strong", {}, "Prompt Transform Preview"),
      el("span", { class: "muted" }, held.steps.map((s) => s.name).join(" → ")),
    ),
    el(
      "pre",
      { class: "transform-diff" },
      lines.map((ln, idx) => {
        const prefix = ln.kind === "add" ? "+ " : ln.kind === "del" ? "- " : "  ";
        const text = `${prefix}${ln.text}${idx < lines.length - 1 ? "\n" : ""}`;
        if (ln.kind === "same") return text;
        return el("span", { class: `diff-${ln.kind}` }, text);
      }),
    ),
  );
}

function patchComposerNode(form, session, scope) {
  const show = state.slot.tab === "chat" && Boolean(session);
  if (!show) blurFocusedIn(form);
  form.hidden = !show;
  if (!show) return;

  const box = composerBoxes.get(form);
  const textarea = box.input;
  const modeSelect = form.querySelector(".composer-mode");
  const pipeSelect = form.querySelector(".transform-select");
  const transformBtn = form.querySelector(".transform-run");
  const revertBtn = form.querySelector(".btn.warn");
  const transformBox = form.querySelector(".transform-preview");
  const statusEl = form.querySelector(".composer-status");
  const pasteBtn = form.querySelector(".composer-paste");
  const stopBtn = form.querySelector(".btn.bad");
  const sendBtn = form.querySelector(".btn.primary");

  const pipeSig = state.pipelines.map((p) => `${p.id}:${p.name}`).join("|");
  if (pipeSelect.dataset.sig !== pipeSig) {
    const prevVal = pipeSelect.value;
    pipeSelect.dataset.sig = pipeSig;
    fill(
      pipeSelect,
      state.pipelines.map((p) => el("option", { value: p.id }, p.name)),
    );
    if (state.pipelines.some((p) => p.id === prevVal)) pipeSelect.value = prevVal;
  }

  if (textarea.dataset.sessionId !== session.id) {
    if (textarea.dataset.sessionId) {
      if (textarea.value) cacheSet(drafts, textarea.dataset.sessionId, textarea.value, SESSION_STATE_MAX);
      else drafts.delete(textarea.dataset.sessionId);
    }
    textarea.dataset.sessionId = session.id;
    // A session's commands are asked for afresh each time it is opened.
    commandCatalogs.delete(session.id);
    textarea.dataset.harness = session.harness;
    box.set(drafts.get(session.id) ?? "");
    statusEl.textContent = composerSendBusy.has(session.id)
      ? "Sending…"
      : composerPasteBusy.has(session.id)
        ? "Pasting into the terminal…"
        : composerTransformBusy.has(session.id)
          ? "Rewriting draft…"
          : "";
    renderTransformPreview(transformBox, revertBtn, session.id);
  }
  const desiredMode = deliveryModes.get(session.id) ?? "followUp";
  modeSelect.value = desiredMode;

  const replyable = canDriveSession(session);
  if (!replyable) blurFocusedIn(form);
  textarea.disabled = !replyable;
  sendBtn.disabled = !replyable || composerSendBusy.has(session.id);
  if (pasteBtn) pasteBtn.disabled = !replyable || composerPasteBusy.has(session.id);
  if (transformBtn) {
    transformBtn.disabled = !replyable || composerTransformBusy.has(session.id);
  }
  if (pipeSelect) pipeSelect.disabled = !replyable;
  const working =
    session.activity === "working" ||
    state.links.get(session.id)?.working === true ||
    state.acp.sessions.some((s) => s.session === session.id && s.working);
  const canSteer =
    session.controlMode === "bridgeAttached" ||
    state.acp.sessions.some((s) => s.session === session.id && s.supportsSteering);
  // Hide delivery-mode selector unless the session is actively running and supports steering.
  modeSelect.hidden = !replyable || !working || !canSteer;
  modeSelect.disabled = !replyable;
  // A session in a terminal that is not connected cannot be typed into:
  // sending forks it. The button says so before it is pressed.
  const forks = replyable && session.controlMode === "externalLiveTui";
  sendBtn.textContent = forks
    ? "Fork & send"
    : !modeSelect.hidden && desiredMode === "steer"
      ? "Steer"
      : "Send";

  stopBtn.hidden =
    !working || (session.controlMode !== "acpHosted" && session.controlMode !== "bridgeAttached");

  if (!replyable) {
    statusEl.textContent =
      scope === "history"
        ? "Read-only archive session."
        : "Read-only harness transcript.";
  } else if (session.controlMode === "externalLiveTui") {
    if (!statusEl.textContent || statusEl.textContent.startsWith("Read-only")) {
      statusEl.textContent = "Sending forks this session into Switchboard and marks the terminal copy superseded.";
    }
  } else if (
    statusEl.textContent.startsWith("Read-only") ||
    statusEl.textContent.startsWith("Sending forks")
  ) {
    statusEl.textContent = "";
  }
  drawComposerAids(form);
}

// --- Review Tab (SPC r) ---
//
// web/review.js works out what to show; this draws it and sends verdicts.
// trueflow keeps the review: every verdict goes to the daemon, which records
// it there and sends a rejection or a comment on to the session.
//
// `SPC r` first asks what to read. The daemon has a model read the answer
// as a plan, and the review is asked for with that plan from then on.

let paneReview = null;

/** What was last asked to be read of each session, as `{words, plan}`, by `scope:session`. */
const reviewAsked = new Map();

function reviewBody(review) {
  const body = $("slot-0")?.querySelector(":scope > .slot-body");
  return body?.dataset.mode === `review:${review.key}` ? body : null;
}

function showSlotTab(tab) {
  state.slot.tab = tab;
  state.view = "workspace";
  render();
}

/** Asks what to read of the work of the session `target` names, then shows the review of that. */
function askReviewIntent(target) {
  const session = scopeData(target.scope)?.sessions.find((s) => s.id === target.id);
  if (!session) return;
  const key = `${target.scope}:${session.id}`;
  const base = `/api/sessions/${encodeURIComponent(session.id)}/review`;
  const show = (asked) => {
    if (asked) reviewAsked.set(key, asked);
    else reviewAsked.delete(key);
    // The tab starts over: its cards and the reader's place are those of
    // the review it showed.
    if (paneReview?.key === key) {
      paneReview.abort?.abort();
      paneReview = null;
    }
    state.slot.tab = "review";
    openTarget(target);
  };
  openIntentDialog({
    title: "Review",
    about: `Specify what to review in “${session.title}”. Press Enter with an empty box to review all commits.`,
    placeholder: "All commits in this session",
    enter: "review",
    suggest: async (signal) => {
      const response = await fetch(`${base}/suggestions?scope=${target.scope}`, { signal });
      if (!response.ok) return { suggestions: [], note: null };
      return reviewSuggested(await response.json());
    },
    run: async (words, suggestion, signal) => {
      if (!words) {
        show(null);
        return null;
      }
      // A suggestion taken as it stands comes with the plan it was read as.
      if (suggestion) {
        show({ words, plan: suggestion.plan });
        return null;
      }
      const response = await fetch(`${base}/plan?scope=${target.scope}`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ intent: words }),
        signal,
      });
      if (!response.ok) return `The daemon could not process that request (${response.status}).`;
      const answer = await response.json();
      const why = reviewPlanningText(answer);
      if (why === null) show({ words, plan: answer.plan });
      return why;
    },
  });
}

function renderReviewTab(body, target, session) {
  const key = `${target.scope}:${session.id}`;
  if (paneReview?.key !== key) {
    paneReview?.abort?.abort();
    paneReview = {
      key,
      session: session.id,
      asked: reviewAsked.get(key) ?? null, // What the review is narrowed to; null for all of the session's commits.
      seen: null,
      failedStamp: null,
      loading: false,
      review: null, // What the daemon last sent, with verdicts given since applied.
      failed: null, // Why the last request for it failed.
      cards: [],
      reading: null, // The leverage reading of what the review reads, as the daemon last sent it.
      readingSeen: null,
      readingFailedStamp: null,
      readingLoading: false,
      flags: [], // The reading's flags, as cards that are read before the blocks.
      current: null, // Key of the card the review keys act on.
      moved: false, // The reader has moved from the card the tab started at.
      note: null, // `{key, verdict}` of the card whose note is being written.
      drafts: new Map(), // key -> note text typed so far
      noteIds: new Map(), // key -> { verdict, note, id } for idempotent retries
      busy: new Set(), // keys with a verdict or a note on its way to the daemon
      errors: new Map(), // key -> why a verdict was not recorded
      outcomes: new Map(), // key -> what became of the note sent to the session
      version: 0,
      drawn: null,
      abort: new AbortController(),
    };
  }
  if (body.dataset.mode !== `review:${key}`) {
    body.dataset.mode = `review:${key}`;
    paneReview.drawn = null;
  }
  drawPaneReview(body, session, target.scope);
  void refreshPaneReview(target.scope, session, false);
  void refreshPaneReading(target.scope, session, false);
}

/** Every card of the review on show, in the order they are read in: the flags of its reading, then its blocks. */
function reviewAll(current) {
  return [...current.flags, ...current.cards];
}

/**
 * Keeps the reader's place while its card is still there. A reader who has
 * not moved yet starts at the first card nothing was said of, which a
 * reading that arrives after the blocks can change.
 */
function settleReviewCurrent(current) {
  const all = reviewAll(current);
  const listed = (key) => all.some((card) => card.key === key);
  if (!current.moved || !listed(current.current)) current.current = leverageStart(all);
  if (current.note && !listed(current.note.key)) current.note = null;
  current.version += 1;
}

/** Takes `review` as what the tab shows. */
function adoptReview(current, review) {
  current.review = review;
  current.cards = review.state === "ready" ? reviewCards(review, current.session) : [];
  settleReviewCurrent(current);
}

/** Takes `reading` as the leverage reading the tab shows. */
function adoptReading(current, reading) {
  current.reading = reading;
  current.flags = leverageFlagCards(reading);
  settleReviewCurrent(current);
}

/** Asks the daemon where the leverage reading of the review on show stands, when that may have moved. */
async function refreshPaneReading(scope, session, force) {
  const current = paneReview;
  const plan = current?.asked?.plan ?? null;
  const stamp = leverageStamp(session, plan, state.graph?.reviewSeq);
  if (
    !current ||
    current.readingLoading ||
    (!force && (current.readingSeen === stamp || current.readingFailedStamp === stamp))
  ) {
    return;
  }
  current.readingLoading = true;
  if (force) current.readingFailedStamp = null;
  let reading = null;
  try {
    const query = new URLSearchParams({ scope });
    if (plan) query.set("plan", JSON.stringify(plan));
    const response = await fetch(
      `/api/sessions/${encodeURIComponent(session.id)}/leverage?${query}`,
      { signal: current.abort.signal },
    );
    if (response.ok) reading = await response.json();
  } catch {
    // The daemon did not answer. The review itself says so.
  } finally {
    current.readingLoading = false;
  }
  if (paneReview !== current) return;
  if (reading) {
    current.readingSeen = stamp;
    current.readingFailedStamp = null;
    adoptReading(current, reading);
  } else {
    current.readingFailedStamp = stamp;
  }
  const latest = scopeData(scope)?.sessions.find((s) => s.id === session.id) ?? session;
  const body = reviewBody(current);
  if (body) drawPaneReview(body, latest, scope);
  if (reading) {
    const latestStamp = leverageStamp(latest, current.asked?.plan ?? null, state.graph?.reviewSeq);
    if (latestStamp !== stamp) void refreshPaneReading(scope, latest, false);
  }
}

/**
 * Asks the daemon to have models read what the review of the session
 * `target` names reads, and shows that review. A change that was read is
 * read `again` only when asked to, or when its reading came to no report.
 */
async function askLeverageReading(target, again) {
  const session = scopeData(target.scope)?.sessions.find((s) => s.id === target.id);
  if (!session) return;
  const key = `${target.scope}:${session.id}`;
  if (state.slot.tab !== "review" || !sameTarget(currentTarget(), target)) {
    state.slot.tab = "review";
    openTarget(target);
  }
  const held = paneReview?.key === key ? paneReview.reading : null;
  const fruitless = held?.state === "read" && held.record.outcome.state !== "ready";
  const res = await daemonAction({
    type: "leverageRead",
    session: session.id,
    plan: reviewAsked.get(key)?.plan ?? null,
    again: again || fruitless,
  });
  if (!res.ok) return;
  const againKeys = leaderKeyCaps("review.leverageAgain");
  const said = {
    waiting: null,
    reading: ["Model review is already running for these commits.", false],
    kept: [`These commits already have a model review.${againKeys ? ` Press ${againKeys} to re-run.` : ""}`, false],
    off: ["Model review is disabled. Start the daemon with --review-model to enable it.", true],
  }[res.data.asked];
  if (said) {
    if (said[1]) notifyError(said[0]);
    else notifyInfo(said[0]);
  }
}

async function refreshPaneReview(scope, session, force) {
  const current = paneReview;
  const plan = current?.asked?.plan ?? null;
  const stamp = reviewStamp(session, plan);
  if (
    !current ||
    current.loading ||
    (!force && (current.seen === stamp || current.failedStamp === stamp))
  ) {
    return;
  }
  current.loading = true;
  if (force) current.failedStamp = null;
  if (force && !current.review && current.failed) {
    current.failed = null;
    current.version += 1;
    const body = reviewBody(current);
    if (body) drawPaneReview(body, session, scope);
  }
  let review = null;
  let failed = null;
  try {
    const query = new URLSearchParams({ scope });
    if (plan) query.set("plan", JSON.stringify(plan));
    const response = await fetch(
      `/api/sessions/${encodeURIComponent(session.id)}/review?${query}`,
      { signal: current.abort.signal },
    );
    if (response.ok) review = await response.json();
    else failed = `Could not read the review (${response.status}).`;
  } catch {
    failed = "Switchboard daemon did not answer.";
  } finally {
    current.loading = false;
  }
  if (paneReview !== current) return;
  current.failed = failed;
  if (review) {
    current.seen = stamp;
    current.failedStamp = null;
    adoptReview(current, review);
  } else {
    current.failedStamp = stamp;
    current.version += 1;
  }
  const latest = scopeData(scope)?.sessions.find((s) => s.id === session.id) ?? session;
  const body = reviewBody(current);
  if (body) drawPaneReview(body, latest, scope);
  if (review) {
    const latestStamp = reviewStamp(latest, current.asked?.plan ?? null);
    if (latestStamp !== stamp) void refreshPaneReview(scope, latest, false);
  }
}

function drawPaneReview(body, session, scope) {
  const current = paneReview;
  const drawn = JSON.stringify([
    current.version,
    session.controlMode,
    session.supersededBy,
    session.worktree?.dirtyCount,
    session.branch,
    queueNext(state.graph?.reviewQueue ?? [], session.id),
    state.keymap.preset,
  ]);
  if (current.drawn === drawn) return;
  current.drawn = drawn;
  const prevNote = body.querySelector(".review-note");
  const prevInput = prevNote?.querySelector(".review-note-text") ?? null;
  const typing = Boolean(prevInput && document.activeElement === prevInput);
  const savedSel = typing
    ? { start: prevInput.selectionStart, end: prevInput.selectionEnd, scrollTop: prevInput.scrollTop }
    : null;
  const noteBusy = Boolean(current.note && current.busy.has(current.note.key));
  const keepNote =
    prevNote &&
    current.note &&
    prevNote.dataset.noteKey === current.note.key &&
    prevNote.dataset.noteVerdict === current.note.verdict &&
    prevNote.dataset.noteBusy === (noteBusy ? "1" : "0")
      ? prevNote
      : null;
  if (typing && (!current.note || noteBusy)) {
    blurFocusedIn(body);
  }
  const top = body.scrollTop;
  fill(body, reviewNodes(current, session, scope));
  if (keepNote) {
    const freshNote = body.querySelector(".review-note");
    if (freshNote?.parentNode) {
      freshNote.parentNode.insertBefore(keepNote, freshNote);
      freshNote.remove();
    }
  }
  body.scrollTop = top;
  markReviewCurrent(body, current, false);
  if (typing && current.note && !noteBusy) {
    const nextInput = body.querySelector(".review-note-text");
    if (nextInput && !nextInput.disabled) {
      nextInput.focus();
      if (savedSel && typeof nextInput.setSelectionRange === "function") {
        nextInput.setSelectionRange(savedSel.start, savedSel.end);
      }
      if (savedSel) nextInput.scrollTop = savedSel.scrollTop;
    }
  }
}

/** A line that names the review keys beside what each does. */
function reviewKeysNode() {
  const keys = REVIEW_KEYS.flatMap(([command, label]) => {
    const key = Object.keys(state.keymap.normal).find((k) => state.keymap.normal[k] === command);
    return key ? [el("span", {}, el("kbd", {}, formatKeyCap(key)), ` ${label}`)] : [];
  });
  return keys.length > 0 && el("div", { class: "review-keys" }, keys);
}

/** The keys of a leader command, as they are pressed; null when it has none. */
function leaderKeyCaps(command) {
  const keys = Object.keys(state.keymap.leader).find((k) => state.keymap.leader[k] === command);
  return keys ? `SPC ${formatKeyCap(keys)}` : null;
}

/**
 * What the Review tab shows: the review's head, the leverage reading of
 * what it reads, then the cards the review keys act on, the reading's
 * flags before trueflow's blocks.
 */
function reviewNodes(current, session, scope) {
  const flags = current.flags.map((card) => leverageFlagNode(current, session, card));
  const blocks = reviewBlockNodes(current, session);
  const cards = flags.length > 0 || blocks.length > 0;
  const next = queueNext(state.graph?.reviewQueue ?? [], session.id);
  const onward = next && leaderKeyCaps("review.queue");
  // What was said of the flags of earlier readings of this work: a
  // reading takes the place of the one before it, and these stand.
  const settled = current.reading?.state === "read" ? (current.reading.record.settled ?? []) : [];
  return [
    reviewHeadNode(current, session, scope),
    leverageNodes(current, session, scope),
    cards && reviewKeysNode(),
    flags.length > 0 && el("h3", { class: "review-group" }, "Flagged decisions"),
    flags,
    settled.length > 0 && [
      el("h3", { class: "review-group" }, "Answered in earlier reviews"),
      el(
        "ul",
        { class: "leverage-settled" },
        settled.map((said) =>
          el(
            "li",
            {},
            el("strong", {}, said.title),
            ` · ${leverageAnswerText(said)}`,
            said.note && `: ${said.note}`,
          ),
        ),
      ),
    ],
    flags.length > 0 && blocks.length > 0 && el("h3", { class: "review-group" }, "Blocks"),
    blocks,
    onward &&
      el(
        "p",
        { class: "muted review-onward" },
        el("kbd", {}, onward),
        ` opens the next session waiting for review: ${reviewSessionName(next)}`,
      ),
  ];
}

/**
 * Renders the model review section for the active session, or returns null
 * when model review does not apply.
 */
function leverageNodes(current, session, scope) {
  const reading = current.reading;
  const status = reading && leverageStatus(reading, Date.now() / 1000);
  if (!status) return null;
  const again = status.ask === "again";
  const keys = status.ask && leaderKeyCaps(again ? "review.leverageAgain" : "review.leverage");
  const record = reading.state === "read" ? reading.record : null;
  const when = record && ago(record.finishedAt * 1000);
  const report = leverageReport(reading);
  return el(
    "section",
    { class: "leverage" },
    el(
      "div",
      { class: "review-scope" },
      el("strong", {}, "Model review"),
      when && el("span", { class: "muted" }, when === "now" ? "reviewed just now" : `reviewed ${when} ago`),
      status.ask &&
        el(
          "button",
          {
            type: "button",
            class: "btn",
            title: keys,
            onclick: () => void askLeverageReading({ type: "session", id: session.id, scope }, again),
          },
          again ? "Re-run review" : "Run review",
        ),
    ),
    el(
      "p",
      { class: "muted m0" },
      status.text,
      keys && [" ", el("kbd", {}, keys), again ? " re-runs the review." : " runs the review."],
    ),
    report && leverageMapNodes(report, record.subject.worktree.replace(/\/$/, "")),
  );
}

/** Renders the code map from a model review report. */
function leverageMapNodes(report, root) {
  const cited = (place) => place && [" ", editorLink(`${root}/${place.path}`, place.line, leveragePlaceText(place))];
  return [
    report.story.length > 0 && [
      el("h4", { class: "leverage-part" }, "Architecture layers (bottom up)"),
      el(
        "ol",
        { class: "leverage-story" },
        report.story.map((line) => el("li", {}, line)),
      ),
    ],
    report.names.length > 0 && [
      el("h4", { class: "leverage-part" }, "Names and shapes"),
      el(
        "ul",
        { class: "leverage-names" },
        report.names.map((name) =>
          el(
            "li",
            { class: name.doubt ? "is-doubted" : null },
            el("code", {}, name.name),
            name.shape && el("span", { class: "mono muted" }, ` ${name.shape}`),
            cited(name.place),
            name.doubt && el("div", { class: "leverage-doubt" }, `Doubt: ${name.doubt}`),
          ),
        ),
      ),
    ],
    report.calls.length > 0 && [
      el("h4", { class: "leverage-part" }, "Call graph (top down)"),
      el(
        "ul",
        { class: "leverage-calls mono" },
        leverageCallLines(report.calls).map(({ from, to }) => el("li", {}, `${from} → ${to.join(", ")}`)),
      ),
    ],
    report.leftClosed && el("p", { class: "muted leverage-closed" }, `Out of scope: ${report.leftClosed}`),
  ];
}

/** The head of the Review tab: what the review reads and how much of it is left, or why there is none. */
function reviewHeadNode(current, session, scope) {
  const review = current.review;
  if (!review) {
    if (current.failed) {
      return el(
        "div",
        { class: "review-head" },
        el(
          "div",
          { class: "review-scope" },
          el("p", { class: "review-outcome is-bad m0" }, current.failed),
          el(
            "button",
            {
              type: "button",
              class: "btn",
              onclick: () => void refreshPaneReview(scope, session, true),
            },
            "Retry",
          ),
        ),
      );
    }
    return el("p", { class: "muted" }, "Loading review blocks from trueflow…");
  }
  const refresh = el(
    "button",
    {
      type: "button",
      class: "btn",
      title: "Reload review blocks from trueflow",
      onclick: () => void refreshPaneReview(scope, session, true),
    },
    "Refresh",
  );
  const stale = current.failed && el("p", { class: "review-outcome is-bad" }, current.failed);
  // Active review filter and shortcut to change it.
  const again = Object.keys(state.keymap.leader).find((k) => state.keymap.leader[k] === "review.open");
  const asked =
    current.asked &&
    el(
      "p",
      { class: "review-asked m0" },
      "Filter: ",
      el("q", {}, current.asked.words),
      again && el("span", { class: "muted" }, " · ", el("kbd", {}, `SPC ${formatKeyCap(again)}`), " to change"),
    );
  if (review.state === "unavailable") {
    return el(
      "div",
      { class: "review-head" },
      el("div", { class: "review-scope" }, el("strong", {}, "Review unavailable"), refresh),
      asked,
      el("p", { class: "muted m0" }, reviewUnavailableText(review)),
      stale,
    );
  }

  const covered = review.scope;
  // A session with no commits reports that before applying a plan.
  const plan = review.state === "ready" ? review.plan : null;
  const commits = !plan || plan.range.kind === "session" || plan.range.kind === "since";
  const dirty = session.worktree?.dirtyCount ?? 0;
  const notes = [
    dirty > 0 &&
      commits &&
      covered.basis !== "newRepository" &&
      `${plural(dirty, "uncommitted file")} ${dirty === 1 ? "is" : "are"} excluded from this commit-only review.`,
    scope === "history" &&
      session.branch &&
      covered.branch &&
      session.branch !== covered.branch &&
      `The directory is now on ${covered.branch}; this session last ran on ${session.branch}.`,
  ];
  const head = (summary) =>
    el(
      "div",
      { class: "review-head" },
      el(
        "div",
        { class: "review-scope" },
        el("strong", {}, plan ? reviewRangeText(covered, plan) : reviewScopeText(covered)),
        (!plan || plan.range.kind === "session") &&
          covered.base &&
          el("span", { class: "mono muted" }, `${covered.base.slice(0, 7)}..${covered.head.slice(0, 7)}`),
        refresh,
      ),
      asked,
      plan &&
        !reviewPlain(plan) &&
        el("p", { class: "review-command mono muted m0", title: "trueflow command executed" }, reviewCommand(review.asked)),
      el("p", { class: "muted m0" }, summary),
      notes.map((note) => note && el("p", { class: "muted m0" }, note)),
      stale,
    );
  if (review.state === "noChanges") return head("This session has made no commits since it started.");
  if (current.cards.length === 0) return head(reviewNothingText(review));
  return head(reviewSummaryText(review, current.cards));
}

/** The blocks of a ready review as cards, under the file each is in. */
function reviewBlockNodes(current, session) {
  const review = current.review;
  if (review?.state !== "ready") return [];
  const root = review.scope.worktree.replace(/\/$/, "");
  // Told apart wherever the review may hold another session's work, even
  // when a cut queue shows only this session's files.
  const others = review.plan.range.kind === "session" ? "Other files changed since session start" : "Other files";
  const cards = [];
  let own = null;
  let path = null;
  for (const card of current.cards) {
    if (review.mixed && card.own !== own) {
      own = card.own;
      path = null;
      cards.push(el("h3", { class: "review-group" }, own ? "Files this session edited" : others));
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
  return cards;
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
      return el("span", { class: "review-owner" }, "not written by any recorded session");
    default:
      throw new Error(`unknown review owner ${owner.kind}`);
  }
}

/** Explains where a review note on a file of `owner` will be sent. */
function reviewNoteHint(owner, session) {
  switch (owner.kind) {
    case "shared":
      return "Recorded locally. Multiple sessions edited this file, so choose a recipient after saving.";
    case "unknown":
      return "Recorded locally. No session wrote this file, so choose a recipient after saving.";
    case "session": {
      const own = owner.session === session.id;
      const to = own ? session : listedSession(owner.session)?.session;
      const name = own ? "this session" : reviewSessionName(owner.session);
      if (!to) return `Recorded and sent to ${name}, which edited this file.`;
      if (to.supersededBy) return `Recorded and sent to the session continuing ${name}.`;
      if (!canDriveSession(to)) {
        return `Recorded locally only: ${name} cannot receive messages.`;
      }
      if (to.controlMode === "externalLiveTui") {
        return `Sending forks ${name} into Switchboard and marks its terminal copy superseded.`;
      }
      return own
        ? "Recorded and sent to this session."
        : `Recorded and sent to ${name}, which edited this file.`;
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
  const root = current.review?.scope?.worktree ?? current.reading?.record?.subject.worktree;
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

/**
 * What became of the note said of the card `key`: whether it reached a
 * session, with the means to send it again, or to pick who gets it. Null
 * when nothing was sent.
 */
function reviewSentNode(current, session, key) {
  const outcome = current.outcomes.get(key);
  const sent = outcome ? reviewOutcome(outcome, session.id, reviewSessionName) : null;
  if (!sent) return null;
  return el(
    "p",
    { class: `review-outcome${sent.again ? " is-bad" : ""}` },
    sent.text,
    sent.again &&
      el(
        "button",
        {
          type: "button",
          class: "btn",
          disabled: current.busy.has(key),
          onclick: (e) => {
            e.stopPropagation();
            void sendReviewNote(current, key, outcome.sessionId);
          },
        },
        "Send again",
      ),
    sent.among && reviewRecipientPicker(current, session, key, sent.among),
  );
}

/**
 * A flag of the leverage reading as a card: the decision, where it is,
 * what rests on it, what could be done instead, and the one question for
 * the reviewer, with what was answered.
 */
function leverageFlagNode(current, session, card) {
  const { key, index, flag, answer } = card;
  const busy = current.busy.has(key);
  const error = current.errors.get(key);
  const root = current.reading.record.subject.worktree.replace(/\/$/, "");
  const answerButton = (verdict, label, tone) =>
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
  const part = (label, text) => el("p", { class: "leverage-line" }, el("span", { class: "leverage-label" }, label), text);
  return el(
    "section",
    {
      class: `review-card leverage-flag${answer ? " is-answered" : ""}`,
      "data-review-key": key,
      onclick: () => setReviewCurrent(current, key, false),
    },
    el(
      "div",
      { class: "review-card-head" },
      el("span", { class: "badge" }, `${index + 1} of ${current.flags.length}`),
      el("strong", { class: "leverage-title" }, flag.title),
      flag.kind && el("span", { class: "grey-pill" }, flag.kind),
      answer &&
        el(
          "span",
          { class: `badge ${answer.verdict === "approved" ? "ok" : answer.verdict === "rejected" ? "bad" : "warn"}` },
          leverageAnswerText(answer).toLowerCase(),
        ),
    ),
    (flag.place || flag.symbol || card.raisedBy.length > 0) &&
      el(
        "p",
        { class: "leverage-where muted" },
        flag.place && editorLink(`${root}/${flag.place.path}`, flag.place.line, leveragePlaceText(flag.place)),
        flag.symbol && el("code", {}, flag.symbol),
        card.raisedBy.length > 0 && el("span", {}, `raised by ${leverageList(card.raisedBy)}`),
      ),
    part("Decided", flag.decided),
    part("Rests on it", flag.restsOn),
    part("Instead", flag.instead),
    el("p", { class: "leverage-ask" }, flag.ask),
    answer &&
      el(
        "div",
        { class: `review-said is-${answer.verdict}` },
        el("div", { class: "who" }, `${leverageAnswerText(answer)} · ${ago(answer.at * 1000)}`),
        answer.note && renderMarkdown(answer.note),
      ),
    reviewSentNode(current, session, key),
    error && el("p", { class: "review-outcome is-bad" }, error),
    current.note?.key === key
      ? reviewNoteForm(current, session, card)
      : el(
          "div",
          { class: "review-actions" },
          answerButton("approved", "Approve", "ok"),
          answerButton("rejected", "Request change…", "bad"),
          answerButton("comment", "Comment…", ""),
          busy && el("span", { class: "muted" }, "Saving…"),
        ),
  );
}

function reviewCardNode(current, session, card, file) {
  const { key, block } = card;
  const busy = current.busy.has(key);
  const error = current.errors.get(key);
  const said = block.said;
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
      // A focused pass says why it picked the block and how long it reads.
      block.reading && [
        block.reading.why.map((why) => el("span", { class: "review-why", title: why }, why)),
        el("span", { class: "muted" }, `about ${reviewDuration(block.reading.seconds)}`),
      ],
    ),
    el("pre", { class: "review-code" }, el("code", {}, block.text)),
    block.cut && el("p", { class: "muted m0" }, "Truncated here. Open the file to read the full block."),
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
    reviewSentNode(current, session, key),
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
  const cardKey = card.key;
  const sessionId = session.id;
  const rejecting = verdict === "rejected";
  const busy = current.busy.has(cardKey);
  const submitNote = (text) => {
    if (current.busy.has(cardKey)) return;
    const note = text.trim();
    if (!note) return;
    // Resolve the latest card/session in case this form was kept mounted across a refresh.
    const latestCard = reviewAll(current).find((c) => c.key === cardKey) ?? card;
    const latestSession = listedSession(sessionId)?.session ?? session;
    if (latestCard.flag) void sendFlagAnswer(current, latestSession, latestCard, verdict, note);
    else void sendReviewVerdict(current, latestSession, latestCard, verdict, note);
  };
  const cancelNote = () => {
    if (current.busy.has(cardKey)) return;
    current.note = null;
    current.version += 1;
    renderWorkspace();
  };
  const box = textBox({
    lines: "many",
    rows: 3,
    maxLength: 8000,
    label: rejecting ? "What must change" : "Comment for the session",
    placeholder: rejecting ? "What must change?" : "Comment for the session",
    value: current.drafts.get(cardKey) ?? "",
    submit: rejecting ? "reject" : "comment",
    cancel: "cancel",
    onSubmit: submitNote,
    onCancel: cancelNote,
    onInput: (text) => current.drafts.set(cardKey, text),
  });
  box.input.classList.add("review-note-text");
  box.input.disabled = busy;
  box.foot.append(
    el(
      "button",
      {
        type: "button",
        class: `btn ${rejecting ? "bad" : "primary"}`,
        disabled: busy,
        onclick: () => submitNote(box.value()),
      },
      rejecting ? "Reject" : "Comment",
    ),
    el(
      "button",
      {
        type: "button",
        class: "btn",
        disabled: busy,
        onclick: cancelNote,
      },
      "Cancel",
    ),
  );
  box.status(
    busy
      ? card.flag
        ? "Keeping…"
        : "Recording…"
      : card.flag
        ? "The answer is kept, and its note is sent to the session that wrote the flagged file."
        : reviewNoteHint(card.owner, session),
  );
  return el(
    "div",
    {
      class: "review-note",
      "data-note-key": cardKey,
      "data-note-verdict": verdict,
      "data-note-busy": busy ? "1" : "0",
      onclick: (e) => e.stopPropagation(),
    },
    box.node,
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
  current.moved = true;
  const body = reviewBody(current);
  if (body) markReviewCurrent(body, current, reveal);
}

/** The review on show and the card its keys act on, a flag or a block, when there is one. */
function shownReview() {
  const current = paneReview;
  const session = activeSession();
  if (state.view !== "workspace" || state.slot.tab !== "review" || !current || !session) return null;
  const body = reviewBody(current);
  const card = reviewAll(current).find((c) => c.key === current.current);
  return body && card ? { current, body, card, session } : null;
}

function stepReview(step) {
  const shown = shownReview();
  if (!shown) return;
  const { current } = shown;
  setReviewCurrent(current, reviewStep(reviewAll(current), current.current, step), true);
}

/** Gives `verdict` on the current card: an approval at once, a rejection or a comment once its note is written. */
function giveReviewVerdict(verdict) {
  const shown = shownReview();
  if (!shown) return;
  const { current, body, card, session } = shown;
  if (verdict === "approved") {
    if (card.flag) void sendFlagAnswer(current, session, card, verdict, null);
    else void sendReviewVerdict(current, session, card, verdict, null);
    return;
  }
  current.note = { key: card.key, verdict };
  current.version += 1;
  renderWorkspace();
  body.querySelector(".review-note-text")?.focus();
}

function stableReviewNoteId(current, key, verdict, note) {
  if (note === null) return null;
  const held = current.noteIds.get(key);
  if (held && held.verdict === verdict && held.note === note) return held.id;
  const id = crypto.randomUUID();
  current.noteIds.set(key, { verdict, note, id });
  return id;
}

/**
 * Keeps what the reviewer says of a flag of the reading on show. The
 * daemon sends the note of a rejection or a comment on to the session
 * that wrote the flagged file.
 */
async function sendFlagAnswer(current, session, card, verdict, note) {
  const { key, index } = card;
  const reading = current.reading;
  if (current.busy.has(key) || reading?.state !== "read") return;
  current.busy.add(key);
  current.errors.delete(key);
  current.version += 1;
  renderWorkspace();
  const res = await daemonAction(
    {
      type: "leverageAnswer",
      session: session.id,
      // Who a note goes to depends on what the review reads.
      plan: current.asked?.plan ?? null,
      // The reading as it is shown: one made again since has other flags.
      reading: reading.id,
      readAt: reading.record.finishedAt,
      flag: index,
      verdict,
      note,
      // Names the message the note becomes, so sending it again cannot say it twice.
      id: stableReviewNoteId(current, key, verdict, note),
    },
    { quiet: true },
  );
  current.busy.delete(key);
  current.version += 1;
  if (res.ok) {
    const next = leverageAfter(reviewAll(current), key);
    current.outcomes.delete(key);
    if (res.data.feedback.state !== "none") current.outcomes.set(key, res.data.feedback);
    current.drafts.delete(key);
    current.noteIds.delete(key);
    if (current.note?.key === key) current.note = null;
    // The daemon may have been asked again meanwhile: the answer is laid
    // over what is shown now, when that is still the reading it was given on.
    const shown = current.reading;
    if (shown?.state === "read" && shown.record.finishedAt === reading.record.finishedAt) {
      adoptReading(current, leverageAnswered(shown, index, verdict, note, Math.floor(Date.now() / 1000)));
    }
    if (reviewAll(current).some((c) => c.key === next)) {
      current.current = next;
      current.moved = true;
    }
  } else {
    // The daemon refusing says the answer is not kept. Its silence does not.
    current.errors.set(
      key,
      res.error === "unreachable"
        ? "The daemon did not answer, so the answer may not be kept."
        : `Not kept: ${res.error ?? "the daemon gave no reason"}`,
    );
  }
  if (paneReview !== current) return;
  renderWorkspace();
  const body = reviewBody(current);
  if (body && res.ok) markReviewCurrent(body, current, true);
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
      // Who a note goes to depends on what the review reads.
      plan: current.review.plan,
      verdict,
      note,
      // Names the message the note becomes, so sending it again cannot say it twice.
      id: stableReviewNoteId(current, key, verdict, note),
    },
    { quiet: true },
  );
  current.busy.delete(key);
  current.version += 1;
  if (res.ok) {
    const next = leverageAfter(reviewAll(current), key);
    current.outcomes.delete(key);
    if (res.data.feedback.state !== "none") current.outcomes.set(key, res.data.feedback);
    current.drafts.delete(key);
    current.noteIds.delete(key);
    if (current.note?.key === key) current.note = null;
    // trueflow may have been asked again meanwhile: the verdict is applied to what is shown now.
    if (current.review.state === "ready") {
      adoptReview(current, reviewApplied(current.review, key, verdict, note, Math.floor(Date.now() / 1000)));
    }
    if (reviewAll(current).some((c) => c.key === next)) {
      current.current = next;
      current.moved = true;
    }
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

// --- Unified Focus / Pivot Re-Topological Graph & Bidirectional Linking ---

function svgEl(tag, attrs = {}, ...children) {
  const node = document.createElementNS("http://www.w3.org/2000/svg", tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (v === null || v === undefined || v === false) continue;
    if (k.startsWith("on") && typeof v === "function") node.addEventListener(k.slice(2), v);
    else node.setAttribute(k, String(v));
  }
  for (const child of children.flat(Infinity)) {
    if (child === null || child === undefined || child === false) continue;
    node.append(typeof child === "string" || typeof child === "number" ? document.createTextNode(String(child)) : child);
  }
  return node;
}

/**
 * How many characters of `fontPx` text fit in `px`. SVG text has no
 * ellipsis of its own; the font sizes passed are those of the .fg-* rules
 * in style.css.
 */
function svgTextFit(px, fontPx) {
  return Math.max(4, Math.floor(px / (fontPx * 0.58)));
}

function stageFitWidth() {
  if (state.view === "projects") {
    const pw = $("projects-view")?.clientWidth || window.innerWidth || 0;
    return pw > 0 ? Math.min(pw, 1180) - 96 : 0;
  }
  const stageWidth = $("stage")?.clientWidth || state.stageWidth || 0;
  return stageWidth > 0 ? stageWidth - 96 : 0;
}

function focusLayoutFor(graph, focusUri) {
  if (!graph || !focusUri || typeof retopologizeAround !== "function") return null;
  return retopologizeAround(graph, focusUri, {
    maxDepth: state.graphDepth,
    includeMentioned: state.graphIncludeMentioned,
    fitWidth: stageFitWidth(),
  });
}

function focusLayoutSignature(layout) {
  if (!layout) return null;
  return [
    layout.width,
    layout.placed.map((p) => [p.uri, p.node.label, p.node.sub, p.node.dotClass, p.hop]),
    layout.links.map((l) => [l.fromUri, l.toUri, l.kind, l.label, l.manual, l.hop]),
  ];
}

function renderFocusGraphSection(focusUri, scope, graph, opts = {}) {
  if (!focusUri || !graph || typeof retopologizeAround !== "function") return null;
  // The stage less what surrounds the card in a pane (slot and body padding,
  // card padding and borders, a scrollbar). The card is built before it is
  // attached, so the stage is the nearest measurable width.
  const layout = opts.layout !== undefined ? opts.layout : focusLayoutFor(graph, focusUri);
  if (!layout) return null;

  const directCount = layout.neighbors.totalDirect;
  const transitiveCount = layout.neighbors.totalTransitive;
  const countLabel =
    directCount === 0
      ? "0 direct edges"
      : transitiveCount > 0
        ? `${directCount} direct · ${transitiveCount} 2-hop`
        : `${directCount} direct`;
  const hasLinks = layout.links.length > 0;
  // Nothing to filter: no edge shows, nor would one with mentions turned on.
  const empty =
    !hasLinks &&
    (state.graphIncludeMentioned ||
      !retopologizeAround(graph, focusUri, { maxDepth: state.graphDepth, includeMentioned: true })?.links.length);

  const head = el(
    "div",
    { class: "focus-graph-head" },
    el("h3", {}, opts.title ?? "Relationship Graph"),
    !empty && el("span", { class: "grey-pill" }, countLabel),
    hasLinks &&
      el(
        "div",
        { class: "seg-group", role: "group", "aria-label": "Graph depth" },
        el(
          "button",
          {
            type: "button",
            class: `sub-pill${state.graphDepth === 1 ? " is-active" : ""}`,
            "aria-pressed": String(state.graphDepth === 1),
            onclick: () => {
              state.graphDepth = 1;
              render();
            },
          },
          "1-hop",
        ),
        el(
          "button",
          {
            type: "button",
            class: `sub-pill${state.graphDepth === 2 ? " is-active" : ""}`,
            "aria-pressed": String(state.graphDepth === 2),
            onclick: () => {
              state.graphDepth = 2;
              render();
            },
          },
          "2-hop",
        ),
      ),
    !empty &&
      el(
        "button",
        {
          type: "button",
          class: `sub-pill${state.graphIncludeMentioned ? " is-active" : ""}`,
          "aria-pressed": String(state.graphIncludeMentioned),
          title: "Include low-signal text mentions",
          onclick: () => {
            state.graphIncludeMentioned = !state.graphIncludeMentioned;
            render();
          },
        },
        state.graphIncludeMentioned ? "✓ mentions" : "+ mentions",
      ),
    el(
      "button",
      {
        type: "button",
        class: "btn",
        title: "Link this node to any session, PR, Slack thread, issue, or URL (SPC g l)",
        onclick: () => openLinkNodesSheet(focusUri),
      },
      "+ Link…",
    ),
    opts.showOpenWorkspace &&
      el(
        "button",
        {
          type: "button",
          class: "btn primary",
          onclick: () => {
            const parsed = parseNodeUri(focusUri);
            if (parsed) openTarget({ ...parsed, scope });
          },
        },
        "Open in Workspace",
      ),
  );

  if (layout.links.length === 0) {
    return el(
      "section",
      { class: "focus-graph-card" },
      head,
      el(
        "p",
        { class: "muted m0" },
        "No cataloged edges yet. Click “+ Link…” (SPC g l) to connect this to a session, PR, Slack thread, issue, or worktree.",
      ),
    );
  }

  const showLabels = layout.links.length <= 16;
  const colHeads = layout.columns.map((c) =>
    svgEl("text", { class: "fg-col-head", x: c.x, y: 18 }, `${c.label} (${c.count})`),
  );

  const edgeNodes = [];
  const edgeLabels = [];
  for (const lk of layout.links) {
    const mx = (lk.x1 + lk.x2) / 2;
    const d = `M ${lk.x1} ${lk.y1} C ${mx} ${lk.y1}, ${mx} ${lk.y2}, ${lk.x2} ${lk.y2}`;
    edgeNodes.push(
      svgEl("path", {
        class: `fg-edge color-${lk.color} hop-${lk.hop}`,
        d,
      }),
    );
    if (showLabels && lk.hop === 1 && lk.label) {
      // Each label sits on its edge where it leaves the neighbor, a row
      // apart from the next; at the midpoints, where the edges converge on
      // the focus, they stacked.
      const fromNeighbor = lk.toUri === focusUri;
      edgeLabels.push(
        svgEl(
          "text",
          {
            class: "fg-edge-label",
            x: fromNeighbor ? lk.x1 + 6 : lk.x2 - 6,
            y: (fromNeighbor ? lk.y1 : lk.y2) - 5,
            "text-anchor": fromNeighbor ? "start" : "end",
          },
          clipText(lk.label, svgTextFit(Math.abs(lk.x2 - lk.x1) - 12, 11)),
        ),
      );
    }
  }
  // Over every edge, so no line runs through a label.
  edgeNodes.push(...edgeLabels);

  const nodeGroups = layout.placed.map((p) => {
    const isFocus = p.col === "focus";
    const pivot = () => {
      if (p.uri === focusUri) return;
      const parsed = parseNodeUri(p.uri);
      if (!parsed) return;
      const nextScope = parsed.type === "session" && !p.node.live ? "history" : scope;
      openTarget({ ...parsed, scope: nextScope }, { keepView: Boolean(opts.keepView) });
    };
    const edgeDesc = p.edge
      ? ` — ${p.edge.label || RELATION_LABEL[p.edge.kind] || p.edge.kind}`
      : "";
    const badge = p.node.badge && clipText(p.node.badge, 10);
    const subY = p.y + (isFocus ? 41 : 33);
    return svgEl(
      "g",
      {
        class: `fg-node${isFocus ? " is-focus" : ""}`,
        "data-entity": p.uri,
        tabindex: "0",
        role: "button",
        "aria-label": `${p.node.badge ?? p.node.type}: ${p.node.label}`,
        onclick: pivot,
        onkeydown: (e) => {
          if (e.key === "Enter" || e.key === " ") {
            e.preventDefault();
            e.stopPropagation();
            pivot();
          }
        },
      },
      svgEl("title", {}, `${p.node.label}${p.node.sub ? ` (${p.node.sub})` : ""}${edgeDesc}`),
      svgEl("rect", { x: p.x, y: p.y, width: p.w, height: p.h, rx: 7, ry: 7 }),
      svgEl("circle", {
        class: `fg-dot is-${p.node.dotClass}`,
        cx: p.x + 12,
        cy: p.y + (isFocus ? 20 : 16),
        r: 4,
      }),
      svgEl(
        "text",
        {
          class: "fg-node-title",
          x: p.x + 22,
          y: p.y + (isFocus ? 22 : 18),
        },
        clipText(p.node.label, svgTextFit(p.w - 30, 12.5)),
      ),
      // The badge ends the second line so the title has the node's width.
      badge &&
        svgEl(
          "text",
          {
            class: "fg-node-badge",
            x: p.x + p.w - 8,
            y: subY,
            "text-anchor": "end",
          },
          badge,
        ),
      p.node.sub &&
        svgEl(
          "text",
          {
            class: "fg-node-sub",
            x: p.x + 22,
            y: subY,
          },
          clipText(p.node.sub, svgTextFit(p.w - 38 - (badge ? badge.length * 7 : 0), 11)),
        ),
    );
  });

  const svg = svgEl(
    "svg",
    {
      class: "focus-graph-svg",
      viewBox: `0 0 ${layout.width} ${layout.height}`,
      width: layout.width,
      height: layout.height,
      role: "img",
      "aria-label": `Graph centered on ${layout.focus.label}`,
    },
    colHeads,
    edgeNodes,
    nodeGroups,
  );

  const hiddenTotal = layout.truncated.left + layout.truncated.right + layout.truncated.outer;
  return el(
    "section",
    { class: "focus-graph-card" },
    head,
    el("div", { class: "focus-graph-wrap" }, svg),
    el(
      "div",
      { class: "slot-meta" },
      [
        "Click any node to pivot the graph around it.",
        hiddenTotal > 0 && `${hiddenTotal} additional neighbor(s) listed in cards below.`,
      ]
        .filter(Boolean)
        .join(" "),
    ),
  );
}

function isExternalLinkInput(raw) {
  return (
    /^https?:\/\//i.test(raw) ||
    /^slack:\/\//i.test(raw) ||
    /^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+#\d+$/.test(raw)
  );
}

function openLinkNodesSheet(sourceUri) {
  const resolvedSource = sourceUri || nodeUriOf(currentTarget()) || resolveUriAtPoint();
  if (!resolvedSource || !parseNodeUri(resolvedSource)) {
    notifyError("Focus a session, PR, object, worktree, artifact, or workstream first.");
    return;
  }
  const graph = state.graph;
  const nodes = typeof indexGraphNodes === "function" ? indexGraphNodes(graph) : new Map();
  const sourceNode = nodes.get(resolvedSource);
  const candidates = [...nodes.values()]
    .filter((n) => n.uri !== resolvedSource && !n.superseded)
    .map((n) => ({
      uri: n.uri,
      label: n.label,
      badge: n.badge,
      sub: n.sub,
      hay: `${n.label} ${n.sub} ${n.badge} ${n.uri} ${n.url ?? ""}`.toLowerCase(),
    }));

  let selectedUri = "";
  let currentHits = [];
  let selectedIdx = -1;
  let busy = false;
  let closed = false;
  const sheetTag = `link:${crypto.randomUUID()}`;
  const status = createSheetStatus();
  const listNode = el("ul", { class: "plain" });
  const linkBtn = el("button", { type: "button", class: "btn primary", onclick: () => void link() }, "Link");
  const link = async (explicitTarget = null) => {
    if (busy) return;
    const raw = targetBox.value().trim();
    const target = (explicitTarget || (isExternalLinkInput(raw) ? raw : selectedUri || raw)).trim();
    if (!target) {
      status.set("Pick a cataloged node below or enter a URL / owner/repo#N.", true);
      targetBox.focus();
      return;
    }
    busy = true;
    linkBtn.disabled = true;
    status.set("Linking…");
    const res = await daemonAction(
      {
        type: "linkNodes",
        a: resolvedSource,
        b: target,
        note: noteBox.value().trim() || null,
      },
      { quiet: true },
    );
    if (res.ok) {
      if (!closed && state.mode === "sheet" && state.sheetTag === sheetTag) closeSheet();
    } else if (!closed) {
      busy = false;
      linkBtn.disabled = false;
      status.set(res.error ?? "Could not link nodes.", true);
    }
  };

  const syncCandidateSelection = () => {
    selectedUri = selectedIdx >= 0 && currentHits[selectedIdx] ? currentHits[selectedIdx].uri : "";
    const rows = listNode.querySelectorAll(".wk-row");
    rows.forEach((row, idx) => {
      const on = idx === selectedIdx;
      row.classList.toggle("is-current", on);
      row.setAttribute("aria-selected", String(on));
    });
    if (selectedIdx >= 0) rows[selectedIdx]?.scrollIntoView?.({ block: "nearest" });
  };

  const renderCandidates = () => {
    const raw = targetBox.value().trim();
    const q = raw.toLowerCase();
    const tokens = q ? q.split(/\s+/) : [];
    const hits = candidates.filter((c) => tokens.every((t) => c.hay.includes(t))).slice(0, 12);
    currentHits = hits;
    selectedIdx = hits.length === 1 && !isExternalLinkInput(raw) ? 0 : -1;
    selectedUri = selectedIdx >= 0 ? hits[selectedIdx].uri : "";
    fill(
      listNode,
      hits.length === 0
        ? el(
            "li",
            { class: "muted" },
            q
              ? "No cataloged node matches — press Enter to link as a URL or owner/repo#N reference."
              : "No other cataloged nodes yet.",
          )
        : hits.map((c, idx) =>
            el(
              "li",
              {},
              el(
                "button",
                {
                  type: "button",
                  class: `wk-row${idx === selectedIdx ? " is-current" : ""}`,
                  "aria-selected": String(idx === selectedIdx),
                  onclick: () => void link(c.uri),
                },
                el("span", { class: "grey-pill" }, c.badge || "node"),
                el("span", { class: "wk-label" }, c.label),
                c.sub && el("span", { class: "wk-meta" }, clipText(c.sub, 32)),
              ),
            ),
          ),
    );
  };

  const targetBox = textBox({
    label: "Search node or paste URL / owner/repo#N",
    placeholder: "Filter sessions, PRs, Slack, issues… or paste https://… / owner/repo#42",
    hints: [["↓ ↑", "choose"]],
    submit: "link",
    cancel: "close",
    onInput: () => {
      selectedUri = "";
      status.set("");
      renderCandidates();
    },
    onSubmit: () => void link(),
  });
  targetBox.input.addEventListener("keydown", (e) => {
    if (e.isComposing || currentHits.length === 0) return;
    if (e.key === "ArrowDown") {
      e.preventDefault();
      selectedIdx = selectedIdx < 0 ? 0 : Math.min(currentHits.length - 1, selectedIdx + 1);
      syncCandidateSelection();
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      selectedIdx = selectedIdx <= 0 ? -1 : selectedIdx - 1;
      syncCandidateSelection();
    }
  });
  const noteBox = textBox({
    label: "Note (optional)",
    placeholder: "Why these are linked (optional)",
    submit: "link",
    cancel: "close",
    onSubmit: () => void link(),
  });

  renderCandidates();
  openSheet(
    [
      el("h3", { class: "m0" }, `Link “${sourceNode?.label ?? resolvedSource}”`),
      el("p", { class: "muted m0" }, "Creates a bidirectional graph edge visible from both objects."),
      el("label", { class: "field-group" }, "Target node, URL, or owner/repo#N", targetBox.node),
      el("label", { class: "field-group" }, "Note", noteBox.node),
      listNode,
      status.node,
      el(
        "div",
        { class: "chips" },
        linkBtn,
        el("button", { type: "button", class: "btn", onclick: closeSheet }, "Cancel"),
      ),
    ],
    () => {
      closed = true;
    },
    sheetTag,
  );
  targetBox.focus();
}

function drivePrInSession(detail, data) {
  const graph = data ?? state.graph;
  const worktrees = graph?.worktrees ?? [];
  const sessions = graph?.sessions ?? [];
  const edges = graph?.edges ?? [];
  const objUri = `object:${detail.id}`;

  // 1. Prefer a worktree already checked out on this PR's headBranch (or linked via CheckedOutIn).
  let matchedWt = null;
  for (const e of edges) {
    if (e.kind !== "checkedOutIn") continue;
    const other = e.from === objUri ? e.to : e.to === objUri ? e.from : null;
    if (other?.startsWith("worktree:")) {
      matchedWt = worktrees.find((w) => w.id === other.slice(9)) ?? null;
      if (matchedWt) break;
    }
  }
  if (!matchedWt && detail.headBranch) {
    matchedWt =
      worktrees.find(
        (w) =>
          w.branch === detail.headBranch &&
          (!detail.repository || !w.repository || w.repository === detail.repository),
      ) ?? null;
  }

  // 2. Otherwise locate any local worktree / session in the same repository for a sibling worktree.
  let repoCwd = null;
  if (!matchedWt && detail.repository) {
    const repoShort = detail.repository.split("/").pop();
    const sameRepoWt = worktrees.find(
      (w) => w.repository === detail.repository || (repoShort && w.folder === repoShort),
    );
    const sameRepoSess = sessions.find(
      (s) => s.repository === detail.repository || (repoShort && s.folder === repoShort),
    );
    repoCwd = sameRepoWt?.path ?? sameRepoSess?.cwd ?? null;
  }

  const refLabel = shortObjectRef(detail) || detail.label;
  let prompt;
  if (detail.reviewRequested && !detail.authored) {
    prompt = `Review pull request ${detail.label}${detail.url ? ` (${detail.url})` : ""} on branch \`${detail.headBranch ?? "HEAD"}\` against \`${detail.baseBranch ?? "main"}\`. Check the diff for correctness, edge cases, and test coverage, and list concrete review findings.`;
  } else {
    const focus = [];
    if (detail.ciState === "failure") {
      const checks = (detail.anchors ?? [])
        .filter((a) => a.kind === "checkRun")
        .map((a) => a.label)
        .filter(Boolean)
        .slice(0, 4);
      focus.push(checks.length > 0 ? `failing CI (${checks.join(", ")})` : "failing CI checks");
    }
    if (detail.reviewDecision === "changesRequested") focus.push("requested changes");
    if (detail.unresolvedThreads > 0) {
      const files = [...new Set((detail.anchors ?? []).map((a) => a.path).filter(Boolean))].slice(0, 4);
      focus.push(
        `${plural(detail.unresolvedThreads, "unresolved review thread")}${files.length > 0 ? ` (${files.join(", ")})` : ""}`,
      );
    }
    prompt = `Prepare pull request ${detail.label}${detail.url ? ` (${detail.url})` : ""} for merge.${focus.length > 0 ? ` Focus on: ${focus.join("; ")}.` : ""} Inspect the branch state, address open items, and verify that tests pass.`;
  }

  if (matchedWt) {
    chooseHarness(`Drive ${refLabel}`, (harness) =>
      openSpawnSheet({
        harness,
        cwd: matchedWt.path,
        prompt,
        autoLinkUri: objUri,
      }),
    );
  } else if (repoCwd && detail.headBranch) {
    chooseHarness(`Worktree for ${refLabel}`, (harness) =>
      openSpawnWorktreeSheet({
        harness,
        sourceCwd: repoCwd,
        branch: detail.headBranch,
        prompt,
        autoLinkUri: objUri,
      }),
    );
  } else {
    chooseHarness(`Drive ${refLabel}`, (harness) =>
      openSpawnSheet({
        harness,
        cwd: activeSession()?.cwd ?? "",
        prompt,
        autoLinkUri: objUri,
      }),
    );
  }
}

function renderSessionDetailsTab(session, scope, data) {
  const objectsById = new Map(data.objects.map((o) => [o.id, o]));
  const wt = session.worktree;
  const sessionOverlaps =
    scope === "live"
      ? (data.overlaps ?? []).filter((ov) => ov.sessions.includes(session.id))
      : [];
  const summaryText = session.summary?.text ?? null;

  return [
    renderFocusGraphSection(`session:${session.id}`, scope, data, {
      title: "Session Relationship Graph",
    }),
    summaryText &&
      el(
        "div",
        { class: "detail-section meta-card" },
        el("h3", {}, "Summary"),
        el("p", { class: "m0" }, summaryText),
      ),
    scope === "live" &&
      el(
        "div",
        { class: "detail-section" },
        el(
          "div",
          { class: "chips" },
          el(
            "button",
            { type: "button", class: "btn", onclick: () => openLinkNodesSheet(`session:${session.id}`) },
            "+ Link PR / Object…",
          ),
          el(
            "button",
            { type: "button", class: "btn", onclick: () => openWatchSheet({ session: session.id }) },
            "+ Watch",
          ),
          session.unread &&
            el(
              "button",
              { type: "button", class: "btn", onclick: () => void markSessionSeen(session) },
              "Mark Seen",
            ),
          sessionOverlaps.length > 0 &&
            el(
              "button",
              {
                type: "button",
                class: "btn warn",
                onclick: () => chooseOverlap(sessionOverlaps),
              },
              `⚠ ${plural(sessionOverlaps.length, "overlap")}`,
            ),
          el(
            "button",
            {
              type: "button",
              class: "btn",
              onclick: () => openMoveWorkstreamSheet([session.id]),
            },
            "Move Stream…",
          ),
        ),
      ),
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
        el("h3", {}, `Uncommitted Files (${countShown(wt.modifiedFiles.length, wt.dirtyCount)})`),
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

function clickableCardProps(attrs, onActivate) {
  return {
    ...attrs,
    class: attrs.class ? `${attrs.class} entity-card is-clickable` : "entity-card is-clickable",
    tabindex: "0",
    role: "button",
    onclick: onActivate,
    onkeydown: (e) => {
      if (e.key !== "Enter" && e.key !== " ") return;
      if (e.target !== e.currentTarget && e.target?.closest?.("button, a, input, select, textarea")) return;
      e.preventDefault();
      e.stopPropagation();
      onActivate();
    },
  };
}

function renderWorkstreamInPane(container, target) {
  const graph = state.graph;
  const ws = (graph?.workstreams ?? []).find((w) => w.id === target.id);
  const sig = JSON.stringify([
    "workstream",
    target.id,
    graph?.version ?? 0,
    state.graphDepth,
    state.graphIncludeMentioned,
    state.stageWidth,
    navStackSig(),
  ]);
  if (container.dataset.kind === sig) return;
  const sameEntity = container.dataset.entityKey === `workstream:${target.id}`;
  const prevScroll = sameEntity ? (container.querySelector(":scope > .slot-body")?.scrollTop ?? 0) : 0;
  container.dataset.kind = sig;
  container.dataset.entityKey = `workstream:${target.id}`;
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
      renderBreadcrumbs(target),
      el(
        "div",
        { class: "slot-head-top" },
        el("h2", { "data-entity": `workstream:${ws.id}` }, ws.name),
        el("span", { class: "badge" }, ws.status ?? "active"),
        ws.durable && el("span", { class: "grey-pill" }, "durable"),
        ws.inferred && el("span", { class: "grey-pill" }, "model grouped"),
        el("span", { class: "grey-pill" }, plural(members.length, "session")),
        el(
          "button",
          {
            type: "button",
            class: "btn primary",
            title: "Spawn a new ACP session seeded with this workstream's decisions & objects",
            onclick: () => newSession({ workstream: ws.id }),
          },
          "+ ACP in Stream",
        ),
        el(
          "button",
          {
            type: "button",
            class: "btn",
            onclick: () => openWorkstreamSheet(ws),
          },
          ws.durable ? "Edit Memory…" : "Promote & Pin Memory…",
        ),
        wsOverlaps.length > 0 &&
          el(
            "button",
            {
              type: "button",
              class: "btn warn",
              onclick: () => chooseOverlap(wsOverlaps, (ov) => openConsolidateSheet(ov.sessions)),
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
      renderFocusGraphSection(`workstream:${ws.id}`, "live", graph, {
        title: "Workstream Graph",
      }),
      ws.decisions &&
        el(
          "div",
          { class: "detail-section" },
          el("h3", {}, "Pinned Decisions & Invariants"),
          el("div", { class: "decisions-box" }, renderMarkdown(ws.decisions)),
        ),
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
                clickableCardProps({}, () =>
                  openTarget({ type: "overlap", id: overlapId(ov), scope: "live" }),
                ),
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
        el("h3", {}, "Active Sessions in Workstream"),
        members.length === 0
          ? el("p", { class: "muted" }, "No live sessions currently running in this workstream.")
          : el(
              "div",
              { class: "entity-grid" },
              members.map((s) => renderSessionSummaryCard(s, objectsById, "live")),
            ),
      ),
      (ws.closedSessions?.length ?? 0) > 0 &&
        el(
          "div",
          { class: "detail-section" },
          el("h3", {}, `Remembered Closed Sessions (${ws.closedSessions.length})`),
          el(
            "div",
            { class: "chips" },
            ws.closedSessions.map((sid) =>
              el(
                "button",
                {
                  type: "button",
                  class: "chip",
                  onclick: () => openTarget({ type: "session", id: sid, scope: "history" }),
                },
                el("span", { class: "label mono" }, sid),
              ),
            ),
          ),
        ),
    ),
  );
  if (sameEntity && prevScroll > 0) {
    const body = container.querySelector(":scope > .slot-body");
    if (body) body.scrollTop = prevScroll;
  }
}

function focusGraphSignature(graph, focusUri, layout = undefined) {
  if (!graph || !focusUri) return null;
  if (typeof retopologizeAround === "function") {
    return focusLayoutSignature(layout !== undefined ? layout : focusLayoutFor(graph, focusUri));
  }
  return (graph.edges ?? [])
    .filter((e) => e.from === focusUri || e.to === focusUri)
    .map((e) => [e.from, e.to, e.kind, e.label, e.manual]);
}

async function renderWorktreeInPane(container, target) {
  const graph = state.graph;
  const wt = (graph?.worktrees ?? []).find((w) => w.id === target.id);
  const entityKey = `worktree:${target.id}`;
  const sessionsById = new Map((graph?.sessions ?? []).map((s) => [s.id, s]));
  const wtSessionsSig = (wt?.sessions ?? []).map((id) => {
    const s = sessionsById.get(id);
    return s ? [s.id, s.title, s.activity, s.modified, s.branch, s.worktree?.dirtyCount ?? 0, s.objects.length] : [id];
  });
  const fetchStamp = wt
    ? JSON.stringify([wt.id, wt.path, wt.headOid, wt.branch, wt.dirtyCount, wt.modifiedFiles ?? []])
    : null;
  const preLayout = focusLayoutFor(graph, entityKey);
  const key = JSON.stringify([
    entityKey,
    wt ?? null,
    wtSessionsSig,
    focusGraphSignature(graph, entityKey, preLayout),
    state.graphDepth,
    state.graphIncludeMentioned,
    state.stageWidth,
    navStackSig(),
  ]);
  if (container.dataset.kind === key) return;
  const sameEntity = container.dataset.entityKey === entityKey;
  container.dataset.kind = key;
  container.dataset.entityKey = entityKey;
  paneEntityAbort?.abort();
  paneEntityAbort = null;
  if (!wt) {
    fill(container, el("div", { class: "slot-body" }, el("p", { class: "muted" }, "Worktree is no longer active.")));
    return;
  }
  const cached = cacheGet(worktreeDiffCache, wt.id);
  let diff = cached && cached.stamp === fetchStamp ? cached.diff : undefined;
  let diffError = null;
  if (diff === undefined) {
    if (!sameEntity) {
      fill(container, el("div", { class: "slot-body" }, el("p", { class: "muted" }, "Reading uncommitted diff hunks…")));
    }
    diff = null;
    const abort = new AbortController();
    paneEntityAbort = abort;
    try {
      const resp = await fetch(`/api/worktrees/${encodeURIComponent(wt.id)}/diff`, {
        signal: abort.signal,
      });
      if (container.dataset.kind !== key) return;
      if (resp.ok) {
        diff = await resp.json();
        cacheSet(worktreeDiffCache, wt.id, { stamp: fetchStamp, diff }, ENTITY_CACHE_MAX);
      } else {
        diffError = `Could not read git diff for this worktree (${resp.status}).`;
      }
    } catch {
      if (container.dataset.kind !== key) return;
      diffError = "Could not reach the Switchboard daemon.";
    } finally {
      if (paneEntityAbort === abort) paneEntityAbort = null;
    }
  }
  const liveGraph = state.graph ?? graph;
  const liveSessionsById = new Map((liveGraph?.sessions ?? []).map((s) => [s.id, s]));
  const objectsById = new Map((liveGraph?.objects ?? []).map((o) => [o.id, o]));
  const wtSessions = (wt.sessions ?? []).map((id) => liveSessionsById.get(id)).filter(Boolean);
  const rootClean = wt.path.replace(/\/$/, "");
  const prevScroll = sameEntity ? (container.querySelector(":scope > .slot-body")?.scrollTop ?? 0) : 0;

  fill(
    container,
    el(
      "div",
      { class: "slot-head" },
      renderBreadcrumbs(target),
      el(
        "div",
        { class: "slot-head-top" },
        el("span", { class: `dot ${wt.dirtyCount > 0 ? "draft" : "open"}` }),
        el("h2", { class: "mono", "data-entity": `worktree:${wt.id}` }, wt.folder),
        wt.branch && el("span", { class: "grey-pill" }, wt.branch),
        wt.headOid && el("span", { class: "grey-pill mono", title: "Checked-out commit" }, `HEAD ${wt.headOid}`),
        wt.ahead > 0 && el("span", { class: "badge ok" }, `↑${wt.ahead}`),
        wt.behind > 0 && el("span", { class: "badge warn" }, `↓${wt.behind}`),
        el(
          "button",
          {
            type: "button",
            class: "btn primary",
            onclick: () => newWorktreeSession(wt.path),
          },
          "+ Sibling Worktree ACP",
        ),
        el(
          "button",
          {
            type: "button",
            class: "btn",
            onclick: () => openEditorPath(wt.path, null),
          },
          "Open in editor",
        ),
        el(
          "button",
          {
            type: "button",
            class: "btn",
            onclick: () => insertMentionIntoActiveComposer(`@worktree:${wt.id}`),
          },
          "@ Mention",
        ),
      ),
    ),
    el(
      "div",
      { class: "slot-body" },
      renderFocusGraphSection(`worktree:${wt.id}`, "live", liveGraph, {
        title: "Worktree Graph",
        layout: liveGraph === graph ? preLayout : undefined,
      }),
      wtSessions.length > 0 &&
        el(
          "div",
          { class: "detail-section" },
          el("h3", {}, `Sessions in This Worktree (${wtSessions.length})`),
          el(
            "div",
            { class: "entity-grid" },
            wtSessions.map((s) => renderSessionSummaryCard(s, objectsById, "live")),
          ),
        ),
      el(
        "div",
        { class: "detail-section" },
        el("h3", {}, `Uncommitted Files (${diff ? countShown(diff.files.length, wt.dirtyCount) : wt.dirtyCount})`),
        diff?.truncated && el("p", { class: "muted" }, "Diff truncated because it exceeds the display limit."),
        !diff
          ? loadFailedNode(diffError ?? "Could not read git diff for this worktree.", () => {
              delete container.dataset.kind;
              void renderWorktreeInPane(container, target);
            })
          : diff.files.length === 0
            ? el("p", { class: "muted" }, "Working tree is clean.")
            : diff.files.map((file) => {
                const abs = `${rootClean}/${file.path}`;
                return el(
                  "section",
                  { class: "wt-file-card" },
                  el(
                    "div",
                    { class: "rail-row" },
                    editorLink(abs, file.hunks[0]?.startLine ?? null, el("strong", { class: "mono" }, file.path)),
                    (file.writers ?? []).map((sid) =>
                      el(
                        "button",
                        {
                          type: "button",
                          class: "grey-pill",
                          onclick: () => openTarget({ type: "session", id: sid, scope: "live" }),
                        },
                        `edited by ${liveSessionsById.get(sid)?.title ?? sid}`,
                      ),
                    ),
                  ),
                  file.hunks.map((hunk) =>
                    el(
                      "div",
                      { class: "wt-hunk" },
                      el(
                        "div",
                        { class: "rail-row" },
                        el("span", { class: "mono muted grow" }, hunk.header),
                        editorLink(abs, hunk.startLine, `Open line ${hunk.startLine}`),
                      ),
                      el("pre", {}, el("code", {}, mdDiffLines(hunk.text))),
                    ),
                  ),
                );
              }),
      ),
    ),
  );
  if (sameEntity && prevScroll > 0) {
    const body = container.querySelector(":scope > .slot-body");
    if (body) body.scrollTop = prevScroll;
  }
}

async function renderArtifactInPane(container, target) {
  const graph = state.graph;
  const art = (graph?.artifacts ?? []).find((a) => a.id === target.id);
  const entityKey = `artifact:${target.id}`;
  const sessionsById = new Map((graph?.sessions ?? []).map((s) => [s.id, s]));
  const writersSig = (art?.sessions ?? []).map((id) => {
    const s = sessionsById.get(id);
    return s ? [s.id, s.title, s.activity, s.modified, s.branch] : [id];
  });
  const fetchStamp = art ? JSON.stringify([art.id, art.path, art.modified, art.kind]) : null;
  const preLayout = focusLayoutFor(graph, entityKey);
  const key = JSON.stringify([
    entityKey,
    art ?? null,
    writersSig,
    focusGraphSignature(graph, entityKey, preLayout),
    state.graphDepth,
    state.graphIncludeMentioned,
    state.stageWidth,
    navStackSig(),
  ]);
  if (container.dataset.kind === key) return;
  const sameEntity = container.dataset.entityKey === entityKey;
  container.dataset.kind = key;
  container.dataset.entityKey = entityKey;
  paneEntityAbort?.abort();
  paneEntityAbort = null;
  if (!art) {
    fill(container, el("div", { class: "slot-body" }, el("p", { class: "muted" }, "Artifact no longer listed.")));
    return;
  }
  const cached = cacheGet(artifactDetailCache, art.id);
  let detail = cached && cached.stamp === fetchStamp ? cached.detail : undefined;
  let detailError = null;
  if (detail === undefined) {
    if (!sameEntity) {
      fill(container, el("div", { class: "slot-body" }, el("p", { class: "muted" }, "Loading artifact…")));
    }
    detail = null;
    const abort = new AbortController();
    paneEntityAbort = abort;
    try {
      const resp = await fetch(`/api/artifacts/${encodeURIComponent(art.id)}`, {
        signal: abort.signal,
      });
      if (container.dataset.kind !== key) return;
      if (resp.ok) {
        detail = await resp.json();
        cacheSet(artifactDetailCache, art.id, { stamp: fetchStamp, detail }, ENTITY_CACHE_MAX);
      } else {
        detailError = `Could not read artifact file (${resp.status}).`;
      }
    } catch {
      if (container.dataset.kind !== key) return;
      detailError = "Could not reach the Switchboard daemon.";
    } finally {
      if (paneEntityAbort === abort) paneEntityAbort = null;
    }
  }
  const liveGraph = state.graph ?? graph;
  const liveSessionsById = new Map((liveGraph?.sessions ?? []).map((s) => [s.id, s]));
  const objectsById = new Map((liveGraph?.objects ?? []).map((o) => [o.id, o]));
  const writers = (art.sessions ?? []).map((id) => liveSessionsById.get(id)).filter(Boolean);
  const prevScroll = sameEntity ? (container.querySelector(":scope > .slot-body")?.scrollTop ?? 0) : 0;

  fill(
    container,
    el(
      "div",
      { class: "slot-head" },
      renderBreadcrumbs(target),
      el(
        "div",
        { class: "slot-head-top" },
        el("h2", { "data-entity": `artifact:${art.id}` }, art.title),
        el("span", { class: "grey-pill" }, art.kind),
        el(
          "button",
          { type: "button", class: "btn primary", onclick: () => openEditorPath(art.path, null) },
          "Open in editor",
        ),
        el(
          "button",
          {
            type: "button",
            class: "btn",
            onclick: () => insertMentionIntoActiveComposer(`@artifact:${art.id}`),
          },
          "@ Mention",
        ),
      ),
      el("div", { class: "slot-meta mono" }, art.displayPath),
    ),
    el(
      "div",
      { class: "slot-body" },
      renderFocusGraphSection(`artifact:${art.id}`, "live", liveGraph, {
        title: "Artifact Graph",
        layout: liveGraph === graph ? preLayout : undefined,
      }),
      writers.length > 0 &&
        el(
          "div",
          { class: "detail-section" },
          el("h3", {}, "Backtraced Sessions"),
          el(
            "div",
            { class: "entity-grid" },
            writers.map((s) => renderSessionSummaryCard(s, objectsById, "live")),
          ),
        ),
      el(
        "div",
        { class: "detail-section" },
        !detail
          ? loadFailedNode(detailError ?? "Could not read artifact file.", () => {
              delete container.dataset.kind;
              void renderArtifactInPane(container, target);
            })
          : art.kind === "plan" || art.kind === "doc"
            ? renderMarkdown(detail.content)
            : el("pre", {}, detail.content),
      ),
    ),
  );
  if (sameEntity && prevScroll > 0) {
    const body = container.querySelector(":scope > .slot-body");
    if (body) body.scrollTop = prevScroll;
  }
}

function renderWatchInPane(container, target) {
  const graph = state.graph;
  const w = (graph?.watches ?? []).find((x) => x.id === target.id);
  const entityKey = `watch:${target.id}`;
  const sig = JSON.stringify([entityKey, graph?.version ?? 0, navStackSig()]);
  if (container.dataset.kind === sig) return;
  const sameEntity = container.dataset.entityKey === entityKey;
  const prevScroll = sameEntity ? (container.querySelector(":scope > .slot-body")?.scrollTop ?? 0) : 0;
  container.dataset.kind = sig;
  container.dataset.entityKey = entityKey;
  if (!w) {
    fill(container, el("div", { class: "slot-body" }, el("p", { class: "muted" }, "Watch has been removed.")));
    return;
  }
  const sessionsById = new Map((graph?.sessions ?? []).map((s) => [s.id, s]));
  const objectsById = new Map((graph?.objects ?? []).map((o) => [o.id, o]));
  const targetSess = sessionsById.get(w.targetSession);
  const firedEvents = (graph?.watchEvents ?? []).filter((ev) => ev.watchId === w.id);
  const tone = w.status === "active" ? "ok" : w.status === "triggered" ? "warn" : "";

  fill(
    container,
    el(
      "div",
      { class: "slot-head" },
      renderBreadcrumbs(target),
      el(
        "div",
        { class: "slot-head-top" },
        el("span", { class: `badge ${tone}` }, w.status),
        el("h2", { "data-entity": `watch:${w.id}` }, w.trigger.condition),
        el("span", { class: "grey-pill" }, w.repeat),
        w.trigger.predicate
          ? el("span", { class: "badge ok" }, `fast rule: ${w.trigger.predicate}`)
          : w.trigger.compiledByModel && el("span", { class: "grey-pill" }, "LLM evaluated"),
        el(
          "button",
          {
            type: "button",
            class: "btn primary",
            onclick: () =>
              void daemonAction({ type: "updateWatch", id: w.id, evaluateNow: true }),
          },
          "Evaluate Now",
        ),
        el(
          "button",
          {
            type: "button",
            class: "btn",
            onclick: () =>
              void daemonAction({
                type: "updateWatch",
                id: w.id,
                status: w.status === "active" ? "paused" : "active",
              }),
          },
          w.status === "active" ? "Pause" : "Resume",
        ),
        el(
          "button",
          {
            type: "button",
            class: "btn bad",
            onclick: async () => {
              const res = await daemonAction({ type: "deleteWatch", id: w.id });
              if (res.ok) setRailMode("watches");
            },
          },
          "Delete",
        ),
      ),
      el(
        "div",
        { class: "session-summary-card" },
        el("p", { class: "session-short-summary" }, `Watch: “${w.rawText}”`),
        el("p", { class: "session-full-summary" }, `Follow-up prompt template: ${w.trigger.promptTemplate}`),
      ),
    ),
    el(
      "div",
      { class: "slot-body" },
      el(
        "div",
        { class: "detail-section meta-card" },
        el("h3", {}, "Watch Trigger"),
        el(
          "dl",
          { class: "kv m0" },
          el("dt", {}, "Events"),
          el("dd", {}, w.trigger.on.join(", ")),
          w.trigger.predicate && [el("dt", {}, "Predicate"), el("dd", { class: "mono" }, w.trigger.predicate)],
          w.trigger.subjectUri && [
            el("dt", {}, "Watched Subject"),
            el(
              "dd",
              {},
              el(
                "button",
                {
                  type: "button",
                  class: "inline-link",
                  onclick: () => openEntityUri(w.trigger.subjectUri),
                },
                w.trigger.subjectLabel ?? w.trigger.subjectUri,
              ),
            ),
          ],
          el("dt", {}, "Times Triggered"),
          el("dd", {}, String(w.fireCount)),
          w.lastReason && [el("dt", {}, "Latest Evaluation"), el("dd", {}, w.lastReason)],
        ),
      ),
      targetSess &&
        el(
          "div",
          { class: "detail-section" },
          el("h3", {}, "Target Session"),
          renderSessionSummaryCard(targetSess, objectsById, "live"),
        ),
      el(
        "div",
        { class: "detail-section" },
        el("h3", {}, `Triggered Actions (${firedEvents.length})`),
        firedEvents.length === 0
          ? el("p", { class: "muted" }, "No actions triggered yet.")
          : firedEvents.map((ev) => {
              const failed = ev.deliveryStatus?.startsWith("failed:");
              return el(
                "div",
                { class: "watch-card" },
                el(
                  "div",
                  { class: "rail-row" },
                  el("span", { class: `badge ${failed ? "bad" : "ok"}` }, ev.deliveryStatus),
                  el("strong", {}, ev.reason),
                  el("span", { class: "muted" }, ago(ev.firedAt * 1000)),
                ),
                renderMarkdown(ev.promptSent),
              );
            }),
      ),
    ),
  );
  if (sameEntity && prevScroll > 0) {
    const body = container.querySelector(":scope > .slot-body");
    if (body) body.scrollTop = prevScroll;
  }
}

function renderOverlapInPane(container, target) {
  const graph = state.graph;
  const ov = (graph?.overlaps ?? []).find((o) => overlapId(o) === target.id);
  const entityKey = `overlap:${target.id}`;
  const sig = JSON.stringify([entityKey, graph?.version ?? 0, navStackSig()]);
  if (container.dataset.kind === sig) return;
  const sameEntity = container.dataset.entityKey === entityKey;
  const prevScroll = sameEntity ? (container.querySelector(":scope > .slot-body")?.scrollTop ?? 0) : 0;
  container.dataset.kind = sig;
  container.dataset.entityKey = entityKey;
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
      renderBreadcrumbs(target),
      el(
        "div",
        { class: "slot-head-top" },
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
  if (sameEntity && prevScroll > 0) {
    const body = container.querySelector(":scope > .slot-body");
    if (body) body.scrollTop = prevScroll;
  }
}

function renderSessionSummaryCard(s, objectsById, scope, extraTag = null) {
  const headline = sessionHeadline(s);
  const dirty = s.worktree?.dirtyCount ?? 0;
  return el(
    "div",
    clickableCardProps(
      { "data-entity": `${scope === "history" ? "history" : "session"}:${s.id}` },
      () => openTarget({ type: "session", id: s.id, scope }),
    ),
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

/** Backtraces an Object (`SPC p` / `SPC r` / `SPC o` -> Enter) with an
 * interactive focus-centered relationship graph, self metadata, external link,
 * status/checks/threads, every connected session, worktree, and sibling object. */
async function renderObjectInPane(container, target) {
  const data = scopeData(target.scope) ?? state.graph;
  const entityKey = `object:${target.scope}:${target.id}`;
  const targetFocusUri = `object:${target.id}`;
  const obj = (data?.objects ?? []).find((o) => o.id === target.id) ?? null;
  const touchingSessions = (data?.sessions ?? []).flatMap((s) => {
    const edge = s.objects.find((e) => e.object === target.id);
    return edge ? [[s.id, s.title, s.activity, s.modified, edge.kind, edge.main]] : [];
  });
  const fetchStamp = JSON.stringify([target.scope, target.id, obj, touchingSessions]);
  const preLayout = focusLayoutFor(data, targetFocusUri);
  const key = JSON.stringify([
    entityKey,
    fetchStamp,
    focusGraphSignature(data, targetFocusUri, preLayout),
    state.graphDepth,
    state.graphIncludeMentioned,
    state.stageWidth,
    navStackSig(),
  ]);
  if (container.dataset.kind === key) return;
  const sameEntity = container.dataset.entityKey === entityKey;
  container.dataset.kind = key;
  container.dataset.entityKey = entityKey;
  paneEntityAbort?.abort();
  paneEntityAbort = null;
  const cacheKey = `${target.scope}:${target.id}`;
  const cached = cacheGet(objectDetailCache, cacheKey);
  let detail = cached && cached.stamp === fetchStamp ? cached.detail : null;
  if (!detail) {
    if (!sameEntity) {
      fill(
        container,
        el("div", { class: "slot-body" }, el("p", { class: "muted" }, "Loading object details…")),
      );
    }
    // Replaces even this object's earlier content, which would pass for current.
    const failed = (why) => {
      fill(
        container,
        el(
          "div",
          { class: "slot-body" },
          loadFailedNode(why, () => {
            delete container.dataset.kind;
            delete container.dataset.entityKey;
            void renderObjectInPane(container, target);
          }),
        ),
      );
    };
    const abort = new AbortController();
    paneEntityAbort = abort;
    try {
      const resp = await fetch(`/api/objects/${encodeURIComponent(target.id)}?scope=${target.scope}`, {
        signal: abort.signal,
      });
      if (container.dataset.kind !== key) return;
      if (resp.status === 404) {
        fill(
          container,
          el("div", { class: "slot-body" }, el("p", { class: "muted" }, "Object no longer linked.")),
        );
        return;
      }
      if (!resp.ok) {
        failed(`Could not load this object (${resp.status}).`);
        return;
      }
      detail = await resp.json();
      cacheSet(objectDetailCache, cacheKey, { stamp: fetchStamp, detail }, ENTITY_CACHE_MAX);
    } catch {
      if (container.dataset.kind !== key) return;
      failed("Could not reach the Switchboard daemon.");
      return;
    } finally {
      if (paneEntityAbort === abort) paneEntityAbort = null;
    }
    if (container.dataset.kind !== key) return;
  }

  const liveData = scopeData(target.scope) ?? state.graph;
  const sessionsById = new Map((liveData?.sessions ?? []).map((s) => [s.id, s]));
  const objectsById = new Map((liveData?.objects ?? []).map((o) => [o.id, o]));
  const source = detail.resolution?.resolved;
  const unresolvedReason = detail.resolution?.unresolved?.reason;
  const inference = detail.inference;
  const focusUri = `object:${detail.id}`;
  const layout =
    liveData === data && focusUri === targetFocusUri
      ? preLayout
      : focusLayoutFor(liveData, focusUri);

  // Build unified connected objects list: direct graph edges first (stacked PRs,
  // closes issue, Slack discussedIn, manual links), then session co-references.
  const connectedMap = new Map(); // objectId -> { obj, reasons: Set<string>, manual: boolean }
  const noteConnected = (otherObj, why, manual = false) => {
    if (!otherObj || otherObj.id === detail.id) return;
    let entry = connectedMap.get(otherObj.id);
    if (!entry) {
      entry = { obj: otherObj, reasons: new Set(), manual: false };
      connectedMap.set(otherObj.id, entry);
    }
    if (why) entry.reasons.add(why);
    if (manual) entry.manual = true;
  };

  for (const item of [...(layout?.neighbors.prs ?? []), ...(layout?.neighbors.objects ?? [])]) {
    const label = item.edge.label || RELATION_LABEL[item.edge.kind] || item.edge.kind;
    noteConnected(item.node.data, label, Boolean(item.edge.manual));
  }
  for (const os of detail.sessions) {
    if (ORDER.indexOf(os.kind) < ORDER.indexOf("viewed")) continue;
    const sess = sessionsById.get(os.session);
    if (!sess) continue;
    for (const edge of sess.objects) {
      if (edge.object === detail.id) continue;
      if (ORDER.indexOf(edge.kind) < ORDER.indexOf("viewed")) continue;
      const other = objectsById.get(edge.object);
      if (other) noteConnected(other, `via ${sess.title}`, false);
    }
  }
  const connectedObjects = [...connectedMap.values()];

  // Merge detail.sessions with any manual node_edges sessions.
  const manualSessionIds = new Set(
    (layout?.neighbors.sessions ?? [])
      .filter((e) => e.edge.manual)
      .map((e) => e.node.id),
  );
  const seenSessionIds = new Set(detail.sessions.map((s) => s.session));
  const extraManualSessions = (layout?.neighbors.sessions ?? []).filter(
    (e) => !seenSessionIds.has(e.node.id),
  );

  // Locate a local worktree root (checked-out worktree first, else touching session cwd)
  // so PR review-thread file:line anchors open directly in emacsclient.
  const checkedOutWt = layout?.neighbors.worktrees?.[0]?.node?.data ?? null;
  const firstSessionCwd =
    checkedOutWt?.path ??
    detail.sessions
      .map((os) => sessionsById.get(os.session)?.cwd)
      .find((cwd) => cwd?.startsWith("/"));

  const isPr = detail.kind === "pullRequest" || detail.kind === "issueOrPullRequest";
  const driveLabel =
    isPr && detail.reviewRequested && !detail.authored ? "+ Review in Session" : "+ Drive in Session";
  const prevScroll = sameEntity ? (container.querySelector(":scope > .slot-body")?.scrollTop ?? 0) : 0;

  let eager = 3;
  fill(
    container,
    el(
      "div",
      { class: "slot-head" },
      renderBreadcrumbs(target),
      el(
        "div",
        { class: "slot-head-top" },
        el("span", { class: `dot ${objectDotClass(detail)}` }),
        el("h2", {}, detail.title),
        el(
          "div",
          { class: "slot-head-controls" },
          el("span", { class: "grey-pill" }, KIND[detail.kind] ?? detail.kind),
          detail.repository && el("span", { class: "grey-pill mono" }, detail.repository),
          el("span", { class: "grey-pill" }, detail.state),
          detail.authored && el("span", { class: "grey-pill" }, "mine"),
          detail.reviewRequested && el("span", { class: "badge warn" }, "review requested"),
          detail.inferred && el("span", { class: "badge warn" }, "inferred"),
          detail.ciState && el("span", { class: `badge ${formatCi(detail.ciState).tone}` }, formatCi(detail.ciState).text),
          detail.reviewDecision &&
            (() => {
              const rd = formatReviewDecision(detail.reviewDecision);
              return el("span", { class: `badge${rd.tone ? ` ${rd.tone}` : ""}` }, rd.text);
            })(),
          isPr
            ? el(
                "button",
                {
                  type: "button",
                  class: "btn primary",
                  title: "Start a backlinked local session to drive or review this PR",
                  onclick: () => drivePrInSession(detail, liveData),
                },
                driveLabel,
              )
            : el(
                "button",
                {
                  type: "button",
                  class: "btn primary",
                  title: "Start a local session linked to this object",
                  onclick: () =>
                    chooseHarness(`Work on ${detail.label}`, (harness) =>
                      openSpawnSheet({
                        harness,
                        cwd: firstSessionCwd ?? activeSession()?.cwd ?? "",
                        prompt: `Context: ${detail.label}${detail.url ? ` (${detail.url})` : ""}\n\n`,
                        autoLinkUri: focusUri,
                      }),
                    ),
                },
                "+ Start Session",
              ),
          el(
            "button",
            {
              type: "button",
              class: "btn",
              title: "Link to any session, PR, Slack thread, issue, or URL (SPC g l)",
              onclick: () => openLinkNodesSheet(focusUri),
            },
            "+ Link…",
          ),
          el(
            "button",
            {
              type: "button",
              class: "btn",
              onclick: () =>
                openWatchSheet({
                  session: detail.sessions[0]?.session ?? activeSession()?.id ?? null,
                  text: `When CI finishes or review changes on ${shortObjectRef(detail) || detail.label}, inspect the update and follow up`,
                }),
            },
            "+ Watch",
          ),
          el(
            "button",
            {
              type: "button",
              class: "btn",
              onclick: () => {
                const num = /^#(\d+)\b/.exec(detail.label);
                const tok = num && isPr ? `@pr#${num[1]}` : `@object:${detail.id}`;
                insertMentionIntoActiveComposer(tok);
              },
            },
            "@ Mention",
          ),
          detail.url &&
            el(
              "button",
              { type: "button", class: "btn", onclick: () => openExternalUrl(detail.url) },
              "Open in Browser (o)",
            ),
        ),
      ),
      unresolvedReason &&
        el(
          "div",
          { class: "slot-meta" },
          el("span", { class: "badge warn" }, "unresolved"),
          " ",
          unresolvedReason,
        ),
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
      // 1. Focus-centered Re-Topological Relationship Graph
      renderFocusGraphSection(focusUri, target.scope, liveData, {
        title: "Relationship Graph",
        layout,
      }),

      // 2. Backtraced & Linked Sessions
      el(
        "div",
        { class: "detail-section" },
        el("h3", {}, `Linked Sessions (${detail.sessions.length + extraManualSessions.length})`),
        detail.sessions.length === 0 && extraManualSessions.length === 0
          ? el("p", { class: "muted" }, "No local sessions linked yet — click “+ Drive in Session” or “+ Link…” above.")
          : el(
              "div",
              { class: "entity-grid" },
              detail.sessions.map((entry) => {
                const fullSess = sessionsById.get(entry.session);
                const isManual = entry.kind === "pinned" || manualSessionIds.has(entry.session);
                const relTag = el(
                  "span",
                  { class: "rail-row" },
                  el("span", { class: `tag ${entry.kind}` }, LINKS[entry.kind]?.tag ?? entry.kind),
                  isManual &&
                    el(
                      "button",
                      {
                        type: "button",
                        class: "grey-pill",
                        title: "Unlink session",
                        onclick: (e) => {
                          e.stopPropagation();
                          void daemonAction({
                            type: "unlinkNodes",
                            a: `session:${entry.session}`,
                            b: focusUri,
                          });
                        },
                      },
                      "× unlink",
                    ),
                );
                if (fullSess) {
                  return renderSessionSummaryCard(fullSess, objectsById, target.scope, relTag);
                }
                return el(
                  "div",
                  clickableCardProps({}, () =>
                    openTarget({ type: "session", id: entry.session, scope: target.scope }),
                  ),
                  el("div", { class: "rail-row" }, el("strong", { class: "rail-title" }, entry.title), relTag),
                );
              }),
              extraManualSessions.map((entry) => {
                const s = entry.node.data;
                const relTag = el(
                  "span",
                  { class: "rail-row" },
                  el("span", { class: "tag pinned" }, entry.edge.label || "linked"),
                  el(
                    "button",
                    {
                      type: "button",
                      class: "grey-pill",
                      onclick: (e) => {
                        e.stopPropagation();
                        void daemonAction({ type: "unlinkNodes", a: entry.node.uri, b: focusUri });
                      },
                    },
                    "× unlink",
                  ),
                );
                return renderSessionSummaryCard(s, objectsById, target.scope, relTag);
              }),
            ),
      ),

      // 3. Connected Objects (Stacked PRs, Closed Issues, Slack Threads, Manual Links, Co-referenced)
      el(
        "div",
        { class: "detail-section" },
        el("h3", {}, `Connected Objects (${connectedObjects.length})`),
        connectedObjects.length === 0
          ? el("p", { class: "muted" }, "No sibling PRs, issues, or threads connected yet.")
          : el(
              "div",
              { class: "entity-grid" },
              connectedObjects.map(({ obj, reasons, manual }) =>
                el(
                  "div",
                  clickableCardProps({ "data-entity": `object:${obj.id}` }, () =>
                    openTarget({ type: "object", id: obj.id, scope: target.scope }),
                  ),
                  el(
                    "div",
                    { class: "rail-row" },
                    el("span", { class: `dot ${objectDotClass(obj)}` }),
                    el("strong", { class: "rail-title" }, obj.label),
                    el("span", { class: "grey-pill" }, KIND[obj.kind] ?? obj.kind),
                    manual &&
                      el(
                        "button",
                        {
                          type: "button",
                          class: "grey-pill",
                          title: "Remove manual link",
                          onclick: (e) => {
                            e.stopPropagation();
                            void daemonAction({
                              type: "unlinkNodes",
                              a: focusUri,
                              b: `object:${obj.id}`,
                            });
                          },
                        },
                        "× unlink",
                      ),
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
                  el("div", { class: "slot-meta" }, [...reasons].slice(0, 3).join(" · ")),
                ),
              ),
            ),
      ),

      // 4. Local Worktrees & Artifacts connected to this object
      ((layout?.neighbors.worktrees?.length ?? 0) > 0 ||
        (layout?.neighbors.artifacts?.length ?? 0) > 0) &&
        el(
          "div",
          { class: "detail-section" },
          el("h3", {}, "Local Worktrees & Artifacts"),
          el(
            "div",
            { class: "entity-grid" },
            (layout?.neighbors.worktrees ?? []).map((entry) => {
              const wt = entry.node.data;
              const edgeLabel = entry.edge.label || RELATION_LABEL[entry.edge.kind] || "worktree";
              return el(
                "div",
                clickableCardProps({ "data-entity": entry.node.uri }, () =>
                  openTarget({ type: "worktree", id: wt.id, scope: "live" }),
                ),
                el(
                  "div",
                  { class: "rail-row" },
                  el("span", { class: `dot ${wt.dirtyCount > 0 ? "draft" : "open"}` }),
                  el("strong", { class: "rail-title mono" }, wt.folder),
                  wt.branch && el("span", { class: "grey-pill" }, wt.branch),
                  edgeLabel !== wt.branch && el("span", { class: "grey-pill" }, edgeLabel),
                ),
                el("div", { class: "slot-meta mono" }, wt.path),
              );
            }),
            (layout?.neighbors.artifacts ?? []).map((entry) => {
              const art = entry.node.data;
              return el(
                "div",
                clickableCardProps({ "data-entity": entry.node.uri }, () =>
                  openTarget({ type: "artifact", id: art.id, scope: "live" }),
                ),
                el(
                  "div",
                  { class: "rail-row" },
                  el("strong", { class: "rail-title" }, art.title),
                  el("span", { class: "grey-pill" }, art.kind),
                ),
                el("div", { class: "slot-meta mono" }, art.displayPath),
              );
            }),
          ),
        ),

      // 5. Self Metadata Card
      el(
        "div",
        { class: "detail-section meta-card" },
        el("h3", {}, "Object Metadata"),
        el(
          "dl",
          { class: "kv m0" },
          el("dt", {}, "Key"),
          el("dd", { class: "mono" }, detail.key),
          detail.repository && [el("dt", {}, "Repository"), el("dd", { class: "mono" }, detail.repository)],
          el("dt", {}, "Status"),
          el(
            "dd",
            {},
            [
              detail.state,
              detail.ciState && `CI ${detail.ciState}`,
              formatReviewDecision(detail.reviewDecision)?.text,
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
          (detail.author ?? source?.author) && [
            el("dt", {}, "Author"),
            el("dd", {}, detail.author ?? source.author),
          ],
          (detail.updatedAt ?? source?.updatedAt) && [
            el("dt", {}, "Updated"),
            el("dd", {}, when(detail.updatedAt ?? source.updatedAt)),
          ],
          inference?.channel && [el("dt", {}, "Slack channel"), el("dd", {}, inference.channel)],
          inference?.participants?.length > 0 && [
            el("dt", {}, "Participants"),
            el("dd", {}, inference.participants.join(", ")),
          ],
          inference?.basis && [el("dt", {}, "Inferred from"), el("dd", {}, inference.basis)],
          detail.url && [el("dt", {}, "Link"), el("dd", {}, externalLink(detail.url, detail.url))],
        ),
      ),

      // 6. Transcript Evidence & Unpin Controls
      detail.sessions.length > 0 &&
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
  if (sameEntity && prevScroll > 0) {
    const body = container.querySelector(":scope > .slot-body");
    if (body) body.scrollTop = prevScroll;
  }
}

function renderSightingItem(objectId, scope, sighting, eager) {
  const holder = el("div", {});
  const cacheKey = `${scope}:${objectId}:${sighting.index}:${sighting.entryId ?? ""}`;
  const renderEntry = (entry) => {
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
  const load = async (full) => {
    const cached = cacheGet(sightingCache, cacheKey);
    if (cached && (!full || cached.full || !cached.entry.partial)) {
      renderEntry(cached.entry);
      return;
    }
    fill(holder, el("span", { class: "muted" }, "Loading…"));
    try {
      const resp = await fetch(
        `/api/objects/${encodeURIComponent(objectId)}/sightings/${sighting.index}?scope=${scope}${full ? "&full=true" : ""}`,
      );
      if (!holder.isConnected) return;
      if (!resp.ok) {
        fill(holder, loadFailedNode(`Entry unavailable (${resp.status}).`, () => void load(full)));
        return;
      }
      const entry = await resp.json();
      if (!holder.isConnected) return;
      cacheSet(sightingCache, cacheKey, { entry, full: full || !entry.partial }, SIGHTING_CACHE_MAX);
      renderEntry(entry);
    } catch {
      if (holder.isConnected) {
        fill(holder, loadFailedNode("Could not reach daemon.", () => void load(full)));
      }
    }
  };
  const cached = cacheGet(sightingCache, cacheKey);
  if (cached) {
    renderEntry(cached.entry);
  } else if (eager) {
    void load(false);
  } else {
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

// --- Interactive Topology View (SPC v g): Focused Re-Topological Graph + Global SVG Map ---

let graphDrawSeq = 0;
let graphDrawPendingSig = null;
let graphDrawAbort = null;

function topologyGlobalSig() {
  return JSON.stringify([
    "global",
    state.graph?.version ?? null,
    $("strength")?.value ?? "",
    $("folder")?.value ?? "",
    $("cluster-mode")?.value ?? "",
  ]);
}

function renderTopologyView() {
  const focusBtn = $("btn-graph-focus");
  const globalBtn = $("btn-graph-global");
  const globalControls = $("global-graph-controls");
  if (focusBtn) focusBtn.setAttribute("aria-pressed", String(state.graphMode === "focus"));
  if (globalBtn) globalBtn.setAttribute("aria-pressed", String(state.graphMode === "global"));
  if (globalControls) globalControls.hidden = state.graphMode !== "global";

  const host = $("graph");
  if (!state.graph) {
    graphDrawPendingSig = null;
    delete host.dataset.topoSig;
    fill(host, el("p", { class: "muted" }, "Loading…"));
    return;
  }

  if (state.graphMode === "global") {
    const sig = topologyGlobalSig();
    if (host.dataset.topoSig === sig) {
      markTopologySelection();
      return;
    }
    void loadGraphDrawing(sig);
    return;
  }

  graphDrawPendingSig = null;
  const target = currentTarget() ?? defaultTarget();
  const focusUri = nodeUriOf(target);
  if (!target || !focusUri) {
    delete host.dataset.topoSig;
    fill(host, el("p", { class: "muted" }, emptyWorkspaceExplanation()));
    return;
  }
  const scope = target.scope ?? "live";
  const data = scopeData(scope) ?? state.graph;
  const sig = JSON.stringify([
    "focus",
    scope,
    focusUri,
    data?.version ?? null,
    state.graphDepth,
    state.graphIncludeMentioned,
    state.stageWidth,
    navStackSig(),
  ]);
  if (host.dataset.topoSig === sig) return;
  host.dataset.topoSig = sig;
  const graphCard = renderFocusGraphSection(focusUri, scope, data, {
    title: `Focused Graph — ${targetLabel(target)}`,
    keepView: true,
    showOpenWorkspace: true,
  });
  fill(
    host,
    renderBreadcrumbs(target),
    graphCard ?? el("p", { class: "muted" }, "Selected item is not in the live graph."),
  );
}

async function loadGraphDrawing(expectedSig = topologyGlobalSig()) {
  if (!state.graph) return;
  const host = $("graph");
  if (host.dataset.topoSig === expectedSig || graphDrawPendingSig === expectedSig) {
    markTopologySelection();
    return;
  }
  graphDrawPendingSig = expectedSig;
  const seq = ++graphDrawSeq;
  graphDrawAbort?.abort();
  const abort = new AbortController();
  graphDrawAbort = abort;
  const stale = () => seq !== graphDrawSeq || state.view !== "topology" || state.graphMode !== "global";
  // A map already drawn stays up while it is redrawn.
  if (!host.querySelector(":scope > svg")) {
    delete host.dataset.topoSig;
    fill(host, el("p", { class: "muted" }, "Drawing the map…"));
  }
  const query = new URLSearchParams({
    min: $("strength").value,
    group: $("folder").value,
    cluster: $("cluster-mode").value,
  });
  const failed = (why) => {
    delete host.dataset.topoSig;
    fill(host, loadFailedNode(why, () => void loadGraphDrawing()));
  };
  let text;
  try {
    const response = await fetch(`/graph.svg?${query}`, { signal: abort.signal });
    if (stale()) return;
    if (!response.ok) {
      failed(`Could not draw the map (${response.status}).`);
      return;
    }
    text = await response.text();
  } catch {
    if (!stale()) failed("Could not reach the Switchboard daemon to draw the map.");
    return;
  } finally {
    if (graphDrawAbort === abort) graphDrawAbort = null;
    if (seq === graphDrawSeq && graphDrawPendingSig === expectedSig) graphDrawPendingSig = null;
  }
  if (stale()) return;
  const parsed = new DOMParser().parseFromString(text, "image/svg+xml");
  if (parsed.querySelector("parsererror")) {
    failed("Could not draw the map: the daemon sent a broken drawing.");
    return;
  }
  const svg = document.importNode(parsed.documentElement, true);
  for (const node of svg.querySelectorAll(".node")) {
    if (node.dataset.session) node.dataset.entity = `session:${node.dataset.session}`;
    else if (node.dataset.object) node.dataset.entity = `object:${node.dataset.object}`;
    node.setAttribute("tabindex", "0");
    node.setAttribute("role", "button");
  }
  fill(host, svg);
  host.dataset.topoSig = expectedSig;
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

function showHoverCard(uri, pinned, anchor = null) {
  const entity = state.entities.get(uri);
  const card = $("hover-card");
  // A permission request has no card: its row says all there is. The card
  // of what was pointed at before must not stay.
  if (!entity || !fillHoverCard(card, entity)) {
    hideHoverCard(true);
    return;
  }
  state.hoverUri = uri;
  state.hoverPinned = pinned;
  card.hidden = false;
  placeHoverCard(card, anchor);
}

/** Draws `entity` into the card; false when its kind has no card. */
function fillHoverCard(card, entity) {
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
          el("strong", {}, `Uncommitted files (${countShown(Math.min(8, s.worktree.modifiedFiles.length), s.worktree.dirtyCount)}): `),
          el("span", { class: "mono muted" }, s.worktree.modifiedFiles.slice(0, 8).join(", ")),
        ),
      s.objects.length > 0 &&
        el(
          "div",
          { class: "chips mt6" },
          s.objects
            .filter((e) => e.main)
            .map((e) => objectChip(objectsById.get(e.object), e, entity.scope)),
          s.objects.some((e) => !e.main) &&
            el("span", { class: "muted" }, `+${s.objects.filter((e) => !e.main).length} more`),
        ),
    );
    return true;
  }

  if (entity.kind === "object") {
    const o = entity.data;
    fill(
      card,
      el(
        "div",
        { class: "rail-row" },
        el("span", { class: `dot ${objectDotClass(o)}` }),
        el("h3", { class: "grow m0" }, o.label),
        closeBtn,
      ),
      el(
        "div",
        { class: "slot-meta mt6" },
        [
          KIND[o.kind] ?? o.kind,
          o.repository,
          o.state,
          formatCi(o.ciState)?.text,
          formatReviewDecision(o.reviewDecision)?.text,
          o.headBranch && `${o.headBranch} → ${o.baseBranch ?? "main"}`,
          o.unresolvedThreads > 0 && plural(o.unresolvedThreads, "unresolved thread"),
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
          "Inspect Graph",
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
    return true;
  }

  if (entity.kind === "inbox") {
    const entry = entity.data;
    fill(
      card,
      el(
        "div",
        { class: "rail-row" },
        el("span", { class: `badge ${entry.severity === "high" ? "bad" : "warn"}` }, entry.kind),
        el("h3", { class: "grow m0" }, entry.title),
        closeBtn,
      ),
      entry.detail && el("p", { class: "mt6 m0" }, entry.detail),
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
              openInboxEntry(entry);
            },
          },
          "Open",
        ),
        el(
          "button",
          {
            type: "button",
            class: "btn",
            onclick: () => {
              hideHoverCard(true);
              void markTriageItem(entry, "seen");
            },
          },
          "Mark Seen (x)",
        ),
      ),
    );
    return true;
  }

  if (entity.kind === "workstream") {
    const ws = entity.data;
    fill(
      card,
      el("div", { class: "rail-row" }, el("h3", { class: "grow m0" }, ws.name), closeBtn),
      ws.summary && el("p", { class: "mt6 m0" }, ws.summary),
      el("div", { class: "slot-meta mt6" }, `${plural(ws.sessions.length, "session")} · ${plural(ws.overlaps, "overlap")}`),
    );
    return true;
  }

  if (entity.kind === "project") {
    const p = entity.data;
    const stats = [
      (p.sessions?.length ?? 0) > 0 && plural(p.sessions.length, "session"),
      (p.prs?.length ?? 0) > 0 && plural(p.prs.length, "open PR"),
      ...(p.repositories ?? []).slice(0, 2),
    ].filter(Boolean);
    fill(
      card,
      el("div", { class: "rail-row" }, el("h3", { class: "grow m0" }, p.name), closeBtn),
      p.summary && el("p", { class: "mt6 m0" }, p.summary),
      stats.length > 0 && el("div", { class: "slot-meta mt6" }, stats.join(" · ")),
    );
    return true;
  }

  if (entity.kind === "overlap") {
    const ov = entity.data;
    fill(
      card,
      el("div", { class: "rail-row" }, el("h3", { class: "grow m0" }, `Overlap (${ov.severity})`), closeBtn),
      el("p", { class: "mt6 m0" }, ov.details.map(overlapLabel).join(" · ")),
    );
    return true;
  }

  if (entity.kind === "worktree") {
    const wt = entity.data;
    fill(
      card,
      el("div", { class: "rail-row" }, el("h3", { class: "grow m0 mono" }, wt.folder), closeBtn),
      el("div", { class: "slot-meta mt6" }, `${wt.branch ?? "HEAD"} · ${wt.dirtyCount} uncommitted`),
      (wt.modifiedFiles?.length ?? 0) > 0 &&
        el("p", { class: "mono muted mt6 m0" }, wt.modifiedFiles.slice(0, 8).join(", ")),
    );
    return true;
  }

  if (entity.kind === "artifact") {
    const art = entity.data;
    fill(
      card,
      el("div", { class: "rail-row" }, el("h3", { class: "grow m0" }, art.title), el("span", { class: "grey-pill" }, art.kind), closeBtn),
      el("div", { class: "slot-meta mono mt6" }, art.displayPath),
    );
    return true;
  }

  if (entity.kind === "watch") {
    const w = entity.data;
    fill(
      card,
      el("div", { class: "rail-row" }, el("span", { class: "badge" }, w.status), el("h3", { class: "grow m0" }, w.trigger.condition), closeBtn),
      el("p", { class: "mt6 m0" }, w.rawText),
    );
    return true;
  }

  return false;
}

// Beside its trigger (to the right, else the left, else below or above) so
// the pointer can reach it, inside the viewport, and above the composer it
// would otherwise hide. With no trigger on screen (K on the stage) it takes
// the stage's top right corner.
function placeHoverCard(card, anchor) {
  const gap = 6;
  const edge = 8;
  const vw = window.innerWidth;
  const vh = window.innerHeight;
  const { width: w, height: h } = card.getBoundingClientRect();
  const a = anchor?.isConnected ? anchor.getBoundingClientRect() : null;
  let left;
  let top;
  if (!a) {
    const stage = $("stage").getBoundingClientRect();
    left = stage.right - w - edge;
    top = stage.top + edge;
  } else if (a.right + gap + w <= vw - edge) {
    left = a.right + gap;
    top = a.top;
  } else if (a.left - gap - w >= edge) {
    left = a.left - gap - w;
    top = a.top;
  } else {
    left = a.left;
    top = a.bottom + gap + h <= vh - edge ? a.bottom + gap : a.top - gap - h;
  }
  left = Math.max(edge, Math.min(left, vw - w - edge));
  top = Math.max(edge, Math.min(top, vh - h - edge));
  const composer = $("slot-0")?.querySelector(".composer")?.getBoundingClientRect();
  if (composer && composer.width > 0 && left < composer.right && left + w > composer.left && top + h > composer.top - gap) {
    top = Math.max(edge, composer.top - gap - h);
  }
  card.style.left = `${Math.round(left)}px`;
  card.style.top = `${Math.round(top)}px`;
}

function hideHoverCard(force = false) {
  if (state.hoverPinned && !force) return;
  state.hoverUri = null;
  state.hoverPinned = false;
  $("hover-card").hidden = true;
}

function cancelHoverCard() {
  clearTimeout(hoverTimer);
  hoverTimer = null;
  hideHoverCard(true);
}

const FOCUSABLE_SELECTOR =
  'a[href], button:not([disabled]), input:not([disabled]):not([type="hidden"]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';

function canFocusElement(node) {
  if (!node || typeof node.focus !== "function" || !node.isConnected || node.disabled) return false;
  let cur = node;
  while (cur) {
    if (cur.hidden) return false;
    cur = cur.parentElement;
  }
  return true;
}

function focusableIn(root) {
  if (!root) return [];
  return [...root.querySelectorAll(FOCUSABLE_SELECTOR)].filter((node) => {
    if (node.hidden) return false;
    let cur = node;
    while (cur && cur !== root) {
      if (cur.hidden) return false;
      cur = cur.parentElement;
    }
    return true;
  });
}

function trapModalTab(dialog, e) {
  if (e.key !== "Tab") return false;
  const focusables = focusableIn(dialog);
  e.preventDefault();
  if (focusables.length === 0) {
    dialog.setAttribute("tabindex", "-1");
    dialog.focus();
    return true;
  }
  const active = document.activeElement;
  const idx = focusables.indexOf(active);
  if (e.shiftKey) {
    const next = idx <= 0 ? focusables[focusables.length - 1] : focusables[idx - 1];
    next.focus();
  } else {
    const next = idx < 0 || idx === focusables.length - 1 ? focusables[0] : focusables[idx + 1];
    next.focus();
  }
  return true;
}

let pickerReturnFocus = null;
let sheetReturnFocus = null;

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
    for (const p of graph.projects ?? []) {
      const counts = [
        (p.sessions?.length ?? 0) > 0 && plural(p.sessions.length, "session"),
        (p.prs?.length ?? 0) > 0 && plural(p.prs.length, "PR"),
      ]
        .filter(Boolean)
        .join(" · ");
      items.push({
        badge: "project",
        label: p.name,
        sub: p.summary ?? counts,
        hay: `project ${p.name} ${p.summary ?? ""} ${(p.repositories ?? []).join(" ")}`.toLowerCase(),
        run: () => openTarget({ type: "project", id: p.id, scope: "live" }),
      });
    }
    for (const ws of graph.workstreams ?? []) {
      items.push({
        badge: "stream",
        label: ws.name,
        sub: ws.summary ?? plural(ws.sessions.length, "session"),
        hay: `workstream stream ${ws.name} ${ws.summary ?? ""}`.toLowerCase(),
        run: () => openTarget({ type: "workstream", id: ws.id, scope: "live" }),
      });
    }
    for (const ov of graph.overlaps ?? []) items.push(overlapPickerItem(ov, sessionsById));
    for (const wt of graph.worktrees ?? []) {
      items.push({
        badge: "worktree",
        label: wt.folder,
        sub: `${wt.branch ?? "HEAD"} · ${wt.dirtyCount} uncommitted`,
        hay: `worktree ${wt.folder} ${wt.path} ${wt.branch ?? ""}`.toLowerCase(),
        run: () => openTarget({ type: "worktree", id: wt.id, scope: "live" }),
      });
    }
    for (const art of graph.artifacts ?? []) {
      items.push({
        badge: art.kind,
        label: art.title,
        sub: art.displayPath,
        hay: `artifact ${art.kind} ${art.title} ${art.displayPath}`.toLowerCase(),
        run: () => openTarget({ type: "artifact", id: art.id, scope: "live" }),
      });
    }
    for (const w of graph.watches ?? []) {
      items.push({
        badge: `watch:${w.status}`,
        label: w.trigger.condition,
        sub: w.rawText,
        hay: `watch ${w.status} ${w.trigger.condition} ${w.rawText}`.toLowerCase(),
        run: () => openTarget({ type: "watch", id: w.id, scope: "live" }),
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
  showPickerItems("JUMP", "Space-separated tokens to jump to session, PR, worktree, artifact, watch, stream, or command…", items);
}

function openOverlap(ov) {
  openTarget({ type: "overlap", id: overlapId(ov), scope: "live" });
}

function overlapPickerItem(ov, sessionsById, act = openOverlap) {
  const title = `${sessionsById.get(ov.sessions[0])?.title ?? ov.sessions[0]} ↔ ${sessionsById.get(ov.sessions[1])?.title ?? ov.sessions[1]}`;
  const why = ov.details.map(overlapLabel).join(" · ");
  return { badge: "overlap", label: title, sub: why, hay: `overlap ${title} ${why}`.toLowerCase(), run: () => act(ov) };
}

/** Does `act` on the one overlap given, or lets the user choose among several. */
function chooseOverlap(overlaps, act = openOverlap) {
  if (overlaps.length === 1) {
    act(overlaps[0]);
    return;
  }
  const sessionsById = new Map((state.graph?.sessions ?? []).map((s) => [s.id, s]));
  showPickerItems(
    "OVERLAP",
    `Choose one of ${plural(overlaps.length, "overlap")}…`,
    overlaps.map((ov) => overlapPickerItem(ov, sessionsById, act)),
  );
}

function buildPickerNodes(items) {
  return items.map((item, i) =>
    finderNode({
      uri: String(i),
      categories: ["picker"],
      label: item.label,
      prose: [[item.hay, 0.7]],
      // Small enough to only order near-ties.
      prior: 0.04 * (1 - i / Math.max(1, items.length)),
      item,
    }),
  );
}

function showPickerItems(badgeText, placeholder, items) {
  cancelHoverCard();
  if ($("picker-backdrop").hidden) {
    const prev = document.activeElement;
    pickerReturnFocus = prev && prev !== document.body ? prev : null;
  }
  state.pickerBadge = badgeText;
  const badgeNode = document.querySelector("#picker-modal .picker-badge");
  if (badgeNode) badgeNode.textContent = badgeText;
  state.pickerAll = items;
  state.pickerNodes = buildPickerNodes(items);
  state.pickerIndex = 0;
  $("picker-backdrop").hidden = false;
  pickerBox.input.setAttribute("role", "combobox");
  pickerBox.input.setAttribute("aria-autocomplete", "list");
  pickerBox.input.setAttribute("aria-expanded", "true");
  pickerBox.input.setAttribute("aria-controls", "picker-results");
  pickerBox.placeholder(placeholder);
  pickerBox.set("");
  setMode("picker");
  filterPicker();
  pickerBox.focus();
}

const PICKER_VISIBLE_CAP = 32;

function filterPicker() {
  const q = pickerBox.value().trim().toLowerCase();
  const all = state.pickerAll ?? [];
  const nodes = state.pickerNodes?.length === all.length ? state.pickerNodes : (state.pickerNodes = buildPickerNodes(all));
  // Ranked as the home finder ranks, without graph links; ties keep the
  // order the items were listed in.
  const filtered = q
    ? Array.from(finderRank(nodes, new Map(), q, null, all.length), (hit) => hit.node.item)
    : all;
  if (state.pickerBadge === "ACT" && q) {
    const exact = [];
    const rest = [];
    for (const it of filtered) {
      if (it.key && it.key.toLowerCase() === q) exact.push(it);
      else rest.push(it);
    }
    state.pickerItems = [...exact, ...rest];
    state.pickerIndex = 0;
  } else {
    state.pickerItems = filtered;
    const maxIdx = Math.max(0, Math.min(state.pickerItems.length, PICKER_VISIBLE_CAP) - 1);
    state.pickerIndex = Math.min(state.pickerIndex, maxIdx);
  }
  renderPickerResults();
}

/** Goes to the row the picker has selected. */
function runPicked() {
  const chosen = state.pickerItems[state.pickerIndex];
  closePicker();
  if (chosen) chosen.run();
}

function markPickerSelection() {
  const list = $("picker-results");
  const visibleCount = Math.min(state.pickerItems.length, PICKER_VISIBLE_CAP);
  for (let i = 0; i < visibleCount; i += 1) {
    const row = list.children[i];
    if (!row) break;
    const on = i === state.pickerIndex;
    row.classList.toggle("is-selected", on);
    row.setAttribute("aria-selected", String(on));
  }
  if (visibleCount > 0) {
    const activeId = `picker-opt-${state.pickerIndex}`;
    list.setAttribute("aria-activedescendant", activeId);
    pickerBox.input.setAttribute("aria-activedescendant", activeId);
    list.children[state.pickerIndex]?.scrollIntoView({ block: "nearest" });
  } else {
    list.removeAttribute("aria-activedescendant");
    pickerBox.input.removeAttribute("aria-activedescendant");
  }
}

function renderPickerResults() {
  const list = $("picker-results");
  const visible = state.pickerItems.slice(0, PICKER_VISIBLE_CAP);
  const unshown = state.pickerItems.length - visible.length;
  fill(
    list,
    visible.map((item, idx) =>
      el(
        "li",
        {
          id: `picker-opt-${idx}`,
          role: "option",
          "aria-selected": String(idx === state.pickerIndex),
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
    visible.length === 0 && el("li", { class: "picker-note", role: "presentation" }, "No matches."),
    unshown > 0 &&
      el("li", { class: "picker-note", role: "presentation" }, `+${unshown} more — keep typing to narrow`),
  );
  markPickerSelection();
}

/** Takes the caret out of `dialog` as it closes, hides its backdrop, and
 * restores focus to the trigger element that opened it. */
function leaveDialog(dialog, backdrop = null, returnFocus = null) {
  const held = document.activeElement;
  if (held && dialog.contains(held)) held.blur();
  if (backdrop) backdrop.hidden = true;
  if (canFocusElement(returnFocus) && !dialog.contains(returnFocus)) {
    returnFocus.focus();
  }
}

function closePicker() {
  const returnFocus = pickerReturnFocus;
  pickerReturnFocus = null;
  state.pickerBadge = "JUMP";
  pickerBox.input.setAttribute("aria-expanded", "false");
  if (state.mode === "picker") setMode("normal");
  leaveDialog($("picker-modal"), $("picker-backdrop"), returnFocus);
}

// --- Triage Inbox Disposition, @-Mentions & Embark Act-at-Point (`.` / `SPC .`) ---

/** Opens the session a rail row names: on its review, when the row is one of work to read. */
function openSessionItem(item) {
  if (item.due) state.slot.tab = "review";
  openTarget({ type: "session", id: item.session.id, scope: item.scope });
}

/** Opens what an inbox item points at: for work to read, the session's review. */
function openInboxEntry(entry) {
  state.slot.tab = entry.kind === "reviewDue" ? "review" : "chat";
  openEntityUri(entry.targetUri);
}

function openEntityUri(uri) {
  if (!uri || typeof uri !== "string") return;
  const [kind, ...rest] = uri.split(":");
  const id = rest.join(":");
  if (kind === "session") openTarget({ type: "session", id, scope: "live" });
  else if (kind === "history") openTarget({ type: "session", id, scope: "history" });
  else if (kind === "object") openTarget({ type: "object", id, scope: "live" });
  else if (kind === "workstream") openTarget({ type: "workstream", id, scope: "live" });
  else if (kind === "project") openTarget({ type: "project", id, scope: "live" });
  else if (kind === "overlap") openTarget({ type: "overlap", id, scope: "live" });
  else if (kind === "worktree") openTarget({ type: "worktree", id, scope: "live" });
  else if (kind === "artifact") openTarget({ type: "artifact", id, scope: "live" });
  else if (kind === "watch") openTarget({ type: "watch", id, scope: "live" });
}

function insertMentionIntoActiveComposer(token) {
  const lastSess =
    state.lastTarget?.type === "session" && state.lastTarget.scope === "live"
      ? state.graph?.sessions.find((x) => x.id === state.lastTarget.id && !x.supersededBy)
      : null;
  const s = activeSession() ?? lastSess ?? state.graph?.sessions.find((x) => !x.supersededBy);
  if (!s) {
    notifyError("Open a session first to insert an @-mention.");
    return;
  }
  state.slot.tab = "chat";
  openTarget({ type: "session", id: s.id, scope: "live" });
  draftInto(s.id, `${token} `, " ");
  const form = $("slot-0")?.querySelector(".composer");
  const box = form ? composerBoxes.get(form) : null;
  if (box && !box.input.disabled && box.input.dataset.sessionId === s.id) {
    box.focus();
  }
}

async function markTriageItem(entry, disposition) {
  if (!entry) return;
  await daemonAction({
    type: "triageMark",
    items: [{ key: entry.key, stateDigest: entry.stateDigest }],
    disposition,
  });
}

async function markSessionSeen(session) {
  if (!session) return;
  const inboxHit = (state.graph?.inbox ?? []).find((it) => it.key === `session:${session.id}`);
  const digest =
    inboxHit?.stateDigest ??
    `${session.activity === "waitingOnUser" ? "WaitingOnUser" : "Idle"}:${session.modified}`;
  await daemonAction({
    type: "triageMark",
    items: [{ key: `session:${session.id}`, stateDigest: digest }],
    disposition: "seen",
  });
}

async function resolveInboxOption(entry, optionId) {
  if (!entry?.sessionId || !entry?.requestId || !optionId) return;
  await daemonAction({
    type: "resolvePermission",
    session: entry.sessionId,
    requestId: entry.requestId,
    optionId,
  });
}

function resolveUriAtPoint() {
  if (state.hoverUri) return state.hoverUri;
  const item = pointItem();
  if (item?.uri) return item.uri;
  const t = currentTarget();
  if (!t) return null;
  if (t.type === "session") return `${t.scope === "history" ? "history" : "session"}:${t.id}`;
  return `${t.type}:${t.id}`;
}

function openActAtPoint() {
  const uri = resolveUriAtPoint();
  if (!uri) return;
  openActOnUri(uri);
}

function openActOnUri(uri) {
  if (!uri) return;
  const actions = [];
  const add = (key, label, sub, run) => {
    actions.push({
      key,
      badge: key,
      label,
      sub,
      hay: `${key} ${label} ${sub ?? ""}`.toLowerCase(),
      run,
    });
  };

  if (uri.startsWith("anchor:")) {
    let anchor = null;
    try {
      anchor = JSON.parse(decodeURIComponent(uri.slice(7)));
    } catch {
      return;
    }
    add("o", "Open Check / Comment in Browser", anchor.url, () => openExternalUrl(anchor.url));
    if (anchor.session) {
      add("f", "Ask Session to Inspect & Fix This", anchor.label ?? anchor.url, () => {
        draftInto(anchor.session, `Inspect ${anchor.label ?? anchor.kind} (${anchor.url}) and push a fix.`);
        state.slot.tab = "chat";
        openTarget({ type: "session", id: anchor.session, scope: "live" });
      });
      add("w", "Schedule Watch Around This Check", anchor.label ?? anchor.kind, () =>
        openWatchSheet({
          session: anchor.session,
          text: `When ${anchor.label ?? "CI"} changes state, inspect the result and follow up`,
        }),
      );
    }
    showPickerItems("ACT", `Actions on ${anchor.label ?? "anchor"}…`, actions);
    return;
  }

  const entity = state.entities.get(uri);
  if (!entity) return;

  if (entity.kind === "session") {
    const s = entity.data;
    const isLive = entity.scope === "live";
    add("Enter", "Open Session Conversation", s.title, () => {
      state.slot.tab = "chat";
      openTarget({ type: "session", id: s.id, scope: entity.scope });
    });
    if (isLive && canDriveSession(s)) {
      add("i", "Reply in Composer", "Focus composer in INSERT mode", () => {
        openTarget({ type: "session", id: s.id, scope: entity.scope });
        executeCommand("mode.insert");
      });
    }
    add("r", "Review Commits (trueflow)…", s.branch ?? s.folder, () =>
      askReviewIntent({ type: "session", id: s.id, scope: entity.scope }),
    );
    if (isLive) {
      add("w", "Schedule Event Watch", "Watch PR, CI, or sessions and send a prompt", () =>
        openWatchSheet({ session: s.id }),
      );
    }
    add("@", "Insert @session Mention in Active Composer", `@session:${s.id}`, () =>
      insertMentionIntoActiveComposer(`@session:${s.id}`),
    );
    add("b", "Spawn Sibling Worktree + ACP Session", s.cwd, () => newWorktreeSession(s.cwd));
    if (isLive) {
      const workstream = s.workstreamId ? targetLabel({ type: "workstream", id: s.workstreamId }) : "unassigned";
      add("m", "Move Session to Workstream…", workstream, () =>
        openMoveWorkstreamSheet([s.id]),
      );
      add("l", "Link to Another Object / PR / URL…", "Bidirectional graph edge (SPC g l)", () =>
        openLinkNodesSheet(`session:${s.id}`),
      );
      add("f", "Fork Session via ACP", s.harness, () => {
        void daemonAction({ type: "acpFork", session: s.id }).then((res) => {
          if (res.ok && res.data?.sessionId) {
            void showStarted(res.data.sessionId, "");
          }
        });
      });
      if (s.unread) {
        add("x", "Mark Latest Turn Seen", "Dismiss unread indicator", () => void markSessionSeen(s));
      }
    }
    add("e", "Open Working Directory in Editor", s.folder, () => openEditorPath(s.cwd, null));
    showPickerItems("ACT", `Act on session “${s.title}”…`, actions);
    return;
  }

  if (entity.kind === "object") {
    const o = entity.data;
    const num = /^#(\d+)\b/.exec(o.label);
    const isPr = o.kind === "pullRequest" || o.kind === "issueOrPullRequest";
    const tok = num && isPr ? `@pr#${num[1]}` : `@object:${o.id}`;
    add("Enter", "Inspect Object Graph & Details", o.label, () =>
      openTarget({ type: "object", id: o.id, scope: entity.scope }),
    );
    if (isPr) {
      add(
        "d",
        o.reviewRequested && !o.authored ? "Review PR in New Session" : "Drive PR in New Session",
        "Starts a linked local session",
        () => drivePrInSession(o, state.graph),
      );
    }
    add("l", "Link to Session / Object / URL…", "Bidirectional graph edge (SPC g l)", () =>
      openLinkNodesSheet(`object:${o.id}`),
    );
    if (o.url) add("o", "Open in Browser", o.url, () => openExternalUrl(o.url));
    add("@", `Insert ${tok} Mention in Composer`, "Auto-expands & pins on send", () =>
      insertMentionIntoActiveComposer(tok),
    );
    add("w", "Schedule Watch on This Object", o.label, () =>
      openWatchSheet({
        text: `When CI finishes or review changes on ${shortObjectRef(o) || o.label}, inspect the update and follow up`,
      }),
    );
    const curSess = activeSession();
    if (curSess) {
      add("p", `Link to “${curSess.title}”`, curSess.id, () =>
        void daemonAction({ type: "linkNodes", a: `session:${curSess.id}`, b: `object:${o.id}` }),
      );
    }
    showPickerItems("ACT", `Act on ${o.label}…`, actions);
    return;
  }

  if (entity.kind === "worktree") {
    const wt = entity.data;
    add("Enter", "Open Worktree Status & Diff Buffer", wt.folder, () =>
      openTarget({ type: "worktree", id: wt.id, scope: "live" }),
    );
    add("b", "Spawn Sibling Worktree + ACP Session", wt.path, () => newWorktreeSession(wt.path));
    add("l", "Link to Another Object / PR…", "Bidirectional graph edge (SPC g l)", () =>
      openLinkNodesSheet(`worktree:${wt.id}`),
    );
    add("@", "Insert @worktree Mention in Composer", `@worktree:${wt.id}`, () =>
      insertMentionIntoActiveComposer(`@worktree:${wt.id}`),
    );
    add("e", "Open Worktree Root in Editor", wt.folder, () => openEditorPath(wt.path, null));
    showPickerItems("ACT", `Act on worktree ${wt.folder}…`, actions);
    return;
  }

  if (entity.kind === "artifact") {
    const art = entity.data;
    add("Enter", "Read Artifact", art.title, () =>
      openTarget({ type: "artifact", id: art.id, scope: "live" }),
    );
    add("l", "Link to Another Object / PR…", "Bidirectional graph edge (SPC g l)", () =>
      openLinkNodesSheet(`artifact:${art.id}`),
    );
    add("@", "Insert @artifact Mention in Composer", `@artifact:${art.id}`, () =>
      insertMentionIntoActiveComposer(`@artifact:${art.id}`),
    );
    add("e", "Open Artifact in Editor", art.displayPath, () => openEditorPath(art.path, null));
    showPickerItems("ACT", `Act on artifact “${art.title}”…`, actions);
    return;
  }

  if (entity.kind === "project") {
    const p = entity.data;
    add("Enter", "Open Project Dashboard", p.name, () =>
      openTarget({ type: "project", id: p.id, scope: "live" }),
    );
    add("r", "Refresh Dashboard Summary & Diagrams", "Re-run project model for this project", () => {
      openTarget({ type: "project", id: p.id, scope: "live" });
      void loadProjectDashboard(p, projectDashboardStamp(p, state.graph), true);
    });
    add("l", "Link to Session / PR / URL…", "Bidirectional graph edge (SPC g l)", () =>
      openLinkNodesSheet(`project:${p.id}`),
    );
    const primaryCwd = projectPrimaryCwd(p, state.graph);
    add("n", "Start New Session in Project…", primaryCwd ?? p.name, () =>
      newSession({
        cwd: primaryCwd ?? "",
        prompt: `Project: ${p.name}${p.summary ? `\n${p.summary}` : ""}\n\n`,
        autoLinkUri: `project:${p.id}`,
      }),
    );
    showPickerItems("ACT", `Act on project “${p.name}”…`, actions);
    return;
  }

  if (entity.kind === "workstream") {
    const ws = entity.data;
    add("Enter", "Open Workstream Overview", ws.name, () =>
      openTarget({ type: "workstream", id: ws.id, scope: "live" }),
    );
    add("l", "Link to Another Object / PR…", "Bidirectional graph edge (SPC g l)", () =>
      openLinkNodesSheet(`workstream:${ws.id}`),
    );
    add("e", "Edit Stream Memory & Decisions…", ws.status, () => openWorkstreamSheet(ws));
    add("n", "Spawn ACP Session in This Stream…", "Inherits decisions & linked PRs", () =>
      newSession({ workstream: ws.id }),
    );
    add("@", "Insert @workstream Mention in Composer", `@workstream:${ws.id}`, () =>
      insertMentionIntoActiveComposer(`@workstream:${ws.id}`),
    );
    showPickerItems("ACT", `Act on stream “${ws.name}”…`, actions);
    return;
  }

  if (entity.kind === "watch") {
    const w = entity.data;
    add("Enter", "Inspect Watch & Triggered Actions", w.trigger.condition, () =>
      openTarget({ type: "watch", id: w.id, scope: "live" }),
    );
    add("c", "Evaluate Watch Now", "Poll state and evaluate the condition", () =>
      void daemonAction({ type: "updateWatch", id: w.id, evaluateNow: true }),
    );
    add("p", w.status === "active" ? "Pause Watch" : "Resume Watch", w.status, () =>
      void daemonAction({
        type: "updateWatch",
        id: w.id,
        status: w.status === "active" ? "paused" : "active",
      }),
    );
    add("d", "Delete Watch", w.id, () => void daemonAction({ type: "deleteWatch", id: w.id }));
    showPickerItems("ACT", "Act on watch…", actions);
    return;
  }

  if (entity.kind === "inbox") {
    const entry = entity.data;
    add("Enter", "Open Target", entry.title, () => openInboxEntry(entry));
    const opt = inboxPrimaryOption(entry);
    if (opt) {
      add("a", `Approve (${opt.name})`, entry.title, () => void resolveInboxOption(entry, opt.optionId));
    }
    add("x", "Mark Seen", "Dismiss until next update", () => void markTriageItem(entry, "seen"));
    add("z", "Snooze", "Hide until state digest changes", () => void markTriageItem(entry, "snoozed"));
    showPickerItems("ACT", `Act on inbox item…`, actions);
  }
}

// --- Sheets: Consolidate, Pin Link, Spawn ACP, Keyboard Help ---

/** Told when the sheet on show closes, however it does. */
let sheetClosed = null;

function createSheetStatus() {
  const node = el("p", { class: "sheet-status", role: "status", hidden: true });
  return {
    node,
    set(text, isError = false) {
      node.hidden = !text;
      node.textContent = text ?? "";
      node.className = isError ? "sheet-status is-error" : "sheet-status";
    },
  };
}

function openSheet(nodes, closed = null, tag = null) {
  cancelHoverCard();
  if ($("sheet-backdrop").hidden) {
    const prev = document.activeElement;
    sheetReturnFocus = prev && prev !== document.body ? prev : null;
  }
  sheetClosed?.();
  sheetClosed = closed;
  state.sheetTag = tag;
  const modal = $("sheet-modal");
  fill(modal, nodes);
  const heading = modal.querySelector("h1, h2, h3, h4");
  if (heading && !heading.id) heading.id = "sheet-title";
  $("sheet-backdrop").hidden = false;
  modal.scrollTop = 0;
  setMode("sheet");
  if (!modal.contains(document.activeElement)) {
    const first = focusableIn(modal)[0];
    if (first) first.focus({ preventScroll: true });
    else {
      modal.setAttribute("tabindex", "-1");
      modal.focus({ preventScroll: true });
    }
  }
}

function closeSheet() {
  const closed = sheetClosed;
  const returnFocus = sheetReturnFocus;
  sheetClosed = null;
  sheetReturnFocus = null;
  state.sheetTag = null;
  $("sheet-modal")?.classList.remove("is-wide");
  if (state.mode === "sheet") setMode("normal");
  leaveDialog($("sheet-modal"), $("sheet-backdrop"), returnFocus);
  closed?.();
}

/**
 * Asks in a dialog what a command should do, in the user's own words,
 * before the command acts. A model suggests what the words might be.
 *
 *   title, about   what is asked, and of what
 *   placeholder    what Enter does with nothing typed
 *   enter          what Enter does, in a word
 *   suggest(signal)
 *                  resolves to `{suggestions, note}`: what the model expects
 *                  to be typed, each as `{words, …}` with the likeliest
 *                  first, and why there are none when that is worth saying
 *   run(words, suggestion, signal)
 *                  acts on what was typed, which may be nothing;
 *                  `suggestion` is the one typed out as it was offered, if
 *                  any. Resolves to null once done, which closes the
 *                  dialog, or to why it could not be done, which is shown
 *                  so that the words can be changed.
 *
 * `signal` aborts when the dialog closes.
 */
function openIntentDialog({ title, about, placeholder, enter, suggest, run }) {
  const leaving = new AbortController();
  let offered = [];
  let busy = false;
  const box = textBox({
    lines: "many",
    rows: 2,
    maxLength: 1000,
    label: title,
    placeholder,
    submit: enter,
    cancel: "cancel",
    onSubmit: async (text) => {
      if (busy) return;
      const words = text.trim();
      busy = true;
      // What is being read stays as it is until it has been.
      box.input.readOnly = true;
      if (words) box.status("Building review plan…");
      let why;
      try {
        why = await run(words, offered.find((one) => one.words === words) ?? null, leaving.signal);
      } catch {
        why = "Switchboard daemon did not answer.";
      }
      busy = false;
      box.input.readOnly = false;
      if (leaving.signal.aborted) return;
      if (why === null) closeSheet();
      else box.status(why, "bad");
    },
  });
  openSheet(
    [el("h3", { class: "m0" }, title), el("p", { class: "muted m0" }, about), box.node],
    () => leaving.abort(),
  );
  box.focus();
  box.status("Loading suggestions…");
  const told = (note) => {
    if (!leaving.signal.aborted && !busy) box.status(note ?? "");
  };
  void suggest(leaving.signal).then(
    ({ suggestions, note }) => {
      if (leaving.signal.aborted) return;
      offered = suggestions;
      box.suggest(suggestions.map((one) => one.words));
      told(note);
    },
    () => told(null),
  );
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
  lines.push("Review the overlapping changes above and continue from one consolidated plan.");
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
  const status = createSheetStatus();
  const sheetTag = `consolidate:${crypto.randomUUID()}`;
  let busy = false;
  let closed = false;
  const actionButtons = [];
  const setBusy = (next) => {
    busy = next;
    for (const btn of actionButtons) btn.disabled = next;
  };
  const handoffBtn = el(
    "button",
    {
      type: "button",
      class: "btn primary",
      onclick: async () => {
        if (busy) return;
        setBusy(true);
        status.set("Consolidating sessions…");
        const survivorId = survivorSelect.value;
        const survivor = sessionsById.get(survivorId);
        const donors = members.filter((m) => m.id !== survivorId);
        const brief = buildHandoffBrief(survivor, donors);
        draftInto(survivorId, brief);
        for (const d of donors) {
          const marked = await daemonAction(
            {
              type: "markSuperseded",
              donor: d.id,
              survivor: survivorId,
            },
            { quiet: true },
          );
          if (!marked.ok) {
            if (!closed) {
              setBusy(false);
              status.set(marked.error ?? "Could not mark donor session superseded.", true);
            }
            return;
          }
          if (closeDonorsCheck.checked && d.controlMode === "acpHosted") {
            const closedRes = await daemonAction({ type: "acpClose", session: d.id }, { quiet: true });
            if (!closedRes.ok) {
              if (!closed) {
                setBusy(false);
                status.set(closedRes.error ?? "Could not close ACP donor session.", true);
              }
              return;
            }
          }
        }
        state.marked.clear();
        if (!closed && state.mode === "sheet" && state.sheetTag === sheetTag) {
          closeSheet();
          openTarget({ type: "session", id: survivorId, scope: "live" });
        }
      },
    },
    "1. Draft Handoff into Survivor",
  );
  const distillBtn = el(
    "button",
    {
      type: "button",
      class: "btn",
      onclick: async () => {
        if (busy) return;
        setBusy(true);
        status.set("Starting fresh ACP session…");
        const primary = members[0];
        const brief = buildHandoffBrief(primary, members);
        const res = await daemonAction(
          {
            type: "acpSpawn",
            harness: ACP_HARNESSES.has(primary.harness) ? primary.harness : "omp",
            cwd: primary.cwd,
            prompt: brief,
          },
          { quiet: true },
        );
        if (!res.ok || !res.data?.sessionId) {
          if (!closed) {
            setBusy(false);
            status.set(res.error ?? "Could not start fresh ACP session.", true);
          }
          return;
        }
        let failedDonors = 0;
        for (const m of members) {
          const marked = await daemonAction(
            {
              type: "markSuperseded",
              donor: m.id,
              survivor: res.data.sessionId,
            },
            { quiet: true },
          );
          if (!marked.ok) failedDonors += 1;
        }
        if (failedDonors === 0) state.marked.clear();
        else {
          notifyError(
            `Started consolidated session, but could not mark ${plural(failedDonors, "donor session")} superseded.`,
          );
        }
        await untilListed(res.data.sessionId);
        if (!closed && state.mode === "sheet" && state.sheetTag === sheetTag) {
          closeSheet();
          openTarget({ type: "session", id: res.data.sessionId, scope: "live" });
        }
      },
    },
    "2. Distill into Fresh ACP Session",
  );
  const muteBtn =
    members.length === 2
      ? el(
          "button",
          {
            type: "button",
            class: "btn warn",
            onclick: async () => {
              if (busy) return;
              setBusy(true);
              status.set("Muting overlap…");
              const muted = await daemonAction(
                {
                  type: "muteOverlap",
                  sessions: [members[0].id, members[1].id],
                },
                { quiet: true },
              );
              if (muted.ok) {
                if (!closed && state.mode === "sheet" && state.sheetTag === sheetTag) closeSheet();
              } else if (!closed) {
                setBusy(false);
                status.set(muted.error ?? "Could not mute overlap.", true);
              }
            },
          },
          "3. Mute Intentional Overlap",
        )
      : null;
  actionButtons.push(handoffBtn, distillBtn);
  if (muteBtn) actionButtons.push(muteBtn);

  openSheet(
    [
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
      status.node,
      el(
        "div",
        { class: "chips mt6" },
        handoffBtn,
        distillBtn,
        muteBtn,
        el("button", { type: "button", class: "btn", onclick: closeSheet }, "Cancel"),
      ),
    ],
    () => {
      closed = true;
    },
    sheetTag,
  );
}

/** Other words a harness is known by, for whoever types one to choose it. */
const HARNESS_ALSO = { agy: "antigravity" };

/**
 * Asks which harness a new session runs on, and goes on with the answer.
 * `what` names what is being started.
 */
function chooseHarness(what, then) {
  const rows = () =>
    state.harnesses.map(({ harness, program, missing }) => ({
      label: harness,
      badge: missing ? "cannot start" : null,
      sub: missing ?? (program ? `starts ${program}` : null),
      hay: `${harness} ${HARNESS_ALSO[harness] ?? ""}`,
      run: () => {
        if (missing) notifyError(`No ${harness} session can be started: ${missing}`);
        else then(harness);
      },
    }));
  // Shown at once, so that the keys typed next are the picker's. An agent
  // may have been installed since the page loaded, so the daemon is asked
  // again and the rows redrawn if the choice is still open.
  const shown = rows();
  showPickerItems("NEW", `${what}: which harness runs it?`, shown);
  void loadConfig().then(() => {
    if (state.mode !== "picker" || state.pickerAll !== shown) return;
    const next = rows();
    state.pickerAll = next;
    state.pickerNodes = buildPickerNodes(next);
    filterPicker();
  });
}

/**
 * Starts a session: asks which harness runs it, then where it works and
 * what it is told first. `seed` may give the directory and the workstream
 * it joins.
 */
function newSession(seed = {}) {
  chooseHarness("New session", (harness) => openSpawnSheet({ ...seed, harness }));
}

/** Starts a session in a new worktree beside the repository at `sourceCwd`. */
function newWorktreeSession(sourceCwd = "") {
  chooseHarness("New worktree session", (harness) =>
    openSpawnWorktreeSheet({ harness, sourceCwd }),
  );
}

/**
 * Waits for the graph to list the session `id`, which it does a moment
 * after the daemon starts one, and for no more than a few seconds.
 */
async function untilListed(id) {
  const patience = Date.now() + 3000;
  while (!state.graph?.sessions.some((s) => s.id === id)) {
    if (Date.now() > patience) {
      // The page is told when the graph changes. It was not this time, so
      // it asks.
      await loadGraph();
      return;
    }
    await new Promise((done) => setTimeout(done, 50));
  }
}

/**
 * Shows the conversation of the session a dialog has just started, once the
 * graph lists it: until then it has no reply box. One that was told nothing
 * waits to be told, so its reply box takes the keys.
 */
async function showStarted(sessionId, prompt, expectedSheetTag = null) {
  await untilListed(sessionId);
  if (expectedSheetTag && state.mode === "sheet" && state.sheetTag === expectedSheetTag) {
    closeSheet();
  }
  state.slot.tab = "chat";
  openTarget({ type: "session", id: sessionId, scope: "live" });
  if (prompt || state.mode === "sheet" || state.mode === "picker") return;
  // Its own box and no other. The command that starts a reply follows the
  // point, which in the inbox is on another session.
  const box = $("slot-0").querySelector(".composer textarea");
  if (box && !box.disabled && box.dataset.sessionId === sessionId) box.focus();
}

/**
 * Asks where a new session on `seed.harness` works and what it is told
 * first, and starts it.
 */
function openSpawnSheet(seed) {
  const current = activeSession();
  const workstreams = state.graph?.workstreams ?? [];
  const wsSelect = el(
    "select",
    {},
    el("option", { value: "" }, "(none)"),
    workstreams.map((w) => el("option", { value: w.id }, w.name)),
  );
  if (seed.workstream) wsSelect.value = seed.workstream;
  const sheetTag = `spawn:${crypto.randomUUID()}`;
  const status = createSheetStatus();
  let starting = false;
  const startBtn = el("button", { type: "button", class: "btn primary", onclick: () => void spawn() }, "Start session");
  const spawn = async () => {
    if (starting) return;
    const cwd = cwdBox.value().trim();
    if (!cwd && !wsSelect.value) {
      status.set("Enter the full path to a working directory.", true);
      cwdBox.focus();
      return;
    }
    const prompt = promptBox.value().trim();
    starting = true;
    startBtn.disabled = true;
    status.set(`Starting ${seed.harness}…`);
    // Report startup errors inside the dialog so they stay visible.
    const res = await daemonAction(
      {
        type: "acpSpawn",
        harness: seed.harness,
        cwd,
        workstream: wsSelect.value || null,
        prompt: prompt || null,
      },
      { quiet: true },
    );
    if (res.ok && res.data?.sessionId) {
      if (seed.autoLinkUri) {
        await daemonAction(
          { type: "linkNodes", a: `session:${res.data.sessionId}`, b: seed.autoLinkUri },
          { quiet: true },
        );
      }
      await showStarted(res.data.sessionId, prompt, sheetTag);
      return;
    }
    starting = false;
    startBtn.disabled = false;
    status.set(res.error ?? "Could not start the session.", true);
  };
  const field = { submit: "start", cancel: "close", onSubmit: spawn };
  const cwdBox = textBox({
    ...field,
    label: "Working directory",
    value: seed.cwd ?? current?.cwd ?? "",
    placeholder: seed.workstream ? "Leave blank to inherit stream working directory" : "/path/to/repo",
  });
  const promptBox = textBox({
    ...field,
    lines: "many",
    rows: 3,
    label: "First prompt",
    value: seed.prompt ?? "",
    placeholder: "Optional first prompt. Leave blank to send a message after opening.",
  });
  openSheet(
    [
      el("h3", { class: "m0" }, `New ${seed.harness} session`),
      seed.autoLinkUri &&
        el("p", { class: "muted m0" }, `Will be bidirectionally linked to ${seed.autoLinkUri}.`),
      el("label", { class: "field-group" }, "Working directory", cwdBox.node),
      el("label", { class: "field-group" }, "First prompt", promptBox.node),
      el("label", { class: "field-group" }, "Workstream (optional — seeds decisions & objects)", wsSelect),
      status.node,
      el(
        "div",
        { class: "chips" },
        startBtn,
        el("button", { type: "button", class: "btn", onclick: closeSheet }, "Cancel"),
      ),
    ],
    null,
    sheetTag,
  );
  // The directory is most often the one already there, so the caret starts
  // where the typing is.
  (cwdBox.value() ? promptBox : cwdBox).focus();
}

function openSpawnWorktreeSheet({ harness, sourceCwd, branch: seedBranch = "", prompt: seedPrompt = "", autoLinkUri = null }) {
  const current = activeSession();
  const sheetTag = `spawn-wt:${crypto.randomUUID()}`;
  const status = createSheetStatus();
  let starting = false;
  const spawnBtn = el("button", { type: "button", class: "btn primary", onclick: () => void spawn() }, "Create Worktree & Spawn");
  const spawn = async () => {
    if (starting) return;
    const branch = branchBox.value().trim();
    if (!branch) {
      status.set("Enter a branch name for the new worktree.", true);
      branchBox.focus();
      return;
    }
    const prompt = promptBox.value().trim();
    starting = true;
    spawnBtn.disabled = true;
    status.set(`Creating worktree and starting ${harness}…`);
    const res = await daemonAction(
      {
        type: "spawnWorktreeSession",
        sourceCwd: srcBox.value().trim(),
        branch,
        harness,
        prompt: prompt || null,
      },
      { quiet: true },
    );
    if (res.ok && res.data?.sessionId) {
      if (autoLinkUri) {
        await daemonAction(
          { type: "linkNodes", a: `session:${res.data.sessionId}`, b: autoLinkUri },
          { quiet: true },
        );
      }
      await showStarted(res.data.sessionId, prompt, sheetTag);
    } else {
      starting = false;
      spawnBtn.disabled = false;
      status.set(res.error ?? "Could not create worktree session.", true);
    }
  };
  const field = { submit: "spawn", cancel: "close", onSubmit: spawn };
  const srcBox = textBox({
    ...field,
    label: "Source repository path",
    value: sourceCwd || current?.cwd || "",
  });
  const branchBox = textBox({
    ...field,
    label: "Branch name",
    value: seedBranch,
    placeholder: "feat/isolated-task",
  });
  const promptBox = textBox({
    ...field,
    lines: "many",
    rows: 3,
    label: "Initial prompt",
    value: seedPrompt,
    placeholder: "Optional initial task prompt…",
  });
  openSheet(
    [
      el("h3", { class: "m0" }, `New ${harness} session in a sibling worktree`),
      el("p", { class: "muted m0" }, "Creates a sibling git worktree on a new or existing branch so concurrent agents never collide on index.lock or uncommitted files."),
      autoLinkUri &&
        el("p", { class: "muted m0" }, `Will be bidirectionally linked to ${autoLinkUri}.`),
      el("label", { class: "field-group" }, "Source repository path", srcBox.node),
      el("label", { class: "field-group" }, "Branch name", branchBox.node),
      el("label", { class: "field-group" }, "Initial prompt", promptBox.node),
      status.node,
      el(
        "div",
        { class: "chips" },
        spawnBtn,
        el("button", { type: "button", class: "btn", onclick: closeSheet }, "Cancel"),
      ),
    ],
    null,
    sheetTag,
  );
  (branchBox.value() ? promptBox : branchBox).focus();
}

function openWatchSheet(seed = {}) {
  const sessions = (state.graph?.sessions ?? []).filter((s) => !s.supersededBy);
  if (sessions.length === 0) {
    notifyError("Open or spawn a session first to schedule a watch.");
    return;
  }
  const preferredSession = seed?.session ?? activeSession()?.id ?? sessions[0].id;
  const sessSelect = el(
    "select",
    {},
    sessions.map((s) => el("option", { value: s.id }, `${s.title} (${s.harness})`)),
  );
  if (sessions.some((s) => s.id === preferredSession)) sessSelect.value = preferredSession;

  let busy = false;
  let closed = false;
  const sheetTag = `watch:${crypto.randomUUID()}`;
  const status = createSheetStatus();
  const submitBtn = el("button", { type: "button", class: "btn primary", onclick: () => void schedule() }, "Schedule Watch");
  const schedule = async () => {
    if (busy) return;
    const text = conditionBox.value().trim();
    if (!text) {
      status.set("Describe the watch condition and follow-up action.", true);
      conditionBox.focus();
      return;
    }
    busy = true;
    submitBtn.disabled = true;
    status.set("Compiling and scheduling watch…");
    const res = await daemonAction(
      {
        type: "createWatch",
        session: sessSelect.value,
        text,
        repeat: standingCheck.checked ? "standing" : "once",
      },
      { quiet: true },
    );
    if (res.ok) {
      if (!closed && state.mode === "sheet" && state.sheetTag === sheetTag) {
        closeSheet();
        if (res.data?.watch?.id) {
          openTarget({ type: "watch", id: res.data.watch.id, scope: "live" });
        }
      }
    } else if (!closed) {
      busy = false;
      submitBtn.disabled = false;
      status.set(res.error ?? "Could not schedule watch.", true);
    }
  };
  const conditionBox = textBox({
    lines: "many",
    rows: 4,
    label: "Watch condition & follow-up action",
    placeholder:
      "Describe the condition and follow-up action in plain English, for example:\n“When CI finishes on #42, if any check fails or changes are requested, inspect the failures and push a fix.”",
    value: seed?.text ?? "",
    submit: "schedule",
    cancel: "close",
    onSubmit: schedule,
  });
  const standingCheck = el("input", { type: "checkbox" });

  openSheet(
    [
      el("h3", { class: "m0" }, "Schedule Event Watch"),
      el(
        "p",
        { class: "muted m0" },
        "Switchboard compiles your description into a watch trigger, evaluates matching state changes, and sends the follow-up prompt to the target session.",
      ),
      el("label", { class: "field-group" }, "Target session to prompt when triggered", sessSelect),
      el("label", { class: "field-group" }, "Watch condition & follow-up action", conditionBox.node),
      el(
        "label",
        { class: "check-row" },
        standingCheck,
        "Standing watch (keep watching across subsequent state transitions)",
      ),
      status.node,
      el(
        "div",
        { class: "chips" },
        submitBtn,
        el("button", { type: "button", class: "btn", onclick: closeSheet }, "Cancel"),
      ),
    ],
    () => {
      closed = true;
    },
    sheetTag,
  );
  conditionBox.focus();
}

function openWorkstreamSheet(ws = null) {
  const projects = state.graph?.projects ?? [];
  const projSelect = el(
    "select",
    {},
    el("option", { value: "" }, "(no project)"),
    projects.map((p) => el("option", { value: p.id }, p.name)),
  );
  if (ws?.projectId) projSelect.value = ws.projectId;
  const statusSelect = el(
    "select",
    {},
    ["active", "parked", "done"].map((st) => el("option", { value: st }, st)),
  );
  statusSelect.value = ws?.status ?? "active";

  let busy = false;
  let closed = false;
  const sheetTag = `workstream:${crypto.randomUUID()}`;
  const status = createSheetStatus();
  const saveBtn = el("button", { type: "button", class: "btn primary", onclick: () => void save() }, "Save Workstream");
  const deleteBtn = ws?.durable
    ? el(
        "button",
        {
          type: "button",
          class: "btn bad",
          onclick: async () => {
            if (busy) return;
            setBusy(true);
            status.set("Deleting workstream…");
            const res = await daemonAction({ type: "deleteWorkstream", id: ws.id }, { quiet: true });
            if (res.ok) {
              if (!closed && state.mode === "sheet" && state.sheetTag === sheetTag) closeSheet();
            } else if (!closed) {
              setBusy(false);
              status.set(res.error ?? "Could not delete workstream.", true);
            }
          },
        },
        "Delete",
      )
    : null;
  const setBusy = (next) => {
    busy = next;
    saveBtn.disabled = next;
    if (deleteBtn) deleteBtn.disabled = next;
  };
  const save = async () => {
    if (busy) return;
    const name = nameBox.value().trim();
    if (!name) {
      status.set("Enter a workstream name.", true);
      nameBox.focus();
      return;
    }
    setBusy(true);
    status.set("Saving workstream…");
    const res = await daemonAction(
      {
        type: "upsertWorkstream",
        id: ws?.id ?? null,
        name,
        projectId: projSelect.value,
        status: statusSelect.value,
        summary: summaryBox.value(),
        decisions: decisionsBox.value(),
      },
      { quiet: true },
    );
    if (res.ok) {
      if (!closed && state.mode === "sheet" && state.sheetTag === sheetTag) {
        closeSheet();
        if (res.data?.objectId) {
          openTarget({ type: "workstream", id: res.data.objectId, scope: "live" });
        }
      }
    } else if (!closed) {
      setBusy(false);
      status.set(res.error ?? "Could not save workstream.", true);
    }
  };
  const field = { submit: "save", cancel: "close", onSubmit: save };
  const nameBox = textBox({ ...field, label: "Name", value: ws?.name ?? "", placeholder: "WAL Handshake" });
  const summaryBox = textBox({
    ...field,
    label: "Summary",
    value: ws?.summary ?? "",
    placeholder: "Concise workstream goal & status",
  });
  // Long text of many lines: Enter is a new line here, and Ctrl+Enter saves.
  const decisionsBox = textBox({
    lines: "many",
    rows: 4,
    label: "Pinned decisions & invariants (Markdown)",
    value: ws?.decisions ?? "",
    placeholder: "Pinned architectural decisions and invariants (included in new sessions started in this workstream)…",
    also: { label: "save", run: () => void save() },
    cancel: "close",
  });

  openSheet(
    [
      el("h3", { class: "m0" }, ws ? `Edit Workstream: ${ws.name}` : "Create Workstream"),
      el("label", { class: "field-group" }, "Name", nameBox.node),
      el("label", { class: "field-group" }, "Project", projSelect),
      el("label", { class: "field-group" }, "Lifecycle status", statusSelect),
      el("label", { class: "field-group" }, "Summary", summaryBox.node),
      el("label", { class: "field-group" }, "Pinned decisions & invariants (Markdown)", decisionsBox.node),
      status.node,
      el(
        "div",
        { class: "chips" },
        saveBtn,
        deleteBtn,
        el("button", { type: "button", class: "btn", onclick: closeSheet }, "Cancel"),
      ),
    ],
    () => {
      closed = true;
    },
    sheetTag,
  );
  nameBox.focus();
}

function openBatchPromptSheet() {
  const ids = [...state.marked];
  if (ids.length === 0) {
    notifyError("Mark one or more sessions with `m` first.");
    return;
  }
  let busy = false;
  let closed = false;
  const sheetTag = `batch-prompt:${crypto.randomUUID()}`;
  const status = createSheetStatus();
  const sendBtn = el("button", { type: "button", class: "btn primary", onclick: () => void send() }, "Send to All Marked");
  const send = async () => {
    if (busy) return;
    const text = messageBox.value().trim();
    if (!text) {
      status.set("Enter a message to send.", true);
      messageBox.focus();
      return;
    }
    busy = true;
    sendBtn.disabled = true;
    status.set(`Sending to ${plural(ids.length, "session")}…`);
    const res = await daemonAction({ type: "batchPrompt", sessions: ids, text }, { quiet: true });
    if (closed) return;
    if (!res.ok) {
      busy = false;
      sendBtn.disabled = false;
      status.set(res.error ?? "Batch prompt failed.", true);
      return;
    }
    const results = Array.isArray(res.data?.results) ? res.data.results : [];
    const failed = results.filter((r) => !r.ok);
    if (failed.length > 0) {
      busy = false;
      sendBtn.disabled = false;
      const detail = failed
        .slice(0, 3)
        .map((r) => `${r.session}: ${r.error ?? "failed"}`)
        .join("; ");
      status.set(
        `${plural(failed.length, "session")} failed (${results.length - failed.length}/${results.length} delivered): ${detail}`,
        true,
      );
      return;
    }
    if (state.mode === "sheet" && state.sheetTag === sheetTag) closeSheet();
  };
  // The daemon expands mentions in a batch prompt as it does in a reply.
  const messageBox = textBox({
    lines: "many",
    rows: 4,
    label: "Message",
    placeholder: "Prompt to send to all marked sessions (supports @pr#…, @artifact:…, @worktree:…)…",
    submit: "send",
    cancel: "close",
    hints: [["@", "mention"]],
    complete: mentionsAt,
    onSubmit: send,
  });
  openSheet(
    [
      el("h3", { class: "m0" }, `Batch Prompt (${plural(ids.length, "marked session")})`),
      el("label", { class: "field-group" }, "Message", messageBox.node),
      status.node,
      el(
        "div",
        { class: "chips" },
        sendBtn,
        el("button", { type: "button", class: "btn", onclick: closeSheet }, "Cancel"),
      ),
    ],
    () => {
      closed = true;
    },
    sheetTag,
  );
  messageBox.focus();
}

function openMoveWorkstreamSheet(sessionIds) {
  const ids = sessionIds?.length ? sessionIds : [...state.marked];
  if (ids.length === 0) {
    notifyError("Mark sessions with `m` (or act on a session) first.");
    return;
  }
  const workstreams = state.graph?.workstreams ?? [];
  const wsSelect = el(
    "select",
    {},
    el("option", { value: "" }, "(remove from workstream)"),
    workstreams.map((w) => el("option", { value: w.id }, w.name)),
  );
  let busy = false;
  let closed = false;
  const sheetTag = `move-ws:${crypto.randomUUID()}`;
  const status = createSheetStatus();
  const moveBtn = el(
    "button",
    {
      type: "button",
      class: "btn primary",
      onclick: async () => {
        if (busy) return;
        busy = true;
        moveBtn.disabled = true;
        status.set("Moving sessions…");
        const res = await daemonAction(
          {
            type: "moveSession",
            sessions: ids,
            workstreamId: wsSelect.value || null,
          },
          { quiet: true },
        );
        if (closed) return;
        if (res.ok) {
          if (state.mode === "sheet" && state.sheetTag === sheetTag) closeSheet();
        } else {
          busy = false;
          moveBtn.disabled = false;
          status.set(res.error ?? "Could not move sessions.", true);
        }
      },
    },
    "Move",
  );
  openSheet(
    [
      el("h3", { class: "m0" }, `Move ${plural(ids.length, "session")} to Workstream`),
      el("label", { class: "field-group" }, "Destination workstream", wsSelect),
      status.node,
      el(
        "div",
        { class: "chips" },
        moveBtn,
        el(
          "button",
          { type: "button", class: "btn", onclick: () => openWorkstreamSheet(null) },
          "+ New Stream…",
        ),
        el("button", { type: "button", class: "btn", onclick: closeSheet }, "Cancel"),
      ),
    ],
    () => {
      closed = true;
    },
    sheetTag,
  );
}

function formatKeyCap(k) {
  if (k === " ") return "SPC";
  if (k === "ArrowUp") return "↑";
  if (k === "ArrowDown") return "↓";
  if (k === "ArrowLeft") return "←";
  if (k === "ArrowRight") return "→";
  return k;
}

/** A key as the help sheet names it, with Shift spelled out where case alone tells keys apart. */
function helpKeyCap(key) {
  return /^[A-Z]$/.test(key) ? `Shift+${key}` : formatKeyCap(key);
}

/** The help sheet's sections: a command goes under the first with a prefix it starts with. */
const HELP_GROUPS = [
  ["Move around", ["nav.", "section.", "slot.", "sidebar.filter"]],
  ["Open and act", ["entity.", "hover.", "picker.", "orchestrator.", "view."]],
  ["Lists", ["sidebar.", "inbox."]],
  ["Sessions", ["mode.insert", "mode.steer", "acp.", "mark.", "batch.", "workstream.", "group.", "watch."]],
  ["Review", ["review."]],
  ["Menus", ["mode.leader", "help."]],
];

/** Keys that only mean something in one place, so no keymap binds them. */
function helpPlaceKeys() {
  const ctrlNav = state.keymap.preset === "ijkl" ? ["Ctrl+K", "Ctrl+I"] : ["Ctrl+J", "Ctrl+K"];
  return [
    ["In the jump picker", [
      [["↑", "↓", "Ctrl+N", "Ctrl+P", ...ctrlNav], "Choose a match"],
      [["Enter"], "Go to it"],
      [["Esc"], "Close the picker"],
    ]],
    ["On home", [
      [["↑", "↓", "Ctrl+N", "Ctrl+P", ...ctrlNav], "Choose a match"],
      [["Enter"], "Open it"],
      [["Tab"], "Narrow to what is linked to it"],
      [["Backspace"], "Remove current scope when box is empty"],
      [["Esc"], "Step back: the text, then a scope, then home"],
    ]],
    ["In the inbox", [[["1", "2", "3"], "Answer a permission request with that option"]]],
  ];
}

function openHelpSheet() {
  if (state.mode === "sheet" && state.sheetTag === "help") {
    closeSheet();
    return;
  }
  // Every way to reach a command, in keymap order: aliases share one row.
  const keysOf = new Map();
  const bind = (cmd, strokes) => keysOf.set(cmd, [...(keysOf.get(cmd) ?? []), strokes]);
  for (const [keys, cmd] of Object.entries(state.keymap.normal)) {
    // "gg" is g then g; a named key such as Enter is one stroke.
    bind(cmd, (keys.length === 1 || NAMED_KEY.test(keys) ? [keys] : [...keys]).map(helpKeyCap));
  }
  for (const [keys, cmd] of Object.entries(state.keymap.leader)) {
    // Leader chords join their keys with spaces, and SPC is itself " ".
    bind(cmd, ["SPC", ...(keys === " " ? [keys] : keys.split(" ")).map(helpKeyCap)]);
  }
  const sections = [...HELP_GROUPS, ["Other", []]].map(([title]) => [title, []]);
  for (const [cmd, ways] of keysOf) {
    const at = HELP_GROUPS.findIndex(([, prefixes]) => prefixes.some((p) => cmd.startsWith(p)));
    sections[at === -1 ? HELP_GROUPS.length : at][1].push([ways, COMMAND_TITLES[cmd] ?? cmd]);
  }
  for (const [title, rows] of helpPlaceKeys()) {
    sections.push([title, rows.map(([keys, what]) => [keys.map((k) => [k]), what])]);
  }
  openSheet(
    [
      el("h3", { class: "m0" }, `Keyboard Shortcuts (${state.keymap.preset} preset)`),
      el("p", { class: "muted m0" }, "Esc returns to NORMAL mode without closing live event streams."),
      sections
        .filter(([, rows]) => rows.length > 0)
        .map(([title, rows]) => [
          el("strong", {}, title),
          el(
            "dl",
            { class: "kv" },
            rows.flatMap(([ways, what]) => [
              el(
                "dt",
                {},
                ways.flatMap((strokes, i) => [
                  i > 0 && " / ",
                  ...strokes.flatMap((s, j) => [j > 0 && " ", el("kbd", {}, s)]),
                ]),
              ),
              el("dd", {}, what),
            ]),
          ),
        ]),
      el("div", { class: "chips" }, el("button", { type: "button", class: "btn primary", onclick: closeSheet }, "Done")),
    ],
    null,
    "help",
  );
}

// --- Polished SPC Leader Popup Menu & Modal Command Dispatch ---

function wkCommandBadge(cmd) {
  const g = state.graph;
  if (!g) return null;
  if (cmd === "sidebar.inbox") return String((g.inbox ?? []).length);
  if (cmd === "sidebar.sessions") return String(g.sessions.filter((s) => !s.supersededBy).length);
  if (cmd === "sidebar.prs") return String(filterMyPrs(g).length);
  if (cmd === "sidebar.reviews") {
    return String((g.reviewQueue?.length ?? 0) + filterReviewPrs(g).length);
  }
  if (cmd === "sidebar.workstreams") return String((g.workstreams ?? []).length);
  if (cmd === "sidebar.objects") return String(countOtherObjects(g));
  if (cmd === "sidebar.watches") return String((g.watches ?? []).length);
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

/**
 * Takes `key` in the leader menu. False when the key means nothing there
 * and the chord before it had already run its command: that chord was only
 * waiting to see whether more would follow, and the key is an ordinary one.
 */
function pressLeader(key) {
  const step = leaderStep(state.keymap.leader, state.chord, key);
  const waited = state.chordRan;
  setMode("normal");
  if (!step) return !waited;
  if (step.run) executeCommand(step.run);
  // What can follow is offered, unless the command took the keys for a
  // dialog of its own.
  if (step.open && state.mode === "normal") setMode("leader", step.open, Boolean(step.run));
  return true;
}

function renderWhichKey(prefix) {
  const box = $("which-key");
  const leader = state.keymap.leader;
  /** One key of the menu: the command it runs, or the chords it begins. */
  const row = ({ key, run, more }) => {
    if (!run) {
      const group = LEADER_GROUPS[prefix ? `${prefix} ${key}` : key];
      const label = [group?.title ?? `+${key}`, group?.hint && el("span", { class: "wk-group-hint" }, group.hint)];
      return wkRowButton(key, label, "›", () => pressLeader(key), true);
    }
    const meta = [wkCommandBadge(run), more && "›"].filter(Boolean).join(" ");
    const shown = run === `sidebar.${state.railMode}`;
    return wkRowButton(key, COMMAND_TITLES[run] ?? run, meta, () => pressLeader(key), false, shown);
  };
  const rows = leaderRows(leader, prefix);

  if (prefix) {
    // A chord that is bound on its own has run by now: the head says what
    // it did, and the rows what can follow.
    const ran = Object.hasOwn(leader, prefix) ? leader[prefix] : null;
    const title = LEADER_GROUPS[prefix]?.title ?? (ran ? (COMMAND_TITLES[ran] ?? ran) : `+${prefix}`);
    fill(
      box,
      el(
        "div",
        { class: "wk-head" },
        el("span", { class: "wk-crumb" }, el("kbd", {}, "SPC"), "▸", el("kbd", {}, prefix), title),
        el(
          "span",
          { class: "wk-hint" },
          state.chordRan && "other keys as usual ·",
          el("kbd", {}, "⌫"),
          "back",
          "·",
          el("kbd", {}, "Esc"),
          "cancel",
        ),
      ),
      el("div", { class: "wk-columns" }, el("div", { class: "wk-col" }, rows.map(row))),
    );
    return;
  }

  // Root `SPC` menu grouped into clean, scannable columns
  const sidebarCol = [];
  const navCol = [];
  const groupCol = [];
  const extraCol = [];
  for (const one of rows) {
    const cmd = one.run;
    const column = !cmd
      ? groupCol
      : cmd.startsWith("sidebar.")
        ? sidebarCol
        : cmd.startsWith("picker.") || cmd.startsWith("orchestrator.") || cmd === "slot.alternate" || cmd === "help.toggle"
          ? navCol
          : extraCol;
    column.push(row(one));
  }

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
      groupCol.length + extraCol.length > 0 &&
        el(
          "div",
          { class: "wk-col" },
          el("div", { class: "wk-col-title" }, "Actions & Views"),
          groupCol,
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

function moveRailPointTo(nextIdx) {
  const items = state.railItems;
  if (items.length === 0) return;
  const next = Math.min(items.length - 1, Math.max(0, nextIdx));
  const nextItem = items[next];
  const prevKey = state.pointKey;
  state.pointKey = nextItem.key;
  const list = $("rail-list");
  if (list.children.length === items.length && list.children[next]?.dataset.key === nextItem.key) {
    const prevIdx = prevKey ? items.findIndex((it) => it.key === prevKey) : -1;
    if (prevIdx >= 0 && prevIdx !== next) {
      const prevDom = list.children[prevIdx];
      prevDom?.classList.remove("is-point");
      if (items[prevIdx].kind !== "section") prevDom?.setAttribute("aria-selected", "false");
    }
    const dom = list.children[next];
    dom.classList.add("is-point");
    if (nextItem.kind !== "section") dom.setAttribute("aria-selected", "true");
    list.setAttribute("aria-activedescendant", domId("rail-item", nextItem.key));
    dom.scrollIntoView({ block: "nearest" });
    if (state.hoverPinned) {
      if (nextItem.uri) showHoverCard(nextItem.uri, true, dom);
      else hideHoverCard(true);
    } else if (state.hoverUri) {
      hideHoverCard(false);
    }
    return;
  }
  renderRail();
  const dom = list.children[next];
  dom?.scrollIntoView({ block: "nearest" });
  if (state.hoverPinned) {
    if (nextItem.uri) showHoverCard(nextItem.uri, true, dom);
    else hideHoverCard(true);
  } else if (state.hoverUri) {
    hideHoverCard(false);
  }
}

function movePoint(delta) {
  const items = state.railItems;
  if (items.length === 0) return;
  const idx = Math.max(0, items.findIndex((it) => it.key === state.pointKey));
  moveRailPointTo(idx + delta);
}

function activateRailItem(item) {
  if (!item) return;
  if (item.kind === "section") {
    toggleSectionFold(item.key);
  } else if (item.kind === "session") {
    openSessionItem(item);
  } else if (item.kind === "workstream") {
    openTarget({ type: "workstream", id: item.ws.id, scope: "live" });
  } else if (item.kind === "object") {
    openTarget({ type: "object", id: item.object.id, scope: "live" });
  } else if (item.kind === "worktree") {
    openTarget({ type: "worktree", id: item.worktree.id, scope: "live" });
  } else if (item.kind === "artifact") {
    openTarget({ type: "artifact", id: item.artifact.id, scope: "live" });
  } else if (item.kind === "watch") {
    openTarget({ type: "watch", id: item.watch.id, scope: "live" });
  } else if (item.kind === "watchEvent") {
    openTarget({
      type: "session",
      id: item.event.deliveredSession ?? item.event.targetSession,
      scope: "live",
    });
  } else if (item.kind === "inbox") {
    openInboxEntry(item.entry);
  }
}

function stageScroller() {
  if (state.view === "projects") return $("projects-view");
  if (state.view === "topology") return $("topology-view");
  return $("slot-0")?.querySelector(":scope > .slot-body") ?? null;
}

function executeCommand(cmd) {
  if (state.view === "home" && !HOME_COMMANDS.has(cmd)) {
    homeBox.input.blur();
    state.view = "workspace";
    render();
  }
  const item = pointItem();
  if (state.view === "projects") {
    if (cmd === "nav.down" || cmd === "nav.right") {
      if (state.activeProjectId) {
        $("projects-view")?.scrollBy({ top: 96, behavior: "smooth" });
      } else {
        moveProjectPoint(1);
      }
      return;
    }
    if (cmd === "nav.up" || cmd === "nav.left") {
      if (state.activeProjectId) {
        if (cmd === "nav.left") {
          showProjectsView();
        } else {
          $("projects-view")?.scrollBy({ top: -96, behavior: "smooth" });
        }
      } else {
        moveProjectPoint(-1);
      }
      return;
    }
    if (cmd === "nav.top") {
      if (state.activeProjectId) {
        $("projects-view")?.scrollTo({ top: 0, behavior: "smooth" });
      } else {
        moveProjectPointTo(0);
      }
      return;
    }
    if (cmd === "nav.bottom") {
      if (state.activeProjectId) {
        const pv = $("projects-view");
        if (pv) pv.scrollTo({ top: pv.scrollHeight, behavior: "smooth" });
      } else {
        const list = filteredProjects(state.graph);
        if (list.length > 0) moveProjectPointTo(list.length - 1);
      }
      return;
    }
    if (cmd === "entity.open") {
      if (!state.activeProjectId) {
        const p = pointedProject(state.graph);
        if (p) openTarget({ type: "project", id: p.id, scope: "live" });
      }
      return;
    }
    if (cmd === "sidebar.filter") {
      if (!state.activeProjectId && projectsFilterBox) {
        projectsFilterBox.focus();
        projectsFilterBox.input.select?.();
      }
      return;
    }
    if (cmd === "entity.act") {
      const pid = state.activeProjectId ?? pointedProject(state.graph)?.id;
      if (pid) openActOnUri(`project:${pid}`);
      return;
    }
    if (cmd === "entity.link") {
      const pid = state.activeProjectId ?? pointedProject(state.graph)?.id;
      if (pid) openLinkNodesSheet(`project:${pid}`);
      return;
    }
    if (cmd === "hover.toggle") {
      if (state.hoverPinned) {
        hideHoverCard(true);
      } else {
        const pid = state.activeProjectId ?? pointedProject(state.graph)?.id;
        if (pid) {
          const anchor = document.querySelector(`.project-tile[data-project-id="${CSS.escape(pid)}"]`);
          showHoverCard(`project:${pid}`, true, anchor);
        }
      }
      return;
    }
    if (cmd === "entity.openExternal") {
      const pid = state.activeProjectId ?? pointedProject(state.graph)?.id;
      const proj = (state.graph?.projects ?? []).find((p) => p.id === pid);
      const firstPrUrl = (proj?.prs ?? [])
        .map((oid) => (state.graph?.objects ?? []).find((o) => o.id === oid)?.url)
        .find(Boolean);
      if (firstPrUrl) {
        openExternalUrl(firstPrUrl);
        return;
      }
      const cwd = proj ? projectPrimaryCwd(proj, state.graph) : null;
      if (cwd) openEditorPath(cwd, null);
      return;
    }
  }
  switch (cmd) {
    case "nav.down":
      if (state.focusPane === "stage") {
        const scroller = stageScroller();
        if (scroller) scroller.scrollBy({ top: 96, behavior: "smooth" });
      } else {
        movePoint(1);
      }
      break;
    case "nav.up":
      if (state.focusPane === "stage") {
        const scroller = stageScroller();
        if (scroller) scroller.scrollBy({ top: -96, behavior: "smooth" });
      } else {
        movePoint(-1);
      }
      break;
    case "nav.top":
      if (state.focusPane === "stage") {
        const scroller = stageScroller();
        if (scroller) scroller.scrollTo({ top: 0, behavior: "smooth" });
      } else if (state.railItems.length > 0) {
        moveRailPointTo(0);
      }
      break;
    case "nav.bottom":
      if (state.focusPane === "stage") {
        const scroller = stageScroller();
        if (scroller) scroller.scrollTo({ top: scroller.scrollHeight, behavior: "smooth" });
      } else if (state.railItems.length > 0) {
        moveRailPointTo(state.railItems.length - 1);
      }
      break;
    case "nav.left":
      if (state.focusPane === "stage") {
        setFocusPane("rail");
        $("rail-list").focus();
      } else if (item?.kind === "section" && !item.folded) {
        toggleSectionFold(item.key);
      } else {
        goBackTarget();
      }
      break;
    case "nav.right":
      if (state.focusPane === "rail" && item?.kind === "section") {
        if (item.folded) toggleSectionFold(item.key);
      } else if (state.focusPane === "rail" && item) {
        activateRailItem(item);
        setFocusPane("stage");
      }
      break;
    case "entity.open":
      activateRailItem(item);
      break;
    case "entity.act":
      openActAtPoint();
      break;
    case "entity.link": {
      const uri =
        (state.focusPane === "stage" ? nodeUriOf(currentTarget()) : null) ||
        (item?.uri && parseNodeUri(item.uri) ? item.uri : null) ||
        nodeUriOf(currentTarget()) ||
        resolveUriAtPoint();
      openLinkNodesSheet(uri);
      break;
    }
    case "section.toggle":
      if (item?.kind === "section") toggleSectionFold(item.key);
      break;
    case "sidebar.filter":
      $("rail-filter").focus();
      $("rail-filter").select();
      break;
    case "sidebar.inbox":
      setRailMode("inbox");
      break;
    case "sidebar.sessions":
      setRailMode("sessions", { sessionsGrouped: false });
      break;
    case "sidebar.workstreams":
      setRailMode("sessions", { sessionsGrouped: true });
      break;
    case "sidebar.prs":
      setRailMode("prs");
      break;
    case "sidebar.reviews":
      setRailMode("reviews");
      break;
    case "sidebar.overlaps":
      setRailMode("inbox");
      break;
    case "sidebar.objects":
      setRailMode("objects");
      break;
    case "sidebar.watches":
      setRailMode("watches");
      break;
    case "inbox.snooze":
      if (item?.kind === "inbox") void markTriageItem(item.entry, "snoozed");
      break;
    case "mode.insert":
    case "mode.steer": {
      if (state.railMode === "inbox" && item?.kind === "inbox" && item.entry.sessionId) {
        openTarget({ type: "session", id: item.entry.sessionId, scope: "live" });
      } else if (!activeSession() && item?.kind === "session") {
        openTarget({ type: "session", id: item.session.id, scope: item.scope });
      }
      state.view = "workspace";
      state.slot.tab = "chat";
      renderWorkspace();
      const slotEl = $("slot-0");
      const ta = slotEl?.querySelector(".composer textarea");
      const sel = slotEl?.querySelector(".composer .composer-mode");
      const sendBtn = slotEl?.querySelector(".composer .btn.primary");
      if (ta && !ta.disabled) {
        const canSteerNow = Boolean(sel && !sel.hidden);
        const nextDelivery = cmd === "mode.steer" && canSteerNow ? "steer" : "followUp";
        if (sel && canSteerNow) {
          sel.value = nextDelivery;
          if (ta.dataset.sessionId) cacheSet(deliveryModes, ta.dataset.sessionId, nextDelivery, SESSION_STATE_MAX);
        }
        if (sendBtn && canSteerNow) {
          const sess = activeSession();
          const forks = Boolean(sess && sess.controlMode === "externalLiveTui");
          sendBtn.textContent = forks ? "Fork & send" : nextDelivery === "steer" ? "Steer" : "Send";
        }
        setFocusPane("stage");
        ta.focus();
      }
      break;
    }
    case "hover.toggle":
      if (state.hoverPinned) hideHoverCard(true);
      else {
        const onStage = state.focusPane === "stage";
        const uri = onStage ? entityUriOf(currentTarget()) : item?.uri;
        if (uri) showHoverCard(uri, true, onStage ? null : document.getElementById(domId("rail-item", item.key)));
      }
      break;
    case "entity.openExternal": {
      const openFromTarget = () => {
        const t = currentTarget();
        if (t?.type === "object") {
          const obj = scopeData(t.scope)?.objects.find((o) => o.id === t.id);
          if (obj?.url) {
            openExternalUrl(obj.url);
            return true;
          }
        }
        if (t?.type === "worktree") {
          const wt = (state.graph?.worktrees ?? []).find((w) => w.id === t.id);
          if (wt) {
            openEditorPath(wt.path, null);
            return true;
          }
        }
        if (t?.type === "artifact") {
          const art = (state.graph?.artifacts ?? []).find((a) => a.id === t.id);
          if (art) {
            openEditorPath(art.path, null);
            return true;
          }
        }
        if (t?.type === "session") {
          const s = scopeData(t.scope)?.sessions.find((x) => x.id === t.id);
          if (s?.cwd?.startsWith("/")) {
            openEditorPath(s.cwd, null);
            return true;
          }
        }
        return false;
      };
      const openFromPoint = () => {
        if (item?.kind === "object" && item.object.url) {
          openExternalUrl(item.object.url);
          return true;
        }
        if (item?.kind === "worktree") {
          openEditorPath(item.worktree.path, null);
          return true;
        }
        if (item?.kind === "artifact") {
          openEditorPath(item.artifact.path, null);
          return true;
        }
        if (item?.kind === "session") {
          const objectsById = item.objectsById;
          const firstUrl = item.session.objects
            .map((e) => e.deepUrl ?? objectsById.get(e.object)?.url)
            .find(Boolean);
          if (firstUrl) {
            openExternalUrl(firstUrl);
            return true;
          }
          if (item.session.cwd?.startsWith("/")) {
            openEditorPath(item.session.cwd, null);
            return true;
          }
        }
        return false;
      };
      if (state.focusPane === "rail") {
        if (!openFromPoint()) openFromTarget();
      } else {
        if (!openFromTarget()) openFromPoint();
      }
      break;
    }
    case "mark.toggle":
      if (item?.kind === "session" && item.scope === "live" && !item.session.supersededBy) {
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
    case "orchestrator.prompt":
      openOrchestrator();
      break;
    case "view.home":
      showHome();
      break;
    case "view.projects":
      showProjectsView();
      break;
    case "slot.alternate":
      goBackTarget();
      break;
    case "view.workspace":
      state.view = "workspace";
      render();
      break;
    case "view.topology":
      state.view = state.view === "topology" ? "workspace" : "topology";
      render();
      break;
    case "group.consolidate": {
      const cur = currentTarget();
      if (cur?.type === "overlap") {
        const ov = (state.graph?.overlaps ?? []).find((o) => overlapId(o) === cur.id);
        openConsolidateSheet(ov?.sessions ?? null);
      } else {
        openConsolidateSheet(null);
      }
      break;
    }
    case "group.pin": {
      const s = activeSession() ?? (item?.kind === "session" ? item.session : null);
      if (s) openLinkNodesSheet(`session:${s.id}`);
      else openLinkNodesSheet(nodeUriOf(currentTarget()));
      break;
    }
    case "group.muteOverlap": {
      if (currentTarget()?.type === "overlap") {
        const ov = (state.graph?.overlaps ?? []).find((o) => overlapId(o) === currentTarget().id);
        if (ov) void daemonAction({ type: "muteOverlap", sessions: ov.sessions });
      }
      break;
    }
    case "workstream.new":
      openWorkstreamSheet(null);
      break;
    case "acp.spawn":
      newSession();
      break;
    case "acp.spawnWorktree":
      newWorktreeSession();
      break;
    case "watch.add":
      openWatchSheet();
      break;
    case "batch.prompt":
      openBatchPromptSheet();
      break;
    case "batch.moveWorkstream":
      openMoveWorkstreamSheet(null);
      break;
    case "batch.closeAcp": {
      const ids = [...state.marked];
      if (ids.length === 0) {
        notifyError("Mark ACP sessions with `m` first.");
      } else {
        void daemonAction({ type: "batchCloseAcp", sessions: ids }).then((res) => {
          if (!res.ok) return;
          const closed = Array.isArray(res.data?.closed) ? res.data.closed : ids;
          if (closed.length === 0) {
            notifyError("No marked sessions were ACP-hosted and closed.");
            return;
          }
          for (const id of closed) state.marked.delete(id);
          if (closed.length < ids.length) {
            notifyError(
              `Closed ${plural(closed.length, "ACP session")}; ${plural(ids.length - closed.length, "session")} could not be closed via ACP.`,
            );
          }
          updateModeBar();
          renderRail();
        });
      }
      break;
    }
    case "acp.fork": {
      const s = activeSession();
      if (s) {
        void daemonAction({ type: "acpFork", session: s.id }).then((res) => {
          if (res.ok && res.data?.sessionId) {
            void showStarted(res.data.sessionId, "");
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
      if (target) askReviewIntent(target);
      break;
    }
    case "review.leverage":
    case "review.leverageAgain": {
      // The session whose review is on show, since a reading costs money
      // and the point may rest elsewhere. Else the one at point.
      const shown = currentTarget();
      const target =
        shown?.type === "session" && state.slot.tab === "review"
          ? shown
          : item?.kind === "session"
            ? { type: "session", id: item.session.id, scope: item.scope }
            : shown?.type === "session"
              ? shown
              : null;
      if (target) void askLeverageReading(target, cmd === "review.leverageAgain");
      break;
    }
    case "review.queue": {
      const next = queueNext(state.graph?.reviewQueue ?? [], activeSession()?.id ?? null);
      if (next) {
        state.slot.tab = "review";
        openTarget({ type: "session", id: next, scope: "live" });
      } else {
        notifyInfo("No other session has work waiting for review.");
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
      if (state.focusPane === "rail" && state.railMode === "inbox" && item?.kind === "inbox") {
        const opt = inboxPrimaryOption(item.entry);
        if (opt) void resolveInboxOption(item.entry, opt.optionId);
        else openInboxEntry(item.entry);
      } else if (shownReview()) {
        giveReviewVerdict("approved");
      } else if (state.railMode === "inbox" && item?.kind === "inbox") {
        const opt = inboxPrimaryOption(item.entry);
        if (opt) void resolveInboxOption(item.entry, opt.optionId);
        else openInboxEntry(item.entry);
      }
      break;
    case "review.reject":
      if (state.focusPane === "rail" && state.railMode === "inbox" && item?.kind === "inbox") {
        void markTriageItem(item.entry, "seen");
      } else if (shownReview()) {
        giveReviewVerdict("rejected");
      } else if (state.railMode === "inbox" && item?.kind === "inbox") {
        void markTriageItem(item.entry, "seen");
      } else if (item?.kind === "session" && item.session.unread) {
        void markSessionSeen(item.session);
      }
      break;
    case "review.comment":
      giveReviewVerdict("comment");
      break;
    case "review.edit": {
      const shown = shownReview();
      if (shown?.card.flag) {
        const place = shown.card.flag.place;
        const root = shown.current.reading.record.subject.worktree.replace(/\/$/, "");
        if (place) openEditorPath(`${root}/${place.path}`, place.line);
      } else if (shown) {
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

function isInteractiveControl(node) {
  if (!node || node === document.body || node === $("rail-list")) return false;
  const tag = node.tagName;
  if (tag === "BUTTON" || tag === "A" || tag === "SUMMARY") return true;
  const role = node.getAttribute?.("role");
  return role === "button" || role === "link" || role === "tab";
}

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
    if (state.orchestrator.open) {
      closeOrchestrator();
      return;
    }
    if (
      document.activeElement &&
      document.activeElement !== document.body &&
      document.activeElement !== $("rail-list")
    ) {
      document.activeElement.blur();
    } else if (state.view === "projects" && state.activeProjectId) {
      showProjectsView();
    } else if (state.view === "projects" && (state.projectsFilter || state.projectsPhase !== "all")) {
      state.projectsFilter = "";
      state.projectsPhase = "all";
      projectsFilterBox?.set("");
      renderProjectsView();
    } else if (
      state.view === "workspace" &&
      state.slot.tab === "review" &&
      paneReview?.note &&
      !paneReview.busy.has(paneReview.note.key)
    ) {
      paneReview.note = null;
      paneReview.version += 1;
      renderWorkspace();
    }
    hideHoverCard(true);
    setMode("normal");
    return;
  }

  if (state.mode === "picker") {
    if (trapModalTab($("picker-modal"), e)) return;
    const isIjkl = state.keymap.preset === "ijkl";
    const downCtrl = isIjkl ? e.key === "n" || e.key === "k" : e.key === "n" || e.key === "j";
    const upCtrl = isIjkl ? e.key === "p" || e.key === "i" : e.key === "p" || e.key === "k";
    const maxIdx = Math.max(0, Math.min(state.pickerItems.length, PICKER_VISIBLE_CAP) - 1);
    if (e.key === "ArrowDown" || (e.ctrlKey && downCtrl)) {
      e.preventDefault();
      state.pickerIndex = Math.max(0, Math.min(maxIdx, state.pickerIndex + 1));
      markPickerSelection();
    } else if (e.key === "ArrowUp" || (e.ctrlKey && upCtrl)) {
      e.preventDefault();
      state.pickerIndex = Math.max(0, state.pickerIndex - 1);
      markPickerSelection();
    } else if (e.key === "Enter") {
      // Reached when the picker's box does not hold the caret.
      e.preventDefault();
      runPicked();
    }
    return;
  }

  if (state.mode === "sheet") {
    if (trapModalTab($("sheet-modal"), e)) return;
    if (
      state.sheetTag === "help" &&
      e.key === "?" &&
      !e.metaKey &&
      !e.ctrlKey &&
      !e.altKey
    ) {
      e.preventDefault();
      closeSheet();
    } else if (state.sheetTag === "diagram" && !e.metaKey && !e.ctrlKey && !e.altKey) {
      const btn =
        e.key === "+" || e.key === "="
          ? $("sheet-modal")?.querySelector('[data-dg-action="zoom-in"]')
          : e.key === "-"
            ? $("sheet-modal")?.querySelector('[data-dg-action="zoom-out"]')
            : e.key === "0"
              ? $("sheet-modal")?.querySelector('[data-dg-action="zoom-reset"]')
              : null;
      if (btn) {
        e.preventDefault();
        btn.click();
      }
    }
    return;
  }
  const activeEl = document.activeElement;
  const tag = activeEl?.tagName;
  if (tag === "TEXTAREA" || tag === "INPUT" || tag === "SELECT") return;
  if (e.metaKey || e.ctrlKey || e.altKey) return;

  const key = keyToken(e);
  if (key === "Shift" || key === "Control" || key === "Alt" || key === "Meta") return;

  if (state.mode === "leader") {
    if (key === "Backspace") {
      e.preventDefault();
      if (!state.chord) {
        setMode("normal");
      } else {
        const parent = state.chord.includes(" ")
          ? state.chord.slice(0, state.chord.lastIndexOf(" "))
          : "";
        setMode("leader", parent);
      }
      return;
    }
    if (pressLeader(key)) {
      e.preventDefault();
      return;
    }
    // The chord had run its command and this key does not go on from it:
    // it is an ordinary key, handled below.
  }

  // Let native interactive controls keep Enter and Space activation.
  if (!state.chord && (key === "Enter" || key === " ") && isInteractiveControl(activeEl)) {
    return;
  }

  // Home: whatever is typed is a search, wherever the caret was.
  if (state.view === "home" && state.mode === "normal" && !state.chord && key !== " " && key !== "?") {
    if (key === "/" || key === "ArrowDown") {
      e.preventDefault();
      homeBox.focus();
      return;
    }
    if (key.length === 1) {
      // The key's character goes on to the box the caret is now in.
      homeBox.focus();
      return;
    }
  }

  // Single-key permission option disposition (`1`..`3`) in Inbox NORMAL mode
  if (!state.chord && state.railMode === "inbox" && (key === "1" || key === "2" || key === "3")) {
    const item = pointItem();
    const opt = item?.kind === "inbox" ? item.entry.options?.[Number(key) - 1] : null;
    if (opt) {
      e.preventDefault();
      void resolveInboxOption(item.entry, opt.optionId);
      return;
    }
  }

  // NORMAL mode single-key and multi-key (gg, gx) dispatch
  const candidate = state.chord ? `${state.chord}${key}` : key;
  const direct = Object.hasOwn(state.keymap.normal, candidate)
    ? state.keymap.normal[candidate]
    : undefined;
  if (direct) {
    // Keep Shift+Tab and general Tab focus traversal free; only use Tab to
    // fold/unfold when focus is on #rail-list pointing at a section row.
    if (key === "Tab" && (e.shiftKey || (direct === "section.toggle" && (activeEl !== $("rail-list") || pointItem()?.kind !== "section")))) {
      return;
    }
    e.preventDefault();
    if (state.chord) {
      state.chord = "";
      updateModeBar();
    }
    executeCommand(direct);
    return;
  }
  const hasPrefix = Object.keys(state.keymap.normal).some(
    (k) => !NAMED_KEY.test(k) && k.length > candidate.length && k.startsWith(candidate),
  );
  if (hasPrefix) {
    e.preventDefault();
    state.chord = candidate;
    updateModeBar();
  } else if (state.chord) {
    state.chord = "";
    updateModeBar();
  }
});

// Close leader popup on outside click
document.addEventListener("click", (e) => {
  if (state.mode === "leader" && !e.target.closest?.("#which-key")) {
    setMode("normal");
  }
});

// A card opens only for a pointer that moved onto its trigger. A click, a key
// or a closed dialog can put new content under a resting pointer, and that
// must not open a card nobody pointed at.
let hoverArmed = false;
let pointerX = NaN;
let pointerY = NaN;
document.addEventListener("mousemove", (e) => {
  if (e.clientX === pointerX && e.clientY === pointerY) return;
  pointerX = e.clientX;
  pointerY = e.clientY;
  hoverArmed = true;
});
for (const type of ["mousedown", "keydown"]) {
  document.addEventListener(type, () => {
    hoverArmed = false;
  }, true);
}

// Mouse hover detail popover (with 240ms intent delay)
let pendingHoverUri = null;
document.addEventListener("mouseover", (e) => {
  if (
    state.hoverPinned ||
    state.mode === "insert" ||
    state.mode === "steer" ||
    state.mode === "picker" ||
    state.mode === "sheet" ||
    state.mode === "leader"
  ) {
    return;
  }
  if (e.target.closest?.("#hover-card")) {
    // Reaching the card cancels the hide that leaving its trigger started.
    clearTimeout(hoverTimer);
    hoverTimer = null;
    pendingHoverUri = null;
    return;
  }
  const target = e.target.closest?.("[data-entity]");
  if (!target) return;
  const uri = target.dataset.entity;
  if (uri === state.hoverUri && !hoverTimer) return;
  if (uri === pendingHoverUri && hoverTimer) return;
  clearTimeout(hoverTimer);
  pendingHoverUri = uri;
  hoverTimer = setTimeout(() => {
    hoverTimer = null;
    pendingHoverUri = null;
    if (hoverArmed && state.mode === "normal") showHoverCard(uri, false, target);
  }, 240);
});
document.addEventListener("mouseout", (e) => {
  if (state.hoverPinned || (!hoverTimer && !state.hoverUri)) return;
  const related = e.relatedTarget;
  if (related?.closest?.("#hover-card") || related?.closest?.("[data-entity]")) return;
  clearTimeout(hoverTimer);
  pendingHoverUri = null;
  hoverTimer = setTimeout(() => {
    hoverTimer = null;
    hideHoverCard(false);
  }, 300);
});

let resizeTimer = null;
addEventListener("resize", () => {
  clearTimeout(resizeTimer);
  resizeTimer = setTimeout(() => {
    resizeTimer = null;
    const card = $("hover-card");
    if (card && !card.hidden) {
      if (state.hoverPinned) placeHoverCard(card, null);
      else hideHoverCard(false);
    }
    const nextWidth = $("stage")?.clientWidth ?? 0;
    if (nextWidth > 0 && Math.abs(nextWidth - state.stageWidth) >= 24) {
      state.stageWidth = nextWidth;
      if (state.graph && state.view !== "home") renderWorkspace();
    }
  }, 120);
});

// The text style.css cuts short with an ellipsis or a line clamp. While it
// is cut short, hovering it shows it whole.
const CLIPPED_TEXT = [
  "#status",
  ".mode-label",
  ".rail-title",
  ".rail-headline",
  ".rail-sub",
  ".rail-summary",
  ".grey-pill",
  ".slot-head-top h2",
  ".chip .label",
  ".tool-run > summary > .mono",
  ".review-why",
  ".picker-row-sub",
  ".crumb-btn",
  ".session-headline-text",
  ".home-status",
  ".home-scope-label",
  ".home-card-sub",
  ".home-linked button",
  ".home-row-label",
  ".home-row-meta",
].join(", ");
document.addEventListener("mouseover", (e) => {
  const node = e.target.closest?.(CLIPPED_TEXT);
  if (!node) return;
  const text = node.textContent.trim();
  const own = node.getAttribute("title");
  // A title that says more than the text is the element's own.
  if (own !== null && own !== text) return;
  if (node.scrollWidth > node.clientWidth || node.scrollHeight > node.clientHeight) node.setAttribute("title", text);
  else node.removeAttribute("title");
});

// --- Home: One Finder Over Everything ---
//
// web/finder.js ranks; this builds what it ranks from the graph and draws
// the hits: the best in a card under the box, the rest in a list below
// it. With nothing typed the page shows only the kinds of things there
// are, each a way into a list of them.

/** The categories of the home page, in order, as [key, name]: the first HOME_TILES are tiles, the rest a quiet line under them. */
const HOME_CATEGORIES = [
  ["needs", "Needs you"],
  ["sessions", "Sessions"],
  ["prs", "Pull requests"],
  ["projects", "Projects"],
  ["streams", "Workstreams"],
  ["issues", "Issues"],
  ["slack", "Slack threads"],
  ["artifacts", "Docs & plans"],
  ["worktrees", "Worktrees"],
  ["commits", "Commits"],
  ["links", "Links"],
  ["watches", "Watches"],
];
const HOME_TILES = 4;
const HOME_CATEGORY_NAMES = new Map(HOME_CATEGORIES);
const HOME_HITS_MAX = 40;

const OBJECT_CATEGORY = {
  pullRequest: "prs",
  issueOrPullRequest: "prs",
  issue: "issues",
  slackThread: "slack",
  commit: "commits",
  link: "links",
};

/** Words a kind of object is also found by. */
const OBJECT_WORDS = {
  pullRequest: "pr pull request",
  issueOrPullRequest: "pr pull request issue",
  issue: "issue",
  slackThread: "slack thread",
  commit: "commit",
  link: "link url",
};

/** Commands that do their work over the home page; any other leaves it for the workspace first. */
const HOME_COMMANDS = new Set([
  "mode.leader",
  "picker.all",
  "picker.sessions",
  "picker.objects",
  "help.toggle",
  "acp.spawn",
  "watch.add",
  "workstream.new",
  "view.home",
  "view.projects",
]);

/** How recent `millis` is at `now`, in [0, 1]: 1 at once, half after three days. */
function homeRecency(millis, now) {
  if (!millis) return 0;
  return 0.5 ** (Math.max(0, now - millis) / (3 * 86_400_000));
}

/**
 * Every node the finder searches, and the edges between them: the
 * graph's own, the closed sessions' when loaded, and the links the page
 * knows besides (a repository to what is in it, a project to its
 * streams, a watch to its session, an overlap to its two sessions).
 * Live things come first, so a closed copy never hides a live one.
 */
function buildHomeNodes(graph, history) {
  const now = graph.generatedAt ?? Date.now();
  const needs = new Map();
  for (const entry of graph.inbox ?? []) {
    if (!needs.has(entry.targetUri)) needs.set(entry.targetUri, entry);
  }
  const nodes = [];
  const edges = [...(graph.edges ?? []), ...(history?.edges ?? [])];
  const seen = new Set();
  const add = (spec) => {
    if (seen.has(spec.uri)) return;
    seen.add(spec.uri);
    const inbox = needs.get(spec.uri) ?? null;
    nodes.push(
      finderNode({
        ...spec,
        categories: inbox ? [...spec.categories, "needs"] : spec.categories,
        prior: inbox ? Math.max(spec.prior, 0.9) : spec.prior,
        inbox,
      }),
    );
  };
  const repos = new Map();
  // Closed things link to their repository too, so it finds them, but only
  // live ones count toward it.
  const inRepo = (uri, repository, counted, live) => {
    if (!repository) return;
    let repo = repos.get(repository);
    if (!repo) repos.set(repository, (repo = { sessions: 0, prs: 0, worktrees: 0, live: false }));
    if (live) {
      repo.live = true;
      if (counted) repo[counted] += 1;
    }
    edges.push({ from: uri, to: `repo:${repository}`, weight: 3 });
  };

  const addSession = (s, scope) => {
    if (s.supersededBy) return;
    const uri = `session:${s.id}`;
    const live = scope === "live";
    const urgency = s.activity === "waitingOnUser" || s.unread ? 1 : s.activity === "working" ? 0.5 : 0;
    add({
      uri,
      type: "session",
      data: s,
      scope,
      categories: ["sessions"],
      label: s.title,
      kind: live ? "session" : "closed",
      sub: sessionHeadline(s),
      also: [
        [s.topic, 0.8],
        [s.repository ?? s.folder, 0.7],
        [s.branch, 0.7],
        [s.project, 0.6],
        [s.harness, 0.6],
        [live ? "session" : "session closed", 0.5],
      ],
      prose: [
        [s.summary?.text, 0.5],
        [s.id, 0.4],
      ],
      prior: live
        ? 0.25 + 0.35 * urgency + 0.4 * homeRecency(s.modified, now)
        : 0.2 * homeRecency(s.modified, now),
      target: { type: "session", id: s.id, scope },
    });
    inRepo(uri, s.repository, "sessions", live);
  };
  const addObject = (o, scope) => {
    const uri = `object:${o.id}`;
    const open = o.state === "open" || o.state === "draft";
    const trouble =
      open &&
      (o.ciState === "failure" ||
        o.reviewDecision === "changesRequested" ||
        o.unresolvedThreads > 0 ||
        o.reviewRequested);
    add({
      uri,
      type: "object",
      data: o,
      scope,
      categories: [OBJECT_CATEGORY[o.kind] ?? "links"],
      label: o.label,
      kind: KIND[o.kind] ?? o.kind,
      sub: o.repository ?? o.url ?? null,
      also: [
        [o.repository, 0.7],
        [o.headBranch, 0.7],
        [o.author, 0.5],
        [OBJECT_WORDS[o.kind], 0.5],
      ],
      prose: [[o.url, 0.4]],
      prior:
        (open ? 0.3 : 0.05) +
        (trouble ? 0.3 : 0) +
        (o.authored ? 0.1 : 0) +
        0.3 * homeRecency(Date.parse(o.updatedAt ?? "") || 0, now),
      target: { type: "object", id: o.id, scope },
    });
    inRepo(uri, o.repository, OBJECT_CATEGORY[o.kind] === "prs" ? "prs" : null, scope === "live");
  };

  for (const s of graph.sessions) addSession(s, "live");
  for (const o of graph.objects) addObject(o, "live");
  for (const s of history?.sessions ?? []) addSession(s, "history");
  for (const o of history?.objects ?? []) addObject(o, "history");

  for (const ws of graph.workstreams ?? []) {
    const uri = `workstream:${ws.id}`;
    add({
      uri,
      type: "workstream",
      data: ws,
      categories: ["streams"],
      label: ws.name,
      kind: "stream",
      sub: ws.summary ?? null,
      also: [["workstream stream", 0.5]],
      prose: [[ws.summary, 0.6]],
      prior: (ws.status === "active" ? 0.4 : 0.1) + Math.min(0.3, 0.1 * ws.sessions.length),
      target: { type: "workstream", id: ws.id, scope: "live" },
    });
    if (ws.projectId) edges.push({ from: `project:${ws.projectId}`, to: uri, weight: 6 });
  }
  for (const p of graph.projects ?? []) {
    const uri = `project:${p.id}`;
    add({
      uri,
      type: "project",
      data: p,
      categories: ["projects"],
      label: p.name,
      kind: "project",
      sub: p.summary ?? null,
      also: [
        ["project", 0.5],
        ...(p.repositories ?? []).map((repo) => [repo, 0.6]),
      ],
      prose: [[p.summary, 0.7]],
      prior:
        0.35 +
        (p.attention > 0 ? 0.25 : 0) +
        Math.min(0.3, 0.08 * ((p.sessions?.length ?? 0) + (p.prs?.length ?? 0))),
      target: { type: "project", id: p.id, scope: "live" },
    });
  }
  for (const wt of graph.worktrees ?? []) {
    const uri = `worktree:${wt.id}`;
    const name = wt.folder.split("/").filter(Boolean).pop() ?? wt.folder;
    add({
      uri,
      type: "worktree",
      data: wt,
      categories: ["worktrees"],
      label: !wt.branch || name.includes(wt.branch) ? name : `${name} · ${wt.branch}`,
      kind: "worktree",
      sub: wt.folder,
      also: [
        [wt.branch, 0.8],
        [wt.repository, 0.7],
        [wt.folder, 0.6],
        ["worktree", 0.5],
      ],
      prior: (wt.sessions?.length ? 0.4 : 0.05) + (wt.dirtyCount > 0 ? 0.1 : 0),
      target: { type: "worktree", id: wt.id, scope: "live" },
    });
    inRepo(uri, wt.repository, "worktrees", true);
  }
  for (const art of graph.artifacts ?? []) {
    const uri = `artifact:${art.id}`;
    add({
      uri,
      type: "artifact",
      data: art,
      categories: ["artifacts"],
      label: art.title,
      kind: art.kind,
      sub: art.displayPath,
      also: [
        [art.displayPath, 0.6],
        [`${art.kind} doc`, 0.5],
      ],
      prior: 0.2 + 0.4 * homeRecency(art.modified, now),
      target: { type: "artifact", id: art.id, scope: "live" },
    });
    if (art.workstreamId) edges.push({ from: uri, to: `workstream:${art.workstreamId}`, weight: 3 });
  }
  for (const w of graph.watches ?? []) {
    const uri = `watch:${w.id}`;
    add({
      uri,
      type: "watch",
      data: w,
      categories: ["watches"],
      label: w.trigger.condition,
      kind: "watch",
      sub: w.rawText,
      also: [[`watch ${w.status}`, 0.5]],
      prose: [[w.rawText, 0.6]],
      prior: w.status === "active" ? 0.4 : 0.1,
      target: { type: "watch", id: w.id, scope: "live" },
    });
    edges.push({ from: uri, to: `session:${w.targetSession}`, weight: 5 });
  }
  const titles = new Map(graph.sessions.map((s) => [s.id, s.title]));
  for (const ov of graph.overlaps ?? []) {
    const id = overlapId(ov);
    const uri = `overlap:${id}`;
    add({
      uri,
      type: "overlap",
      data: ov,
      categories: ["overlaps"],
      label: `${titles.get(ov.sessions[0]) ?? ov.sessions[0]} ↔ ${titles.get(ov.sessions[1]) ?? ov.sessions[1]}`,
      // Its name is its sessions' names: it should not outrank them for their own words.
      labelWeight: 0.6,
      kind: "overlap",
      sub: ov.details.map(overlapLabel).join(" · "),
      also: [["overlap", 0.5]],
      prior: ov.severity === "high" ? 0.4 : 0.1,
      target: { type: "overlap", id, scope: "live" },
    });
    for (const sid of ov.sessions) edges.push({ from: uri, to: `session:${sid}`, weight: 4 });
  }
  for (const [name, repo] of repos) {
    add({
      uri: `repo:${name}`,
      type: "repo",
      data: { name, ...repo },
      categories: ["repos"],
      label: name,
      kind: "repository",
      sub: null,
      also: [
        [name.split("/").pop(), 0.9],
        ["repo repository project", 0.5],
      ],
      prior: 0.2 + Math.min(0.5, 0.15 * repo.sessions) + Math.min(0.3, 0.02 * repo.prs),
      target: null,
    });
  }
  return { nodes, edges };
}

/** The finder's nodes and adjacency for the graph and history on hand, built once for each. */
let homeIndexCache = null;

function homeIndex() {
  const { graph, history } = state;
  if (!graph) {
    return { graph: null, history: null, nodes: [], adjacency: new Map(), byUri: new Map() };
  }
  if (homeIndexCache?.graph !== graph || homeIndexCache.history !== history) {
    const { nodes, edges } = buildHomeNodes(graph, history);
    homeIndexCache = {
      graph,
      history,
      nodes,
      adjacency: finderAdjacency(edges),
      byUri: new Map(nodes.map((node) => [node.uri, node])),
    };
  }
  return homeIndexCache;
}

/** The index the hits on show were ranked from. */
let homeRankedFrom = null;

/**
 * Ranks the hits for what is typed and the scope. `keep` holds the
 * selection on the node it was on, as when the graph changes under it;
 * otherwise the top hit is selected, as when what is typed changes.
 */
function rankHome(keep) {
  const index = homeIndex();
  const home = state.home;
  const selected = keep ? home.hits[home.index]?.node.uri : null;
  home.hits = finderRank(index.nodes, index.adjacency, home.query, home.scopes.at(-1) ?? null, HOME_HITS_MAX);
  const kept = selected ? home.hits.findIndex((hit) => hit.node.uri === selected) : -1;
  home.index = Math.max(0, kept);
  homeRankedFrom = index;
}

function homeScopeName(scope) {
  return scope.category ? HOME_CATEGORY_NAMES.get(scope.category) ?? scope.category : `Around ${scope.label}`;
}

function homePlaceholder() {
  const scope = state.home.scopes.at(-1);
  if (!scope) return "Search sessions, PRs, projects, docs…";
  if (scope.category) return `Search ${homeScopeName(scope).toLowerCase()}…`;
  return "Search linked items…";
}

/** `label` with what the query matched in it marked. */
function homeHighlighted(label) {
  const marked = finderHighlights(label, state.home.query);
  if (marked.length === 0) return label;
  const out = [];
  let at = 0;
  for (let i = 0; i < marked.length; ) {
    let end = i;
    while (end + 1 < marked.length && marked[end + 1] === marked[end] + 1) end += 1;
    const from = marked[i];
    const to = marked[end] + 1;
    if (from > at) out.push(label.slice(at, from));
    out.push(el("mark", {}, label.slice(from, to)));
    at = to;
    i = end + 1;
  }
  if (at < label.length) out.push(label.slice(at));
  return out;
}

/** The facts a card shows of `node`, as `{text, tone, dot}`, most telling first. */
function homeMeta(node) {
  const d = node.data;
  const facts = [];
  const push = (text, tone = null, dot = null) => {
    if (text) facts.push({ text: String(text), tone, dot });
  };
  switch (node.type) {
    case "session":
      if (node.scope === "history") push("closed");
      else push(ACTIVITY[d.activity] ?? d.activity, d.activity === "waitingOnUser" ? "warn" : null, `is-${d.activity}`);
      push(d.repository ?? d.folder);
      push(d.branch);
      push(d.modified && ago(d.modified));
      break;
    case "object": {
      if (d.state && d.state !== "unknown") push(d.state, null, d.state);
      const ci = formatCi(d.ciState);
      if (ci) push(ci.text, ci.tone);
      const decision = formatReviewDecision(d.reviewDecision);
      if (decision) push(decision.text, decision.tone);
      if (d.unresolvedThreads > 0) push(plural(d.unresolvedThreads, "unresolved thread"), "warn");
      if (d.reviewRequested) push("review requested", "warn");
      push(d.author && `by ${d.author}`);
      const updated = Date.parse(d.updatedAt ?? "");
      if (updated) push(ago(updated));
      break;
    }
    case "workstream":
      push(d.status);
      push(plural(d.sessions.length, "session"));
      if (d.objects.length > 0) push(plural(d.objects.length, "object"));
      break;
    case "worktree":
      push(d.repository);
      push(d.branch);
      push(d.dirtyCount > 0 ? `${d.dirtyCount} uncommitted` : "clean", d.dirtyCount > 0 ? "warn" : null);
      if (d.ahead || d.behind) push(`↑${d.ahead} ↓${d.behind}`);
      if (d.sessions?.length) push(plural(d.sessions.length, "session"));
      break;
    case "artifact":
      push(d.kind);
      push(d.modified && ago(d.modified));
      break;
    case "watch":
      push(d.status);
      if (d.fireCount > 0) push(`fired ${plural(d.fireCount, "time")}`);
      break;
    case "overlap":
      push(`${d.severity} overlap`, d.severity === "high" ? "bad" : null);
      break;
    case "project":
      if ((d.sessions?.length ?? 0) > 0) push(plural(d.sessions.length, "session"));
      if ((d.prs?.length ?? 0) > 0) push(plural(d.prs.length, "open PR"));
      if ((d.attention ?? 0) > 0) push(`${d.attention} need you`, "warn");
      if ((d.repositories?.length ?? 0) > 0) push(d.repositories[0]);
      break;
    case "repo":
      if (d.sessions > 0) push(plural(d.sessions, "live session"));
      if (d.prs > 0) push(plural(d.prs, "PR"));
      if (d.worktrees > 0) push(plural(d.worktrees, "worktree"));
      break;
  }
  return facts;
}

/** Up to `max` nodes linked to `node`, strongest link first; repositories, which link to everything in them, aside. */
function homeLinked(node, max) {
  const index = homeIndex();
  const linked = [];
  for (const [uri, weight] of index.adjacency.get(node.uri) ?? []) {
    const other = index.byUri.get(uri);
    if (other && other.type !== "repo") linked.push({ other, weight });
  }
  linked.sort(
    (a, b) => b.weight - a.weight || b.other.prior - a.other.prior || (a.other.uri < b.other.uri ? -1 : 1),
  );
  return { shown: linked.slice(0, max).map((l) => l.other), more: Math.max(0, linked.length - max) };
}

/** A button that opens `node`, for the card's line of what is linked. */
function homeNodeButton(node) {
  return el(
    "button",
    {
      type: "button",
      title: `${node.kind}: ${node.label}`,
      onclick: (e) => {
        e.stopPropagation();
        runHomeNode(node, false);
      },
    },
    node.label,
  );
}

function homeCardNodes(hit) {
  const node = hit.node;
  const via = hit.via ? homeIndex().byUri.get(hit.via) : null;
  const badge = node.inbox ? INBOX_BADGES[node.inbox.kind] ?? [node.inbox.kind, ""] : null;
  const why = badge && (badge[0].toLowerCase() === node.kind.toLowerCase() ? "needs you" : badge[0]);
  const { shown, more } = homeLinked(node, 3);
  const linked = shown.filter((other) => other !== via);
  return [
    el(
      "div",
      { class: "home-card-kicker" },
      el("span", {}, node.kind),
      why && el("span", { class: ["home-why", badge[1] && `is-${badge[1]}`].filter(Boolean).join(" ") }, why),
    ),
    el("h2", { class: "home-card-title" }, homeHighlighted(node.label)),
    node.sub && node.sub !== node.label && el("p", { class: "home-card-sub" }, node.sub),
    el(
      "div",
      { class: "home-meta" },
      homeMeta(node).map((fact) =>
        el("span", { class: fact.tone ? `is-${fact.tone}` : null }, fact.dot && el("span", { class: `dot sm ${fact.dot}` }), fact.text),
      ),
    ),
    (via || linked.length > 0) &&
      el(
        "div",
        { class: "home-linked" },
        via && el("span", {}, "found via"),
        via && homeNodeButton(via),
        linked.length > 0 && el("span", {}, via ? "· linked" : "linked"),
        linked.map(homeNodeButton),
        more > 0 && el("span", {}, `+${more}`),
      ),
  ];
}

function homeRowNode(hit, i) {
  const node = hit.node;
  const via = hit.via ? homeIndex().byUri.get(hit.via) : null;
  const facts = homeMeta(node).slice(0, 2).map((fact) => fact.text);
  return el(
    "li",
    {
      id: `home-opt-${i}`,
      role: "option",
      "aria-selected": String(i === state.home.index),
      class: i === state.home.index ? "is-selected" : null,
      onclick: () => activateHome(i),
      onmousemove: () => {
        if (hoverArmed) selectHome(i);
      },
    },
    el("span", { class: "home-row-kind" }, node.kind),
    el("span", { class: "home-row-label" }, homeHighlighted(node.label)),
    el("span", { class: "home-row-meta" }, via ? `via ${via.label}` : facts.join(" · ")),
  );
}

/** Whether the finder is in use: something is typed or a scope is chosen. */
function homeActive() {
  return state.home.query.trim() !== "" || state.home.scopes.length > 0;
}

function renderHomeHits() {
  const { hits, query } = state.home;
  const card = $("home-card");
  const list = $("home-results");
  const active = homeActive();
  homeBox.input.setAttribute("aria-expanded", String(active && hits.length > 0));
  card.hidden = !active;
  if (!active || hits.length === 0) {
    list.hidden = true;
    fill(list);
    homeBox.input.removeAttribute("aria-activedescendant");
    card.className = "home-card is-empty";
    card.removeAttribute("aria-selected");
    fill(card, active && el("p", { class: "home-card-sub" }, query.trim() ? `Nothing matches “${query.trim()}”.` : "Nothing here yet."));
    return;
  }
  fill(card, homeCardNodes(hits[0]));
  const rest = hits.slice(1);
  list.hidden = rest.length === 0;
  fill(list, rest.map((hit, i) => homeRowNode(hit, i + 1)));
  markHomeSelection();
}

/** Shows which hit is selected, without drawing the hits again. */
function markHomeSelection() {
  const index = state.home.index;
  const card = $("home-card");
  card.className = ["home-card", index === 0 && "is-selected"].filter(Boolean).join(" ");
  card.setAttribute("aria-selected", String(index === 0));
  const rows = $("home-results").children;
  for (let i = 0; i < rows.length; i += 1) {
    const on = i + 1 === index;
    rows[i].classList.toggle("is-selected", on);
    rows[i].setAttribute("aria-selected", String(on));
  }
  const shown = index === 0 ? card : rows[index - 1];
  if (shown) {
    homeBox.input.setAttribute("aria-activedescendant", shown.id);
    if (index > 0) shown.scrollIntoView({ block: "nearest" });
  }
}

function selectHome(i) {
  const next = Math.max(0, Math.min(state.home.hits.length - 1, i));
  if (next === state.home.index) return;
  state.home.index = next;
  markHomeSelection();
}

function renderHomeScopes() {
  const host = $("home-scopes");
  const sig = JSON.stringify(state.home.scopes);
  if (host.dataset.sig !== sig) {
    host.dataset.sig = sig;
    fill(
      host,
      state.home.scopes.map((scope, i) =>
        el(
          "span",
          { class: "home-scope" },
          el("span", { class: "home-scope-label" }, homeScopeName(scope)),
          el(
            "button",
            {
              type: "button",
              title: "Leave (Backspace)",
              "aria-label": `Leave ${homeScopeName(scope)}`,
              onclick: () => {
                state.home.scopes.splice(i);
                homeScopeChanged();
              },
            },
            "×",
          ),
        ),
      ),
    );
    homeBox.placeholder(homePlaceholder());
  }
}

function renderHomeCategories() {
  const nav = $("home-categories");
  nav.hidden = homeActive();
  if (nav.hidden) return;
  const graph = state.graph;
  const counts = new Map();
  for (const node of homeIndex().nodes) {
    // Tiles count what is live; closed things are found by searching.
    if (node.scope === "history" || (node.type === "repo" && !node.data.live)) continue;
    for (const category of node.categories) counts.set(category, (counts.get(category) ?? 0) + 1);
  }
  const live = graph.sessions.filter((s) => !s.supersededBy);
  const waiting = countSessionsWaitingOnYou(graph);
  const working = live.filter((s) => s.activity === "working").length;
  const prs = graph.objects.filter((o) => OBJECT_CATEGORY[o.kind] === "prs" && (o.state === "open" || o.state === "draft"));
  const failing = prs.filter((o) => o.ciState === "failure").length;
  const toReview = prs.filter((o) => o.reviewRequested).length;
  const projects = graph.projects ?? [];
  const projAttention = projects.reduce((sum, p) => sum + (p.attention ?? 0), 0);
  const hints = {
    needs: (counts.get("needs") ?? 0) === 0 ? "all clear" : plural((graph.inbox ?? []).length, "inbox item"),
    sessions: waiting > 0 ? `${waiting} waiting on you` : working > 0 ? `${working} working` : graph.historyCount > 0 ? `${graph.historyCount} closed` : null,
    prs: failing > 0 ? `${failing} failing CI` : toReview > 0 ? `${toReview} to review` : prs.length > 0 ? `${prs.length} open` : null,
    projects: graph.projectsPending
      ? "summarizing…"
      : projAttention > 0
        ? `${projAttention} need attention`
        : projects.length > 0
          ? `${plural(live.length, "session")} · ${plural(prs.length, "PR")}`
          : null,
  };
  const scopeTo = (category) => () => {
    if (category === "projects") {
      showProjectsView();
      return;
    }
    pushHomeScope({ category });
  };
  fill(
    nav,
    el(
      "div",
      { class: "home-tiles" },
      HOME_CATEGORIES.slice(0, HOME_TILES).map(([key, name]) =>
        el(
          "button",
          {
            type: "button",
            class: ["home-tile", key === "needs" && (counts.get(key) ?? 0) > 0 && "is-attention"].filter(Boolean).join(" "),
            onclick: scopeTo(key),
          },
          el("span", { class: "home-tile-count" }, counts.get(key) ?? 0),
          el("span", { class: "home-tile-label" }, name),
          el("span", { class: "home-tile-hint" }, hints[key] ?? ""),
        ),
      ),
    ),
    el(
      "div",
      { class: "home-more" },
      HOME_CATEGORIES.slice(HOME_TILES)
        .filter(([key]) => (counts.get(key) ?? 0) > 0)
        .map(([key, name]) =>
          el("button", { type: "button", onclick: scopeTo(key) }, name, el("span", { class: "home-more-count" }, counts.get(key))),
        ),
    ),
  );
}

function renderHome() {
  $("home-status").textContent = $("status").textContent;
  if (homeRankedFrom !== homeIndex()) rankHome(true);
  renderHomeScopes();
  renderHomeHits();
  renderHomeCategories();
}

function homeScopeChanged() {
  state.home.query = "";
  homeBox.set("");
  rankHome(false);
  renderHome();
  homeBox.focus();
}

function pushHomeScope(scope) {
  const top = state.home.scopes.at(-1);
  if (top && top.category === scope.category && top.around === scope.around) return;
  state.home.scopes.push(scope);
  homeScopeChanged();
}

/** Narrows the finder to what is linked to `node`. */
function pivotHome(node) {
  pushHomeScope({ around: node.uri, label: node.label });
}

/**
 * Goes to `node`: opens it in the workspace, or, for what has no page of
 * its own (a repository, a project), searches around it. `asInbox` opens
 * an inbox item as the inbox would, such as work to read on its review.
 */
function runHomeNode(node, asInbox) {
  if (!node.target) {
    pivotHome(node);
    return;
  }
  homeBox.input.blur();
  if (asInbox && node.inbox) openInboxEntry(node.inbox);
  else openTarget(node.target);
}

function activateHome(i = state.home.index) {
  const hit = state.home.hits[i];
  if (hit) runHomeNode(hit.node, state.home.scopes.at(-1)?.category === "needs");
}

/** Shows the home page afresh, with the caret in the finder. */
function showHome() {
  cancelHoverCard();
  state.view = "home";
  state.home = { query: "", scopes: [], hits: [], index: 0 };
  homeBox.set("");
  if (location.hash) history.replaceState(null, "", location.pathname);
  // Closed sessions are searched too, once loaded.
  if (!state.history && !state.historyLoading) void loadHistory();
  render();
  homeBox.focus();
}

function leaveHome() {
  homeBox.input.blur();
  state.view = "workspace";
  render();
}

// --- Projects Tile View & Per-Project Dashboard ---

/** Lazy Stage 2 project dashboard state, keyed by project id. */
const projectDashboards = new Map();

function shortModelName(model) {
  if (!model) return null;
  const tail = model.slice(model.lastIndexOf("/") + 1);
  return tail.split(":")[0] || tail;
}

function projectPrimaryCwd(project, graph) {
  if (!project || !graph) return null;
  const sessionsById = new Map((graph.sessions ?? []).map((s) => [s.id, s]));
  for (const sid of project.sessions ?? []) {
    const cwd = sessionsById.get(sid)?.cwd;
    if (cwd?.startsWith("/")) return cwd;
  }
  const objectsById = new Map((graph.objects ?? []).map((o) => [o.id, o]));
  for (const pid of project.prs ?? []) {
    const pr = objectsById.get(pid);
    if (!pr) continue;
    const wt = (graph.worktrees ?? []).find(
      (w) => w.repository && w.repository === pr.repository && (!pr.headBranch || w.branch === pr.headBranch),
    );
    if (wt?.path) return wt.path;
  }
  const repoSet = new Set(project.repositories ?? []);
  const fallbackWt = (graph.worktrees ?? []).find((w) => w.repository && repoSet.has(w.repository));
  return fallbackWt?.path ?? project.questMap?.root ?? null;
}

function projectDashboardStamp(project, graph) {
  const sessionsById = new Map((graph?.sessions ?? []).map((s) => [s.id, s]));
  const objectsById = new Map((graph?.objects ?? []).map((o) => [o.id, o]));
  return JSON.stringify([
    project.id,
    project.name,
    project.summary ?? null,
    project.phase ?? null,
    project.phaseReason ?? null,
    project.dirtyFiles ?? 0,
    project.commitsAhead ?? 0,
    project.reviewBlocks ?? 0,
    project.leverageFlags ?? 0,
    project.mergedPrs ?? [],
    graph?.dashboardSeq ?? 0,
    (graph?.dashboardOverridden ?? []).includes(project.id),
    (project.sessions ?? []).map((sid) => {
      const s = sessionsById.get(sid);
      return s
        ? [s.id, s.title, s.activity, s.branch, s.lastStopReason ?? null, s.shortSummary, s.summary?.text]
        : [sid];
    }),
    (project.prs ?? []).map((pid) => {
      const o = objectsById.get(pid);
      return o ? [o.id, o.label, o.state, o.ciState, o.reviewDecision, o.mergeState ?? null, o.unresolvedThreads] : [pid];
    }),
  ]);
}

async function loadProjectDashboard(project, stamp, forceRefresh = false) {
  if (!project) return;
  const prev = projectDashboards.get(project.id);
  if (prev?.loading && !forceRefresh && prev.stamp === stamp) return;
  prev?.abort?.abort();
  const abort = new AbortController();
  const entry = {
    stamp,
    loading: true,
    state: prev?.state === "ready" ? "ready" : "loading",
    model: prev?.model ?? null,
    cached: false,
    dashboard: prev?.dashboard ?? null,
    error: null,
    abort,
  };
  projectDashboards.set(project.id, entry);
  if (state.view === "projects" && state.activeProjectId === project.id) renderProjectsView();

  const url = forceRefresh
    ? `/api/projects/${encodeURIComponent(project.id)}/dashboard/refresh`
    : `/api/projects/${encodeURIComponent(project.id)}/dashboard`;
  try {
    const resp = await fetch(url, {
      method: forceRefresh ? "POST" : "GET",
      signal: abort.signal,
    });
    if (projectDashboards.get(project.id) !== entry) return;
    if (!resp.ok) {
      entry.loading = false;
      entry.state = "failed";
      entry.error = `Could not load project dashboard (${resp.status}).`;
      renderProjectsView();
      return;
    }
    const payload = await resp.json();
    if (projectDashboards.get(project.id) !== entry) return;
    entry.loading = false;
    if (payload.state === "ready" && payload.dashboard) {
      entry.state = "ready";
      entry.model = payload.model ?? null;
      entry.cached = Boolean(payload.cached);
      entry.overridden = Boolean(payload.overridden);
      entry.dashboard = payload.dashboard;
      entry.error = null;
    } else if (payload.state === "off") {
      entry.state = "off";
      entry.dashboard = null;
      entry.error = null;
    } else {
      entry.state = "failed";
      entry.error = payload.why ?? "Project dashboard generation failed.";
    }
  } catch (err) {
    if (err?.name === "AbortError") return;
    if (projectDashboards.get(project.id) !== entry) return;
    entry.loading = false;
    entry.state = "failed";
    entry.error = "Could not reach the Switchboard daemon.";
  }
  if (state.view === "projects" && state.activeProjectId === project.id) renderProjectsView();
}

async function recompileProjects() {
  if (state.projectsRefreshing) return;
  state.projectsRefreshing = true;
  renderProjectsView();
  try {
    const resp = await fetch("/api/projects/refresh", { method: "POST" });
    if (!resp.ok) {
      notifyError(`Could not recompile projects (${resp.status}).`);
    } else {
      notifyInfo("Recompiling projects…");
      await loadGraph();
    }
  } catch {
    notifyError("Could not reach the Switchboard daemon.");
  } finally {
    state.projectsRefreshing = false;
    renderProjectsView();
  }
}

const PROJECT_PHASES = [
  { id: "needsYou", label: "Needs you", cls: "bad" },
  { id: "readyToShip", label: "Ready to ship", cls: "ok" },
  { id: "stalled", label: "Stalled", cls: "warn" },
  { id: "likelyDone", label: "Likely done", cls: "done" },
  { id: "inFlight", label: "In flight", cls: "neutral" },
];

function projectPhaseMeta(phase) {
  return PROJECT_PHASES.find((p) => p.id === phase) ?? PROJECT_PHASES[PROJECT_PHASES.length - 1];
}

function filteredProjects(graph) {
  const projects = graph?.projects ?? [];
  const phaseFiltered =
    state.projectsPhase && state.projectsPhase !== "all"
      ? projects.filter((p) => (p.phase ?? "inFlight") === state.projectsPhase)
      : projects;
  const q = state.projectsFilter.trim().toLowerCase();
  if (!q) return phaseFiltered;
  const tokens = q.split(/\s+/).filter(Boolean);
  const sessionsById = new Map((graph?.sessions ?? []).map((s) => [s.id, s]));
  const objectsById = new Map((graph?.objects ?? []).map((o) => [o.id, o]));
  return phaseFiltered.filter((p) => {
    const phaseInfo = projectPhaseMeta(p.phase);
    const parts = [
      p.name,
      p.summary ?? "",
      phaseInfo.label,
      p.phaseReason ?? "",
      p.nextStep ?? "",
      ...(p.repositories ?? []),
      ...(p.sessions ?? []).map((sid) => {
        const s = sessionsById.get(sid);
        return s ? `${s.title} ${s.branch ?? ""} ${s.shortSummary ?? ""}` : sid;
      }),
      ...(p.prs ?? []).map((pid) => {
        const o = objectsById.get(pid);
        return o ? `${o.label} ${o.headBranch ?? ""}` : pid;
      }),
      ...(p.mergedPrs ?? []).map((pid) => objectsById.get(pid)?.label ?? pid),
    ];
    const hay = parts.join(" ").toLowerCase();
    return tokens.every((t) => hay.includes(t));
  });
}

function pointedProject(graph) {
  const list = filteredProjects(graph);
  if (list.length === 0) return null;
  return list.find((p) => p.id === state.projectPointId) ?? list[0];
}

function moveProjectPointTo(index) {
  const list = filteredProjects(state.graph);
  if (list.length === 0) return;
  const clamped = Math.max(0, Math.min(list.length - 1, index));
  state.projectPointId = list[clamped].id;
  renderProjectsView();
  const node = document.querySelector(`.project-tile[data-project-id="${CSS.escape(state.projectPointId)}"]`);
  node?.scrollIntoView?.({ block: "nearest" });
}

function moveProjectPoint(delta) {
  const list = filteredProjects(state.graph);
  if (list.length === 0) return;
  const cur = Math.max(0, list.findIndex((p) => p.id === state.projectPointId));
  moveProjectPointTo(cur + delta);
}

/** Shows the Projects tile grid, leaving any open dashboard or Home. */
function showProjectsView() {
  cancelHoverCard();
  if (state.view === "home") homeBox.input.blur();
  state.view = "projects";
  state.activeProjectId = null;
  if (location.hash !== "#projects") history.replaceState(null, "", "#projects");
  render();
}

function openCatchUpItem(item) {
  if (!item?.targetUri) return;
  if (item.targetTab) state.slot.tab = item.targetTab;
  openEntityUri(item.targetUri);
}

async function closeCatchUpSessions(sessionIds) {
  const unique = [...new Set((sessionIds ?? []).filter(Boolean))];
  if (unique.length === 0) return;
  if (unique.length === 1) {
    const res = await daemonAction({ type: "acpClose", session: unique[0] });
    if (res.ok) notifyInfo("Closed finished session.");
    return;
  }
  const res = await daemonAction({ type: "batchCloseAcp", sessions: unique });
  if (!res.ok) return;
  const closed = Array.isArray(res.data?.closed) ? res.data.closed : unique;
  if (closed.length === 0) {
    notifyError("No selected sessions were ACP-hosted and closed.");
    return;
  }
  notifyInfo(`Closed ${plural(closed.length, "finished session")}.`);
}

function catchUpBadge(item) {
  switch (item.kind) {
    case "permissionWaiting":
      return ["permission", "warn"];
    case "sessionWaiting":
      return ["waiting", "warn"];
    case "readyToMergePr":
      return ["ready", "ok"];
    case "mergedPrSession":
      return [item.safeToClose ? "merged · clean" : "merged · dirty", item.safeToClose ? "ok" : "warn"];
    case "supersededSession":
      return [item.safeToClose ? "superseded" : "superseded · dirty", item.safeToClose ? "ok" : "warn"];
    case "likelyDoneProject":
      return ["likely done", "done"];
    case "criticalOverlap":
      return ["overlap", "bad"];
    case "unworkedPrIssue":
      return ["PR needs work", "bad"];
    case "abortedSession":
      return ["stopped", "warn"];
    case "reviewDue":
      return ["review", "ok"];
    case "unshippedChanges":
      return ["unshipped", "warn"];
    case "staleReviewRequest":
      return ["review req", "warn"];
    default:
      return ["item", ""];
  }
}

function renderCatchUpRow(item) {
  const [badgeText, badgeTone] = catchUpBadge(item);
  const closable = item.closeSessionIds ?? [];
  return el(
    "li",
    { class: "catchup-row", "data-catchup-key": item.key, "data-catchup-kind": item.kind },
    el(
      "button",
      {
        type: "button",
        class: "catchup-row-main",
        onclick: () => openCatchUpItem(item),
      },
      el(
        "div",
        { class: "catchup-row-top" },
        el("span", { class: `badge${badgeTone ? ` ${badgeTone}` : ""}` }, badgeText),
        el("span", { class: "catchup-row-title", title: item.title }, item.title),
      ),
      (item.detail || item.safetyNote) &&
        el(
          "div",
          { class: "catchup-row-detail" },
          item.detail ?? "",
          item.detail && item.safetyNote ? " · " : "",
          item.safetyNote ? el("span", { class: item.safeToClose ? "catchup-safe" : "catchup-unsafe" }, item.safetyNote) : null,
        ),
    ),
    el(
      "div",
      { class: "catchup-row-actions" },
      closable.length > 0 &&
        el(
          "button",
          {
            type: "button",
            class: "btn catchup-close-btn",
            title: `Close ${plural(closable.length, "clean finished ACP session")}`,
            onclick: (e) => {
              e.stopPropagation();
              void closeCatchUpSessions(closable);
            },
          },
          closable.length > 1 ? `Close (${closable.length})` : "Close",
        ),
      item.url &&
        item.kind === "readyToMergePr" &&
        el(
          "button",
          {
            type: "button",
            class: "btn",
            title: "Open pull request on GitHub",
            onclick: (e) => {
              e.stopPropagation();
              openExternalUrl(item.url);
            },
          },
          "Merge ↗",
        ),
      el(
        "button",
        {
          type: "button",
          class: "btn catchup-dismiss-btn",
          title: "Dismiss until state changes",
          "aria-label": `Dismiss ${item.title}`,
          onclick: (e) => {
            e.stopPropagation();
            void markTriageItem(item, "seen");
          },
        },
        "×",
      ),
    ),
  );
}

function suggestionBucketLabel(bucket) {
  if (bucket === "quickWin") return ["Quick win", "ok"];
  if (bucket === "readyToClose") return ["Ready to close", "done"];
  if (bucket === "missed") return ["Missed", "warn"];
  return ["Suggestion", ""];
}

async function applySuggestionItem(suggestion) {
  if (!suggestion?.id) return;
  try {
    const resp = await fetch(`/api/suggestions/${encodeURIComponent(suggestion.id)}/apply`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: "{}",
    });
    if (!resp.ok) {
      let msg = `Could not apply suggestion (${resp.status}).`;
      try {
        const body = await resp.json();
        if (body?.error) msg = body.error;
      } catch {
        // ignore
      }
      notifyError(msg);
      return;
    }
    await loadGraph();
  } catch {
    notifyError("Could not reach the Switchboard daemon.");
  }
}

async function dismissSuggestionItem(suggestion) {
  if (!suggestion?.id) return;
  await daemonAction({ type: "updateSuggestion", id: suggestion.id, status: "dismissed" });
}

function renderSuggestionCard(suggestion) {
  const [bucketText, bucketTone] = suggestionBucketLabel(suggestion.bucket);
  const targetLabelText = suggestion.targetUri ? entityDisplayLabel(suggestion.targetUri) : null;
  return el(
    "li",
    { class: "suggestion-card", "data-suggestion-id": suggestion.id },
    el(
      "div",
      { class: "suggestion-card-top" },
      el("span", { class: `badge${bucketTone ? ` ${bucketTone}` : ""}` }, bucketText),
      el("span", { class: "suggestion-title" }, suggestion.title),
    ),
    suggestion.detail && el("p", { class: "suggestion-detail" }, suggestion.detail),
    el(
      "div",
      { class: "suggestion-actions" },
      suggestion.action &&
        el(
          "button",
          {
            type: "button",
            class: "btn primary",
            onclick: () => void applySuggestionItem(suggestion),
          },
          suggestion.actionLabel || "Apply",
        ),
      suggestion.targetUri &&
        el(
          "button",
          {
            type: "button",
            class: "btn",
            title: `Open ${suggestion.targetUri}`,
            onclick: () => openEntityUri(suggestion.targetUri),
          },
          targetLabelText,
        ),
      el(
        "button",
        {
          type: "button",
          class: "btn",
          title: "Dismiss suggestion",
          onclick: () => void dismissSuggestionItem(suggestion),
        },
        "Dismiss",
      ),
    ),
  );
}

function renderCatchUpPanel(container, graph) {
  if (!container) return;
  const cu = graph?.catchUp ?? {};
  const quickWins = cu.quickWins ?? [];
  const readyToClose = cu.readyToClose ?? [];
  const missed = cu.missed ?? [];
  const suggestions = graph?.suggestions ?? [];
  const total = quickWins.length + readyToClose.length + missed.length + suggestions.length;
  const sig = JSON.stringify([state.catchUpCollapsed, quickWins, readyToClose, missed, suggestions]);
  if (container.dataset.sig === sig) return;
  container.dataset.sig = sig;

  if (total === 0) {
    container.hidden = true;
    fill(container);
    return;
  }

  container.hidden = false;
  const allSafeCloseIds = [
    ...new Set(readyToClose.flatMap((it) => (it.safeToClose ? (it.closeSessionIds ?? []) : []))),
  ];
  const columns = [
    { id: "quickWins", title: "Unblock & Ready to Merge", items: quickWins },
    { id: "readyToClose", title: "Ready to Close", items: readyToClose },
    { id: "missed", title: "Needs Follow-Up", items: missed },
  ].filter((col) => col.items.length > 0);

  fill(
    container,
    el(
      "div",
      { class: "catchup-head" },
      el(
        "div",
        { class: "catchup-head-title" },
        el("h3", {}, "Summary & Catch-Up"),
        quickWins.length > 0 && el("span", { class: "badge ok" }, plural(quickWins.length, "quick win")),
        readyToClose.length > 0 && el("span", { class: "phase-pill phase-done" }, `${readyToClose.length} ready to close`),
        missed.length > 0 && el("span", { class: "badge warn" }, `${missed.length} missed`),
        suggestions.length > 0 && el("span", { class: "curated-pill" }, plural(suggestions.length, "suggestion")),
      ),
      el(
        "div",
        { class: "catchup-head-actions" },
        allSafeCloseIds.length > 1 &&
          el(
            "button",
            {
              type: "button",
              class: "btn",
              title: "Close all clean finished ACP-hosted sessions",
              onclick: () => void closeCatchUpSessions(allSafeCloseIds),
            },
            `Close ${allSafeCloseIds.length} safe`,
          ),
        el(
          "button",
          {
            type: "button",
            class: "btn",
            "aria-expanded": state.catchUpCollapsed ? "false" : "true",
            onclick: () => {
              state.catchUpCollapsed = !state.catchUpCollapsed;
              renderProjectsView();
            },
          },
          state.catchUpCollapsed ? "Show" : "Hide",
        ),
      ),
    ),
    !state.catchUpCollapsed &&
      columns.length > 0 &&
      el(
        "div",
        { class: `catchup-columns cols-${columns.length}` },
        columns.map((col) =>
          el(
            "div",
            { class: "catchup-col", "data-catchup-col": col.id },
            el(
              "div",
              { class: "catchup-col-head" },
              el("span", {}, col.title),
              el("span", { class: "grey-pill" }, String(col.items.length)),
            ),
            el("ul", { class: "catchup-list" }, col.items.map(renderCatchUpRow)),
          ),
        ),
      ),
    !state.catchUpCollapsed &&
      suggestions.length > 0 &&
      el(
        "div",
        { class: "suggestions-strip", "data-suggestions-strip": "catchup" },
        el(
          "div",
          { class: "suggestions-head" },
          el("span", {}, "Orchestrator Suggestions"),
          el("span", { class: "grey-pill" }, String(suggestions.length)),
        ),
        el("ul", { class: "suggestions-list" }, suggestions.map(renderSuggestionCard)),
      ),
  );
}

function renderProjectTile(project, sessionsById, objectsById, isPoint) {
  const memberSessions = (project.sessions ?? []).map((id) => sessionsById.get(id)).filter(Boolean);
  const memberPrs = (project.prs ?? []).map((id) => objectsById.get(id)).filter(Boolean);
  const mergedPrs = (project.mergedPrs ?? []).map((id) => objectsById.get(id)).filter(Boolean);
  const waiting = memberSessions.filter((s) => s.activity === "waitingOnUser").length;
  const working = memberSessions.filter((s) => s.activity === "working").length;
  const failingCi = memberPrs.filter((o) => o.ciState === "failure").length;
  const changesReq = memberPrs.filter((o) => o.reviewDecision === "changesRequested").length;
  const phase = project.phase ?? "inFlight";
  const phaseMeta = projectPhaseMeta(phase);

  const fallbackCounts = [
    memberSessions.length > 0 && plural(memberSessions.length, "live session"),
    memberPrs.length > 0 && plural(memberPrs.length, "open PR"),
  ].filter(Boolean);
  const summaryText =
    project.summary ??
    (fallbackCounts.length > 0
      ? `${fallbackCounts.join(" and ")}.`
      : "No active sessions or pull requests yet.");
  const nextLine = project.nextStep ?? project.phaseReason ?? null;
  const hygienePills = [
    mergedPrs.length > 0 &&
      el(
        "span",
        { class: "grey-pill project-pill-merged" },
        mergedPrs.length === 1
          ? `✓ ${shortPrTag(mergedPrs[0])} ${mergedPrs[0].state === "closed" ? "closed" : "merged"}`
          : `✓ ${mergedPrs.length} merged`,
      ),
    (project.dirtyFiles ?? 0) > 0 &&
      el("span", { class: "grey-pill project-pill-warn mono" }, `${project.dirtyFiles} dirty`),
    (project.commitsAhead ?? 0) > 0 &&
      el("span", { class: "grey-pill mono" }, `↑${project.commitsAhead}`),
    (project.commitsBehind ?? 0) > 0 &&
      el("span", { class: "grey-pill mono" }, `↓${project.commitsBehind}`),
    (project.reviewBlocks ?? 0) > 0 &&
      el(
        "span",
        { class: "grey-pill" },
        `${plural(project.reviewBlocks, "block")}${project.reviewMinutes > 0 ? ` · ~${project.reviewMinutes}m` : ""}`,
      ),
    (project.leverageFlags ?? 0) > 0 &&
      el("span", { class: "badge warn" }, plural(project.leverageFlags, "flag")),
  ].filter(Boolean);
  const closableAcp =
    phase === "likelyDone" && (project.dirtyFiles ?? 0) === 0 && (project.commitsAhead ?? 0) === 0
      ? memberSessions.filter((s) => s.controlMode === "acpHosted").map((s) => s.id)
      : [];

  return el(
    "article",
    clickableCardProps(
      {
        class: `project-tile phase-${phase}${isPoint ? " is-point" : ""}`,
        "data-project-id": project.id,
        "data-project-phase": phase,
      },
      () => {
        state.projectPointId = project.id;
        openTarget({ type: "project", id: project.id, scope: "live" });
      },
    ),
    el(
      "div",
      { class: "project-tile-top" },
      el("h3", { class: "project-tile-title" }, project.name),
      el(
        "div",
        { class: "project-tile-badges" },
        el(
          "span",
          { class: `phase-pill phase-${phaseMeta.cls}`, title: project.phaseReason ?? phaseMeta.label },
          phaseMeta.label,
        ),
        project.durable && el("span", { class: "grey-pill" }, "pinned"),
        (Boolean(state.graph?.entityOverrides?.[`project:${project.id}`]) ||
          (state.graph?.dashboardOverridden ?? []).includes(project.id)) &&
          el("span", { class: "curated-pill" }, "curated"),
      ),
    ),
    el("p", { class: "project-tile-summary" }, summaryText),
    nextLine &&
      el(
        "div",
        { class: `project-tile-next phase-${phaseMeta.cls}` },
        el("span", { class: "project-next-arrow", "aria-hidden": "true" }, "→"),
        el("span", {}, nextLine),
      ),
    (memberPrs.length > 0 || hygienePills.length > 0) &&
      el(
        "div",
        { class: "project-tile-chips" },
        memberPrs.slice(0, 4).map((pr) =>
          el(
            "span",
            { class: "chip", title: pr.label },
            el("span", { class: `dot sm ${objectDotClass(pr)}` }),
            el("span", { class: "label mono" }, shortPrTag(pr)),
          ),
        ),
        memberPrs.length > 4 && el("span", { class: "grey-pill" }, `+${memberPrs.length - 4}`),
        hygienePills,
      ),
    el(
      "div",
      { class: "project-tile-foot" },
      el(
        "span",
        { class: "project-tile-counts" },
        memberSessions.length > 0 &&
          el(
            "span",
            {},
            el("span", {
              class: `dot sm is-${waiting > 0 ? "waitingOnUser" : working > 0 ? "working" : "idle"}`,
            }),
            " ",
            plural(memberSessions.length, "session"),
            waiting > 0 ? ` (${waiting} waiting)` : working > 0 ? ` (${working} working)` : "",
          ),
        memberPrs.length > 0 &&
          el(
            "span",
            {},
            plural(memberPrs.length, "PR"),
            failingCi > 0 ? ` · ${failingCi} CI fail` : changesReq > 0 ? " · changes req" : "",
          ),
        memberSessions.length === 0 && memberPrs.length === 0 && el("span", {}, "Empty"),
      ),
      el(
        "span",
        { class: "project-tile-foot-right" },
        closableAcp.length > 0 &&
          el(
            "button",
            {
              type: "button",
              class: "btn project-tile-close-btn",
              title: `Close ${plural(closableAcp.length, "clean finished ACP session")}`,
              onclick: (e) => {
                e.stopPropagation();
                void closeCatchUpSessions(closableAcp);
              },
            },
            closableAcp.length > 1 ? `Close ${closableAcp.length} finished` : "Close finished",
          ),
        (project.repositories?.length ?? 0) > 0 &&
          el("span", { class: "project-tile-repos mono", title: project.repositories.join(", ") }, project.repositories.join(" · ")),
      ),
    ),
  );
}

function shortPrTag(pr) {
  const shortMatch = /^#(\d+)\b/.exec(pr.label ?? "");
  return shortMatch ? `#${shortMatch[1]}` : pr.label;
}

function renderProjectPrCard(pr, project, graph, sessionsById) {
  const ci = formatCi(pr.ciState);
  const review = formatReviewDecision(pr.reviewDecision);
  const touchingLive = (project.sessions ?? []).some((sid) =>
    sessionsById.get(sid)?.objects?.some((e) => e.object === pr.id),
  );
  const branchText = pr.headBranch
    ? pr.baseBranch
      ? `${pr.headBranch} → ${pr.baseBranch}`
      : pr.headBranch
    : null;

  return el(
    "div",
    clickableCardProps(
      { class: "project-pr-card", "data-entity": `object:${pr.id}` },
      () => openTarget({ type: "object", id: pr.id, scope: "live" }),
    ),
    el(
      "div",
      { class: "project-pr-top" },
      el("span", { class: `dot ${objectDotClass(pr)}` }),
      el("span", { class: "project-pr-title" }, pr.label),
      pr.state && pr.state !== "unknown" && el("span", { class: "grey-pill" }, pr.state),
    ),
    el(
      "div",
      { class: "project-pr-meta" },
      pr.repository && el("span", { class: "mono" }, pr.repository),
      branchText && el("span", { class: "mono" }, branchText),
      ci && el("span", { class: `badge ${ci.tone}` }, ci.text),
      review && el("span", { class: `badge${review.tone ? ` ${review.tone}` : ""}` }, review.text),
      pr.unresolvedThreads > 0 &&
        el("span", { class: "badge warn" }, plural(pr.unresolvedThreads, "unresolved thread")),
    ),
    el(
      "div",
      { class: "project-pr-actions" },
      pr.url &&
        el(
          "button",
          {
            type: "button",
            class: "btn",
            onclick: (e) => {
              e.stopPropagation();
              openExternalUrl(pr.url);
            },
          },
          "GitHub ↗",
        ),
      !touchingLive &&
        el(
          "button",
          {
            type: "button",
            class: "btn",
            title: "Start a local session linked to this PR",
            onclick: (e) => {
              e.stopPropagation();
              drivePrInSession(pr, graph);
            },
          },
          "+ Drive in Session",
        ),
    ),
  );
}

let diagramSvgSeq = 0;

function openDiagramEntity(uri) {
  const parsed = parseNodeUri(uri);
  if (!parsed) return;
  if (state.mode === "sheet") closeSheet();
  openTarget({ ...parsed, scope: "live" });
}

function diagramToneDefs(prefix) {
  const tones = ["neutral", "accent", "changed", "active", "ok", "warn", "bad", "done", "muted"];
  return svgEl(
    "defs",
    {},
    tones.flatMap((tone) => [
      svgEl(
        "marker",
        {
          id: `${prefix}-arr-${tone}`,
          viewBox: "0 0 10 10",
          refX: "8.6",
          refY: "5",
          markerWidth: "6.5",
          markerHeight: "6.5",
          orient: "auto-start-reverse",
        },
        svgEl("path", { class: `dg-marker-fill tone-${tone}`, d: "M 1 1.6 L 9 5 L 1 8.4 z" }),
      ),
      svgEl(
        "marker",
        {
          id: `${prefix}-open-${tone}`,
          viewBox: "0 0 10 10",
          refX: "8.2",
          refY: "5",
          markerWidth: "7",
          markerHeight: "7",
          orient: "auto-start-reverse",
        },
        svgEl("path", { class: `dg-marker-open tone-${tone}`, d: "M 1.5 1.8 L 8.5 5 L 1.5 8.2" }),
      ),
    ]),
  );
}

function decisionPolygonPoints(n) {
  const cut = 13;
  const x0 = n.x;
  const x1 = n.x + n.w;
  const y0 = n.y;
  const y1 = n.y + n.h;
  return [
    `${x0 + cut},${y0}`,
    `${x1 - cut},${y0}`,
    `${x1},${y0 + cut}`,
    `${x1},${y1 - cut}`,
    `${x1 - cut},${y1}`,
    `${x0 + cut},${y1}`,
    `${x0},${y1 - cut}`,
    `${x0},${y0 + cut}`,
  ].join(" ");
}

function diagramCopyButton(label, getText) {
  const btn = el(
    "button",
    {
      type: "button",
      class: "btn dg-tool-btn",
      title: `Copy as ${label}`,
      "data-dg-copy": label.toLowerCase(),
      onclick: async () => {
        try {
          await navigator.clipboard.writeText(getText());
          btn.textContent = `${label} ✓`;
          setTimeout(() => {
            if (btn.isConnected) btn.textContent = label;
          }, 1400);
        } catch {
          notifyError(`Could not copy ${label} to clipboard.`);
        }
      },
    },
    label,
  );
  return btn;
}

/**
 * Builds the interactive SVG viewport, zoom/pan controls, hover/focus subgraph
 * highlighter, and detail inspector strip for one typed `ProjectDiagram`.
 */
function buildProjectDiagramViewer(diagram, layout, opts = {}) {
  const inLightbox = Boolean(opts.lightbox);
  const pfx = `dg-${++diagramSvgSeq}`;
  const view = { scale: 1, x: 0, y: 0 };
  let dragged = false;
  let pointerState = null;

  const hasLinkedEntities =
    (layout.nodes?.some((n) => n.entityUri) ?? false) ||
    (layout.participants?.some((p) => p.entityUri) ?? false) ||
    (layout.states?.some((s) => s.entityUri) ?? false);

  const defaultHint = hasLinkedEntities
    ? "Hover or Tab nodes to trace paths · Click ↗ nodes to open PR/session · Drag or Ctrl+scroll to zoom"
    : "Hover or Tab nodes to trace paths · Drag or Ctrl+scroll to zoom · Double-click to fit";

  const inspector = el(
    "div",
    { class: "project-diagram-inspector" },
    el("span", { class: "muted" }, defaultHint),
  );

  function setInspector(item) {
    if (!item) {
      fill(inspector, el("span", { class: "muted" }, defaultHint));
      return;
    }
    const parts = [];
    if (item.badge) {
      parts.push(el("span", { class: `grey-pill dg-insp-badge status-${item.status ?? "neutral"}` }, item.badge));
    }
    parts.push(el("strong", { class: "dg-insp-title" }, item.title));
    if (item.subtitle) {
      parts.push(el("span", { class: "mono muted dg-insp-sub" }, item.subtitle));
    }
    if (item.note) {
      parts.push(el("span", { class: "dg-insp-note" }, item.note));
    }
    if (item.entityUri) {
      parts.push(
        el(
          "button",
          {
            type: "button",
            class: "inline-link dg-insp-jump",
            onclick: () => openDiagramEntity(item.entityUri),
          },
          "Open ↗",
        ),
      );
    }
    fill(inspector, parts);
  }

  const svg = svgEl(
    "svg",
    {
      class: `dg-svg kind-${layout.kind}`,
      viewBox: `0 0 ${layout.width} ${layout.height}`,
      role: "group",
      "aria-label": diagram.title,
    },
    diagramToneDefs(pfx),
  );

  const nodeEls = new Map();
  const edgeEls = new Map();
  const edgeLabelEls = new Map();
  const stepEls = new Map();
  const lifelineEls = new Map();

  function clearFocus() {
    svg.classList.remove("has-focus");
    for (const elNode of svg.querySelectorAll(".is-hot")) {
      elNode.classList.remove("is-hot");
    }
    setInspector(null);
  }

  function focusGraphNode(nodeId, item) {
    clearFocus();
    svg.classList.add("has-focus");
    nodeEls.get(nodeId)?.classList.add("is-hot");
    const adj = layout.adjacency?.get(nodeId);
    if (adj) {
      for (const nb of adj.neighbors) nodeEls.get(nb)?.classList.add("is-hot");
      for (const ei of adj.edges) {
        edgeEls.get(ei)?.classList.add("is-hot");
        edgeLabelEls.get(ei)?.classList.add("is-hot");
      }
    }
    setInspector(item);
  }

  function focusGraphEdge(edgeIdx, fromId, toId, item) {
    clearFocus();
    svg.classList.add("has-focus");
    edgeEls.get(edgeIdx)?.classList.add("is-hot");
    edgeLabelEls.get(edgeIdx)?.classList.add("is-hot");
    nodeEls.get(fromId)?.classList.add("is-hot");
    nodeEls.get(toId)?.classList.add("is-hot");
    setInspector(item);
  }

  function focusParticipant(pid, item) {
    clearFocus();
    svg.classList.add("has-focus");
    for (const elNode of nodeEls.get(pid) ?? []) elNode.classList.add("is-hot");
    lifelineEls.get(pid)?.classList.add("is-hot");
    for (const s of layout.steps ?? []) {
      if (s.from === pid || s.to === pid) {
        stepEls.get(s.index)?.classList.add("is-hot");
        for (const nb of nodeEls.get(s.from) ?? []) nb.classList.add("is-hot");
        for (const nb of nodeEls.get(s.to) ?? []) nb.classList.add("is-hot");
      }
    }
    setInspector(item);
  }

  function focusSequenceStep(step) {
    clearFocus();
    svg.classList.add("has-focus");
    stepEls.get(step.index)?.classList.add("is-hot");
    for (const elNode of nodeEls.get(step.from) ?? []) elNode.classList.add("is-hot");
    for (const elNode of nodeEls.get(step.to) ?? []) elNode.classList.add("is-hot");
    lifelineEls.get(step.from)?.classList.add("is-hot");
    lifelineEls.get(step.to)?.classList.add("is-hot");
    const fromLabel = layout.participants[step.fromIdx]?.label ?? step.from;
    const toLabel = layout.participants[step.toIdx]?.label ?? step.to;
    setInspector({
      badge: `STEP ${step.number}`,
      status: step.tone === "bad" ? "bad" : step.tone === "ok" ? "ok" : step.tone === "warn" ? "warn" : "neutral",
      title: step.label,
      subtitle: step.isSelf ? fromLabel : `${fromLabel} → ${toLabel}`,
      note: step.note,
      entityUri: null,
    });
  }

  if (layout.kind === "architecture" || layout.kind === "flow") {
    // Layer 1: Container groups
    for (const g of layout.groups) {
      const tabW = Math.min(g.w - 20, Math.ceil(measureDiagramText(g.label, 11, true) + 18));
      svg.append(
        svgEl(
          "g",
          { class: `dg-group tone-${g.tone}`, "data-group-id": g.id },
          svgEl("rect", { class: "dg-group-bg", x: g.x, y: g.y, width: g.w, height: g.h, rx: 12 }),
          svgEl("rect", { class: "dg-group-tab", x: g.x + 10, y: g.y + 7, width: tabW, height: 18, rx: 6 }),
          svgEl("text", { class: "dg-group-label", x: g.x + 19, y: g.y + 19.5 }, g.label),
        ),
      );
    }

    // Layer 2: Edges (hit target + styled path)
    const labelLayer = svgEl("g", { class: "dg-edge-labels" });
    for (const edge of layout.edges) {
      const markerEnd = `url(#${pfx}-arr-${edge.tone})`;
      const markerStart = edge.isBidirectional ? `url(#${pfx}-arr-${edge.tone})` : null;
      const fromNode = layout.nodes.find((n) => n.id === edge.from);
      const toNode = layout.nodes.find((n) => n.id === edge.to);
      const edgeInfo = {
        badge: edge.style === "bidirectional" ? "2-WAY" : edge.isBackEdge ? "CYCLE" : "FLOW",
        status: edge.tone === "bad" ? "bad" : edge.tone === "ok" ? "ok" : edge.tone === "warn" ? "warn" : "neutral",
        title: edge.label ?? `${fromNode?.label ?? edge.from} → ${toNode?.label ?? edge.to}`,
        subtitle: edge.label ? `${fromNode?.label ?? edge.from} → ${toNode?.label ?? edge.to}` : null,
        note: edge.note,
        entityUri: null,
      };
      const edgeG = svgEl(
        "g",
        {
          class: `dg-edge style-${edge.style} tone-${edge.tone}${edge.isBackEdge ? " is-back" : ""}`,
          "data-edge-idx": edge.index,
          onmouseenter: () => focusGraphEdge(edge.index, edge.from, edge.to, edgeInfo),
        },
        svgEl("path", { class: "dg-edge-hit", d: edge.path }),
        svgEl("path", {
          class: "dg-edge-path",
          d: edge.path,
          "marker-end": markerEnd,
          "marker-start": markerStart,
        }),
      );
      edgeEls.set(edge.index, edgeG);
      svg.append(edgeG);

      if (edge.labelBox) {
        const lb = edge.labelBox;
        const lblG = svgEl(
          "g",
          {
            class: `dg-edge-label-group tone-${edge.tone}`,
            "data-edge-idx": edge.index,
            onmouseenter: () => focusGraphEdge(edge.index, edge.from, edge.to, edgeInfo),
          },
          svgEl("rect", { class: "dg-edge-pill", x: lb.x, y: lb.y, width: lb.w, height: lb.h, rx: 10 }),
          svgEl(
            "text",
            {
              class: "dg-edge-label",
              x: lb.x + lb.w / 2,
              y: lb.y + 13.5,
              "text-anchor": "middle",
            },
            lb.text,
          ),
        );
        edgeLabelEls.set(edge.index, lblG);
        labelLayer.append(lblG);
      }
    }
    svg.append(labelLayer);

    // Layer 3: Nodes
    for (const n of layout.nodes) {
      const nodeInfo = {
        badge: n.badge,
        status: n.status,
        title: n.label,
        subtitle: n.subtitle,
        note: n.note,
        entityUri: n.entityUri,
      };
      const activate = () => {
        if (dragged) return;
        if (n.entityUri) openDiagramEntity(n.entityUri);
        else focusGraphNode(n.id, nodeInfo);
      };
      const titleEls = n.titleLines.map((line, i) =>
        svgEl("text", { class: "dg-node-title", x: n.x + (n.isDecision ? 20 : 14), y: n.y + 34 + i * 16 }, line),
      );
      const subStartY = n.y + 34 + n.titleLines.length * 16 + 2;
      const subEls = n.subLines.map((line, i) =>
        svgEl("text", { class: "dg-node-sub", x: n.x + (n.isDecision ? 20 : 14), y: subStartY + i * 13.5 }, line),
      );
      const tooltip = [n.label, n.subtitle, n.note].filter(Boolean).join(" — ");
      const nodeG = svgEl(
        "g",
        {
          class: `dg-node kind-${n.kind} status-${n.status}${n.entityUri ? " is-linked" : ""}`,
          "data-node-id": n.id,
          "data-entity": n.entityUri,
          tabindex: "0",
          role: "button",
          "aria-label": `${n.badge}: ${n.label}${n.entityUri ? " (open)" : ""}`,
          onmouseenter: () => focusGraphNode(n.id, nodeInfo),
          onfocus: () => focusGraphNode(n.id, nodeInfo),
          onclick: activate,
          onkeydown: (e) => {
            if (e.key === "Enter" || e.key === " ") {
              e.preventDefault();
              e.stopPropagation();
              activate();
            }
          },
        },
        svgEl("title", {}, tooltip),
        n.isDecision
          ? svgEl("polygon", { class: "dg-node-bg is-decision", points: decisionPolygonPoints(n) })
          : svgEl("rect", { class: "dg-node-bg", x: n.x, y: n.y, width: n.w, height: n.h, rx: 10 }),
        !n.isDecision &&
          svgEl("rect", {
            class: `dg-node-accent status-${n.status}`,
            x: n.x + 1,
            y: n.y + 7,
            width: 3.5,
            height: Math.max(12, n.h - 14),
            rx: 2,
          }),
        svgEl("circle", {
          class: `dg-status-dot status-${n.status}`,
          cx: n.x + (n.isDecision ? 22 : 16),
          cy: n.y + 15,
          r: 3.5,
        }),
        svgEl(
          "text",
          {
            class: "dg-node-badge",
            x: n.x + (n.isDecision ? 31 : 25),
            y: n.y + 18,
          },
          n.badge,
        ),
        n.entityUri &&
          svgEl(
            "text",
            {
              class: "dg-link-cue",
              x: n.x + n.w - (n.isDecision ? 18 : 11),
              y: n.y + 18,
              "text-anchor": "end",
            },
            "↗",
          ),
        titleEls,
        subEls,
      );
      nodeEls.set(n.id, nodeG);
      svg.append(nodeG);
    }
  } else if (layout.kind === "sequence") {
    // Phase bands behind lifelines and arrows.
    for (const ph of layout.phases) {
      svg.append(
        svgEl(
          "g",
          { class: `dg-seq-phase kind-${ph.kind}` },
          svgEl("rect", { class: "dg-phase-bg", x: ph.x, y: ph.y, width: ph.w, height: ph.h, rx: 8 }),
          svgEl("rect", { class: "dg-phase-tag-bg", x: ph.x + 6, y: ph.y + 5, width: ph.tagW, height: 18, rx: 5 }),
          svgEl("text", { class: "dg-phase-tag", x: ph.x + 14, y: ph.y + 17.5 }, ph.tagText),
        ),
      );
    }

    // Lifelines
    for (const p of layout.participants) {
      const line = svgEl("line", {
        class: "dg-lifeline",
        "data-participant": p.id,
        x1: p.cx,
        y1: layout.topY,
        x2: p.cx,
        y2: layout.bottomY,
      });
      lifelineEls.set(p.id, line);
      svg.append(line);
    }

    // Participant header cards (and optional footers for tall diagrams)
    const addParticipantBox = (p, boxY) => {
      const pInfo = {
        badge: p.badge,
        status: p.status,
        title: p.label,
        subtitle: p.subtitle,
        note: null,
        entityUri: p.entityUri,
      };
      const activate = () => {
        if (dragged) return;
        if (p.entityUri) openDiagramEntity(p.entityUri);
        else focusParticipant(p.id, pInfo);
      };
      const titleStartY = boxY + 28;
      const titleEls = p.titleLines.map((line, i) =>
        svgEl("text", { class: "dg-node-title", x: p.cx, y: titleStartY + i * 15, "text-anchor": "middle" }, line),
      );
      const subStartY = titleStartY + p.titleLines.length * 15 + 1;
      const subEls = p.subLines.map((line, i) =>
        svgEl("text", { class: "dg-node-sub", x: p.cx, y: subStartY + i * 13, "text-anchor": "middle" }, line),
      );
      const pG = svgEl(
        "g",
        {
          class: `dg-node dg-participant kind-${p.kind} status-${p.status}${p.entityUri ? " is-linked" : ""}`,
          "data-participant": p.id,
          "data-entity": p.entityUri,
          tabindex: "0",
          role: "button",
          "aria-label": `${p.badge}: ${p.label}${p.entityUri ? " (open)" : ""}`,
          onmouseenter: () => focusParticipant(p.id, pInfo),
          onfocus: () => focusParticipant(p.id, pInfo),
          onclick: activate,
          onkeydown: (e) => {
            if (e.key === "Enter" || e.key === " ") {
              e.preventDefault();
              e.stopPropagation();
              activate();
            }
          },
        },
        svgEl("title", {}, [p.label, p.subtitle].filter(Boolean).join(" — ")),
        svgEl("rect", { class: "dg-node-bg", x: p.x, y: boxY, width: p.w, height: p.h, rx: 9 }),
        svgEl("rect", {
          class: `dg-node-top-bar status-${p.status}`,
          x: p.x + 8,
          y: boxY + 1,
          width: Math.max(12, p.w - 16),
          height: 3,
          rx: 1.5,
        }),
        svgEl("text", { class: "dg-node-badge", x: p.x + 10, y: boxY + 15 }, p.badge),
        p.entityUri &&
          svgEl("text", { class: "dg-link-cue", x: p.x + p.w - 10, y: boxY + 15, "text-anchor": "end" }, "↗"),
        titleEls,
        subEls,
      );
      if (!nodeEls.has(p.id)) nodeEls.set(p.id, []);
      nodeEls.get(p.id).push(pG);
      svg.append(pG);
    };

    for (const p of layout.participants) {
      addParticipantBox(p, p.y);
      if (layout.showFooters) addParticipantBox(p, layout.bottomY + 4);
    }

    // Steps
    for (const s of layout.steps) {
      const openMarker = s.kind === "reply" || s.kind === "async";
      const markerEnd = `url(#${pfx}-${openMarker ? "open" : "arr"}-${s.tone})`;
      const lb = s.labelBox;
      const stepG = svgEl(
        "g",
        {
          class: `dg-seq-step kind-${s.kind} tone-${s.tone}`,
          "data-step-idx": s.index,
          tabindex: "0",
          onmouseenter: () => focusSequenceStep(s),
          onfocus: () => focusSequenceStep(s),
        },
        svgEl("title", {}, [s.label, s.note].filter(Boolean).join(" — ")),
        svgEl("path", { class: "dg-edge-hit", d: s.path }),
        svgEl("path", { class: "dg-edge-path", d: s.path, "marker-end": markerEnd }),
        svgEl("circle", { class: `dg-step-num-bg tone-${s.tone}`, cx: s.badgePos.x, cy: s.badgePos.y, r: 8.5 }),
        svgEl(
          "text",
          {
            class: "dg-step-num",
            x: s.badgePos.x,
            y: s.badgePos.y + 3.5,
            "text-anchor": "middle",
          },
          String(s.number),
        ),
        svgEl("rect", { class: "dg-edge-pill", x: lb.x, y: lb.y, width: lb.w, height: lb.h, rx: 8 }),
        lb.lines.map((line, i) =>
          svgEl(
            "text",
            {
              class: "dg-edge-label",
              x: lb.x + lb.w / 2,
              y: lb.y + 14.5 + i * 15,
              "text-anchor": "middle",
            },
            line,
          ),
        ),
      );
      stepEls.set(s.index, stepG);
      svg.append(stepG);
    }

    // Callout notes
    for (const note of layout.notes) {
      svg.append(
        svgEl(
          "g",
          { class: `dg-seq-note tone-${note.tone}` },
          svgEl("rect", { class: "dg-note-bg", x: note.x, y: note.y, width: note.w, height: note.h, rx: 8 }),
          note.lines.map((line, i) =>
            svgEl(
              "text",
              {
                class: "dg-note-text",
                x: note.x + note.w / 2,
                y: note.y + 18 + i * 15,
                "text-anchor": "middle",
              },
              line,
            ),
          ),
        ),
      );
    }
  } else if (layout.kind === "state") {
    const labelLayer = svgEl("g", { class: "dg-edge-labels" });
    for (const tr of layout.transitions) {
      const fromSt = layout.states.find((s) => s.id === tr.from);
      const toSt = layout.states.find((s) => s.id === tr.to);
      const trInfo = {
        badge: tr.style === "error" ? "ERROR" : tr.style === "recovery" ? "RECOVERY" : "TRANSITION",
        status: tr.tone === "bad" ? "bad" : tr.tone === "ok" ? "ok" : "neutral",
        title: tr.label ?? `${fromSt?.label ?? tr.from} → ${toSt?.label ?? tr.to}`,
        subtitle: `${fromSt?.label ?? tr.from} → ${toSt?.label ?? tr.to}`,
        note: tr.note,
        entityUri: null,
      };
      const edgeG = svgEl(
        "g",
        {
          class: `dg-edge style-${tr.style === "normal" ? "solid" : "dashed"} tone-${tr.tone}`,
          "data-edge-idx": tr.index,
          onmouseenter: () => focusGraphEdge(tr.index, tr.from, tr.to, trInfo),
        },
        svgEl("path", { class: "dg-edge-hit", d: tr.path }),
        svgEl("path", {
          class: "dg-edge-path",
          d: tr.path,
          "marker-end": `url(#${pfx}-arr-${tr.tone})`,
        }),
      );
      edgeEls.set(tr.index, edgeG);
      svg.append(edgeG);

      if (tr.labelBox) {
        const lb = tr.labelBox;
        const lblG = svgEl(
          "g",
          {
            class: `dg-edge-label-group tone-${tr.tone}`,
            "data-edge-idx": tr.index,
            onmouseenter: () => focusGraphEdge(tr.index, tr.from, tr.to, trInfo),
          },
          svgEl("rect", { class: "dg-edge-pill", x: lb.x, y: lb.y, width: lb.w, height: lb.h, rx: 10 }),
          svgEl(
            "text",
            {
              class: "dg-edge-label",
              x: lb.x + lb.w / 2,
              y: lb.y + 13.5,
              "text-anchor": "middle",
            },
            lb.text,
          ),
        );
        edgeLabelEls.set(tr.index, lblG);
        labelLayer.append(lblG);
      }
    }
    svg.append(labelLayer);

    for (const s of layout.states) {
      if (s.entryMarker) {
        svg.append(
          svgEl(
            "g",
            { class: "dg-state-entry" },
            svgEl("circle", { class: "dg-state-entry-dot", cx: s.entryMarker.cx, cy: s.entryMarker.cy, r: 5 }),
            svgEl("path", {
              class: "dg-edge-path",
              d: s.entryMarker.path,
              "marker-end": `url(#${pfx}-arr-neutral)`,
            }),
          ),
        );
      }
      const stInfo = {
        badge: s.kind.toUpperCase(),
        status: s.status,
        title: s.label,
        subtitle: s.subtitle,
        note: s.note,
        entityUri: s.entityUri,
      };
      const activate = () => {
        if (dragged) return;
        if (s.entityUri) openDiagramEntity(s.entityUri);
        else focusGraphNode(s.id, stInfo);
      };
      const totalTextH = s.titleLines.length * 16 + (s.subLines.length ? 4 + s.subLines.length * 13.5 : 0);
      const startY = s.y + (s.h - totalTextH) / 2 + 12.5;
      const titleEls = s.titleLines.map((line, i) =>
        svgEl("text", { class: "dg-node-title", x: s.cx, y: startY + i * 16, "text-anchor": "middle" }, line),
      );
      const subStartY = startY + s.titleLines.length * 16 + 2;
      const subEls = s.subLines.map((line, i) =>
        svgEl("text", { class: "dg-node-sub", x: s.cx, y: subStartY + i * 13.5, "text-anchor": "middle" }, line),
      );
      const stG = svgEl(
        "g",
        {
          class: `dg-node dg-state kind-${s.kind} status-${s.status}${s.entityUri ? " is-linked" : ""}`,
          "data-node-id": s.id,
          "data-entity": s.entityUri,
          tabindex: "0",
          role: "button",
          "aria-label": `${s.kind} state: ${s.label}${s.entityUri ? " (open)" : ""}`,
          onmouseenter: () => focusGraphNode(s.id, stInfo),
          onfocus: () => focusGraphNode(s.id, stInfo),
          onclick: activate,
          onkeydown: (e) => {
            if (e.key === "Enter" || e.key === " ") {
              e.preventDefault();
              e.stopPropagation();
              activate();
            }
          },
        },
        svgEl("title", {}, [s.label, s.subtitle, s.note].filter(Boolean).join(" — ")),
        svgEl("rect", { class: "dg-node-bg", x: s.x, y: s.y, width: s.w, height: s.h, rx: 20 }),
        s.kind === "terminal" &&
          svgEl("rect", {
            class: "dg-state-inner",
            x: s.x + 4,
            y: s.y + 4,
            width: s.w - 8,
            height: s.h - 8,
            rx: 16,
          }),
        svgEl("circle", {
          class: `dg-status-dot status-${s.status}`,
          cx: s.x + 16,
          cy: s.cy,
          r: 3.5,
        }),
        s.entityUri &&
          svgEl("text", { class: "dg-link-cue", x: s.x + s.w - 12, y: s.y + 18, "text-anchor": "end" }, "↗"),
        titleEls,
        subEls,
      );
      nodeEls.set(s.id, stG);
      svg.append(stG);
    }
  }

  svg.addEventListener("mouseleave", clearFocus);
  svg.addEventListener("focusout", (e) => {
    if (!svg.contains(e.relatedTarget)) clearFocus();
  });

  // ViewBox-based pan & zoom (100% CSP-safe; crisp vector scaling at any zoom).
  const fitBtn = el(
    "button",
    {
      type: "button",
      class: "btn dg-tool-btn",
      "data-dg-action": "zoom-reset",
      title: "Reset zoom & pan (0)",
      onclick: () => resetView(),
    },
    "Fit",
  );

  function applyView() {
    const vw = layout.width / view.scale;
    const vh = layout.height / view.scale;
    const maxPanX = Math.max(layout.width * 0.4, layout.width - vw + layout.width * 0.25);
    const maxPanY = Math.max(layout.height * 0.4, layout.height - vh + layout.height * 0.25);
    view.x = Math.max(-layout.width * 0.25, Math.min(maxPanX, view.x));
    view.y = Math.max(-layout.height * 0.25, Math.min(maxPanY, view.y));
    svg.setAttribute(
      "viewBox",
      `${Math.round(view.x * 10) / 10} ${Math.round(view.y * 10) / 10} ${Math.round(vw * 10) / 10} ${Math.round(vh * 10) / 10}`,
    );
    fitBtn.textContent = Math.abs(view.scale - 1) < 0.02 ? "Fit" : `${Math.round(view.scale * 100)}%`;
  }

  function zoomBy(factor) {
    const oldVw = layout.width / view.scale;
    const oldVh = layout.height / view.scale;
    const nextScale = Math.max(0.6, Math.min(3.0, view.scale * factor));
    const newVw = layout.width / nextScale;
    const newVh = layout.height / nextScale;
    view.x += (oldVw - newVw) / 2;
    view.y += (oldVh - newVh) / 2;
    view.scale = nextScale;
    applyView();
  }

  function resetView() {
    view.scale = 1;
    view.x = 0;
    view.y = 0;
    applyView();
  }

  const stage = el("div", { class: `project-diagram-stage${inLightbox ? " is-lightbox" : ""}` }, svg);

  stage.addEventListener("pointerdown", (e) => {
    if (e.button !== 0) return;
    dragged = false;
    pointerState = { startX: e.clientX, startY: e.clientY, origX: view.x, origY: view.y };
  });
  stage.addEventListener("pointermove", (e) => {
    if (!pointerState) return;
    const dxPx = e.clientX - pointerState.startX;
    const dyPx = e.clientY - pointerState.startY;
    if (!dragged && Math.hypot(dxPx, dyPx) < 5) return;
    dragged = true;
    stage.classList.add("is-panning");
    const rect = svg.getBoundingClientRect();
    if (rect.width > 0 && rect.height > 0) {
      const vw = layout.width / view.scale;
      const vh = layout.height / view.scale;
      view.x = pointerState.origX - (dxPx * vw) / rect.width;
      view.y = pointerState.origY - (dyPx * vh) / rect.height;
      applyView();
    }
  });
  const endPan = () => {
    pointerState = null;
    stage.classList.remove("is-panning");
    if (dragged) {
      setTimeout(() => {
        dragged = false;
      }, 0);
    }
  };
  stage.addEventListener("pointerup", endPan);
  stage.addEventListener("pointercancel", endPan);
  stage.addEventListener("dblclick", (e) => {
    if (e.target.closest?.(".dg-node")) return;
    resetView();
  });
  stage.addEventListener(
    "wheel",
    (e) => {
      if (!e.ctrlKey && !e.metaKey) return;
      e.preventDefault();
      zoomBy(e.deltaY < 0 ? 1.18 : 1 / 1.18);
    },
    { passive: false },
  );

  const controls = el(
    "div",
    { class: "project-diagram-controls" },
    el(
      "div",
      { class: "seg-group", role: "group", "aria-label": "Diagram zoom" },
      el(
        "button",
        {
          type: "button",
          class: "btn dg-tool-btn",
          "data-dg-action": "zoom-out",
          title: "Zoom out (-)",
          "aria-label": "Zoom out",
          onclick: () => zoomBy(1 / 1.25),
        },
        "−",
      ),
      fitBtn,
      el(
        "button",
        {
          type: "button",
          class: "btn dg-tool-btn",
          "data-dg-action": "zoom-in",
          title: "Zoom in (+)",
          "aria-label": "Zoom in",
          onclick: () => zoomBy(1.25),
        },
        "+",
      ),
    ),
    !inLightbox &&
      el(
        "button",
        {
          type: "button",
          class: "btn dg-tool-btn",
          "data-dg-action": "expand",
          title: "Inspect diagram fullscreen",
          onclick: () => openDiagramLightbox(diagram),
        },
        "Expand",
      ),
    diagramCopyButton("Mermaid", () => diagramToMermaid(diagram)),
    diagramCopyButton("D2", () => diagramToD2(diagram)),
    diagramCopyButton("SVG", () => diagramToStandaloneSvg(diagram, layout)),
  );

  return { controls, stage, inspector };
}

function openDiagramLightbox(diagram) {
  const layout = typeof layoutProjectDiagram === "function" ? layoutProjectDiagram(diagram) : null;
  if (!layout) return;
  const kindMeta =
    (typeof DIAGRAM_KIND_META !== "undefined" && DIAGRAM_KIND_META[layout.kind]) || {
      label: layout.kind,
      tone: "accent",
    };
  const { controls, stage, inspector } = buildProjectDiagramViewer(diagram, layout, { lightbox: true });
  const modal = $("sheet-modal");
  modal?.classList.add("is-wide");
  openSheet(
    [
      el(
        "div",
        { class: "project-diagram-head" },
        el(
          "div",
          { class: "project-diagram-title-wrap" },
          el("span", { class: `dg-kind-pill tone-${kindMeta.tone}` }, kindMeta.label),
          el("h3", { id: "sheet-title" }, diagram.title),
        ),
        controls,
      ),
      (diagram.caption || diagram.question) &&
        el("p", { class: "project-diagram-caption" }, diagram.caption ?? diagram.question),
      stage,
      inspector,
      el(
        "div",
        { class: "chips" },
        el("span", { class: "muted grow" }, "Keys: + / − zoom · 0 fit · Esc close"),
        el("button", { type: "button", class: "btn", onclick: closeSheet }, "Close"),
      ),
    ],
    () => modal?.classList.remove("is-wide"),
    "diagram",
  );
}

function renderProjectDiagramCard(diagram, index = 0) {
  const layout = typeof layoutProjectDiagram === "function" ? layoutProjectDiagram(diagram) : null;
  if (!layout) return null;
  const kindMeta =
    (typeof DIAGRAM_KIND_META !== "undefined" && DIAGRAM_KIND_META[layout.kind]) || {
      label: layout.kind,
      tone: "accent",
    };
  const { controls, stage, inspector } = buildProjectDiagramViewer(diagram, layout, { lightbox: false });

  return el(
    "article",
    {
      class: "project-diagram-card",
      "data-diagram-kind": layout.kind,
      "data-diagram-title": diagram.title,
      "data-diagram-index": String(index),
      onmouseenter: () => {
        state.orchestrator.diagramHover = { title: diagram.title, index };
      },
      onmouseleave: () => {
        if (state.orchestrator.diagramHover?.index === index) {
          state.orchestrator.diagramHover = null;
        }
      },
    },
    el(
      "div",
      { class: "project-diagram-head" },
      el(
        "div",
        { class: "project-diagram-title-wrap" },
        el("span", { class: `dg-kind-pill tone-${kindMeta.tone}` }, kindMeta.label),
        el("h3", {}, diagram.title),
      ),
      controls,
    ),
    (diagram.caption || diagram.question) &&
      el(
        "p",
        { class: "project-diagram-caption" },
        diagram.caption && diagram.question && diagram.caption !== diagram.question
          ? `${diagram.question} — ${diagram.caption}`
          : diagram.caption ?? diagram.question,
      ),
    stage,
    inspector,
  );
}

function prReadyToMerge(pr) {
  return (
    pr &&
    pr.state === "open" &&
    pr.ciState === "success" &&
    pr.reviewDecision === "approved" &&
    (pr.unresolvedThreads ?? 0) === 0 &&
    !["dirty", "behind", "blocked"].includes(pr.mergeState ?? "")
  );
}

function projectPrimaryAction(project, graph, ctx) {
  const { memberSessions, memberPrs, projectOverlaps, reviewSession, flagSession, dirtyWorktree, closableAcp } = ctx;
  const permSessions = new Set((graph.pendingPermissions ?? []).map((p) => p.session));
  const waiting = memberSessions.find(
    (s) => s.activity === "waitingOnUser" || permSessions.has(s.id),
  );
  if (waiting) {
    return {
      label: "Answer waiting session",
      title: `Jump to waiting session “${waiting.title}”`,
      tone: "primary",
      run: () => {
        state.slot.tab = "chat";
        openTarget({ type: "session", id: waiting.id, scope: "live" });
      },
    };
  }
  const highOverlap = projectOverlaps.find((ov) => ov.severity === "high");
  if (highOverlap) {
    return {
      label: "Resolve overlap…",
      title: "Consolidate or resolve overlapping sessions",
      tone: "primary",
      run: () => openConsolidateSheet(highOverlap.sessions),
    };
  }
  if ((project.leverageFlags ?? 0) > 0 && flagSession) {
    return {
      label: `Answer ${plural(project.leverageFlags, "review decision")}`,
      title: `Open ${flagSession.title} on its Review tab`,
      tone: "primary",
      run: () => {
        state.slot.tab = "review";
        openTarget({ type: "session", id: flagSession.id, scope: "live" });
      },
    };
  }
  const hasWorking = memberSessions.some((s) => s.activity === "working");
  const brokenPr = !hasWorking
    ? memberPrs.find(
        (pr) =>
          pr.ciState === "failure" ||
          pr.reviewDecision === "changesRequested" ||
          pr.mergeState === "dirty" ||
          (pr.unresolvedThreads ?? 0) > 0,
      )
    : null;
  if (brokenPr) {
    const tag = shortPrTag(brokenPr);
    const touching = memberSessions.find((s) =>
      (s.objects ?? []).some((e) => e.object === brokenPr.id),
    );
    if (touching) {
      return {
        label: `Fix ${tag} in session`,
        title: `Open session “${touching.title}” to address ${brokenPr.label}`,
        tone: "primary",
        run: () => {
          state.slot.tab = "chat";
          openTarget({ type: "session", id: touching.id, scope: "live" });
        },
      };
    }
    return {
      label: `Fix ${tag} in new session`,
      title: `Start a local session linked to ${brokenPr.label}`,
      tone: "primary",
      run: () => drivePrInSession(brokenPr, graph),
    };
  }
  const readyPr = memberPrs.find(prReadyToMerge);
  if (readyPr) {
    const tag = shortPrTag(readyPr);
    return {
      label: readyPr.url ? `Open ${tag} to merge ↗` : `Inspect ${tag}`,
      title: readyPr.label,
      tone: "primary",
      run: () => {
        if (readyPr.url) openExternalUrl(readyPr.url);
        else openTarget({ type: "object", id: readyPr.id, scope: "live" });
      },
    };
  }
  if ((project.reviewBlocks ?? 0) > 0 && reviewSession) {
    const mins = (project.reviewMinutes ?? 0) > 0 ? ` (~${project.reviewMinutes}m)` : "";
    return {
      label: `Review ${plural(project.reviewBlocks, "block")}${mins}`,
      title: `Open ${reviewSession.title} on its Review tab`,
      tone: "primary",
      run: () => {
        state.slot.tab = "review";
        openTarget({ type: "session", id: reviewSession.id, scope: "live" });
      },
    };
  }
  const aborted = memberSessions.find((s) => s.activity !== "working" && s.lastStopReason);
  if (aborted) {
    return {
      label: `Inspect stopped session`,
      title: `Open “${aborted.title}” (stopped: ${aborted.lastStopReason})`,
      tone: "primary",
      run: () => {
        state.slot.tab = "chat";
        openTarget({ type: "session", id: aborted.id, scope: "live" });
      },
    };
  }
  if (dirtyWorktree && memberPrs.length === 0) {
    return {
      label: "Inspect dirty worktree",
      title: `Open worktree diff for ${dirtyWorktree.folder}`,
      tone: "primary",
      run: () => openTarget({ type: "worktree", id: dirtyWorktree.id, scope: "live" }),
    };
  }
  if ((project.phase ?? "inFlight") === "likelyDone" && closableAcp.length > 0) {
    return {
      label:
        closableAcp.length === 1
          ? "Close finished session"
          : `Close ${closableAcp.length} finished sessions`,
      title: "Close clean finished ACP-hosted sessions in this project",
      tone: "primary",
      run: () => void closeCatchUpSessions(closableAcp),
    };
  }
  return null;
}

function renderProjectDashboard(container, project, graph) {
  const sessionsById = new Map((graph.sessions ?? []).map((s) => [s.id, s]));
  const objectsById = new Map((graph.objects ?? []).map((o) => [o.id, o]));
  const memberSessions = (project.sessions ?? []).map((id) => sessionsById.get(id)).filter(Boolean);
  const memberPrs = (project.prs ?? []).map((id) => objectsById.get(id)).filter(Boolean);
  const mergedPrs = (project.mergedPrs ?? []).map((id) => objectsById.get(id)).filter(Boolean);
  const relatedObjects = (project.objects ?? []).map((id) => objectsById.get(id)).filter(Boolean);
  const sessionSet = new Set(memberSessions.map((s) => s.id));
  const projectOverlaps = (graph.overlaps ?? []).filter(
    (ov) => sessionSet.has(ov.sessions[0]) || sessionSet.has(ov.sessions[1]),
  );
  const projectArtifacts = (graph.artifacts ?? []).filter((art) =>
    (art.sessions ?? []).some((sid) => sessionSet.has(sid)),
  );
  const reviewBySession = new Map((graph.reviewQueue ?? []).map((e) => [e.session, e]));
  const flagSession =
    memberSessions.find((s) => {
      const r = reviewBySession.get(s.id)?.reading;
      return r?.state === "ready" && (r.open ?? 0) > 0;
    }) ?? null;
  const reviewSession =
    flagSession ??
    memberSessions.find((s) => {
      const b = reviewBySession.get(s.id)?.blocks;
      return b?.state === "counted" && (b.pending ?? 0) > 0;
    }) ??
    memberSessions.find((s) => reviewBySession.has(s.id)) ??
    null;
  const dirtyWorktree =
    memberSessions
      .map((s) => s.worktree)
      .filter(Boolean)
      .find((wt) => (wt.dirtyCount ?? 0) > 0 || (wt.ahead ?? 0) > 0 || (wt.behind ?? 0) > 0) ?? null;
  const stoppedSession =
    memberSessions.find((s) => s.activity !== "working" && s.lastStopReason) ?? null;
  const closableAcp =
    (project.dirtyFiles ?? 0) === 0 && (project.commitsAhead ?? 0) === 0
      ? memberSessions.filter((s) => s.controlMode === "acpHosted").map((s) => s.id)
      : [];
  const primaryAction = projectPrimaryAction(project, graph, {
    memberSessions,
    memberPrs,
    projectOverlaps,
    reviewSession,
    flagSession,
    dirtyWorktree,
    closableAcp,
  });

  const stamp = projectDashboardStamp(project, graph);
  const modelOff = state.configLoaded && !state.projectModel;
  const hasDashboardOverride = (graph.dashboardOverridden ?? []).includes(project.id);
  const hasEntityOverride = Boolean(graph.entityOverrides?.[`project:${project.id}`]);
  let dash = projectDashboards.get(project.id);
  if ((!modelOff || hasDashboardOverride) && (!dash || (dash.stamp !== stamp && !dash.loading))) {
    void loadProjectDashboard(project, stamp, false);
    dash = projectDashboards.get(project.id);
  }

  const projectMemberUris = new Set([
    `project:${project.id}`,
    ...(project.sessions ?? []).map((id) => `session:${id}`),
    ...(project.prs ?? []).map((id) => `object:${id}`),
  ]);
  const projectSuggestions = (graph.suggestions ?? []).filter(
    (s) => s.targetUri && projectMemberUris.has(s.targetUri),
  );

  const focusUri = `project:${project.id}`;
  const preLayout = focusLayoutFor(graph, focusUri);
  const sig = JSON.stringify([
    "project-dash",
    stamp,
    dash?.loading ?? false,
    dash?.state ?? null,
    dash?.cached ?? false,
    dash?.overridden ?? false,
    dash?.model ?? null,
    dash?.error ?? null,
    dash?.dashboard ?? null,
    hasEntityOverride,
    hasDashboardOverride,
    projectSuggestions,
    projectOverlaps.map(overlapId),
    projectArtifacts.map((a) => a.id),
    project.questMap ?? null,
    primaryAction?.label ?? null,
    focusGraphSignature(graph, focusUri, preLayout),
    state.graphDepth,
    state.graphIncludeMentioned,
    navStackSig(),
  ]);
  if (container.dataset.sig === sig) return;
  const sameProject = container.dataset.projectId === project.id;
  const pv = $("projects-view");
  const prevScroll = sameProject && pv ? pv.scrollTop : 0;
  container.dataset.sig = sig;
  container.dataset.projectId = project.id;

  const primaryCwd = projectPrimaryCwd(project, graph);
  const modelLabel = shortModelName(dash?.model ?? state.projectModel);

  const heroNodes = [];
  const nextGuidance =
    (dash?.state === "ready" ? dash.dashboard?.nextAction : null) ??
    project.nextStep ??
    null;
  if (nextGuidance) {
    const pm = projectPhaseMeta(project.phase ?? "inFlight");
    heroNodes.push(
      el(
        "div",
        { class: `project-dash-next phase-${pm.cls}` },
        el("strong", {}, "Next: "),
        el("span", {}, mdInlineNodes(parseInline(nextGuidance))),
      ),
    );
  }
  if (dash?.state === "ready" && dash.dashboard) {
    heroNodes.push(el("div", { class: "project-dash-overview" }, renderMarkdown(dash.dashboard.overview)));
    if ((dash.dashboard.statusPoints?.length ?? 0) > 0) {
      heroNodes.push(
        el(
          "ul",
          { class: "project-status-list" },
          dash.dashboard.statusPoints.map((point) => el("li", {}, mdInlineNodes(parseInline(point)))),
        ),
      );
    }
    if ((dash.dashboard.risksOrMissed?.length ?? 0) > 0) {
      heroNodes.push(
        el(
          "div",
          { class: "project-dash-risks" },
          el("div", { class: "project-dash-risks-title" }, "Risks and open items"),
          el(
            "ul",
            { class: "project-status-list" },
            dash.dashboard.risksOrMissed.map((item) => el("li", {}, mdInlineNodes(parseInline(item)))),
          ),
        ),
      );
    }
    heroNodes.push(
      el(
        "div",
        { class: "project-dash-foot" },
        el(
          "span",
          {},
          dash.loading
            ? `Refreshing summary${modelLabel ? ` with ${modelLabel}` : ""}…`
            : `${modelLabel ? `Summary by ${modelLabel}` : "Project summary"}${dash.cached ? " · cached" : ""}`,
        ),
      ),
    );
  } else {
    if (project.summary) {
      heroNodes.push(el("div", { class: "project-dash-overview" }, el("p", {}, project.summary)));
    }
    if (dash?.loading) {
      heroNodes.push(
        el(
          "div",
          { class: "project-dash-foot", role: "status" },
          el("span", {}, `Writing project overview & diagrams${modelLabel ? ` with ${modelLabel}` : ""}…`),
        ),
      );
    } else if (dash?.state === "failed") {
      heroNodes.push(
        el(
          "div",
          { class: "project-dash-foot" },
          el("span", { class: "muted" }, dash.error ?? "Could not generate project overview."),
          el(
            "button",
            {
              type: "button",
              class: "btn",
              onclick: () => void loadProjectDashboard(project, stamp, true),
            },
            "Retry",
          ),
        ),
      );
    }
  }

  const healthItems = [];
  if (dirtyWorktree || (project.dirtyFiles ?? 0) > 0 || (project.commitsAhead ?? 0) > 0 || (project.commitsBehind ?? 0) > 0) {
    const wtParts = [
      (project.dirtyFiles ?? 0) > 0 && plural(project.dirtyFiles, "dirty file"),
      (project.commitsAhead ?? 0) > 0 && `↑${project.commitsAhead}`,
      (project.commitsBehind ?? 0) > 0 && `↓${project.commitsBehind}`,
    ].filter(Boolean);
    healthItems.push(
      el(
        "button",
        {
          type: "button",
          class: `health-pill${(project.dirtyFiles ?? 0) > 0 ? " is-warn" : ""}`,
          "data-health-kind": "worktree",
          title: dirtyWorktree ? `Open worktree diff for ${dirtyWorktree.folder}` : "Worktree status",
          onclick: () => {
            if (dirtyWorktree) openTarget({ type: "worktree", id: dirtyWorktree.id, scope: "live" });
          },
        },
        el("span", { class: "health-label" }, "Worktree"),
        el("span", { class: "mono" }, wtParts.join(" · ")),
      ),
    );
  }
  if ((project.reviewBlocks ?? 0) > 0 || (project.leverageFlags ?? 0) > 0) {
    const revParts = [
      (project.reviewBlocks ?? 0) > 0 &&
        `${plural(project.reviewBlocks, "block")}${(project.reviewMinutes ?? 0) > 0 ? ` (~${project.reviewMinutes}m)` : ""}`,
      (project.leverageFlags ?? 0) > 0 && plural(project.leverageFlags, "open decision"),
    ].filter(Boolean);
    healthItems.push(
      el(
        "button",
        {
          type: "button",
          class: `health-pill${(project.leverageFlags ?? 0) > 0 ? " is-warn" : " is-ok"}`,
          "data-health-kind": "review",
          title: reviewSession ? `Open ${reviewSession.title} on its Review tab` : "Review status",
          onclick: () => {
            if (!reviewSession) return;
            state.slot.tab = "review";
            openTarget({ type: "session", id: reviewSession.id, scope: "live" });
          },
        },
        el("span", { class: "health-label" }, "Review"),
        el("span", {}, revParts.join(" · ")),
      ),
    );
  }
  if (stoppedSession) {
    healthItems.push(
      el(
        "button",
        {
          type: "button",
          class: "health-pill is-warn",
          "data-health-kind": "stopped",
          title: `Open stopped session “${stoppedSession.title}”`,
          onclick: () => {
            state.slot.tab = "chat";
            openTarget({ type: "session", id: stoppedSession.id, scope: "live" });
          },
        },
        el("span", { class: "health-label" }, "Stopped"),
        el("span", {}, `${stoppedSession.lastStopReason} · ${stoppedSession.title}`),
      ),
    );
  }
  if (mergedPrs.length > 0) {
    const cleanTree = (project.dirtyFiles ?? 0) === 0 && (project.commitsAhead ?? 0) === 0;
    healthItems.push(
      el(
        "div",
        { class: "health-shipped-group", "data-health-kind": "merged" },
        el("span", { class: "health-label" }, "Shipped"),
        ...mergedPrs.map((pr) =>
          el(
            "button",
            {
              type: "button",
              class: "chip",
              title: pr.label,
              onclick: () => openTarget({ type: "object", id: pr.id, scope: "live" }),
            },
            el("span", { class: "label mono" }, `✓ ${shortPrTag(pr)} ${pr.state === "closed" ? "closed" : "merged"}`),
          ),
        ),
        memberSessions.length > 0 &&
          el(
            "span",
            { class: cleanTree ? "catchup-safe" : "catchup-unsafe" },
            cleanTree ? "clean tree" : "uncommitted work",
          ),
        (project.phase ?? "inFlight") === "likelyDone" &&
          closableAcp.length > 0 &&
          el(
            "button",
            {
              type: "button",
              class: "btn",
              onclick: () => void closeCatchUpSessions(closableAcp),
            },
            closableAcp.length === 1 ? "Close finished" : `Close ${closableAcp.length} finished`,
          ),
      ),
    );
  }

  const diagrams = dash?.state === "ready" ? (dash.dashboard?.diagrams ?? []) : [];
  const diagramPlan = dash?.state === "ready" ? (dash.dashboard?.diagramPlan ?? null) : null;
  const diagramFailures = diagramPlan?.failures ?? [];

  fill(
    container,
    el(
      "div",
      { class: "project-dash-head" },
      el(
        "div",
        { class: "project-dash-top" },
        el(
          "button",
          {
            type: "button",
            class: "btn",
            title: "All projects (Esc)",
            onclick: () => showProjectsView(),
          },
          "← All Projects",
        ),
        el(
          "div",
          { class: "project-dash-actions" },
          primaryAction &&
            el(
              "button",
              {
                type: "button",
                class: "btn primary project-primary-cta",
                title: primaryAction.title,
                onclick: () => primaryAction.run(),
              },
              primaryAction.label,
            ),
          !modelOff &&
            el(
              "button",
              {
                type: "button",
                class: "btn",
                disabled: Boolean(dash?.loading),
                title: "Regenerate overview and diagrams for this project",
                onclick: () => void loadProjectDashboard(project, stamp, true),
              },
              dash?.loading ? "Refreshing…" : "Refresh summary",
            ),
          el(
            "button",
            {
              type: "button",
              class: primaryAction ? "btn" : "btn primary",
              title: "Start a new session linked to this project",
              onclick: () =>
                newSession({
                  cwd: primaryCwd ?? "",
                  prompt: `Project: ${project.name}${project.summary ? `\n${project.summary}` : ""}\n\n`,
                  autoLinkUri: focusUri,
                }),
            },
            "+ New Session",
          ),
          el(
            "button",
            {
              type: "button",
              class: "btn",
              title: "Link to any session, PR, Slack thread, issue, or URL (SPC g l)",
              onclick: () => openLinkNodesSheet(focusUri),
            },
            "+ Link…",
          ),
        ),
      ),
      el(
        "div",
        { class: "project-dash-title-row" },
        el("h2", { "data-entity": focusUri }, project.name),
        (() => {
          const pm = projectPhaseMeta(project.phase ?? "inFlight");
          return el(
            "span",
            { class: `phase-pill phase-${pm.cls}`, title: project.phaseReason ?? pm.label },
            pm.label,
          );
        })(),
        project.durable && el("span", { class: "grey-pill" }, "pinned"),
        project.inferred && el("span", { class: "grey-pill" }, "model compiled"),
        (hasEntityOverride || hasDashboardOverride || dash?.overridden) &&
          el("span", { class: "curated-pill" }, "curated"),
        (hasEntityOverride || hasDashboardOverride || dash?.overridden) &&
          el(
            "button",
            {
              type: "button",
              class: "btn",
              title: "Revert orchestrator/user overrides for this project",
              onclick: async () => {
                if (hasEntityOverride) {
                  await daemonAction({ type: "clearEntityOverride", uri: focusUri });
                }
                if (hasDashboardOverride || dash?.overridden) {
                  await daemonAction({ type: "clearProjectDashboardOverride", projectId: project.id });
                }
              },
            },
            "Reset curated",
          ),
        el("span", { class: "grey-pill" }, plural(memberPrs.length, "open PR")),
        el("span", { class: "grey-pill" }, plural(memberSessions.length, "live session")),
        ...(project.repositories ?? []).map((repo) => el("span", { class: "grey-pill mono" }, repo)),
      ),
    ),
    healthItems.length > 0 &&
      el(
        "section",
        { class: "project-health-bar", "aria-label": "Code and review health" },
        healthItems,
      ),
    renderQuestMap(project, {
      artifacts: graph.artifacts ?? [],
      onPlan: () =>
        newSession({
          cwd: primaryCwd ?? "",
          prompt: questPlanPrompt(project, memberPrs, state.plansDir),
          autoLinkUri: focusUri,
        }),
    }),
    heroNodes.length > 0 && el("section", { class: "project-dash-hero", "aria-label": "Project summary" }, heroNodes),
    projectSuggestions.length > 0 &&
      el(
        "section",
        { class: "detail-section", "aria-label": "Orchestrator suggestions" },
        el("h3", {}, `Suggestions (${projectSuggestions.length})`),
        el("ul", { class: "suggestions-list" }, projectSuggestions.map(renderSuggestionCard)),
      ),
    diagrams.length + diagramFailures.length > 0 &&
      el(
        "section",
        { class: "detail-section project-diagrams-section", "aria-label": "Project diagrams" },
        el(
          "div",
          { class: "project-diagrams-head" },
          el("h3", {}, diagrams.length > 1 ? `Diagrams (${diagrams.length})` : "Diagram"),
          diagramPlan?.complexity &&
            el(
              "span",
              { class: `grey-pill dg-complexity-${diagramPlan.complexity}` },
              `${diagramPlan.complexity} complexity`,
            ),
          diagramPlan?.rationale &&
            el("span", { class: "project-diagrams-rationale muted" }, diagramPlan.rationale),
        ),
        el(
          "div",
          { class: "project-diagrams-stack" },
          diagrams.map((d, idx) => renderProjectDiagramCard(d, idx)),
          diagramFailures.map((failure) =>
            el(
              "article",
              { class: "project-diagram-card is-failed" },
              el(
                "div",
                { class: "project-diagram-head" },
                el("h3", {}, `Could not draw “${failure.title}”`),
                el(
                  "button",
                  {
                    type: "button",
                    class: "btn",
                    disabled: Boolean(dash?.loading),
                    title: "Regenerate overview and diagrams for this project",
                    onclick: () => void loadProjectDashboard(project, stamp, true),
                  },
                  dash?.loading ? "Retrying…" : "Retry",
                ),
              ),
              el("p", { class: "project-diagram-caption" }, failure.reason),
            ),
          ),
        ),
      ),
    el(
      "section",
      { class: "project-dash-columns", "aria-label": "Associated pull requests and sessions" },
      el(
        "div",
        { class: "project-dash-col" },
        el("h3", {}, `Associated Pull Requests (${memberPrs.length})`),
        memberPrs.length === 0
          ? el("p", { class: "muted" }, "No open pull requests linked to this project.")
          : memberPrs.map((pr) => renderProjectPrCard(pr, project, graph, sessionsById)),
      ),
      el(
        "div",
        { class: "project-dash-col" },
        el("h3", {}, `Associated Sessions (${memberSessions.length})`),
        memberSessions.length === 0
          ? el("p", { class: "muted" }, "No live sessions currently working on this project.")
          : memberSessions.map((s) => renderSessionSummaryCard(s, objectsById, "live")),
      ),
    ),
    renderFocusGraphSection(focusUri, "live", graph, {
      title: "Project Graph",
      layout: preLayout,
    }),
    projectOverlaps.length > 0 &&
      el(
        "section",
        { class: "detail-section" },
        el("h3", {}, `Overlaps (${projectOverlaps.length})`),
        el(
          "div",
          { class: "entity-grid" },
          projectOverlaps.map((ov) =>
            el(
              "div",
              clickableCardProps({}, () =>
                openTarget({ type: "overlap", id: overlapId(ov), scope: "live" }),
              ),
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
    relatedObjects.length > 0 &&
      el(
        "section",
        { class: "detail-section" },
        el("h3", {}, `Related Issues & Threads (${relatedObjects.length})`),
        el(
          "div",
          { class: "chips" },
          relatedObjects.map((o) => objectChip(o, null, "live")),
        ),
      ),
    projectArtifacts.length > 0 &&
      el(
        "section",
        { class: "detail-section" },
        el("h3", {}, `Docs & Plans (${projectArtifacts.length})`),
        el(
          "div",
          { class: "chips" },
          projectArtifacts.map((art) =>
            el(
              "button",
              {
                type: "button",
                class: "chip",
                "data-entity": `artifact:${art.id}`,
                onclick: () => openTarget({ type: "artifact", id: art.id, scope: "live" }),
              },
              el("span", { class: "grey-pill" }, art.kind),
              el("span", { class: "label" }, art.title),
            ),
          ),
        ),
      ),
  );
  if (sameProject && pv && prevScroll > 0) pv.scrollTop = prevScroll;
}

function renderProjectsView() {
  const graph = state.graph;
  const gridView = $("projects-grid-view");
  const dashView = $("projects-dash-view");
  if (!gridView || !dashView || !graph) return;

  const projects = graph.projects ?? [];
  const active = state.activeProjectId
    ? projects.find((p) => p.id === state.activeProjectId) ?? null
    : null;

  if (state.activeProjectId && active) {
    gridView.hidden = true;
    dashView.hidden = false;
    renderProjectDashboard(dashView, active, graph);
    return;
  }

  if (state.activeProjectId && !active) {
    gridView.hidden = true;
    dashView.hidden = false;
    delete dashView.dataset.sig;
    delete dashView.dataset.projectId;
    fill(
      dashView,
      el(
        "div",
        { class: "project-dash-head" },
        el(
          "div",
          { class: "project-dash-top" },
          el(
            "button",
            { type: "button", class: "btn", onclick: () => showProjectsView() },
            "← All Projects",
          ),
        ),
      ),
      el("p", { class: "muted" }, "This project is no longer listed in the current snapshot."),
    );
    return;
  }

  gridView.hidden = false;
  dashView.hidden = true;

  const liveCount = (graph.sessions ?? []).filter((s) => !s.supersededBy).length;
  const prCount = new Set(projects.flatMap((p) => p.prs ?? [])).size;
  const meta = $("projects-meta");
  if (meta) {
    meta.textContent = `${plural(projects.length, "project")} · ${plural(liveCount, "open session")} · ${plural(prCount, "open PR")}`;
  }
  const pendingPill = $("projects-pending-pill");
  if (pendingPill) {
    const busy = Boolean(graph.projectsPending || state.projectsRefreshing);
    pendingPill.hidden = !busy;
    if (busy) {
      const m = shortModelName(state.projectModel);
      pendingPill.textContent = m ? `Compiling with ${m}…` : "Compiling…";
    }
  }
  const refreshBtn = $("btn-projects-refresh");
  if (refreshBtn) {
    refreshBtn.disabled = Boolean(state.projectsRefreshing || !state.projectModel);
    refreshBtn.hidden = state.configLoaded && !state.projectModel;
  }

  const phaseBar = $("projects-phase-bar");
  if (phaseBar) {
    const counts = new Map();
    for (const p of projects) {
      const ph = p.phase ?? "inFlight";
      counts.set(ph, (counts.get(ph) ?? 0) + 1);
    }
    const pills = [
      { id: "all", label: "All", cls: "neutral", count: projects.length },
      ...PROJECT_PHASES.map((ph) => ({ ...ph, count: counts.get(ph.id) ?? 0 })).filter(
        (ph) => ph.count > 0 || state.projectsPhase === ph.id,
      ),
    ];
    const phaseSig = JSON.stringify([state.projectsPhase, pills.map((p) => [p.id, p.count])]);
    if (phaseBar.dataset.sig !== phaseSig) {
      phaseBar.dataset.sig = phaseSig;
      phaseBar.hidden = projects.length === 0;
      fill(
        phaseBar,
        pills.map((pill) => {
          const active = state.projectsPhase === pill.id;
          return el(
            "button",
            {
              type: "button",
              role: "tab",
              class: `phase-filter-pill phase-${pill.cls}${active ? " is-active" : ""}`,
              "aria-selected": active ? "true" : "false",
              "data-phase-filter": pill.id,
              onclick: () => {
                state.projectsPhase = pill.id;
                renderProjectsView();
              },
            },
            el("span", {}, pill.label),
            el("span", { class: "phase-filter-count" }, String(pill.count)),
          );
        }),
      );
    }
  }

  renderCatchUpPanel($("projects-catchup"), graph);

  const visible = filteredProjects(graph);
  if (visible.length > 0 && !visible.some((p) => p.id === state.projectPointId)) {
    state.projectPointId = visible[0].id;
  }
  const body = $("projects-grid-body");
  if (!body) return;

  const sig = JSON.stringify([
    graph.version,
    state.projectsPhase,
    state.projectsFilter,
    state.projectPointId,
    visible.map((p) => [
      p.id,
      p.name,
      p.summary,
      p.phase,
      p.phaseReason,
      p.nextStep,
      p.attention,
      p.dirtyFiles,
      p.commitsAhead,
      p.commitsBehind,
      p.reviewBlocks,
      p.reviewMinutes,
      p.leverageFlags,
      p.mergedPrs,
      p.sessions,
      p.prs,
      p.repositories,
    ]),
  ]);
  if (body.dataset.sig === sig) return;
  body.dataset.sig = sig;

  if (visible.length === 0) {
    const emptyMsg = state.projectsFilter.trim()
      ? `No projects match “${state.projectsFilter.trim()}”.`
      : state.projectsPhase !== "all"
        ? `No projects in “${projectPhaseMeta(state.projectsPhase).label}”.`
        : "No open sessions or pull requests to group into projects right now.";
    fill(
      body,
      el("p", { class: "muted" }, emptyMsg),
    );
    return;
  }

  const sessionsById = new Map((graph.sessions ?? []).map((s) => [s.id, s]));
  const objectsById = new Map((graph.objects ?? []).map((o) => [o.id, o]));
  fill(
    body,
    el(
      "div",
      { class: "projects-grid", role: "list", "aria-label": "Compiled projects" },
      visible.map((p) => renderProjectTile(p, sessionsById, objectsById, p.id === state.projectPointId)),
    ),
  );
}

/** Which of the page's views is on show: home alone, projects, or workspace with its bar. */
function applyView() {
  const home = state.view === "home";
  const projects = state.view === "projects";
  $("home").hidden = !home;
  $("topbar").hidden = home;
  if ($("projects-view")) $("projects-view").hidden = !projects;
  $("layout").hidden = home || projects;
}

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
  applyView();
  const graph = state.graph;
  if (!graph) {
    if (state.view === "home") renderHomeWaiting();
    return;
  }
  rebuildEntityIndex();
  updateModeBar();
  updateModeBarCounts();

  const activeSessions = graph.sessions.filter((s) => !s.supersededBy);
  const waitingCount = countSessionsWaitingOnYou(graph);
  const overlaps = (graph.overlaps ?? []).length;
  // What asks for action leads, so a narrow topbar cuts the rest first.
  const facts = [
    state.offline && ["Offline (reconnecting…)", true],
    waitingCount > 0 && [`${plural(waitingCount, "session")} waiting on you`, true],
    overlaps > 0 && [plural(overlaps, "overlap"), true],
    [plural(activeSessions.length, "live session"), false],
    (graph.workstreams?.length ?? 0) > 0 && [plural(graph.workstreams.length, "workstream"), false],
  ].filter(Boolean);
  fill(
    $("status"),
    facts.map(([text, urgent], i) => [i > 0 && " · ", el("span", { class: urgent && "status-urgent" }, text)]),
  );

  if (graph.leaseError) {
    if (graph.leaseError !== dismissedLeaseError) {
      showNotice("lease", `Cannot query session leases: ${graph.leaseError}`, { error: true });
    }
  } else {
    dismissedLeaseError = null;
    clearNotice("lease");
  }

  if (state.view === "home") {
    renderHome();
    return;
  }
  if (state.view === "projects") {
    renderProjectsView();
    return;
  }
  const clearBtn = $("rail-filter-clear");
  if (clearBtn) clearBtn.hidden = !state.filterText;
  renderRail();
  renderWorkspace();
}

async function loadConfig() {
  try {
    const resp = await fetch("/api/config");
    if (!resp.ok) return false;
    const cfg = await resp.json();
    if (cfg.bindings?.normal && cfg.bindings?.leader) {
      state.keymap = cfg.bindings;
    }
    if (Array.isArray(cfg.transforms)) state.transforms = cfg.transforms;
    if (Array.isArray(cfg.pipelines) && cfg.pipelines.length > 0) state.pipelines = cfg.pipelines;
    if (Array.isArray(cfg.harnesses)) state.harnesses = cfg.harnesses;
    state.projectModel = typeof cfg.projectModel === "string" ? cfg.projectModel : null;
    state.plansDir = typeof cfg.plansDir === "string" ? cfg.plansDir : "";
    if (cfg.orchestrator && typeof cfg.orchestrator === "object") {
      state.orchestrator.status = cfg.orchestrator;
      state.orchestrator.lastRunning = Boolean(cfg.orchestrator.running);
      updateOrchestratorButton();
    }
    state.configLoaded = true;
    if (state.graph) render();
    else updateModeBar();
    return true;
  } catch {
    // Keep built-in default keymap until connected.
    return false;
  }
}

/** Home before the first graph: says it is loading, or why it cannot. */
function renderHomeWaiting() {
  const nav = $("home-categories");
  nav.hidden = false;
  fill(nav, el("p", { class: "home-waiting", role: "status" }, $("status").textContent));
}

/** Says how loading the graph goes; on home too, while there is no graph to show instead. */
function setGraphStatus(text) {
  $("status").textContent = text;
  if ($("home-status")) $("home-status").textContent = text;
  if (!state.graph) render();
}

async function loadGraph() {
  const seq = ++state.graphLoadSeq;
  let response;
  try {
    response = await fetch("/api/graph");
  } catch {
    if (seq === state.graphLoadSeq) {
      state.offline = true;
      setGraphStatus("Reconnecting to daemon…");
      showNotice("connection", "Disconnected from Switchboard daemon — reconnecting…");
    }
    return "error";
  }
  if (seq !== state.graphLoadSeq) return "stale";
  if (response.status === 401) {
    state.unauth = true;
    state.offline = false;
    closeEventStream();
    setGraphStatus("Not signed in.");
    showNotice("connection", "Not signed in. Run `switchboard open` or `switchboard login-url` in a terminal.", {
      error: true,
    });
    return "unauth";
  }
  if (!response.ok) {
    setGraphStatus(`Could not load graph (${response.status}).`);
    return "error";
  }
  let nextGraph;
  try {
    nextGraph = await response.json();
  } catch {
    return "error";
  }
  if (seq !== state.graphLoadSeq) return "stale";
  state.unauth = false;
  state.offline = false;
  state.historyError = null;
  clearNotice("connection");
  const beforeHist = state.graph?.historyCount;
  state.graph = nextGraph;
  const liveIds = new Set(nextGraph.sessions.filter((s) => !s.supersededBy).map((s) => s.id));
  for (const id of [...state.marked]) {
    if (!liveIds.has(id)) state.marked.delete(id);
  }
  if (
    (!state.folded.has("sec:history") || state.view === "home" || state.history !== null) &&
    beforeHist !== undefined &&
    beforeHist !== state.graph.historyCount
  ) {
    void loadHistory();
  }
  renderFoldersMenu();
  render();
  return "ok";
}

async function loadHistory() {
  if (state.historyLoading) return;
  state.historyLoading = true;
  state.historyError = null;
  let loaded = null;
  let error = null;
  try {
    const response = await fetch("/api/history");
    if (!response.ok) {
      error = `Could not load closed sessions (${response.status}).`;
    } else {
      const payload = await response.json();
      loaded = {
        ...(payload && typeof payload === "object" ? payload : {}),
        sessions: Array.isArray(payload?.sessions) ? payload.sessions : [],
        objects: Array.isArray(payload?.objects) ? payload.objects : [],
        edges: Array.isArray(payload?.edges) ? payload.edges : [],
      };
    }
  } catch {
    error = "Could not reach the Switchboard daemon.";
  } finally {
    state.historyLoading = false;
  }
  if (loaded) {
    state.history = loaded;
    state.historyError = null;
  } else {
    state.historyError = error;
  }
  render();
}

async function signInFromHash() {
  const match = /^#token=([0-9a-f]+)$/.exec(location.hash);
  if (!match) return;
  history.replaceState(null, "", location.pathname);
  try {
    await fetch("/api/login", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ token: match[1] }),
    });
  } catch {
    // Daemon may still be starting; loadGraph will surface status.
  }
}

function adoptLocationHash() {
  if (location.hash === "#projects") {
    state.view = "projects";
    state.activeProjectId = null;
    render();
    return;
  }
  const match = /^#(session|object|workstream|project|overlap|worktree|artifact|watch)=([^&]+)(&history)?$/.exec(
    location.hash,
  );
  if (!match) return;
  let id;
  try {
    id = decodeURIComponent(match[2]);
  } catch {
    return;
  }
  const scope = match[3] ? "history" : "live";
  if (scope === "history") {
    state.folded.delete("sec:history");
    if (!state.history && !state.historyLoading) void loadHistory();
  }
  state.slot.target = {
    type: match[1],
    id,
    scope,
  };
  if (match[1] === "project") {
    state.activeProjectId = id;
    state.view = "projects";
  } else {
    state.view = "workspace";
  }
  render();
}

// Toolbar, modal sidebar tabs & static event wiring
if ($("btn-view-projects")) $("btn-view-projects").onclick = () => executeCommand("view.projects");
$("btn-view-workspace").onclick = () => executeCommand("view.workspace");
$("btn-view-topology").onclick = () => executeCommand("view.topology");
if ($("btn-projects-refresh")) $("btn-projects-refresh").onclick = () => void recompileProjects();
$("btn-picker").onclick = () => openPicker("all");
if ($("btn-orchestrator")) $("btn-orchestrator").onclick = () => openOrchestrator();
$("btn-spawn").onclick = () => newSession();
$("btn-help").onclick = () => openHelpSheet();
$("btn-home").onclick = () => executeCommand("view.home");
$("btn-home-workspace").onclick = () => leaveHome();
$("btn-graph-focus").onclick = () => {
  state.graphMode = "focus";
  render();
};
$("btn-graph-global").onclick = () => {
  state.graphMode = "global";
  render();
};
$("rail").addEventListener("mousedown", () => setFocusPane("rail"));
$("rail").addEventListener("focusin", () => setFocusPane("rail"));
$("stage").addEventListener("mousedown", () => setFocusPane("stage"));
$("stage").addEventListener("focusin", () => setFocusPane("stage"));

for (const btn of document.querySelectorAll(".rail-mode-btn")) {
  btn.addEventListener("click", () => setRailMode(btn.dataset.railMode));
}
const railFilterBox = textBox({
  id: "rail-filter",
  label: "Filter sidebar",
  placeholder: "Filter current list… (/)",
  submit: "to the list",
  onInput: (text) => {
    state.filterText = text;
    const clearBtn = $("rail-filter-clear");
    if (clearBtn) clearBtn.hidden = !text;
    renderRail();
  },
  onSubmit: () => $("rail-list").focus(),
});
const railFilterClear = el(
  "button",
  {
    type: "button",
    id: "rail-filter-clear",
    class: "filter-clear",
    title: "Clear filter",
    "aria-label": "Clear filter",
    hidden: true,
    onclick: () => {
      state.filterText = "";
      railFilterBox.set("");
      railFilterClear.hidden = true;
      renderRail();
      $("rail-list").focus();
    },
  },
  "×",
);
$("rail-filter-bar").append(railFilterBox.node, railFilterClear);
const projectsFilterBox = $("projects-filter-bar")
  ? textBox({
      id: "projects-filter",
      label: "Filter projects",
      placeholder: "Filter projects, PRs, sessions… (/)",
      submit: "open",
      onInput: (text) => {
        state.projectsFilter = text;
        if (state.view === "projects") renderProjectsView();
      },
      onSubmit: () => {
        const p = pointedProject(state.graph);
        if (p) {
          projectsFilterBox.input.blur();
          openTarget({ type: "project", id: p.id, scope: "live" });
        }
      },
    })
  : null;
if (projectsFilterBox && $("projects-filter-bar")) {
  $("projects-filter-bar").append(projectsFilterBox.node);
}
// The one list to choose from: places to jump to, things to do with what is
// at point, harnesses to start a session on.
const pickerBox = textBox({
  bare: true,
  label: "Choose from the list",
  placeholder: "Space-separated tokens to jump to session, PR, stream, overlap, or command…",
  hints: [["↓ ↑", "choose"]],
  submit: "take it",
  cancel: "close",
  onInput: filterPicker,
  onSubmit: runPicked,
});
$("picker-box").append(pickerBox.node);
// The home finder: what is typed ranks every node of the graph.
const homeBox = textBox({
  id: "home-find",
  bare: true,
  label: "Find anything",
  placeholder: homePlaceholder(),
  hints: [
    ["↓ ↑", "choose"],
    ["Tab", "search around it"],
  ],
  submit: "open",
  cancel: "back",
  onInput: (text) => {
    state.home.query = text;
    if (!state.graph) return;
    rankHome(false);
    renderHome();
  },
  onSubmit: () => activateHome(),
});
$("home-box").append(homeBox.node);
// The keys the box answers to are named under the page, not between the box and its hits.
$("home-foot").append(homeBox.foot);
homeBox.input.setAttribute("role", "combobox");
homeBox.input.setAttribute("aria-autocomplete", "list");
homeBox.input.setAttribute("aria-expanded", "false");
homeBox.input.setAttribute("aria-controls", "home-hits");
homeBox.input.addEventListener("keydown", (e) => {
  if (e.isComposing) return;
  const home = state.home;
  const ctrl = e.ctrlKey && !e.metaKey && !e.altKey;
  const isIjkl = state.keymap.preset === "ijkl";
  const downCtrl = isIjkl ? e.key === "n" || e.key === "k" : e.key === "n" || e.key === "j";
  const upCtrl = isIjkl ? e.key === "p" || e.key === "i" : e.key === "p" || e.key === "k";
  if (e.key === "ArrowDown" || (ctrl && downCtrl)) {
    selectHome(home.index + 1);
  } else if (e.key === "ArrowUp" || (ctrl && upCtrl)) {
    selectHome(home.index - 1);
  } else if (e.key === "Tab" && !e.shiftKey && home.hits[home.index]) {
    pivotHome(home.hits[home.index].node);
  } else if (e.key === "Backspace" && !e.metaKey && !e.ctrlKey && !e.altKey && homeBox.value() === "" && home.scopes.length > 0) {
    home.scopes.pop();
    homeScopeChanged();
  } else if (e.key === "Escape") {
    // Each Esc takes one step back: the text, then a scope, then the page.
    if (homeBox.value() !== "") {
      homeBox.set("");
      home.query = "";
      if (state.graph) {
        rankHome(false);
        renderHome();
      }
    } else if (home.scopes.length > 0) {
      home.scopes.pop();
      homeScopeChanged();
    } else {
      leaveHome();
    }
  } else {
    return;
  }
  e.preventDefault();
  e.stopPropagation();
});
$("home-card").addEventListener("click", (e) => {
  if (!e.target.closest?.("button")) activateHome(0);
});
// Only a press that both starts and ends on the backdrop closes the dialog:
// a text selection dragged out of the dialog lets go over the backdrop too.
for (const [backdrop, close] of [
  [$("picker-backdrop"), () => closePicker()],
  [$("sheet-backdrop"), () => closeSheet()],
]) {
  let pressed = false;
  backdrop.addEventListener("mousedown", (e) => {
    pressed = e.target === backdrop;
  });
  backdrop.addEventListener("click", (e) => {
    if (pressed && e.target === backdrop) close();
    pressed = false;
  });
}
$("strength").addEventListener("change", () => void loadGraphDrawing());
$("folder").addEventListener("change", () => void loadGraphDrawing());
$("cluster-mode").addEventListener("change", () => void loadGraphDrawing());
const openSvgNode = (node) => {
  if (!node) return;
  if (node.dataset.session) openTarget({ type: "session", id: node.dataset.session, scope: "live" });
  else if (node.dataset.object) openTarget({ type: "object", id: node.dataset.object, scope: "live" });
};
$("graph").addEventListener("click", (e) => {
  openSvgNode(e.target.closest?.(".node"));
});
$("graph").addEventListener("keydown", (e) => {
  if (e.key !== "Enter" && e.key !== " ") return;
  const node = e.target.closest?.(".node");
  if (!node) return;
  e.preventDefault();
  e.stopPropagation();
  openSvgNode(node);
});
addEventListener("hashchange", () => {
  if (location.hash.startsWith("#token=")) {
    state.unauth = false;
    void bootstrap();
  } else {
    adoptLocationHash();
  }
});

let eventSource = null;
let sseReconnectTimer = null;
let sseBackoffMs = 1000;
let sseHadDisconnect = false;
const SSE_BACKOFF_MAX_MS = 15000;

function closeEventStream() {
  clearTimeout(sseReconnectTimer);
  sseReconnectTimer = null;
  if (eventSource) {
    eventSource.close();
    eventSource = null;
  }
}

function prunePartials() {
  for (const [sid] of state.partials) {
    if (
      state.links.get(sid)?.working !== true &&
      !state.acp.sessions.some((s) => s.session === sid && s.working)
    ) {
      state.partials.delete(sid);
    }
  }
}

function scheduleSseReconnect() {
  if (sseReconnectTimer || state.unauth) return;
  const delay = sseBackoffMs;
  sseBackoffMs = Math.min(sseBackoffMs * 2, SSE_BACKOFF_MAX_MS);
  sseReconnectTimer = setTimeout(async () => {
    sseReconnectTimer = null;
    if (state.unauth) return;
    const status = await loadGraph();
    if (status === "unauth") return;
    if (!state.configLoaded) void loadConfig();
    if (status === "ok") {
      sseBackoffMs = 1000;
      connectEvents();
    } else {
      scheduleSseReconnect();
    }
  }, delay);
}

function connectEvents() {
  if (state.unauth) return;
  closeEventStream();
  const events = new EventSource("/api/events");
  eventSource = events;
  events.onopen = () => {
    if (eventSource !== events) return;
    const wasDisconnected = sseHadDisconnect || state.offline;
    sseHadDisconnect = false;
    sseBackoffMs = 1000;
    state.offline = false;
    clearNotice("connection");
    if (!state.configLoaded) void loadConfig();
    if (wasDisconnected || !state.graph) {
      // Force reload on reconnect even if a restarted daemon reset version to 1.
      void loadGraph();
    }
  };
  events.onerror = () => {
    if (eventSource !== events) return;
    sseHadDisconnect = true;
    state.offline = true;
    setGraphStatus("Reconnecting to daemon…");
    showNotice("connection", "Disconnected from Switchboard daemon — reconnecting…");
    const closedState = typeof EventSource.CLOSED === "number" ? EventSource.CLOSED : 2;
    if (events.readyState === closedState) {
      closeEventStream();
      scheduleSseReconnect();
    }
  };
  events.addEventListener("version", (event) => {
    if (eventSource !== events) return;
    if (Number(event.data) !== state.graph?.version) void loadGraph();
  });
  events.addEventListener("links", (event) => {
    if (eventSource !== events) return;
    let list;
    try {
      list = JSON.parse(event.data);
    } catch {
      return;
    }
    state.links = new Map(list.map((entry) => [entry.session, entry]));
    prunePartials();
    render();
  });
  events.addEventListener("acp", (event) => {
    if (eventSource !== events) return;
    let next;
    try {
      next = JSON.parse(event.data);
    } catch {
      return;
    }
    state.acp = next;
    state.acpLoaded = true;
    prunePartials();
    const orchHosted = (next.sessions ?? []).find((s) => s.orchestrator);
    const orchRunning = Boolean(orchHosted?.working);
    if (orchHosted || state.orchestrator.lastRunning) {
      const wasRunning = state.orchestrator.lastRunning;
      state.orchestrator.lastRunning = orchRunning;
      if (state.orchestrator.status) {
        state.orchestrator.status = {
          ...state.orchestrator.status,
          connected: Boolean(orchHosted),
          running: orchRunning,
          queued: orchHosted?.queued ?? [],
          model: orchHosted?.model ?? state.orchestrator.status.model,
          thinking: orchHosted?.thinking ?? state.orchestrator.status.thinking,
        };
      }
      updateOrchestratorButton();
      if (wasRunning && !orchRunning) {
        void loadOrchestratorStatus().then(() => loadOrchestratorConversation());
      } else if (state.orchestrator.open) {
        renderOrchestratorDock();
      }
    }
    render();
  });
  events.addEventListener("orchestrator", () => {
    if (eventSource !== events) return;
    void loadOrchestratorStatus().then(() => {
      if (state.orchestrator.open) void loadOrchestratorConversation();
    });
  });
  events.addEventListener("partial", (event) => {
    if (eventSource !== events) return;
    let p;
    try {
      p = JSON.parse(event.data);
    } catch {
      return;
    }
    if (p.text) state.partials.set(p.session, p.text);
    else state.partials.delete(p.session);
    const t = currentTarget();
    if (t?.type === "session" && t.id === p.session && state.slot.tab === "chat") {
      schedulePanePartial();
    }
    if (state.orchestrator.open && state.orchestrator.status?.sessionId === p.session) {
      renderOrchestratorDock();
    }
  });
}

// --- Switchboard Orchestrator (`SPC \``): Floating Command Bar -> Docked Drawer ---

let orchestratorBox = null;
let orchestratorDockSlots = null;

function ensureOrchestratorDockEl() {
  let dock = $("orchestrator-dock");
  if (!dock) {
    dock = el("aside", {
      id: "orchestrator-dock",
      class: "orch-dock",
      "data-orch-mode": "bar",
      role: "dialog",
      "aria-label": "Switchboard Orchestrator",
      hidden: true,
    });
    document.body.append(dock);
  }
  if (!orchestratorDockSlots || orchestratorDockSlots.dock !== dock) {
    const box = ensureOrchestratorBox();
    const head = el("div", { class: "orch-head" });
    const ctx = el("div", { class: "orch-context-strip", "aria-label": "Attached point context" });
    const perms = el("div", { class: "orch-perms", hidden: true });
    const turns = el("div", { class: "orch-turns", "aria-live": "polite", hidden: true });
    const composerMsg = el("div", { class: "orch-composer-msg", hidden: true });
    const sendBtn = el(
      "button",
      {
        type: "button",
        class: "btn primary",
        onclick: () => {
          const running = Boolean(state.orchestrator.status?.running || state.orchestrator.sending);
          void sendOrchestratorPrompt(running ? "steer" : "followUp");
        },
      },
      "Send",
    );
    const composer = el(
      "div",
      { class: "orch-composer" },
      composerMsg,
      el("div", { class: "orch-composer-row" }, el("div", { class: "grow" }, box.node), sendBtn),
    );
    // Mount the persistent skeleton once so background status/SSE refreshes
    // never detach the textarea or dismiss an open @-mention popup.
    fill(dock, head, ctx, perms, turns, composer);
    orchestratorDockSlots = {
      dock,
      head,
      ctx,
      perms,
      turns,
      composerMsg,
      sendBtn,
      headSig: null,
      ctxSig: null,
      permsSig: null,
      turnsSig: null,
      msgSig: null,
    };
  }
  return dock;
}

function ensureOrchestratorBox() {
  if (orchestratorBox) return orchestratorBox;
  orchestratorBox = textBox({
    lines: "many",
    rows: 2,
    over: true,
    label: "Ask Switchboard orchestrator",
    placeholder: "Ask Switchboard to update summaries, edit diagrams, add suggestions, or control sessions… (@ to mention)",
    submit: "send",
    also: {
      label: "steer",
      run: () => void sendOrchestratorPrompt("steer"),
    },
    cancel: "close",
    hints: [["@", "mention"]],
    complete: mentionsAt,
    onInput: (value) => {
      state.orchestrator.draft = value;
    },
    onSubmit: () => {
      void sendOrchestratorPrompt("followUp");
    },
    onCancel: () => {
      closeOrchestrator();
    },
  });
  return orchestratorBox;
}

function captureUiContext() {
  let pointUri = null;
  if (state.view === "home") {
    const hit = state.home.hits[state.home.index];
    pointUri = hit?.node?.uri ?? null;
  } else if (state.view === "projects") {
    if (state.activeProjectId) pointUri = `project:${state.activeProjectId}`;
    else if (state.projectPointId) pointUri = `project:${state.projectPointId}`;
  } else {
    pointUri = resolveUriAtPoint();
  }

  let targetUri = null;
  let targetTab = null;
  if (state.view === "projects" && state.activeProjectId) {
    targetUri = `project:${state.activeProjectId}`;
    targetTab = "dashboard";
  } else {
    const t = currentTarget();
    targetUri = entityUriOf(t);
    targetTab = t?.type === "session" ? state.slot.tab : null;
  }

  const filter =
    state.view === "home"
      ? state.home.query
      : state.view === "projects"
        ? state.projectsFilter
        : state.filterText;

  let selection = null;
  try {
    const sel = globalThis.getSelection?.()?.toString?.()?.trim();
    if (sel) selection = sel.slice(0, 1200);
  } catch {
    selection = null;
  }

  const markedUris = [...state.marked].map((id) => (id.includes(":") ? id : `session:${id}`));
  const diagramHover = state.view === "projects" && state.activeProjectId ? state.orchestrator.diagramHover : null;

  return {
    view: state.view,
    railMode: state.view === "workspace" ? state.railMode : null,
    projectsPhase: state.view === "projects" ? state.projectsPhase : null,
    filter: filter?.trim() ? filter.trim() : null,
    pointUri,
    hoverUri: state.hoverUri ?? null,
    targetUri,
    targetTab,
    activeProjectId: state.view === "projects" ? state.activeProjectId : null,
    diagramTitle: diagramHover?.title ?? null,
    diagramIndex: diagramHover?.index ?? null,
    markedUris,
    selection,
  };
}

function filteredOrchestratorContext(ctx, excluded) {
  if (!ctx) return null;
  const out = { ...ctx };
  if (excluded.has("screen")) {
    out.view = null;
    out.railMode = null;
    out.projectsPhase = null;
    out.filter = null;
  }
  if (excluded.has("point")) {
    out.pointUri = null;
    out.hoverUri = null;
  }
  if (excluded.has("target")) {
    out.targetUri = null;
    out.targetTab = null;
    out.activeProjectId = null;
  }
  if (excluded.has("diagram")) {
    out.diagramTitle = null;
    out.diagramIndex = null;
  }
  if (excluded.has("marked")) out.markedUris = [];
  if (excluded.has("selection")) out.selection = null;
  return out;
}

function entityDisplayLabel(uri) {
  const entry = state.entities.get(uri);
  if (!entry) return uri;
  const d = entry.data;
  if (entry.kind === "session") return d.title || d.id || uri;
  if (entry.kind === "project") return d.name || d.id || uri;
  if (entry.kind === "object") return d.label || d.title || d.id || uri;
  if (entry.kind === "workstream") return d.name || d.id || uri;
  if (entry.kind === "worktree") return d.branch || d.folder || d.path || uri;
  if (entry.kind === "artifact") return d.title || d.displayPath || uri;
  if (entry.kind === "watch") return d.trigger?.condition || d.rawText || uri;
  return d?.title || d?.name || d?.label || uri;
}

function orchestratorContextChips(ctx) {
  if (!ctx) return [];
  const chips = [];
  const screenLabel =
    ctx.view === "projects" && ctx.activeProjectId
      ? "Project Dashboard"
      : ctx.view === "projects"
        ? `Projects${ctx.projectsPhase && ctx.projectsPhase !== "all" ? ` (${ctx.projectsPhase})` : ""}`
        : ctx.view === "workspace"
          ? `Workspace · ${ctx.railMode ?? "sessions"}`
          : ctx.view === "topology"
            ? "Graph"
            : "Home";
  chips.push({ id: "screen", kind: "Screen", label: screenLabel });

  const primaryUri = ctx.hoverUri || ctx.pointUri;
  if (primaryUri) {
    chips.push({ id: "point", kind: "Point", label: entityDisplayLabel(primaryUri) });
  }
  if (ctx.targetUri && ctx.targetUri !== primaryUri) {
    chips.push({
      id: "target",
      kind: ctx.targetTab ? `Open (${ctx.targetTab})` : "Open",
      label: entityDisplayLabel(ctx.targetUri),
    });
  }
  if (ctx.diagramTitle) {
    chips.push({ id: "diagram", kind: "Diagram", label: ctx.diagramTitle });
  }
  if ((ctx.markedUris?.length ?? 0) > 0) {
    chips.push({ id: "marked", kind: "Marked", label: plural(ctx.markedUris.length, "item") });
  }
  if (ctx.selection) {
    const preview = ctx.selection.length > 36 ? `${ctx.selection.slice(0, 36)}…` : ctx.selection;
    chips.push({ id: "selection", kind: "Selection", label: `“${preview}”` });
  }
  return chips;
}

function updateOrchestratorButton() {
  const btn = $("btn-orchestrator");
  if (!btn) return;
  const running = Boolean(state.orchestrator.status?.running);
  btn.classList.toggle("is-running", running);
  btn.setAttribute("aria-expanded", String(state.orchestrator.open));
}

function openOrchestrator(opts = {}) {
  const orch = state.orchestrator;
  if (!orch.open) {
    orch.returnFocus = document.activeElement;
  }
  orch.context = captureUiContext();
  orch.contextExcluded = new Set();
  orch.error = null;
  orch.open = true;
  // Floating command bar on fresh/idle open; automatically stays expanded in
  // drawer mode if a turn is running or caller asked for drawer.
  if (opts.mode) {
    orch.mode = opts.mode;
  } else if (orch.status?.running) {
    orch.mode = "drawer";
  } else {
    orch.mode = "bar";
  }
  updateOrchestratorButton();
  renderOrchestratorDock();
  const box = ensureOrchestratorBox();
  box.focus();
  // Push fresh point/screen context to daemon so `switchboard://context` is live.
  void fetch("/api/orchestrator/context", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(orch.context),
  }).catch(() => {});
  void loadOrchestratorStatus().then(() => {
    if (orch.mode === "drawer" || orch.status?.running) {
      void loadOrchestratorConversation();
    }
  });
}

function closeOrchestrator() {
  const orch = state.orchestrator;
  if (!orch.open) return;
  orch.open = false;
  const dock = $("orchestrator-dock");
  if (dock) dock.hidden = true;
  updateOrchestratorButton();
  if (state.mode === "insert" || state.mode === "steer") setMode("normal");
  const target = orch.returnFocus;
  orch.returnFocus = null;
  if (target && target.isConnected && typeof target.focus === "function") {
    target.focus();
  }
}

async function loadOrchestratorStatus() {
  try {
    const resp = await fetch("/api/orchestrator");
    if (!resp.ok) return null;
    const data = await resp.json();
    state.orchestrator.status = data;
    state.orchestrator.lastRunning = Boolean(data.running);
    updateOrchestratorButton();
    if (state.orchestrator.open) renderOrchestratorDock();
    return data;
  } catch {
    return null;
  }
}

async function loadOrchestratorConversation() {
  const sid = state.orchestrator.status?.sessionId ?? null;
  if (!sid) {
    state.orchestrator.conversation = { turns: [], earlier: null };
    state.orchestrator.convSessionId = null;
    if (state.orchestrator.open) renderOrchestratorDock();
    return;
  }
  state.orchestrator.loading = true;
  if (state.orchestrator.open) renderOrchestratorDock();
  try {
    const resp = await fetch(`/api/orchestrator/conversation?sessionId=${encodeURIComponent(sid)}&limit=40`);
    if (resp.ok) {
      const conv = await resp.json();
      state.orchestrator.conversation = conv;
      state.orchestrator.convSessionId = sid;
    }
  } catch {
    // Keep prior turns on transient error.
  } finally {
    state.orchestrator.loading = false;
    if (state.orchestrator.open) renderOrchestratorDock();
  }
}

async function sendOrchestratorPrompt(deliverAs = "followUp") {
  const orch = state.orchestrator;
  const box = ensureOrchestratorBox();
  const text = (box.value() ?? orch.draft ?? "").trim();
  if (!text || orch.sending) return;

  const effectiveCtx = filteredOrchestratorContext(orch.context, orch.contextExcluded);
  orch.sending = true;
  orch.error = null;
  // Expand floating command bar into the docked drawer as soon as a turn runs!
  orch.mode = "drawer";
  box.set("");
  orch.draft = "";
  renderOrchestratorDock();

  try {
    const resp = await fetch("/api/orchestrator/prompt", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        text,
        deliverAs,
        context: effectiveCtx,
        includeContext: Boolean(effectiveCtx),
      }),
    });
    if (!resp.ok) {
      let msg = `Orchestrator request failed (${resp.status}).`;
      try {
        const body = await resp.json();
        if (body?.error) msg = body.error;
      } catch {
        // ignore
      }
      orch.error = msg;
      box.set(text);
      orch.draft = text;
    } else {
      const data = await resp.json();
      if (data?.status) {
        orch.status = data.status;
        orch.lastRunning = Boolean(data.status.running);
        updateOrchestratorButton();
      }
      await loadOrchestratorConversation();
    }
  } catch {
    orch.error = "Could not reach the Switchboard daemon.";
    box.set(text);
    orch.draft = text;
  } finally {
    orch.sending = false;
    renderOrchestratorDock();
  }
}

async function abortOrchestrator() {
  try {
    const resp = await fetch("/api/orchestrator/abort", { method: "POST" });
    if (resp.ok) {
      const data = await resp.json();
      if (data?.status) state.orchestrator.status = data.status;
      updateOrchestratorButton();
      renderOrchestratorDock();
    }
  } catch {
    state.orchestrator.error = "Could not abort orchestrator turn.";
    renderOrchestratorDock();
  }
}

async function resetOrchestrator() {
  try {
    const resp = await fetch("/api/orchestrator/reset", { method: "POST" });
    if (resp.ok) {
      const data = await resp.json();
      state.orchestrator.status = data?.status ?? state.orchestrator.status;
      state.orchestrator.conversation = { turns: [], earlier: null };
      state.orchestrator.convSessionId = null;
      state.orchestrator.error = null;
      updateOrchestratorButton();
      renderOrchestratorDock();
    }
  } catch {
    state.orchestrator.error = "Could not reset orchestrator thread.";
    renderOrchestratorDock();
  }
}

async function switchOrchestratorThread(sessionId) {
  if (!sessionId) return;
  try {
    const resp = await fetch("/api/orchestrator/switch", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ sessionId }),
    });
    if (resp.ok) {
      const data = await resp.json();
      if (data?.status) state.orchestrator.status = data.status;
      state.orchestrator.mode = "drawer";
      updateOrchestratorButton();
      await loadOrchestratorConversation();
    }
  } catch {
    state.orchestrator.error = "Could not switch orchestrator thread.";
    renderOrchestratorDock();
  }
}

function splitContextPrefix(text) {
  const raw = String(text ?? "");
  const m = /^<switchboard_context>\n([\s\S]*?)\n<\/switchboard_context>\s*/.exec(raw);
  if (!m) return { contextText: null, body: raw };
  return { contextText: m[1], body: raw.slice(m[0].length) };
}

function linkifyEntityUris(node) {
  // Replace inline `project:...`, `session:...`, `object:...`, `worktree:...`, `artifact:...`, `workstream:...`
  // text matches with clickable entity buttons.
  const URI_RE = /\b((?:session|project|object|worktree|artifact|workstream):[A-Za-z0-9._:@/-]+)\b/g;
  const walk = (cur) => {
    if (!cur?.childNodes?.length) return;
    let changed = false;
    const rebuilt = [];
    for (const child of [...cur.childNodes]) {
      const isText = child.nodeType === 3 || (typeof child.data === "string" && !child.localName);
      if (isText) {
        const txt = child.data ?? child.nodeValue ?? "";
        URI_RE.lastIndex = 0;
        if (!URI_RE.test(txt)) {
          rebuilt.push(child);
          continue;
        }
        changed = true;
        URI_RE.lastIndex = 0;
        let last = 0;
        let match;
        while ((match = URI_RE.exec(txt)) !== null) {
          if (match.index > last) rebuilt.push(txt.slice(last, match.index));
          const uri = match[1];
          rebuilt.push(
            el(
              "button",
              {
                type: "button",
                class: "orch-entity-link",
                title: `Open ${uri}`,
                onclick: () => openEntityUri(uri),
              },
              uri,
            ),
          );
          last = match.index + uri.length;
        }
        if (last < txt.length) rebuilt.push(txt.slice(last));
      } else {
        if (child.localName !== "button" && child.localName !== "a") {
          walk(child);
        }
        rebuilt.push(child);
      }
    }
    if (changed) fill(cur, ...rebuilt);
  };
  walk(node);
  return node;
}

function renderOrchestratorTurn(turn) {
  if (turn.role === "user") {
    const { contextText, body } = splitContextPrefix(turn.text);
    return el(
      "div",
      { class: "orch-turn" },
      el(
        "div",
        { class: "orch-msg is-user" },
        contextText &&
          el(
            "details",
            { class: "orch-ctx-inline" },
            el("summary", {}, "Context attached"),
            el("pre", {}, contextText),
          ),
        el("div", {}, body),
      ),
    );
  }
  const steps = turn.steps ?? [];
  const textParts = [];
  const tools = [];
  for (const step of steps) {
    if (step.kind === "text" && step.text) textParts.push(step.text);
    else if (step.kind === "tool") tools.push(step);
  }
  if (textParts.length === 0 && tools.length === 0) return null;
  const bodyEl =
    textParts.length > 0
      ? linkifyEntityUris(el("div", {}, renderMarkdown(textParts.join("\n\n"))))
      : null;
  return el(
    "div",
    { class: "orch-turn" },
    el(
      "div",
      { class: "orch-msg is-assistant" },
      tools.length > 0 &&
        el(
          "div",
          { class: "orch-tools" },
          tools.map((t) =>
            el(
              "span",
              {
                class: `orch-tool-pill${t.error ? " is-error" : ""}`,
                title: t.detail ?? t.summary ?? t.name,
              },
              t.name,
            ),
          ),
        ),
      bodyEl,
    ),
  );
}

function renderOrchestratorDock() {
  const orch = state.orchestrator;
  const dock = ensureOrchestratorDockEl();
  const slots = orchestratorDockSlots;
  dock.hidden = !orch.open;
  if (!orch.open) return;
  dock.dataset.orchMode = orch.mode;

  const status = orch.status;
  const running = Boolean(status?.running || orch.sending);
  const threads = status?.threads ?? [];
  const activeSid = status?.sessionId ?? null;
  const partial = activeSid ? state.partials.get(activeSid) : null;
  const chips = orchestratorContextChips(orch.context);
  const modelLabel = shortModelName(status?.model ?? status?.configuredModel) || status?.harness || "omp";

  const headSig = JSON.stringify([
    orch.mode,
    running,
    modelLabel,
    activeSid,
    threads.map((t) => [t.sessionId, t.title]),
  ]);
  if (slots.headSig !== headSig) {
    slots.headSig = headSig;
    fill(
      slots.head,
      el(
        "div",
        { class: "orch-head-title" },
        el("span", { class: `dot sm is-${running ? "working" : "idle"}` }),
        el("span", {}, "Orchestrator"),
        el("span", { class: "grey-pill mono" }, modelLabel),
        running && el("span", { class: "badge ok" }, "running"),
      ),
      el(
        "div",
        { class: "orch-head-actions" },
        orch.mode === "drawer" &&
          threads.length > 1 &&
          el(
            "select",
            {
              class: "orch-thread-select",
              "aria-label": "Orchestrator thread",
              onchange: (e) => void switchOrchestratorThread(e.target.value),
            },
            threads.map((t) =>
              el(
                "option",
                { value: t.sessionId, selected: t.sessionId === activeSid },
                t.title || t.sessionId.slice(0, 12),
              ),
            ),
          ),
        orch.mode === "bar"
          ? el(
              "button",
              {
                type: "button",
                class: "btn",
                title: "Expand docked conversation drawer",
                onclick: () => {
                  orch.mode = "drawer";
                  renderOrchestratorDock();
                  void loadOrchestratorConversation();
                },
              },
              threads.length > 0 ? "Drawer" : "Expand",
            )
          : el(
              "button",
              {
                type: "button",
                class: "btn",
                title: "Collapse to floating command bar",
                onclick: () => {
                  orch.mode = "bar";
                  renderOrchestratorDock();
                },
              },
              "Compact",
            ),
        activeSid &&
          el(
            "button",
            {
              type: "button",
              class: "btn",
              title: "Start a fresh orchestrator thread",
              onclick: () => void resetOrchestrator(),
            },
            "New",
          ),
        running &&
          el(
            "button",
            {
              type: "button",
              class: "btn",
              onclick: () => void abortOrchestrator(),
            },
            "Stop",
          ),
        el(
          "button",
          {
            type: "button",
            class: "btn",
            title: "Close (Esc)",
            onclick: () => closeOrchestrator(),
          },
          "×",
        ),
      ),
    );
  }

  const ctxSig = JSON.stringify([chips, [...orch.contextExcluded].sort()]);
  if (slots.ctxSig !== ctxSig) {
    slots.ctxSig = ctxSig;
    fill(
      slots.ctx,
      chips.length === 0
        ? el("span", { class: "muted" }, "No point context")
        : chips.map((c) => {
            const excluded = orch.contextExcluded.has(c.id);
            return el(
              "button",
              {
                type: "button",
                class: `orch-chip${excluded ? " is-excluded" : ""}`,
                "data-context-chip": c.id,
                title: excluded ? "Click to include in prompt" : "Click to exclude from prompt",
                onclick: () => {
                  if (orch.contextExcluded.has(c.id)) orch.contextExcluded.delete(c.id);
                  else orch.contextExcluded.add(c.id);
                  renderOrchestratorDock();
                },
              },
              el("span", { class: "orch-chip-kind" }, `${c.kind}:`),
              el("span", {}, c.label),
            );
          }),
      el(
        "button",
        {
          type: "button",
          class: "btn",
          title: "Refresh point & screen context",
          onclick: () => {
            orch.context = captureUiContext();
            orch.contextExcluded.clear();
            renderOrchestratorDock();
          },
        },
        "↻",
      ),
    );
  }

  const perms = status?.permissions ?? [];
  slots.perms.hidden = perms.length === 0;
  const permsSig = JSON.stringify(perms);
  if (slots.permsSig !== permsSig) {
    slots.permsSig = permsSig;
    fill(
      slots.perms,
      perms.map((p) =>
        el(
          "div",
          {},
          el("strong", {}, p.title),
          el(
            "div",
            { class: "chips" },
            (p.options ?? []).map((opt) =>
              el(
                "button",
                {
                  type: "button",
                  class: "btn primary",
                  onclick: () =>
                    void daemonAction({
                      type: "resolvePermission",
                      session: p.session,
                      requestId: p.requestId,
                      optionId: opt.optionId,
                    }),
                },
                opt.name,
              ),
            ),
          ),
        ),
      ),
    );
  }

  const turns = orch.conversation?.turns ?? [];
  const showTurns = orch.mode === "drawer";
  slots.turns.hidden = !showTurns;
  if (showTurns) {
    const turnsSig = JSON.stringify([orch.loading, running, turns, partial]);
    if (slots.turnsSig !== turnsSig) {
      slots.turnsSig = turnsSig;
      fill(
        slots.turns,
        turns.length === 0 && !partial
          ? el(
              "p",
              { class: "orch-empty" },
              orch.loading
                ? "Loading conversation…"
                : running
                  ? "Running orchestrator request…"
                  : "Ask the orchestrator to update summaries, edit diagrams, change project statuses, add suggestions, or coordinate sessions.",
            )
          : turns.map(renderOrchestratorTurn),
        partial &&
          el(
            "div",
            { class: "orch-msg is-assistant is-partial" },
            linkifyEntityUris(el("div", {}, renderMarkdown(partial))),
          ),
      );
      if (typeof slots.turns.scrollHeight === "number") {
        slots.turns.scrollTop = slots.turns.scrollHeight;
      }
    }
  }

  const unavailableText =
    status && status.available === false ? status.unavailableReason || "Orchestrator harness unavailable." : null;
  const msgSig = JSON.stringify([unavailableText, orch.error]);
  slots.composerMsg.hidden = !unavailableText && !orch.error;
  if (slots.msgSig !== msgSig) {
    slots.msgSig = msgSig;
    fill(
      slots.composerMsg,
      unavailableText && el("p", { class: "orch-error" }, unavailableText),
      orch.error && el("p", { class: "orch-error", role: "alert" }, orch.error),
    );
  }

  slots.sendBtn.disabled = Boolean(orch.sending || (status && status.available === false));
  slots.sendBtn.textContent = orch.sending ? "Sending…" : running ? "Steer" : "Send";
}

async function bootstrap() {
  await signInFromHash();
  adoptLocationHash();
  render();
  if (state.view === "home") homeBox.focus();
  const [, graphStatus] = await Promise.all([loadConfig(), loadGraph()]);
  // Closed sessions are searched from home too.
  if (graphStatus === "ok" && state.view === "home" && !state.history) void loadHistory();
  if (graphStatus === "unauth") {
    closeEventStream();
    return;
  }
  if (graphStatus === "ok") {
    connectEvents();
  } else {
    scheduleSseReconnect();
  }
}

const clockTimer = setInterval(() => {
  const minute = Math.floor(Date.now() / 60000);
  if (minute === state.clockMinute) return;
  state.clockMinute = minute;
  if (state.graph) renderRail();
}, 60000);
if (typeof clockTimer?.unref === "function") clockTimer.unref();

void bootstrap();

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
  resumableViaAcp: "ACP resumable",
  externalLiveTui: "external TUI",
  readOnly: "read-only",
};

const COMMAND_TITLES = {
  "nav.down": "Next item",
  "nav.up": "Previous item",
  "nav.left": "Collapse / parent",
  "nav.right": "Expand / open",
  "nav.top": "First item",
  "nav.bottom": "Last item",
  "entity.open": "Open in active slot",
  "entity.openExternal": "Open URL / editor via daemon",
  "section.toggle": "Fold / unfold section",
  "mode.insert": "Reply in composer",
  "mode.steer": "Steer active turn",
  "hover.toggle": "Detail card at point",
  "mark.toggle": "Mark / unmark session",
  "mark.clear": "Clear marks",
  "picker.all": "Jump to anything",
  "picker.sessions": "Jump to session",
  "picker.objects": "Jump to PR / issue / Slack",
  "slot.alternate": "Last viewed item",
  "slot.split": "Toggle 2-slot split",
  "slot.single": "Single-slot workspace",
  "slot.focusLeft": "Focus slot 1",
  "slot.focusRight": "Focus slot 2",
  "slot.focusRail": "Focus triage rail",
  "slot.focusMain": "Focus active slot",
  "view.board": "Workstream board",
  "view.topology": "Topology map",
  "group.consolidate": "Consolidate overlapping sessions",
  "group.pin": "Pin PR or URL to session",
  "group.muteOverlap": "Mute session overlap",
  "acp.spawn": "New ACP session",
  "acp.fork": "Fork session via ACP",
  "acp.resume": "Resume session via ACP",
  "acp.abort": "Stop active turn",
  "help.toggle": "Keyboard shortcuts",
};

const DEFAULT_KEYMAP = {
  preset: "hjkl",
  normal: {
    h: "nav.left", j: "nav.down", k: "nav.up", l: "nav.right",
    gg: "nav.top", G: "nav.bottom", Enter: "entity.open", Tab: "section.toggle",
    i: "mode.insert", I: "mode.steer", K: "hover.toggle",
    o: "entity.openExternal", gx: "entity.openExternal",
    m: "mark.toggle", u: "mark.clear", "/": "picker.sessions", "?": "help.toggle",
    " ": "mode.leader",
  },
  leader: {
    " ": "picker.all", s: "picker.sessions", p: "picker.objects", Tab: "slot.alternate",
    "g c": "group.consolidate", "g l": "group.pin", "g m": "group.muteOverlap",
    "a n": "acp.spawn", "a f": "acp.fork", "a r": "acp.resume", "a x": "acp.abort",
    "w v": "slot.split", "w o": "slot.single", "w b": "view.board", "w g": "view.topology",
    "w h": "slot.focusLeft", "w j": "slot.focusMain", "w k": "slot.focusRail", "w l": "slot.focusRight",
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
  split: false,
  activeSlot: 0,
  slots: [
    { target: null, tab: "chat" },
    { target: null, tab: "chat" },
  ],
  lastTarget: null,
  pointKey: null,
  railItems: [],
  folded: new Set(["sec:history"]),
  marked: new Set(),
  filterText: "",
  links: new Map(), // sessionId -> LinkView
  acp: { sessions: [], permissions: [] },
  partials: new Map(), // sessionId -> string
  entities: new Map(), // uri -> Entity record
  hoverPinned: false,
  hoverUri: null,
  pickerItems: [],
  pickerIndex: 0,
};

const slotChats = [null, null];
const partialNodes = [
  document.createElement("div"),
  document.createElement("div"),
];
partialNodes[0].className = "turn assistant partial";
partialNodes[1].className = "turn assistant partial";
const unfoldedTools = new Set();
const fullEntries = new Map(); // `${scope}:${sessionId}:${entryId}` -> string
const drafts = new Map();
const deliveryModes = new Map(); // sessionId -> "followUp" | "steer"
const attempts = new Map(); // sessionId -> { text, id }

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
 * are flattened, and what is absent is left out. `replaceChildren` by itself
 * writes `undefined`, `null` and `false` into the page. */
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

// --- Daemon Actions ---

async function daemonAction(payload) {
  try {
    const response = await fetch("/api/actions", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(payload),
    });
    const data = await response.json().catch(() => ({}));
    if (!response.ok) {
      notifyError(data.error ?? `Action failed (${response.status})`);
      return { ok: false, error: data.error };
    }
    return { ok: true, data };
  } catch {
    notifyError("Switchboard daemon did not answer.");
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

/** Linkifies https/slack URLs, owner/repo#N shorthand, and /abs/path:line in text. */
function linkifyText(text) {
  if (!text) return [""];
  const pattern = /(https:\/\/[^\s<>()"'`]+|slack:\/\/[^\s<>()"'`]+|\b[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+#\d+\b|\/[A-Za-z0-9_./-]+(?::\d+)?)/g;
  const out = [];
  let last = 0;
  let match;
  while ((match = pattern.exec(text)) !== null) {
    if (match.index > last) out.push(text.slice(last, match.index));
    let token = match[0];
    let trailing = "";
    while (/[.,;:!?)\]]$/.test(token)) {
      trailing = token.slice(-1) + trailing;
      token = token.slice(0, -1);
    }
    if (token.startsWith("https://") || token.startsWith("slack://")) {
      out.push(externalLink(token, token));
    } else if (token.startsWith("/")) {
      const colon = token.lastIndexOf(":");
      const hasLine = colon > 0 && /^\d+$/.test(token.slice(colon + 1));
      const filePath = hasLine ? token.slice(0, colon) : token;
      const lineNum = hasLine ? Number.parseInt(token.slice(colon + 1), 10) : null;
      if (filePath.includes("/") && filePath.length > 3) {
        out.push(
          el(
            "button",
            {
              type: "button",
              class: "inline-link mono",
              title: "Open in editor via daemon",
              onclick: (e) => {
                e.stopPropagation();
                openEditorPath(filePath, lineNum);
              },
            },
            token,
          ),
        );
      } else {
        out.push(token);
      }
    } else if (token.includes("#")) {
      const lower = token.toLowerCase();
      const known = state.graph?.objects.find((o) => o.url?.toLowerCase().endsWith(lower.replace("#", "/pull/")) || o.url?.toLowerCase().endsWith(lower.replace("#", "/issues/")) || o.label.toLowerCase().startsWith(lower));
      const ghUrl = `https://github.com/${token.replace("#", "/issues/")}`;
      out.push(
        el(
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
          token,
        ),
      );
    } else {
      out.push(token);
    }
    if (trailing) out.push(trailing);
    last = pattern.lastIndex;
  }
  if (last < text.length) out.push(text.slice(last));
  return out;
}

// --- Entity Index ---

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
    const key = `overlap:${ov.sessions[0]}:${ov.sessions[1]}`;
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

// --- Selection & Slots ---

function defaultTarget() {
  const first = state.graph?.sessions[0];
  return first ? { type: "session", id: first.id, scope: "live" } : null;
}

function slotTarget(slotIdx) {
  return state.slots[slotIdx]?.target ?? (slotIdx === 0 ? defaultTarget() : null);
}

function openTarget(target, inSlot = state.activeSlot) {
  if (!target) return;
  const prev = slotTarget(inSlot);
  if (prev && (prev.type !== target.type || prev.id !== target.id || prev.scope !== target.scope)) {
    state.lastTarget = prev;
  }
  state.slots[inSlot].target = target;
  if (inSlot === 0) {
    const hash = `#${target.type}=${target.id}${target.scope === "history" ? "&history" : ""}`;
    if (location.hash !== hash) history.replaceState(null, "", hash);
  }
  if (state.view !== "workspace") state.view = "workspace";
  render();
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
    picker: "PICKER",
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
  $("btn-split").setAttribute("aria-pressed", String(state.split));
}

// --- Keyed Triage & Workstream Rail ---

function matchesFilter(session, objectsById) {
  const q = state.filterText.trim().toLowerCase();
  if (!q) return true;
  const tokens = q.split(/\s+/);
  const hay = [
    session.title,
    session.id,
    session.harness,
    session.repository ?? "",
    session.folder,
    session.branch ?? "",
    session.summary?.text ?? "",
    ...session.objects.map((e) => objectsById.get(e.object)?.label ?? ""),
  ]
    .join(" ")
    .toLowerCase();
  return tokens.every((t) => hay.includes(t));
}

function buildRailModel() {
  const graph = state.graph;
  if (!graph) return [];
  const objectsById = new Map(graph.objects.map((o) => [o.id, o]));
  const sessionsById = new Map(graph.sessions.map((s) => [s.id, s]));
  const items = [];

  // 1. Needs You (pending ACP permissions + waitingOnUser sessions)
  const perms = currentPermissions();
  const waitingSessions = graph.sessions.filter(
    (s) => s.activity === "waitingOnUser" && matchesFilter(s, objectsById),
  );
  if (perms.length > 0 || waitingSessions.length > 0) {
    const secKey = "sec:needs";
    const folded = state.folded.has(secKey);
    items.push({
      key: secKey,
      kind: "section",
      title: "Needs You",
      count: perms.length + waitingSessions.length,
      folded,
    });
    if (!folded) {
      for (const perm of perms) {
        items.push({
          key: `perm:${perm.requestId}`,
          uri: `perm:${perm.requestId}`,
          kind: "perm",
          perm,
          session: sessionsById.get(perm.session),
        });
      }
      for (const s of waitingSessions) {
        if (!perms.some((p) => p.session === s.id)) {
          items.push({
            key: `needs:${s.id}`,
            uri: `session:${s.id}`,
            kind: "session",
            scope: "live",
            indent: false,
            session: s,
            objectsById,
          });
        }
      }
    }
  }

  // 2. Overlaps (calm, non-forcing collision indicators)
  const overlaps = graph.overlaps ?? [];
  if (overlaps.length > 0) {
    const secKey = "sec:overlaps";
    const folded = state.folded.has(secKey);
    items.push({
      key: secKey,
      kind: "section",
      title: "Overlaps",
      count: overlaps.length,
      folded,
    });
    if (!folded) {
      for (const ov of overlaps) {
        const uri = `overlap:${ov.sessions[0]}:${ov.sessions[1]}`;
        items.push({
          key: uri,
          uri,
          kind: "overlap",
          overlap: ov,
          sessionsById,
        });
      }
    }
  }

  // 3. Workstreams
  const groupedIds = new Set();
  const workstreams = graph.workstreams ?? [];
  if (workstreams.length > 0) {
    const secKey = "sec:workstreams";
    const folded = state.folded.has(secKey);
    items.push({
      key: secKey,
      kind: "section",
      title: "Workstreams",
      count: workstreams.length,
      folded,
    });
    for (const ws of workstreams) {
      const members = ws.sessions
        .map((id) => sessionsById.get(id))
        .filter((s) => s && matchesFilter(s, objectsById));
      for (const sid of ws.sessions) groupedIds.add(sid);
      if (folded || members.length === 0) continue;
      const wsKey = `ws:${ws.id}`;
      const wsFolded = state.folded.has(wsKey);
      items.push({
        key: wsKey,
        uri: `workstream:${ws.id}`,
        kind: "workstream",
        ws,
        folded: wsFolded,
        objectsById,
      });
      if (!wsFolded) {
        for (const s of members) {
          items.push({
            key: `live:${s.id}`,
            uri: `session:${s.id}`,
            kind: "session",
            scope: "live",
            indent: true,
            session: s,
            objectsById,
          });
        }
      }
    }
  }

  // 4. Ungrouped live sessions
  const ungrouped = graph.sessions.filter(
    (s) => !groupedIds.has(s.id) && matchesFilter(s, objectsById),
  );
  if (ungrouped.length > 0 || (workstreams.length === 0 && graph.sessions.length === 0)) {
    const secKey = "sec:sessions";
    const folded = state.folded.has(secKey);
    items.push({
      key: secKey,
      kind: "section",
      title: workstreams.length > 0 ? "Individual Sessions" : "Open Sessions",
      count: ungrouped.length,
      folded,
    });
    if (!folded) {
      for (const s of ungrouped) {
        items.push({
          key: `live:${s.id}`,
          uri: `session:${s.id}`,
          kind: "session",
          scope: "live",
          indent: false,
          session: s,
          objectsById,
        });
      }
    }
  }

  // 5. History (lazy-loaded 7-day closed sessions)
  if (graph.historyCount > 0) {
    const secKey = "sec:history";
    const folded = state.folded.has(secKey);
    items.push({
      key: secKey,
      kind: "section",
      title: `Recent (${graph.historyDays}d)`,
      count: graph.historyCount,
      folded,
    });
    if (!folded && state.history) {
      const histObjects = new Map(state.history.objects.map((o) => [o.id, o]));
      for (const s of state.history.sessions) {
        if (!matchesFilter(s, histObjects)) continue;
        items.push({
          key: `hist:${s.id}`,
          uri: `history:${s.id}`,
          kind: "session",
          scope: "history",
          indent: false,
          session: s,
          objectsById: histObjects,
        });
      }
    }
  }

  return items;
}

function renderRail() {
  const container = $("rail-list");
  const items = buildRailModel();
  state.railItems = items;
  if (items.length > 0 && !items.some((it) => it.key === state.pointKey)) {
    const active = slotTarget(state.activeSlot);
    const match = active && items.find((it) => it.kind === "session" && it.session.id === active.id);
    state.pointKey = match ? match.key : items[0].key;
  }

  const existing = new Map();
  for (const child of [...container.children]) {
    if (child.dataset.key) existing.set(child.dataset.key, child);
  }

  const active0 = slotTarget(0);
  const active1 = state.split ? slotTarget(1) : null;
  const nextNodes = items.map((item) => {
    const node = existing.get(item.key) ?? document.createElement("div");
    patchRailNode(node, item, active0, active1);
    return node;
  });

  // Keyed reconciliation: reuse existing nodes in order without tearing down unchanged DOM.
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

function patchRailNode(node, item, active0, active1) {
  node.dataset.key = item.key;
  if (item.uri) node.dataset.entity = item.uri;
  else delete node.dataset.entity;

  const isPoint = state.pointKey === item.key;
  if (item.kind === "section") {
    node.className = `rail-section-head${isPoint ? " is-point" : ""}`;
    const sig = `${item.title}:${item.count}:${item.folded}`;
    if (node.dataset.sig !== sig) {
      node.dataset.sig = sig;
      node.replaceChildren(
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
      node.replaceChildren(
        el(
          "div",
          { class: "rail-row" },
          el("span", { class: "dot is-waitingOnUser" }),
          el("span", { class: "rail-title" }, perm.title),
        ),
        el(
          "div",
          { class: "rail-sub" },
          item.session ? item.session.title : perm.session,
        ),
        el(
          "div",
          { class: "chips" },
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

  if (item.kind === "overlap") {
    node.className = `rail-item${isPoint ? " is-point" : ""}`;
    const ov = item.overlap;
    const sA = item.sessionsById.get(ov.sessions[0]);
    const sB = item.sessionsById.get(ov.sessions[1]);
    const why = ov.details.map(overlapLabel).join(", ");
    const sig = `${ov.sessions.join("+")}:${ov.severity}:${why}`;
    if (node.dataset.sig !== sig) {
      node.dataset.sig = sig;
      node.replaceChildren(
        el(
          "div",
          { class: "rail-row" },
          el("span", { class: `badge ${ov.severity === "high" ? "bad" : "warn"}` }, ov.severity),
          el("span", { class: "rail-title" }, `${sA?.title ?? ov.sessions[0]} ↔ ${sB?.title ?? ov.sessions[1]}`),
        ),
        el("div", { class: "rail-sub" }, why),
        el(
          "div",
          { class: "chips" },
          el(
            "button",
            {
              type: "button",
              class: "btn",
              onclick: (e) => {
                e.stopPropagation();
                openConsolidateSheet(ov.sessions);
              },
            },
            "Consolidate…",
          ),
          el(
            "button",
            {
              type: "button",
              class: "btn",
              onclick: (e) => {
                e.stopPropagation();
                void daemonAction({ type: "muteOverlap", sessions: ov.sessions });
              },
            },
            "Mute",
          ),
        ),
      );
      node.onclick = () => {
        state.pointKey = item.key;
        state.split = true;
        state.slots[0].target = { type: "session", id: ov.sessions[0], scope: "live" };
        state.slots[1].target = { type: "session", id: ov.sessions[1], scope: "live" };
        state.view = "workspace";
        render();
      };
    }
    return;
  }

  if (item.kind === "workstream") {
    const ws = item.ws;
    node.className = `rail-item${isPoint ? " is-point" : ""}`;
    const sig = `${ws.name}:${ws.summary ?? ""}:${ws.sessions.length}:${ws.overlaps}:${item.folded}`;
    if (node.dataset.sig !== sig) {
      node.dataset.sig = sig;
      fill(
        node,
        el(
          "div",
          { class: "rail-row" },
          el("span", {}, item.folded ? "▸" : "▾"),
          el("span", { class: "rail-title" }, ws.name),
          ws.overlaps > 0 && el("span", { class: "badge warn" }, plural(ws.overlaps, "overlap")),
          el("span", { class: "badge" }, String(ws.sessions.length)),
        ),
        ws.summary && el("div", { class: "rail-summary" }, ws.summary),
      );
      node.onclick = () => {
        state.pointKey = item.key;
        toggleSectionFold(item.key);
      };
    }
    return;
  }

  if (item.kind === "session") {
    const s = item.session;
    const isActive =
      (active0?.type === "session" && active0.id === s.id && active0.scope === item.scope) ||
      (active1?.type === "session" && active1.id === s.id && active1.scope === item.scope);
    const marked = state.marked.has(s.id);
    node.className = [
      "rail-item",
      item.indent && "indent",
      isActive && "is-active",
      isPoint && "is-point",
      s.supersededBy && "is-superseded",
    ]
      .filter(Boolean)
      .join(" ");

    const prEdge = s.objects.find((e) => {
      const obj = item.objectsById.get(e.object);
      return obj && (obj.kind === "pullRequest" || obj.kind === "issueOrPullRequest");
    });
    const prObj = prEdge ? item.objectsById.get(prEdge.object) : null;
    const dirtyCount = s.worktree?.dirtyCount ?? 0;
    const linkInfo = state.links.get(s.id);
    const sig = JSON.stringify([
      s.title,
      s.activity,
      s.harness,
      s.branch,
      dirtyCount,
      s.modified,
      s.summary?.text,
      s.supersededBy,
      marked,
      prObj?.label,
      prObj?.ciState,
      linkInfo?.activeTool,
    ]);
    if (node.dataset.sig !== sig) {
      node.dataset.sig = sig;
      const metaBits = [
        s.branch ?? s.folder,
        dirtyCount > 0 && `${dirtyCount} dirty`,
        linkInfo?.activeTool && `tool:${linkInfo.activeTool}`,
        ago(s.modified),
      ].filter(Boolean);
      node.replaceChildren(
        el(
          "div",
          { class: "rail-row" },
          el("span", { class: `dot is-${s.activity}`, title: ACTIVITY[s.activity] }),
          el("span", { class: "rail-title" }, s.title),
          marked && el("span", { class: "badge mark" }, "m"),
          el("span", { class: "badge harness" }, s.harness),
        ),
        el(
          "div",
          { class: "rail-row rail-sub" },
          el("span", { class: "rail-sub" }, metaBits.join(" · ")),
          prObj &&
            el(
              "span",
              { class: `badge ${prObj.ciState === "failure" ? "bad" : prObj.ciState === "success" ? "ok" : ""}` },
              prObj.label.slice(0, 18),
            ),
        ),
      );
      node.onclick = (e) => {
        state.pointKey = item.key;
        const targetSlot = e.shiftKey && state.split ? 1 : state.activeSlot;
        openTarget({ type: "session", id: s.id, scope: item.scope }, targetSlot);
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
      title: `${KIND[object.kind] ?? object.kind}: ${object.label} (click to inspect, Shift+click to open externally)`,
      onclick: (e) => {
        e.stopPropagation();
        if (e.shiftKey || e.metaKey) {
          const url = edge?.deepUrl ?? object.url;
          if (url) openExternalUrl(url);
        } else {
          openTarget({ type: "object", id: object.id, scope });
        }
      },
    },
    el("span", { class: `dot ${ciClass}` }),
    el("span", { class: "label" }, object.label),
    edge?.kind && el("span", { class: `tag ${edge.kind}` }, LINKS[edge.kind]?.tag ?? edge.kind),
    reviewBadge &&
      el(
        "span",
        { class: `tag ${reviewBadge === "changes" ? "bad" : "ok"}` },
        reviewBadge,
      ),
    object.unresolvedThreads > 0 &&
      el("span", { class: "tag warn" }, `${object.unresolvedThreads} threads`),
  );
}

// --- Slot Workspace Rendering ---

function renderWorkspace() {
  const slotsEl = $("slots");
  const boardEl = $("board-view");
  const topoEl = $("topology-view");

  slotsEl.hidden = state.view !== "workspace";
  boardEl.hidden = state.view !== "board";
  topoEl.hidden = state.view !== "topology";

  if (state.view === "board") {
    renderBoard(boardEl);
    return;
  }
  if (state.view === "topology") {
    void loadGraphDrawing();
    return;
  }

  slotsEl.classList.toggle("is-split", state.split);
  const slot0 = $("slot-0");
  const slot1 = $("slot-1");
  slot1.hidden = !state.split;
  slot0.classList.toggle("is-focused", state.activeSlot === 0);
  slot1.classList.toggle("is-focused", state.activeSlot === 1);

  renderSlot(0, slot0);
  if (state.split) renderSlot(1, slot1);
}

function canReplyDirectly(session) {
  if (!session) return false;
  if (session.controlMode === "acpHosted" || session.controlMode === "resumableViaAcp") return true;
  if (state.links.has(session.id)) return true;
  return false;
}

function renderSlot(slotIdx, container) {
  container.onclick = () => {
    if (state.activeSlot !== slotIdx) {
      state.activeSlot = slotIdx;
      $("slot-0").classList.toggle("is-focused", slotIdx === 0);
      $("slot-1").classList.toggle("is-focused", slotIdx === 1);
    }
  };
  const target = slotTarget(slotIdx);
  const slotState = state.slots[slotIdx];
  if (!target) {
    container.dataset.kind = "";
    container.dataset.rendered = "empty";
    container.replaceChildren(
      el("div", { class: "slot-body" }, el("p", { class: "muted" }, "No open sessions.")),
    );
    return;
  }

  const data = scopeData(target.scope);
  if (!data) {
    if (target.scope === "history" && !state.historyLoading) void loadHistory();
    container.dataset.kind = "";
    container.replaceChildren(
      el("div", { class: "slot-body" }, el("p", { class: "muted" }, "Loading…")),
    );
    return;
  }

  if (target.type === "object") {
    renderObjectInSlot(slotIdx, container, target);
    return;
  }

  const session = data.sessions.find((s) => s.id === target.id);
  if (!session) {
    container.dataset.kind = "";
    container.replaceChildren(
      el("div", { class: "slot-body" }, el("p", { class: "muted" }, "This session is no longer listed.")),
    );
    return;
  }

  // Ensure skeleton exists so composer & scroll positions stay stable across refreshes!
  let head = container.querySelector(":scope > .slot-head");
  let permHost = container.querySelector(":scope > .slot-perms");
  let body = container.querySelector(":scope > .slot-body");
  let composer = container.querySelector(":scope > .composer");
  if (!head || !body || !composer || container.dataset.kind !== "session") {
    container.dataset.kind = "session";
    head = el("div", { class: "slot-head" });
    permHost = el("div", { class: "slot-perms" });
    body = el("div", { class: "slot-body" });
    composer = buildComposerNode(slotIdx);
    container.replaceChildren(head, permHost, body, composer);
  }

  patchSessionHead(slotIdx, head, session, target.scope, data);
  patchSessionPermissions(permHost, session);
  patchComposerNode(slotIdx, composer, session, target.scope);

  const key = `${target.scope}:${session.id}`;
  if (slotState.tab === "details") {
    slotChats[slotIdx] = null;
    body.dataset.mode = `details:${key}`;
    fill(body, sessionDetailsNodes(session, target.scope, data));
    return;
  }

  if (slotChats[slotIdx]?.key !== key) {
    slotChats[slotIdx] = {
      key,
      turns: null,
      earlier: null,
      seen: null,
      failed: null,
      drawn: null,
      loading: false,
    };
  }
  const chat = slotChats[slotIdx];
  if (body.dataset.mode !== `chat:${key}`) {
    // A body that does not show this conversation yet: a new one, after an
    // object was shown in the slot, or one that showed the details. What
    // was drawn went with the old body, so it is drawn again.
    body.dataset.mode = `chat:${key}`;
    chat.drawn = null;
    if (!chat.turns) body.replaceChildren(el("p", { class: "muted" }, "Loading conversation…"));
  }
  if (chat.turns) {
    drawSlotChat(slotIdx, body, session, target.scope, false);
    drawSlotPartial(slotIdx, body, session);
  }
  void refreshSlotChat(slotIdx, target, session);
}

/** The body that shows `chat` in the slot now. A slot is rebuilt while a
 * request for its conversation is out. */
function chatBody(slotIdx, chat) {
  const body = $(`slot-${slotIdx}`).querySelector(":scope > .slot-body");
  return body?.dataset.mode === `chat:${chat.key}` ? body : null;
}

function patchSessionHead(slotIdx, head, session, scope, data) {
  const objectsById = new Map(data.objects.map((o) => [o.id, o]));
  const shownEdges = session.objects.filter((e) => e.kind !== "mentioned").slice(0, 6);
  const sessionOverlaps = (state.graph?.overlaps ?? []).filter((ov) =>
    ov.sessions.includes(session.id),
  );
  const wt = session.worktree;
  const wtInfo = [
    session.repository ?? session.folder,
    session.branch && `on ${session.branch}`,
    wt && (wt.ahead > 0 || wt.behind > 0) && `+${wt.ahead}/-${wt.behind}`,
    wt && wt.dirtyCount > 0 && `${wt.dirtyCount} dirty`,
    session.tty && `tty ${session.tty}`,
    ago(session.modified),
  ]
    .filter(Boolean)
    .join(" · ");

  const sig = JSON.stringify([
    session.id,
    session.title,
    session.activity,
    session.controlMode,
    wtInfo,
    session.summary?.text,
    session.supersededBy,
    state.slots[slotIdx].tab,
    shownEdges,
    sessionOverlaps.length,
    data.objects.filter((o) => shownEdges.some((e) => e.object === o.id)),
  ]);
  if (head.dataset.sig === sig) return;
  head.dataset.sig = sig;

  // Deep-link anchors from linked objects (failing checks, unresolved review comments, Slack replies)
  const deepAnchors = [];
  for (const edge of shownEdges) {
    const obj = objectsById.get(edge.object);
    for (const anchor of [...(edge.anchorDetails ?? []), ...(obj?.anchors ?? [])].slice(0, 3)) {
      if (!deepAnchors.some((a) => a.url === anchor.url)) deepAnchors.push(anchor);
    }
  }

  head.replaceChildren(
    // Line 1: Title, harness, control mode, metadata, and workspace actions
    el(
      "div",
      { class: "slot-head-top" },
      el("span", { class: `dot is-${session.activity}`, title: ACTIVITY[session.activity] }),
      el("h2", { "data-entity": `${scope === "history" ? "history" : "session"}:${session.id}` }, session.title),
      el("span", { class: "badge harness" }, session.harness),
      el("span", { class: "badge" }, CONTROL_LABELS[session.controlMode] ?? session.controlMode),
      session.supersededBy &&
        el("span", { class: "badge warn" }, `superseded → ${session.supersededBy.slice(0, 12)}`),
      sessionOverlaps.length > 0 &&
        el(
          "button",
          {
            type: "button",
            class: "btn warn",
            onclick: () => openConsolidateSheet(sessionOverlaps[0].sessions),
          },
          `Overlap (${sessionOverlaps.length}) · Consolidate`,
        ),
      session.controlMode === "externalLiveTui" &&
        ["omp", "agy", "gemini", "claude"].includes(session.harness) &&
        el(
          "button",
          {
            type: "button",
            class: "btn",
            title: "Fork into an ACP session Switchboard can drive directly",
            onclick: async () => {
              const res = await daemonAction({ type: "acpFork", session: session.id });
              if (res.ok && res.data?.sessionId) {
                openTarget({ type: "session", id: res.data.sessionId, scope: "live" }, slotIdx);
              }
            },
          },
          "Fork via ACP",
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
      el(
        "button",
        {
          type: "button",
          class: "btn",
          "aria-pressed": String(state.slots[slotIdx].tab === "details"),
          onclick: () => {
            state.slots[slotIdx].tab = state.slots[slotIdx].tab === "details" ? "chat" : "details";
            head.dataset.sig = "";
            renderWorkspace();
          },
        },
        state.slots[slotIdx].tab === "details" ? "Conversation" : "Details",
      ),
    ),
    // Line 2: Always-visible Session Summary + Worktree status
    session.summary
      ? el("p", { class: "slot-summary" }, session.summary.text)
      : el("div", { class: "slot-meta" }, wtInfo),
    // Line 3: Worktree context + 1-click Object & Deep-Anchor Pills
    el(
      "div",
      { class: "chips" },
      session.summary && el("span", { class: "slot-meta" }, wtInfo),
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
          el("span", { class: `dot ${anchor.kind === "checkRun" ? "ci-failure" : "open"}` }),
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
  permHost.replaceChildren(
    ...perms.map((perm) =>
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

async function refreshSlotChat(slotIdx, target, session) {
  const current = slotChats[slotIdx];
  if (!current || current.loading || current.seen === session.modified) return;
  current.loading = true;
  const response = await fetch(
    `/api/sessions/${encodeURIComponent(session.id)}/conversation?scope=${target.scope}`,
  );
  const page = response.ok ? await response.json() : null;
  current.loading = false;
  if (slotChats[slotIdx] !== current) return;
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
  const body = chatBody(slotIdx, current);
  if (!body) return;
  drawSlotChat(slotIdx, body, session, target.scope, false);
  drawSlotPartial(slotIdx, body, session);
}

async function loadEarlierTurns(slotIdx, target, session) {
  const current = slotChats[slotIdx];
  if (!current?.earlier || current.loading) return;
  current.loading = true;
  const response = await fetch(
    `/api/sessions/${encodeURIComponent(session.id)}/conversation?scope=${target.scope}&before=${encodeURIComponent(current.earlier)}`,
  );
  const page = response.ok ? await response.json() : null;
  current.loading = false;
  if (slotChats[slotIdx] !== current) return;
  if (page) {
    current.turns = [...page.turns, ...current.turns];
    current.earlier = page.earlier;
  }
  const body = chatBody(slotIdx, current);
  if (body) drawSlotChat(slotIdx, body, session, target.scope, true);
}

function drawSlotChat(slotIdx, body, session, scope, grewAbove) {
  const current = slotChats[slotIdx];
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

  body.replaceChildren(
    ...[
      current.earlier &&
        el(
          "button",
          {
            type: "button",
            class: "btn",
            onclick: () => void loadEarlierTurns(slotIdx, { scope }, session),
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
            const shown = chatBody(slotIdx, current);
            current.drawn = null;
            if (shown) drawSlotChat(slotIdx, shown, session, scope, false);
          },
        ),
      ),
      linkInfo?.queued?.length > 0 &&
        el(
          "div",
          { class: "turn user" },
          el("div", { class: "who" }, "Queued follow-up"),
          linkInfo.queued.map((q) => el("div", { class: "text" }, q)),
        ),
      current.failed &&
        el("p", { class: "muted" }, `Could not read conversation (${current.failed}).`),
    ]
      .flat(3)
      .filter(Boolean),
    partialNodes[slotIdx],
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
      el("div", { class: "text" }, ...linkifyText(text)),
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
        // A turn is named by its first entry, which is the entry of this
        // text only when the turn is this text alone. In a longer turn the
        // button loaded another message, in place of every text of the turn.
        const alone = turn.steps.length === 1 && turn.earlierSteps === 0;
        const full = alone ? loadedFull : undefined;
        return [
          el("div", { class: "text" }, ...linkifyText(full ?? step.text)),
          step.truncated &&
            !full &&
            (alone
              ? expandBtn()
              : el("p", { class: "muted" }, "Cut short here. The session holds the rest.")),
        ];
      }
      const key = `${session.id}:${turn.id}:${turn.earlierSteps + index}`;
      return renderToolStep(step, key, running);
    }),
    turn.stopReason && el("p", { class: "muted" }, `Turn stopped: ${turn.stopReason}.`),
  );
}

function renderToolStep(tool, key, running) {
  return el(
    "details",
    {
      class: `tool${tool.failed ? " failed" : ""}`,
      open: unfoldedTools.has(key),
      ontoggle: (e) => {
        if (e.currentTarget.open) unfoldedTools.add(key);
        else unfoldedTools.delete(key);
      },
    },
    el(
      "summary",
      {},
      el("span", { class: "tool-name" }, tool.name),
      el("span", {}, (tool.intent ?? tool.detail).split("\n", 1)[0]),
      tool.failed && el("span", { class: "tag bad" }, "failed"),
      tool.result === null && running && el("span", { class: "tag warn" }, "running"),
    ),
    el("pre", {}, ...linkifyText(tool.detail)),
    tool.result !== null && el("pre", {}, ...linkifyText(tool.result || "(no output)")),
  );
}

function drawSlotPartial(slotIdx, body, session) {
  const node = partialNodes[slotIdx];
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
        ? el("div", { class: "text" }, text)
        : el("p", { class: "muted" }, "Working…"),
    );
    if (atEnd) body.scrollTop = body.scrollHeight;
  }
}

// --- Modal Composer ---

function buildComposerNode(slotIdx) {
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
    state.activeSlot = slotIdx;
    setMode(modeSelect.value === "steer" ? "steer" : "insert");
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
        // The box may show another session by now. Its text, status and
        // button are that session's; only what was sent is this send's.
        const shown = textarea.dataset.sessionId === sid;
        if (shown) sendBtn.disabled = false;
        if (res.ok) {
          attempts.delete(sid);
          drafts.delete(sid);
          if (shown) {
            textarea.value = "";
            statusEl.textContent = "";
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

function patchComposerNode(slotIdx, form, session, scope) {
  const show = state.slots[slotIdx].tab === "chat" && Boolean(session);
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

  const replyable = canReplyDirectly(session);
  textarea.disabled = !replyable;
  sendBtn.disabled = !replyable;
  sendBtn.textContent =
    session.controlMode === "resumableViaAcp"
      ? "Wake via ACP & Send"
      : desiredMode === "steer"
        ? "Steer"
        : "Send";

  const working =
    session.activity === "working" ||
    state.links.get(session.id)?.working === true ||
    state.acp.sessions.some((s) => s.session === session.id && s.working);
  stopBtn.hidden = !working || !replyable;

  if (!replyable) {
    statusEl.textContent =
      scope === "history"
        ? "Read-only archive session."
        : "External terminal TUI without bridge — click “Fork via ACP” above to drive here.";
  } else if (statusEl.textContent.startsWith("External") || statusEl.textContent.startsWith("Read-only")) {
    statusEl.textContent = "";
  }
}

// --- Session Details & Object Panel ---

function sessionDetailsNodes(session, scope, data) {
  const objectsById = new Map(data.objects.map((o) => [o.id, o]));
  const wt = session.worktree;
  return [
    session.summary && el("p", {}, session.summary.text),
    el(
      "dl",
      { class: "kv" },
      el("dt", {}, "Session ID"),
      el("dd", { class: "mono" }, session.id),
      el("dt", {}, "Harness"),
      el("dd", {}, `${session.harness} (${CONTROL_LABELS[session.controlMode] ?? session.controlMode})`),
      el("dt", {}, "Folder"),
      el("dd", { class: "mono" }, session.folder),
      session.repository && [el("dt", {}, "Repository"), el("dd", {}, session.repository)],
      session.branch && [el("dt", {}, "Branch"), el("dd", { class: "mono" }, session.branch)],
      wt && [
        el("dt", {}, "Worktree"),
        el(
          "dd",
          {},
          `${wt.folder} (${wt.dirtyCount} uncommitted${wt.ahead || wt.behind ? `, +${wt.ahead}/-${wt.behind}` : ""})`,
        ),
      ],
      session.resumeCommand && [
        el("dt", {}, "Resume CLI"),
        el("dd", {}, el("code", {}, session.resumeCommand)),
      ],
      session.created && [el("dt", {}, "Started"), el("dd", {}, when(session.created))],
    ),
    wt?.modifiedFiles?.length > 0 && [
      el("h3", {}, "Uncommitted files in worktree"),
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
              {
                type: "button",
                class: "inline-link mono",
                onclick: () => openEditorPath(abs, null),
              },
              rel,
            ),
          );
        }),
      ),
    ],
    el("h3", {}, "Linked Objects"),
    session.objects.length === 0
      ? el("p", { class: "muted" }, "None.")
      : el(
          "div",
          { class: "chips" },
          session.objects.map((e) => objectChip(objectsById.get(e.object), e, scope)),
        ),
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
  ];
}

async function renderObjectInSlot(slotIdx, container, target) {
  const key = `object:${target.scope}:${target.id}`;
  if (container.dataset.kind === key) return;
  container.dataset.kind = key;
  container.replaceChildren(
    el("div", { class: "slot-body" }, el("p", { class: "muted" }, "Loading object details…")),
  );
  const resp = await fetch(`/api/objects/${encodeURIComponent(target.id)}?scope=${target.scope}`);
  // The slot may show something else by now; this must not draw over it.
  if (container.dataset.kind !== key) return;
  if (!resp.ok) {
    container.replaceChildren(
      el("div", { class: "slot-body" }, el("p", { class: "muted" }, "Object no longer linked.")),
    );
    return;
  }
  const detail = await resp.json();
  if (container.dataset.kind !== key) return;
  const source = detail.resolution?.resolved;
  let eager = 3;
  container.replaceChildren(
    el(
      "div",
      { class: "slot-head" },
      el(
        "div",
        { class: "slot-head-top" },
        el("span", { class: `dot ${detail.state}` }),
        el("h2", {}, detail.title),
        el("span", { class: "badge" }, KIND[detail.kind] ?? detail.kind),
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
            "Open Externally",
          ),
      ),
      detail.url && el("div", { class: "slot-meta" }, externalLink(detail.url, detail.url)),
      detail.anchors?.length > 0 &&
        el(
          "div",
          { class: "chips" },
          detail.anchors.map((a) =>
            el(
              "button",
              {
                type: "button",
                class: `chip ${a.kind === "checkRun" ? "bad" : ""}`,
                onclick: () => openExternalUrl(a.url),
              },
              el("span", { class: "label" }, a.label ?? a.kind),
            ),
          ),
        ),
    ),
    el(
      "div",
      { class: "slot-body" },
      el(
        "dl",
        { class: "kv" },
        detail.headBranch && [el("dt", {}, "Branches"), el("dd", { class: "mono" }, `${detail.headBranch} → ${detail.baseBranch ?? "main"}`)],
        detail.mergeState && [el("dt", {}, "Merge state"), el("dd", {}, detail.mergeState)],
        source?.author && [el("dt", {}, "Author"), el("dd", {}, source.author)],
        el("dt", {}, "Key"),
        el("dd", { class: "mono" }, detail.key),
      ),
      el("h3", {}, "Sessions touching this object"),
      detail.sessions.map((entry) => [
        el(
          "div",
          { class: "rail-row" },
          el(
            "button",
            {
              type: "button",
              class: "inline-link",
              onclick: () => openTarget({ type: "session", id: entry.session, scope: target.scope }, slotIdx),
            },
            entry.title,
          ),
          el("span", { class: `tag ${entry.kind}` }, LINKS[entry.kind]?.tag ?? entry.kind),
          el(
            "button",
            {
              type: "button",
              class: "btn",
              onclick: async () => {
                await daemonAction({ type: "unpinObject", session: entry.session, object: detail.id });
              },
              hidden: entry.kind !== "pinned",
            },
            "Unpin",
          ),
        ),
        entry.note && el("p", { class: "muted" }, entry.note),
        el(
          "ul",
          { class: "plain" },
          entry.sightings.map((s) => renderSightingItem(detail.id, target.scope, s, eager-- > 0)),
        ),
      ]),
    ),
  );
}

function renderSightingItem(objectId, scope, sighting, eager) {
  const holder = el("div", {});
  const load = async (full) => {
    holder.replaceChildren(el("span", { class: "muted" }, "Loading…"));
    const resp = await fetch(
      `/api/objects/${encodeURIComponent(objectId)}/sightings/${sighting.index}?scope=${scope}${full ? "&full=true" : ""}`,
    );
    if (!resp.ok) {
      holder.replaceChildren(el("span", { class: "muted" }, "Entry unavailable."));
      return;
    }
    const entry = await resp.json();
    fill(
      holder,
      el("pre", {}, ...linkifyText(entry.text)),
      entry.partial && el("button", { type: "button", class: "btn", onclick: () => void load(true) }, "Show whole entry"),
    );
  };
  if (eager) void load(false);
  else holder.append(el("button", { type: "button", class: "btn", onclick: () => void load(false) }, "Show excerpt"));
  return el(
    "li",
    {},
    el(
      "div",
      { class: "slot-meta" },
      [LINKS[sighting.kind]?.tag ?? sighting.kind, sighting.at && when(sighting.at)].filter(Boolean).join(" · "),
    ),
    holder,
  );
}

// --- Workstream Summarization Board (SPC w b) ---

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
          ws.inferred && el("span", { class: "badge" }, "inferred"),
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
              el("span", { class: "badge harness" }, s.harness),
            ),
            s.summary && el("div", { class: "rail-summary" }, s.summary.text),
          );
        }),
      ),
    );
  }

  const grouped = new Set((graph.workstreams ?? []).flatMap((w) => w.sessions));
  const solo = graph.sessions.filter((s) => !grouped.has(s.id));
  if (solo.length > 0) {
    cards.push(
      el(
        "section",
        { class: "ws-card" },
        el("h3", {}, "Independent Sessions", el("span", { class: "badge" }, String(solo.length))),
        solo.map((s) =>
          el(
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
              el("span", { class: "badge harness" }, s.harness),
            ),
            s.summary && el("div", { class: "rail-summary" }, s.summary.text),
          ),
        ),
      ),
    );
  }

  container.replaceChildren(
    ...(cards.length > 0 ? cards : [el("p", { class: "muted" }, "No open sessions.")]),
  );
}

// --- SVG Topology Map (SPC w g) ---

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
    $("graph").replaceChildren(el("p", { class: "muted" }, "Could not draw topology SVG."));
    return;
  }
  const svg = document.importNode(parsed.documentElement, true);
  for (const node of svg.querySelectorAll(".node")) {
    if (node.dataset.session) node.dataset.entity = `session:${node.dataset.session}`;
    else if (node.dataset.object) node.dataset.entity = `object:${node.dataset.object}`;
  }
  $("graph").replaceChildren(svg);
  markTopologySelection();
}

function markTopologySelection() {
  const svg = $("graph")?.querySelector("svg");
  if (!svg) return;
  const target = slotTarget(state.activeSlot);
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
  // An overlap and a permission request have no card: their row says all
  // there is. The card of what was pointed at before must not stay.
  if (!entity || !["session", "object", "workstream"].includes(entity.kind)) {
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
    fill(
      card,
      el(
        "div",
        { class: "rail-row" },
        el("span", { class: `dot is-${s.activity}` }),
        el("h3", { class: "grow m0" }, s.title),
        closeBtn,
      ),
      el(
        "div",
        { class: "slot-meta" },
        `${s.harness} · ${CONTROL_LABELS[s.controlMode] ?? s.controlMode} · ${s.repository ?? s.folder}${s.branch ? ` · ${s.branch}` : ""}`,
      ),
      s.summary && el("p", {}, s.summary.text),
      s.worktree?.modifiedFiles?.length > 0 &&
        el(
          "div",
          {},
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
        { class: "slot-meta" },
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
      o.url &&
        el(
          "div",
          { class: "mt6" },
          el("button", { type: "button", class: "btn primary", onclick: () => openExternalUrl(o.url) }, "Open URL"),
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
      ws.summary && el("p", {}, ws.summary),
      el("div", { class: "slot-meta" }, `${plural(ws.sessions.length, "session")} · ${plural(ws.overlaps, "overlap")}`),
    );
  }
}

function hideHoverCard(force = false) {
  if (state.hoverPinned && !force) return;
  state.hoverUri = null;
  state.hoverPinned = false;
  $("hover-card").hidden = true;
}

// --- Orderless Jump Picker (SPC s / SPC p / SPC SPC) ---

function openPicker(kind) {
  const graph = state.graph;
  if (!graph) return;
  const items = [];
  if (kind === "sessions" || kind === "all") {
    for (const s of graph.sessions) {
      items.push({
        label: s.title,
        sub: `${s.harness} · ${s.repository ?? s.folder}${s.branch ? ` · ${s.branch}` : ""} · ${ACTIVITY[s.activity]}`,
        hay: `${s.title} ${s.id} ${s.harness} ${s.repository ?? ""} ${s.folder} ${s.branch ?? ""} ${s.summary?.text ?? ""}`.toLowerCase(),
        run: (split) => openTarget({ type: "session", id: s.id, scope: "live" }, split ? 1 : state.activeSlot),
      });
    }
  }
  if (kind === "objects" || kind === "all") {
    for (const o of graph.objects) {
      items.push({
        label: o.label,
        sub: `${KIND[o.kind] ?? o.kind} · ${o.state}${o.ciState ? ` · CI ${o.ciState}` : ""}`,
        hay: `${o.label} ${o.kind} ${o.url ?? ""} ${o.headBranch ?? ""}`.toLowerCase(),
        run: (split) => openTarget({ type: "object", id: o.id, scope: "live" }, split ? 1 : state.activeSlot),
      });
    }
  }
  if (kind === "all") {
    for (const [keys, cmd] of Object.entries(state.keymap.leader)) {
      items.push({
        label: COMMAND_TITLES[cmd] ?? cmd,
        sub: `SPC ${keys}`,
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
  state.pickerIndex = Math.max(
    0,
    Math.min(state.pickerIndex, state.pickerItems.length - 1),
  );
  renderPickerResults();
}

function renderPickerResults() {
  const list = $("picker-results");
  list.replaceChildren(
    ...state.pickerItems.slice(0, 30).map((item, idx) =>
      el(
        "li",
        {
          class: idx === state.pickerIndex ? "is-selected" : "",
          onclick: (e) => {
            closePicker();
            if (e.shiftKey) state.split = true;
            item.run(e.shiftKey);
          },
        },
        el("strong", { class: "grow" }, item.label),
        el("span", { class: "muted" }, item.sub),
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
    if (d.summary?.text) lines.push(`- Summary: ${d.summary.text}`);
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
          el("strong", {}, `${m.title} `),
          el("span", { class: "badge harness" }, m.harness),
          m.summary && el("div", { class: "muted" }, m.summary.text),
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
              // A donor is closed only once it is recorded as superseded,
              // and a failure leaves the sheet open to try again.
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
            openTarget({ type: "session", id: survivorId, scope: "live" }, 0);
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
              harness: ["omp", "agy", "gemini", "claude"].includes(primary.harness) ? primary.harness : "omp",
              cwd: primary.cwd,
              prompt: brief,
            });
            if (res.ok && res.data?.sessionId) {
              // The new session exists whatever follows, so the sheet closes
              // on it. Sessions that could not be marked stay marked here.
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
              openTarget({ type: "session", id: res.data.sessionId, scope: "live" }, 0);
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
              await daemonAction({ type: "muteOverlap", sessions: [members[0].id, members[1].id] });
              closeSheet();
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
        el("dt", {}, el("kbd", {}, k === " " ? "SPC" : k)),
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

// --- Which-Key & Modal Command Dispatch ---

function renderWhichKey(prefix) {
  const box = $("which-key");
  const entries = Object.entries(state.keymap.leader).filter(([k]) =>
    prefix ? k.startsWith(`${prefix} `) : true,
  );
  const seenGroups = new Set();
  const rows = [];
  for (const [k, cmd] of entries) {
    if (!prefix && k.includes(" ")) {
      const head = k.split(" ")[0];
      if (seenGroups.has(head)) continue;
      seenGroups.add(head);
      const groupNames = { g: "+group / overlap", a: "+agent (ACP)", w: "+window / slots" };
      rows.push(el("div", { class: "wk-item" }, el("kbd", {}, head), " ", groupNames[head] ?? `+${head}`));
    } else {
      const shownKey = prefix ? k.slice(prefix.length + 1) : k === " " ? "SPC" : k;
      rows.push(el("div", { class: "wk-item" }, el("kbd", {}, shownKey), " ", COMMAND_TITLES[cmd] ?? cmd));
    }
  }
  box.replaceChildren(...rows);
}

function activeSession() {
  const target = slotTarget(state.activeSlot);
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
      }
      break;
    case "nav.bottom":
      if (state.railItems.length > 0) {
        state.pointKey = state.railItems[state.railItems.length - 1].key;
        renderRail();
      }
      break;
    case "nav.left":
      if (item && (item.kind === "section" || item.kind === "workstream") && !item.folded) {
        toggleSectionFold(item.key);
      } else if (state.split && state.activeSlot === 1) {
        state.activeSlot = 0;
        renderWorkspace();
      }
      break;
    case "nav.right":
    case "entity.open":
      if (!item) break;
      if (item.kind === "section" || item.kind === "workstream") {
        if (item.folded || cmd === "entity.open") toggleSectionFold(item.key);
      } else if (item.kind === "session") {
        openTarget({ type: "session", id: item.session.id, scope: item.scope });
      } else if (item.kind === "overlap") {
        state.split = true;
        state.slots[0].target = { type: "session", id: item.overlap.sessions[0], scope: "live" };
        state.slots[1].target = { type: "session", id: item.overlap.sessions[1], scope: "live" };
        state.view = "workspace";
        render();
      } else if (item.kind === "perm") {
        openTarget({ type: "session", id: item.perm.session, scope: "live" });
      }
      break;
    case "section.toggle":
      if (item && (item.kind === "section" || item.kind === "workstream")) {
        toggleSectionFold(item.key);
      }
      break;
    case "mode.insert":
    case "mode.steer": {
      state.view = "workspace";
      renderWorkspace();
      const slotEl = $(`slot-${state.activeSlot}`);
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
      if (item?.kind === "session") {
        const objectsById = item.objectsById;
        const firstUrl = item.session.objects
          .map((e) => e.deepUrl ?? objectsById.get(e.object)?.url)
          .find(Boolean);
        if (firstUrl) openExternalUrl(firstUrl);
        else if (item.session.cwd?.startsWith("/")) openEditorPath(item.session.cwd, null);
      } else {
        const t = slotTarget(state.activeSlot);
        if (t?.type === "object") {
          const obj = scopeData(t.scope)?.objects.find((o) => o.id === t.id);
          if (obj?.url) openExternalUrl(obj.url);
        }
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
    case "slot.split":
      state.split = !state.split;
      if (state.split && !state.slots[1].target) {
        const second = state.graph?.sessions.find((s) => s.id !== slotTarget(0)?.id);
        if (second) state.slots[1].target = { type: "session", id: second.id, scope: "live" };
      }
      if (!state.split) state.activeSlot = 0;
      state.view = "workspace";
      render();
      break;
    case "slot.single":
      state.split = false;
      state.activeSlot = 0;
      state.view = "workspace";
      render();
      break;
    case "slot.focusLeft":
      state.activeSlot = 0;
      renderWorkspace();
      break;
    case "slot.focusRight":
      if (state.split) {
        state.activeSlot = 1;
        renderWorkspace();
      }
      break;
    case "slot.focusRail":
      $("rail-list").focus();
      break;
    case "slot.focusMain":
      $(`slot-${state.activeSlot}`)?.scrollIntoView({ block: "nearest" });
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
      else openConsolidateSheet(null);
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
    case "help.toggle":
      openHelpSheet();
      break;
  }
}

function keyToken(e) {
  if (e.key === " ") return " ";
  return e.key;
}

/** Keys that are one stroke though their name is long. A binding of several
 * strokes is written with one character for each. */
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
    if (document.activeElement && document.activeElement !== document.body && document.activeElement !== $("rail-list")) {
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
      if (chosen) {
        if (e.shiftKey) state.split = true;
        chosen.run(e.shiftKey);
      }
    }
    return;
  }

  if (state.mode === "sheet") return;
  const tag = document.activeElement?.tagName;
  if (tag === "TEXTAREA" || tag === "INPUT" || tag === "SELECT") return;
  if (e.metaKey || e.ctrlKey || e.altKey) return;

  const key = keyToken(e);
  if (key === "Shift" || key === "Control" || key === "Alt" || key === "Meta") return;

  if (state.mode === "leader") {
    e.preventDefault();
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
  // `Enter` and `Tab` are one stroke each, not what follows `E` or `T`.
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

// Mouse hover detail popover (with 240ms intent delay)
document.addEventListener("mouseover", (e) => {
  if (state.hoverPinned) return;
  const target = e.target.closest?.("[data-entity]");
  // Over nothing that has a card, the wait to hide the card runs on:
  // leaving what it belongs to started it.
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
  menu.replaceChildren(
    el("option", { value: "" }, "all"),
    ...keys.map((k) => el("option", { value: k }, k)),
  );
  menu.value = keys.includes(wanted) ? wanted : "";
}

function render() {
  const graph = state.graph;
  if (!graph) return;
  rebuildEntityIndex();
  updateModeBar();

  const waiting = graph.sessions.filter((s) => s.activity === "waitingOnUser").length;
  const overlaps = (graph.overlaps ?? []).length;
  $("status").textContent = [
    plural(graph.sessions.length, "live session"),
    (graph.workstreams?.length ?? 0) > 0 && plural(graph.workstreams.length, "workstream"),
    plural(graph.objects.length, "object"),
    waiting > 0 && `${waiting} waiting on you`,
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
  if (!state.folded.has("sec:history") && beforeHist !== undefined && beforeHist !== state.graph.historyCount) {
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
  const match = /^#(session|object)=([\w:-]+)(&history)?$/.exec(location.hash);
  if (match) {
    const scope = match[3] ? "history" : "live";
    if (scope === "history") {
      state.folded.delete("sec:history");
      if (!state.history && !state.historyLoading) void loadHistory();
    }
    state.slots[0].target = { type: match[1], id: match[2], scope };
    render();
  }
}

// Toolbar & static event wiring
$("btn-view-workspace").onclick = () => { state.view = "workspace"; render(); };
$("btn-view-board").onclick = () => executeCommand("view.board");
$("btn-view-topology").onclick = () => executeCommand("view.topology");
$("btn-split").onclick = () => executeCommand("slot.split");
$("btn-picker").onclick = () => openPicker("all");
$("btn-spawn").onclick = () => openSpawnSheet();
$("btn-help").onclick = () => openHelpSheet();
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
    // Against the graph that is shown, not the last version announced: a
    // graph that did not load is asked for again when the stream reconnects
    // and announces its version again.
    if (Number(event.data) !== state.graph?.version) void loadGraph();
  });
  events.addEventListener("links", (event) => {
    const list = JSON.parse(event.data);
    state.links = new Map(list.map((entry) => [entry.session, entry]));
    for (const [sid] of state.partials) {
      if (state.links.get(sid)?.working !== true && !state.acp.sessions.some((s) => s.session === sid && s.working)) {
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
    for (let i = 0; i < (state.split ? 2 : 1); i++) {
      const t = slotTarget(i);
      if (t?.type === "session" && t.id === p.session) {
        const slotEl = $(`slot-${i}`);
        const body = slotEl?.querySelector(".slot-body");
        const sess = scopeData(t.scope)?.sessions.find((s) => s.id === p.session);
        if (body && sess) drawSlotPartial(i, body, sess);
      }
    }
  });
});

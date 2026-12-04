"use strict";

// Every string from the server is inserted as text, never as markup. The one
// exception is the graph, which the server draws as escaped SVG.

const ORDER = ["mentioned", "viewed", "pasted", "acted", "branch", "created"];
const ACTIVITY = {
  waitingOnUser: "waiting on you",
  working: "working",
  idle: "idle",
  unknown: "unknown",
  interrupted: "interrupted",
  closed: "closed",
};
const KIND = {
  pullRequest: "pull request",
  issue: "issue",
  issueOrPullRequest: "issue or pull request",
  commit: "commit",
  slackThread: "Slack thread",
};
/** Sightings whose excerpt loads as soon as an object opens. */
const EAGER_EXCERPTS = 3;

/**
 * `graph` holds the open sessions and `history` the recent closed ones, once
 * the fold-down has been opened. A selection names the list it came from.
 */
const state = { graph: null, history: null, selection: null };

const $ = (id) => document.getElementById(id);

function el(tag, props, ...children) {
  const node = document.createElement(tag);
  for (const [name, value] of Object.entries(props ?? {})) {
    if (value === null || value === undefined || value === false) continue;
    if (name === "class") node.className = value;
    else if (name === "onclick") node.addEventListener("click", value);
    else node.setAttribute(name, value === true ? "" : value);
  }
  node.append(...children.flat(3).filter((child) => child || child === 0));
  return node;
}

/** A link, or plain text when the URL is not https. */
function link(url, text) {
  if (typeof url !== "string" || !url.startsWith("https://")) return document.createTextNode(text);
  return el("a", { href: url, target: "_blank", rel: "noopener noreferrer" }, text);
}

function ago(millis) {
  const minutes = Math.max(0, Math.round((Date.now() - millis) / 60000));
  if (minutes < 1) return "just now";
  if (minutes < 60) return `${minutes}m ago`;
  if (minutes < 60 * 48) return `${Math.round(minutes / 60)}h ago`;
  return `${Math.round(minutes / 1440)}d ago`;
}

function when(iso) {
  const date = new Date(iso);
  return Number.isNaN(date.getTime()) ? iso : date.toLocaleString();
}

const minStrength = () => ORDER.indexOf($("strength").value);
const repository = () => $("repository").value;
const scopeData = (scope) => (scope === "history" ? state.history : state.graph);

function select(selection) {
  state.selection = selection;
  const hash = selection
    ? `#${selection.type}=${selection.id}${selection.scope === "history" ? "&history" : ""}`
    : "";
  if (location.hash !== hash) history.replaceState(null, "", hash || location.pathname);
  render();
}

function chip(object, kind, scope) {
  return el(
    "button",
    {
      class: `chip${object.inferred ? " inferred" : ""}`,
      title: `${KIND[object.kind]}${kind ? ` · ${kind}` : ""}`,
      onclick: () => select({ type: "object", id: object.id, scope }),
    },
    el("span", { class: `dot ${object.state}` }),
    el("span", { class: "label" }, object.label),
    kind && el("span", { class: `tag ${kind}` }, kind),
    object.inferred && el("span", { class: "tag" }, "inferred"),
  );
}

function sessionMeta(session) {
  const place = session.repository ?? session.cwd.split("/").filter(Boolean).pop() ?? session.cwd;
  return [
    ACTIVITY[session.activity],
    session.branch ? `${place} @ ${session.branch}` : place,
    session.tty,
    session.subagents ? `${session.subagents} subagent${session.subagents === 1 ? "" : "s"}` : null,
    session.root === "omp" ? null : session.root,
    ago(session.modified),
  ]
    .filter(Boolean)
    .join(" · ");
}

function sessionCard(session, scope) {
  const objects = new Map(scopeData(scope).objects.map((o) => [o.id, o]));
  const shown = session.objects.filter((edge) => ORDER.indexOf(edge.kind) >= minStrength());
  const hidden = session.objects.length - shown.length;
  const selected = state.selection?.type === "session" && state.selection.id === session.id;
  return el(
    "article",
    { class: `card${selected ? " selected" : ""}` },
    el(
      "button",
      { class: "title", onclick: () => select({ type: "session", id: session.id, scope }) },
      el("span", { class: `dot ${session.activity}`, title: ACTIVITY[session.activity] }),
      session.title,
    ),
    el("div", { class: "meta" }, sessionMeta(session)),
    session.summary && el("p", { class: "summary" }, session.summary.text),
    session.unsupported &&
      el("p", { class: "muted" }, "Written by a newer omp; only the title is known."),
    el(
      "div",
      { class: "chips" },
      shown.map((edge) => chip(objects.get(edge.object), edge.kind, scope)),
      hidden > 0 && el("span", { class: "muted" }, `+${hidden} weaker`),
    ),
  );
}

function reasonNodes(reason, objects, scope) {
  switch (reason.kind) {
    case "lineage":
      return reason.relation === "parent" ? "this session continues it" : "it continues this session";
    case "sharedObject": {
      const object = objects.get(reason.object);
      return object ? chip(object, null, scope) : "a shared object";
    }
    case "sameBranch":
      return `same branch ${reason.branch}`;
    case "fileOverlap":
      return el("span", { title: reason.files.join("\n") }, `${reason.shared} files in common`);
    case "initiative":
      return `same initiative: ${reason.name} (inferred)`;
    default:
      return reason.kind;
  }
}

function sessionPanel(session, scope) {
  const objects = new Map(scopeData(scope).objects.map((o) => [o.id, o]));
  const groups = [...ORDER].reverse().map((kind) => ({
    kind,
    edges: session.objects.filter((edge) => edge.kind === kind),
  }));
  const resume = `omp --resume ${session.id}`;
  return [
    el("h2", {}, session.title),
    el("div", { class: "meta" }, sessionMeta(session)),
    session.summary &&
      el(
        "p",
        {},
        session.summary.text,
        session.summary.origin === "model" && el("span", { class: "muted" }, " (written by the model)"),
        session.summary.stale && el("span", { class: "muted" }, " (written before the latest prompt)"),
      ),
    el(
      "dl",
      {},
      session.titleOrigin === "model" && [el("dt", {}, "Name"), el("dd", {}, "written by the model")],
      session.initiative && [el("dt", {}, "Initiative"), el("dd", {}, `${session.initiative} (inferred)`)],
      el("dt", {}, "Directory"),
      el("dd", {}, session.cwd),
      session.branch && [el("dt", {}, "Branch"), el("dd", {}, session.branch)],
      session.created && [el("dt", {}, "Started"), el("dd", {}, when(session.created))],
      el("dt", {}, "Resume"),
      el(
        "dd",
        {},
        el(
          "code",
          {
            class: "copy",
            title: "Copy",
            onclick: (event) => {
              navigator.clipboard.writeText(resume).then(() => {
                event.target.textContent = "copied";
                setTimeout(() => (event.target.textContent = resume), 1200);
              });
            },
          },
          resume,
        ),
      ),
    ),
    session.related.length > 0 && [
      el("h3", {}, `related sessions (${session.related.length})`),
      el(
        "ul",
        { class: "plain" },
        session.related.map((other) =>
          el(
            "li",
            {},
            el(
              "button",
              {
                class: "plain",
                onclick: () =>
                  select({ type: "session", id: other.session, scope: other.live ? "live" : "history" }),
              },
              other.title,
            ),
            !other.live && el("span", { class: "muted" }, " (not open)"),
            el(
              "div",
              { class: "chips" },
              other.reasons.map((reason) => {
                const node = reasonNodes(reason, objects, scope);
                return typeof node === "string" ? el("span", { class: "muted" }, node) : node;
              }),
            ),
          ),
        ),
      ),
    ],
    groups
      .filter((group) => group.edges.length > 0)
      .map((group) => [
        el("h3", {}, `${group.kind} (${group.edges.length})`),
        el(
          "div",
          { class: "chips" },
          group.edges.map((edge) => chip(objects.get(edge.object), edge.kind, scope)),
        ),
      ]),
    session.objects.length === 0 && el("p", { class: "muted" }, "No related objects found."),
  ];
}

function field(name, value) {
  return value === null || value === undefined || value === ""
    ? null
    : [el("dt", {}, name), el("dd", {}, value)];
}

function sightingItem(objectId, scope, sighting, eager) {
  const body = el("div", {});
  const load = async (full) => {
    body.replaceChildren(el("span", { class: "muted" }, "Loading…"));
    const response = await fetch(
      `/api/objects/${objectId}/sightings/${sighting.index}?scope=${scope}${full ? "&full=true" : ""}`,
    );
    if (response.status === 410) {
      body.replaceChildren(
        el("span", { class: "muted" }, "This entry is no longer in the transcript."),
      );
      return;
    }
    if (!response.ok) {
      body.replaceChildren(el("span", { class: "muted" }, `Could not load (${response.status}).`));
      return;
    }
    const entry = await response.json();
    body.replaceChildren(
      ...[
        el("pre", {}, entry.text),
        entry.partial && el("button", { class: "plain", onclick: () => load(true) }, "Show whole entry"),
        entry.truncated && el("span", { class: "muted" }, " Entry cut at the server's size limit."),
      ].filter(Boolean),
    );
  };
  if (eager) load(false);
  else body.append(el("button", { class: "plain", onclick: () => load(false) }, "Show excerpt"));
  return el(
    "li",
    {},
    el(
      "div",
      { class: "meta" },
      [sighting.kind, sighting.transcript, sighting.at && when(sighting.at)].filter(Boolean).join(" · "),
    ),
    body,
  );
}

function objectPanel(detail, scope) {
  const resolution = detail.resolution;
  const source = resolution?.resolved;
  let eager = EAGER_EXCERPTS;
  return [
    el("h2", {}, detail.label),
    el(
      "div",
      { class: "meta" },
      detail.url ? link(detail.url, detail.url) : "No address: known only from pasted text.",
    ),
    el(
      "dl",
      {},
      field("Title", detail.title),
      field("Kind", KIND[detail.kind]),
      field("Key", detail.key),
      field("State", detail.state === "unknown" ? null : detail.state),
      field("Author", source?.author),
      field("Created", source?.createdAt && when(source.createdAt)),
      field("Updated", source?.updatedAt && when(source.updatedAt)),
      field(
        "Title from",
        { source: "the source system", inferred: "the model", fallback: "the object's key" }[detail.titleSource],
      ),
      field("Inferred", detail.inference ? detail.inference.fields.join(" and ") : "nothing"),
      field("Inferred from", detail.inference?.basis),
      field("Participants", detail.inference?.participants.join(", ")),
      field("Channel", detail.inference?.channel),
      field("Model", detail.inference?.model),
      field("Looked up", detail.fetchedAt ? when(detail.fetchedAt * 1000) : "never"),
      field("Lookup result", resolution?.unresolved?.reason),
    ),
    detail.sessions.map((entry) => [
      el(
        "h3",
        {},
        el(
          "button",
          { class: "plain", onclick: () => select({ type: "session", id: entry.session, scope }) },
          entry.title,
        ),
        ` · ${entry.kind}${entry.count ? ` · seen ${entry.count}×` : ""}`,
      ),
      entry.note && el("p", {}, entry.note),
      entry.anchors.length > 0 &&
        el(
          "ul",
          { class: "plain" },
          entry.anchors.map((anchor) => el("li", {}, link(anchor, anchor))),
        ),
      el(
        "ul",
        { class: "plain" },
        entry.sightings.map((sighting) => sightingItem(detail.id, scope, sighting, eager-- > 0)),
      ),
      entry.count > entry.sightings.length &&
        el("p", { class: "muted" }, `${entry.count - entry.sightings.length} more sightings not kept.`),
    ]),
    source &&
      el(
        "details",
        {},
        el("summary", {}, "Source record"),
        el("pre", {}, JSON.stringify(source.record, null, 2)),
      ),
  ];
}

async function renderPanel() {
  const panel = $("panel");
  const selection = state.selection;
  if (!selection) {
    delete panel.dataset.shown;
    panel.replaceChildren();
    return;
  }
  const data = scopeData(selection.scope);
  if (selection.type === "session") {
    delete panel.dataset.shown;
    const session = data?.sessions.find((s) => s.id === selection.id);
    panel.replaceChildren(
      ...(session
        ? sessionPanel(session, selection.scope)
        : [el("p", { class: "muted" }, data ? "This session is no longer listed." : "Loading…")]
      )
        .flat(3)
        .filter(Boolean),
    );
    return;
  }
  // An open object stays as loaded while the graph refreshes underneath, so
  // its excerpts and scroll position hold still.
  const shown = `${selection.scope}:${selection.id}`;
  if (panel.dataset.shown === shown || !data) return;
  const response = await fetch(`/api/objects/${selection.id}?scope=${selection.scope}`);
  if (state.selection !== selection) return;
  if (!response.ok) {
    panel.replaceChildren(el("p", { class: "muted" }, "This object is no longer linked to a listed session."));
    return;
  }
  const detail = await response.json();
  if (state.selection !== selection) return;
  panel.dataset.shown = shown;
  panel.replaceChildren(...objectPanel(detail, selection.scope).flat(3).filter(Boolean));
}

/** Marks the selected node and its links in the drawn graph. */
function markGraph() {
  const svg = $("graph").querySelector("svg");
  if (!svg) return;
  const selection = state.selection?.scope === "live" ? state.selection : null;
  const key = selection?.type === "session" ? "session" : "object";
  let any = false;
  for (const node of svg.querySelectorAll("[data-session], [data-object]")) {
    const hit =
      selection !== null &&
      (node.dataset[key] === selection.id ||
        (key === "session" && node.dataset.other === selection.id));
    node.classList.toggle("on", hit);
    any ||= hit && node.classList.contains("node");
  }
  svg.classList.toggle("focused", any);
}

async function loadGraphDrawing() {
  const query = new URLSearchParams({ min: $("strength").value, repo: repository() });
  const response = await fetch(`/graph.svg?${query}`);
  if (!response.ok) return;
  const parsed = new DOMParser().parseFromString(await response.text(), "image/svg+xml");
  if (parsed.querySelector("parsererror")) {
    $("graph").replaceChildren(el("p", { class: "muted" }, "The graph could not be drawn."));
    return;
  }
  $("graph").replaceChildren(document.importNode(parsed.documentElement, true));
  markGraph();
}

function activateGraphNode(event) {
  const node = event.target.closest?.(".node");
  if (!node) return;
  if (event.type === "keydown") {
    if (event.key !== "Enter" && event.key !== " ") return;
    event.preventDefault();
  }
  if (node.dataset.session) select({ type: "session", id: node.dataset.session, scope: "live" });
  else select({ type: "object", id: node.dataset.object, scope: "live" });
}

function renderRepositories() {
  const menu = $("repository");
  const wanted = menu.value;
  const names = [...new Set(state.graph.sessions.map((s) => s.repository).filter(Boolean))].sort();
  menu.replaceChildren(
    el("option", { value: "" }, "all"),
    ...names.map((name) => el("option", { value: name }, name)),
  );
  menu.value = names.includes(wanted) ? wanted : "";
}

function renderList(container, data, scope, empty) {
  const sessions = data.sessions.filter((s) => !repository() || s.repository === repository());
  container.replaceChildren(
    ...(sessions.length > 0
      ? sessions.map((session) => sessionCard(session, scope))
      : [el("p", { class: "empty" }, empty)]),
  );
}

function render() {
  const graph = state.graph;
  if (!graph) return;
  const count = graph.sessions.length;
  $("status").textContent = `${count} open session${count === 1 ? "" : "s"} · ${graph.objects.length} related objects`;
  const notice = $("notice");
  notice.hidden = !graph.leaseError;
  notice.textContent = graph.leaseError
    ? `Cannot tell which sessions are open: ${graph.leaseError}`
    : "";
  renderList($("sessions"), graph, "live", "No open sessions.");
  $("history").hidden = graph.historyCount === 0;
  $("history-summary").textContent =
    `Last ${graph.historyDays} days · ${graph.historyCount} session${graph.historyCount === 1 ? "" : "s"} not open`;
  if (state.history) renderList($("history-sessions"), state.history, "history", "None in this repository.");
  // A selection from history needs the fold-down open; opening it loads the list.
  if (state.selection?.scope === "history" && !state.history) $("history").open = true;
  markGraph();
  renderPanel();
}

async function loadHistory() {
  $("history-sessions").replaceChildren(el("p", { class: "empty" }, "Loading…"));
  const response = await fetch("/api/history");
  if (!response.ok) {
    $("history-sessions").replaceChildren(
      el("p", { class: "empty" }, `Could not load history (${response.status}).`),
    );
    return;
  }
  state.history = await response.json();
  render();
}

async function load() {
  const response = await fetch("/api/graph");
  if (!response.ok) {
    $("status").textContent = `Could not load the graph (${response.status}).`;
    return;
  }
  const before = state.graph?.historyCount;
  state.graph = await response.json();
  // A session that just closed moved into the history list.
  if ($("history").open && before !== undefined && before !== state.graph.historyCount) loadHistory();
  renderRepositories();
  render();
  loadGraphDrawing();
}

function selectionFromHash() {
  const match = /^#(session|object)=([\w-]+)(&history)?$/.exec(location.hash);
  return match ? { type: match[1], id: match[2], scope: match[3] ? "history" : "live" } : null;
}

function adoptHash() {
  state.selection = selectionFromHash();
  render();
}

for (const menu of [$("strength"), $("repository")]) {
  menu.addEventListener("change", () => {
    render();
    loadGraphDrawing();
  });
}
$("graph").addEventListener("click", activateGraphNode);
$("graph").addEventListener("keydown", activateGraphNode);
$("history").addEventListener("toggle", () => {
  if ($("history").open) loadHistory();
});
window.addEventListener("hashchange", adoptHash);

const events = new EventSource("/api/events");
events.addEventListener("version", (event) => {
  if (!state.graph || Number(event.data) !== state.graph.version) load();
  else render();
});
events.onerror = () => {
  $("status").textContent = "Disconnected from switchboard; retrying…";
};
load().then(adoptHash);

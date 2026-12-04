"use strict";

// Every string from the server is inserted as text, never as markup.

const ORDER = ["mentioned", "viewed", "pasted", "acted", "created"];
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

const state = { graph: null, selection: null };

const $ = (id) => document.getElementById(id);

function el(tag, props, ...children) {
  const node = document.createElement(tag);
  for (const [name, value] of Object.entries(props ?? {})) {
    if (value === null || value === undefined || value === false) continue;
    if (name === "class") node.className = value;
    else if (name === "onclick") node.addEventListener("click", value);
    else node.setAttribute(name, value === true ? "" : value);
  }
  for (const child of children.flat()) {
    if (child === null || child === undefined || child === false) continue;
    node.append(child);
  }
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

function minStrength() {
  return ORDER.indexOf($("strength").value);
}

function select(selection) {
  state.selection = selection;
  const hash = selection ? `#${selection.type}=${selection.id}` : "";
  if (location.hash !== hash) history.replaceState(null, "", hash || location.pathname);
  render();
}

function chip(object, kind) {
  return el(
    "button",
    {
      class: `chip${object.inferred ? " inferred" : ""}`,
      title: `${KIND[object.kind]} · ${kind}`,
      onclick: () => select({ type: "object", id: object.id }),
    },
    el("span", { class: `dot ${object.state}` }),
    el("span", { class: "label" }, object.label),
    el("span", { class: `tag ${kind}` }, kind),
    object.inferred && el("span", { class: "tag" }, "inferred"),
  );
}

function sessionMeta(session) {
  const place = session.repository ?? session.cwd.split("/").filter(Boolean).pop() ?? session.cwd;
  return [
    ACTIVITY[session.activity],
    place,
    session.tty,
    session.subagents ? `${session.subagents} subagent${session.subagents === 1 ? "" : "s"}` : null,
    session.root === "omp" ? null : session.root,
    ago(session.modified),
  ]
    .filter(Boolean)
    .join(" · ");
}

function sessionCard(session) {
  const objects = new Map(state.graph.objects.map((o) => [o.id, o]));
  const shown = session.objects.filter((edge) => ORDER.indexOf(edge.kind) >= minStrength());
  const hidden = session.objects.length - shown.length;
  const selected = state.selection?.type === "session" && state.selection.id === session.id;
  return el(
    "article",
    { class: `card${selected ? " selected" : ""}` },
    el(
      "button",
      { class: "title", onclick: () => select({ type: "session", id: session.id }) },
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
      shown.map((edge) => chip(objects.get(edge.object), edge.kind)),
      hidden > 0 && el("span", { class: "muted" }, `+${hidden} weaker`),
    ),
  );
}

function sessionPanel(session) {
  const objects = new Map(state.graph.objects.map((o) => [o.id, o]));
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
        session.summary.stale && el("span", { class: "muted" }, " (written before the latest prompt)"),
      ),
    el(
      "dl",
      {},
      el("dt", {}, "Directory"),
      el("dd", {}, session.cwd),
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
    groups
      .filter((group) => group.edges.length > 0)
      .map((group) => [
        el("h3", {}, `${group.kind} (${group.edges.length})`),
        el(
          "div",
          { class: "chips" },
          group.edges.map((edge) => chip(objects.get(edge.object), edge.kind)),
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

function sightingItem(objectId, sighting, eager) {
  const body = el("div", {});
  const load = async (full) => {
    body.replaceChildren(el("span", { class: "muted" }, "Loading…"));
    const response = await fetch(
      `/api/objects/${objectId}/sightings/${sighting.index}${full ? "?full=true" : ""}`,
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

function objectPanel(detail) {
  const resolution = detail.resolution;
  const source = resolution?.resolved;
  let eager = EAGER_EXCERPTS;
  return [
    el("h2", {}, detail.label),
    el("div", { class: "meta" }, link(detail.url, detail.url)),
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
      field("Title from", detail.titleSource === "source" ? "the source system" : "the object's key"),
      field("Inferred", detail.inferred ? "yes" : "no"),
      field("Looked up", detail.fetchedAt ? when(detail.fetchedAt * 1000) : "never"),
      field("Lookup result", resolution?.unresolved?.reason),
    ),
    detail.sessions.map((entry) => [
      el(
        "h3",
        {},
        el(
          "button",
          { class: "plain", onclick: () => select({ type: "session", id: entry.session }) },
          entry.title,
        ),
        ` · ${entry.kind} · seen ${entry.count}×`,
      ),
      entry.anchors.length > 0 &&
        el(
          "ul",
          { class: "plain" },
          entry.anchors.map((anchor) => el("li", {}, link(anchor, anchor))),
        ),
      el(
        "ul",
        { class: "plain" },
        entry.sightings.map((sighting) => sightingItem(detail.id, sighting, eager-- > 0)),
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
    panel.replaceChildren();
    return;
  }
  if (selection.type === "session") {
    const session = state.graph.sessions.find((s) => s.id === selection.id);
    panel.replaceChildren(
      ...(session ? sessionPanel(session) : [el("p", { class: "muted" }, "This session is no longer open.")])
        .flat(3)
        .filter(Boolean),
    );
    return;
  }
  // An open object stays as loaded while the graph refreshes underneath, so
  // its excerpts and scroll position hold still.
  if (panel.dataset.shown === selection.id) return;
  const response = await fetch(`/api/objects/${selection.id}`);
  if (state.selection !== selection) return;
  if (!response.ok) {
    panel.replaceChildren(el("p", { class: "muted" }, "This object is no longer linked to an open session."));
    return;
  }
  const detail = await response.json();
  if (state.selection !== selection) return;
  panel.dataset.shown = selection.id;
  panel.replaceChildren(...objectPanel(detail).flat(3).filter(Boolean));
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
  $("sessions").replaceChildren(
    ...(count > 0
      ? graph.sessions.map(sessionCard)
      : [el("p", { class: "empty" }, "No open sessions.")]),
  );
  if (state.selection?.type !== "object") delete $("panel").dataset.shown;
  renderPanel();
}

async function load() {
  const response = await fetch("/api/graph");
  if (!response.ok) {
    $("status").textContent = `Could not load the graph (${response.status}).`;
    return;
  }
  state.graph = await response.json();
  render();
}

function selectionFromHash() {
  const match = /^#(session|object)=([\w-]+)$/.exec(location.hash);
  return match ? { type: match[1], id: match[2] } : null;
}

$("strength").addEventListener("change", render);
window.addEventListener("hashchange", () => {
  state.selection = selectionFromHash();
  render();
});
state.selection = selectionFromHash();

const events = new EventSource("/api/events");
events.addEventListener("version", (event) => {
  if (!state.graph || Number(event.data) !== state.graph.version) load();
  else render();
});
events.onerror = () => {
  $("status").textContent = "Disconnected from switchboard; retrying…";
};
load();

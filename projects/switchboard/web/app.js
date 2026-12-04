"use strict";

// Every string from the server is inserted as text, never as markup. The one
// exception is the map, which the server draws as escaped SVG.

/** Link kinds, weakest first, with the words the page uses for each. */
const LINKS = {
  mentioned: { tag: "mentioned", heading: "Only mentioned in the session's output" },
  viewed: { tag: "looked at", heading: "Looked at by the session" },
  pasted: { tag: "you pasted", heading: "Pasted by you" },
  acted: { tag: "changed", heading: "Changed by the session" },
  branch: { tag: "branch's PR", heading: "Pull request of the session's branch" },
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
  pullRequest: "pull request",
  issue: "issue",
  issueOrPullRequest: "pull request or issue",
  commit: "commit",
  slackThread: "Slack thread",
  link: "link",
};
/** Sightings whose excerpt loads as soon as an object opens. */
const EAGER_EXCERPTS = 3;

/**
 * `graph` holds the open sessions and `history` the recent closed ones, once
 * the fold-down has been opened. A selection names the list it came from.
 * `links` maps each session whose terminal is connected to whether it is in
 * the middle of a turn; `partial` is the text one of them is writing.
 */
const state = {
  graph: null,
  history: null,
  selection: null,
  tab: "chat",
  wide: false,
  links: new Map(),
  partial: null,
};

const $ = (id) => document.getElementById(id);
/** The width below which the panel sits under the list instead of beside it. */
const NARROW = matchMedia("(max-width: 900px)");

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

const plural = (count, noun) => `${count} ${noun}${count === 1 ? "" : "s"}`;

function ago(millis) {
  const minutes = Math.max(0, Math.round((Date.now() - millis) / 60000));
  if (minutes < 1) return "active just now";
  if (minutes < 60) return `active ${minutes}m ago`;
  if (minutes < 60 * 48) return `active ${Math.round(minutes / 60)}h ago`;
  return `active ${Math.round(minutes / 1440)}d ago`;
}

function when(iso) {
  const date = new Date(iso);
  return Number.isNaN(date.getTime()) ? iso : date.toLocaleString();
}

const minStrength = () => ORDER.indexOf($("strength").value);
const folderFilter = () => $("folder").value;
const scopeData = (scope) => (scope === "history" ? state.history : state.graph);
/** What sessions are grouped by: the repository, or the folder outside one. */
const groupKey = (session) => session.repository ?? session.folder;

/** Sessions grouped by repository or folder, in order of first appearance. */
function groups(sessions) {
  const byKey = new Map();
  for (const session of sessions) {
    const key = groupKey(session);
    if (!byKey.has(key)) byKey.set(key, { key, repository: session.repository, folders: [], sessions: [] });
    const group = byKey.get(key);
    if (!group.folders.includes(session.folder)) group.folders.push(session.folder);
    group.sessions.push(session);
  }
  return [...byKey.values()];
}

/** The selection shown: the chosen one, or else the first open session. */
function shownSelection() {
  if (state.selection) return state.selection;
  const first = state.graph?.sessions.find((s) => !folderFilter() || groupKey(s) === folderFilter());
  return first ? { type: "session", id: first.id, scope: "live" } : null;
}

function select(selection) {
  state.selection = selection;
  const hash = selection
    ? `#${selection.type}=${selection.id}${selection.scope === "history" ? "&history" : ""}`
    : "";
  if (location.hash !== hash) history.replaceState(null, "", hash || location.pathname);
  render();
  // On a narrow screen the panel is below the list, out of sight.
  if (selection && NARROW.matches) $("panel").scrollIntoView();
}

function chip(object, kind, scope) {
  return el(
    "button",
    {
      class: `chip${object.inferred ? " inferred" : ""}`,
      title: `Open this ${KIND[object.kind]}`,
      onclick: () => select({ type: "object", id: object.id, scope }),
    },
    el("span", { class: `dot ${object.state}` }),
    el("span", { class: "label" }, object.label),
    kind && el("span", { class: `tag ${kind}` }, LINKS[kind].tag),
    object.inferred && el("span", { class: "tag" }, "inferred"),
  );
}

/** What a session is doing and where, without its folder. */
function sessionMeta(session) {
  return [
    ACTIVITY[session.activity],
    session.branch && `branch ${session.branch}`,
    session.tty && `terminal ${session.tty}`,
    session.subagents ? plural(session.subagents, "subagent") : null,
    session.root === "omp" ? null : `${session.root} archive`,
    ago(session.modified),
  ]
    .filter(Boolean)
    .join(" · ");
}

function sessionCard(session, scope) {
  const objects = new Map(scopeData(scope).objects.map((o) => [o.id, o]));
  const shown = session.objects.filter((edge) => ORDER.indexOf(edge.kind) >= minStrength());
  const hidden = session.objects.filter((edge) => ORDER.indexOf(edge.kind) < minStrength());
  // Mentions are the usual hidden kind; say so when they all are.
  const hiddenWords = hidden.every((edge) => edge.kind === "mentioned")
    ? `+${hidden.length} only mentioned`
    : `+${plural(hidden.length, "weaker link")}`;
  const selection = shownSelection();
  const selected = selection?.type === "session" && selection.id === session.id;
  return el(
    "article",
    { class: `card${selected ? " selected" : ""}` },
    el(
      "button",
      { class: "title", onclick: () => select({ type: "session", id: session.id, scope }) },
      el("span", { class: `dot is-${session.activity}`, title: ACTIVITY[session.activity] }),
      session.title,
    ),
    el("div", { class: "meta" }, sessionMeta(session)),
    session.summary && el("p", { class: "summary" }, session.summary.text),
    session.unsupported &&
      el("p", { class: "muted" }, "Written by a newer omp; only the title is known."),
    (shown.length > 0 || hidden.length > 0) &&
      el(
        "div",
        { class: "chips" },
        shown.map((edge) => chip(objects.get(edge.object), edge.kind, scope)),
        hidden.length > 0 && el("span", { class: "muted" }, hiddenWords),
      ),
  );
}

function folderHeading(group) {
  const folder = group.folders.length === 1 ? group.folders[0] : plural(group.folders.length, "folder");
  return el(
    "h2",
    { class: "folder" },
    group.repository ?? folder,
    group.repository && el("span", { class: "muted" }, folder),
    el("span", { class: "count" }, plural(group.sessions.length, "session")),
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
      return el("span", { title: reason.files.join("\n") }, `${plural(reason.shared, "file")} in common`);
    case "initiative":
      return `same initiative: ${reason.name} (inferred)`;
    default:
      return reason.kind;
  }
}

/** What stays above a session's conversation and details. */
function sessionHead(session, scope) {
  const tab = (name, text) =>
    el(
      "button",
      {
        "aria-pressed": String(state.tab === name),
        onclick: () => {
          state.tab = name;
          render();
        },
      },
      text,
    );
  return [
    el("p", { class: "eyebrow" }, scope === "history" ? "Session, not open" : "Open session"),
    el(
      "h2",
      {},
      el("span", { class: `dot is-${session.activity}` }),
      session.title,
    ),
    el("div", { class: "meta" }, sessionMeta(session)),
    el(
      "div",
      { class: "tabs" },
      tab("chat", "Conversation"),
      tab("details", "Details"),
      el(
        "button",
        {
          class: "wide",
          onclick: () => {
            state.wide = !state.wide;
            render();
          },
        },
        state.wide ? "Show all sessions" : "Only this session",
      ),
    ),
  ];
}

function sessionDetails(session, scope) {
  const objects = new Map(scopeData(scope).objects.map((o) => [o.id, o]));
  const byKind = [...ORDER].reverse().map((kind) => ({
    kind,
    edges: session.objects.filter((edge) => edge.kind === kind),
  }));
  const resume = `omp --resume ${session.id}`;
  const chips = (edges) =>
    el(
      "div",
      { class: "chips" },
      edges.map((edge) => chip(objects.get(edge.object), null, scope)),
    );
  return [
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
      el("dt", {}, "Folder"),
      el("dd", {}, session.folder),
      session.repository && [el("dt", {}, "Repository"), el("dd", {}, session.repository)],
      session.branch && [el("dt", {}, "Branch"), el("dd", {}, session.branch)],
      session.initiative && [el("dt", {}, "Initiative"), el("dd", {}, `${session.initiative} (inferred)`)],
      session.titleOrigin === "model" && [el("dt", {}, "Name"), el("dd", {}, "written by the model")],
      session.created && [el("dt", {}, "Started"), el("dd", {}, when(session.created))],
      el("dt", {}, "Resume with"),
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
    el("h3", {}, "Linked objects"),
    session.objects.length === 0 && el("p", { class: "muted" }, "None found in this session."),
    byKind
      .filter((group) => group.edges.length > 0)
      .map((group) =>
        // Mentions are many and weak; they stay folded until asked for.
        group.kind === "mentioned"
          ? el(
              "details",
              {},
              el("summary", {}, `${LINKS.mentioned.heading} (${group.edges.length})`),
              chips(group.edges),
            )
          : [el("h4", {}, LINKS[group.kind].heading), chips(group.edges)],
      ),
    el("h3", {}, "Related sessions"),
    session.related.length === 0 && el("p", { class: "muted" }, "None."),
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
  else body.append(el("button", { class: "plain", onclick: () => load(false) }, "Show the text"));
  return el(
    "li",
    {},
    el(
      "div",
      { class: "meta" },
      [
        LINKS[sighting.kind].tag,
        sighting.transcript === "session" ? null : `subagent ${sighting.transcript}`,
        sighting.at && when(sighting.at),
      ]
        .filter(Boolean)
        .join(" · "),
    ),
    body,
  );
}

function objectPanel(detail, scope) {
  const resolution = detail.resolution;
  const source = resolution?.resolved;
  let eager = EAGER_EXCERPTS;
  return [
    el("p", { class: "eyebrow" }, `${KIND[detail.kind]}${detail.inferred ? ", inferred" : ""}`),
    el("h2", {}, el("span", { class: `dot ${detail.state}` }), detail.title),
    el(
      "div",
      { class: "meta" },
      detail.url ? link(detail.url, detail.url) : "No address: known only from pasted text.",
    ),
    el(
      "dl",
      {},
      field("State", detail.state === "unknown" ? null : detail.state),
      field("Author", source?.author),
      field("Created", source?.createdAt && when(source.createdAt)),
      field("Updated", source?.updatedAt && when(source.updatedAt)),
      field("Key", detail.key),
      field(
        "Title from",
        { source: "GitHub", inferred: "the model", fallback: "the key; nothing describes it yet" }[
          detail.titleSource
        ],
      ),
      field("Inferred", detail.inference ? detail.inference.fields.join(" and ") : null),
      field("Inferred from", detail.inference?.basis),
      field("Participants", detail.inference?.participants.join(", ")),
      field("Channel", detail.inference?.channel),
      field("Model", detail.inference?.model),
      field("Looked up", detail.fetchedAt ? when(detail.fetchedAt * 1000) : null),
      field("Lookup result", resolution?.unresolved?.reason),
    ),
    el("h3", {}, "Sessions that link it"),
    detail.sessions.map((entry) => [
      el(
        "h4",
        {},
        el(
          "button",
          { class: "plain", onclick: () => select({ type: "session", id: entry.session, scope }) },
          entry.title,
        ),
        el("span", { class: `tag ${entry.kind}` }, LINKS[entry.kind].tag),
        entry.count > 1 && el("span", { class: "muted" }, ` seen ${entry.count} times`),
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
        el("summary", {}, "Record from GitHub"),
        el("pre", {}, JSON.stringify(source.record, null, 2)),
      ),
  ];
}

/** Tool calls the reader unfolded, so that a refresh leaves them open. */
const unfolded = new Set();

/**
 * The conversation in the panel: `key` names the session, `turns` is what
 * has been read (null until the first answer), `earlier` reads the page
 * before them, `seen` is the session's change time when last read, and
 * `drawn` is what the panel shows.
 */
let chat = null;

function toolStep(tool, key, running) {
  return el(
    "details",
    { class: `tool${tool.failed ? " failed" : ""}`, open: unfolded.has(key), "data-key": key },
    el(
      "summary",
      {},
      el("span", { class: "tool-name" }, tool.name),
      (tool.intent ?? tool.detail).split("\n", 1)[0],
      tool.failed && el("span", { class: "tag bad" }, "failed"),
      tool.result === null && running && el("span", { class: "tag" }, "running"),
    ),
    el("pre", {}, tool.detail),
    tool.result !== null && el("pre", {}, tool.result || "(no output)"),
  );
}

function turnNode(turn, running) {
  const cut = el("p", { class: "muted" }, "Cut here; the terminal has the rest.");
  if (turn.role === "user") {
    return el(
      "div",
      { class: "turn user" },
      el("div", { class: "who" }, "You", turn.at && ` · ${when(turn.at)}`),
      el("div", { class: "text" }, turn.text),
      turn.truncated && cut,
    );
  }
  return el(
    "div",
    { class: "turn assistant" },
    turn.earlierSteps > 0 &&
      el("p", { class: "muted" }, `${plural(turn.earlierSteps, "earlier step")} of this turn not shown.`),
    turn.steps.map((step, index) =>
      step.kind === "text"
        ? [el("div", { class: "text" }, step.text), step.truncated && cut.cloneNode(true)]
        : toolStep(step, `${turn.id}:${turn.earlierSteps + index}`, running),
    ),
    turn.stopReason && el("p", { class: "muted" }, `This turn ended early: ${turn.stopReason}.`),
  );
}

/** Draws the conversation; `grewAbove` says earlier turns were just added. */
function drawChat(session, grewAbove) {
  const body = $("panel-body");
  const drawn = JSON.stringify([chat.turns, chat.earlier, chat.failed, session.activity]);
  if (chat.drawn === drawn) return;
  const first = chat.drawn === null;
  chat.drawn = drawn;
  const fromEnd = body.scrollHeight - body.scrollTop;
  const atEnd = fromEnd - body.clientHeight < 40;
  const last = chat.turns[chat.turns.length - 1];
  body.replaceChildren(
    ...[
      chat.earlier &&
        el("button", { class: "plain", onclick: () => loadEarlier(session) }, "Show earlier turns"),
      chat.turns.length === 0 &&
        !chat.failed &&
        el("p", { class: "muted" }, "Nothing said in this session yet."),
      chat.turns.map((turn) => turnNode(turn, turn === last && session.activity === "working")),
      chat.failed && el("p", { class: "muted" }, `Could not read the conversation (${chat.failed}).`),
    ]
      .flat(3)
      .filter(Boolean),
    partialNode,
  );
  // Stay at the latest turn when the reader was there; else hold still.
  if (first || atEnd) body.scrollTop = body.scrollHeight;
  else if (grewAbove) body.scrollTop = body.scrollHeight - fromEnd;
  // The page was too short to bring the panel up until the turns were in it.
  if (first && state.selection && NARROW.matches) $("panel").scrollIntoView();
}

/**
 * What the session's assistant is writing. It sits below the turns as a node
 * of its own, so that it can change several times a second without the turns
 * being drawn again.
 */
const partialNode = el("div", { class: "turn assistant partial" });

function drawPartial(session) {
  const body = $("panel-body");
  const text = state.partial?.session === session.id ? state.partial.text : "";
  const atEnd = body.scrollHeight - body.scrollTop - body.clientHeight < 40;
  partialNode.hidden = !text && state.links.get(session.id) !== true;
  partialNode.replaceChildren(
    text ? el("div", { class: "text" }, text) : el("p", { class: "muted" }, "Working…"),
  );
  if (atEnd) body.scrollTop = body.scrollHeight;
}

/** Messages being typed, by session: looking at another session loses nothing. */
const drafts = new Map();
/** The session the reply box belongs to, and whether a message is on its way. */
let composing = null;
let sending = false;
/**
 * The message last sent whose arrival is not known: `{ session, text, id }`.
 * Sending the same text again reuses the id, and the session takes a message
 * under one id only once.
 */
let attempt = null;

/** Shows the reply box for an open session's conversation, and hides it otherwise. */
function drawComposer(session, scope) {
  const id = session && scope === "live" && state.tab === "chat" ? session.id : null;
  const text = $("composer-text");
  if (composing !== id) {
    if (composing) drafts.set(composing, text.value);
    text.value = (id && drafts.get(id)) || "";
    $("composer-status").textContent = "";
    composing = id;
  }
  $("composer").hidden = id === null;
  if (id === null) return;
  const connected = state.links.has(id);
  text.disabled = !connected;
  $("composer-send").disabled = !connected || sending;
  $("composer-stop").hidden = state.links.get(id) !== true;
  $("composer-note").hidden = connected;
  $("composer-note").textContent = connected
    ? ""
    : "This session can be read here but not answered: its terminal is not connected to switchboard. A session started before the switchboard extension was installed connects after a restart.";
}

/** Asks the daemon to act on the reply box's session; says why if it did not. */
async function act(action, body) {
  const id = composing;
  let ok = false;
  // No answer is not a refusal: the session may have acted, and sending
  // again could say it twice.
  let unsure = false;
  let error = null;
  try {
    const response = await fetch(`/api/sessions/${encodeURIComponent(id)}/${action}`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
    });
    ok = response.ok;
    unsure = response.status === 504;
    if (!ok) error = (await response.json().catch(() => null))?.error ?? `error ${response.status}`;
  } catch {
    // The request may have reached the daemon before the connection failed.
    unsure = true;
    error = "switchboard did not answer";
  }
  if (composing === id) {
    $("composer-status").textContent = !error
      ? ""
      : unsure
        ? `Unsure: ${error}. Trying again is safe: the session takes the same message once.`
        : `Not done: ${error}.`;
  }
  return { id, ok };
}

async function sendMessage() {
  const text = $("composer-text").value;
  if (!composing || sending || !text.trim()) return;
  sending = true;
  $("composer-send").disabled = true;
  $("composer-status").textContent = "Sending…";
  if (attempt?.session !== composing || attempt.text !== text) {
    attempt = { session: composing, text, id: crypto.randomUUID() };
  }
  const { id, ok } = await act("prompt", { text, id: attempt.id });
  if (ok) attempt = null;
  sending = false;
  if (ok && composing === id) {
    $("composer-text").value = "";
    $("panel-body").scrollTop = $("panel-body").scrollHeight;
  } else if (ok) {
    drafts.delete(id);
  }
  renderPanel();
}

const chatUrl = (selection) =>
  `/api/sessions/${encodeURIComponent(selection.id)}/conversation?scope=${selection.scope}`;

/** Reads the latest turns once the session has changed since the last read. */
async function refreshChat(selection, session) {
  const current = chat;
  if (current.loading || current.seen === session.modified) return;
  current.loading = true;
  const response = await fetch(chatUrl(selection));
  const page = response.ok ? await response.json() : null;
  current.loading = false;
  if (chat !== current) return;
  current.seen = session.modified;
  current.failed = page ? null : response.status;
  // Pages read earlier stay above the turn where the latest page begins.
  const at = current.turns?.findIndex((turn) => turn.id === page?.turns[0]?.id) ?? -1;
  if (page && at > 0) {
    current.turns = [...current.turns.slice(0, at), ...page.turns];
  } else if (page) {
    current.turns = page.turns;
    current.earlier = page.earlier;
  }
  current.turns ??= [];
  // The message that was being written is now among the turns.
  if (page && state.partial?.done && state.partial.session === selection.id) state.partial = null;
  drawChat(session, false);
  drawPartial(session);
  // The session may have moved on while this read was under way.
  renderPanel();
}

async function loadEarlier(session) {
  const current = chat;
  const selection = shownSelection();
  if (!current?.earlier || current.loading) return;
  current.loading = true;
  const response = await fetch(`${chatUrl(selection)}&before=${current.earlier}`);
  const page = response.ok ? await response.json() : null;
  current.loading = false;
  if (chat !== current) return;
  if (page) {
    current.turns = [...page.turns, ...current.turns];
    current.earlier = page.earlier;
  } else {
    current.failed = response.status;
  }
  drawChat(session, true);
}

/** The session in the panel and the list it was opened from, if one is shown. */
function shownSession() {
  const selection = shownSelection();
  const data = selection && scopeData(selection.scope);
  const session =
    selection?.type === "session" ? data?.sessions.find((s) => s.id === selection.id) : null;
  return { selection, data, session };
}

async function renderPanel() {
  const head = $("panel-head");
  const body = $("panel-body");
  const { selection, data, session } = shownSession();
  drawComposer(session, selection?.scope);
  // `mode` names what the body shows, so the same thing is not drawn twice.
  const show = (mode, nodes) => {
    body.dataset.mode = mode;
    body.replaceChildren(...nodes.flat(3).filter(Boolean));
  };
  document.body.classList.toggle("wide", state.wide && Boolean(session));
  head.replaceChildren(...(session ? sessionHead(session, selection.scope) : []).flat(3).filter(Boolean));
  const key = selection ? `${selection.scope}:${selection.id}` : "";
  if (!(session && state.tab === "chat")) chat = null;
  if (!selection) {
    show("none", [el("p", { class: "muted" }, "No open sessions.")]);
  } else if (selection.type === "session" && !session) {
    show("none", [
      el("p", { class: "muted" }, data ? "This session is no longer listed." : "Loading…"),
    ]);
  } else if (session && state.tab === "details") {
    show(`details:${key}`, sessionDetails(session, selection.scope));
  } else if (session) {
    if (chat?.key !== key) {
      chat = { key, turns: null, earlier: null, seen: null, failed: null, drawn: null, loading: false };
      show(`chat:${key}`, [el("p", { class: "muted" }, "Loading…")]);
    } else if (chat.turns) {
      drawChat(session, false);
      drawPartial(session);
    }
    refreshChat(selection, session);
  } else {
    // An open object stays as loaded while the graph refreshes underneath,
    // so its excerpts and scroll position hold still.
    if (body.dataset.mode === `object:${key}` || !data) return;
    const response = await fetch(`/api/objects/${selection.id}?scope=${selection.scope}`);
    if (state.selection !== selection) return;
    if (!response.ok) {
      show("none", [
        el("p", { class: "muted" }, "This object is no longer linked to a listed session."),
      ]);
      return;
    }
    const detail = await response.json();
    if (state.selection !== selection) return;
    show(`object:${key}`, objectPanel(detail, selection.scope));
  }
}

/** Marks the shown node and its links in the map. */
function markGraph() {
  const svg = $("graph").querySelector("svg");
  if (!svg) return;
  const shown = shownSelection();
  const selection = shown?.scope === "live" ? shown : null;
  const key = selection?.type === "session" ? "session" : "object";
  let any = false;
  for (const node of svg.querySelectorAll("[data-session], [data-object]")) {
    const hit =
      selection !== null &&
      (node.dataset[key] === selection.id ||
        (key === "session" && node.dataset.other === selection.id));
    node.classList.toggle("on", hit);
    any ||= hit && !node.classList.contains("node");
  }
  // Fade the other links only when the shown node has links of its own.
  svg.classList.toggle("focused", any);
}

async function loadGraphDrawing() {
  const query = new URLSearchParams({ min: $("strength").value, group: folderFilter() });
  const response = await fetch(`/graph.svg?${query}`);
  if (!response.ok) return;
  const parsed = new DOMParser().parseFromString(await response.text(), "image/svg+xml");
  if (parsed.querySelector("parsererror")) {
    $("graph").replaceChildren(el("p", { class: "muted" }, "The map could not be drawn."));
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

function renderFolders() {
  const menu = $("folder");
  const wanted = menu.value;
  const keys = groups(state.graph.sessions).map((group) => group.key);
  menu.replaceChildren(
    el("option", { value: "" }, "all"),
    ...keys.map((key) => el("option", { value: key }, key)),
  );
  menu.value = keys.includes(wanted) ? wanted : "";
}

function renderList(container, data, scope, empty) {
  const listed = groups(data.sessions).filter((group) => !folderFilter() || group.key === folderFilter());
  container.replaceChildren(
    ...(listed.length > 0
      ? listed.flatMap((group) => [
          folderHeading(group),
          ...group.sessions.map((session) => sessionCard(session, scope)),
        ])
      : [el("p", { class: "empty" }, empty)]),
  );
}

function render() {
  const graph = state.graph;
  if (!graph) return;
  // The counts describe what the map shows under the two filters.
  const listed = graph.sessions.filter((s) => !folderFilter() || groupKey(s) === folderFilter());
  const strong = (edge) => ORDER.indexOf(edge.kind) >= minStrength();
  const linked = new Set(listed.flatMap((s) => s.objects.filter(strong).map((edge) => edge.object)));
  const all = new Set(listed.flatMap((s) => s.objects.map((edge) => edge.object)));
  const weaker = all.size - linked.size;
  $("status").textContent = [
    `${plural(listed.length, "open session")} in ${plural(groups(listed).length, "folder")}`,
    plural(linked.size, "linked object"),
    weaker > 0 && `${weaker} more with weaker links, hidden`,
  ]
    .filter(Boolean)
    .join(" · ");
  const notice = $("notice");
  notice.hidden = !graph.leaseError;
  notice.textContent = graph.leaseError
    ? `Cannot tell which sessions are open: ${graph.leaseError}`
    : "";
  renderList($("sessions"), graph, "live", "No open sessions.");
  $("history").hidden = graph.historyCount === 0;
  $("history-summary").textContent =
    `Closed in the last ${graph.historyDays} days: ${plural(graph.historyCount, "session")}`;
  if (state.history) renderList($("history-sessions"), state.history, "history", "None in this folder.");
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

/**
 * Trades a token in the address for the sign-in cookie. The token is taken
 * out of the address first, so it stays out of the history and of bookmarks.
 */
async function signIn() {
  const match = /^#token=([0-9a-f]+)$/.exec(location.hash);
  if (!match) return;
  history.replaceState(null, "", location.pathname);
  await fetch("/api/login", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ token: match[1] }),
  });
}

async function load() {
  const response = await fetch("/api/graph");
  if (response.status === 401) {
    $("status").textContent = "Not signed in.";
    $("notice").hidden = false;
    $("notice").textContent =
      "This browser is not signed in. Run `switchboard login-url` in a terminal and open the address it prints.";
    return;
  }
  if (!response.ok) {
    $("status").textContent = `Could not load the graph (${response.status}).`;
    return;
  }
  const before = state.graph?.historyCount;
  state.graph = await response.json();
  // A session that just closed moved into the history list.
  if ($("history").open && before !== undefined && before !== state.graph.historyCount) loadHistory();
  renderFolders();
  render();
  loadGraphDrawing();
}

function selectionFromHash() {
  const match = /^#(session|object)=([\w:-]+)(&history)?$/.exec(location.hash);
  return match ? { type: match[1], id: match[2], scope: match[3] ? "history" : "live" } : null;
}

function adoptHash() {
  state.selection = selectionFromHash();
  render();
}

$("strength").addEventListener("change", () => {
  render();
  loadGraphDrawing();
});
$("folder").addEventListener("change", () => {
  // A chosen session the filter takes off the map gives way to the first
  // session that is on it.
  const chosen = state.selection;
  const session =
    chosen?.type === "session" && chosen.scope === "live"
      ? state.graph?.sessions.find((s) => s.id === chosen.id)
      : null;
  if (session && folderFilter() && groupKey(session) !== folderFilter()) {
    select(null);
  } else {
    render();
  }
  loadGraphDrawing();
});
$("graph").addEventListener("click", activateGraphNode);
$("graph").addEventListener("keydown", activateGraphNode);
// `toggle` does not bubble, so it is caught on the way down.
$("panel-body").addEventListener(
  "toggle",
  (event) => {
    const key = event.target.dataset?.key;
    if (!key) return;
    if (event.target.open) unfolded.add(key);
    else unfolded.delete(key);
  },
  true,
);
$("history").addEventListener("toggle", () => {
  if ($("history").open) loadHistory();
});
window.addEventListener("hashchange", async () => {
  if (!location.hash.startsWith("#token=")) return adoptHash();
  // The sign-in address was opened in a tab that already shows the page.
  await signIn();
  location.reload();
});

$("composer").addEventListener("submit", (event) => {
  event.preventDefault();
  sendMessage();
});
$("composer-text").addEventListener("keydown", (event) => {
  // Enter sends; Shift+Enter starts a line; Enter that picks a word from an
  // input method does neither.
  if (event.key !== "Enter" || event.shiftKey || event.isComposing) return;
  event.preventDefault();
  sendMessage();
});
$("composer-stop").addEventListener("click", () => act("abort", {}));

signIn().then(() => {
  const events = new EventSource("/api/events");
  events.addEventListener("version", (event) => {
    if (!state.graph || Number(event.data) !== state.graph.version) load();
    else render();
  });
  events.addEventListener("links", (event) => {
    state.links = new Map(JSON.parse(event.data).map((link) => [link.session, link.working]));
    // A turn that ended without a message leaves nothing being written.
    if (state.partial && state.links.get(state.partial.session) !== true) state.partial = null;
    renderPanel();
  });
  events.addEventListener("partial", (event) => {
    const partial = JSON.parse(event.data);
    // Empty text says the message is finished. What was shown stays until
    // the finished message has been read, so the text does not blink.
    if (partial.text) state.partial = partial;
    else if (state.partial?.session === partial.session) state.partial.done = true;
    const { session } = shownSession();
    if (session && chat?.turns) drawPartial(session);
  });
  events.onerror = () => {
    // A browser that is not signed in is told so when the graph loads.
    if (state.graph) $("status").textContent = "Disconnected from switchboard; retrying…";
  };
  load().then(adoptHash);
});

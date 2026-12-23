"use strict";

// Pure bidirectional graph indexing and focus-rooted re-topological layout
// shared by `app.js` and `tests/graph.test.ts`.

/** What each session activity is called on screen. */
const ACTIVITY = {
  waitingOnUser: "waiting on you",
  working: "working",
  idle: "idle",
  unknown: "state unknown",
  interrupted: "interrupted",
  closed: "closed",
};

const RELATION_LABEL = {
  pinned: "pinned",
  created: "created",
  branch: "branch PR",
  acted: "changed",
  pasted: "pasted",
  viewed: "looked at",
  mentioned: "mentioned",
  stackedOn: "stacked on",
  closes: "closes",
  checkedOutIn: "checked out",
  discussedIn: "discussed",
  runsIn: "runs in",
  contains: "contains",
  produced: "wrote",
  belongsTo: "in stream",
  lineage: "lineage",
  supersedes: "superseded",
  overlap: "overlap",
  linked: "linked",
};

const RELATION_COLOR = {
  pinned: "created",
  created: "created",
  branch: "branch",
  acted: "acted",
  pasted: "pasted",
  viewed: "viewed",
  mentioned: "mentioned",
  stackedOn: "branch",
  closes: "created",
  checkedOutIn: "branch",
  discussedIn: "pasted",
  runsIn: "viewed",
  contains: "viewed",
  produced: "acted",
  belongsTo: "viewed",
  lineage: "rel",
  supersedes: "rel",
  overlap: "overlap",
  linked: "created",
};

function nodeUriOf(target) {
  if (!target || !target.type || !target.id) return null;
  if (
    target.type === "session" ||
    target.type === "object" ||
    target.type === "worktree" ||
    target.type === "artifact" ||
    target.type === "workstream" ||
    target.type === "project"
  ) {
    return `${target.type}:${target.id}`;
  }
  return null;
}

function parseNodeUri(uri) {
  if (typeof uri !== "string") return null;
  const idx = uri.indexOf(":");
  if (idx <= 0) return null;
  const type = uri.slice(0, idx);
  const id = uri.slice(idx + 1);
  if (!id) return null;
  if (
    type === "session" ||
    type === "object" ||
    type === "worktree" ||
    type === "artifact" ||
    type === "workstream" ||
    type === "project"
  ) {
    return { type, id };
  }
  return null;
}

function objectDotClass(obj) {
  if (!obj) return "unknown";
  if (obj.kind === "pullRequest" && (obj.state === "open" || obj.state === "draft")) {
    if (obj.ciState === "failure") return "ci-failure";
    if (obj.reviewDecision === "changesRequested") return "ci-failure";
    if (obj.ciState === "pending") return "ci-pending";
  }
  return obj.state || "unknown";
}

function clipText(str, max) {
  const clean = String(str ?? "").replace(/\s+/g, " ").trim();
  if (max <= 0) return "";
  if (clean.length <= max) return clean;
  const chars = Array.from(clean);
  if (chars.length <= max) return clean;
  return `${chars.slice(0, Math.max(1, max - 1)).join("").trimEnd()}…`;
}

/**
 * Indexes every cataloged node in `graph` by canonical URI (`session:<id>`,
 * `object:<id>`, `worktree:<id>`, `artifact:<id>`, `workstream:<id>`).
 */
function indexGraphNodes(graph) {
  const nodes = new Map();
  if (!graph) return nodes;

  for (const s of graph.sessions ?? []) {
    const uri = `session:${s.id}`;
    // The harness is the node's badge already.
    const subParts = [s.branch || s.folder, ACTIVITY[s.activity] ?? s.activity];
    nodes.set(uri, {
      uri,
      type: "session",
      id: s.id,
      kind: s.harness,
      label: s.title,
      sub: subParts.filter(Boolean).join(" · "),
      badge: s.harness,
      dotClass: s.activity || "idle",
      live: s.liveness === "live",
      superseded: Boolean(s.supersededBy),
      url: null,
      data: s,
    });
  }

  for (const o of graph.objects ?? []) {
    const uri = `object:${o.id}`;
    const kindBadge =
      o.kind === "pullRequest"
        ? "PR"
        : o.kind === "issue"
          ? "Issue"
          : o.kind === "slackThread"
            ? "Slack"
            : o.kind === "commit"
              ? "Commit"
              : o.kind === "link"
                ? "Link"
                : "GitHub";
    const subParts = [
      o.repository,
      o.state !== "unknown" && o.state,
      o.ciState && `CI ${o.ciState}`,
      o.unresolvedThreads > 0 && `${o.unresolvedThreads} unresolved thread${o.unresolvedThreads === 1 ? "" : "s"}`,
      o.authored && "mine",
      o.reviewRequested && "review",
    ];
    nodes.set(uri, {
      uri,
      type: "object",
      id: o.id,
      kind: o.kind,
      label: o.label,
      sub: subParts.filter(Boolean).join(" · "),
      badge: kindBadge,
      dotClass: objectDotClass(o),
      live: o.state === "open" || o.state === "draft",
      superseded: false,
      url: o.url ?? null,
      data: o,
    });
  }

  for (const wt of graph.worktrees ?? []) {
    const uri = `worktree:${wt.id}`;
    const subParts = [
      wt.branch,
      wt.dirtyCount > 0 ? `${wt.dirtyCount} uncommitted` : "clean",
      wt.sessions?.length > 0 && `${wt.sessions.length} session${wt.sessions.length === 1 ? "" : "s"}`,
    ];
    nodes.set(uri, {
      uri,
      type: "worktree",
      id: wt.id,
      kind: "worktree",
      label: wt.folder,
      sub: subParts.filter(Boolean).join(" · "),
      badge: "Worktree",
      dotClass: wt.dirtyCount > 0 ? "ci-pending" : "open",
      live: (wt.sessions?.length ?? 0) > 0,
      superseded: false,
      url: null,
      data: wt,
    });
  }

  for (const art of graph.artifacts ?? []) {
    const uri = `artifact:${art.id}`;
    nodes.set(uri, {
      uri,
      type: "artifact",
      id: art.id,
      kind: art.kind,
      label: art.title,
      sub: art.displayPath,
      badge: art.kind,
      dotClass: "open",
      live: true,
      superseded: false,
      url: null,
      data: art,
    });
  }

  for (const ws of graph.workstreams ?? []) {
    const uri = `workstream:${ws.id}`;
    nodes.set(uri, {
      uri,
      type: "workstream",
      id: ws.id,
      kind: "workstream",
      label: ws.name,
      sub: `${ws.sessions?.length ?? 0} session${ws.sessions?.length === 1 ? "" : "s"} · ${ws.status}`,
      badge: "Stream",
      dotClass: ws.overlaps > 0 ? "ci-pending" : "open",
      live: ws.status === "active",
      superseded: false,
      url: null,
      data: ws,
    });
  }

  for (const p of graph.projects ?? []) {
    const uri = `project:${p.id}`;
    const sCount = p.sessions?.length ?? 0;
    const pCount = p.prs?.length ?? 0;
    const subParts = [
      sCount > 0 && `${sCount} session${sCount === 1 ? "" : "s"}`,
      pCount > 0 && `${pCount} PR${pCount === 1 ? "" : "s"}`,
      ...(p.repositories ?? []).slice(0, 2),
    ];
    nodes.set(uri, {
      uri,
      type: "project",
      id: p.id,
      kind: "project",
      label: p.name,
      sub: subParts.filter(Boolean).join(" · "),
      badge: "Project",
      dotClass: (p.attention ?? 0) > 0 ? "ci-pending" : "open",
      live: sCount > 0 || pCount > 0,
      superseded: false,
      url: null,
      data: p,
    });
  }

  return nodes;
}

/** Strict deterministic total order for parallel edges: manual > weight > main > kind > label. */
function isStrongerEdge(candidate, prev) {
  if (!prev) return true;
  const candManual = candidate.manual ? 1 : 0;
  const prevManual = prev.manual ? 1 : 0;
  if (candManual !== prevManual) return candManual > prevManual;
  const candWeight = candidate.weight ?? 0;
  const prevWeight = prev.weight ?? 0;
  if (candWeight !== prevWeight) return candWeight > prevWeight;
  const candMain = candidate.main ? 1 : 0;
  const prevMain = prev.main ? 1 : 0;
  if (candMain !== prevMain) return candMain > prevMain;
  const candKind = String(candidate.kind ?? "");
  const prevKind = String(prev.kind ?? "");
  if (candKind !== prevKind) return candKind < prevKind;
  return String(candidate.label ?? "") < String(prev.label ?? "");
}

const graphAdjacencyCache = new WeakMap();

/**
 * Builds symmetric adjacency lists from `graph.edges`. Falls back to deriving
 * edges from `sessions[].objects` / `worktrees` / `artifacts` if `graph.edges`
 * is absent (e.g. legacy snapshots). Memoized per `(graph, includeMentioned)`.
 */
function buildGraphAdjacency(graph, opts = {}) {
  const includeMentioned = Boolean(opts.includeMentioned);
  if (graph && typeof graph === "object") {
    let entry = graphAdjacencyCache.get(graph);
    const slot = includeMentioned ? "withMentioned" : "withoutMentioned";
    if (entry?.[slot]) return entry[slot];
    const built = buildGraphAdjacencyUncached(graph, includeMentioned);
    if (!entry) {
      entry = {};
      graphAdjacencyCache.set(graph, entry);
    }
    entry[slot] = built;
    return built;
  }
  return buildGraphAdjacencyUncached(graph, includeMentioned);
}

function buildGraphAdjacencyUncached(graph, includeMentioned) {
  const nodes = indexGraphNodes(graph);
  const adj = new Map();
  for (const uri of nodes.keys()) adj.set(uri, []);

  let rawEdges = Array.isArray(graph?.edges) ? graph.edges : [];
  if (rawEdges.length === 0 && graph) {
    rawEdges = [];
    for (const s of graph.sessions ?? []) {
      for (const se of s.objects ?? []) {
        rawEdges.push({
          from: `session:${s.id}`,
          to: `object:${se.object}`,
          kind: se.kind,
          main: Boolean(se.main),
          weight: se.kind === "mentioned" ? 1 : 5,
          manual: se.kind === "pinned",
        });
      }
      if (s.worktree) {
        rawEdges.push({
          from: `session:${s.id}`,
          to: `worktree:${s.worktree.id}`,
          kind: "runsIn",
          main: true,
          weight: 5,
        });
      }
    }
    for (const art of graph.artifacts ?? []) {
      for (const sid of art.sessions ?? []) {
        rawEdges.push({
          from: `session:${sid}`,
          to: `artifact:${art.id}`,
          kind: "produced",
          main: true,
          weight: 5,
        });
      }
    }
  }

  // Deduplicate parallel edges between the same pair by keeping the strongest.
  const bestByPair = new Map();
  for (const e of rawEdges) {
    if (!e || !nodes.has(e.from) || !nodes.has(e.to) || e.from === e.to) continue;
    if (!includeMentioned && e.kind === "mentioned" && !e.main) continue;
    const pairKey = e.from < e.to ? `${e.from}|${e.to}|${e.kind}` : `${e.to}|${e.from}|${e.kind}`;
    const prev = bestByPair.get(pairKey);
    if (isStrongerEdge(e, prev)) {
      bestByPair.set(pairKey, e);
    }
  }

  for (const e of bestByPair.values()) {
    const outLabel = e.label ?? null;
    // Lineage labels name the neighbor relative to the source; flip them on the reverse entry.
    const inLabel =
      e.kind === "lineage"
        ? outLabel === "parent"
          ? "child"
          : outLabel === "child"
            ? "parent"
            : outLabel
        : outLabel;
    adj.get(e.from).push({
      neighbor: e.to,
      direction: "out",
      kind: e.kind,
      weight: e.weight ?? 3,
      main: Boolean(e.main),
      label: outLabel,
      manual: Boolean(e.manual),
    });
    adj.get(e.to).push({
      neighbor: e.from,
      direction: "in",
      kind: e.kind,
      weight: e.weight ?? 3,
      main: Boolean(e.main),
      label: inLabel,
      manual: Boolean(e.manual),
    });
  }

  return { nodes, adj };
}

/**
 * Classifies whether a 1-hop neighbor belongs on the Upstream/Context side
 * (left) or the Active/Execution side (right) when re-topologically sorting
 * the graph around `focusNode`.
 */
function classifySide(focusNode, neighborNode, edge) {
  // Stacked PRs: base PR goes Left (upstream), child stacked PR goes Right (downstream).
  if (edge.kind === "stackedOn") {
    return edge.direction === "out" ? "left" : "right";
  }
  // Closes: issue closed by PR goes Left (why this PR exists); PR closing an issue goes Right.
  if (edge.kind === "closes") {
    return edge.direction === "out" ? "left" : "right";
  }
  // Supersession (`donor -> survivor`): donor goes Left (upstream), survivor goes Right.
  if (edge.kind === "supersedes") {
    return edge.direction === "in" ? "left" : "right";
  }
  // Lineage: parent goes Left (upstream), child goes Right (downstream).
  if (edge.kind === "lineage") {
    if (edge.label === "parent") return "left";
    if (edge.label === "child") return "right";
    return edge.direction === "in" ? "left" : "right";
  }
  // Workstream and Project are always context grouping on Left (unless focused on them).
  if (
    (neighborNode.type === "workstream" && focusNode.type !== "workstream") ||
    (neighborNode.type === "project" && focusNode.type !== "project")
  ) {
    return "left";
  }
  // When focused on a Project: PRs, Issues, Slack & Artifacts go Left; Sessions & Worktrees go Right.
  if (focusNode.type === "project") {
    if (neighborNode.type === "session" || neighborNode.type === "worktree") {
      return "right";
    }
    return "left";
  }
  // When focused on a PR / Issue / Commit:
  // Upstream context = Slack threads, Issues, Plan/Doc Artifacts; Execution = Sessions, Worktrees.
  if (focusNode.type === "object" && focusNode.kind !== "slackThread") {
    if (
      neighborNode.type === "session" ||
      neighborNode.type === "worktree" ||
      neighborNode.kind === "pullRequest"
    ) {
      return "right";
    }
    return "left";
  }
  // When focused on a Slack thread: sessions & PRs acting on it go Right!
  if (focusNode.type === "object" && focusNode.kind === "slackThread") {
    if (neighborNode.type === "session" || neighborNode.type === "object") {
      return "right";
    }
    return "left";
  }
  // When focused on a Session:
  // Upstream context = Slack threads, Issues, Worktree, Workstream;
  // Execution/Outputs = PRs, Produced Artifacts, Commits, Overlapping/Child Sessions.
  if (focusNode.type === "session") {
    if (
      neighborNode.kind === "slackThread" ||
      neighborNode.kind === "issue" ||
      neighborNode.type === "worktree" ||
      neighborNode.type === "workstream"
    ) {
      return "left";
    }
    return "right";
  }
  // When focused on a Worktree: PRs checked out here go Left, Sessions & Artifacts go Right.
  if (focusNode.type === "worktree") {
    if (neighborNode.type === "object") return "left";
    return "right";
  }
  // When focused on an Artifact: containing Worktree goes Left, Sessions & PRs go Right.
  if (focusNode.type === "artifact") {
    if (neighborNode.type === "worktree") return "left";
    return "right";
  }
  return "right";
}

function nodePriority(node, edge) {
  const typeRank =
    node.type === "session"
      ? node.live && !node.superseded
        ? 0
        : 2
      : node.kind === "pullRequest"
        ? 1
        : node.type === "worktree"
          ? 2
          : node.kind === "slackThread"
            ? 1
            : 3;
  const actRank =
    node.type === "session"
      ? node.data?.activity === "waitingOnUser"
        ? 0
        : node.data?.activity === "working"
          ? 1
          : 2
      : 1;
  return [
    edge?.manual ? 0 : 1,
    -(edge?.weight ?? 0),
    typeRank,
    actRank,
    node.label.toLowerCase(),
  ];
}

function cmpTuple(a, b) {
  for (let i = 0; i < Math.min(a.length, b.length); i += 1) {
    if (a[i] < b[i]) return -1;
    if (a[i] > b[i]) return 1;
  }
  return 0;
}

/**
 * Re-topologically sorts the graph centered on `focusUri`, partitioning
 * 1-hop neighbors into Upstream Context (left) and Active Execution (right),
 * plus optional 2-hop transitive neighbors in an outer column, and computing
 * deterministic collision-free SVG coordinates.
 */
function retopologizeAround(graph, focusUri, opts = {}) {
  const maxDepth = opts.maxDepth ?? 2;
  const includeMentioned = Boolean(opts.includeMentioned);
  const { nodes, adj } = buildGraphAdjacency(graph, { includeMentioned });
  const focus = nodes.get(focusUri);
  if (!focus) return null;

  const hop1Edges = adj.get(focusUri) ?? [];
  // Collapse multiple edge kinds to the same 1-hop neighbor into its strongest edge.
  const hop1Map = new Map();
  for (const e of hop1Edges) {
    const prev = hop1Map.get(e.neighbor);
    if (isStrongerEdge(e, prev)) {
      hop1Map.set(e.neighbor, e);
    }
  }

  const leftList = [];
  const rightList = [];
  for (const [uri, edge] of hop1Map.entries()) {
    const n = nodes.get(uri);
    if (!n) continue;
    const side = classifySide(focus, n, edge);
    const entry = { node: n, edge, depth: 1, via: null };
    if (side === "left") leftList.push(entry);
    else rightList.push(entry);
  }
  leftList.sort((a, b) => cmpTuple(nodePriority(a.node, a.edge), nodePriority(b.node, b.edge)));
  rightList.sort((a, b) => cmpTuple(nodePriority(a.node, a.edge), nodePriority(b.node, b.edge)));

  // Limit per-column count for visual clarity while returning ALL neighbors for cards.
  const MAX_COL = 10;
  const visLeft = leftList.slice(0, MAX_COL);
  const visRight = rightList.slice(0, MAX_COL);

  // 2-hop transitive neighbors (e.g. Slack -> Sessions -> PRs/Worktrees).
  const hop2Map = new Map();
  if (maxDepth >= 2) {
    const visRightIdx = new Map(visRight.map((e, idx) => [e.node.uri, idx]));
    for (const parent of visRight) {
      // Avoid fanning out through broad container nodes in 2-hop view.
      if (parent.node.type === "workstream" || parent.node.type === "project") continue;
      // Keep only the strongest edge per (parent, neighbor) pair so parallel edges never stack.
      const bestFromParent = new Map();
      for (const e2 of adj.get(parent.node.uri) ?? []) {
        if (e2.neighbor === focusUri || hop1Map.has(e2.neighbor)) continue;
        // Skip noisy `mentioned` or low-weight `belongsTo` on 2nd hop.
        if (e2.kind === "mentioned" || e2.kind === "belongsTo") continue;
        if (!nodes.has(e2.neighbor)) continue;
        const prevEdge = bestFromParent.get(e2.neighbor);
        if (isStrongerEdge(e2, prevEdge)) bestFromParent.set(e2.neighbor, e2);
      }
      const parentRow = visRightIdx.get(parent.node.uri) ?? 0;
      for (const [neighborUri, e2] of bestFromParent.entries()) {
        const n2 = nodes.get(neighborUri);
        const existing = hop2Map.get(neighborUri);
        if (!existing) {
          hop2Map.set(neighborUri, {
            node: n2,
            edge: e2,
            depth: 2,
            parents: [{ uri: parent.node.uri, row: parentRow, edge: e2 }],
          });
        } else {
          existing.parents.push({ uri: parent.node.uri, row: parentRow, edge: e2 });
          if (isStrongerEdge(e2, existing.edge)) existing.edge = e2;
        }
      }
    }
  }

  const outerList = [...hop2Map.values()].sort((a, b) => {
    const meanA = a.parents.reduce((s, p) => s + p.row, 0) / a.parents.length;
    const meanB = b.parents.reduce((s, p) => s + p.row, 0) / b.parents.length;
    return meanA - meanB || cmpTuple(nodePriority(a.node, a.edge), nodePriority(b.node, b.edge));
  });
  const visOuter = outerList.slice(0, MAX_COL);

  // Deterministic SVG geometry: only render columns that have nodes!
  const hasLeft = visLeft.length > 0;
  const hasRight = visRight.length > 0;
  const hasOuter = visOuter.length > 0;

  const NODE_H = 44;
  const FOCUS_H = 58;
  const GAP_Y = 12;
  const PAD_X = 20;
  const PAD_TOP = 34;
  const PAD_BOT = 18;

  // To fit `opts.fitWidth`, the gaps give way first (down to 76px so edge labels
  // stay legible), then the side and focus widths down to readable floors; past
  // the floors the card scrolls sideways rather than scaling text down.
  const sideColumns = [hasLeft, hasRight, hasOuter].filter(Boolean).length;
  const natural = 2 * PAD_X + 312 + sideColumns * (264 + 108);
  let excess = opts.fitWidth > 0 ? Math.max(0, natural - opts.fitWidth) : 0;
  const gapCut = sideColumns > 0 ? Math.min(108 - 76, Math.ceil(excess / sideColumns)) : 0;
  const GAP_X = 108 - gapCut;
  excess = Math.max(0, excess - gapCut * sideColumns);
  const sideCut = sideColumns > 0 ? Math.min(264 - 200, Math.ceil(excess / (sideColumns + 1))) : 0;
  const NODE_W = 264 - sideCut;
  excess = Math.max(0, excess - sideCut * sideColumns);
  const FOCUS_W = Math.max(232, 312 - excess);

  const usedWidth = FOCUS_W + sideColumns * (NODE_W + GAP_X);
  const width = Math.max(usedWidth + 2 * PAD_X, 520);
  let curX = Math.max(PAD_X, Math.floor((width - usedWidth) / 2));
  const leftX = hasLeft ? curX : null;
  if (hasLeft) curX += NODE_W + GAP_X;
  const centerX = curX;
  curX += FOCUS_W;
  const rightX = hasRight ? curX + GAP_X : null;
  if (hasRight) curX += GAP_X + NODE_W;
  const outerX = hasOuter ? curX + GAP_X : null;

  const colHeight = (count) => (count > 0 ? count * NODE_H + (count - 1) * GAP_Y : 0);
  const contentH = Math.max(
    FOCUS_H,
    colHeight(visLeft.length),
    colHeight(visRight.length),
    colHeight(visOuter.length),
  );
  const height = PAD_TOP + contentH + PAD_BOT;

  const placeCol = (entries, x, colName) => {
    const h = colHeight(entries.length);
    const startY = PAD_TOP + (contentH - h) / 2;
    return entries.map((entry, idx) => ({
      uri: entry.node.uri,
      node: entry.node,
      edge: entry.edge,
      depth: entry.depth,
      col: colName,
      x,
      y: startY + idx * (NODE_H + GAP_Y),
      w: NODE_W,
      h: NODE_H,
    }));
  };

  const placedFocus = {
    uri: focus.uri,
    node: focus,
    edge: null,
    depth: 0,
    col: "focus",
    x: centerX,
    y: PAD_TOP + (contentH - FOCUS_H) / 2,
    w: FOCUS_W,
    h: FOCUS_H,
  };
  const placedLeft = hasLeft ? placeCol(visLeft, leftX, "left") : [];
  const placedRight = hasRight ? placeCol(visRight, rightX, "right") : [];
  const placedOuter = hasOuter ? placeCol(visOuter, outerX, "outer") : [];

  const placedByUri = new Map();
  placedByUri.set(placedFocus.uri, placedFocus);
  for (const p of [...placedLeft, ...placedRight, ...placedOuter]) {
    placedByUri.set(p.uri, p);
  }

  const links = [];
  for (const p of placedLeft) {
    links.push({
      fromUri: p.uri,
      toUri: placedFocus.uri,
      x1: p.x + p.w,
      y1: p.y + p.h / 2,
      x2: placedFocus.x,
      y2: placedFocus.y + placedFocus.h / 2,
      kind: p.edge.kind,
      color: RELATION_COLOR[p.edge.kind] ?? "viewed",
      label: p.edge.label || RELATION_LABEL[p.edge.kind] || p.edge.kind,
      manual: p.edge.manual,
      hop: 1,
    });
  }
  for (const p of placedRight) {
    links.push({
      fromUri: placedFocus.uri,
      toUri: p.uri,
      x1: placedFocus.x + placedFocus.w,
      y1: placedFocus.y + placedFocus.h / 2,
      x2: p.x,
      y2: p.y + p.h / 2,
      kind: p.edge.kind,
      color: RELATION_COLOR[p.edge.kind] ?? "viewed",
      label: p.edge.label || RELATION_LABEL[p.edge.kind] || p.edge.kind,
      manual: p.edge.manual,
      hop: 1,
    });
  }
  for (const entry of visOuter) {
    const targetBox = placedByUri.get(entry.node.uri);
    if (!targetBox) continue;
    for (const parent of entry.parents) {
      const parentBox = placedByUri.get(parent.uri);
      if (!parentBox) continue;
      links.push({
        fromUri: parentBox.uri,
        toUri: targetBox.uri,
        x1: parentBox.x + parentBox.w,
        y1: parentBox.y + parentBox.h / 2,
        x2: targetBox.x,
        y2: targetBox.y + targetBox.h / 2,
        kind: parent.edge.kind,
        color: RELATION_COLOR[parent.edge.kind] ?? "viewed",
        label: parent.edge.label || RELATION_LABEL[parent.edge.kind] || parent.edge.kind,
        manual: parent.edge.manual,
        hop: 2,
      });
    }
  }

  const columns = [];
  if (hasLeft) columns.push({ key: "left", label: "Context / Upstream", x: leftX, count: leftList.length });
  columns.push({ key: "focus", label: "Focus", x: centerX, count: 1 });
  if (hasRight) columns.push({ key: "right", label: "Direct / Execution", x: rightX, count: rightList.length });
  if (hasOuter) columns.push({ key: "outer", label: "2-Hop Connected", x: outerX, count: outerList.length });

  // Structured neighbor lists for the Focus View cards (untruncated).
  const allDirect = [...leftList, ...rightList];
  const neighbors = {
    sessions: allDirect.filter((e) => e.node.type === "session"),
    prs: allDirect.filter((e) => e.node.type === "object" && e.node.kind === "pullRequest"),
    objects: allDirect.filter((e) => e.node.type === "object" && e.node.kind !== "pullRequest"),
    worktrees: allDirect.filter((e) => e.node.type === "worktree"),
    artifacts: allDirect.filter((e) => e.node.type === "artifact"),
    workstreams: allDirect.filter((e) => e.node.type === "workstream"),
    transitive: outerList,
    totalDirect: allDirect.length,
    totalTransitive: outerList.length,
  };

  return {
    focus,
    width,
    height,
    columns,
    placed: [placedFocus, ...placedLeft, ...placedRight, ...placedOuter],
    links,
    neighbors,
    truncated: {
      left: Math.max(0, leftList.length - visLeft.length),
      right: Math.max(0, rightList.length - visRight.length),
      outer: Math.max(0, outerList.length - visOuter.length),
    },
  };
}

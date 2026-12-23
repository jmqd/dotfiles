import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import vm from "node:vm";

const page = vm.createContext({});
vm.runInContext(
  readFileSync(new URL("../web/graph.js", import.meta.url), "utf8"),
  page,
  { filename: "graph.js" },
);

function fromPage(name: string) {
  return (...args: unknown[]) => {
    const result = page[name](...args);
    return result === undefined ? undefined : JSON.parse(JSON.stringify(result));
  };
}

const nodeUriOf = fromPage("nodeUriOf");
const parseNodeUri = fromPage("parseNodeUri");
const objectDotClass = fromPage("objectDotClass");
const retopologizeAround = fromPage("retopologizeAround");

function sampleGraph() {
  return {
    sessions: [
      {
        id: "s1",
        harness: "omp",
        title: "Fix WAL handshake",
        branch: "feat/wal-child",
        folder: "~/src/turso",
        activity: "working",
        liveness: "live",
        objects: [],
      },
      {
        id: "s2",
        harness: "claude",
        title: "Investigate Slack report",
        branch: "main",
        folder: "~/src/turso",
        activity: "waitingOnUser",
        liveness: "live",
        objects: [],
      },
    ],
    objects: [
      {
        id: "pr-base",
        kind: "pullRequest",
        label: "#10 WAL framing",
        repository: "acme/turso",
        state: "open",
        ciState: "success",
        headBranch: "feat/wal-base",
        baseBranch: "main",
      },
      {
        id: "pr-child",
        kind: "pullRequest",
        label: "#11 WAL handshake",
        repository: "acme/turso",
        state: "open",
        ciState: "failure",
        unresolvedThreads: 2,
        authored: true,
        headBranch: "feat/wal-child",
        baseBranch: "feat/wal-base",
      },
      {
        id: "pr-grandchild",
        kind: "pullRequest",
        label: "#12 WAL telemetry",
        repository: "acme/turso",
        state: "draft",
        headBranch: "feat/wal-telemetry",
        baseBranch: "feat/wal-child",
      },
      {
        id: "issue-7",
        kind: "issue",
        label: "#7 Flaky handshake",
        repository: "acme/turso",
        state: "open",
      },
      {
        id: "slack-1",
        kind: "slackThread",
        label: "#eng: WAL timeouts",
        state: "open",
      },
      {
        id: "pr-noise",
        kind: "pullRequest",
        label: "#99 Unrelated mention",
        repository: "acme/turso",
        state: "open",
      },
    ],
    worktrees: [
      {
        id: "wt-1",
        folder: "~/src/turso-wal",
        path: "/u/src/turso-wal",
        branch: "feat/wal-child",
        dirtyCount: 3,
        sessions: ["s1"],
      },
    ],
    artifacts: [
      {
        id: "art-1",
        kind: "plan",
        title: "WAL Handshake Plan",
        displayPath: "~/plans/wal.md",
        sessions: ["s1"],
      },
    ],
    workstreams: [
      {
        id: "ws-1",
        name: "WAL Core",
        status: "active",
        sessions: ["s1"],
        objects: ["pr-child"],
        overlaps: 0,
      },
    ],
    edges: [
      { from: "object:pr-child", to: "object:pr-base", kind: "stackedOn", weight: 7, main: true },
      { from: "object:pr-grandchild", to: "object:pr-child", kind: "stackedOn", weight: 7, main: true },
      { from: "object:pr-child", to: "object:issue-7", kind: "closes", weight: 7, main: true },
      { from: "object:pr-child", to: "worktree:wt-1", kind: "checkedOutIn", weight: 6, main: true },
      { from: "session:s1", to: "object:pr-child", kind: "branch", weight: 8, main: true },
      { from: "session:s1", to: "worktree:wt-1", kind: "runsIn", weight: 5, main: true },
      { from: "session:s1", to: "artifact:art-1", kind: "produced", weight: 5, main: true },
      { from: "session:s1", to: "object:pr-noise", kind: "mentioned", weight: 1, main: false },
      { from: "object:slack-1", to: "object:pr-child", kind: "discussedIn", weight: 5, main: true },
      { from: "session:s2", to: "object:slack-1", kind: "pasted", weight: 6, main: true },
      { from: "session:s2", to: "object:issue-7", kind: "linked", weight: 10, main: true, manual: true, label: "tracking" },
      { from: "object:pr-child", to: "workstream:ws-1", kind: "belongsTo", weight: 2, main: false },
    ],
  };
}

test("URI helpers and object dot status classification", () => {
  assert.equal(nodeUriOf({ type: "object", id: "pr-1" }), "object:pr-1");
  assert.equal(nodeUriOf({ type: "overlap", id: "ov-1" }), null);
  assert.deepEqual(parseNodeUri("session:abc:123"), { type: "session", id: "abc:123" });
  assert.equal(parseNodeUri("unknown:abc"), null);

  assert.equal(
    objectDotClass({ kind: "pullRequest", state: "open", ciState: "failure" }),
    "ci-failure",
  );
  assert.equal(
    objectDotClass({ kind: "pullRequest", state: "open", reviewDecision: "changesRequested" }),
    "ci-failure",
  );
  assert.equal(
    objectDotClass({ kind: "pullRequest", state: "open", ciState: "pending" }),
    "ci-pending",
  );
  assert.equal(
    objectDotClass({ kind: "pullRequest", state: "merged", ciState: "failure" }),
    "merged",
  );
});

test("re-topologizes around a PR with context on left, execution on right, and 2-hop artifacts outer", () => {
  const layout = retopologizeAround(sampleGraph(), "object:pr-child", {
    maxDepth: 2,
    includeMentioned: false,
  });
  assert.ok(layout);
  assert.equal(layout.focus.uri, "object:pr-child");

  const byCol = (col: string) =>
    layout.placed.filter((p: { col: string }) => p.col === col).map((p: { uri: string }) => p.uri);

  const left = byCol("left");
  const right = byCol("right");
  const outer = byCol("outer");

  // Context / Upstream on the left: base PR, closed issue, Slack thread, workstream
  assert.ok(left.includes("object:pr-base"), `expected base PR on left, got ${left}`);
  assert.ok(left.includes("object:issue-7"), `expected closed issue on left, got ${left}`);
  assert.ok(left.includes("object:slack-1"), `expected Slack thread on left, got ${left}`);
  assert.ok(left.includes("workstream:ws-1"), `expected workstream on left, got ${left}`);

  // Direct / Execution on the right: live session, local worktree, child stacked PR
  assert.ok(right.includes("session:s1"), `expected session s1 on right, got ${right}`);
  assert.ok(right.includes("worktree:wt-1"), `expected worktree on right, got ${right}`);
  assert.ok(right.includes("object:pr-grandchild"), `expected child PR on right, got ${right}`);

  // 2-hop transitive: artifact produced by s1 (and NOT low-signal `mentioned` PR)
  assert.ok(outer.includes("artifact:art-1"), `expected 2-hop artifact outer, got ${outer}`);
  assert.ok(!outer.includes("object:pr-noise"), "must not include mentioned noise on 2nd hop");
});

test("a focus layout given a pane width fits every column inside it without overlaps", () => {
  const natural = retopologizeAround(sampleGraph(), "object:pr-child", { maxDepth: 2 });
  const fitted = retopologizeAround(sampleGraph(), "object:pr-child", { maxDepth: 2, fitWidth: 1100 });
  assert.ok(natural.width > 1100, `sample must be wider than the pane to prove anything, got ${natural.width}`);
  assert.ok(fitted.width <= 1100, `fitted width ${fitted.width}`);
  assert.deepEqual(
    fitted.placed.map((p: { uri: string }) => p.uri).sort(),
    natural.placed.map((p: { uri: string }) => p.uri).sort(),
  );
  const columns = new Map<string, { left: number; right: number }>();
  for (const p of fitted.placed as { col: string; x: number; w: number }[]) {
    columns.set(p.col, { left: p.x, right: p.x + p.w });
  }
  const spans = [...columns.values()].sort((a, b) => a.left - b.left);
  for (let i = 1; i < spans.length; i += 1) {
    assert.ok(spans[i - 1].right < spans[i].left, `columns overlap: ${JSON.stringify(spans)}`);
  }
  // Too narrow to fit at readable sizes: the floors hold and the card scrolls.
  const cramped = retopologizeAround(sampleGraph(), "object:pr-child", { maxDepth: 2, fitWidth: 300 });
  assert.ok(cramped.placed.every((p: { col: string; w: number }) => p.w >= 200));
});

test("re-topologizes around a Slack thread to surface both local sessions and PRs", () => {
  const layout = retopologizeAround(sampleGraph(), "object:slack-1", {
    maxDepth: 2,
    includeMentioned: false,
  });
  assert.ok(layout);

  const right = layout.placed
    .filter((p: { col: string }) => p.col === "right")
    .map((p: { uri: string }) => p.uri);
  const outer = layout.placed
    .filter((p: { col: string }) => p.col === "outer")
    .map((p: { uri: string }) => p.uri);

  assert.ok(right.includes("session:s2"), `expected local session s2 on right, got ${right}`);
  assert.ok(right.includes("object:pr-child"), `expected PR on right, got ${right}`);
  // 2-hop from PR/session reaches session s1, issue-7, and worktree wt-1
  assert.ok(outer.includes("session:s1"), `expected 2-hop session s1 outer, got ${outer}`);
  assert.ok(outer.includes("object:issue-7"), `expected 2-hop linked issue outer, got ${outer}`);
});

test("respects includeMentioned toggle and produces collision-free node geometry", () => {
  const withoutMentions = retopologizeAround(sampleGraph(), "session:s1", {
    maxDepth: 1,
    includeMentioned: false,
  });
  const withMentions = retopologizeAround(sampleGraph(), "session:s1", {
    maxDepth: 1,
    includeMentioned: true,
  });

  const urisNo = withoutMentions.placed.map((p: { uri: string }) => p.uri);
  const urisYes = withMentions.placed.map((p: { uri: string }) => p.uri);
  assert.ok(!urisNo.includes("object:pr-noise"));
  assert.ok(urisYes.includes("object:pr-noise"));

  // Check zero bounding-box overlap across all placed nodes in full 2-hop PR view
  const full = retopologizeAround(sampleGraph(), "object:pr-child", {
    maxDepth: 2,
    includeMentioned: true,
  });
  const boxes = full.placed as Array<{ uri: string; x: number; y: number; w: number; h: number }>;
  for (let i = 0; i < boxes.length; i += 1) {
    for (let j = i + 1; j < boxes.length; j += 1) {
      const a = boxes[i];
      const b = boxes[j];
      const overlapX = a.x < b.x + b.w && a.x + a.w > b.x;
      const overlapY = a.y < b.y + b.h && a.y + a.h > b.y;
      assert.ok(!(overlapX && overlapY), `boxes overlap: ${a.uri} and ${b.uri}`);
    }
  }

  // Adjacent columns keep enough horizontal room for edge labels without clipping node borders.
  for (const link of full.links as Array<{ x1: number; x2: number }>) {
    assert.ok(link.x2 - link.x1 >= 100, `expected horizontal gap >= 100, got ${link.x2 - link.x1}`);
  }
});

test("places superseded donors and lineage parents upstream regardless of edge order", () => {
  const baseSessions = [
    { id: "donor", harness: "omp", title: "Donor", folder: "~/r", activity: "idle", liveness: "live", objects: [] },
    { id: "survivor", harness: "omp", title: "Survivor", folder: "~/r", activity: "working", liveness: "live", objects: [] },
    { id: "parent", harness: "omp", title: "Parent", folder: "~/r", activity: "idle", liveness: "live", objects: [] },
    { id: "child", harness: "omp", title: "Child", folder: "~/r", activity: "working", liveness: "live", objects: [] },
  ];

  const supersedesEdge = {
    from: "session:donor",
    to: "session:survivor",
    kind: "supersedes",
    weight: 4,
    label: "superseded by",
    manual: true,
  };
  const lineageOrders = [
    [
      { from: "session:parent", to: "session:child", kind: "lineage", weight: 5, label: "child", main: true },
      { from: "session:child", to: "session:parent", kind: "lineage", weight: 5, label: "parent", main: true },
    ],
    [
      { from: "session:child", to: "session:parent", kind: "lineage", weight: 5, label: "parent", main: true },
      { from: "session:parent", to: "session:child", kind: "lineage", weight: 5, label: "child", main: true },
    ],
  ];

  const colOf = (layout: { placed: Array<{ uri: string; col: string }> }, uri: string) =>
    layout.placed.find((p) => p.uri === uri)?.col;

  for (const lineage of lineageOrders) {
    const graph = {
      sessions: baseSessions,
      objects: [],
      worktrees: [],
      artifacts: [],
      workstreams: [],
      edges: [supersedesEdge, ...lineage],
    };

    const onSurvivor = retopologizeAround(graph, "session:survivor", { maxDepth: 1 });
    assert.equal(colOf(onSurvivor, "session:donor"), "left");

    const onDonor = retopologizeAround(graph, "session:donor", { maxDepth: 1 });
    assert.equal(colOf(onDonor, "session:survivor"), "right");

    const onChild = retopologizeAround(graph, "session:child", { maxDepth: 1 });
    assert.equal(colOf(onChild, "session:parent"), "left");
    assert.equal(onChild.links[0].label, "parent");

    const onParent = retopologizeAround(graph, "session:parent", { maxDepth: 1 });
    assert.equal(colOf(onParent, "session:child"), "right");
    assert.equal(onParent.links[0].label, "child");
  }
});

test("prefers manual edges over heavier automatic edges independent of input order", () => {
  const makeGraph = (edges: object[]) => ({
    sessions: [
      { id: "s1", harness: "omp", title: "Session", folder: "~/r", activity: "working", liveness: "live", objects: [] },
    ],
    objects: [
      { id: "pr1", kind: "pullRequest", label: "#1 PR", state: "open" },
    ],
    worktrees: [],
    artifacts: [],
    workstreams: [],
    edges,
  });

  // Across distinct edge kinds (hop-1 collapse)
  const manualPinned = { from: "session:s1", to: "object:pr1", kind: "pinned", weight: 4, manual: true, label: "pinned" };
  const autoBranch = { from: "session:s1", to: "object:pr1", kind: "branch", weight: 8, manual: false, label: "branch PR" };
  const orderA = retopologizeAround(makeGraph([manualPinned, autoBranch]), "session:s1", { maxDepth: 1 });
  const orderB = retopologizeAround(makeGraph([autoBranch, manualPinned]), "session:s1", { maxDepth: 1 });
  assert.equal(orderA.links[0].kind, "pinned");
  assert.equal(orderB.links[0].kind, "pinned");

  // Across same-kind parallel edges (adjacency deduplication)
  const manualLinked = { from: "session:s1", to: "object:pr1", kind: "linked", weight: 3, manual: true, label: "manual-note" };
  const autoLinked = { from: "session:s1", to: "object:pr1", kind: "linked", weight: 9, manual: false, label: "auto-note" };
  const sameA = retopologizeAround(makeGraph([manualLinked, autoLinked]), "session:s1", { maxDepth: 1 });
  const sameB = retopologizeAround(makeGraph([autoLinked, manualLinked]), "session:s1", { maxDepth: 1 });
  assert.equal(sameA.links[0].label, "manual-note");
  assert.equal(sameB.links[0].label, "manual-note");
});

test("re-topologizes around a project with PRs on left, live sessions on right, and no container fan-out", () => {
  const graph = {
    sessions: [
      { id: "s1", harness: "omp", title: "Drive PR", folder: "~/r", activity: "working", liveness: "live", objects: [] },
      { id: "s2", harness: "omp", title: "Other session", folder: "~/r", activity: "idle", liveness: "live", objects: [] },
    ],
    objects: [
      { id: "pr1", kind: "pullRequest", label: "#10 WAL fix", state: "open" },
    ],
    worktrees: [
      { id: "wt1", folder: "~/r", branch: "fix/wal", dirtyCount: 0, sessions: ["s1"] },
    ],
    artifacts: [],
    workstreams: [],
    projects: [
      {
        id: "p-wal",
        name: "WAL Recovery",
        summary: "Fixes WAL locking.",
        durable: false,
        inferred: true,
        sessions: ["s1"],
        prs: ["pr1"],
        repositories: ["acme/widgets"],
        attention: 0,
      },
    ],
    edges: [
      { from: "session:s1", to: "project:p-wal", kind: "belongsTo", weight: 4 },
      { from: "object:pr1", to: "project:p-wal", kind: "belongsTo", weight: 4 },
      { from: "session:s1", to: "worktree:wt1", kind: "runsIn", weight: 5 },
      { from: "session:s2", to: "project:p-wal", kind: "belongsTo", weight: 4 },
    ],
  };

  const onProject = retopologizeAround(graph, "project:p-wal", { maxDepth: 2 });
  assert.ok(onProject);
  const byCol = (col: string) =>
    onProject.placed.filter((p: { col: string }) => p.col === col).map((p: { uri: string }) => p.uri);
  assert.ok(byCol("left").includes("object:pr1"), `expected PR on left, got ${byCol("left")}`);
  assert.ok(byCol("right").includes("session:s1"), `expected session on right, got ${byCol("right")}`);
  assert.ok(byCol("outer").includes("worktree:wt1"), `expected 2-hop worktree outer, got ${byCol("outer")}`);

  // When focused on s1, the project appears on the left as context and does not fan out to unrelated s2.
  const onSession = retopologizeAround(graph, "session:s1", { maxDepth: 2 });
  const sessCols = (col: string) =>
    onSession.placed.filter((p: { col: string }) => p.col === col).map((p: { uri: string }) => p.uri);
  assert.ok(sessCols("left").includes("project:p-wal"));
  assert.ok(!sessCols("outer").includes("session:s2"));
});

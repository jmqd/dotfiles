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
});

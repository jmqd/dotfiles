import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import vm from "node:vm";

const page = vm.createContext({});
vm.runInContext(readFileSync(new URL("../web/finder.js", import.meta.url), "utf8"), page, {
  filename: "finder.js",
});

const finderNode = page.finderNode as (spec: Record<string, unknown>) => Node;
const finderAdjacency = page.finderAdjacency as (edges: Edge[]) => unknown;
const finderRank = page.finderRank as (
  nodes: Node[],
  adjacency: unknown,
  query: string,
  scope?: Record<string, string> | null,
  limit?: number,
) => Array<{ node: Node; score: number; via: string | null }>;
const finderHighlights = page.finderHighlights as (label: string, query: string) => number[];

interface Node {
  uri: string;
  label: string;
  category: string;
}
interface Edge {
  from: string;
  to: string;
  weight: number;
}

function node(uri: string, category: string, label: string, also: Array<[string, number]> = [], prior = 0) {
  return finderNode({ uri, categories: [category], label, also, prior });
}

// A small workspace: a PR, the session on its branch, the worktree it is
// checked out in, and an unrelated session that only shares a word.
const nodes = [
  node("object:pr", "prs", "#42 Fix WAL race", [["acme/turso", 0.7]]),
  node("session:wal", "sessions", "Primary session", [["acme/turso", 0.7]]),
  node("session:other", "sessions", "Billiards physics", [["acme/billiards", 0.7]]),
  node("worktree:wt", "worktrees", "turso · feat/wal"),
  node("session:far", "sessions", "Docs pass"),
];
const edges: Edge[] = [
  { from: "session:wal", to: "object:pr", weight: 6 },
  { from: "object:pr", to: "worktree:wt", weight: 6 },
  { from: "worktree:wt", to: "session:far", weight: 5 },
];
const adjacency = finderAdjacency(edges);
// The page's arrays are of another realm; deepEqual wants this realm's.
const uris = (hits: Array<{ node: Node }>) => Array.from(hits, (hit) => hit.node.uri);

test("tokens match in any order, and every token must match", () => {
  assert.equal(uris(finderRank(nodes, adjacency, "race wal"))[0], "object:pr");
  assert.ok(!uris(finderRank(nodes, adjacency, "race billiards")).includes("object:pr"));
});

test("a whole-word match outranks a scattered one", () => {
  const pair = [node("a", "x", "physics engine"), node("b", "x", "pushy sails")];
  assert.deepEqual(uris(finderRank(pair, finderAdjacency([]), "phys")), ["a", "b"]);
});

test("short tokens and thinly scattered letters do not match", () => {
  assert.deepEqual(uris(finderRank([node("a", "x", "a big xylophone")], finderAdjacency([]), "ax")), []);
  assert.deepEqual(uris(finderRank([node("a", "x", "Verify Warehouse API metrics")], finderAdjacency([]), "wasm")), []);
});

test("initials match, and a tight match is found past an early stray letter", () => {
  const none = finderAdjacency([]);
  assert.deepEqual(uris(finderRank([node("a", "x", "Physics bug hunt")], none, "pbh")), ["a"]);
  assert.deepEqual(uris(finderRank([node("a", "x", "fix the swift wasm-build")], none, "wsm")), ["a"]);
});

test("prose matches only as written, not by scattered letters", () => {
  const none = finderAdjacency([]);
  const summarized = finderNode({ uri: "a", categories: ["x"], label: "Title", prose: [["pushed both heads", 0.5]] });
  assert.deepEqual(uris(finderRank([summarized], none, "pbh")), []);
  assert.deepEqual(uris(finderRank([summarized], none, "both heads")), ["a"]);
});

test("a match lifts what it links to, naming itself as the reason", () => {
  const hits = finderRank(nodes, adjacency, "fix wal race");
  const session = hits.find((hit) => hit.node.uri === "session:wal");
  assert.ok(session, "the PR's session is found though its own text does not match");
  assert.equal(session.via, "object:pr");
  assert.ok(!uris(hits).includes("session:other"), "an unlinked session is not lifted");
  // Two edges away is lifted less than one edge away.
  const far = hits.find((hit) => hit.node.uri === "session:far");
  assert.ok(far && far.score < session.score);
});

test("a category scope lists only its own, lifted by matches outside it", () => {
  const hits = finderRank(nodes, adjacency, "fix wal race", { category: "sessions" });
  assert.equal(uris(hits)[0], "session:wal");
  assert.ok(hits.every((hit) => hit.node.category === "sessions"));
});

test("with nothing typed, a category lists by prior and no scope lists nothing", () => {
  const ranked = [node("a", "x", "low", [], 0.1), node("b", "x", "high", [], 0.9), node("c", "y", "other", [], 1)];
  assert.deepEqual(uris(finderRank(ranked, finderAdjacency([]), "", { category: "x" })), ["b", "a"]);
  assert.deepEqual(uris(finderRank(ranked, finderAdjacency([]), "")), []);
});

test("around a node lists its neighborhood, nearest first, without the node itself", () => {
  const near = uris(finderRank(nodes, adjacency, "", { around: "object:pr" }));
  assert.deepEqual(near.slice(0, 2).sort(), ["session:wal", "worktree:wt"]);
  assert.deepEqual(near.slice(2), ["session:far"]);
  assert.ok(!near.includes("object:pr") && !near.includes("session:other"));
  // A query searches only the neighborhood, where a match still lifts its own neighbors.
  const found = uris(finderRank(nodes, adjacency, "docs", { around: "object:pr" }));
  assert.equal(found[0], "session:far");
  assert.ok(found.every((uri) => near.includes(uri)));
});

test("ranking does not depend on the order nodes are given in", () => {
  // Seeded, so a failure names the order that broke it.
  let seed = 0x5eed;
  const random = () => ((seed = (seed * 1103515245 + 12345) % 2 ** 31) / 2 ** 31);
  const many = [...nodes, ...Array.from({ length: 30 }, (_, i) => node(`n:${i}`, "x", `wal note ${i % 7}`, [], (i % 5) / 5))];
  const many_edges = [...edges, ...Array.from({ length: 30 }, (_, i) => ({ from: `n:${i}`, to: `n:${(i * 7) % 30}`, weight: 1 + (i % 7) }))];
  const adj = finderAdjacency(many_edges);
  const expected = uris(finderRank(many, adj, "wal", null, 100));
  for (let round = 0; round < 20; round += 1) {
    const shuffled = [...many];
    for (let i = shuffled.length - 1; i > 0; i -= 1) {
      const j = Math.floor(random() * (i + 1));
      [shuffled[i], shuffled[j]] = [shuffled[j], shuffled[i]];
    }
    assert.deepEqual(uris(finderRank(shuffled, adj, "wal", null, 100)), expected, `seed state ${seed}`);
  }
});

test("highlights mark the letters of the label that the query matched", () => {
  const label = "#42 Fix WAL race";
  const marked = finderHighlights(label, "wal rce");
  assert.equal(Array.from(marked, (i) => label[i]).join(""), "WALrce");
});

test("whole-word matches outrank earlier word-start prefixes and around scopes seed in-scope hits", () => {
  const pair = [node("prefix", "x", "wallet migration"), node("whole", "x", "wallet wal lock")];
  assert.deepEqual(uris(finderRank(pair, finderAdjacency([]), "wal")), ["whole", "prefix"]);

  // Even when >16 out-of-scope nodes match "fix" strongly, an in-scope match still lifts its neighbor.
  const outOfScope = Array.from({ length: 20 }, (_, i) => node(`out:${i}`, "sessions", "fix"));
  const scopedNodes = [
    ...outOfScope,
    node("center", "workstreams", "Core"),
    node("in:pr", "prs", "minor fix note"),
    node("in:sess", "sessions", "Runner"),
  ];
  const scopedAdj = finderAdjacency([
    { from: "center", to: "in:pr", weight: 7 },
    { from: "center", to: "in:sess", weight: 7 },
    { from: "in:pr", to: "in:sess", weight: 7 },
  ]);
  const hits = uris(finderRank(scopedNodes, scopedAdj, "fix", { around: "center" }));
  assert.deepEqual(hits, ["in:pr", "in:sess"]);
});

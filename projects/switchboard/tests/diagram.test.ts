import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import vm from "node:vm";

const page = vm.createContext({});
vm.runInContext(
  readFileSync(new URL("../web/diagram.js", import.meta.url), "utf8"),
  page,
  { filename: "diagram.js" },
);

function fromPage(name: string) {
  return (...args: unknown[]) => {
    const result = page[name](...args);
    return result === undefined ? undefined : JSON.parse(JSON.stringify(result));
  };
}

const layoutProjectDiagram = fromPage("layoutProjectDiagram");
const diagramToMermaid = fromPage("diagramToMermaid");
const diagramToD2 = fromPage("diagramToD2");
const diagramToStandaloneSvg = fromPage("diagramToStandaloneSvg");
const wrapDiagramLines = fromPage("wrapDiagramLines");

interface Box {
  x: number;
  y: number;
  w: number;
  h: number;
}

function overlaps(a: Box, b: Box): boolean {
  return a.x < b.x + b.w && a.x + a.w > b.x && a.y < b.y + b.h && a.y + a.h > b.y;
}

function insideViewBox(box: Box, width: number, height: number): boolean {
  return box.x >= 0 && box.y >= 0 && box.x + box.w <= width && box.y + box.h <= height;
}

function makeRng(seed: number) {
  let state = seed >>> 0;
  return () => {
    state ^= state << 13;
    state ^= state >>> 17;
    state ^= state << 5;
    return state >>> 0;
  };
}

test("graph layout never overlaps nodes or disjoint groups across seeded LR and TB graphs", () => {
  const rand = makeRng(0x2026_1223);
  const kinds = ["module", "service", "store", "pr", "session", "decision", "file"];
  const styles = ["solid", "dashed", "emphasis", "bidirectional"];

  for (let trial = 0; trial < 120; trial += 1) {
    const direction = trial % 2 === 0 ? "LR" : "TB";
    const nodeCount = 2 + (rand() % 11);
    const nodes = Array.from({ length: nodeCount }, (_, i) => ({
      id: `n${i}`,
      label: `Component ${i} ${i % 3 === 0 ? "Handler Service" : ""}`.trim(),
      subtitle: i % 2 === 0 ? `src/mod_${i}.rs` : undefined,
      kind: kinds[rand() % kinds.length],
      status: i === 0 ? "changed" : "neutral",
    }));

    const edgeCount = 1 + (rand() % Math.min(20, nodeCount * 2));
    const edges = [];
    const seen = new Set<string>();
    for (let e = 0; e < edgeCount; e += 1) {
      const a = rand() % nodeCount;
      let b = rand() % nodeCount;
      if (a === b) b = (b + 1) % nodeCount;
      const key = `${a}->${b}`;
      if (seen.has(key)) continue;
      seen.add(key);
      edges.push({
        from: `n${a}`,
        to: `n${b}`,
        label: rand() % 2 === 0 ? `edge ${e}` : undefined,
        style: styles[rand() % styles.length],
        tone: "neutral",
      });
    }

    // Mix ungrouped, single-rank grouped, and multi-rank grouped cases.
    const groups = [];
    if (trial % 3 !== 0 && nodeCount >= 4) {
      const split = Math.max(2, Math.floor(nodeCount / 2));
      groups.push({
        id: "g1",
        label: "Subsystem Alpha",
        members: nodes.slice(0, split).map((n) => n.id),
      });
      if (nodeCount - split >= 2) {
        groups.push({
          id: "g2",
          label: "Subsystem Beta",
          members: nodes.slice(split, nodeCount - (trial % 2)).map((n) => n.id),
        });
      }
    }

    const layout = layoutProjectDiagram({
      title: `Seeded ${trial}`,
      spec: {
        kind: trial % 4 === 0 ? "flow" : "architecture",
        direction,
        groups,
        nodes,
        edges,
      },
    });

    assert.ok(layout.width > 0 && layout.height > 0);
    assert.equal(layout.nodes.length, nodeCount);

    for (let i = 0; i < layout.nodes.length; i += 1) {
      const a = layout.nodes[i];
      assert.ok(
        insideViewBox(a, layout.width, layout.height),
        `trial ${trial}: node ${a.id} clipped outside ${layout.width}x${layout.height}`,
      );
      for (let j = i + 1; j < layout.nodes.length; j += 1) {
        assert.equal(
          overlaps(a, layout.nodes[j]),
          false,
          `trial ${trial} (${direction}): nodes ${a.id} and ${layout.nodes[j].id} overlap`,
        );
      }
    }

    for (let i = 0; i < layout.groups.length; i += 1) {
      const ga = layout.groups[i];
      assert.ok(
        insideViewBox(ga, layout.width, layout.height),
        `trial ${trial}: group ${ga.id} clipped outside viewBox`,
      );
      for (let j = i + 1; j < layout.groups.length; j += 1) {
        assert.equal(
          overlaps(ga, layout.groups[j]),
          false,
          `trial ${trial} (${direction}): groups ${ga.id} and ${layout.groups[j].id} overlap`,
        );
      }
      // Every member of a group sits inside its group container.
      const grpDef = groups.find((g) => g.id === ga.id)!;
      for (const memberId of grpDef.members) {
        const m = layout.nodes.find((n: { id: string }) => n.id === memberId)!;
        assert.ok(
          m.x >= ga.x && m.y >= ga.y && m.x + m.w <= ga.x + ga.w && m.y + m.h <= ga.y + ga.h,
          `trial ${trial}: member ${memberId} escapes group ${ga.id}`,
        );
      }
    }
  }
});

test("sequence layout spaces lifelines, orders steps monotonically, and keeps phases/notes in bounds", () => {
  const diagram = {
    title: "Worktree Rename Race",
    spec: {
      kind: "sequence",
      participants: [
        { id: "wt", label: "Worktree", subtitle: "widgets-lease", kind: "file", entityUri: "session:s1" },
        { id: "probe", label: "Lease Probe", subtitle: "src/discover.rs", kind: "module", status: "changed" },
        { id: "store", label: "Turso Store", kind: "store" },
      ],
      steps: [
        { from: "wt", to: "wt", label: "rename directory atomically", kind: "self" },
        { from: "probe", to: "wt", label: "stat owner sidecar file", kind: "sync", tone: "bad" },
        { from: "wt", to: "probe", label: "ENOENT (race window)", kind: "reply", tone: "bad" },
        { from: "probe", to: "store", label: "persist recovered lease", kind: "sync", tone: "ok" },
        { from: "store", to: "probe", label: "ack", kind: "reply", tone: "ok" },
        { from: "probe", to: "wt", label: "verify live owner pid", kind: "async", tone: "accent" },
      ],
      phases: [{ label: "Rename race window", fromStep: 1, toStep: 3, kind: "critical" }],
      notes: [{ over: ["wt", "probe"], afterStep: 3, text: "PR #12 re-probes after rename finishes", tone: "warn" }],
    },
  };

  const lay = layoutProjectDiagram(diagram);
  assert.equal(lay.kind, "sequence");
  assert.equal(lay.showFooters, true);
  assert.equal(lay.participants.length, 3);
  assert.ok(lay.participants[0].cx < lay.participants[1].cx);
  assert.ok(lay.participants[1].cx < lay.participants[2].cx);
  for (let i = 0; i + 1 < lay.participants.length; i += 1) {
    assert.equal(overlaps(lay.participants[i], lay.participants[i + 1]), false);
  }
  for (let i = 0; i + 1 < lay.steps.length; i += 1) {
    assert.ok(lay.steps[i].y < lay.steps[i + 1].y, "sequence steps must increase monotonically in Y");
  }
  assert.equal(lay.phases.length, 1);
  assert.ok(insideViewBox(lay.phases[0], lay.width, lay.height));
  assert.equal(lay.notes.length, 1);
  assert.ok(insideViewBox(lay.notes[0], lay.width, lay.height));
});

test("state machine layout separates bidirectional arcs, self-loops, and initial/terminal markers", () => {
  const diagram = {
    title: "Lease State Machine",
    spec: {
      kind: "state",
      states: [
        { id: "held", label: "Held", subtitle: "owner pid alive", kind: "initial", status: "ok" },
        { id: "lost", label: "Lost", subtitle: "ENOENT", kind: "error", status: "bad" },
        { id: "closed", label: "Closed", kind: "terminal", status: "done" },
      ],
      transitions: [
        { from: "held", to: "held", label: "heartbeat", style: "normal" },
        { from: "held", to: "lost", label: "rename race", style: "error" },
        { from: "lost", to: "held", label: "re-probe ok", style: "recovery" },
        { from: "held", to: "closed", label: "session exit", style: "normal" },
      ],
    },
  };

  const lay = layoutProjectDiagram(diagram);
  assert.equal(lay.kind, "state");
  assert.equal(lay.states.length, 3);
  assert.ok(lay.states[0].entryMarker !== null);
  for (let i = 0; i < lay.states.length; i += 1) {
    assert.ok(insideViewBox(lay.states[i], lay.width, lay.height));
    for (let j = i + 1; j < lay.states.length; j += 1) {
      assert.equal(overlaps(lay.states[i], lay.states[j]), false);
    }
  }
  const toLost = lay.transitions.find((t: { from: string; to: string }) => t.from === "held" && t.to === "lost");
  const toHeld = lay.transitions.find((t: { from: string; to: string }) => t.from === "lost" && t.to === "held");
  assert.equal(toLost.isBidirectional, true);
  assert.equal(toHeld.isBidirectional, true);
  assert.notEqual(toLost.path, toHeld.path, "bidirectional transitions must trace distinct arcs");
  assert.equal(overlaps(toLost.labelBox, toHeld.labelBox), false, "bidirectional labels must not overlap");
});

test("exporters emit valid escaped Mermaid, D2, and standalone SVG across all archetypes", () => {
  const cases = [
    {
      title: "Arch <Safe & \"Quoted\">",
      spec: {
        kind: "architecture",
        direction: "LR",
        groups: [{ id: "g1", label: "Daemon & UI", members: ["a", "b"] }],
        nodes: [
          { id: "a", label: "PR #12 (Fix)", subtitle: "src/discover.rs", kind: "pr", status: "changed" },
          { id: "b", label: "Turso <DB>", kind: "store", status: "ok" },
        ],
        edges: [{ from: "a", to: "b", label: "writes & reads", style: "bidirectional" }],
      },
    },
    {
      title: "Seq",
      spec: {
        kind: "sequence",
        participants: [
          { id: "u", label: "Browser" },
          { id: "d", label: "Daemon" },
        ],
        steps: [
          { from: "u", to: "d", label: "GET /dashboard", kind: "sync" },
          { from: "d", to: "u", label: "200 JSON", kind: "reply" },
        ],
        phases: [{ label: "Cache miss", fromStep: 1, toStep: 2, kind: "alt" }],
        notes: [{ over: ["d"], afterStep: 1, text: "Single-flight lock" }],
      },
    },
    {
      title: "States",
      spec: {
        kind: "state",
        states: [
          { id: "init", label: "Idle", kind: "initial" },
          { id: "done", label: "Done", kind: "terminal" },
        ],
        transitions: [{ from: "init", to: "done", label: "finish" }],
      },
    },
  ];

  for (const diag of cases) {
    const mmd: string = diagramToMermaid(diag);
    const d2: string = diagramToD2(diag);
    const svg: string = diagramToStandaloneSvg(diag);
    assert.ok(mmd.length > 10);
    assert.ok(d2.length > 10);
    assert.ok(svg.startsWith("<svg ") && svg.endsWith("</svg>"));
    assert.equal(svg.includes("<script"), false);
  }

  // XML special chars are escaped in standalone SVG output.
  const archSvg: string = diagramToStandaloneSvg(cases[0]);
  assert.ok(archSvg.includes("Turso &lt;DB&gt;"));
  assert.ok(archSvg.includes("writes &amp; reads"));

  // Wrapping splits long slash-delimited paths cleanly within line cap.
  const wrapped: string[] = wrapDiagramLines("projects/switchboard/src/discover.rs", 110, 10.5, false, 2);
  assert.equal(wrapped.length, 2);
});

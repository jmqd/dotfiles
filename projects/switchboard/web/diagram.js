"use strict";

// Pure layout engine and deterministic exporters (Mermaid, D2, standalone SVG)
// for typed Switchboard project diagrams. Shared by `web/app.js` and
// `tests/diagram.test.ts` with zero DOM or external library dependencies.

const DIAGRAM_KIND_META = {
  architecture: { label: "Architecture", tone: "accent" },
  flow: { label: "Flow", tone: "branch" },
  sequence: { label: "Sequence", tone: "pasted" },
  state: { label: "State Machine", tone: "ok" },
};

const NODE_KIND_BADGE = {
  module: "MOD",
  service: "SVC",
  store: "STORE",
  client: "UI",
  external: "EXT",
  pr: "PR",
  session: "SESS",
  decision: "CHECK",
  file: "FILE",
  process: "STEP",
  event: "EVT",
};

const DIAGRAM_MARGIN = 28;

/** Estimates rendered pixel width of `text` at `fontPx` without a DOM. */
function measureDiagramText(text, fontPx = 12.5, bold = false, mono = false) {
  const str = String(text ?? "");
  if (mono) {
    let units = 0;
    for (const ch of str) {
      const cp = ch.codePointAt(0) ?? 0;
      units += cp > 0x2e80 ? 1.05 : 0.63;
    }
    return units * fontPx * (bold ? 1.04 : 1.0);
  }
  let units = 0;
  for (const ch of str) {
    const cp = ch.codePointAt(0) ?? 0;
    if (cp > 0x2e80) units += 1.0;
    else if ("ilI1tfjr.,:;|!'`".includes(ch)) units += 0.36;
    else if ("sczvxky-/()[] ".includes(ch)) units += 0.5;
    else if ("mwMWGOQDHNU@%#".includes(ch)) units += 0.78;
    else units += 0.58;
  }
  return units * fontPx * (bold ? 1.06 : 1.0);
}

/** Word-wraps `text` into at most `maxLines` lines fitting within `maxWidthPx`. */
function wrapDiagramLines(text, maxWidthPx, fontPx = 12.5, bold = false, maxLines = 2, mono = false) {
  const clean = String(text ?? "").replace(/\s+/g, " ").trim();
  if (!clean) return [];
  if (measureDiagramText(clean, fontPx, bold, mono) <= maxWidthPx || maxLines <= 1) {
    return [truncateDiagramText(clean, maxWidthPx, fontPx, bold, mono)];
  }

  // Split on spaces, and allow breaking long path tokens after `/` or `-`.
  const tokens = [];
  for (const word of clean.split(" ")) {
    if (measureDiagramText(word, fontPx, bold, mono) <= maxWidthPx) {
      tokens.push({ text: word, join: " " });
      continue;
    }
    const parts = word.split(/(?<=[/\-_])/).filter(Boolean);
    if (parts.length <= 1) {
      tokens.push({ text: word, join: " " });
    } else {
      parts.forEach((part, idx) => {
        tokens.push({ text: part, join: idx === 0 ? " " : "" });
      });
    }
  }

  const lines = [];
  let current = "";
  for (let i = 0; i < tokens.length; i += 1) {
    const tok = tokens[i];
    const candidate = current ? `${current}${tok.join}${tok.text}` : tok.text;
    if (!current || measureDiagramText(candidate, fontPx, bold, mono) <= maxWidthPx) {
      current = candidate;
      continue;
    }
    if (lines.length + 1 >= maxLines) {
      const rest = [current, ...tokens.slice(i).map((t) => `${t.join}${t.text}`)].join("").trim();
      lines.push(truncateDiagramText(rest, maxWidthPx, fontPx, bold, mono));
      return lines;
    }
    lines.push(current.trim());
    current = tok.text;
  }
  if (current) lines.push(truncateDiagramText(current.trim(), maxWidthPx, fontPx, bold, mono));
  return lines;
}

function truncateDiagramText(text, maxWidthPx, fontPx, bold, mono = false) {
  if (measureDiagramText(text, fontPx, bold, mono) <= maxWidthPx) return text;
  const chars = Array.from(text);
  const ellipsisW = measureDiagramText("…", fontPx, bold, mono);
  let out = "";
  for (const ch of chars) {
    const next = out + ch;
    if (measureDiagramText(next, fontPx, bold, mono) + ellipsisW > maxWidthPx) break;
    out = next;
  }
  return `${out.trimEnd() || chars[0] || ""}…`;
}

function rectOverlaps(a, b, pad = 0) {
  return (
    a.x - pad < b.x + b.w + pad &&
    a.x + a.w + pad > b.x - pad &&
    a.y - pad < b.y + b.h + pad &&
    a.y + a.h + pad > b.y - pad
  );
}

/** Evaluates a cubic Bezier at parameter t in [0, 1]. */
function evalCubic(p0, p1, p2, p3, t) {
  const mt = 1 - t;
  const mt2 = mt * mt;
  const t2 = t * t;
  return {
    x: mt2 * mt * p0.x + 3 * mt2 * t * p1.x + 3 * mt * t2 * p2.x + t2 * t * p3.x,
    y: mt2 * mt * p0.y + 3 * mt2 * t * p1.y + 3 * mt * t2 * p2.y + t2 * t * p3.y,
  };
}

/** Evaluates a quadratic Bezier at parameter t in [0, 1]. */
function evalQuad(p0, p1, p2, t) {
  const mt = 1 - t;
  return {
    x: mt * mt * p0.x + 2 * mt * t * p1.x + t * t * p2.x,
    y: mt * mt * p0.y + 2 * mt * t * p1.y + t * t * p2.y,
  };
}

function fmtCoord(n) {
  return Math.round(n * 10) / 10;
}

/** Resolves overlaps among label pill boxes and gently avoids node boxes. */
function resolveLabelCollisions(labelBoxes, obstacleRects) {
  if (labelBoxes.length === 0) return;
  for (let pass = 0; pass < 16; pass += 1) {
    let moved = false;
    for (let i = 0; i < labelBoxes.length; i += 1) {
      const a = labelBoxes[i];
      for (let j = i + 1; j < labelBoxes.length; j += 1) {
        const b = labelBoxes[j];
        if (!rectOverlaps(a, b, 3)) continue;
        const overlapY = Math.min(a.y + a.h, b.y + b.h) - Math.max(a.y, b.y) + 6;
        const shift = Math.max(4, overlapY / 2);
        if (a.y <= b.y) {
          a.y -= shift;
          b.y += shift;
        } else {
          a.y += shift;
          b.y -= shift;
        }
        moved = true;
      }
      for (const obs of obstacleRects) {
        if (!rectOverlaps(a, obs, 2)) continue;
        const aCy = a.y + a.h / 2;
        const oCy = obs.y + obs.h / 2;
        if (aCy <= oCy) a.y = obs.y - a.h - 4;
        else a.y = obs.y + obs.h + 4;
        moved = true;
      }
    }
    if (!moved) break;
  }
}

function measureGraphNode(node) {
  const isDecision = node.kind === "decision";
  const badge = NODE_KIND_BADGE[node.kind] ?? "NODE";
  const maxInnerW = isDecision ? 168 : 192;
  const titleLines = wrapDiagramLines(node.label, maxInnerW, 12.5, true, 2, false);
  const subLines = node.subtitle ? wrapDiagramLines(node.subtitle, maxInnerW, 10.5, false, 2, true) : [];

  const titleW = titleLines.reduce((m, l) => Math.max(m, measureDiagramText(l, 12.5, true, false)), 0);
  const subW = subLines.reduce((m, l) => Math.max(m, measureDiagramText(l, 10.5, false, true)), 0);
  const topMetaW = measureDiagramText(badge, 9.5, true, false) + (node.entityUri ? 44 : 26);

  const padX = isDecision ? 26 : 16;
  const w = Math.max(156, Math.min(252, Math.ceil(Math.max(titleW, subW, topMetaW) + padX * 2 + 8)));
  const topH = 18;
  const titleH = Math.max(1, titleLines.length) * 16;
  const subH = subLines.length > 0 ? 4 + subLines.length * 13.5 : 0;
  const h = Math.max(56, Math.ceil(10 + topH + titleH + subH + 10));

  return {
    id: node.id,
    label: node.label,
    subtitle: node.subtitle ?? null,
    titleLines,
    subLines,
    kind: node.kind ?? "module",
    badge,
    status: node.status ?? "neutral",
    note: node.note ?? null,
    entityUri: node.entityUri ?? null,
    isDecision,
    w,
    h,
    x: 0,
    y: 0,
    cx: 0,
    cy: 0,
    rank: 0,
    groupId: null,
  };
}

/**
 * Sugiyama layered DAG + overlap-free group layout for `architecture` and
 * `flow` diagrams, supporting both `LR` and `TB` directions.
 */
function layoutGraphDiagram(spec) {
  const kind = spec.kind === "architecture" ? "architecture" : "flow";
  const direction = spec.direction === "TB" ? "TB" : "LR";
  const isLR = direction === "LR";

  const nodes = (spec.nodes ?? []).map(measureGraphNode);
  const nodeById = new Map(nodes.map((n, idx) => [n.id, { node: n, order: idx }]));
  const rawEdges = (spec.edges ?? []).filter(
    (e) => e && e.from !== e.to && nodeById.has(e.from) && nodeById.has(e.to),
  );

  // Assign at most one group per node (matching Rust invariant).
  const rawGroups = [];
  const claimed = new Set();
  for (const g of spec.groups ?? []) {
    const members = (g.members ?? []).filter((id) => nodeById.has(id) && !claimed.has(id));
    if (members.length === 0) continue;
    for (const id of members) {
      claimed.add(id);
      nodeById.get(id).node.groupId = g.id;
    }
    rawGroups.push({
      id: g.id,
      label: g.label,
      tone: g.tone ?? "neutral",
      members,
    });
  }

  // Track bidirectional pairs (`u -> v` and `v -> u` both present) so opposite
  // edges bend cleanly apart instead of treating one as an outer cycle arc.
  const pairDirected = new Set(rawEdges.map((e) => `${e.from}\0${e.to}`));
  const canonicalPair = (a, b) => (a < b ? `${a}\0${b}` : `${b}\0${a}`);
  const bidiPairs = new Set();
  for (const e of rawEdges) {
    if (pairDirected.has(`${e.to}\0${e.from}`)) {
      bidiPairs.add(canonicalPair(e.from, e.to));
    }
  }

  // Step 1: Cycle breaking via deterministic DFS starting from source nodes.
  const outAdj = new Map(nodes.map((n) => [n.id, []]));
  const inDeg = new Map(nodes.map((n) => [n.id, 0]));
  rawEdges.forEach((e, idx) => {
    outAdj.get(e.from).push({ edge: e, idx });
    inDeg.set(e.to, inDeg.get(e.to) + 1);
  });

  const visited = new Set();
  const inStack = new Set();
  const backEdgeIndices = new Set();

  const dfs = (id) => {
    visited.add(id);
    inStack.add(id);
    for (const item of outAdj.get(id)) {
      const target = item.edge.to;
      if (inStack.has(target)) {
        backEdgeIndices.add(item.idx);
      } else if (!visited.has(target)) {
        dfs(target);
      }
    }
    inStack.delete(id);
  };

  const dfsOrder = [...nodes].sort(
    (a, b) => inDeg.get(a.id) - inDeg.get(b.id) || nodeById.get(a.id).order - nodeById.get(b.id).order,
  );
  for (const n of dfsOrder) {
    if (!visited.has(n.id)) dfs(n.id);
  }

  // Step 2: Longest-path topological layering on forward (acyclic) edges.
  const fwdPreds = new Map(nodes.map((n) => [n.id, []]));
  const fwdSuccs = new Map(nodes.map((n) => [n.id, []]));
  rawEdges.forEach((e, idx) => {
    if (backEdgeIndices.has(idx)) return;
    fwdSuccs.get(e.from).push(e.to);
    fwdPreds.get(e.to).push(e.from);
  });

  const rankOf = new Map(nodes.map((n) => [n.id, 0]));
  const topoIn = new Map(nodes.map((n) => [n.id, fwdPreds.get(n.id).length]));
  const queue = nodes.filter((n) => topoIn.get(n.id) === 0).map((n) => n.id);
  let head = 0;
  while (head < queue.length) {
    const u = queue[head++];
    const ru = rankOf.get(u);
    for (const v of fwdSuccs.get(u)) {
      if (ru + 1 > rankOf.get(v)) rankOf.set(v, ru + 1);
      const nextDeg = topoIn.get(v) - 1;
      topoIn.set(v, nextDeg);
      if (nextDeg === 0) queue.push(v);
    }
  }

  // Pull pure sources closer to their earliest consumer so inputs stay tight.
  for (const n of nodes) {
    const preds = fwdPreds.get(n.id);
    const succs = fwdSuccs.get(n.id);
    if (preds.length === 0 && succs.length > 0) {
      const minSuccRank = Math.min(...succs.map((s) => rankOf.get(s)));
      if (minSuccRank > 1) rankOf.set(n.id, minSuccRank - 1);
    }
  }

  // Normalize ranks to start at 0 with no empty rank gaps.
  const usedRanks = [...new Set(nodes.map((n) => rankOf.get(n.id)))].sort((a, b) => a - b);
  const rankCompress = new Map(usedRanks.map((r, i) => [r, i]));
  for (const n of nodes) {
    n.rank = rankCompress.get(rankOf.get(n.id)) ?? 0;
  }
  const rankCount = Math.max(1, usedRanks.length);

  // Measure inter-rank edge label lengths to keep gaps roomy enough for pills.
  const rankGapAfter = Array(rankCount).fill(isLR ? 104 : 84);
  for (const e of rawEdges) {
    if (!e.label) continue;
    const ra = nodeById.get(e.from).node.rank;
    const rb = nodeById.get(e.to).node.rank;
    if (Math.abs(rb - ra) === 1) {
      const r = Math.min(ra, rb);
      const pillW = measureDiagramText(e.label, 10.5, false) + 22;
      const needed = isLR ? Math.min(184, Math.max(104, pillW + 24)) : Math.min(116, Math.max(84, 92));
      if (needed > rankGapAfter[r]) rankGapAfter[r] = needed;
    }
  }

  // Step 3: Decide between single-rank clusters (Mode A) and multi-rank
  // swimlane tracks (Mode B). Both guarantee zero node or group overlaps.
  const hasMultiRankGroup = rawGroups.some((g) => {
    const ranks = new Set(g.members.map((id) => nodeById.get(id).node.rank));
    return ranks.size > 1;
  });

  const GROUP_PAD = 16;
  const GROUP_HEAD = 26;
  const NODE_GAP = isLR ? 20 : 24;
  const GROUP_GAP = 32;
  const placedGroups = [];

  // Helper: barycenter ordering of items inside a rank using neighbor indices.
  const allNeighbors = new Map(nodes.map((n) => [n.id, []]));
  for (const e of rawEdges) {
    allNeighbors.get(e.from).push(e.to);
    allNeighbors.get(e.to).push(e.from);
  }

  if (!hasMultiRankGroup) {
    // Mode A: Single-rank clusters (or ungrouped DAG).
    const ranks = Array.from({ length: rankCount }, () => []);
    for (const n of nodes) ranks[n.rank].push(n);

    // Build blocks per rank: one block per group in that rank + singletons.
    const groupMeta = new Map(rawGroups.map((g) => [g.id, g]));
    const rankBlocks = ranks.map((rNodes) => {
      const blocks = [];
      const seenGroup = new Set();
      for (const n of rNodes) {
        if (n.groupId) {
          if (seenGroup.has(n.groupId)) continue;
          seenGroup.add(n.groupId);
          const g = groupMeta.get(n.groupId);
          blocks.push({
            group: g,
            nodes: rNodes.filter((m) => m.groupId === n.groupId),
          });
        } else {
          blocks.push({ group: null, nodes: [n] });
        }
      }
      return blocks;
    });

    // 4-pass barycenter crossing minimization respecting block contiguity.
    const posIndex = new Map();
    const refreshPos = () => {
      for (let r = 0; r < rankCount; r += 1) {
        let idx = 0;
        for (const b of rankBlocks[r]) {
          for (const n of b.nodes) {
            posIndex.set(n.id, idx);
            idx += 1;
          }
        }
      }
    };
    const bary = (nodeIds, adjRank) => {
      let sum = 0;
      let count = 0;
      for (const id of nodeIds) {
        for (const nb of allNeighbors.get(id)) {
          const nbNode = nodeById.get(nb).node;
          if (nbNode.rank === adjRank && posIndex.has(nb)) {
            sum += posIndex.get(nb);
            count += 1;
          }
        }
      }
      return count > 0 ? sum / count : null;
    };
    refreshPos();
    for (let pass = 0; pass < 4; pass += 1) {
      const forward = pass % 2 === 0;
      const start = forward ? 1 : rankCount - 2;
      const end = forward ? rankCount : -1;
      const step = forward ? 1 : -1;
      for (let r = start; r !== end; r += step) {
        const adj = r - step;
        for (const b of rankBlocks[r]) {
          if (b.nodes.length > 1) {
            b.nodes.sort((a, c) => {
              const ba = bary([a.id], adj) ?? posIndex.get(a.id);
              const bc = bary([c.id], adj) ?? posIndex.get(c.id);
              return ba - bc || nodeById.get(a.id).order - nodeById.get(c.id).order;
            });
          }
        }
        rankBlocks[r].sort((a, c) => {
          const ba = bary(a.nodes.map((n) => n.id), adj) ?? posIndex.get(a.nodes[0].id);
          const bc = bary(c.nodes.map((n) => n.id), adj) ?? posIndex.get(c.nodes[0].id);
          return ba - bc || nodeById.get(a.nodes[0].id).order - nodeById.get(c.nodes[0].id).order;
        });
        refreshPos();
      }
    }

    // Measure main-axis thickness and cross-axis span of each rank.
    const rankMainSize = rankBlocks.map((blocks) => {
      let maxMain = 0;
      let hasGrp = false;
      for (const b of blocks) {
        if (b.group) hasGrp = true;
        for (const n of b.nodes) {
          maxMain = Math.max(maxMain, isLR ? n.w : n.h);
        }
      }
      if (!hasGrp) return maxMain;
      return isLR ? maxMain + 2 * GROUP_PAD : maxMain + 2 * GROUP_PAD + GROUP_HEAD;
    });

    const blockCrossSize = (b) => {
      const nodesSpan =
        b.nodes.reduce((sum, n) => sum + (isLR ? n.h : n.w), 0) +
        Math.max(0, b.nodes.length - 1) * NODE_GAP;
      if (!b.group) return nodesSpan;
      const labelMin = isLR ? 0 : measureDiagramText(b.group.label, 11, true) + 28;
      return isLR
        ? nodesSpan + 2 * GROUP_PAD + GROUP_HEAD
        : Math.max(nodesSpan, labelMin) + 2 * GROUP_PAD;
    };

    const rankCrossSize = rankBlocks.map((blocks) => {
      if (blocks.length === 0) return 0;
      let total = 0;
      for (let i = 0; i < blocks.length; i += 1) {
        total += blockCrossSize(blocks[i]);
        if (i + 1 < blocks.length) {
          const betweenGroups = blocks[i].group || blocks[i + 1].group;
          total += betweenGroups ? GROUP_GAP : NODE_GAP;
        }
      }
      return total;
    });
    const maxCross = Math.max(0, ...rankCrossSize);

    // Place ranks along main axis and blocks centered along cross axis.
    let mainCursor = 0;
    for (let r = 0; r < rankCount; r += 1) {
      const rMain = rankMainSize[r];
      const blocks = rankBlocks[r];
      let crossCursor = (maxCross - rankCrossSize[r]) / 2;

      for (let i = 0; i < blocks.length; i += 1) {
        const b = blocks[i];
        const bCross = blockCrossSize(b);

        if (b.group) {
          if (isLR) {
            const gx = mainCursor;
            const gy = crossCursor;
            const gw = rMain;
            const gh = bCross;
            placedGroups.push({
              id: b.group.id,
              label: b.group.label,
              tone: b.group.tone,
              x: gx,
              y: gy,
              w: gw,
              h: gh,
            });
            let ny = gy + GROUP_HEAD + GROUP_PAD;
            for (const n of b.nodes) {
              n.x = gx + (gw - n.w) / 2;
              n.y = ny;
              ny += n.h + NODE_GAP;
            }
          } else {
            const gx = crossCursor;
            const gy = mainCursor;
            const gw = bCross;
            const gh = rMain;
            placedGroups.push({
              id: b.group.id,
              label: b.group.label,
              tone: b.group.tone,
              x: gx,
              y: gy,
              w: gw,
              h: gh,
            });
            const innerSpan =
              b.nodes.reduce((sum, n) => sum + n.w, 0) + Math.max(0, b.nodes.length - 1) * NODE_GAP;
            let nx = gx + (gw - innerSpan) / 2;
            for (const n of b.nodes) {
              n.x = nx;
              n.y = gy + GROUP_HEAD + GROUP_PAD + (gh - GROUP_HEAD - 2 * GROUP_PAD - n.h) / 2;
              nx += n.w + NODE_GAP;
            }
          }
        } else {
          const n = b.nodes[0];
          if (isLR) {
            n.x = mainCursor + (rMain - n.w) / 2;
            n.y = crossCursor;
          } else {
            n.x = crossCursor;
            n.y = mainCursor + (rMain - n.h) / 2;
          }
        }

        crossCursor += bCross;
        if (i + 1 < blocks.length) {
          const betweenGroups = b.group || blocks[i + 1].group;
          crossCursor += betweenGroups ? GROUP_GAP : NODE_GAP;
        }
      }

      mainCursor += rMain + (rankGapAfter[r] ?? 100);
    }
  } else {
    // Mode B: Multi-rank swimlanes with disjoint-interval packing. Groups whose
    // [minRank, maxRank] spans do not intersect share the same horizontal/vertical
    // lane (avoiding wasted diagonal staircases) while strictly preserving zero
    // node or group overlap.
    const rawTracks = rawGroups.map((g, order) => {
      const members = g.members.map((id) => nodeById.get(id).node);
      const minR = Math.min(...members.map((n) => n.rank));
      const maxR = Math.max(...members.map((n) => n.rank));
      return { group: g, nodes: members, minR, maxR, order };
    });
    const ungrouped = nodes.filter((n) => !n.groupId);
    if (ungrouped.length > 0) {
      rawTracks.push({
        group: null,
        nodes: ungrouped,
        minR: Math.min(...ungrouped.map((n) => n.rank)),
        maxR: Math.max(...ungrouped.map((n) => n.rank)),
        order: rawTracks.length,
      });
    }

    // Pack non-overlapping rank intervals onto shared lanes cleanly.
    const sortedTracks = [...rawTracks].sort((a, b) => a.minR - b.minR || a.order - b.order);
    const lanes = [];
    for (const track of sortedTracks) {
      let targetLane = lanes.find((lane) =>
        lane.items.every((other) => track.maxR < other.minR || track.minR > other.maxR),
      );
      if (!targetLane) {
        targetLane = { items: [] };
        lanes.push(targetLane);
      }
      targetLane.items.push(track);
    }

    // Guarantee enough main-axis room between consecutive groups sharing a lane
    // (two GROUP_PADs plus clear breathing space and TB group header if needed).
    const minInterGroupGap = isLR ? 2 * GROUP_PAD + 44 : 2 * GROUP_PAD + GROUP_HEAD + 36;
    for (const lane of lanes) {
      lane.items.sort((a, b) => a.minR - b.minR);
      for (let i = 0; i + 1 < lane.items.length; i += 1) {
        const boundaryRank = lane.items[i].maxR;
        if (boundaryRank < rankCount - 1) {
          rankGapAfter[boundaryRank] = Math.max(rankGapAfter[boundaryRank] ?? 104, minInterGroupGap);
        }
      }
    }

    // Main-axis rank spans shared across all lanes, widened when a single-rank
    // group's title label is wider than its member nodes.
    const rankMainSize = Array(rankCount).fill(0);
    for (const n of nodes) {
      rankMainSize[n.rank] = Math.max(rankMainSize[n.rank], isLR ? n.w : n.h);
    }
    if (isLR) {
      for (const track of rawTracks) {
        if (track.group && track.minR === track.maxR) {
          const minLabelW = measureDiagramText(track.group.label, 11, true) + 20;
          rankMainSize[track.minR] = Math.max(rankMainSize[track.minR], minLabelW);
        }
      }
    }
    const rankStart = Array(rankCount).fill(0);
    let mainCursor = 0;
    for (let r = 0; r < rankCount; r += 1) {
      rankStart[r] = mainCursor;
      mainCursor += rankMainSize[r] + (rankGapAfter[r] ?? 104);
    }

    let crossCursor = 0;
    for (const lane of lanes) {
      const trackMetrics = lane.items.map((track) => {
        const byRank = Array.from({ length: rankCount }, () => []);
        for (const n of track.nodes) byRank[n.rank].push(n);
        let maxCellCross = 0;
        for (let r = 0; r < rankCount; r += 1) {
          const cell = byRank[r];
          if (cell.length === 0) continue;
          const span =
            cell.reduce((sum, n) => sum + (isLR ? n.h : n.w), 0) +
            Math.max(0, cell.length - 1) * NODE_GAP;
          maxCellCross = Math.max(maxCellCross, span);
        }
        const trackPadHead = track.group ? (isLR ? GROUP_HEAD : 0) : 0;
        const trackPadCross = track.group ? 2 * GROUP_PAD : 0;
        const labelMinCross =
          track.group && !isLR ? measureDiagramText(track.group.label, 11, true) + 32 : 0;
        const trackCross = Math.max(maxCellCross, labelMinCross) + trackPadCross + trackPadHead;
        return { track, byRank, trackPadHead, trackPadCross, trackCross };
      });

      const laneCross = Math.max(...trackMetrics.map((m) => m.trackCross));

      for (const m of trackMetrics) {
        const { track, byRank, trackPadHead, trackPadCross, trackCross } = m;
        const itemCrossStart = crossCursor + (laneCross - trackCross) / 2;
        let minMain = Infinity;
        let maxMain = -Infinity;

        for (let r = 0; r < rankCount; r += 1) {
          const cell = byRank[r];
          if (cell.length === 0) continue;
          const span =
            cell.reduce((sum, n) => sum + (isLR ? n.h : n.w), 0) +
            Math.max(0, cell.length - 1) * NODE_GAP;
          const innerStart = itemCrossStart + (track.group ? GROUP_PAD + trackPadHead : 0);
          const innerAvail = trackCross - trackPadCross - trackPadHead;
          let c = innerStart + (innerAvail - span) / 2;
          for (const n of cell) {
            if (isLR) {
              n.x = rankStart[r] + (rankMainSize[r] - n.w) / 2;
              n.y = c;
              minMain = Math.min(minMain, n.x);
              maxMain = Math.max(maxMain, n.x + n.w);
              c += n.h + NODE_GAP;
            } else {
              n.x = c;
              n.y = rankStart[r] + (rankMainSize[r] - n.h) / 2;
              minMain = Math.min(minMain, n.y);
              maxMain = Math.max(maxMain, n.y + n.h);
              c += n.w + NODE_GAP;
            }
          }
        }

        if (track.group && minMain < Infinity) {
          if (isLR) {
            const boxX = rankStart[track.minR] - GROUP_PAD;
            const boxRight = rankStart[track.maxR] + rankMainSize[track.maxR] + GROUP_PAD;
            placedGroups.push({
              id: track.group.id,
              label: track.group.label,
              tone: track.group.tone,
              x: boxX,
              y: itemCrossStart,
              w: boxRight - boxX,
              h: trackCross,
            });
          } else {
            const boxY = rankStart[track.minR] - GROUP_PAD - GROUP_HEAD;
            const boxBottom = rankStart[track.maxR] + rankMainSize[track.maxR] + GROUP_PAD;
            placedGroups.push({
              id: track.group.id,
              label: track.group.label,
              tone: track.group.tone,
              x: itemCrossStart,
              y: boxY,
              w: trackCross,
              h: boxBottom - boxY,
            });
          }
        }
      }

      crossCursor += laneCross + GROUP_GAP;
    }
  }

  for (const n of nodes) {
    n.cx = n.x + n.w / 2;
    n.cy = n.y + n.h / 2;
  }

  // Step 4: Distributed edge ports, smooth Bezier routing, and non-overlapping
  // edge label pills.
  const outBuckets = new Map();
  const inBuckets = new Map();
  const classifyEdge = (e, idx) => {
    const u = nodeById.get(e.from).node;
    const v = nodeById.get(e.to).node;
    const isBidi = bidiPairs.has(canonicalPair(e.from, e.to));
    const isBack = !isBidi && (backEdgeIndices.has(idx) || v.rank < u.rank);
    const sameRank = !isBack && u.rank === v.rank;
    return { u, v, isBidi, isBack, sameRank };
  };

  rawEdges.forEach((e, idx) => {
    const info = classifyEdge(e, idx);
    if (info.isBack || info.sameRank) return;
    if (!outBuckets.has(e.from)) outBuckets.set(e.from, []);
    if (!inBuckets.has(e.to)) inBuckets.set(e.to, []);
    outBuckets.get(e.from).push({ idx, other: info.v });
    inBuckets.get(e.to).push({ idx, other: info.u });
  });

  const outPortOffset = new Map();
  const inPortOffset = new Map();
  const distributePorts = (buckets, targetMap) => {
    for (const [nodeId, list] of buckets.entries()) {
      const host = nodeById.get(nodeId).node;
      list.sort((a, b) => (isLR ? a.other.cy - b.other.cy : a.other.cx - b.other.cx) || a.idx - b.idx);
      const face = isLR ? host.h : host.w;
      const spread = Math.min(face * 0.56, Math.max(0, list.length - 1) * 14);
      list.forEach((item, pos) => {
        const frac = list.length <= 1 ? 0 : pos / (list.length - 1) - 0.5;
        targetMap.set(item.idx, frac * spread);
      });
    }
  };
  distributePorts(outBuckets, outPortOffset);
  distributePorts(inBuckets, inPortOffset);

  const diagramMaxY = Math.max(...nodes.map((n) => n.y + n.h), ...placedGroups.map((g) => g.y + g.h), 0);
  const diagramMaxX = Math.max(...nodes.map((n) => n.x + n.w), ...placedGroups.map((g) => g.x + g.w), 0);
  let backEdgeLane = 0;

  const placedEdges = [];
  const sampleBounds = [];
  const labelBoxes = [];
  const adjacency = new Map(nodes.map((n) => [n.id, { neighbors: new Set(), edges: new Set() }]));

  rawEdges.forEach((e, idx) => {
    const { u, v, isBidi, isBack, sameRank } = classifyEdge(e, idx);
    adjacency.get(u.id).neighbors.add(v.id);
    adjacency.get(u.id).edges.add(idx);
    adjacency.get(v.id).neighbors.add(u.id);
    adjacency.get(v.id).edges.add(idx);

    let path = "";
    let labelPt = { x: (u.cx + v.cx) / 2, y: (u.cy + v.cy) / 2 };

    if (isBack) {
      // Sweeping outer return arc below (LR) or right of (TB) the diagram.
      backEdgeLane += 1;
      const clearance = 36 + backEdgeLane * 24;
      if (isLR) {
        const p0 = { x: u.cx, y: u.y + u.h };
        const p3 = { x: v.cx, y: v.y + v.h };
        const apexY = diagramMaxY + clearance;
        const p1 = { x: p0.x, y: apexY };
        const p2 = { x: p3.x, y: apexY };
        path = `M ${fmtCoord(p0.x)} ${fmtCoord(p0.y)} C ${fmtCoord(p1.x)} ${fmtCoord(p1.y)}, ${fmtCoord(p2.x)} ${fmtCoord(p2.y)}, ${fmtCoord(p3.x)} ${fmtCoord(p3.y)}`;
        labelPt = evalCubic(p0, p1, p2, p3, 0.5);
        sampleBounds.push(evalCubic(p0, p1, p2, p3, 0.25), labelPt, evalCubic(p0, p1, p2, p3, 0.75));
      } else {
        const p0 = { x: u.x + u.w, y: u.cy };
        const p3 = { x: v.x + v.w, y: v.cy };
        const apexX = diagramMaxX + clearance;
        const p1 = { x: apexX, y: p0.y };
        const p2 = { x: apexX, y: p3.y };
        path = `M ${fmtCoord(p0.x)} ${fmtCoord(p0.y)} C ${fmtCoord(p1.x)} ${fmtCoord(p1.y)}, ${fmtCoord(p2.x)} ${fmtCoord(p2.y)}, ${fmtCoord(p3.x)} ${fmtCoord(p3.y)}`;
        labelPt = evalCubic(p0, p1, p2, p3, 0.5);
        sampleBounds.push(evalCubic(p0, p1, p2, p3, 0.25), labelPt, evalCubic(p0, p1, p2, p3, 0.75));
      }
    } else if (sameRank) {
      // Same-rank connection: direct vertical/horizontal segment if adjacent, or smooth side arc.
      if (isLR) {
        const goingDown = v.cy > u.cy;
        const p0 = { x: u.cx, y: goingDown ? u.y + u.h : u.y };
        const p3 = { x: v.cx, y: goingDown ? v.y : v.y + v.h };
        const bow = isBidi ? (goingDown ? 26 : -26) : 18;
        const midX = Math.max(u.x + u.w, v.x + v.w) + bow;
        const midY = (p0.y + p3.y) / 2;
        const hasBetween = nodes.some(
          (other) =>
            other.id !== u.id &&
            other.id !== v.id &&
            other.rank === u.rank &&
            other.cy > Math.min(u.cy, v.cy) &&
            other.cy < Math.max(u.cy, v.cy),
        );
        if (hasBetween || isBidi) {
          const s0 = { x: u.x + u.w, y: u.cy };
          const s3 = { x: v.x + v.w, y: v.cy };
          const ctrl = { x: midX + (hasBetween ? 22 : 0), y: midY };
          path = `M ${fmtCoord(s0.x)} ${fmtCoord(s0.y)} Q ${fmtCoord(ctrl.x)} ${fmtCoord(ctrl.y)}, ${fmtCoord(s3.x)} ${fmtCoord(s3.y)}`;
          labelPt = evalQuad(s0, ctrl, s3, 0.5);
          sampleBounds.push(labelPt);
        } else {
          path = `M ${fmtCoord(p0.x)} ${fmtCoord(p0.y)} L ${fmtCoord(p3.x)} ${fmtCoord(p3.y)}`;
          labelPt = { x: p0.x, y: midY };
        }
      } else {
        const goingRight = v.cx > u.cx;
        const p0 = { x: goingRight ? u.x + u.w : u.x, y: u.cy };
        const p3 = { x: goingRight ? v.x : v.x + v.w, y: v.cy };
        const bow = isBidi ? (goingRight ? -22 : 22) : 0;
        const ctrl = { x: (p0.x + p3.x) / 2, y: (p0.y + p3.y) / 2 + bow };
        path = `M ${fmtCoord(p0.x)} ${fmtCoord(p0.y)} Q ${fmtCoord(ctrl.x)} ${fmtCoord(ctrl.y)}, ${fmtCoord(p3.x)} ${fmtCoord(p3.y)}`;
        labelPt = evalQuad(p0, ctrl, p3, 0.5);
        sampleBounds.push(labelPt);
      }
    } else {
      // Forward edge (or reverse half of a bidirectional pair).
      const forward = u.rank < v.rank;
      const bidiShift = isBidi ? (forward ? -15 : 15) : 0;
      const outOff = (outPortOffset.get(idx) ?? 0) + (isBidi ? bidiShift * 0.55 : 0);
      const inOff = (inPortOffset.get(idx) ?? 0) + (isBidi ? bidiShift * 0.55 : 0);

      if (isLR) {
        const p0 = { x: forward ? u.x + u.w : u.x, y: u.cy + outOff };
        const p3 = { x: forward ? v.x : v.x + v.w, y: v.cy + inOff };
        const dx = p3.x - p0.x;
        const span = Math.max(40, Math.abs(dx) * 0.46);
        const sign = dx >= 0 ? 1 : -1;
        let archY = bidiShift;

        // If spanning multiple ranks, arch gently around intermediate nodes.
        if (Math.abs(v.rank - u.rank) > 1) {
          const minX = Math.min(p0.x, p3.x);
          const maxX = Math.max(p0.x, p3.x);
          const midY = (p0.y + p3.y) / 2;
          const blocker = nodes.find(
            (other) =>
              other.id !== u.id &&
              other.id !== v.id &&
              other.x + other.w > minX &&
              other.x < maxX &&
              midY >= other.y - 10 &&
              midY <= other.y + other.h + 10,
          );
          if (blocker) {
            const goAbove = midY <= blocker.cy;
            archY = goAbove ? blocker.y - 24 - midY : blocker.y + blocker.h + 24 - midY;
          }
        }

        const p1 = { x: p0.x + sign * span, y: p0.y + archY };
        const p2 = { x: p3.x - sign * span, y: p3.y + archY };
        path = `M ${fmtCoord(p0.x)} ${fmtCoord(p0.y)} C ${fmtCoord(p1.x)} ${fmtCoord(p1.y)}, ${fmtCoord(p2.x)} ${fmtCoord(p2.y)}, ${fmtCoord(p3.x)} ${fmtCoord(p3.y)}`;
        labelPt = evalCubic(p0, p1, p2, p3, 0.5);
        sampleBounds.push(evalCubic(p0, p1, p2, p3, 0.25), labelPt, evalCubic(p0, p1, p2, p3, 0.75));
      } else {
        const p0 = { x: u.cx + outOff, y: forward ? u.y + u.h : u.y };
        const p3 = { x: v.cx + inOff, y: forward ? v.y : v.y + v.h };
        const dy = p3.y - p0.y;
        const span = Math.max(34, Math.abs(dy) * 0.46);
        const sign = dy >= 0 ? 1 : -1;
        let archX = bidiShift;

        if (Math.abs(v.rank - u.rank) > 1) {
          const minY = Math.min(p0.y, p3.y);
          const maxY = Math.max(p0.y, p3.y);
          const midX = (p0.x + p3.x) / 2;
          const blocker = nodes.find(
            (other) =>
              other.id !== u.id &&
              other.id !== v.id &&
              other.y + other.h > minY &&
              other.y < maxY &&
              midX >= other.x - 10 &&
              midX <= other.x + other.w + 10,
          );
          if (blocker) {
            const goLeft = midX <= blocker.cx;
            archX = goLeft ? blocker.x - 24 - midX : blocker.x + blocker.w + 24 - midX;
          }
        }

        const p1 = { x: p0.x + archX, y: p0.y + sign * span };
        const p2 = { x: p3.x + archX, y: p3.y - sign * span };
        path = `M ${fmtCoord(p0.x)} ${fmtCoord(p0.y)} C ${fmtCoord(p1.x)} ${fmtCoord(p1.y)}, ${fmtCoord(p2.x)} ${fmtCoord(p2.y)}, ${fmtCoord(p3.x)} ${fmtCoord(p3.y)}`;
        labelPt = evalCubic(p0, p1, p2, p3, 0.5);
        sampleBounds.push(evalCubic(p0, p1, p2, p3, 0.25), labelPt, evalCubic(p0, p1, p2, p3, 0.75));
      }
    }

    let labelBox = null;
    if (e.label) {
      const lw = Math.ceil(measureDiagramText(e.label, 10.5, false) + 14);
      const lh = 20;
      labelBox = {
        x: labelPt.x - lw / 2,
        y: labelPt.y - lh / 2,
        w: lw,
        h: lh,
        text: e.label,
      };
      labelBoxes.push(labelBox);
    }

    placedEdges.push({
      index: idx,
      from: e.from,
      to: e.to,
      label: e.label ?? null,
      style: e.style ?? "solid",
      tone: e.tone ?? "neutral",
      note: e.note ?? null,
      isBackEdge: isBack,
      isBidirectional: e.style === "bidirectional",
      path,
      labelBox,
    });
  });

  resolveLabelCollisions(labelBoxes, nodes);

  // Step 5: Normalize coordinates to start cleanly at DIAGRAM_MARGIN.
  let minX = Infinity;
  let minY = Infinity;
  let maxX = -Infinity;
  let maxY = -Infinity;
  const includeRect = (r) => {
    minX = Math.min(minX, r.x);
    minY = Math.min(minY, r.y);
    maxX = Math.max(maxX, r.x + r.w);
    maxY = Math.max(maxY, r.y + r.h);
  };
  for (const g of placedGroups) includeRect(g);
  for (const n of nodes) includeRect(n);
  for (const lb of labelBoxes) includeRect(lb);
  for (const pt of sampleBounds) {
    minX = Math.min(minX, pt.x - 10);
    minY = Math.min(minY, pt.y - 10);
    maxX = Math.max(maxX, pt.x + 10);
    maxY = Math.max(maxY, pt.y + 10);
  }
  if (!Number.isFinite(minX)) {
    minX = 0;
    minY = 0;
    maxX = 480;
    maxY = 200;
  }

  const dx = DIAGRAM_MARGIN - minX;
  const dy = DIAGRAM_MARGIN - minY;
  const shiftPath = (d) =>
    d.replace(/(-?\d+(?:\.\d+)?)\s+(-?\d+(?:\.\d+)?)/g, (_m, xStr, yStr) => {
      const nx = fmtCoord(Number(xStr) + dx);
      const ny = fmtCoord(Number(yStr) + dy);
      return `${nx} ${ny}`;
    });

  for (const g of placedGroups) {
    g.x = fmtCoord(g.x + dx);
    g.y = fmtCoord(g.y + dy);
  }
  for (const n of nodes) {
    n.x = fmtCoord(n.x + dx);
    n.y = fmtCoord(n.y + dy);
    n.cx = fmtCoord(n.x + n.w / 2);
    n.cy = fmtCoord(n.y + n.h / 2);
  }
  for (const edge of placedEdges) {
    edge.path = shiftPath(edge.path);
    if (edge.labelBox) {
      edge.labelBox.x = fmtCoord(edge.labelBox.x + dx);
      edge.labelBox.y = fmtCoord(edge.labelBox.y + dy);
    }
  }

  return {
    kind,
    direction,
    width: Math.max(420, Math.ceil(maxX - minX + 2 * DIAGRAM_MARGIN)),
    height: Math.max(180, Math.ceil(maxY - minY + 2 * DIAGRAM_MARGIN)),
    groups: placedGroups,
    nodes,
    edges: placedEdges,
    adjacency,
  };
}

/**
 * UML-style Sequence Diagram layout with dynamic lifeline spacing, numbered
 * steps, phase/alt/loop/critical bands, and anchored callout notes.
 */
function layoutSequenceDiagram(spec) {
  const rawParticipants = spec.participants ?? [];
  const participants = rawParticipants.map((p, index) => {
    const badge = NODE_KIND_BADGE[p.kind] ?? "ACTOR";
    const titleLines = wrapDiagramLines(p.label, 160, 12.5, true, 2, false);
    const subLines = p.subtitle ? wrapDiagramLines(p.subtitle, 164, 10.5, false, 1, true) : [];
    const textW = Math.max(
      titleLines.reduce((m, l) => Math.max(m, measureDiagramText(l, 12.5, true, false)), 0),
      subLines.reduce((m, l) => Math.max(m, measureDiagramText(l, 10.5, false, true)), 0),
      measureDiagramText(badge, 9.5, true, false) + (p.entityUri ? 38 : 22),
    );
    const w = Math.max(140, Math.min(208, Math.ceil(textW + 30)));
    const h = Math.max(48, 10 + 16 + titleLines.length * 15 + (subLines.length ? 15 : 0) + 8);
    return {
      id: p.id,
      index,
      label: p.label,
      subtitle: p.subtitle ?? null,
      titleLines,
      subLines,
      kind: p.kind ?? "module",
      badge,
      status: p.status ?? "neutral",
      entityUri: p.entityUri ?? null,
      w,
      h,
      x: 0,
      y: DIAGRAM_MARGIN,
      cx: 0,
    };
  });

  const pById = new Map(participants.map((p) => [p.id, p]));
  const rawSteps = (spec.steps ?? []).filter((s) => pById.has(s.from) && pById.has(s.to));
  const rawPhases = spec.phases ?? [];
  const rawNotes = (spec.notes ?? []).filter((n) => (n.over ?? []).some((id) => pById.has(id)));

  // Normalize participant card height so top headers align cleanly.
  const headH = Math.max(50, ...participants.map((p) => p.h));
  for (const p of participants) p.h = headH;

  // Dynamic center-to-center spacing between adjacent lifelines sized to labels.
  const colGaps = Array(Math.max(0, participants.length - 1)).fill(0);
  for (let i = 0; i + 1 < participants.length; i += 1) {
    colGaps[i] = Math.max(186, (participants[i].w + participants[i + 1].w) / 2 + 44);
  }
  for (const step of rawSteps) {
    const fi = pById.get(step.from).index;
    const ti = pById.get(step.to).index;
    if (Math.abs(fi - ti) === 1) {
      const slot = Math.min(fi, ti);
      const labelW = measureDiagramText(step.label, 11.5, false);
      const wanted = Math.min(286, Math.max(colGaps[slot], labelW + 66));
      colGaps[slot] = wanted;
    }
  }

  let curCx = DIAGRAM_MARGIN + (participants[0]?.w ?? 140) / 2 + 12;
  for (let i = 0; i < participants.length; i += 1) {
    const p = participants[i];
    p.cx = fmtCoord(curCx);
    p.x = fmtCoord(curCx - p.w / 2);
    if (i < colGaps.length) curCx += colGaps[i];
  }

  // Group notes by `afterStep` (0..steps.length) and phase starts by `fromStep`.
  const notesAfter = new Map();
  rawNotes.forEach((n, idx) => {
    const key = Math.max(0, Math.min(rawSteps.length, n.afterStep ?? 0));
    if (!notesAfter.has(key)) notesAfter.set(key, []);
    notesAfter.get(key).push({ ...n, _origIdx: idx });
  });

  const phasesStartingAt = new Map();
  rawPhases.forEach((ph) => {
    const start = Math.max(1, Math.min(rawSteps.length, ph.fromStep ?? 1));
    if (!phasesStartingAt.has(start)) phasesStartingAt.set(start, []);
    phasesStartingAt.get(start).push(ph);
  });

  let y = DIAGRAM_MARGIN + headH + 26;
  const placedSteps = [];
  const placedNotes = [];
  const stepTopY = new Map();
  const stepBottomY = new Map();
  let extraRightX = participants.length > 0 ? participants[participants.length - 1].x + participants[participants.length - 1].w : 400;

  const placeNotesFor = (afterStep) => {
    const list = notesAfter.get(afterStep) ?? [];
    for (const note of list) {
      const targets = note.over.map((id) => pById.get(id)).filter(Boolean);
      const xs = targets.map((p) => p.cx);
      const minCx = Math.min(...xs);
      const maxCx = Math.max(...xs);
      const spanW = Math.max(196, Math.min(380, maxCx - minCx + 150));
      const lines = wrapDiagramLines(note.text, spanW - 24, 11, false, 3);
      const boxW = Math.max(
        176,
        Math.min(
          spanW,
          Math.ceil(lines.reduce((m, l) => Math.max(m, measureDiagramText(l, 11, false)), 0) + 26),
        ),
      );
      const boxH = lines.length * 15 + 16;
      const boxX = Math.max(DIAGRAM_MARGIN, (minCx + maxCx) / 2 - boxW / 2);
      placedNotes.push({
        index: placedNotes.length,
        over: note.over,
        text: note.text,
        lines,
        tone: note.tone ?? "neutral",
        x: fmtCoord(boxX),
        y: fmtCoord(y),
        w: boxW,
        h: boxH,
      });
      extraRightX = Math.max(extraRightX, boxX + boxW);
      y += boxH + 16;
    }
  };

  placeNotesFor(0);

  rawSteps.forEach((step, idx) => {
    const stepNum = idx + 1;
    const startingPhases = phasesStartingAt.get(stepNum) ?? [];
    if (startingPhases.length > 0) {
      y += 26;
    }

    const fromP = pById.get(step.from);
    const toP = pById.get(step.to);
    const isSelf = step.from === step.to || step.kind === "self";
    const spanPx = isSelf ? 170 : Math.max(120, Math.abs(toP.cx - fromP.cx) - 48);
    const labelLines = wrapDiagramLines(step.label, spanPx, 11.5, false, 2);
    const labelW = Math.ceil(
      labelLines.reduce((m, l) => Math.max(m, measureDiagramText(l, 11.5, false)), 0) + 16,
    );
    const labelH = labelLines.length * 15 + 8;

    const topOfStep = y;
    stepTopY.set(stepNum, topOfStep);

    if (isSelf) {
      const loopW = 42;
      const loopH = 26;
      const arrowY = y + 10;
      const x = fromP.cx;
      const path = `M ${fmtCoord(x)} ${fmtCoord(arrowY)} H ${fmtCoord(x + loopW)} Q ${fmtCoord(x + loopW + 8)} ${fmtCoord(arrowY)} ${fmtCoord(x + loopW + 8)} ${fmtCoord(arrowY + 8)} V ${fmtCoord(arrowY + loopH - 8)} Q ${fmtCoord(x + loopW + 8)} ${fmtCoord(arrowY + loopH)} ${fmtCoord(x + loopW)} ${fmtCoord(arrowY + loopH)} H ${fmtCoord(x + 4)}`;
      const labelBox = {
        x: fmtCoord(x + loopW + 16),
        y: fmtCoord(arrowY + loopH / 2 - labelH / 2),
        w: labelW,
        h: labelH,
        lines: labelLines,
      };
      extraRightX = Math.max(extraRightX, labelBox.x + labelBox.w);
      placedSteps.push({
        index: idx,
        number: stepNum,
        from: step.from,
        to: step.to,
        fromIdx: fromP.index,
        toIdx: toP.index,
        label: step.label,
        labelLines,
        kind: "self",
        tone: step.tone ?? "neutral",
        note: step.note ?? null,
        y: fmtCoord(arrowY),
        x1: fromP.cx,
        x2: fromP.cx,
        isSelf: true,
        path,
        labelBox,
        badgePos: { x: fmtCoord(x - 16), y: fmtCoord(arrowY + loopH / 2) },
      });
      y += Math.max(loopH + 22, labelH + 18);
    } else {
      const goingRight = toP.cx > fromP.cx;
      const arrowY = y + labelH + 8;
      const x1 = fromP.cx;
      const x2 = toP.cx + (goingRight ? -4 : 4);
      const path = `M ${fmtCoord(x1)} ${fmtCoord(arrowY)} L ${fmtCoord(x2)} ${fmtCoord(arrowY)}`;
      const midX = (fromP.cx + toP.cx) / 2;
      const labelBox = {
        x: fmtCoord(midX - labelW / 2),
        y: fmtCoord(arrowY - labelH - 6),
        w: labelW,
        h: labelH,
        lines: labelLines,
      };
      placedSteps.push({
        index: idx,
        number: stepNum,
        from: step.from,
        to: step.to,
        fromIdx: fromP.index,
        toIdx: toP.index,
        label: step.label,
        labelLines,
        kind: step.kind ?? "sync",
        tone: step.tone ?? "neutral",
        note: step.note ?? null,
        y: fmtCoord(arrowY),
        x1: fromP.cx,
        x2: toP.cx,
        isSelf: false,
        path,
        labelBox,
        badgePos: { x: fmtCoord(fromP.cx + (goingRight ? 16 : -16)), y: fmtCoord(arrowY) },
      });
      y = arrowY + 22;
    }

    stepBottomY.set(stepNum, y - 6);
    placeNotesFor(stepNum);
  });

  // Compute phase highlight rectangles spanning their step ranges.
  const minBandX = participants.length > 0 ? participants[0].x - 10 : DIAGRAM_MARGIN;
  const maxBandX = Math.max(
    extraRightX + 10,
    participants.length > 0
      ? participants[participants.length - 1].x + participants[participants.length - 1].w + 10
      : 420,
  );
  const placedPhases = rawPhases.map((ph, idx) => {
    const s1 = Math.max(1, Math.min(rawSteps.length, ph.fromStep ?? 1));
    const s2 = Math.max(s1, Math.min(rawSteps.length, ph.toStep ?? s1));
    const top = (stepTopY.get(s1) ?? DIAGRAM_MARGIN + headH + 20) - 24;
    const bottom = (stepBottomY.get(s2) ?? top + 40) + 8;
    const tagPrefix = ph.kind && ph.kind !== "phase" ? `${ph.kind}: ` : "";
    const tagText = `${tagPrefix}${ph.label}`;
    const tagW = Math.ceil(measureDiagramText(tagText, 10.5, true) + 16);
    return {
      index: idx,
      label: ph.label,
      tagText,
      kind: ph.kind ?? "phase",
      x: fmtCoord(minBandX),
      y: fmtCoord(top),
      w: fmtCoord(maxBandX - minBandX),
      h: fmtCoord(Math.max(36, bottom - top)),
      tagW,
    };
  });

  const lifelineTopY = DIAGRAM_MARGIN + headH;
  const lifelineBottomY = y + 8;
  const showFooters = placedSteps.length >= 6;
  const totalHeight = lifelineBottomY + (showFooters ? headH + 8 : 0) + DIAGRAM_MARGIN;
  const totalWidth = Math.max(460, Math.ceil(maxBandX + DIAGRAM_MARGIN));

  return {
    kind: "sequence",
    width: totalWidth,
    height: Math.ceil(totalHeight),
    topY: lifelineTopY,
    bottomY: lifelineBottomY,
    showFooters,
    participants,
    phases: placedPhases,
    steps: placedSteps,
    notes: placedNotes,
  };
}

/**
 * State Machine layout with BFS layering from initial states, start/terminal
 * glyphs, opposite-curving bidirectional arcs, and teardrop self-loops.
 */
function layoutStateDiagram(spec) {
  const states = (spec.states ?? []).map((st, order) => {
    const titleLines = wrapDiagramLines(st.label, 170, 12.5, true, 2, false);
    const subLines = st.subtitle ? wrapDiagramLines(st.subtitle, 176, 10.5, false, 2, true) : [];
    const textW = Math.max(
      titleLines.reduce((m, l) => Math.max(m, measureDiagramText(l, 12.5, true, false)), 0),
      subLines.reduce((m, l) => Math.max(m, measureDiagramText(l, 10.5, false, true)), 0),
    );
    const w = Math.max(144, Math.min(228, Math.ceil(textW + 42 + (st.entityUri ? 16 : 0))));
    const h = Math.max(52, Math.ceil(14 + titleLines.length * 16 + (subLines.length ? 4 + subLines.length * 13.5 : 0) + 14));
    return {
      id: st.id,
      order,
      label: st.label,
      subtitle: st.subtitle ?? null,
      titleLines,
      subLines,
      kind: st.kind ?? "normal",
      status: st.status ?? "neutral",
      note: st.note ?? null,
      entityUri: st.entityUri ?? null,
      w,
      h,
      x: 0,
      y: 0,
      cx: 0,
      cy: 0,
      rank: 0,
      entryMarker: null,
    };
  });

  const stById = new Map(states.map((s) => [s.id, s]));
  const rawTr = (spec.transitions ?? []).filter((t) => stById.has(t.from) && stById.has(t.to));

  // BFS ranks starting from initial states (or lowest in-degree state).
  const out = new Map(states.map((s) => [s.id, []]));
  const inCount = new Map(states.map((s) => [s.id, 0]));
  for (const t of rawTr) {
    if (t.from === t.to) continue;
    out.get(t.from).push(t.to);
    inCount.set(t.to, inCount.get(t.to) + 1);
  }

  const rankOf = new Map();
  let seeds = states.filter((s) => s.kind === "initial").map((s) => s.id);
  if (seeds.length === 0 && states.length > 0) {
    const minIn = Math.min(...states.map((s) => inCount.get(s.id)));
    seeds = [states.find((s) => inCount.get(s.id) === minIn).id];
  }
  const bfsQueue = [];
  for (const id of seeds) {
    rankOf.set(id, 0);
    bfsQueue.push(id);
  }
  let qHead = 0;
  while (qHead < bfsQueue.length) {
    const u = bfsQueue[qHead++];
    const ru = rankOf.get(u);
    for (const v of out.get(u)) {
      if (!rankOf.has(v)) {
        rankOf.set(v, ru + 1);
        bfsQueue.push(v);
      }
    }
  }
  const maxSeen = rankOf.size > 0 ? Math.max(...rankOf.values()) : 0;
  for (const s of states) {
    if (!rankOf.has(s.id)) rankOf.set(s.id, maxSeen + 1);
    s.rank = rankOf.get(s.id);
  }

  // Pull sink terminal states to the rightmost column for visual clarity.
  const maxRank = Math.max(0, ...states.map((s) => s.rank));
  for (const s of states) {
    if (s.kind === "terminal" && out.get(s.id).length === 0 && maxRank > 0) {
      s.rank = maxRank;
    }
  }

  const cols = Array.from({ length: maxRank + 1 }, () => []);
  for (const s of states) cols[s.rank].push(s);
  for (const col of cols) {
    col.sort((a, b) => {
      const errRank = (s) => (s.kind === "error" ? 1 : 0);
      return errRank(a) - errRank(b) || a.order - b.order;
    });
  }

  // Place columns left-to-right with generous gaps for curved transition labels.
  const COL_GAP = 128;
  const ROW_GAP = 56;
  const colWidths = cols.map((c) => Math.max(0, ...c.map((s) => s.w)));
  const colHeights = cols.map(
    (c) => c.reduce((sum, s) => sum + s.h, 0) + Math.max(0, c.length - 1) * ROW_GAP,
  );
  const maxH = Math.max(0, ...colHeights);

  let curX = 36;
  for (let r = 0; r < cols.length; r += 1) {
    const col = cols[r];
    let curY = (maxH - colHeights[r]) / 2;
    for (const s of col) {
      s.x = curX + (colWidths[r] - s.w) / 2;
      s.y = curY;
      s.cx = s.x + s.w / 2;
      s.cy = s.y + s.h / 2;
      if (s.kind === "initial") {
        s.entryMarker = {
          cx: s.x - 32,
          cy: s.cy,
          path: `M ${fmtCoord(s.x - 26)} ${fmtCoord(s.cy)} L ${fmtCoord(s.x - 4)} ${fmtCoord(s.cy)}`,
        };
      }
      curY += s.h + ROW_GAP;
    }
    curX += colWidths[r] + COL_GAP;
  }

  const directed = new Set(rawTr.filter((t) => t.from !== t.to).map((t) => `${t.from}\0${t.to}`));
  const adjacency = new Map(states.map((s) => [s.id, { neighbors: new Set(), edges: new Set() }]));
  const placedTransitions = [];
  const labelBoxes = [];
  const sampleBounds = [];

  rawTr.forEach((tr, idx) => {
    const u = stById.get(tr.from);
    const v = stById.get(tr.to);
    adjacency.get(u.id).neighbors.add(v.id);
    adjacency.get(u.id).edges.add(idx);
    adjacency.get(v.id).neighbors.add(u.id);
    adjacency.get(v.id).edges.add(idx);

    const isSelf = u.id === v.id;
    const isBidi = !isSelf && directed.has(`${v.id}\0${u.id}`);
    const tone = tr.style === "error" ? "bad" : tr.style === "recovery" ? "ok" : "neutral";
    let path = "";
    let labelPt = { x: (u.cx + v.cx) / 2, y: (u.cy + v.cy) / 2 };

    if (isSelf) {
      const p0 = { x: u.cx - 16, y: u.y };
      const p3 = { x: u.cx + 16, y: u.y };
      const p1 = { x: u.cx - 34, y: u.y - 48 };
      const p2 = { x: u.cx + 34, y: u.y - 48 };
      path = `M ${fmtCoord(p0.x)} ${fmtCoord(p0.y)} C ${fmtCoord(p1.x)} ${fmtCoord(p1.y)}, ${fmtCoord(p2.x)} ${fmtCoord(p2.y)}, ${fmtCoord(p3.x)} ${fmtCoord(p3.y)}`;
      const apex = evalCubic(p0, p1, p2, p3, 0.5);
      labelPt = { x: apex.x, y: apex.y - 12 };
      sampleBounds.push(apex, labelPt);
    } else {
      const sameCol = u.rank === v.rank;
      const forward = u.rank < v.rank || (sameCol && u.cy < v.cy);
      const p0 = sameCol
        ? { x: forward ? u.x + u.w : u.x, y: u.cy }
        : { x: forward ? u.x + u.w : u.x, y: u.cy + (isBidi ? (forward ? -10 : 10) : 0) };
      const p3 = sameCol
        ? { x: forward ? v.x + v.w : v.x, y: v.cy }
        : { x: forward ? v.x : v.x + v.w, y: v.cy + (isBidi ? (forward ? -10 : 10) : 0) };

      const mx = (p0.x + p3.x) / 2;
      const my = (p0.y + p3.y) / 2;
      let ctrl;
      if (sameCol) {
        const bow = forward ? 46 : -46;
        ctrl = { x: mx + bow, y: my };
      } else {
        const rankSpan = Math.abs(v.rank - u.rank);
        let curve = isBidi ? (forward ? -36 : 36) : rankSpan > 1 ? (forward ? -44 : 44) : 0;
        // If jumping across columns, ensure we bow clear of intermediate states.
        if (rankSpan > 1 && curve === 0) curve = -44;
        ctrl = { x: mx, y: my + curve };
      }
      path = `M ${fmtCoord(p0.x)} ${fmtCoord(p0.y)} Q ${fmtCoord(ctrl.x)} ${fmtCoord(ctrl.y)}, ${fmtCoord(p3.x)} ${fmtCoord(p3.y)}`;
      labelPt = evalQuad(p0, ctrl, p3, 0.5);
      sampleBounds.push(evalQuad(p0, ctrl, p3, 0.25), labelPt, evalQuad(p0, ctrl, p3, 0.75));
    }

    let labelBox = null;
    if (tr.label) {
      const lw = Math.ceil(measureDiagramText(tr.label, 10.5, false) + 14);
      const lh = 20;
      labelBox = {
        x: labelPt.x - lw / 2,
        y: labelPt.y - lh / 2,
        w: lw,
        h: lh,
        text: tr.label,
      };
      labelBoxes.push(labelBox);
    }

    placedTransitions.push({
      index: idx,
      from: tr.from,
      to: tr.to,
      label: tr.label ?? null,
      style: tr.style ?? "normal",
      tone,
      note: tr.note ?? null,
      isSelf,
      isBidirectional: isBidi,
      path,
      labelBox,
    });
  });

  resolveLabelCollisions(labelBoxes, states);

  let minX = Infinity;
  let minY = Infinity;
  let maxX = -Infinity;
  let maxY = -Infinity;
  for (const s of states) {
    minX = Math.min(minX, s.entryMarker ? s.entryMarker.cx - 8 : s.x);
    minY = Math.min(minY, s.y);
    maxX = Math.max(maxX, s.x + s.w);
    maxY = Math.max(maxY, s.y + s.h);
  }
  for (const lb of labelBoxes) {
    minX = Math.min(minX, lb.x);
    minY = Math.min(minY, lb.y);
    maxX = Math.max(maxX, lb.x + lb.w);
    maxY = Math.max(maxY, lb.y + lb.h);
  }
  for (const pt of sampleBounds) {
    minX = Math.min(minX, pt.x - 10);
    minY = Math.min(minY, pt.y - 10);
    maxX = Math.max(maxX, pt.x + 10);
    maxY = Math.max(maxY, pt.y + 10);
  }
  if (!Number.isFinite(minX)) {
    minX = 0;
    minY = 0;
    maxX = 420;
    maxY = 180;
  }

  const dx = DIAGRAM_MARGIN - minX;
  const dy = DIAGRAM_MARGIN - minY;
  const shiftPath = (d) =>
    d.replace(/(-?\d+(?:\.\d+)?)\s+(-?\d+(?:\.\d+)?)/g, (_m, xStr, yStr) => {
      return `${fmtCoord(Number(xStr) + dx)} ${fmtCoord(Number(yStr) + dy)}`;
    });

  for (const s of states) {
    s.x = fmtCoord(s.x + dx);
    s.y = fmtCoord(s.y + dy);
    s.cx = fmtCoord(s.x + s.w / 2);
    s.cy = fmtCoord(s.y + s.h / 2);
    if (s.entryMarker) {
      s.entryMarker.cx = fmtCoord(s.entryMarker.cx + dx);
      s.entryMarker.cy = fmtCoord(s.entryMarker.cy + dy);
      s.entryMarker.path = shiftPath(s.entryMarker.path);
    }
  }
  for (const tr of placedTransitions) {
    tr.path = shiftPath(tr.path);
    if (tr.labelBox) {
      tr.labelBox.x = fmtCoord(tr.labelBox.x + dx);
      tr.labelBox.y = fmtCoord(tr.labelBox.y + dy);
    }
  }

  return {
    kind: "state",
    width: Math.max(420, Math.ceil(maxX - minX + 2 * DIAGRAM_MARGIN)),
    height: Math.max(180, Math.ceil(maxY - minY + 2 * DIAGRAM_MARGIN)),
    states,
    transitions: placedTransitions,
    adjacency,
  };
}

/** Dispatches layout for a typed `ProjectDiagram` (or raw `spec`). */
function layoutProjectDiagram(diagram) {
  const spec = diagram?.spec ?? diagram;
  if (!spec || typeof spec !== "object") return null;
  switch (spec.kind) {
    case "architecture":
    case "flow":
      return layoutGraphDiagram(spec);
    case "sequence":
      return layoutSequenceDiagram(spec);
    case "state":
      return layoutStateDiagram(spec);
    default:
      return null;
  }
}

// --- Deterministic Exporters (Mermaid, D2, Standalone SVG) ---

function mermaidQuote(text) {
  return String(text ?? "")
    .replace(/"/g, "&quot;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/\r?\n/g, " ");
}

function safeId(raw, fallback = "n") {
  const clean = String(raw ?? "").replace(/[^A-Za-z0-9_]/g, "_");
  return /^[A-Za-z_]/.test(clean) ? clean : `${fallback}_${clean || "x"}`;
}

/** Exports a typed `ProjectDiagram` into clean, copy-ready Mermaid syntax. */
function diagramToMermaid(diagram) {
  const spec = diagram?.spec;
  if (!spec) return "";

  if (spec.kind === "architecture" || spec.kind === "flow") {
    const dir = spec.direction === "TB" ? "TB" : "LR";
    const lines = [`flowchart ${dir}`];
    const nodeLine = (n) => {
      const id = safeId(n.id);
      const text = n.subtitle
        ? `${mermaidQuote(n.label)}<br/><small>${mermaidQuote(n.subtitle)}</small>`
        : mermaidQuote(n.label);
      if (n.kind === "decision") return `${id}{"${text}"}`;
      if (n.kind === "store") return `${id}[("${text}")]`;
      if (n.kind === "pr" || n.kind === "session" || n.kind === "event") return `${id}(["${text}"])`;
      return `${id}["${text}"]`;
    };
    const byId = new Map((spec.nodes ?? []).map((n) => [n.id, n]));
    const inGroup = new Set();
    for (const g of spec.groups ?? []) {
      const members = (g.members ?? []).filter((id) => byId.has(id));
      if (members.length === 0) continue;
      lines.push(`  subgraph ${safeId(g.id, "g")}["${mermaidQuote(g.label)}"]`);
      for (const id of members) {
        inGroup.add(id);
        lines.push(`    ${nodeLine(byId.get(id))}`);
      }
      lines.push("  end");
    }
    for (const n of spec.nodes ?? []) {
      if (!inGroup.has(n.id)) lines.push(`  ${nodeLine(n)}`);
    }
    for (const e of spec.edges ?? []) {
      const from = safeId(e.from);
      const to = safeId(e.to);
      const arrow =
        e.style === "dashed"
          ? "-.->"
          : e.style === "emphasis"
            ? "==>"
            : e.style === "bidirectional"
              ? "<-->"
              : "-->";
      const lbl = e.label ? `|"${mermaidQuote(e.label)}"|` : "";
      lines.push(`  ${from} ${arrow}${lbl} ${to}`);
    }
    return lines.join("\n");
  }

  if (spec.kind === "sequence") {
    const lines = ["sequenceDiagram"];
    for (const p of spec.participants ?? []) {
      const label = p.subtitle ? `${p.label} (${p.subtitle})` : p.label;
      lines.push(`  participant ${safeId(p.id, "p")} as ${mermaidQuote(label)}`);
    }
    const notesAfter = new Map();
    for (const n of spec.notes ?? []) {
      const k = n.afterStep ?? 0;
      if (!notesAfter.has(k)) notesAfter.set(k, []);
      notesAfter.get(k).push(n);
    }
    const emitNotes = (k, indent) => {
      for (const n of notesAfter.get(k) ?? []) {
        const over = (n.over ?? []).map((id) => safeId(id, "p")).join(",");
        if (over) lines.push(`${indent}Note over ${over}: ${mermaidQuote(n.text)}`);
      }
    };
    const phasesByStart = new Map();
    const phasesByEnd = new Map();
    for (const ph of spec.phases ?? []) {
      const s = ph.fromStep ?? 1;
      const e = ph.toStep ?? s;
      if (!phasesByStart.has(s)) phasesByStart.set(s, []);
      if (!phasesByEnd.has(e)) phasesByEnd.set(e, []);
      phasesByStart.get(s).push(ph);
      phasesByEnd.get(e).push(ph);
    }

    emitNotes(0, "  ");
    let depth = 1;
    (spec.steps ?? []).forEach((s, idx) => {
      const num = idx + 1;
      for (const ph of phasesByStart.get(num) ?? []) {
        const kw = ph.kind === "loop" ? "loop" : ph.kind === "alt" ? "alt" : ph.kind === "critical" ? "critical" : "opt";
        lines.push(`${"  ".repeat(depth)}${kw} ${mermaidQuote(ph.label)}`);
        depth += 1;
      }
      const indent = "  ".repeat(depth);
      const arrow = s.kind === "reply" ? "-->>" : s.kind === "async" ? "-)" : "->>";
      lines.push(`${indent}${safeId(s.from, "p")}${arrow}${safeId(s.to, "p")}: ${mermaidQuote(s.label)}`);
      emitNotes(num, indent);
      for (const _ph of phasesByEnd.get(num) ?? []) {
        depth = Math.max(1, depth - 1);
        lines.push(`${"  ".repeat(depth)}end`);
      }
    });
    return lines.join("\n");
  }

  if (spec.kind === "state") {
    const lines = ["stateDiagram-v2"];
    for (const s of spec.states ?? []) {
      const id = safeId(s.id, "s");
      const label = s.subtitle ? `${s.label} — ${s.subtitle}` : s.label;
      lines.push(`  state "${mermaidQuote(label)}" as ${id}`);
      if (s.kind === "initial") lines.push(`  [*] --> ${id}`);
    }
    for (const tr of spec.transitions ?? []) {
      const suffix = tr.label ? `: ${mermaidQuote(tr.label)}` : "";
      lines.push(`  ${safeId(tr.from, "s")} --> ${safeId(tr.to, "s")}${suffix}`);
    }
    for (const s of spec.states ?? []) {
      if (s.kind === "terminal") lines.push(`  ${safeId(s.id, "s")} --> [*]`);
    }
    return lines.join("\n");
  }

  return "";
}

function d2Quote(text) {
  return `"${String(text ?? "").replace(/\\/g, "\\\\").replace(/"/g, '\\"').replace(/\r?\n/g, "\\n")}"`;
}

/** Exports a typed `ProjectDiagram` into clean, copy-ready D2 syntax. */
function diagramToD2(diagram) {
  const spec = diagram?.spec;
  if (!spec) return "";

  if (spec.kind === "architecture" || spec.kind === "flow") {
    const lines = [`direction: ${spec.direction === "TB" ? "down" : "right"}`];
    const byId = new Map((spec.nodes ?? []).map((n) => [n.id, n]));
    const pathOf = new Map();
    const shapeFor = (kind) => {
      if (kind === "store") return "cylinder";
      if (kind === "decision") return "diamond";
      if (kind === "external") return "cloud";
      if (kind === "file") return "page";
      return null;
    };
    const emitNode = (n, indent, prefix) => {
      const id = safeId(n.id);
      pathOf.set(n.id, prefix ? `${prefix}.${id}` : id);
      const label = n.subtitle ? `${n.label}\n${n.subtitle}` : n.label;
      const shape = shapeFor(n.kind);
      if (shape) {
        lines.push(`${indent}${id}: ${d2Quote(label)} { shape: ${shape} }`);
      } else {
        lines.push(`${indent}${id}: ${d2Quote(label)}`);
      }
    };
    for (const g of spec.groups ?? []) {
      const members = (g.members ?? []).filter((id) => byId.has(id));
      if (members.length === 0) continue;
      const gid = safeId(g.id, "g");
      lines.push(`${gid}: ${d2Quote(g.label)} {`);
      for (const id of members) emitNode(byId.get(id), "  ", gid);
      lines.push("}");
    }
    for (const n of spec.nodes ?? []) {
      if (!pathOf.has(n.id)) emitNode(n, "", "");
    }
    for (const e of spec.edges ?? []) {
      const from = pathOf.get(e.from) ?? safeId(e.from);
      const to = pathOf.get(e.to) ?? safeId(e.to);
      const conn = e.style === "bidirectional" ? "<->" : "->";
      const label = e.label ? `: ${d2Quote(e.label)}` : "";
      lines.push(`${from} ${conn} ${to}${label}`);
    }
    return lines.join("\n");
  }

  if (spec.kind === "sequence") {
    const lines = ["shape: sequence_diagram"];
    for (const p of spec.participants ?? []) {
      const label = p.subtitle ? `${p.label}\n${p.subtitle}` : p.label;
      lines.push(`${safeId(p.id, "p")}: ${d2Quote(label)}`);
    }
    for (const s of spec.steps ?? []) {
      const label = d2Quote(s.label);
      const suffix = s.kind === "reply" ? " { style.stroke-dash: 4 }" : "";
      lines.push(`${safeId(s.from, "p")} -> ${safeId(s.to, "p")}: ${label}${suffix}`);
    }
    return lines.join("\n");
  }

  if (spec.kind === "state") {
    const lines = ["direction: right"];
    for (const s of spec.states ?? []) {
      const id = safeId(s.id, "s");
      const label = s.subtitle ? `${s.label}\n${s.subtitle}` : s.label;
      lines.push(`${id}: ${d2Quote(label)} { shape: oval }`);
    }
    for (const tr of spec.transitions ?? []) {
      const label = tr.label ? `: ${d2Quote(tr.label)}` : "";
      lines.push(`${safeId(tr.from, "s")} -> ${safeId(tr.to, "s")}${label}`);
    }
    return lines.join("\n");
  }

  return "";
}

function xmlEsc(text) {
  return String(text ?? "")
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&apos;");
}

/** Exports a self-contained SVG file string suitable for saving or pasting. */
function diagramToStandaloneSvg(diagram, layout) {
  const lay = layout ?? layoutProjectDiagram(diagram);
  if (!lay) return "";
  const title = xmlEsc(diagram?.title ?? "Project diagram");
  const styles =
    ":root{--bg:#f8f9fc;--surface:#ffffff;--alt:#eef0f6;--fg:#18181b;--muted:#606470;--border:#cbd0dc;--accent:#1d4ed8;--ok:#16a34a;--warn:#d97706;--bad:#dc2626;--done:#7c3aed}" +
    "@media(prefers-color-scheme:dark){:root{--bg:#121318;--surface:#1a1c24;--alt:#232632;--fg:#ededf2;--muted:#9aa0b0;--border:#343848;--accent:#7aa2ff;--ok:#4ade80;--warn:#fbbf24;--bad:#f87171;--done:#c4b5fd}}" +
    "svg{background:var(--bg);font-family:ui-sans-serif,-apple-system,BlinkMacSystemFont,Segoe UI,sans-serif}" +
    ".g-box{fill:var(--alt);fill-opacity:.55;stroke:var(--border);stroke-width:1.3;stroke-dasharray:5 4}" +
    ".g-lbl{fill:var(--muted);font-size:11px;font-weight:700}" +
    ".n-box{fill:var(--surface);stroke:var(--border);stroke-width:1.4}" +
    ".n-box.st-accent,.n-box.st-changed,.n-box.st-active{stroke:var(--accent)}" +
    ".n-box.st-ok{stroke:var(--ok)}.n-box.st-warn{stroke:var(--warn)}.n-box.st-bad{stroke:var(--bad)}.n-box.st-done{stroke:var(--done)}" +
    ".n-lbl{fill:var(--fg);font-size:12.5px;font-weight:600}.n-sub{fill:var(--muted);font-size:10.5px}.n-badge{fill:var(--muted);font-size:9px;font-weight:700}" +
    ".e-path{fill:none;stroke:var(--muted);stroke-width:1.6}.e-path.dashed{stroke-dasharray:5 4}.e-path.emphasis{stroke-width:2.3;stroke:var(--accent)}" +
    ".e-path.t-accent,.e-path.t-changed,.e-path.t-active{stroke:var(--accent)}" +
    ".e-path.t-ok{stroke:var(--ok)}.e-path.t-warn{stroke:var(--warn)}.e-path.t-bad{stroke:var(--bad)}.e-path.t-done{stroke:var(--done)}" +
    ".e-pill{fill:var(--surface);stroke:var(--border);stroke-width:1}.e-lbl{fill:var(--fg);font-size:10.5px;font-weight:500}" +
    ".life{stroke:var(--border);stroke-width:1.3;stroke-dasharray:4 4}" +
    ".band{fill:var(--alt);fill-opacity:.45;stroke:var(--border);stroke-width:1.2}.band-lbl{fill:var(--fg);font-size:10.5px;font-weight:600}" +
    ".note{fill:var(--alt);stroke:var(--warn);stroke-width:1.2}.note-lbl{fill:var(--fg);font-size:11px}";

  const parts = [
    `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${lay.width} ${lay.height}" width="${lay.width}" height="${lay.height}" role="img" aria-label="${title}">`,
    `<title>${title}</title>`,
    `<defs><style>${styles}</style>`,
    `<marker id="arr" viewBox="0 0 10 10" refX="8.5" refY="5" markerWidth="6.5" markerHeight="6.5" orient="auto-start-reverse"><path d="M 1 1.5 L 9 5 L 1 8.5 z" fill="context-stroke"/></marker>`,
    `</defs>`,
  ];

  if (lay.kind === "architecture" || lay.kind === "flow") {
    for (const g of lay.groups) {
      parts.push(
        `<rect class="g-box" x="${g.x}" y="${g.y}" width="${g.w}" height="${g.h}" rx="12"/>`,
        `<text class="g-lbl" x="${g.x + 12}" y="${g.y + 18}">${xmlEsc(g.label)}</text>`,
      );
    }
    for (const e of lay.edges) {
      const cls = `e-path ${e.style === "dashed" ? "dashed " : ""}${e.style === "emphasis" ? "emphasis " : ""}t-${e.tone}`;
      const startAttr = e.isBidirectional ? ` marker-start="url(#arr)"` : "";
      parts.push(`<path class="${cls}" d="${e.path}" marker-end="url(#arr)"${startAttr}/>`);
    }
    for (const e of lay.edges) {
      if (!e.labelBox) continue;
      const lb = e.labelBox;
      parts.push(
        `<rect class="e-pill" x="${lb.x}" y="${lb.y}" width="${lb.w}" height="${lb.h}" rx="10"/>`,
        `<text class="e-lbl" x="${lb.x + lb.w / 2}" y="${lb.y + 13.5}" text-anchor="middle">${xmlEsc(lb.text)}</text>`,
      );
    }
    for (const n of lay.nodes) {
      parts.push(
        `<rect class="n-box st-${n.status}" x="${n.x}" y="${n.y}" width="${n.w}" height="${n.h}" rx="10"/>`,
        `<text class="n-badge" x="${n.x + n.w - 10}" y="${n.y + 16}" text-anchor="end">${xmlEsc(n.badge)}</text>`,
      );
      let ty = n.y + 32;
      for (const line of n.titleLines) {
        parts.push(`<text class="n-lbl" x="${n.x + 12}" y="${ty}">${xmlEsc(line)}</text>`);
        ty += 16;
      }
      if (n.subLines.length > 0) {
        ty += 2;
        for (const line of n.subLines) {
          parts.push(`<text class="n-sub" x="${n.x + 12}" y="${ty}">${xmlEsc(line)}</text>`);
          ty += 13.5;
        }
      }
    }
  } else if (lay.kind === "sequence") {
    for (const ph of lay.phases) {
      parts.push(
        `<rect class="band" x="${ph.x}" y="${ph.y}" width="${ph.w}" height="${ph.h}" rx="8"/>`,
        `<text class="band-lbl" x="${ph.x + 10}" y="${ph.y + 16}">${xmlEsc(ph.tagText)}</text>`,
      );
    }
    for (const p of lay.participants) {
      parts.push(`<line class="life" x1="${p.cx}" y1="${lay.topY}" x2="${p.cx}" y2="${lay.bottomY}"/>`);
      parts.push(`<rect class="n-box st-${p.status}" x="${p.x}" y="${p.y}" width="${p.w}" height="${p.h}" rx="9"/>`);
      let ty = p.y + 24;
      for (const line of p.titleLines) {
        parts.push(`<text class="n-lbl" x="${p.cx}" y="${ty}" text-anchor="middle">${xmlEsc(line)}</text>`);
        ty += 15;
      }
      for (const line of p.subLines) {
        parts.push(`<text class="n-sub" x="${p.cx}" y="${ty}" text-anchor="middle">${xmlEsc(line)}</text>`);
        ty += 13;
      }
    }
    for (const s of lay.steps) {
      const cls = `e-path ${s.kind === "reply" ? "dashed " : ""}t-${s.tone}`;
      parts.push(`<path class="${cls}" d="${s.path}" marker-end="url(#arr)"/>`);
      const lb = s.labelBox;
      parts.push(`<rect class="e-pill" x="${lb.x}" y="${lb.y}" width="${lb.w}" height="${lb.h}" rx="8"/>`);
      let ly = lb.y + 14;
      for (const line of lb.lines) {
        parts.push(`<text class="e-lbl" x="${lb.x + lb.w / 2}" y="${ly}" text-anchor="middle">${xmlEsc(line)}</text>`);
        ly += 15;
      }
    }
    for (const n of lay.notes) {
      parts.push(`<rect class="note" x="${n.x}" y="${n.y}" width="${n.w}" height="${n.h}" rx="8"/>`);
      let ny = n.y + 18;
      for (const line of n.lines) {
        parts.push(`<text class="note-lbl" x="${n.x + n.w / 2}" y="${ny}" text-anchor="middle">${xmlEsc(line)}</text>`);
        ny += 15;
      }
    }
  } else if (lay.kind === "state") {
    for (const tr of lay.transitions) {
      const cls = `e-path ${tr.style !== "normal" ? "dashed " : ""}t-${tr.tone}`;
      parts.push(`<path class="${cls}" d="${tr.path}" marker-end="url(#arr)"/>`);
      if (tr.labelBox) {
        const lb = tr.labelBox;
        parts.push(
          `<rect class="e-pill" x="${lb.x}" y="${lb.y}" width="${lb.w}" height="${lb.h}" rx="10"/>`,
          `<text class="e-lbl" x="${lb.x + lb.w / 2}" y="${lb.y + 13.5}" text-anchor="middle">${xmlEsc(lb.text)}</text>`,
        );
      }
    }
    for (const s of lay.states) {
      if (s.entryMarker) {
        parts.push(
          `<circle cx="${s.entryMarker.cx}" cy="${s.entryMarker.cy}" r="5" fill="var(--fg)"/>`,
          `<path class="e-path" d="${s.entryMarker.path}" marker-end="url(#arr)"/>`,
        );
      }
      parts.push(`<rect class="n-box st-${s.status}" x="${s.x}" y="${s.y}" width="${s.w}" height="${s.h}" rx="20"/>`);
      if (s.kind === "terminal") {
        parts.push(`<rect class="n-box st-${s.status}" x="${s.x + 4}" y="${s.y + 4}" width="${s.w - 8}" height="${s.h - 8}" rx="16"/>`);
      }
      let ty = s.y + 24;
      for (const line of s.titleLines) {
        parts.push(`<text class="n-lbl" x="${s.cx}" y="${ty}" text-anchor="middle">${xmlEsc(line)}</text>`);
        ty += 16;
      }
      for (const line of s.subLines) {
        parts.push(`<text class="n-sub" x="${s.cx}" y="${ty}" text-anchor="middle">${xmlEsc(line)}</text>`);
        ty += 13.5;
      }
    }
  }

  parts.push("</svg>");
  return parts.join("");
}

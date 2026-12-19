"use strict";

// The home finder ranks every node of the graph against what is typed.
// A node matches by its own text (fuzzy, orderless tokens), and the best
// matches lift what they link to: a PR that matches lifts the sessions
// that work on it, the worktree it is checked out in, the stream it
// belongs to. Pure: `app.js` builds the nodes and draws the hits;
// `tests/finder.test.ts` holds the laws.

/** The best direct matches whose relevance spreads along edges. */
const FINDER_SEEDS = 16;
/** Edges a match spreads across. */
const FINDER_HOPS = 2;
/** What one edge of full weight keeps of a match's score. */
const FINDER_HOP_DECAY = 0.5;
/** Hits scoring below this are noise and are not listed. */
const FINDER_MIN_SCORE = 0.08;
/** The edge weight the daemon gives its strongest common links. */
const FINDER_FULL_WEIGHT = 7;

const finderWordChar = /[\p{L}\p{N}]/u;

function finderAtWordStart(text, i) {
  return i === 0 || !finderWordChar.test(text[i - 1]);
}

/** Orders hits best first; ties go to the node that matters more, then by label and uri. */
function finderCompare(a, b) {
  if (b.score !== a.score) return b.score - a.score;
  if (b.node.prior !== a.node.prior) return b.node.prior - a.node.prior;
  if (a.node.label !== b.node.label) return a.node.label < b.node.label ? -1 : 1;
  return a.node.uri < b.node.uri ? -1 : a.node.uri > b.node.uri ? 1 : 0;
}

/** Lowercase, whitespace-separated tokens of `query`. */
function finderTokens(query) {
  return String(query ?? "")
    .toLowerCase()
    .split(/\s+/)
    .filter(Boolean);
}

/**
 * Best contiguous occurrence of `token` in `text`, preferring whole-word matches
 * over earlier word-start prefixes, and word starts over mid-word substrings.
 */
function finderContiguous(token, text) {
  let bestAt = -1;
  let bestScore = 0;
  for (let i = text.indexOf(token); i !== -1; i = text.indexOf(token, i + 1)) {
    const start = finderAtWordStart(text, i);
    const end = i + token.length;
    const whole = start && (end === text.length || !finderWordChar.test(text[end]));
    const score = 0.7 + (start ? 0.15 : 0) + (whole ? 0.1 : 0) + (i === 0 ? 0.05 : 0);
    if (score > bestScore) {
      bestScore = score;
      bestAt = i;
      if (bestScore >= 1) break;
    }
  }
  return bestAt === -1 ? null : { at: bestAt, score: bestScore };
}

/** Allocation-free score for `finderMatch`, used in the hot ranking loop. */
function finderMatchScore(token, text, scattered = true) {
  if (!token || !text) return 0;
  const contig = finderContiguous(token, text);
  if (contig) return contig.score;
  if (!scattered || token.length < 3) return 0;
  const match = finderScattered(token, text);
  return match ? match.score : 0;
}

/** Scattered alignment (initials or dense subsequence), or null. */
function finderScattered(token, text) {
  const candidates = [];
  // Try initials starting from each word-start occurrence of `token[0]` to find the tightest span.
  let bestInitials = null;
  for (let first = text.indexOf(token[0]); first !== -1; first = text.indexOf(token[0], first + 1)) {
    if (!finderAtWordStart(text, first)) continue;
    const initials = [first];
    for (let k = 1, from = first + 1; k < token.length; k += 1) {
      let j = text.indexOf(token[k], from);
      while (j !== -1 && !(finderAtWordStart(text, j) || j === initials[k - 1] + 1)) {
        j = text.indexOf(token[k], j + 1);
      }
      if (j === -1) break;
      initials.push(j);
      from = j + 1;
    }
    if (initials.length < token.length) break;
    if (
      !bestInitials ||
      initials[initials.length - 1] - first < bestInitials[bestInitials.length - 1] - bestInitials[0]
    ) {
      bestInitials = initials;
    }
  }
  if (bestInitials) candidates.push(bestInitials);
  // The tightest of the alignments that start at each place the token's
  // first letter stands, when it is dense enough.
  let tightest = null;
  for (let first = text.indexOf(token[0]); first !== -1; first = text.indexOf(token[0], first + 1)) {
    const positions = [first];
    for (let k = 1; k < token.length; k += 1) {
      const j = text.indexOf(token[k], positions[k - 1] + 1);
      if (j === -1) break;
      positions.push(j);
    }
    // Later starts only find the rest later still.
    if (positions.length < token.length) break;
    if (!tightest || positions[positions.length - 1] - first < tightest[tightest.length - 1] - tightest[0]) {
      tightest = positions;
    }
  }
  if (tightest && token.length / (tightest[tightest.length - 1] - tightest[0] + 1) >= 0.5) candidates.push(tightest);
  let best = null;
  for (const positions of candidates) {
    const span = positions[positions.length - 1] - positions[0] + 1;
    let starts = 0;
    let adjacent = 0;
    for (let k = 0; k < positions.length; k += 1) {
      if (finderAtWordStart(text, positions[k])) starts += 1;
      if (k > 0 && positions[k] === positions[k - 1] + 1) adjacent += 1;
    }
    const score =
      0.25 + 0.15 * (token.length / span) + 0.15 * (starts / token.length) + 0.1 * (adjacent / (token.length - 1));
    if (!best || score > best.score) best = { score, positions };
  }
  return best;
}

/**
 * How well `token` matches `text`, both lowercase: `{score, positions}`
 * with `score` in (0, 1], or null when it does not match.
 */
function finderMatch(token, text, scattered = true) {
  if (!token || !text) return null;
  const contig = finderContiguous(token, text);
  if (contig) {
    const positions = [];
    for (let i = contig.at; i < contig.at + token.length; i += 1) positions.push(i);
    return { score: contig.score, positions };
  }
  if (!scattered || token.length < 3) return null;
  return finderScattered(token, text);
}

/**
 * A node the finder ranks. `label` is what it is called and weighs
 * `labelWeight`, 1 unless the label only borrows other nodes' names;
 * `also` holds names and identifiers, and `prose` longer text such as
 * summaries, as `[text, weight]` pairs, weight in (0, 1]. Prose matches
 * only contiguously: scattered letters are found in almost any sentence.
 * `categories` are the groups it is listed under, the first its own.
 * `prior` in [0, 1] is how much it matters before anything is typed.
 * Other properties pass through for the caller.
 */
function finderNode({ uri, categories, label, labelWeight = 1, also = [], prose = [], prior = 0, ...rest }) {
  const fields = [{ text: String(label).toLowerCase(), weight: labelWeight, scattered: true }];
  for (const [text, weight] of also) {
    if (text) fields.push({ text: String(text).toLowerCase(), weight, scattered: true });
  }
  for (const [text, weight] of prose) {
    if (text) fields.push({ text: String(text).toLowerCase(), weight, scattered: false });
  }
  return { ...rest, uri, categories, category: categories[0], label: String(label), prior, fields };
}

/** How well `node` matches every token, in (0, 1]; 0 when a token matches none of its text. */
function finderDirect(node, tokens) {
  let total = 0;
  for (const token of tokens) {
    let best = 0;
    for (const field of node.fields) {
      if (field.weight <= best) continue;
      const score = finderMatchScore(token, field.text, field.scattered);
      if (score > 0) best = Math.max(best, score * field.weight);
    }
    if (best === 0) return 0;
    total += best;
  }
  return total / tokens.length;
}

/**
 * The undirected neighbors of each node of `edges` (`{from, to, weight}`),
 * as uri -> Map(uri -> weight in (0, 1]). The heavier of two edges between
 * the same nodes stands.
 */
function finderAdjacency(edges) {
  const adjacency = new Map();
  const link = (a, b, weight) => {
    let neighbors = adjacency.get(a);
    if (!neighbors) adjacency.set(a, (neighbors = new Map()));
    if ((neighbors.get(b) ?? 0) < weight) neighbors.set(b, weight);
  };
  for (const edge of edges) {
    if (!edge.from || !edge.to || edge.from === edge.to) continue;
    const weight = Math.min(1, Math.max(0.05, (edge.weight ?? 1) / FINDER_FULL_WEIGHT));
    link(edge.from, edge.to, weight);
    link(edge.to, edge.from, weight);
  }
  return adjacency;
}

/**
 * What passing through `uri` keeps of relevance: a hub linked to many
 * things says little about any one of them.
 */
function finderHubDamping(adjacency, uri) {
  const degree = adjacency.get(uri)?.size ?? 0;
  return 1 / Math.sqrt(Math.max(1, degree / 6));
}

/**
 * Relevance that `seeds` (`[{uri, score}]`) spread to the nodes within
 * FINDER_HOPS edges of them: uri -> `{score, via}`, `via` the seed it
 * came from. A seed does not lift itself.
 */
function finderSpread(adjacency, seeds) {
  const reached = new Map();
  for (const seed of seeds) {
    const seen = new Set([seed.uri]);
    let frontier = new Map([[seed.uri, seed.score]]);
    for (let hop = 0; hop < FINDER_HOPS && frontier.size > 0; hop += 1) {
      const next = new Map();
      for (const [uri, score] of frontier) {
        const neighbors = adjacency.get(uri);
        if (!neighbors) continue;
        // Do not penalize a direct match's own neighbors; damp only multi-hop transit through hubs.
        const damping = hop === 0 ? 1 : finderHubDamping(adjacency, uri);
        for (const [neighbor, weight] of neighbors) {
          if (seen.has(neighbor)) continue;
          const lifted = score * FINDER_HOP_DECAY * weight * damping;
          if (lifted > (next.get(neighbor) ?? 0)) next.set(neighbor, lifted);
        }
      }
      frontier = new Map();
      for (const [uri, score] of next) {
        seen.add(uri);
        const was = reached.get(uri);
        if (!was || was.score < score) reached.set(uri, { score, via: seed.uri });
        if (score >= FINDER_MIN_SCORE) frontier.set(uri, score);
      }
    }
  }
  return reached;
}

/**
 * How near each node within FINDER_HOPS edges of `center` is to it, in
 * (0, 1]: the weight of the edge for a neighbor, and less again for each
 * edge and hub beyond. The center itself is not near itself.
 */
function finderNear(adjacency, center) {
  const near = new Map();
  let frontier = new Map([[center, 1]]);
  for (let hop = 0; hop < FINDER_HOPS && frontier.size > 0; hop += 1) {
    const next = new Map();
    for (const [uri, closeness] of frontier) {
      const neighbors = adjacency.get(uri);
      if (!neighbors) continue;
      // The center's own neighbors are all near it, however many it has.
      const damping = hop === 0 ? 1 : FINDER_HOP_DECAY * finderHubDamping(adjacency, uri);
      for (const [neighbor, weight] of neighbors) {
        if (neighbor === center || near.has(neighbor)) continue;
        const value = closeness * weight * damping;
        if (value > (next.get(neighbor) ?? 0)) next.set(neighbor, value);
      }
    }
    for (const [uri, value] of next) near.set(uri, value);
    frontier = next;
  }
  return near;
}

/**
 * Ranks `nodes` for `query` within `scope`, best first, at most `limit`.
 *
 * `scope` is null, `{category}` or `{around: uri}`: what may be listed.
 * With nothing typed, a category lists its nodes by prior and `around`
 * lists the neighborhood by nearness; with no scope nothing is listed.
 *
 * Matches anywhere seed the spread, whatever the scope, so a PR that
 * matches lifts its sessions when only sessions are listed.
 *
 * Each hit is `{node, score, via}`: `via` is the uri of the match that
 * lifted the node, when that counted for more than its own text.
 */
function finderRank(nodes, adjacency, query, scope = null, limit = 40) {
  const tokens = finderTokens(query);
  const near = scope?.around ? finderNear(adjacency, scope.around) : null;
  const allowed = (node) =>
    scope?.category ? node.categories.includes(scope.category) : near ? near.has(node.uri) : true;
  const hits = [];
  if (tokens.length === 0) {
    if (!scope) return [];
    for (const node of nodes) {
      if (!allowed(node)) continue;
      const score = near ? near.get(node.uri) * (0.7 + 0.3 * node.prior) : node.prior;
      hits.push({ node, score, via: null });
    }
  } else {
    const byUri = new Map();
    const direct = new Map();
    for (const node of nodes) {
      byUri.set(node.uri, node);
      const score = finderDirect(node, tokens);
      if (score > 0) direct.set(node.uri, score);
    }
    const rankedDirect = [...direct]
      .map(([uri, score]) => ({ uri, score }))
      .sort((a, b) => b.score - a.score || (a.uri < b.uri ? -1 : a.uri > b.uri ? 1 : 0));
    const seeds = rankedDirect.slice(0, FINDER_SEEDS);
    if (near) {
      const seedUris = new Set(seeds.map((s) => s.uri));
      let added = 0;
      for (const cand of rankedDirect) {
        if (added >= FINDER_SEEDS) break;
        if (!seedUris.has(cand.uri) && near.has(cand.uri)) {
          seeds.push(cand);
          seedUris.add(cand.uri);
          added += 1;
        }
      }
    }
    const spread = finderSpread(adjacency, seeds);
    for (const uri of new Set([...direct.keys(), ...spread.keys()])) {
      const node = byUri.get(uri);
      if (!node || !allowed(node)) continue;
      const own = direct.get(uri) ?? 0;
      const lifted = spread.get(uri)?.score ?? 0;
      let score = Math.max(own, lifted) + 0.25 * Math.min(own, lifted);
      // What matters now (waiting, live, recent) breaks near-ties of text.
      score *= 0.75 + 0.25 * node.prior;
      if (near) score *= 0.6 + 0.4 * near.get(uri);
      if (score < FINDER_MIN_SCORE) continue;
      hits.push({ node, score, via: lifted > own ? spread.get(uri).via : null });
    }
  }
  return hits.sort(finderCompare).slice(0, limit);
}

/** The positions of `label` that the tokens of `query` match, ascending. */
function finderHighlights(label, query) {
  const text = String(label).toLowerCase();
  const marked = new Set();
  for (const token of finderTokens(query)) {
    for (const i of finderMatch(token, text)?.positions ?? []) marked.add(i);
  }
  return [...marked].sort((a, b) => a - b);
}

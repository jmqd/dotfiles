import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import vm from "node:vm";

// Loaded as the page loads it: a classic script whose functions become globals.
const page = vm.createContext({});
vm.runInContext(
  readFileSync(new URL("../web/review.js", import.meta.url), "utf8"),
  page,
  { filename: "review.js" },
);

/**
 * A function of the script. Its results come from the script's own realm,
 * whose objects strict deep equality never matches, so they are copied
 * into this one.
 */
function fromPage(name: string) {
  return (...args: unknown[]) => {
    const result = page[name](...args);
    return result === undefined ? undefined : JSON.parse(JSON.stringify(result));
  };
}

const reviewCards = fromPage("reviewCards");
const reviewStart = fromPage("reviewStart");
const reviewStep = fromPage("reviewStep");
const reviewAfter = fromPage("reviewAfter");
const reviewApplied = fromPage("reviewApplied");
const reviewCounts = fromPage("reviewCounts");
const reviewLines = fromPage("reviewLines");
const reviewScopeText = fromPage("reviewScopeText");
const reviewUnavailableText = fromPage("reviewUnavailableText");
const reviewOutcome = fromPage("reviewOutcome");

type Said = { verdict: string; note: string; at: number } | null;

type Block = {
  hash: string;
  kind: string;
  startLine: number;
  endLine: number;
  change: string;
  text: string;
  cut: boolean;
  said: Said;
};

type File = { path: string; language: string; written: boolean; blocks: Block[] };

function block(hash: string, startLine: number, said: Said = null, change = "content"): Block {
  return { hash, kind: "function", startLine, endLine: startLine + 3, change, text: `fn ${hash}() {}`, cut: false, said };
}

function file(path: string, written: boolean, blocks: Block[]): File {
  return { path, language: "Rust", written, blocks };
}

function review(basis: string, files: File[]) {
  const pending = files.reduce((sum, f) => sum + f.blocks.length, 0);
  return { state: "ready", scope: { basis, branch: "main", head: "h", base: "b" }, pending, omitted: 0, files };
}

/** The cards' blocks, as `path#hash`. */
function order(cards: { path: string; block: { hash: string } }[]) {
  return cards.map((card) => `${card.path}#${card.block.hash}`);
}

const rejected: Said = { verdict: "rejected", note: "name it", at: 100 };

test("on commits since the session started, the files it edited are told from the rest", () => {
  const files = [
    file("src/lib.rs", true, [block("b", 0), block("c", 9)]),
    file("tests/t.rs", false, [block("a", 0)]),
  ];
  const cards = reviewCards(review("sessionStart", files));
  assert.deepEqual(order(cards), ["src/lib.rs#b", "src/lib.rs#c", "tests/t.rs#a"]);
  assert.deepEqual(cards.map((card: { own: boolean }) => card.own), [true, true, false]);
});

test("on its own branch every block is the session's, whichever tool wrote the file", () => {
  const files = [file("tests/t.rs", false, [block("a", 0)]), file("src/lib.rs", true, [block("b", 0)])];
  for (const basis of ["branch", "newRepository"]) {
    const cards = reviewCards(review(basis, files));
    assert.deepEqual(order(cards), ["tests/t.rs#a", "src/lib.rs#b"]);
    assert.deepEqual(cards.map((card: { own: boolean }) => card.own), [true, true]);
  }
});

test("the same text twice in a file, or removed and kept, is a card each", () => {
  const files = [file("a.rs", true, [block("x", 0), block("x", 20), block("x", 0, null, "deleted")])];
  const keys = reviewCards(review("branch", files)).map((card: { key: string }) => card.key);
  assert.equal(new Set(keys).size, 3);
});

test("reading starts at the first block nothing was said of", () => {
  const cards = reviewCards(review("branch", [file("a.rs", true, [block("a", 0, rejected), block("b", 5), block("c", 9)])]));
  assert.equal(reviewStart(cards), cards[1].key);
  const answered = reviewCards(review("branch", [file("a.rs", true, [block("a", 0, rejected)])]));
  assert.equal(reviewStart(answered), answered[0].key);
  assert.equal(reviewStart([]), null);
});

test("moving through the cards stops at the first and the last", () => {
  const cards = reviewCards(review("branch", [file("a.rs", true, [block("a", 0), block("b", 5), block("c", 9)])]));
  const [a, b, c] = cards.map((card: { key: string }) => card.key);
  assert.equal(reviewStep(cards, a, 1), b);
  assert.equal(reviewStep(cards, c, 1), c);
  assert.equal(reviewStep(cards, a, -1), a);
  assert.equal(reviewStep(cards, b, -1), a);
  // A card that left the queue leaves the reader at the start.
  assert.equal(reviewStep(cards, "gone", 1), a);
  assert.equal(reviewStep([], a, 1), null);
});

test("after a verdict, reading goes on to the next block nothing was said of, past the end if need be", () => {
  const cards = reviewCards(
    review("branch", [file("a.rs", true, [block("a", 0), block("b", 5, rejected), block("c", 9), block("d", 14, rejected)])]),
  );
  const [a, , c, d] = cards.map((card: { key: string }) => card.key);
  assert.equal(reviewAfter(cards, a), c);
  assert.equal(reviewAfter(cards, c), a);
  assert.equal(reviewAfter(cards, d), a);
  // With every other block answered, it is simply the block after.
  const done = reviewCards(review("branch", [file("a.rs", true, [block("a", 0), block("b", 5, rejected), block("c", 9, rejected)])]));
  assert.equal(reviewAfter(done, done[0].key), done[1].key);
  assert.equal(reviewAfter(done, done[2].key), done[0].key);
  assert.equal(reviewAfter([cards[0]], a), null);
});

test("an approval takes the block out of the queue; a rejection stays as what was last said", () => {
  const before = review("branch", [file("a.rs", true, [block("a", 0), block("b", 5)]), file("b.rs", true, [block("c", 0)])]);
  const kept = JSON.stringify(before);
  const [a, , c] = reviewCards(before).map((card: { key: string }) => card.key);

  const approved = reviewApplied(before, c, "approved", null, 500);
  assert.equal(approved.pending, 2);
  assert.deepEqual(order(reviewCards(approved)), ["a.rs#a", "a.rs#b"]);

  const said = reviewApplied(before, a, "rejected", "name it", 500);
  assert.equal(said.pending, 3);
  assert.deepEqual(said.files[0].blocks[0].said, { verdict: "rejected", note: "name it", at: 500 });
  assert.equal(said.files[0].blocks[1].said, null);
  assert.deepEqual(reviewCounts(reviewCards(said)), { open: 2, answered: 1 });

  // A verdict on a block that is no longer listed changes nothing.
  assert.deepEqual(reviewApplied(before, "gone", "approved", null, 500), before);
  assert.equal(JSON.stringify(before), kept);
});

test("lines are counted from one and the last line is named", () => {
  assert.equal(reviewLines({ startLine: 10, endLine: 14 }), "lines 11–14");
  assert.equal(reviewLines({ startLine: 0, endLine: 1 }), "line 1");
  assert.equal(reviewLines({ startLine: 5, endLine: 5 }), "line 6");
});

test("the scope says which commits are covered and why", () => {
  const scope = (basis: string, branch: string | null) => ({ basis, branch, trunk: "origin/main" });
  assert.equal(reviewScopeText(scope("branch", "fix")), "Commits on fix that origin/main does not have");
  assert.equal(reviewScopeText(scope("sessionStart", "main")), "Commits on main since this session started");
  assert.equal(
    reviewScopeText(scope("sessionStart", null)),
    "Commits since this session started, with no branch checked out",
  );
  assert.match(reviewScopeText(scope("newRepository", "main")), /^Everything in the working tree/);
  assert.throws(() => reviewScopeText(scope("sinceTuesday", "main")), /unknown review basis sinceTuesday/);
});

test("a review that cannot be shown names the tool that failed and what it said", () => {
  assert.equal(
    reviewUnavailableText({ reason: "failed", program: "trueflow", detail: "Error: no such revision" }),
    "trueflow could not answer: Error: no such revision",
  );
  assert.match(reviewUnavailableText({ reason: "noStart" }), /started is not recorded/);
  assert.match(reviewUnavailableText({ reason: "noRepository" }), /not in a git repository/);
  assert.throws(() => reviewUnavailableText({ reason: "asleep" }), /unknown review reason asleep/);
});

test("only a note that did not surely arrive can be sent again", () => {
  assert.equal(reviewOutcome({ state: "none" }, "s1"), null);
  assert.deepEqual(reviewOutcome({ state: "delivered", sessionId: "s1" }, "s1"), {
    text: "Sent to the session.",
    again: false,
  });
  assert.deepEqual(reviewOutcome({ state: "delivered", sessionId: "s2" }, "s1"), {
    text: "Sent to the session that continues this one.",
    again: false,
  });
  assert.deepEqual(reviewOutcome({ state: "undelivered", reason: "this session is read-only", text: "t", id: "i" }, "s1"), {
    text: "Recorded, but the session was not told: this session is read-only",
    again: true,
  });
  assert.equal(reviewOutcome({ state: "unknown", text: "t", id: null }, "s1").again, true);
  assert.throws(() => reviewOutcome({ state: "lost" }, "s1"), /unknown feedback state lost/);
});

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

const cardsOf = fromPage("reviewCards");
/** The cards of a review of the session `s1`, which every review here is of. */
const reviewCards = (review: unknown) => cardsOf(review, "s1");
const reviewStart = fromPage("reviewStart");
const reviewStep = fromPage("reviewStep");
const reviewAfter = fromPage("reviewAfter");
const reviewApplied = fromPage("reviewApplied");
const reviewCounts = fromPage("reviewCounts");
const reviewLines = fromPage("reviewLines");
const reviewScopeText = fromPage("reviewScopeText");
const reviewUnavailableText = fromPage("reviewUnavailableText");
const reviewOutcome = fromPage("reviewOutcome");
const reviewPlain = fromPage("reviewPlain");
const reviewRangeText = fromPage("reviewRangeText");
const reviewCommand = fromPage("reviewCommand");
const reviewSummaryText = fromPage("reviewSummaryText");
const reviewNothingText = fromPage("reviewNothingText");
const reviewStamp = fromPage("reviewStamp");
const reviewPlanningText = fromPage("reviewPlanningText");
const reviewSuggested = fromPage("reviewSuggested");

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
  reading: { seconds: number; why: string[] } | null;
};

type Owner =
  | { kind: "session"; session: string }
  | { kind: "shared"; sessions: string[] }
  | { kind: "unknown" };

type File = { path: string; language: string; owner: Owner; blocks: Block[] };

const mine: Owner = { kind: "session", session: "s1" };
const theirs: Owner = { kind: "session", session: "s2" };
const both: Owner = { kind: "shared", sessions: ["s1", "s2"] };
const nobody: Owner = { kind: "unknown" };

function block(hash: string, startLine: number, said: Said = null, change = "content"): Block {
  return {
    hash,
    kind: "function",
    startLine,
    endLine: startLine + 3,
    change,
    text: `fn ${hash}() {}`,
    cut: false,
    said,
    reading: null,
  };
}

function file(path: string, owner: Owner, blocks: Block[]): File {
  return { path, language: "Rust", owner, blocks };
}

type Plan = {
  range: { kind: string; commit?: string };
  files: string[];
  dirs: string[];
  only: string[];
  exclude: string[];
  pass: { kind: string; budgetSeconds?: number | null };
};

/** The plan of a review that is not narrowed, with `changes` laid over it. */
function plan(changes: Partial<Plan> = {}): Plan {
  return { range: { kind: "session" }, files: [], dirs: [], only: [], exclude: [], pass: { kind: "full" }, ...changes };
}

/**
 * A ready review of the session's commits on `basis`, narrowed by
 * `narrowed`. As the daemon has it, those commits may hold another
 * session's work when they are told by when the session started.
 */
function review(basis: string, files: File[], narrowed: Partial<Plan> = {}) {
  const pending = files.reduce((sum, f) => sum + f.blocks.length, 0);
  return {
    state: "ready",
    scope: { basis, branch: "main", head: "h", base: "b" },
    plan: plan(narrowed),
    asked: [],
    mixed: basis === "sessionStart",
    focus: null,
    pending,
    omitted: 0,
    files,
  };
}

/** The cards' blocks, as `path#hash`. */
function order(cards: { path: string; block: { hash: string } }[]) {
  return cards.map((card) => `${card.path}#${card.block.hash}`);
}

const rejected: Said = { verdict: "rejected", note: "name it", at: 100 };

test("on commits since the session started, only the files it alone wrote are told as its own", () => {
  const files = [
    file("src/lib.rs", mine, [block("b", 0), block("c", 9)]),
    file("src/other.rs", theirs, [block("d", 0)]),
    file("src/both.rs", both, [block("e", 0)]),
    file("tests/t.rs", nobody, [block("a", 0)]),
  ];
  const cards = reviewCards(review("sessionStart", files));
  assert.deepEqual(order(cards), ["src/lib.rs#b", "src/lib.rs#c", "src/other.rs#d", "src/both.rs#e", "tests/t.rs#a"]);
  assert.deepEqual(cards.map((card: { own: boolean }) => card.own), [true, true, false, false, false]);
  assert.deepEqual(cards.map((card: { owner: Owner }) => card.owner), [mine, mine, theirs, both, nobody]);
});

test("on its own branch every block is in the session's commits, whoever wrote the file", () => {
  const files = [file("tests/t.rs", theirs, [block("a", 0)]), file("src/lib.rs", mine, [block("b", 0)])];
  for (const basis of ["branch", "newRepository"]) {
    const cards = reviewCards(review(basis, files));
    assert.deepEqual(order(cards), ["tests/t.rs#a", "src/lib.rs#b"]);
    assert.deepEqual(cards.map((card: { own: boolean }) => card.own), [true, true]);
    assert.deepEqual(cards.map((card: { owner: Owner }) => card.owner), [theirs, mine]);
  }
  // A plan that reads more than the session's commits does so on any branch.
  const all = { ...review("branch", files, { range: { kind: "everything" } }), mixed: true };
  assert.deepEqual(reviewCards(all).map((card: { own: boolean }) => card.own), [false, true]);
});

test("the same text twice in a file, or removed and kept, is a card each", () => {
  const files = [file("a.rs", mine, [block("x", 0), block("x", 20), block("x", 0, null, "deleted")])];
  const keys = reviewCards(review("branch", files)).map((card: { key: string }) => card.key);
  assert.equal(new Set(keys).size, 3);
});

test("reading starts at the first block nothing was said of", () => {
  const cards = reviewCards(review("branch", [file("a.rs", mine, [block("a", 0, rejected), block("b", 5), block("c", 9)])]));
  assert.equal(reviewStart(cards), cards[1].key);
  const answered = reviewCards(review("branch", [file("a.rs", mine, [block("a", 0, rejected)])]));
  assert.equal(reviewStart(answered), answered[0].key);
  assert.equal(reviewStart([]), null);
});

test("moving through the cards stops at the first and the last", () => {
  const cards = reviewCards(review("branch", [file("a.rs", mine, [block("a", 0), block("b", 5), block("c", 9)])]));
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
    review("branch", [file("a.rs", mine, [block("a", 0), block("b", 5, rejected), block("c", 9), block("d", 14, rejected)])]),
  );
  const [a, , c, d] = cards.map((card: { key: string }) => card.key);
  assert.equal(reviewAfter(cards, a), c);
  assert.equal(reviewAfter(cards, c), a);
  assert.equal(reviewAfter(cards, d), a);
  // With every other block answered, it is simply the block after.
  const done = reviewCards(review("branch", [file("a.rs", mine, [block("a", 0), block("b", 5, rejected), block("c", 9, rejected)])]));
  assert.equal(reviewAfter(done, done[0].key), done[1].key);
  assert.equal(reviewAfter(done, done[2].key), done[0].key);
  assert.equal(reviewAfter([cards[0]], a), null);
});

test("an approval takes the block out of the queue; a rejection stays as what was last said", () => {
  const before = review("branch", [file("a.rs", mine, [block("a", 0), block("b", 5)]), file("b.rs", mine, [block("c", 0)])]);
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
  assert.equal(
    reviewUnavailableText({ reason: "plan", detail: "`src/nope.rs` is not a file in this working tree" }),
    "That cannot be reviewed here: `src/nope.rs` is not a file in this working tree.",
  );
  assert.throws(() => reviewUnavailableText({ reason: "asleep" }), /unknown review reason asleep/);
});

test("a review says what it reads: the session's commits, or what its plan names in their place", () => {
  const scope = { basis: "sessionStart", branch: "main", trunk: "origin/main" };
  const since = plan({ range: { kind: "since", commit: "0123456789abcdef0123456789abcdef01234567" } });
  assert.equal(reviewRangeText(scope, plan()), "Commits on main since this session started");
  assert.equal(reviewRangeText(scope, since), "Commits on main since 0123456");
  assert.equal(reviewRangeText({ ...scope, branch: null }, since), "Commits since 0123456");
  assert.equal(reviewRangeText(scope, plan({ range: { kind: "uncommitted" } })), "Files with changes not yet committed");
  assert.equal(
    reviewRangeText(scope, plan({ range: { kind: "everything" } })),
    "Everything in the working tree, changed or not",
  );
  assert.throws(() => reviewRangeText(scope, plan({ range: { kind: "tuesday" } })), /unknown review range tuesday/);
});

test("only a plan that narrows nothing is the plain review", () => {
  assert.equal(reviewPlain(plan()), true);
  const narrowings: Partial<Plan>[] = [
    { range: { kind: "uncommitted" } },
    { files: ["a.rs"] },
    { dirs: ["src"] },
    { only: ["function"] },
    { exclude: ["comment"] },
    { pass: { kind: "focused", budgetSeconds: null } },
  ];
  for (const narrowed of narrowings) {
    assert.equal(reviewPlain(plan(narrowed)), false, JSON.stringify(narrowed));
  }
});

test("what trueflow was told reads as the command, with commit ids cut short", () => {
  const range = `rev:${"1".repeat(40)}..${"2".repeat(40)}`;
  assert.equal(
    reviewCommand(["--target", range, "--target", "file:src/my file.rs", "--only", "function"]),
    'trueflow review --target rev:1111111..2222222 --target "file:src/my file.rs" --only function',
  );
  assert.equal(reviewCommand(["--all"]), "trueflow review --all");
});

test("the summary counts what is left, and in a focused pass how long it reads and what lies outside", () => {
  const full = review("branch", [file("a.rs", mine, [block("a", 0), block("b", 5, rejected)])]);
  assert.equal(reviewSummaryText(full, reviewCards(full)), "1 to review · 1 waiting on a change");
  assert.equal(
    reviewSummaryText({ ...full, omitted: 12 }, reviewCards(full)),
    "1 to review · 1 waiting on a change · 12 more after these",
  );

  const picked = (seconds: number, said: Said = null): Block => ({
    ...block(`b${seconds}`, seconds, said),
    reading: { seconds, why: [] },
  });
  const focus = { budgetSeconds: 300, estimatedSeconds: 270, leftOut: 8 };
  const pass = { ...review("branch", [file("a.rs", mine, [picked(40), picked(200), picked(30, rejected)])]), focus };
  // Only what is still to be read counts toward the time.
  assert.equal(
    reviewSummaryText(pass, reviewCards(pass)),
    "2 to review · about 4 min of reading · 1 waiting on a change · 8 more outside this pass",
  );
  const short = { ...pass, files: [file("a.rs", mine, [picked(40)])], focus: { ...focus, leftOut: 0 } };
  assert.equal(reviewSummaryText(short, reviewCards(short)), "1 to review · about 40 s of reading");
});

test("a review that lists nothing says whether that means all of it is approved", () => {
  const none = review("branch", []);
  assert.equal(reviewNothingText(none), "Every block in these commits is approved.");
  // Narrowed, an empty list says nothing of the rest.
  assert.equal(
    reviewNothingText(review("branch", [], { only: ["struct"] })),
    "Nothing this asks for is waiting on a review.",
  );
  assert.equal(
    reviewNothingText({ ...none, focus: { budgetSeconds: 5, estimatedSeconds: 0, leftOut: 3 } }),
    "This pass picked nothing. 3 blocks outside it are not approved.",
  );
});

test("a review is asked for again when the head moves, and one of uncommitted work with every edit", () => {
  const session = (headOid: string, dirtyCount: number) => ({ branch: "main", worktree: { headOid, dirtyCount } });
  assert.equal(reviewStamp(session("a", 1), plan()), reviewStamp(session("a", 2), plan()));
  assert.equal(reviewStamp(session("a", 1), null), reviewStamp(session("a", 2), null));
  assert.notEqual(reviewStamp(session("a", 1), plan()), reviewStamp(session("b", 1), plan()));
  const uncommitted = plan({ range: { kind: "uncommitted" } });
  assert.notEqual(reviewStamp(session("a", 1), uncommitted), reviewStamp(session("a", 2), uncommitted));
});

test("words that did not become a plan say why", () => {
  assert.equal(reviewPlanningText({ state: "planned", plan: plan() }), null);
  assert.equal(reviewPlanningText({ state: "unclear", why: "Which parser?" }), "Which parser?");
  assert.match(reviewPlanningText({ state: "off" }), /runs without a model/);
  assert.equal(
    reviewPlanningText({ state: "failed", why: "the model's reply was not a plan" }),
    "No plan came of that: the model's reply was not a plan.",
  );
  assert.match(reviewPlanningText({ state: "unavailable", reason: "noRepository" }), /not in a git repository/);
  assert.throws(() => reviewPlanningText({ state: "maybe" }), /unknown planning state maybe/);
});

test("suggestions come as the model offered them, and their absence is explained when that helps", () => {
  const offered = [{ words: "All of it", plan: plan() }];
  assert.deepEqual(reviewSuggested({ state: "ready", suggestions: offered }), { suggestions: offered, note: null });
  assert.match(reviewSuggested({ state: "off" }).note, /runs without a model/);
  assert.equal(
    reviewSuggested({ state: "failed", why: "the model did not answer within 45s" }).note,
    "No suggestions: the model did not answer within 45s.",
  );
  assert.deepEqual(reviewSuggested({ state: "unavailable", reason: "noStart" }), { suggestions: [], note: null });
  assert.throws(() => reviewSuggested({ state: "later" }), /unknown suggestions state later/);
});

test("a note says who it went to, and can be sent again only when it did not surely arrive", () => {
  const name = (id: string) => `“${id}”`;
  assert.equal(reviewOutcome({ state: "none" }, "s1", name), null);
  assert.deepEqual(reviewOutcome({ state: "delivered", sessionId: "s1" }, "s1", name), {
    text: "Sent to the session.",
    again: false,
    among: null,
  });
  // A note on another session's file goes to that session, and says so.
  assert.deepEqual(reviewOutcome({ state: "delivered", sessionId: "s2" }, "s1", name), {
    text: "Sent to “s2”.",
    again: false,
    among: null,
  });
  const refused = { state: "undelivered", sessionId: "s2", reason: "this session is read-only", text: "t", id: "i" };
  assert.deepEqual(reviewOutcome(refused, "s1", name), {
    text: "Recorded, but “s2” was not told: this session is read-only",
    again: true,
    among: null,
  });
  const unanswered = reviewOutcome({ state: "unknown", sessionId: "s1", text: "t", id: null }, "s1", name);
  assert.match(unanswered.text, /^Recorded, but the session took the note without answering/);
  assert.equal(unanswered.again, true);
  assert.throws(() => reviewOutcome({ state: "lost" }, "s1", name), /unknown feedback state lost/);
});

test("a note on a file no one session wrote is sent to no one, and says whom to pick from", () => {
  const name = (id: string) => id;
  const shared = reviewOutcome({ state: "unsent", owner: both, text: "t", id: "i" }, "s1", name);
  assert.deepEqual([shared.again, shared.among], [false, ["s1", "s2"]]);
  assert.match(shared.text, /several sessions edited this file/);
  const unowned = reviewOutcome({ state: "unsent", owner: nobody, text: "t", id: "i" }, "s1", name);
  assert.deepEqual([unowned.again, unowned.among], [false, []]);
  assert.match(unowned.text, /no session's edit tools wrote this file/);
  // The daemon sends a note that has one owner; it never comes back unsent.
  assert.throws(() => reviewOutcome({ state: "unsent", owner: mine, text: "t", id: "i" }, "s1", name), /was not sent/);
});

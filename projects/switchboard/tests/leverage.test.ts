import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import vm from "node:vm";

// Loaded as the page loads them: classic scripts whose functions become
// globals, web/review.js first since web/leverage.js uses it.
const page = vm.createContext({});
for (const script of ["review.js", "leverage.js"]) {
  vm.runInContext(readFileSync(new URL(`../web/${script}`, import.meta.url), "utf8"), page, {
    filename: script,
  });
}

/**
 * A function of the scripts. Its results come from the scripts' own realm,
 * whose objects strict deep equality never matches, so they are copied
 * into this one.
 */
function fromPage(name: string) {
  return (...args: unknown[]) => {
    const result = page[name](...args);
    return result === undefined ? undefined : JSON.parse(JSON.stringify(result));
  };
}

const leverageModelName = fromPage("leverageModelName");
const queueWorkText = fromPage("queueWorkText");
const queueReadingBadge = fromPage("queueReadingBadge");
const queueNext = fromPage("queueNext");
const leverageStamp = fromPage("leverageStamp");
const leverageStatus = fromPage("leverageStatus");
const leverageFlagCards = fromPage("leverageFlagCards");
const leverageStart = fromPage("leverageStart");
const leverageAfter = fromPage("leverageAfter");
const leverageAnswered = fromPage("leverageAnswered");
const leverageCallLines = fromPage("leverageCallLines");
const leveragePlaceText = fromPage("leveragePlaceText");

const OPUS = "anthropic/claude-opus-5-5:medium";
const NEON = "antigravity-cli/gemini-4-neon:medium";

/** A queue entry of the session `session`, with `changes` laid over it. */
function entry(session: string, changes: object = {}) {
  return {
    session,
    subject: { worktree: "/w", base: "b", head: "h", paths: [] },
    branch: "feature",
    mixed: false,
    commits: 3,
    changed: { files: 2, added: 52, removed: 2 },
    blocks: { state: "counted", pending: 2, seconds: 34 },
    reading: { state: "unread" },
    ...changes,
  };
}

function flag(title: string, raisedBy: number[]) {
  return {
    title,
    place: { path: "src/lib.rs", line: 41 },
    symbol: "Token",
    kind: "One-way doors",
    decided: "d",
    restsOn: "r",
    instead: "i",
    ask: "a",
    raisedBy,
  };
}

/** A reading both models answered, with two flags and `answers` to them. */
function read(answers: object = {}, outcome: object | null = null) {
  return {
    state: "read",
    id: "x",
    models: [OPUS, NEON],
    record: {
      subject: { worktree: "/w", base: "b", head: "h", paths: [] },
      session: "s1",
      startedAt: 100,
      finishedAt: 160,
      readers: [
        { model: OPUS, seconds: 50, state: "answered", reply: "…" },
        { model: NEON, seconds: 60, state: "answered", reply: "…" },
      ],
      outcome: outcome ?? {
        state: "ready",
        report: {
          story: ["Tokens.", "Parser."],
          calls: [],
          names: [],
          flags: [flag("Token ids", [0, 1]), flag("Cache owner", [1])],
          leftClosed: null,
        },
      },
      answers,
    },
  };
}

/** A block card as web/review.js makes one, with what was said of it. */
function blockCard(key: string, said: object | null = null) {
  return { key, block: { said } };
}

test("a model is named without who serves it and how hard it thinks", () => {
  assert.equal(leverageModelName(OPUS), "claude-opus-5-5");
  assert.equal(leverageModelName(NEON), "gemini-4-neon");
  assert.equal(leverageModelName("sonnet"), "sonnet");
});

test("a queue row says what trueflow counts, or what git does when it cannot", () => {
  assert.equal(queueWorkText(entry("s1")), "2 blocks · about 34 s");
  assert.equal(
    queueWorkText(entry("s1", { blocks: { state: "counted", pending: 1, seconds: 600 } })),
    "1 block · about 10 min",
  );
  assert.equal(
    queueWorkText(entry("s1", { blocks: { state: "counted", pending: 0, seconds: 0 } })),
    "every block approved",
  );
  const uncounted = { blocks: { state: "unknown", why: "the store is locked" } };
  assert.equal(queueWorkText(entry("s1", uncounted)), "3 commits · 2 files · blocks not counted");
  assert.equal(
    queueWorkText(entry("s1", { ...uncounted, commits: 1, changed: null })),
    "1 commit · blocks not counted",
  );
  assert.equal(queueWorkText(entry("s1", { ...uncounted, commits: null, changed: null })), "blocks not counted");
});

test("a queue row's badge says where its reading stands", () => {
  const badge = (reading: object) => queueReadingBadge(reading)?.text ?? null;
  // Nothing to say while no model reads, or none has.
  assert.equal(badge({ state: "off" }), null);
  assert.equal(badge({ state: "unread" }), null);
  assert.equal(badge({ state: "empty" }), null);
  assert.equal(badge({ state: "waiting" }), "to be read");
  assert.equal(badge({ state: "reading" }), "being read");
  assert.equal(badge({ state: "ready", flags: 3, open: 2 }), "2 decisions");
  assert.equal(badge({ state: "ready", flags: 3, open: 1 }), "1 decision");
  assert.equal(badge({ state: "ready", flags: 3, open: 0 }), "decisions answered");
  assert.equal(badge({ state: "ready", flags: 0, open: 0 }), "nothing flagged");
  assert.equal(badge({ state: "tooLarge" }), "too large to read");
  assert.equal(badge({ state: "failed" }), "reading failed");
  assert.throws(() => queueReadingBadge({ state: "novel" }));
});

test("the next session to read follows the one on show, round the queue", () => {
  const queue = [entry("a"), entry("b"), entry("c")];
  assert.equal(queueNext(queue, "a"), "b");
  assert.equal(queueNext(queue, "c"), "a");
  // A session that is not in the queue starts it.
  assert.equal(queueNext(queue, "elsewhere"), "a");
  assert.equal(queueNext(queue, null), "a");
  // No other session waits.
  assert.equal(queueNext([entry("a")], "a"), null);
  assert.equal(queueNext([], "a"), null);
});

test("a reading is asked for again when the review or any reading moves", () => {
  const session = { worktree: { headOid: "h1", dirtyCount: 0 }, branch: "main" };
  const plan = { range: { kind: "since", commit: "c" } };
  const stamp = leverageStamp(session, null, 4);
  assert.equal(leverageStamp(session, null, 4), stamp);
  assert.notEqual(leverageStamp(session, null, 5), stamp);
  assert.notEqual(leverageStamp(session, plan, 4), stamp);
  assert.notEqual(leverageStamp({ ...session, worktree: { headOid: "h2" } }, null, 4), stamp);
});

test("a reading says in one line where it stands and what can be asked", () => {
  const models = [OPUS, NEON];
  // Nothing a model could read needs no saying.
  assert.equal(leverageStatus({ state: "unavailable", reason: "noRepository" }, 0), null);
  assert.equal(leverageStatus({ state: "noChanges" }, 0), null);
  assert.equal(leverageStatus({ state: "off" }, 0).ask, null);
  assert.equal(leverageStatus({ state: "notCommits", range: "uncommitted" }, 0).ask, null);
  assert.deepEqual(leverageStatus({ state: "unread", models }, 0), {
    text: "Not read yet. claude-opus-5-5 and gemini-4-neon can pick the decisions in these commits that need you.",
    ask: "read",
  });
  assert.equal(leverageStatus({ state: "waiting", models }, 0).ask, null);
  assert.deepEqual(leverageStatus({ state: "reading", models, since: 1000 }, 1130), {
    text: "claude-opus-5-5 and gemini-4-neon started reading 2 min ago. A reading takes a few minutes.",
    ask: null,
  });
  assert.match(leverageStatus({ state: "reading", models, since: 1000 }, 1010).text, /started reading just now/);

  assert.deepEqual(leverageStatus(read(), 0), {
    text: "Read by claude-opus-5-5 and gemini-4-neon.",
    ask: "again",
  });
  // A reader that failed is named, with why: the report rests on the other.
  // Its reason ends the sentence once, whether or not it brings a full stop.
  const one = read();
  one.record.readers[1] = { model: NEON, seconds: 1, state: "failed", why: "RESOURCE_EXHAUSTED (code 429)." };
  assert.equal(
    leverageStatus(one, 0).text,
    "Read by claude-opus-5-5. gemini-4-neon failed: RESOURCE_EXHAUSTED (code 429).",
  );
  assert.equal(
    leverageStatus(read({}, { state: "tooLarge", bytes: 1_840_000, limit: 600_000 }), 0).text,
    "These commits change 1840 KB, more than a reader is given whole (600 KB). Narrow the review, then have it read.",
  );
  assert.deepEqual(leverageStatus(read({}, { state: "failed", why: "no reader answered" }), 0), {
    text: "The reading failed: no reader answered.",
    ask: "again",
  });
  // A report stands when reading the change again comes to nothing, and says so.
  const stood = read();
  stood.record.again = { at: 400, why: "no reader answered (gemini-4-neon: quota.)" };
  assert.equal(
    leverageStatus(stood, 0).text,
    "Read by claude-opus-5-5 and gemini-4-neon. Reading them again came to nothing: no reader answered (gemini-4-neon: quota.).",
  );
  assert.equal(leverageStatus(read({}, { state: "empty" }), 0).ask, "again");
  assert.throws(() => leverageStatus({ state: "novel" }, 0));
});

test("flags become cards that say who raised them and what was said", () => {
  const answer = { verdict: "rejected", note: "Use a stable id.", at: 200 };
  const cards = leverageFlagCards(read({ 1: answer }));
  assert.deepEqual(
    cards.map((card) => [card.key, card.index, card.flag.title, card.raisedBy, card.answer]),
    [
      ["flag:0", 0, "Token ids", ["claude-opus-5-5", "gemini-4-neon"], null],
      ["flag:1", 1, "Cache owner", ["gemini-4-neon"], answer],
    ],
  );
  // A reading that came to no report has no flags.
  assert.deepEqual(leverageFlagCards(read({}, { state: "failed", why: "x" })), []);
  assert.deepEqual(leverageFlagCards({ state: "reading", since: 1, models: [] }), []);
  assert.deepEqual(leverageFlagCards(null), []);
});

test("reading starts at the first flag nothing was said of, and goes on to the blocks", () => {
  const said = { verdict: "comment", note: "n", at: 1 };
  const flags = (answers: object) => leverageFlagCards(read(answers));
  const blocks = [blockCard("b1"), blockCard("b2", said)];
  assert.equal(leverageStart([...flags({}), ...blocks]), "flag:0");
  assert.equal(leverageStart([...flags({ 0: said }), ...blocks]), "flag:1");
  assert.equal(leverageStart([...flags({ 0: said, 1: said }), ...blocks]), "b1");
  // Everything answered: the first card.
  assert.equal(leverageStart([...flags({ 0: said, 1: said }), blockCard("b2", said)]), "flag:0");
  assert.equal(leverageStart([]), null);
  // A review without a reading has blocks alone.
  assert.equal(leverageStart([blockCard("b1", said), blockCard("b2"), blockCard("b3")]), "b2");

  // After an answer: the next card nothing was said of, round to the start.
  const all = [...flags({ 0: said }), ...blocks];
  assert.equal(leverageAfter(all, "flag:0"), "flag:1");
  assert.equal(leverageAfter(all, "flag:1"), "b1");
  assert.equal(leverageAfter(all, "b2"), "flag:1");
  // Every other card answered: the one after.
  const done = [...flags({ 0: said, 1: said }), blockCard("b2", said)];
  assert.equal(leverageAfter(done, "flag:1"), "b2");
  assert.equal(leverageAfter([blockCard("b1")], "b1"), null);
  // A key not in the list starts from the first card rather than skipping index 0.
  assert.equal(leverageAfter([blockCard("b1"), blockCard("b2")], "gone"), "b1");
  assert.equal(leverageAfter([blockCard("b1", said), blockCard("b2")], "gone"), "b2");
  assert.equal(leverageAfter([blockCard("b1", said), blockCard("b2", said)], "gone"), "b1");
  assert.equal(leverageAfter([], "gone"), null);
});

test("an answer is laid over the reading it was given on", () => {
  const before = read();
  const after = leverageAnswered(before, 1, "approved", null, 300);
  assert.deepEqual(after.record.answers, { 1: { verdict: "approved", note: null, at: 300 } });
  assert.deepEqual(before.record.answers, {});
  assert.deepEqual(
    leverageFlagCards(after).map((card) => card.answer?.verdict ?? null),
    [null, "approved"],
  );
});

test("calls read from the entry points down, each caller once", () => {
  const call = (from: string, to: string) => ({ from, to });
  assert.deepEqual(
    leverageCallLines([
      call("scan", "review"),
      call("serve", "start_reviews"),
      call("start_reviews", "scan"),
      call("serve", "publish"),
      call("start_reviews", "next_reading"),
      call("serve", "publish"),
    ]),
    [
      { from: "serve", to: ["start_reviews", "publish"] },
      { from: "start_reviews", to: ["scan", "next_reading"] },
      { from: "scan", to: ["review"] },
    ],
  );
  // A cycle has no entry point: its callers are listed all the same.
  assert.deepEqual(leverageCallLines([call("a", "b"), call("b", "a")]), [
    { from: "a", to: ["b"] },
    { from: "b", to: ["a"] },
  ]);
  // Diamond DAGs place shared callees after all callers, and self-loops do not hide entry points.
  assert.deepEqual(
    leverageCallLines([
      call("a", "a"),
      call("a", "b"),
      call("a", "c"),
      call("b", "d"),
      call("c", "d"),
      call("d", "leaf"),
    ]),
    [
      { from: "a", to: ["a", "b", "c"] },
      { from: "b", to: ["d"] },
      { from: "c", to: ["d"] },
      { from: "d", to: ["leaf"] },
    ],
  );
  assert.deepEqual(leverageCallLines([]), []);
});

test("duplicate model basenames disambiguate, out-of-range reader indices are ignored, and near-limit sizes round up", () => {
  const low = "anthropic/claude-opus-5-5:low";
  const high = "anthropic/claude-opus-5-5:high";
  const dup = read();
  dup.models = [low, high];
  dup.record.readers = [
    { model: low, seconds: 10, state: "answered", reply: "…" },
    { model: high, seconds: 10, state: "answered", reply: "…" },
  ];
  dup.record.outcome.report.flags = [flag("Shared", [0, 1, 99])];
  assert.equal(leverageStatus(dup, 0).text, "Read by claude-opus-5-5:low and claude-opus-5-5:high.");
  assert.deepEqual(leverageFlagCards(dup)[0].raisedBy, ["claude-opus-5-5:low", "claude-opus-5-5:high"]);

  const barelyOver = leverageStatus(read({}, { state: "tooLarge", bytes: 600_100, limit: 600_000 }), 0).text;
  assert.match(barelyOver, /601 KB.*\(600 KB\)/);
  assert.equal(leveragePlaceText({ path: "src/lib.rs" }), "src/lib.rs");
});

test("a place is written as a reader cites it", () => {
  assert.equal(leveragePlaceText({ path: "src/lib.rs", line: 41 }), "src/lib.rs:41");
  assert.equal(leveragePlaceText({ path: "src/lib.rs", line: null }), "src/lib.rs");
  assert.equal(leveragePlaceText(null), null);
});

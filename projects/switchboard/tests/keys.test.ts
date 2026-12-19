import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import vm from "node:vm";

// Loaded as the page loads it: a classic script whose functions become globals.
const page = vm.createContext({});
vm.runInContext(
  readFileSync(new URL("../web/keys.js", import.meta.url), "utf8"),
  page,
  { filename: "keys.js" },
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

const leaderStep = fromPage("leaderStep");
const leaderRows = fromPage("leaderRows");

/** A menu with every shape a key takes: SPC is the key " ". */
const MENU = {
  " ": "jump",
  s: "sessions",
  "s n": "session.new",
  r: "review",
  "g c": "consolidate",
  "g w": "workstream.new",
  "g  ": "group.jump",
  "v t m": "view.deep",
};

test("a key bound on its own runs, and the menu closes", () => {
  assert.deepEqual(leaderStep(MENU, "", "r"), { run: "review", open: null });
  assert.deepEqual(leaderStep(MENU, "", " "), { run: "jump", open: null });
});

test("a key that only begins chords opens what follows it", () => {
  assert.deepEqual(leaderStep(MENU, "", "g"), { run: null, open: "g" });
  assert.deepEqual(leaderStep(MENU, "g", "c"), { run: "consolidate", open: null });
  assert.deepEqual(leaderStep(MENU, "", "v"), { run: null, open: "v" });
  assert.deepEqual(leaderStep(MENU, "v", "t"), { run: null, open: "v t" });
  assert.deepEqual(leaderStep(MENU, "v t", "m"), { run: "view.deep", open: null });
});

test("a key bound on its own that also begins chords does both at once", () => {
  // `s` runs without waiting to see whether `n` follows, and `n` is still
  // there to be pressed.
  assert.deepEqual(leaderStep(MENU, "", "s"), { run: "sessions", open: "s" });
  assert.deepEqual(leaderStep(MENU, "s", "n"), { run: "session.new", open: null });
});

test("a key that is not in the menu means nothing there", () => {
  assert.equal(leaderStep(MENU, "", "z"), null);
  assert.equal(leaderStep(MENU, "s", "j"), null);
  assert.equal(leaderStep(MENU, "g", "n"), null);
  // Nor does the name of something every object has.
  assert.equal(leaderStep(MENU, "", "constructor"), null);
});

test("SPC is a key like any other, at the root and inside a chord", () => {
  assert.deepEqual(leaderStep(MENU, "g", " "), { run: "group.jump", open: null });
  assert.deepEqual(leaderRows(MENU, "g"), [
    { key: "c", run: "consolidate", more: false },
    { key: "w", run: "workstream.new", more: false },
    { key: " ", run: "group.jump", more: false },
  ]);
});

test("the menu lists each key once, with what it runs and whether more follows", () => {
  assert.deepEqual(leaderRows(MENU, ""), [
    { key: " ", run: "jump", more: false },
    { key: "s", run: "sessions", more: true },
    { key: "r", run: "review", more: false },
    { key: "g", run: null, more: true },
    { key: "v", run: null, more: true },
  ]);
  assert.deepEqual(leaderRows(MENU, "s"), [{ key: "n", run: "session.new", more: false }]);
  assert.deepEqual(leaderRows(MENU, "v"), [{ key: "t", run: null, more: true }]);
  assert.deepEqual(leaderRows(MENU, "r"), []);
});

test("a key is listed exactly when pressing it does something, and does what is listed", () => {
  const keys = [" ", ..."abcdefghijklmnopqrstuvwxyz"];
  for (const chord of ["", "s", "g", "v", "v t", "r", "z"]) {
    const listed = new Map(leaderRows(MENU, chord).map((row) => [row.key, row]));
    for (const key of keys) {
      const step = leaderStep(MENU, chord, key);
      const row = listed.get(key);
      assert.equal(step !== null, row !== undefined, `SPC ${chord} ${key}`);
      if (!step) continue;
      assert.equal(step.run, row.run, `SPC ${chord} ${key}`);
      assert.equal(step.open !== null, row.more, `SPC ${chord} ${key}`);
    }
  }
});

test("unbound falsy commands and trailing-space chords do not open empty leader menus", () => {
  const dirty = {
    a: "",
    "b ": "bad.trailing",
    "c d": null,
    "d e": "valid.cmd",
  };
  assert.equal(leaderStep(dirty, "", "a"), null);
  assert.equal(leaderStep(dirty, "", "b"), null);
  assert.equal(leaderStep(dirty, "", "c"), null);
  assert.deepEqual(leaderRows(dirty, ""), [{ key: "d", run: null, more: true }]);
});

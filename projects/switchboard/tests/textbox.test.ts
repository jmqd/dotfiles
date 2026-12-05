import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import vm from "node:vm";

// Loaded as the page loads it: a classic script whose functions become globals.
const page = vm.createContext({});
vm.runInContext(
  readFileSync(new URL("../web/textbox.js", import.meta.url), "utf8"),
  page,
  { filename: "textbox.js" },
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

const textBoxGhost = fromPage("textBoxGhost");
const textBoxAction = fromPage("textBoxAction");
const textBoxHints = fromPage("textBoxHints");
const textBoxReach = fromPage("textBoxReach");
const textBoxOneLine = fromPage("textBoxOneLine");
const textBoxMenuStep = fromPage("textBoxMenuStep");

const offered = ["Everything this session changed", "Only the parser", "A five-minute pass"];

type Key = { key: string; shift?: boolean; ctrl?: boolean; alt?: boolean; meta?: boolean; composing?: boolean };

const plainKey = { shift: false, ctrl: false, alt: false, meta: false, composing: false };

/** What `key` does in a box that shows the suggestion fitting `text`. */
function does(key: Key, text: string | null, submits = true, picked: string | null = null) {
  const ghost = text === null ? null : textBoxGhost(offered, text, picked);
  return textBoxAction({ submits, also: false, ghost, menu: null }, { ...plainKey, ...key });
}

/** What `key` does in a box that lists three completions, the first chosen, and has a second thing to do. */
function completing(key: Key) {
  const box = { submits: true, also: true, ghost: null, menu: { count: 3, at: 0 } };
  return textBoxAction(box, { ...plainKey, ...key });
}

test("an empty box shows the likeliest suggestion, whole", () => {
  const ghost = textBoxGhost(offered, "", null);
  assert.deepEqual([ghost.full, ghost.rest, ghost.at], [offered[0], offered[0], 0]);
  assert.deepEqual(ghost.candidates, offered);
});

test("what is typed keeps the suggestions it starts, case aside, and shows the rest of one", () => {
  const ghost = textBoxGhost(offered, "only the", null);
  assert.deepEqual([ghost.candidates, ghost.rest], [["Only the parser"], " parser"]);
  // Nothing is left to suggest once a suggestion is typed out, or was never started.
  assert.equal(textBoxGhost(offered, "Only the parser", null), null);
  assert.equal(textBoxGhost(offered, "Only the tests", null), null);
  assert.equal(textBoxGhost([], "", null), null);
  // A suggestion is one line.
  assert.equal(textBoxGhost(["a\nb"], "a\n", null), null);
});

test("a suggestion picked with the arrows stays while it still fits what is typed", () => {
  const two = ["Only the parser", "Only the tests"];
  assert.equal(textBoxGhost(two, "Only", "Only the tests").full, "Only the tests");
  assert.equal(textBoxGhost(two, "Only the t", "Only the tests").full, "Only the tests");
  // Typed past it, the likeliest of what is left shows.
  assert.equal(textBoxGhost(two, "Only the p", "Only the tests").full, "Only the parser");
});

test("the right arrow takes the suggestion, and down and up move among several", () => {
  assert.equal(does({ key: "ArrowRight" }, ""), "take");
  assert.equal(does({ key: "ArrowDown" }, ""), "next");
  // The likeliest is the first: there is none above it, and none below the last.
  assert.equal(does({ key: "ArrowUp" }, ""), null);
  assert.equal(does({ key: "ArrowUp" }, "", true, offered[1]), "previous");
  assert.equal(does({ key: "ArrowDown" }, "", true, offered[2]), null);
  assert.equal(does({ key: "ArrowDown" }, "Only"), null);
});

test("without a suggestion on show the arrows are the browser's", () => {
  for (const key of ["ArrowRight", "ArrowDown", "ArrowUp"]) {
    assert.equal(does({ key }, null), null, key);
    assert.equal(does({ key }, "Only the tests"), null, key);
  }
  // A held modifier means something else: a word to the right, a selection.
  for (const held of [{ shift: true }, { alt: true }, { ctrl: true }, { meta: true }]) {
    assert.equal(does({ key: "ArrowRight", ...held }, ""), null, JSON.stringify(held));
  }
});

test("Enter does what the box is for, Shift+Enter is a new line, and Esc leaves", () => {
  assert.equal(does({ key: "Enter" }, null), "submit");
  assert.equal(does({ key: "Enter" }, ""), "submit");
  assert.equal(does({ key: "Enter", shift: true }, null), null);
  assert.equal(does({ key: "Enter" }, null, false), null);
  assert.equal(does({ key: "Escape" }, ""), "cancel");
  // Enter that ends a composed character is the input method's.
  assert.equal(does({ key: "Enter", composing: true }, null), null);
  assert.equal(does({ key: "ArrowRight", composing: true }, ""), null);
});

test("a list of completions takes the keys that choose from it, and Esc closes the list, not the box", () => {
  assert.equal(completing({ key: "ArrowDown" }), "menuNext");
  assert.equal(completing({ key: "ArrowUp" }), "menuPrevious");
  assert.equal(completing({ key: "Enter" }), "menuTake");
  assert.equal(completing({ key: "Tab" }), "menuTake");
  assert.equal(completing({ key: "Escape" }), "menuClose");
  // What is not a choice among them stays what it was.
  assert.equal(completing({ key: "Enter", shift: true }), null);
  assert.equal(completing({ key: "Tab", shift: true }), null);
  assert.equal(completing({ key: "Enter", ctrl: true }), "also");
  assert.equal(completing({ key: "a" }), null);
  assert.equal(completing({ key: "Enter", composing: true }), null);
});

test("the choice among completions stops at the first and the last", () => {
  assert.equal(textBoxMenuStep({ count: 3, at: 0 }, 1), 1);
  assert.equal(textBoxMenuStep({ count: 3, at: 2 }, 1), 2);
  assert.equal(textBoxMenuStep({ count: 3, at: 0 }, -1), 0);
});

test("Ctrl+Enter or Cmd+Enter does the second thing a box is for, when it has one", () => {
  const key = (held: Partial<Key>) => ({ ...plainKey, key: "Enter", ...held });
  const second = { submits: true, also: true, ghost: null, menu: null };
  assert.equal(textBoxAction(second, key({ ctrl: true })), "also");
  assert.equal(textBoxAction(second, key({ meta: true })), "also");
  assert.equal(textBoxAction(second, key({})), "submit");
  assert.equal(textBoxAction(second, key({ ctrl: true, shift: true })), null);
  assert.equal(textBoxAction({ ...second, also: false }, key({ ctrl: true })), null);
  // A box for long text keeps Enter for new lines and saves on Ctrl+Enter.
  const long = { submits: false, also: true, ghost: null, menu: null };
  assert.equal(textBoxAction(long, key({})), null);
  assert.equal(textBoxAction(long, key({ ctrl: true })), "also");
});

test("the hints name the keys that do something now", () => {
  const keys = (box: unknown) => textBoxHints(box).map(([key]: [string]) => key);
  const plain = { lines: "one", submit: "filter", cancel: "leave", ghost: null, menu: null };
  assert.deepEqual(textBoxHints(plain), [["Enter", "filter"], ["Esc", "leave"]]);
  assert.deepEqual(keys({ ...plain, lines: "many" }), ["Enter", "Shift+Enter", "Esc"]);
  assert.deepEqual(keys({ ...plain, submit: undefined }), ["Esc"]);
  assert.deepEqual(keys({ ...plain, ghost: textBoxGhost(offered, "", null) }), ["→", "↓ ↑", "Enter", "Esc"]);
  assert.deepEqual(keys({ ...plain, ghost: textBoxGhost(offered, "Only", null) }), ["→", "Enter", "Esc"]);
  // A box's own hints come first, then its second thing to do.
  const reply = { ...plain, lines: "many", submit: "send", also: "transform", extra: [["@", "mention"]] };
  assert.deepEqual(textBoxHints(reply), [
    ["@", "mention"],
    ["Enter", "send"],
    ["Ctrl+Enter", "transform"],
    ["Shift+Enter", "new line"],
    ["Esc", "leave"],
  ]);
  // Where Enter is the new line itself, Shift+Enter is not named.
  assert.deepEqual(keys({ ...plain, lines: "many", submit: undefined, also: "save" }), ["Ctrl+Enter", "Esc"]);
  // While completions are listed, only their keys are named.
  assert.deepEqual(keys({ ...reply, menu: { count: 3, at: 0 } }), ["↓ ↑", "Enter", "Esc"]);
});

test("each suggestion says how to reach it from the one on show", () => {
  const reach = (picked: string | null) =>
    textBoxReach(textBoxGhost(offered, "", picked)).map((row: { keys: string; picked: boolean }) => [row.keys, row.picked]);
  assert.deepEqual(reach(null), [["→", true], ["↓", false], ["↓↓", false]]);
  assert.deepEqual(reach(offered[1]), [["↑", false], ["→", true], ["↓", false]]);
  assert.deepEqual(reach(offered[2]), [["↑↑", false], ["↑", false], ["→", true]]);
});

test("a paste of several lines is one line in a one-line box", () => {
  assert.equal(textBoxOneLine("a\n  b\r\n\r\nc"), "a b c");
  assert.equal(textBoxOneLine("as it is"), "as it is");
});

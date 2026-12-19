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
const textBoxHistory = fromPage("textBoxHistory");

type Listener = (event?: Record<string, unknown>) => void;
type FakeDoc = { activeElement: FakeNode | null; createElement: (tag: string) => FakeNode };

class FakeNode {
  tag: string;
  doc: FakeDoc;
  className = "";
  value = "";
  placeholder = "";
  textContent = "";
  hidden = false;
  disabled = false;
  selectionStart = 0;
  selectionEnd = 0;
  scrollTop = 0;
  scrollLeft = 0;
  children: (FakeNode | string)[] = [];
  listeners = new Map<string, Listener[]>();
  replaceCalls = 0;
  scrollIntoViewCalls = 0;

  constructor(tag: string, doc: FakeDoc) {
    this.tag = tag;
    this.doc = doc;
  }
  get childElementCount() {
    return this.children.filter((c) => c instanceof FakeNode).length;
  }
  setAttribute() {}
  removeAttribute() {}
  append(...nodes: (FakeNode | string)[]) {
    this.children.push(...nodes);
  }
  replaceChildren(...nodes: (FakeNode | string)[]) {
    this.replaceCalls += 1;
    this.children = [...nodes];
  }
  addEventListener(type: string, fn: Listener) {
    const list = this.listeners.get(type) ?? [];
    list.push(fn);
    this.listeners.set(type, list);
  }
  dispatch(type: string, event: Record<string, unknown> = {}) {
    for (const fn of this.listeners.get(type) ?? []) fn({ preventDefault() {}, stopPropagation() {}, ...event });
  }
  setSelectionRange(start: number, end: number) {
    this.selectionStart = start;
    this.selectionEnd = end;
  }
  focus() {
    this.doc.activeElement = this;
    this.dispatch("focus");
  }
  scrollIntoView() {
    this.scrollIntoViewCalls += 1;
  }
  findByClass(cls: string): FakeNode | null {
    if (this.className.split(" ").includes(cls)) return this;
    for (const c of this.children) {
      if (c instanceof FakeNode) {
        const hit = c.findByClass(cls);
        if (hit) return hit;
      }
    }
    return null;
  }
  querySelector(sel: string): FakeNode | null {
    return sel.startsWith(".") ? this.findByClass(sel.slice(1)) : null;
  }
}

/** The script loaded into a page of its own, whose document makes fake elements. */
function fakeDom() {
  const fakeDoc: FakeDoc = { activeElement: null, createElement: (tag) => new FakeNode(tag, fakeDoc) };
  const realm = vm.createContext({ document: fakeDoc });
  vm.runInContext(readFileSync(new URL("../web/textbox.js", import.meta.url), "utf8"), realm, {
    filename: "textbox.js",
  });
  return { realm, fakeDoc };
}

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
  // The history names only the arrows that step somewhere from the caret.
  assert.deepEqual(textBoxHints({ ...plain, history: { earlier: true, later: false } })[0], ["↑", "history"]);
  assert.deepEqual(keys({ ...plain, history: { earlier: true, later: true } }), ["↑ ↓", "Enter", "Esc"]);
  assert.deepEqual(keys({ ...plain, history: { earlier: false, later: false } }), ["Enter", "Esc"]);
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

test("up on the first line steps back through the history, and down on the last line steps forward", () => {
  const history = (text: string, caret: number, at: number | null) => textBoxHistory(text, caret, caret, 3, at);
  // Typed text: ↑ reaches the newest entry; there is nothing below what was typed.
  assert.deepEqual(history("", 0, null), { earlier: true, later: false });
  assert.deepEqual(history("draft", 2, null), { earlier: true, later: false });
  // On show is the oldest: ↑ has nowhere to go, ↓ steps toward what was typed.
  assert.deepEqual(history("first", 5, 0), { earlier: false, later: true });
  // Between the lines of what is shown, the arrows move the caret.
  assert.deepEqual(history("one\ntwo", 5, 1), { earlier: false, later: true });
  assert.deepEqual(history("one\ntwo", 2, 1), { earlier: true, later: false });
  assert.deepEqual(history("one\ntwo\nthree", 5, 1), { earlier: false, later: false });
  // A selection is the browser's to change.
  assert.deepEqual(textBoxHistory("draft", 0, 5, 3, null), { earlier: false, later: false });
  // A box with nothing sent from it keeps no history.
  assert.equal(textBoxHistory("", 0, 0, 0, null), null);
});

test("the history takes the arrows only after completions and suggestions", () => {
  const both = { earlier: true, later: true };
  const act = (box: Record<string, unknown>, key: Key) =>
    textBoxAction({ submits: true, also: false, ghost: null, menu: null, history: both, ...box }, { ...plainKey, ...key });
  assert.equal(act({}, { key: "ArrowUp" }), "earlier");
  assert.equal(act({}, { key: "ArrowDown" }), "later");
  assert.equal(act({ history: { earlier: false, later: false } }, { key: "ArrowUp" }), null);
  assert.equal(act({ menu: { count: 3, at: 1 } }, { key: "ArrowUp" }), "menuPrevious");
  assert.equal(act({ ghost: textBoxGhost(offered, "", offered[1]) }, { key: "ArrowUp" }), "previous");
  // A suggestion with none above it leaves ↑ to the history.
  assert.equal(act({ ghost: textBoxGhost(offered, "", null) }, { key: "ArrowUp" }), "earlier");
  // Shift+↑ selects.
  assert.equal(act({}, { key: "ArrowUp", shift: true }), null);
});

test("stepping through the history and back down restores what was typed", () => {
  const { realm, fakeDoc } = fakeDom();
  let sent = ["fix the parser", "now the tests\nand the docs"];
  const box = realm.createTextBox({ lines: "many", submit: "send", history: () => sent });
  const input = box.input as FakeNode;
  const press = (key: string) =>
    input.dispatch("keydown", { key, shiftKey: false, ctrlKey: false, altKey: false, metaKey: false, isComposing: false });

  input.focus();
  input.value = "half a thought";
  input.setSelectionRange(4, 4);
  input.dispatch("input");

  press("ArrowUp");
  assert.equal(input.value, "now the tests\nand the docs");
  // The caret stands on the last line of a recalled entry, so ↑ is the browser's until it reaches the first.
  press("ArrowUp");
  assert.equal(input.value, "now the tests\nand the docs");
  input.setSelectionRange(3, 3);
  // A prompt sent meanwhile does not shift the entries being stepped through.
  sent = [...sent, "sent from the terminal"];
  press("ArrowUp");
  assert.equal(input.value, "fix the parser");
  press("ArrowUp");
  assert.equal(input.value, "fix the parser");
  press("ArrowDown");
  assert.equal(input.value, "now the tests\nand the docs");
  press("ArrowDown");
  assert.equal(input.value, "half a thought");
  assert.equal(input.selectionStart, "half a thought".length);

  // Typing into a recalled entry makes it the text of the box: ↓ then has nowhere to go.
  press("ArrowUp");
  assert.equal(input.value, "sent from the terminal");
  input.value = "sent from the page";
  input.setSelectionRange(input.value.length, input.value.length);
  input.dispatch("input");
  press("ArrowDown");
  assert.equal(input.value, "sent from the page");
  assert.equal(fakeDoc.activeElement, input);
});

test("scroll only syncs mirror offsets and unchanged caret events skip list/hint DOM rebuilds", () => {
  const { realm: domRealm } = fakeDom();

  let completeCalls = 0;
  const box = domRealm.createTextBox({
    lines: "many",
    submit: "send",
    complete: (text: string, caret: number) => {
      completeCalls += 1;
      if (!text.startsWith("@")) return null;
      return {
        items: [
          { token: "@pr#1", label: "First PR", badge: "PR" },
          { token: "@pr#2", label: "Second PR", badge: "PR" },
        ],
        take: (item: { token: string }) => ({ text: `${item.token} `, caret: item.token.length + 1 }),
      };
    },
  });

  const root = box.node as FakeNode;
  const input = box.input as FakeNode;
  const mirror = root.findByClass("textbox-mirror")!;
  const listed = root.findByClass("textbox-menu")!;
  const offered = root.findByClass("textbox-suggestions")!;
  const hints = root.findByClass("textbox-hints")!;

  input.focus();
  box.suggest(["Only the parser", "Only the tests"]);
  input.value = "Only";
  input.setSelectionRange(4, 4);
  input.dispatch("input");

  const snap = () => ({
    listed: listed.replaceCalls,
    offered: offered.replaceCalls,
    hints: hints.replaceCalls,
    complete: completeCalls,
  });

  // 20 scroll events sync mirror offsets without rebuilding any list/hint DOM or re-querying completions.
  const beforeScroll = snap();
  for (let i = 1; i <= 20; i += 1) {
    input.scrollTop = i * 12;
    input.scrollLeft = i * 4;
    input.dispatch("scroll");
  }
  assert.equal(mirror.scrollTop, 240);
  assert.equal(mirror.scrollLeft, 80);
  assert.deepEqual(snap(), beforeScroll);

  // Unchanged keyup/mouseup/select events skip list and hint DOM replacement.
  for (const ev of ["keyup", "mouseup", "select"]) input.dispatch(ev);
  assert.deepEqual(snap(), beforeScroll);

  // Opening completions updates menu + hints once; subsequent keyup after ArrowDown does not rebuild.
  input.value = "@p";
  input.setSelectionRange(2, 2);
  input.dispatch("input");
  assert.equal(listed.hidden, false);
  const afterOpen = snap();
  input.dispatch("keydown", { key: "ArrowDown", shiftKey: false, ctrlKey: false, altKey: false, metaKey: false, isComposing: false });
  // ArrowDown moves the highlight in place without rebuilding the completion list DOM.
  assert.equal(listed.replaceCalls, afterOpen.listed);
  assert.equal((listed.children[0] as FakeNode).className, "");
  assert.equal((listed.children[1] as FakeNode).className, "is-picked");
  assert.equal(hints.replaceCalls, afterOpen.hints);
  const afterDown = snap();
  input.dispatch("keyup");
  assert.equal(listed.replaceCalls, afterDown.listed);
  assert.equal(hints.replaceCalls, afterDown.hints);

  // Clicking the picked row applies the completion via the latest menu closure.
  const secondRow = listed.children[1] as FakeNode;
  secondRow.dispatch("mousedown");
  assert.equal(input.value, "@pr#2 ");
  assert.equal(listed.hidden, true);
});

test("one-line boxes trim pasted edge newlines, deduplicate suggestions, and allow clicking suggestions", () => {
  assert.equal(textBoxOneLine("hello\n"), "hello");
  assert.equal(textBoxOneLine("\nhello\nworld\n"), "hello world");

  const { realm } = fakeDom();
  const seen: string[] = [];
  const box = realm.createTextBox({
    lines: "one",
    value: "first\nsecond\n",
    onInput: (text: string) => seen.push(text),
  });
  const root = box.node as FakeNode;
  const input = box.input as FakeNode;
  const offered = root.findByClass("textbox-suggestions")!;
  assert.equal(input.value, "first second");

  input.focus();
  box.set("");
  box.suggest(["Alpha", "Alpha", "Beta"]);
  assert.equal(offered.children.length, 2);
  (offered.children[1] as FakeNode).dispatch("mousedown");
  assert.equal(input.value, "Beta");
  assert.equal(seen[seen.length - 1], "Beta");
});

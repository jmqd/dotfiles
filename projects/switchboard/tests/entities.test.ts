import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import vm from "node:vm";

const page = vm.createContext({});
vm.runInContext(
  readFileSync(new URL("../web/entities.js", import.meta.url), "utf8"),
  page,
  { filename: "entities.js" },
);

function fromPage(name: string) {
  return (...args: unknown[]) => {
    const result = page[name](...args);
    return result === undefined ? undefined : JSON.parse(JSON.stringify(result));
  };
}

const findMentionSpan = fromPage("findMentionSpan");
const applyMentionInsertion = fromPage("applyMentionInsertion");
const buildMentionCandidates = fromPage("buildMentionCandidates");
const filterOrderless = fromPage("filterOrderless");
const diffTransformLines = fromPage("diffTransformLines");
const inboxPrimaryOption = fromPage("inboxPrimaryOption");
const findSlashSpan = fromPage("findSlashSpan");
const rankCommands = fromPage("rankCommands");
const applySlashCommand = fromPage("applySlashCommand");
const findMagicWords = fromPage("findMagicWords");
const magicWordGradient = fromPage("magicWordGradient");

test("detects @mention tokens at cursor boundaries and ignores email addresses", () => {
  assert.deepEqual(findMentionSpan("Check @pr#4", 11), {
    start: 6,
    end: 11,
    query: "pr#4",
  });
  assert.deepEqual(findMentionSpan("@art", 4), {
    start: 0,
    end: 4,
    query: "art",
  });
  assert.equal(findMentionSpan("user@example.com", 16), null);
  assert.equal(findMentionSpan("Check @pr#42 now", 16), null);

  const span = findMentionSpan("Verify @pr# against spec", 11);
  assert.deepEqual(applyMentionInsertion("Verify @pr# against spec", span, "@pr#42"), {
    text: "Verify @pr#42 against spec",
    cursor: 13,
  });
});

test("builds mention candidates across PRs, worktrees, artifacts, streams and sessions", () => {
  const graph = {
    objects: [
      { id: "o1", kind: "pullRequest", label: "#42 Fix WAL race", state: "open", ciState: "failure" },
      { id: "o2", kind: "issue", label: "#7 Flaky timer", state: "open" },
    ],
    worktrees: [{ id: "wt-1", folder: "~/src/turso", path: "/u/src/turso", branch: "feat/wal", dirtyCount: 2 }],
    artifacts: [{ id: "art-1", kind: "plan", title: "WAL Handshake Spec", displayPath: "~/plans/wal.md" }],
    workstreams: [{ id: "ws-1", name: "WAL Core", sessions: ["s1"] }],
    sessions: [
      { id: "s1", harness: "omp", title: "Primary WAL", folder: "~/src/turso" },
      { id: "s2", harness: "omp", title: "Old", folder: "~/src/turso", supersededBy: "s1" },
    ],
  };
  const candidates = buildMentionCandidates(graph);
  const tokens = candidates.map((c: { token: string }) => c.token);
  assert.deepEqual(tokens, [
    "@pr#42",
    "@issue#7",
    "@worktree:wt-1",
    "@artifact:art-1",
    "@workstream:ws-1",
    "@session:s1",
  ]);
  const walHits = filterOrderless(candidates, "wal spec");
  assert.equal(walHits.length, 1);
  assert.equal(walHits[0].token, "@artifact:art-1");
});

test("computes line diffs and picks primary allow option for inbox items", () => {
  const diff = diffTransformLines("fix the bug\nkeep tests", "fix WAL race in src/wal.rs\nkeep tests");
  assert.deepEqual(diff, [
    { kind: "del", text: "fix the bug" },
    { kind: "add", text: "fix WAL race in src/wal.rs" },
    { kind: "same", text: "keep tests" },
  ]);

  const opt = inboxPrimaryOption({
    options: [
      { optionId: "deny", name: "Reject", kind: "reject_once" },
      { optionId: "allow", name: "Allow once", kind: "allow_once" },
    ],
  });
  assert.equal(opt.optionId, "allow");
});

test("a slash command is completed only while the caret is in the first word of a draft that starts with /", () => {
  assert.deepEqual(findSlashSpan("/", 1), { end: 1, query: "" });
  assert.deepEqual(findSlashSpan("/eff", 4), { end: 4, query: "eff" });
  // The query is what stands before the caret; the whole word is replaced.
  assert.deepEqual(findSlashSpan("/effort high", 3), { end: 7, query: "ef" });
  assert.equal(findSlashSpan("/effort high", 9), null, "the caret is in the arguments");
  assert.equal(findSlashSpan(" /effort", 2), null, "the draft does not start with /");
  assert.equal(findSlashSpan("please /effort", 14), null);
  assert.equal(findSlashSpan("/Users/me/notes.md", 6), null, "a path is not a command");
  assert.equal(findSlashSpan("/effort", 0), null, "the caret stands before the /");
});

test("commands are ranked exact name, exact alias, name prefix, alias prefix, keeping the session's order", () => {
  const commands = [
    { name: "model", aliases: ["models"], runs: "switchboard" },
    { name: "effort", aliases: ["thinking"], runs: "switchboard" },
    { name: "mcp", runs: "terminal" },
    { name: "memory", runs: "agent" },
    { name: "m", runs: "agent" },
    { name: "think-hard", aliases: [], runs: "agent" },
  ];
  const ranked = (query: string) =>
    rankCommands(commands, query).map((r: { command: { name: string }; alias: string | null }) =>
      r.alias ? `${r.command.name}(${r.alias})` : r.command.name,
    );
  assert.deepEqual(ranked(""), ["model", "effort", "mcp", "memory", "m", "think-hard"]);
  // The exact name beats the others that start with it, which keep their order.
  assert.deepEqual(ranked("m"), ["m", "model", "mcp", "memory"]);
  assert.deepEqual(ranked("Mo"), ["model"], "case aside");
  // An exact alias beats a name that only starts with what is typed.
  assert.deepEqual(ranked("models"), ["model(models)"]);
  assert.deepEqual(ranked("thi"), ["think-hard", "effort(thinking)"]);
  assert.deepEqual(ranked("thinking"), ["effort(thinking)"]);
  assert.deepEqual(ranked("zzz"), []);
});

test("taking a command puts its name in place of the typed word with one space after it", () => {
  assert.deepEqual(applySlashCommand("/eff", findSlashSpan("/eff", 4), "effort"), { text: "/effort ", cursor: 8 });
  // The arguments already typed stay, with the space before them.
  assert.deepEqual(applySlashCommand("/thi high", findSlashSpan("/thi high", 4), "effort"), {
    text: "/effort high",
    cursor: 8,
  });
});

test("magic words are found in prose only, with omp's boundaries, in the order they appear", () => {
  const words = [
    { word: "ultrathink", hue: [0, 330] },
    { word: "chillax", hue: [180, 235], lightness: [62, 45] },
  ];
  const found = (text: string) => findMagicWords(text, words).map((w: { word: string }) => w.word);
  assert.deepEqual(found("chillax, then ultrathink."), ["chillax", "ultrathink"]);
  assert.deepEqual(found("Ultrathink ULTRATHINK"), [], "only the exact lowercase word");
  assert.deepEqual(found("ultrathinking preultrathink"), [], "part of a longer word");
  for (const text of [
    "src/ultrathink",
    "ultrathink/x",
    "a.ultrathink",
    "ultrathink.rs",
    "mod::ultrathink",
    "ultrathink()",
    "x-ultrathink",
    "ultrathink_x",
    "\\ultrathink",
  ]) {
    assert.deepEqual(found(text), [], `${text} is a name, not prose`);
  }
  // A sentence may end on the word, and brackets and quotes stand outside it.
  assert.deepEqual(found("go. ultrathink. (ultrathink) \"chillax\""), ["ultrathink", "chillax"]);
  assert.deepEqual(found("¿ultrathink?"), ["ultrathink"]);
});

test("magic words in fenced code blocks and inline code spans do not count", () => {
  const words = [{ word: "ultrathink", hue: [0, 330] }];
  const found = (text: string) => findMagicWords(text, words).map((w: { word: string }) => w.word);
  assert.deepEqual(found("run `ultrathink` here"), []);
  assert.deepEqual(found("run ``a ` ultrathink`` here"), []);
  assert.deepEqual(found("```\nultrathink\n```"), []);
  assert.deepEqual(found("~~~~ text\nultrathink\n~~~\nstill code\n~~~~\n"), []);
  // A fence that is never closed runs to the end.
  assert.deepEqual(found("```sh\nultrathink"), []);
  // A backtick run with no closing run of its length is text.
  assert.deepEqual(found("a ` ultrathink"), ["ultrathink"]);
  assert.deepEqual(found("```\ncode\n```\nnow ultrathink"), ["ultrathink"]);
  // A backtick fence's info string holds no backtick, so this line is inline code.
  assert.deepEqual(found("```x`ultrathink` ultrathink"), ["ultrathink"]);
});

test("a magic word is drawn over its hue range, at omp's default lightness when it names none", () => {
  assert.equal(
    magicWordGradient({ word: "jevify", hue: [300, 420] }),
    "linear-gradient(90deg, hsl(300 90% 62%), hsl(330 90% 62%), hsl(0 90% 62%), hsl(30 90% 62%), hsl(60 90% 62%))",
  );
  assert.equal(
    magicWordGradient({ word: "chillax", hue: [180, 236], lightness: [62, 46] }),
    "linear-gradient(90deg, hsl(180 90% 62%), hsl(194 90% 58%), hsl(208 90% 54%), hsl(222 90% 50%), hsl(236 90% 46%))",
  );
});

test("duplicate PR numbers across repos disambiguate to @object:<id>, mid-token mention replaces whole word, and multi-line code spans mask magic words", () => {
  const graph = {
    objects: [
      { id: "o-alpha", kind: "pullRequest", repository: "acme/alpha", label: "#42 Alpha fix", state: "open" },
      { id: "o-beta", kind: "pullRequest", repository: "acme/beta", label: "#42 Beta fix", state: "open" },
      { id: "o-slack", kind: "slackThread", label: "Deploy thread", state: "open" },
    ],
  };
  const candidates = buildMentionCandidates(graph);
  assert.deepEqual(
    candidates.map((c: { token: string; badge: string }) => [c.token, c.badge]),
    [
      ["@object:o-alpha", "PR"],
      ["@object:o-beta", "PR"],
      ["@object:o-slack", "Slack"],
    ],
  );
  // Cursor in the middle of `@pr#42` captures the whole token so replacement does not leave a suffix.
  const mid = findMentionSpan("Check @pr#42 soon", 9);
  assert.deepEqual(mid, { start: 6, end: 12, query: "pr" });
  assert.deepEqual(applyMentionInsertion("Check @pr#42\nnext", mid, "@object:o-alpha"), {
    text: "Check @object:o-alpha \nnext",
    cursor: 22,
  });
  // Multi-line inline code span hides magic words inside it, while unclosed backticks stop at blank lines.
  const words = [{ word: "ultrathink", hue: [0, 330] }];
  assert.deepEqual(findMagicWords("run `foo\nultrathink` here", words), []);
  assert.equal(findMagicWords("broken `span\n\nnow ultrathink", words).length, 1);
});

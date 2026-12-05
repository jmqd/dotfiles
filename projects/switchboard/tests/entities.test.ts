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

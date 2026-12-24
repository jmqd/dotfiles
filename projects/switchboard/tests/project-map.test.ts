import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import vm from "node:vm";

// Loaded as the page loads it: a classic script whose functions become
// globals.
const page = vm.createContext({});
vm.runInContext(readFileSync(new URL("../web/project-map.js", import.meta.url), "utf8"), page, {
  filename: "project-map.js",
});

const step = (state: string, text = state) => ({ state, text });

test("the details open on the current step, then the next, then the last", () => {
  const focus = page.questFocus;
  assert.equal(focus([step("done"), step("now"), step("now"), step("ahead")]), 1);
  assert.equal(focus([step("done"), step("ahead"), step("ahead")]), 1);
  assert.equal(focus([step("done"), step("unknown"), step("done")]), 1);
  assert.equal(focus([step("done"), step("done")]), 1);
});

test("a project with several pull requests and no plan asks for one", () => {
  const needs = page.questNeedsPlan;
  assert.match(needs({ prs: ["a", "b"], questMap: { source: "pullRequests", steps: [] } }), /^2 /);
  assert.match(needs({ prs: ["a"], mergedPrs: ["b"] }), /^2 /);
  assert.equal(needs({ prs: ["a"] }), null);
  assert.equal(needs({ prs: ["a", "b"], questMap: { source: "plan", steps: [] } }), null);
  assert.equal(needs({ prs: ["a", "b"], questMap: { source: "unreadable" } }), null);
});

test("the request for a plan names the project, its pull requests and the private directory", () => {
  const prompt = page.questPlanPrompt(
    { name: "WAL locks", summary: "Fixes the lock." },
    [{ url: "https://github.com/acme/turso/pull/9" }, { label: "#10 No address" }],
    "/state/plans",
  );
  for (const part of ["project-plan", "WAL locks", "Fixes the lock.", "/pull/9", "#10 No address", "/state/plans"]) {
    assert.ok(prompt.includes(part), `${part} in ${prompt}`);
  }
  assert.doesNotMatch(page.questPlanPrompt({ name: "Bare" }, [], ""), /undefined|null|false/);
});

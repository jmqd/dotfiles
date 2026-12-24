// Writes the world the UI smoke test serves: omp session files, the GitHub
// answers, and stand-ins for every program the daemon runs, so a page drawn
// from it looks the same on every machine and never touches the network.
//
// Usage: node fixture.mjs <empty directory>
//
// The layout follows the World fixture in tests/cli.rs.

import { chmodSync, mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const REPO = "acme/widgets";

/** The session every view opens: it waits on the user and has long runs of tool calls. */
export const OPENED = "lease-held";

/** Sessions omp reports as open; the rest are history. */
const HELD = [OPENED, "rail-rework", "rail-followup", "ci-flakes", "flake-bump"];

/** The plan of the lease project, before and after the commit that finished its second step. */
const plan = (steps) => `# Lease lock recovery

## Goal

A session stays on the page when its worktree moves.

## Quest map

${steps}`;
const PLAN_BEFORE = plan(`- [x] Agree on what a moved session is
- [/] Reproduce the lost lease in a test
- [ ] Look the lease up by session, not by path (#12)
`);
const PLAN_AFTER = plan(`- [x] Agree on what a moved session is
- [x] Reproduce the lost lease in a test
- [/] Look the lease up by session, not by path (#12)
  - Done when: \`lease::moved_session_is_held\` passes on the merge queue.
  - Checked by: \`cargo test lease\`
  - Waits on: an answer about \`Unknown\` liveness.
- [/] Keep the rail readable while sessions move (#13)
- [ ] Clear the stale fixtures
- [ ] Ship it to every machine
`);
const FINISHED = "4f1c0de9a7b35d2e8c6f0a1b2c3d4e5f60718293";

/** Worktree folders under proj/, each on a branch named after it. */
const WORKTREES = ["widgets", "widgets-lease", "widgets-rail", "widgets-ci"];

let clock = Date.parse("2026-12-01T09:00:00.000Z");
const at = () => {
  clock += 7_000;
  return new Date(clock).toISOString();
};

const user = (id, text) => ({ type: "message", id, timestamp: at(), message: { role: "user", content: text } });

const says = (id, text) => ({
  type: "message",
  id,
  timestamp: at(),
  message: { role: "assistant", stopReason: "stop", content: [{ type: "text", text }] },
});

const calls = (id, call, tool, args) => ({
  type: "message",
  id,
  timestamp: at(),
  message: { role: "assistant", stopReason: "toolUse", content: [{ type: "toolCall", id: call, name: tool, arguments: args }] },
});

const result = (id, call, tool, text) => ({
  type: "message",
  id,
  timestamp: at(),
  message: { role: "toolResult", toolCallId: call, toolName: tool, isError: false, content: [{ type: "text", text }] },
});

/** A tool call and its result. */
function ran(n, tool, args, text) {
  return [calls(`a${n}`, `c${n}`, tool, args), result(`r${n}`, `c${n}`, tool, text)];
}

const pull = (n) => `https://github.com/${REPO}/pull/${n}`;

function leaseHeld() {
  const reads = ["src/discover.rs", "src/engine.rs", "src/lease.rs", "src/store.rs", "src/harness.rs", "src/worktree.rs"];
  const tests = [
    "test lease::moved_session_is_held ... FAILED\nthread panicked: left: NotLive, right: Live",
    "test lease::moved_session_is_held ... FAILED\nthread panicked: lease file not found",
    "test lease::moved_session_is_held ... FAILED\nthread panicked: owner pid mismatch",
    "test result: ok. 41 passed; 0 failed",
  ];
  let n = 0;
  return [
    user(
      "u1",
      "Sessions moved to another worktree lose their lease and drop off the page. " +
        `Find out why and fix it. Context: https://github.com/${REPO}/issues/7 and the runbook at https://docs.acme.dev/runbooks/leases`,
    ),
    says("s1", "I'll trace how the lease probe resolves a session file after a move, then reproduce it in a test."),
    ...reads.flatMap((path) => ran(++n, "read", { path }, `// ${path}\nfn probe() {}\n`)),
    ...["lease", "held", "moved"].flatMap((word) =>
      ran(++n, "grep", { pattern: word, path: "src" }, `src/discover.rs:286: ${word}\nsrc/engine.rs:2836: ${word}`),
    ),
    ...tests.flatMap((out) => [
      ...ran(++n, "edit", { path: "src/discover.rs" }, "Applied 1 edit."),
      ...ran(++n, "bash", { command: "cargo test lease::moved_session_is_held" }, out),
    ]),
    ...ran(++n, "bash", { command: "gh pr create --fill" }, `${pull(12)}\n`),
    says("s2", "The PR is up. CI failed on an unrelated job; I want to clear the stale fixtures before rerunning it."),
    calls("a99", "c99", "bash", { command: "rm -rf target/lease-fixtures && cargo test" }),
    { type: "custom", id: "x1", customType: "tool_approval_requested", data: { toolCallId: "c99", toolName: "bash" } },
  ];
}

function railRework() {
  return [
    user("u1", "Rework the rail rows so long titles and CI badges never wrap into the composer."),
    ...ran(1, "read", { path: "web/style.css" }, ".rail-item { display: block; }"),
    ...ran(2, "bash", { command: "gh pr create --draft --fill" }, `${pull(13)}\n`),
    calls("a3", "c3", "bash", { command: "node --test tests/app.test.ts" }),
  ];
}

function railFollowup() {
  return [
    user("u1", `Review ${pull(14)} and say whether the hover card placement is right.`),
    ...ran(1, "bash", { command: "gh pr view 14" }, `url:\t${pull(14)}\nstate:\tOPEN`),
    says(
      "s1",
      "The placement is right: the card keeps beside its trigger and moves above the composer when it would cover it.\n\n" +
        "- Leader menu: centred at the bottom.\n- Notices: hang under the top bar.",
    ),
  ];
}

function ciFlakes() {
  return [
    user("u1", "The integration suite flakes on the merge queue about once a day. Decide what to do about it."),
    ...ran(1, "bash", { command: "gh run list --limit 20" }, "completed\tfailure\tintegration\tmerge_group"),
    calls("a2", "c2", "ask", {
      questions: [
        {
          id: "flaky",
          question: "Quarantine the flaky tests, or retry them automatically on the merge queue?",
          options: [{ label: "Quarantine" }, { label: "Retry twice" }],
        },
      ],
    }),
  ];
}

function flakeBump() {
  return [user("u1", "Bump the flake inputs."), ...ran(1, "bash", { command: "nix flake update" }, "• Updated input 'nixpkgs'"), says("s1", "Done.")];
}

function tidyChangelog() {
  return [user("u1", "Tidy the changelog."), says("s1", "Tidied.")];
}

/** [id, title, worktree folder, entries]; the two rail sessions share a worktree. */
const SESSIONS = [
  [
    "ci-flakes",
    "CI: Decide whether flaky integration tests are quarantined or retried automatically on the merge queue",
    "widgets-ci",
    ciFlakes(),
  ],
  [
    "rail-rework",
    "UI: Rework the workspace rail so long session titles, PR chips, CI badges and overlap warnings stay readable at narrow widths",
    "widgets-rail",
    railRework(),
  ],
  [
    "rail-followup",
    "UI: Follow up on the rail rework with hover card placement, leader menu position and notices hanging under the top bar",
    "widgets-rail",
    railFollowup(),
  ],
  ["flake-bump", "Bump the flake inputs", "widgets", flakeBump()],
  ["tidy-changelog", "Tidy the changelog", "widgets", tidyChangelog()],
  // Written last so its timestamp is newest and `lease-held` sorts as s1.
  [OPENED, "LEASE: Keep moved sessions held by their owner", "widgets-lease", leaseHeld()],
];

function checks(state, failing) {
  return {
    nodes: [
      {
        commit: {
          statusCheckRollup: {
            state,
            contexts: {
              nodes: [
                { __typename: "CheckRun", name: "build", conclusion: "SUCCESS", status: "COMPLETED", detailsUrl: `https://github.com/${REPO}/actions/runs/1` },
                ...failing.map((name, i) => ({
                  __typename: "CheckRun",
                  name,
                  conclusion: "FAILURE",
                  status: "COMPLETED",
                  detailsUrl: `https://github.com/${REPO}/actions/runs/${i + 2}`,
                })),
              ],
            },
          },
        },
      },
    ],
  };
}

function thread(n, path, line, body) {
  return {
    isResolved: false,
    isOutdated: false,
    comments: { nodes: [{ url: `${pull(n)}#discussion_r${line}`, path, line, bodyText: body, author: { login: "reviewer" } }] },
  };
}

function pr(repo, n, title, { draft = false, ci, review = null, branch, base = "main", body = "", threads = [], failing = [] }) {
  return {
    __typename: "PullRequest",
    number: n,
    title,
    bodyText: body,
    prState: "OPEN",
    isDraft: draft,
    url: `https://github.com/${repo}/pull/${n}`,
    createdAt: "2026-12-01T09:00:00Z",
    updatedAt: "2026-12-01T12:00:00Z",
    headRefName: branch,
    baseRefName: base,
    reviewDecision: review,
    mergeStateStatus: ci === "FAILURE" ? "BLOCKED" : "CLEAN",
    repository: { nameWithOwner: repo },
    author: { login: "jmq" },
    closingIssuesReferences: { nodes: n === 12 ? [{ number: 7, repository: { nameWithOwner: repo } }] : [] },
    reviewThreads: { totalCount: threads.length, nodes: threads },
    commits: checks(ci, failing),
  };
}

function github() {
  const t12 = pr(REPO, 12, "Keep moved sessions held by their owner when the lease file follows them to a new worktree", {
    ci: "FAILURE",
    review: "CHANGES_REQUESTED",
    branch: "widgets-lease",
    body: "Resolves the race window where moving a git worktree causes `src/discover.rs` to observe ENOENT on the old owner sidecar and drop a live session from the dashboard. Updates `src/engine.rs` to keep Unknown liveness distinct from Live and adds lease recovery fixtures covering rename timing.",
    failing: ["integration (merge_group)", "clippy"],
    threads: [
      thread(12, "src/discover.rs", 291, "This still races the rename; take the lease after the move."),
      thread(12, "src/engine.rs", 2836, "Unknown should not count as live here."),
    ],
  });
  const t13 = pr(REPO, 13, "Rework the workspace rail rows for narrow widths", { draft: true, ci: "PENDING", branch: "widgets-rail", base: "widgets-lease" });
  const t14 = pr(REPO, 14, "Place the hover card above the composer", { ci: "SUCCESS", review: "APPROVED", branch: "widgets-rail-cards" });
  const review = [
    pr("acme/gadgets", 21, "Stream gadget telemetry over a single multiplexed connection instead of one socket per gadget", {
      ci: "FAILURE",
      review: "REVIEW_REQUIRED",
      branch: "telemetry-mux",
      failing: ["e2e (macos-14)"],
    }),
    pr(REPO, 22, "Document the release checklist", { ci: "SUCCESS", review: "REVIEW_REQUIRED", branch: "release-docs" }),
  ];
  const issue = {
    __typename: "Issue",
    number: 7,
    title: "Sessions moved between worktrees drop off the page",
    issueState: "OPEN",
    url: `https://github.com/${REPO}/issues/7`,
    createdAt: "2026-11-28T10:00:00Z",
    updatedAt: "2026-12-01T08:00:00Z",
    author: { login: "jmq" },
  };
  return {
    data: {
      r0: { t7: issue, t12, t13, t14 },
      authored: { nodes: [t12, t13, t14] },
      reviewRequested: { nodes: review },
    },
  };
}

function program(root, name, body) {
  const path = join(root, "bin", name);
  writeFileSync(path, `#!/bin/sh\n${body}`);
  chmodSync(path, 0o755);
}

function gitStub(root) {
  const proj = join(root, "proj");
  const list = WORKTREES.map((w) => `worktree ${join(proj, w)}\\nHEAD 0123456789abcdef0123456789abcdef01234567\\nbranch refs/heads/${w}\\n\\n`).join("");
  // Each folder is a worktree of acme/widgets on the branch of its name; the
  // lease worktree has two files changed and is two commits ahead.
  return `[ "$1" = -C ] || exit 1
dir=$2
shift 2
case "$*" in
"rev-parse --show-toplevel") printf '%s\\n' "$dir" ;;
"rev-parse --path-format=absolute"*) printf '%s\\n' "\${dir%/plans}" '${join(proj, "widgets/.git")}' ${FINISHED} ;;
"log -1 "*) printf '${FINISHED}\\n' ;;
*" log --follow "*) exec cat '${join(root, "plan.log")}' ;;
"diff-tree "*) printf 'plans/lease.md\\0src/discover.rs\\0' ;;
"remote get-url origin") printf 'git@github.com:Acme/Widgets.git\\n' ;;
"rev-parse --abbrev-ref HEAD") printf '%s\\n' "\${dir##*/}" ;;
"worktree list --porcelain") printf '${list}' ;;
"--no-optional-locks status"*)
  printf '# branch.oid 0123456789abcdef\\0# branch.head %s\\0' "\${dir##*/}"
  case "$dir" in
  *-lease) printf '%s\\0' '# branch.ab +2 -0' \\
    '1 .M N... 100644 100644 100644 0123 4567 src/discover.rs' \\
    '1 .M N... 100644 100644 100644 0123 4567 tests/cli.rs' ;;
  esac ;;
*) exit 1 ;;
esac
`;
}

function writeSession(root, [id, title, worktree, entries]) {
  const header = { type: "session", version: 3, id, timestamp: "2026-12-01T09:00:00.000Z", cwd: join(root, "proj", worktree) };
  // omp chains each entry to the one before it; the page reads the
  // conversation back from its last entry.
  const chained = entries.map((entry, i) => ({ ...entry, parentId: i === 0 ? null : entries[i - 1].id }));
  const lines = [{ type: "title", v: 1, title, source: "auto", pad: "    " }, header, ...chained];
  const file = join(root, "agent", "sessions", "-widgets", `2026-12-01T09-00-00-000Z_${id}.jsonl`);
  writeFileSync(file, lines.map((line) => JSON.stringify(line)).join("\n") + "\n");
}

function modelReplies() {
  return {
    "project-compile": {
      projects: [
        {
          title: "Lease Lock Recovery",
          summary: "Fixes worktree move lease races so moved sessions stay held. PR #12 is open with failing CI, PR #13 stacks on it, and session s1 is waiting for approval.",
          status: "needsYou",
          nextStep: "Approve command in lease session and fix PR #12 CI",
          sessions: ["s1", "s3"],
          prs: ["p1", "p2"],
        },
        {
          title: "Workspace Rail & Overlays",
          summary: "Follow-up on hover card positioning with approved PR #14.",
          status: "readyToShip",
          nextStep: "Merge approved PR #14",
          sessions: ["s4"],
          prs: ["p3"],
        },
        {
          title: "Merge Queue CI Flakes",
          summary: "Deciding whether to quarantine or retry flaky integration tests.",
          status: "needsYou",
          nextStep: "Answer quarantine vs retry question",
          sessions: ["s2"],
          prs: [],
        },
        {
          title: "Flake Input Bump",
          summary: "Updated nixpkgs flake input cleanly.",
          status: "likelyDone",
          nextStep: "Close finished session",
          sessions: ["s5"],
          prs: [],
        },
      ],
    },
    "project-dashboard": {
      overview:
        "Fixes a race condition where moving a git worktree causes Switchboard's lease probe to lose track of live sessions.\n\nPR #12 updates `src/discover.rs` and `src/engine.rs` to re-probe owner sidecars after a rename; session `lease-held` is paused on a bash approval to rerun tests.",
      nextAction: "Approve the pending test rerun in the lease session and fix the two failing CI checks on PR #12.",
      statusPoints: [
        "PR #12 open on `widgets-lease` with 2 unresolved review threads and failing CI (`clippy`, `integration`)",
        "Session `lease-held` waiting on tool approval with 2 dirty files and 2 commits ahead",
      ],
      risksOrMissed: [
        "Reviewer flagged that `Unknown` liveness should not count as live in `src/engine.rs:2836`",
      ],
    },
    "project-diagram-plan": {
      complexity: "high",
      rationale: "Architecture maps the daemon modules & PRs, sequence pinpoints the rename race window, and state tracks lease recovery.",
      diagrams: [
        {
          kind: "architecture",
          title: "Lease Discovery Boundaries",
          question: "Which modules, worktree files, and PRs participate in lease recovery?",
          direction: "LR",
          focus: "discover probe, engine liveness, PR #12, issue #7, and active session",
          entities: ["s1", "p1", "o1"],
        },
        {
          kind: "sequence",
          title: "Worktree Rename Race",
          question: "Why did moving a worktree drop a live session before PR #12?",
          focus: "worktree rename vs lease probe vs owner sidecar",
          entities: ["s1", "p1"],
        },
        {
          kind: "state",
          title: "Session Lease Lifecycle",
          question: "How does a session recover from a moved worktree without falsely counting Unknown as live?",
          focus: "held, rename race, re-probe, lost, and closed states",
          entities: ["s1"],
        },
      ],
    },
    "project-diagram-architecture": {
      title: "Lease Discovery Boundaries",
      caption: "PR #12 patches discover.rs & engine.rs to resolve moved worktree sidecars",
      spec: {
        kind: "architecture",
        direction: "LR",
        groups: [
          { id: "g-work", label: "Worktree & Tracking", tone: "neutral", members: ["issue7", "sess1"] },
          { id: "g-daemon", label: "Switchboard Daemon", tone: "changed", members: ["discover", "engine", "store"] },
          { id: "g-ship", label: "Delivery", tone: "warn", members: ["pr12"] },
        ],
        nodes: [
          { id: "issue7", label: "Issue #7 Report", subtitle: "Moved sessions drop", kind: "event", status: "warn", note: "Original bug report for worktree moves", entity: "o1" },
          { id: "sess1", label: "Lease Session", subtitle: "widgets-lease · waiting", kind: "session", status: "active", note: "Paused on bash tool approval for lease fixtures", entity: "s1" },
          { id: "discover", label: "Lease Probe", subtitle: "src/discover.rs", kind: "module", status: "changed", note: "Acquires lease sidecar check after rename completes" },
          { id: "engine", label: "Liveness Engine", subtitle: "src/engine.rs", kind: "service", status: "changed", note: "Keeps Unknown distinct from Live per review comment" },
          { id: "store", label: "Turso Store", subtitle: "switchboard.db", kind: "store", status: "neutral", note: "Persists session facts and cached model replies" },
          { id: "pr12", label: "PR #12 Fix Lease", subtitle: "CI failing · 2 threads", kind: "pr", status: "bad", note: "Failing clippy and integration (merge_group)", entity: "p1" },
        ],
        edges: [
          { from: "issue7", to: "sess1", label: "reproduces", style: "dashed", tone: "warn" },
          { from: "sess1", to: "discover", label: "edits", style: "solid", tone: "accent" },
          { from: "discover", to: "engine", label: "liveness state", style: "emphasis", tone: "accent" },
          { from: "engine", to: "store", label: "snapshots", style: "solid", tone: "neutral" },
          { from: "engine", to: "pr12", label: "ships in", style: "solid", tone: "bad" },
        ],
      },
    },
    "project-diagram-sequence": {
      title: "Worktree Rename Race",
      caption: "Re-probing after rename closes the ENOENT race window",
      spec: {
        kind: "sequence",
        participants: [
          { id: "wt", label: "Worktree", subtitle: "widgets-lease", kind: "file", status: "active", entity: "s1" },
          { id: "probe", label: "Lease Probe", subtitle: "src/discover.rs", kind: "module", status: "changed" },
          { id: "omp", label: "omp Lease", subtitle: "session-owners", kind: "external", status: "neutral" },
          { id: "eng", label: "Engine", subtitle: "src/engine.rs", kind: "service", status: "changed", entity: "p1" },
        ],
        steps: [
          { from: "wt", to: "wt", label: "rename worktree directory", kind: "self", tone: "warn", note: "Directory moves while session keeps PID" },
          { from: "probe", to: "wt", label: "read sidecar at old path", kind: "sync", tone: "bad", note: "Old path raced rename" },
          { from: "wt", to: "probe", label: "ENOENT", kind: "reply", tone: "bad" },
          { from: "probe", to: "omp", label: "query live lease by session id", kind: "sync", tone: "accent", note: "PR #12 resolves by canonical session ID" },
          { from: "omp", to: "probe", label: "held (owner pid alive)", kind: "reply", tone: "ok" },
          { from: "probe", to: "eng", label: "report Live on new path", kind: "async", tone: "ok" },
        ],
        phases: [
          { label: "Race window (pre-fix)", fromStep: 1, toStep: 3, kind: "critical" },
          { label: "PR #12 recovery", fromStep: 4, toStep: 6, kind: "alt" },
        ],
        notes: [
          { over: ["probe", "omp"], afterStep: 3, text: "Take the lease check after rename resolves to avoid dropping live sessions", tone: "warn" },
        ],
      },
    },
    "project-diagram-state": {
      title: "Session Lease Lifecycle",
      caption: "Explicit Unknown state prevents misclassifying probe failures as live",
      spec: {
        kind: "state",
        states: [
          { id: "held", label: "Live (Held)", subtitle: "owner pid verified", kind: "initial", status: "ok", entity: "s1" },
          { id: "moved", label: "Re-probing", subtitle: "path changed", kind: "normal", status: "active", note: "Queries omp lease by session id" },
          { id: "unknown", label: "Unknown", subtitle: "probe failed", kind: "error", status: "warn", note: "Never promoted to Live" },
          { id: "closed", label: "Not Live", subtitle: "lease released", kind: "terminal", status: "done" },
        ],
        transitions: [
          { from: "held", to: "held", label: "heartbeat", style: "normal" },
          { from: "held", to: "moved", label: "worktree moved", style: "normal" },
          { from: "moved", to: "held", label: "lease found", style: "recovery" },
          { from: "moved", to: "unknown", label: "probe error", style: "error" },
          { from: "unknown", to: "held", label: "next poll ok", style: "recovery" },
          { from: "held", to: "closed", label: "session exit", style: "normal" },
        ],
      },
    },
  };
}

export function writeWorld(root) {
  for (const dir of ["agent/sessions/-widgets", "archive", "home", "bin", ...WORKTREES.map((w) => `proj/${w}`)]) {
    mkdirSync(join(root, dir), { recursive: true });
  }
  for (const session of SESSIONS) writeSession(root, session);
  mkdirSync(join(root, "proj/widgets-lease/plans"));
  writeFileSync(join(root, "proj/widgets-lease/plans/lease.md"), PLAN_AFTER);
  // What git prints for a commit that changed the plan, with the whole file as context.
  const lines = (mark, text) => text.replace(/^/gm, mark).slice(0, -1);
  writeFileSync(
    join(root, "plan.log"),
    `\0${FINISHED}\n\ndiff --git a/plans/lease.md b/plans/lease.md\n--- a/plans/lease.md\n+++ b/plans/lease.md\n@@ -1 +1 @@\n${lines("-", PLAN_BEFORE)}${lines("+", PLAN_AFTER)}`,
  );
  writeFileSync(join(root, "lease.json"), JSON.stringify({ held: HELD, unknown: [] }));
  writeFileSync(join(root, "gh.json"), JSON.stringify(github()));
  const replies = modelReplies();
  for (const [task, payload] of Object.entries(replies)) {
    writeFileSync(join(root, `model-${task}.json`), JSON.stringify(payload));
  }
  const ompCases = Object.keys(replies)
    .map((task) => `*'Task: ${task}'*) exec cat '${join(root, `model-${task}.json`)}' ;;`)
    .join("\n");
  program(
    root,
    "omp",
    `case "$*" in\n*lease*) exec cat '${join(root, "lease.json")}' ;;\nesac\nprompt=$(cat)\ncase "$prompt" in\n${ompCases}\n*) printf '{}\\n' ;;\nesac\n`,
  );
  program(root, "gh", `case "$*" in\n*graphql*) exec cat '${join(root, "gh.json")}' ;;\nesac\nexit 1\n`);
  program(root, "git", gitStub(root));
  // Everything else the daemon may run fails, so the page shows what it
  // shows when a program is missing; opening a link reports an error.
  program(root, "fail", "exit 1\n");
}

if (import.meta.main) {
  const root = process.argv[2];
  if (!root) {
    console.error("usage: node fixture.mjs <empty directory>");
    process.exit(2);
  }
  writeWorld(root);
}

// Draws a project's quest map: the steps of its plan, with finished steps
// greyed out, the current ones bold, and the rest in order.
//
// A map is `project.questMap`. Its `source` is `plan` (with `path`,
// `displayPath`, `root` and `steps`), `unreadable` (with `path`,
// `displayPath`, `root`, `line` and `why`) or `pullRequests` (with `steps`),
// and it is absent when a project has neither a plan nor a pull request. A
// step is `{state, text, backing, doneWhen, checkedBy, waitsOn, notes}`: its
// `state` is `done`, `now`, `ahead` or `unknown`, and a done step of a plan
// has a `backing`, `{label, why, url}`, whose `label` is `marked`, `landed`,
// `broken` or `unknown`.
//
// The functions down to `renderQuestMap` touch no page, so
// tests/project-map.test.ts runs them under Node.

/** Above this many steps the map reads down the page and not across. */
const QUEST_ACROSS_MAX = 8;

const QUEST_BACKING = {
  marked: { text: "Marked done", tone: "neutral" },
  landed: { text: "Landed", tone: "ok" },
  broken: { text: "Not backed", tone: "bad" },
  unknown: { text: "Not confirmed", tone: "warn" },
};

const QUEST_STATE_WORDS = {
  done: "Done",
  now: "You are here",
  ahead: "Ahead",
  unknown: "Not reported",
};

/** How far along the steps are, in words: `3 of 7`. */
function questProgress(steps) {
  return `${steps.filter((step) => step.state === "done").length} of ${steps.length}`;
}

/**
 * The step whose details show first: the current one, else the next one,
 * else the last.
 */
function questFocus(steps) {
  for (const state of ["now", "ahead", "unknown"]) {
    const index = steps.findIndex((step) => step.state === state);
    if (index >= 0) return index;
  }
  return steps.length - 1;
}

/** What is known of a step beyond its text, as `[label, Markdown]` pairs. */
function questDetails(step) {
  return [
    ["Done when", step.doneWhen],
    ["Checked by", step.checkedBy],
    ["Waits on", step.waitsOn],
    ...(step.notes ?? []).map((note) => [null, note]),
  ].filter(([, text]) => text);
}

/**
 * Why a project without a plan should have one, or null when its pull
 * request says enough.
 */
function questNeedsPlan(project) {
  if (project.questMap?.source === "plan" || project.questMap?.source === "unreadable") return null;
  const prs = (project.prs?.length ?? 0) + (project.mergedPrs?.length ?? 0);
  return prs > 1 ? `${prs} pull requests and no plan to order them.` : null;
}

/** The first message of a session that writes the project's plan. */
function questPlanPrompt(project, prs, plansDir) {
  return [
    `Use the project-plan skill to write a plan for “${project.name}”.`,
    project.summary,
    prs.length > 0 && `Pull requests:\n${prs.map((pr) => `- ${pr.url ?? pr.label}`).join("\n")}`,
    plansDir && `If this repository is not mine, write the plan in ${plansDir}.`,
  ]
    .filter(Boolean)
    .join("\n\n");
}

/** The step chosen on each project's map, by project id, until its map changes. */
const questChosen = new Map();

function questStepDetail(step) {
  const backing = step.backing ? QUEST_BACKING[step.backing.label] : null;
  const details = questDetails(step);
  return [
    el(
      "div",
      { class: "quest-detail-head" },
      el("strong", {}, mdInlineNodes(parseInline(step.text))),
      backing
        ? el("span", { class: `quest-backing tone-${backing.tone}` }, backing.text)
        : el("span", { class: "quest-backing tone-neutral" }, QUEST_STATE_WORDS[step.state]),
    ),
    step.backing &&
      el(
        "p",
        { class: "muted" },
        step.backing.url
          ? el("a", { href: step.backing.url, target: "_blank", rel: "noreferrer" }, step.backing.why)
          : step.backing.why,
      ),
    details.length > 0 &&
      el(
        "dl",
        { class: "quest-facts" },
        details.map(([label, text]) =>
          el(
            "div",
            {},
            el("dt", {}, label ?? "Note"),
            el("dd", {}, mdInlineNodes(parseInline(text))),
          ),
        ),
      ),
  ];
}

/** The steps as a row of buttons, and the details of the chosen one below. */
function questTrack(project, steps) {
  const signature = JSON.stringify(steps);
  const held = questChosen.get(project.id);
  const first = held?.signature === signature ? held.index : questFocus(steps);
  const detail = el("div", { class: "quest-detail", "aria-live": "polite" });
  const buttons = steps.map((step, index) =>
    el(
      "button",
      {
        type: "button",
        class: `quest-step is-${step.state}`,
        "aria-current": step.state === "now" ? "step" : null,
        "data-quest-step": String(index),
        onclick: () => choose(index),
      },
      el("span", { class: "quest-node", "aria-hidden": "true" }, step.state === "done" ? "✓" : ""),
      el("span", { class: "quest-text" }, mdInlineNodes(parseInline(step.text))),
      el(
        "span",
        { class: "quest-word" },
        step.backing ? QUEST_BACKING[step.backing.label].text : QUEST_STATE_WORDS[step.state],
      ),
    ),
  );
  const choose = (index) => {
    questChosen.set(project.id, { signature, index });
    buttons.forEach((button, at) => {
      button.setAttribute("aria-pressed", at === index ? "true" : "false");
    });
    fill(detail, questStepDetail(steps[index]));
  };
  choose(first);
  return [
    el(
      "ol",
      { class: `quest-track${steps.length > QUEST_ACROSS_MAX ? " is-long" : ""}` },
      buttons.map((button) => el("li", {}, button)),
    ),
    detail,
  ];
}

/**
 * The quest map section of a project's page. `artifacts` finds the plan file
 * among the documents Switchboard can open, and `onPlan` starts a session
 * that writes a plan.
 */
function renderQuestMap(project, { artifacts, onPlan }) {
  const map = project.questMap ?? null;
  const needsPlan = questNeedsPlan(project);
  const planned = map?.source === "plan" || map?.source === "unreadable";
  const artifact = planned ? artifacts.find((art) => art.path === map.path) : null;
  let body;
  if (map?.steps) {
    body = questTrack(project, map.steps);
  } else if (map) {
    body = el(
      "p",
      { class: "quest-unreadable", role: "alert" },
      `The quest map cannot be read. Line ${map.line}: `,
      mdInlineNodes(parseInline(map.why)),
      ".",
    );
  } else {
    body = el("p", { class: "muted" }, "No plan and no pull request yet.");
  }
  return el(
    "section",
    { class: "quest-map", "aria-label": "Quest map" },
    el(
      "div",
      { class: "quest-head" },
      el("h3", {}, "Quest map"),
      map?.steps && el("span", { class: "quest-count" }, questProgress(map.steps)),
      planned &&
        (artifact
          ? el(
              "button",
              {
                type: "button",
                class: "chip",
                "data-entity": `artifact:${artifact.id}`,
                onclick: () => openTarget({ type: "artifact", id: artifact.id, scope: "live" }),
              },
              el("span", { class: "label mono" }, map.displayPath),
            )
          : el("span", { class: "mono muted quest-path" }, map.displayPath)),
      map?.source === "pullRequests" &&
        el("span", { class: "muted" }, needsPlan ?? "Read from its pull request."),
      !planned &&
        el(
          "button",
          {
            type: "button",
            class: `btn quest-plan${needsPlan ? " primary" : ""}`,
            title: "Start a session that writes a plan for this project",
            onclick: onPlan,
          },
          "Plan this",
        ),
    ),
    body,
  );
}

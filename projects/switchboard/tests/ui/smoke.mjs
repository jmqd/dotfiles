// Drives the switchboard page in Chromium at three window sizes and checks
// its layout with the geometry the browser measured: the fake DOM of the
// unit tests cannot see overlaps, cut-off text or a page that scrolls.
//
// Usage: node smoke.mjs --url-file <file holding the login URL> --out <dir>
//
// Expects a daemon serving the world fixture.mjs writes. Prints one line per
// assertion and exits 1 when any failed. Screenshots land in --out.

import { mkdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { parseArgs } from "node:util";
import { chromium } from "playwright";
import { OPENED } from "./fixture.mjs";

const SIZES = [
  { width: 1365, height: 768 },
  { width: 1024, height: 700 },
  { width: 800, height: 900 },
];
/** From this width on, the session title has room to show whole. */
const TITLE_WIDTH = 1024;
const DOCS_LINK = 'button.inline-link[title="Open https://docs.acme.dev/runbooks/leases"]';
const SEND = "#slot-0 .composer button[type=submit]";
const TIMEOUT = 15_000;

const { values: args } = parseArgs({ options: { "url-file": { type: "string" }, out: { type: "string" } } });
if (!args["url-file"] || !args.out) {
  console.error("usage: node smoke.mjs --url-file <file> --out <dir>");
  process.exit(2);
}
const loginUrl = readFileSync(args["url-file"], "utf8").trim();
const origin = new URL(loginUrl).origin;
mkdirSync(args.out, { recursive: true });

const results = [];
function check(where, what, ok, measured) {
  results.push({ ok, line: `${where}: ${what} (${measured})` });
  console.log(`${ok ? "ok  " : "FAIL"} ${where}: ${what} (${measured})`);
}

/** Page errors and console errors since the last call. */
let errors = [];
/** Failed daemon actions the page is made to report, whose 502 Chromium logs as a console error. */
let expectedActionFailures = 0;

function watch(page) {
  page.on("pageerror", (error) => errors.push(`page error: ${error.message}`));
  page.on("console", (message) => {
    if (message.type() !== "error") return;
    const url = message.location().url ?? "";
    if (expectedActionFailures > 0 && url.endsWith("/api/actions") && message.text().includes("502")) {
      expectedActionFailures -= 1;
      return;
    }
    errors.push(`console error: ${message.text()} at ${url || "?"}`);
  });
}

function checkErrors(where) {
  check(where, "no page or console errors", errors.length === 0, errors.length === 0 ? "none" : errors.join("; "));
  errors = [];
}

async function checkNoPageScroll(page, where) {
  const m = await page.evaluate(() => ({ scroll: document.documentElement.scrollHeight, inner: innerHeight }));
  check(where, "the document does not scroll", m.scroll <= m.inner, `scrollHeight ${m.scroll}, innerHeight ${m.inner}`);
}

async function checkComposer(page, where) {
  const boxes = await page.evaluate((send) => {
    const box = (node) => {
      if (!node) return null;
      const r = node.getBoundingClientRect();
      return { left: r.left, top: r.top, right: r.right, bottom: r.bottom, width: r.width, height: r.height };
    };
    return {
      textarea: box(document.querySelector("#slot-0 .composer textarea")),
      send: box(document.querySelector(send)),
      vw: innerWidth,
      vh: innerHeight,
    };
  }, SEND);
  for (const name of ["textarea", "send"]) {
    const r = boxes[name];
    const inside =
      r !== null && r.width > 0 && r.height > 0 && r.left >= 0 && r.top >= 0 && r.right <= boxes.vw && r.bottom <= boxes.vh;
    const measured = r ? `${describe(r)} in ${boxes.vw}x${boxes.vh}` : "missing";
    check(where, `the reply ${name === "send" ? "send button" : "textarea"} is inside the viewport`, inside, measured);
  }
}

async function checkTitle(page, where, size) {
  if (size.width < TITLE_WIDTH) return;
  const m = await page.$eval("#slot-0 .slot-head-top h2", (h2) => ({
    scroll: h2.scrollWidth,
    client: h2.clientWidth,
    text: h2.textContent,
  }));
  check(where, `the session title "${m.text}" is not cut short`, m.scroll <= m.client, `scrollWidth ${m.scroll}, clientWidth ${m.client}`);
}

/** Boxes of the floating layers that are showing, and the send button. */
async function layers(page) {
  return page.evaluate((send) => {
    const out = [];
    const add = (name, node) => {
      if (!node || node.closest("[hidden]")) return;
      const r = node.getBoundingClientRect();
      if (r.width === 0 || r.height === 0) return;
      out.push({ name, left: r.left, top: r.top, right: r.right, bottom: r.bottom });
    };
    add("#hover-card", document.getElementById("hover-card"));
    add("#which-key", document.getElementById("which-key"));
    document.querySelectorAll("#notice .notice-item").forEach((node, i) => add(`#notice item ${i + 1}`, node));
    add("send button", document.querySelector(send));
    return out;
  }, SEND);
}

function describe(r) {
  const n = (v) => Math.round(v * 10) / 10;
  return `[${n(r.left)},${n(r.top)} → ${n(r.right)},${n(r.bottom)}]`;
}

async function checkNoOverlap(page, where, opened) {
  const boxes = await layers(page);
  const names = boxes.map((b) => b.name);
  check(where, `${opened} is showing`, names.includes(opened), `showing: ${names.join(", ") || "nothing"}`);
  for (let i = 0; i < boxes.length; i += 1) {
    for (let j = i + 1; j < boxes.length; j += 1) {
      const [a, b] = [boxes[i], boxes[j]];
      // The leader menu is modal: it takes every key until dismissed, so
      // covering the send button while it is open blocks nothing.
      if ([a.name, b.name].includes("#which-key") && [a.name, b.name].includes("send button")) continue;
      const overlap = a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom;
      check(where, `${a.name} and ${b.name} do not overlap`, !overlap, `${describe(a)} vs ${describe(b)}`);
    }
  }
}

async function shoot(page, name, size) {
  const path = join(args.out, `${name}-${size.width}x${size.height}.png`);
  await page.screenshot({ path, fullPage: true });
  console.log(`     screenshot ${path}`);
}

/** Waits until the page has drawn the fixture's sessions and pull requests. */
async function ready(page) {
  await page.locator(`#rail-list .rail-item[data-entity="session:${OPENED}"], #home:not([hidden])`).first().waitFor();
  await page.waitForFunction(() => Number(document.getElementById("count-prs")?.textContent) > 0);
  await page.evaluate(() => document.fonts.ready);
}

async function toWorkspace(page) {
  if (await page.locator("#home").isVisible()) await page.click("#btn-home-workspace");
  await page.locator("#layout").waitFor();
}

async function slotTab(page, label) {
  const tab = page.locator("#slot-0 .slot-head-controls button", { hasText: new RegExp(`^${label}$`) });
  await tab.click();
  await page.waitForFunction(
    (label) =>
      [...document.querySelectorAll("#slot-0 .slot-head-controls button")].some(
        (b) => b.textContent === label && b.getAttribute("aria-pressed") === "true",
      ),
    label,
  );
}

async function home(page, size) {
  const where = `${size.width}x${size.height} home`;
  // The page opens on home; later sizes come back to it from the topbar.
  if (!(await page.locator("#home").isVisible())) await page.click("#btn-home");
  await page.locator("#home").waitFor();
  await page.locator("#home-categories > *").first().waitFor();
  await checkNoPageScroll(page, where);
  await shoot(page, "home", size);
  checkErrors(where);
}

/** The quest map fits its card, and a step opens by keyboard. */
async function questMap(page, where) {
  const map = page.locator("#projects-dash-view .quest-map");
  await map.scrollIntoViewIfNeeded();
  const steps = map.locator(".quest-step");
  const metrics = await map.evaluate((section) => {
    const card = section.getBoundingClientRect();
    const boxes = [...section.querySelectorAll(".quest-step, .quest-detail")].map((node) => node.getBoundingClientRect());
    return {
      inside: boxes.every((box) => box.left >= card.left && box.right <= card.right + 1 && box.width > 40),
      scrolls: section.scrollWidth > section.clientWidth + 1,
      words: [...section.querySelectorAll(".quest-word")].map((node) => node.textContent),
    };
  });
  check(where, "quest map steps stay inside their card", metrics.inside && !metrics.scrolls, JSON.stringify(metrics));
  check(
    where,
    "quest map labels finished, current and later steps",
    JSON.stringify(metrics.words) ===
      JSON.stringify(["Not confirmed", "Landed", "You are here", "You are here", "Ahead", "Ahead"]),
    metrics.words.join(", "),
  );
  await steps.nth(1).focus();
  await page.keyboard.press("Enter");
  const detail = await map.locator(".quest-detail").innerText();
  check(where, "Enter opens a step's details", detail.includes("Finished in 4f1c0de9"), detail);
  await steps.nth(2).click();
}

async function projects(page, size) {
  const gridWhere = `${size.width}x${size.height} projects grid`;
  await page.locator("#home-categories .home-tile", { hasText: "Projects" }).click();
  await page.locator("#projects-grid-view .project-tile").first().waitFor();
  await page.locator("#projects-catchup .catchup-row").first().waitFor();
  await checkNoPageScroll(page, gridWhere);
  await shoot(page, "projects-grid", size);
  checkErrors(gridWhere);

  const dashWhere = `${size.width}x${size.height} project dashboard`;
  await page.locator("#projects-grid-view .project-tile").first().click();
  await page.locator("#projects-dash-view .project-dash-columns").waitFor();
  await page.locator("#projects-dash-view .project-primary-cta").waitFor();
  await page.locator("#projects-dash-view .project-health-bar").waitFor();
  await page.locator("#projects-dash-view .project-diagram-card svg.dg-svg").first().waitFor();
  await checkNoPageScroll(page, dashWhere);
  await questMap(page, dashWhere);
  await shoot(page, "quest-map", size);

  if (size.width === 800) {
    const phone = { width: 390, height: 844 };
    await page.setViewportSize(phone);
    await questMap(page, "390x844 project dashboard");
    await shoot(page, "quest-map", phone);
    await page.setViewportSize(size);
  }

  const diagMetrics = await page.evaluate(() => {
    const cards = [...document.querySelectorAll("#projects-dash-view .project-diagram-card")];
    return cards.map((card) => {
      const svg = card.querySelector("svg.dg-svg");
      const cr = card.getBoundingClientRect();
      const sr = svg ? svg.getBoundingClientRect() : null;
      return {
        kind: card.dataset.diagramKind,
        cardW: Math.round(cr.width),
        svgW: sr ? Math.round(sr.width) : 0,
        svgH: sr ? Math.round(sr.height) : 0,
        fits: Boolean(sr && sr.width > 100 && sr.height > 80 && sr.right <= cr.right + 2),
      };
    });
  });
  check(
    dashWhere,
    "renders all 3 planned interactive SVG diagrams within card bounds",
    diagMetrics.length === 3 && diagMetrics.every((m) => m.fits),
    diagMetrics.map((m) => `${m.kind}:${m.svgW}x${m.svgH}/${m.cardW}`).join(", "),
  );

  // Hovering a diagram node activates subgraph focus and updates the inspector.
  const firstCard = page.locator("#projects-dash-view .project-diagram-card").first();
  await firstCard.locator(".dg-node").first().hover();
  const hasFocus = await firstCard.locator("svg.dg-svg.has-focus").count();
  check(dashWhere, "hovering a diagram node activates focus highlighting", hasFocus === 1, `has-focus=${hasFocus}`);
  await page.mouse.move(1, 1);

  // Zoom + updates the viewBox and Fit restores it cleanly.
  const vbBefore = await firstCard.locator("svg.dg-svg").getAttribute("viewBox");
  await firstCard.locator('[data-dg-action="zoom-in"]').click();
  const vbZoomed = await firstCard.locator("svg.dg-svg").getAttribute("viewBox");
  await firstCard.locator('[data-dg-action="zoom-reset"]').click();
  const vbReset = await firstCard.locator("svg.dg-svg").getAttribute("viewBox");
  check(dashWhere, "diagram zoom and fit update SVG viewBox", vbBefore !== vbZoomed && vbReset === vbBefore, `${vbBefore} -> ${vbZoomed}`);

  await shoot(page, "project-dashboard", size);

  // Scroll the diagrams section into view so screenshots show all 3 diagrams clearly,
  // and capture dark mode + fullscreen lightbox at desktop size.
  await page.locator("#projects-dash-view .project-diagrams-section").scrollIntoViewIfNeeded();
  await shoot(page, "project-diagrams-light", size);
  if (size.width === 1365) {
    await page.locator('#projects-dash-view .project-diagram-card[data-diagram-kind="sequence"]').scrollIntoViewIfNeeded();
    await shoot(page, "project-diagrams-seq-light", size);
    await page.locator('#projects-dash-view .project-diagram-card[data-diagram-kind="state"]').scrollIntoViewIfNeeded();
    await shoot(page, "project-diagrams-state-light", size);

    await page.emulateMedia({ colorScheme: "dark" });
    await page.waitForTimeout(220);
    await page.locator("#projects-dash-view .project-diagrams-section").scrollIntoViewIfNeeded();
    await shoot(page, "project-diagrams-dark", size);
    await page.locator('#projects-dash-view .project-diagram-card[data-diagram-kind="state"]').scrollIntoViewIfNeeded();
    await shoot(page, "project-diagrams-state-dark", size);
    await page.emulateMedia({ colorScheme: "light" });
    await page.waitForTimeout(220);

    // Open fullscreen lightbox modal and verify wide layout + Esc dismissal.
    await firstCard.locator('[data-dg-action="expand"]').click();
    await page.locator("#sheet-modal.is-wide svg.dg-svg").waitFor();
    await shoot(page, "project-diagram-lightbox", size);
    await page.keyboard.press("Escape");
    await page.locator("#sheet-backdrop").waitFor({ state: "hidden" });
  }
  checkErrors(dashWhere);

  // Jump from a linked SVG diagram node directly into its associated session in Workspace.
  await firstCard.locator('.dg-node[data-entity^="session:"]').first().click();
  await page.locator("#layout").waitFor();
  await page.locator("#slot-0 .breadcrumbs").waitFor();
  checkErrors(`${dashWhere} -> diagram node entity jump`);
}

async function sessionChat(page, size) {
  const where = `${size.width}x${size.height} session chat`;
  await toWorkspace(page);
  await page.click('.rail-mode-btn[data-rail-mode="sessions"]');
  await page.click(`#rail-list .rail-item[data-entity="session:${OPENED}"]`);
  await page.locator("#slot-0 .slot-head-top h2").waitFor();
  await slotTab(page, "Chat");
  await page.locator(`#slot-0 ${DOCS_LINK}`).waitFor();
  await checkNoPageScroll(page, where);
  await checkComposer(page, where);
  await checkTitle(page, where, size);
  await shoot(page, "session-chat", size);
  checkErrors(where);

  // A link the daemon cannot open puts an error notice up for a few
  // seconds; both overlays are opened while it shows.
  expectedActionFailures += 1;
  await page.click(`#slot-0 ${DOCS_LINK}`);
  await page.locator("#notice .notice-item").first().waitFor();

  const hover = `${where} + hover card`;
  await page.mouse.move(1, 1);
  await page.hover("#slot-0 .slot-head-top h2");
  await page.locator("#hover-card").waitFor();
  await checkNoOverlap(page, hover, "#hover-card");
  await shoot(page, "session-chat-hover", size);
  await page.keyboard.press("Escape");
  await page.locator("#hover-card").waitFor({ state: "hidden" });
  checkErrors(hover);

  const leader = `${where} + leader menu`;
  await page.keyboard.press("Space");
  await page.locator("#which-key").waitFor();
  await checkNoOverlap(page, leader, "#which-key");
  await shoot(page, "session-chat-leader", size);
  await page.keyboard.press("Escape");
  await page.locator("#which-key").waitFor({ state: "hidden" });
  check(where, "the failed link was reported to the page", expectedActionFailures === 0, `${expectedActionFailures} unreported`);
  expectedActionFailures = 0;
  checkErrors(leader);
  // Later views are drawn without it, once it has gone by itself.
  await page.locator("#notice").waitFor({ state: "hidden" });
}

async function checkOrchestratorBox(page, where, expectedMode) {
  const m = await page.evaluate(() => {
    const box = (node) => {
      if (!node) return null;
      const r = node.getBoundingClientRect();
      return { left: r.left, top: r.top, right: r.right, bottom: r.bottom, width: r.width, height: r.height };
    };
    const dock = document.getElementById("orchestrator-dock");
    return {
      mode: dock?.dataset?.orchMode ?? null,
      dock: box(dock),
      textarea: box(dock?.querySelector("textarea")),
      send: box(dock?.querySelector(".orch-composer button.primary")),
      chips: dock?.querySelectorAll(".orch-chip").length ?? 0,
      vw: innerWidth,
      vh: innerHeight,
    };
  });
  check(where, `orchestrator mode is ${expectedMode}`, m.mode === expectedMode, `mode=${m.mode}`);
  check(where, "orchestrator attaches point/screen context chips", m.chips >= 2, `${m.chips} chips`);
  for (const name of ["dock", "textarea", "send"]) {
    const r = m[name];
    const inside =
      r !== null &&
      r.width > 0 &&
      r.height > 0 &&
      r.left >= -0.5 &&
      r.top >= -0.5 &&
      r.right <= m.vw + 0.5 &&
      r.bottom <= m.vh + 0.5;
    const measured = r ? `${describe(r)} in ${m.vw}x${m.vh}` : "missing";
    check(where, `orchestrator ${name} is inside the viewport`, inside, measured);
  }
}

async function orchestrator(page, size) {
  const barWhere = `${size.width}x${size.height} orchestrator bar`;
  await page.keyboard.press("Space");
  await page.locator("#which-key").waitFor();
  await page.keyboard.press("Backquote");
  await page.locator('#orchestrator-dock[data-orch-mode="bar"]').waitFor();
  await checkNoPageScroll(page, barWhere);
  await checkOrchestratorBox(page, barWhere, "bar");

  // Typing `@` in the floating command bar must open the mention popup without
  // clipping it against the dock's top edge.
  await page.locator("#orchestrator-dock textarea").type("@");
  await page.locator("#orchestrator-dock .textbox-menu li").first().waitFor();
  const menu = await page.evaluate(() => {
    const r = document.querySelector("#orchestrator-dock .textbox-menu")?.getBoundingClientRect();
    return r ? { left: r.left, top: r.top, right: r.right, bottom: r.bottom, width: r.width, height: r.height, vw: innerWidth, vh: innerHeight } : null;
  });
  const menuOk =
    menu !== null && menu.width > 0 && menu.height > 20 && menu.left >= 0 && menu.top >= 0 && menu.right <= menu.vw && menu.bottom <= menu.vh;
  check(barWhere, "@-mention popup floats cleanly inside viewport", menuOk, menu ? `${describe(menu)} in ${menu.vw}x${menu.vh}` : "missing");
  await page.keyboard.press("Escape");
  await page.locator("#orchestrator-dock textarea").fill("");
  await shoot(page, "orchestrator-bar", size);
  checkErrors(barWhere);

  const drawerWhere = `${size.width}x${size.height} orchestrator drawer`;
  await page.locator("#orchestrator-dock .orch-head-actions button", { hasText: /^(Expand|Drawer)$/ }).click();
  await page.locator('#orchestrator-dock[data-orch-mode="drawer"]').waitFor();
  await checkNoPageScroll(page, drawerWhere);
  await checkOrchestratorBox(page, drawerWhere, "drawer");
  await shoot(page, "orchestrator-drawer", size);
  checkErrors(drawerWhere);

  await page.keyboard.press("Escape");
  await page.locator("#orchestrator-dock").waitFor({ state: "hidden" });
  checkErrors(`${drawerWhere} close`);
}

async function sessionDetails(page, size) {
  const where = `${size.width}x${size.height} session details`;
  await slotTab(page, "Details");
  await page.waitForFunction(() => document.querySelector("#slot-0 .slot-body")?.dataset.mode?.startsWith("details:"));
  await checkNoPageScroll(page, where);
  await checkTitle(page, where, size);
  await shoot(page, "session-details", size);
  checkErrors(where);
}

async function pullRequest(page, size) {
  const where = `${size.width}x${size.height} pull request`;
  await page.click('.rail-mode-btn[data-rail-mode="prs"]');
  await page.locator('#rail-list .rail-item[data-entity^="object:"]', { hasText: "#12" }).first().click();
  await page.locator("#slot-0", { hasText: "when the lease file follows them to a new worktree" }).waitFor();
  await checkNoPageScroll(page, where);
  await shoot(page, "pull-request", size);
  checkErrors(where);
}

async function topology(page, size) {
  const where = `${size.width}x${size.height} topology`;
  await page.click("#btn-view-topology");
  await page.locator("#topology-view #graph svg").first().waitFor();
  await checkNoPageScroll(page, where);
  await shoot(page, "topology", size);
  checkErrors(where);
}

async function main() {
  const browser = await chromium.launch();
  try {
    const context = await browser.newContext({ viewport: SIZES[0] });
    context.setDefaultTimeout(TIMEOUT);
    const page = await context.newPage();
    watch(page);
    await page.goto(loginUrl);
    await ready(page);
    for (const size of SIZES) {
      await page.setViewportSize(size);
      await page.goto(`${origin}/`);
      await ready(page);
      for (const view of [home, projects, sessionChat, orchestrator, sessionDetails, pullRequest, topology]) {
        try {
          await view(page, size);
        } catch (error) {
          const where = `${size.width}x${size.height} ${view.name}`;
          check(where, "the view could be driven", false, error.message.split("\n")[0]);
          await shoot(page, `failed-${view.name}`, size);
          await page.keyboard.press("Escape");
          errors = [];
          expectedActionFailures = 0;
        }
      }
    }
  } finally {
    await browser.close();
  }
  const failed = results.filter((r) => !r.ok);
  console.log(`\n${results.length - failed.length} passed, ${failed.length} failed`);
  for (const r of failed) console.log(`FAIL ${r.line}`);
  return failed.length === 0;
}

try {
  process.exitCode = (await main()) ? 0 : 1;
} catch (error) {
  console.error(`ui smoke: could not finish: ${error.message}`);
  process.exitCode = 1;
}

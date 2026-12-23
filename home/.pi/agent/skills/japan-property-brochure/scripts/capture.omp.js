// capture.omp.js: capture one property listing, and its sub-pages, in omp's browser.
//
// Load it in an omp JavaScript eval cell, then call it:
//
//   %load "<skill>/scripts/capture.omp.js"
//   await jpCapture({ skill: "<skill>", dir: "<brochure folder>", url: "<listing URL>" })
//
// It reads the site's robots.txt first and stops if that keeps automated
// visitors out of the listing. Then it opens the listing, runs JPX.detail()
// on it and on each sub-page the listing links to, and writes the results to
// <dir>/capture/NN-name.json. It reads pages only: it never logs in, submits
// a form or clicks an inquiry button, and it waits three seconds between
// pages.
//
// Options:
//   skill     the japan-property-brochure skill directory (required)
//   dir       the brochure folder from `brochure new` (required)
//   url       the listing URL (required unless `target` is given)
//   subpages  false to capture only the main page; default true, at most 6
//   start     number of the first capture file, default 1; give the next free
//             number to add the same property's page on another site
//   app       browser to use, default "own" (omp's own browser)
//   target    borrow a tab the user already has open (URL or title substring,
//             with app "relay"); the tab is read as it stands and is never
//             navigated, so sub-pages are skipped. The visit is the user's
//             own, so robots.txt is not consulted.
//
// Returns { pages: [{ file, url, pairs, images, blocked }], skipped: [...] }.

globalThis.jpCapture = async function jpCapture(options = {}) {
  const { skill, dir } = options;
  if (!skill || !dir) throw new Error("jpCapture needs { skill, dir } and a url or target");
  if (!options.url && !options.target) throw new Error("jpCapture needs the listing url, or target to borrow an open tab");
  const jpx = await Bun.file(`${skill}/scripts/jpx.js`).text();
  const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
  const quote = (s) => "'" + String(s).replace(/'/g, "'\\''") + "'";
  const parseHttpUrl = (raw) => {
    if (typeof raw !== "string" || /[\r\n\0]/.test(raw)) return null;
    let parsed;
    try {
      parsed = new URL(raw);
    } catch {
      return null;
    }
    return parsed.protocol === "http:" || parsed.protocol === "https:" ? parsed : null;
  };
  const read = `(async () => { await JPX.settle(20000); await JPX.autoScroll(); return Object.assign(JPX.detail(), { blocked: JPX.blocked() }); })()`;

  const borrowed = Boolean(options.target);
  let mainUrl = null;
  if (!borrowed) {
    mainUrl = parseHttpUrl(options.url);
    if (!mainUrl) throw new Error(`jpCapture only accepts http:// or https:// URLs: ${options.url}`);
  }
  const mainOrigin = mainUrl ? mainUrl.origin : null;
  const tab = borrowed
    ? await browser.open({ name: "jp-listing", app: options.app || "relay", target: options.target })
    : await browser.open({ name: "jp-listing", url: "about:blank", app: options.app || "own", timeout: 90 });

  // The site's robots.txt, read in this browser and judged by the Python
  // tools, which hold the one implementation of the matching rules.
  const saveRobots = async (listingUrl) => {
    const origin = listingUrl.origin;
    await tab.goto(origin + "/robots.txt", { waitUntil: "domcontentloaded" });
    const robots = await tab.evaluate(
      `(async () => { const r = await fetch(location.href, { cache: "no-store" }); return { status: r.status, text: (await r.text()).slice(0, 500000) }; })()`,
    );
    await Bun.write(`${dir}/robots.json`, JSON.stringify({ origin, fetched_at: new Date().toISOString(), status: robots.status, text: robots.text }));
  };
  // The URLs robots.txt refuses, each with its reason.
  const refused = async (urls) => {
    try {
      await sh(`python3 ${quote(skill + "/scripts/brochure")} allowed -- ${quote(dir)} ${urls.map(quote).join(" ")}`);
      return [];
    } catch (error) {
      const lines = String((error && error.output) || "").split("\n").filter((line) => line.startsWith("DISALLOW "));
      if (!lines.length) throw error;
      return lines.map((line) => line.slice("DISALLOW ".length));
    }
  };

  const pages = [];
  const capturePage = async (url, number, name) => {
    if (url) {
      const parsed = parseHttpUrl(url);
      if (!parsed || (mainOrigin && parsed.origin !== mainOrigin)) {
        throw new Error(`refusing to open non-same-origin or non-HTTP URL: ${url}`);
      }
      await tab.goto(parsed.href, { waitUntil: "domcontentloaded" });
      if ((await tab.evaluate("document.readyState")) === "loading") throw new Error(`page was still loading: ${parsed.href}`);
    }
    await tab.evaluate(jpx);
    const detail = await tab.evaluate(read);
    const file = `${String(number).padStart(2, "0")}-${name}.json`;
    await Bun.write(`${dir}/capture/${file}`, JSON.stringify(detail, null, 1));
    pages.push({ file, url: detail.url, pairs: detail.pairs.length, images: detail.images.length, blocked: detail.blocked });
    return detail;
  };

  const skipped = [];
  try {
    if (!borrowed) {
      await saveRobots(mainUrl);
      const no = await refused([mainUrl.href]);
      if (no.length) {
        throw new Error(
          `robots.txt does not let an automated browser read this listing (${no[0]}). ` +
            "Ask the owner to open it in their own browser, then call jpCapture with target instead of url.",
        );
      }
      await sleep(3000);
    }
    const first = options.start || 1;
    const main = await capturePage(borrowed ? null : mainUrl.href, first, "main");
    // The agent's shop page describes the agent, not the property, and its
    // photos are of other listings.
    const aboutAgent = (s) => /店舗|会社|スタッフ|企業/.test(s.text || "");
    const rawSubpages = Array.isArray(main.subpages) ? main.subpages : [];
    const safeSubpages = [];
    for (const s of rawSubpages) {
      const parsed = s && parseHttpUrl(s.url);
      if (parsed && (!mainOrigin || parsed.origin === mainOrigin)) {
        safeSubpages.push({ ...s, url: parsed.href });
      } else if (s && s.url) {
        skipped.push(`${s.url} (invalid or off-origin URL)`);
      }
    }
    let wanted = options.subpages === false || borrowed ? [] : safeSubpages.filter((s) => !aboutAgent(s)).slice(0, 6);
    if (borrowed && safeSubpages.length) skipped.push(...safeSubpages.map((s) => s.url));
    skipped.push(...safeSubpages.filter(aboutAgent).map((s) => `${s.url} (agent's shop page)`));
    if (wanted.length) {
      const no = await refused(wanted.map((s) => s.url));
      skipped.push(...no.map((reason) => `${reason} (not read)`));
      wanted = wanted.filter((s) => !no.some((reason) => reason.startsWith(s.url + ":")));
    }
    let number = first + 1;
    for (const sub of wanted) {
      await sleep(3000);
      const name = (new URL(sub.url).pathname.replace(/\/$/, "").split("/").pop() || "sub").replace(/[^A-Za-z0-9_-]/g, "") || "sub";
      try {
        await capturePage(sub.url, number, name);
        number += 1;
      } catch (error) {
        skipped.push(`${sub.url} (${String((error && error.message) || error).slice(0, 120)})`);
      }
    }
  } finally {
    if (!borrowed) await tab.close().catch(() => {});
  }
  return { pages, skipped };
};

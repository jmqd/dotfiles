// collect.omp.js: run the land report's browser toolkit (lr.js) in omp's browser
// and save its results into a run folder.
//
// Load it in an omp JavaScript eval cell, then call it:
//
//   %load "<skill>/scripts/collect.omp.js"
//   const land = await landReport({ skill: "<skill>", run: "<run folder>" })
//
// The run folder must hold inputs.json with lat and lon. Both are in scope in
// every expression below, next to LR.
//
//   await land.data("terrain", "LR.loadDEM(lat, lon, 1500).then(() => LR.terrain())")
//       Runs the expression in the page, waits for it, writes its result to
//       data/terrain.json and returns it. Throws if the expression fails.
//   await land.map("topo_dem", "LR.renderDEM({ radius_m: 600, contour: 2, ...frame })", { grid: 2 })
//       Draws one map and writes img/topo_dem.png. The expression must spread
//       `frame` into the render options: it carries the grid and the part.
//   await land.close()
//
// Options: app, the browser to use (default "own", omp's own browser).

globalThis.landReport = async function landReport({ skill, run, app = "own" } = {}) {
  if (!skill || !run) throw new Error("landReport needs { skill, run }");
  const { lat, lon } = await Bun.file(`${run}/inputs.json`).json();
  if (!Number.isFinite(lat) || !Number.isFinite(lon)) throw new Error(`${run}/inputs.json needs numeric lat and lon`);
  const toolkit = await Bun.file(`${skill}/scripts/lr.js`).text();
  const quote = (s) => "'" + String(s).replace(/'/g, "'\\''") + "'";
  const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
  const checkName = (name) => {
    if (!/^[A-Za-z0-9_-]+$/.test(name)) throw new Error(`not a plain file name: ${name}`);
  };

  const tab = await browser.open({
    name: "land-report",
    app,
    url: "https://maps.gsi.go.jp/",
    viewport: { width: 1200, height: 900 },
    timeout: 90,
  });
  await tab.evaluate(toolkit);
  const inScope = (expression) => `(async () => { const lat = ${lat}, lon = ${lon}; return await (${expression}); })()`;

  const data = async (name, expression, { timeout = 600 } = {}) => {
    checkName(name);
    const key = JSON.stringify(name);
    await tab.evaluate(`LR.job(${key}, () => ${inScope(expression)})`);
    const deadline = Date.now() + timeout * 1000;
    while (!(await tab.evaluate(`LR.jobs[${key}].done`))) {
      if (Date.now() > deadline) throw new Error(`${name}: no result after ${timeout} s`);
      await sleep(1000);
    }
    const job = await tab.evaluate(`LR.jobs[${key}]`);
    if (job.err) throw new Error(`${name}: ${job.err}`);
    await Bun.write(`${run}/data/${name}.json`, JSON.stringify(job.r ?? null, null, 1));
    return job.r;
  };

  // A canvas holding tiles from a server without CORS cannot be read back, so
  // those maps fall back to a screenshot.
  const capture = `(() => { try { return document.querySelector("canvas").toDataURL("image/png"); } catch (e) { if (e.name === "SecurityError") return null; throw e; } })()`;

  const map = async (name, expression, { grid = 1 } = {}) => {
    checkName(name);
    const parts = [];
    let result;
    for (let j = 0; j < grid; j++) {
      for (let i = 0; i < grid; i++) {
        result = await tab.evaluate(inScope(`((frame) => ${expression})({ grid: ${grid}, part: [${i}, ${j}] })`));
        const png = await tab.evaluate(capture);
        const file = `${run}/img/_parts/${name}-${i}-${j}.${png ? "png" : "jpg"}`;
        await Bun.write(file, png ? Buffer.from(png.slice(png.indexOf(",") + 1), "base64") : Bun.file(await tab.screenshot({ silent: true })));
        parts.push(file);
      }
    }
    const out = `${run}/img/${name}.png`;
    await sh(`uv run --quiet ${[`${skill}/scripts/stitch.py`, out, grid, ...parts].map(quote).join(" ")}`);
    return { file: out, result };
  };

  return { tab, data, map, close: () => tab.close() };
};

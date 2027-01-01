---
name: japan-land-report
description: Build a rated land due-diligence report (PDF, in English with a Japanese glossary) for a coordinate or address in Japan, covering hazards, terrain, geology, sun, climate, water, zoning, services, prices and community. Use when asked for due diligence, a hazard or risk check, or a site report on a piece of land or a house's location in Japan. To find listings, use japan-property-search; to translate one listing, use japan-property-brochure.
---

# Japan land report

Turns a coordinate (preferred) or a Japanese address into a PDF report on a
piece of land, written for someone thinking of buying it. Every section
answers fixed questions, shows maps or charts, and gives a rating from 1 to 5,
`unknown` or `n/a`. Japanese terms get a glossary row in plain words.

`references/land-report.xml` is the specification: 41 pages, each with its
questions, sources, steps, rating rubric and glossary. Read it once before you
start. It is the contract for what each page must answer.

## What you need

- A browser you can drive: open a page, run JavaScript in it and get the
  result back. In omp that is the `browser` object in eval.
- Web search, for what the data services do not hold.
- `uv`, which installs each script's pinned dependencies, and Chrome or
  Chromium to print the PDF (`$CHROME` overrides the search).
- This skill's directory, called `SKILL` below. `RUN` is the run folder.

## 1. Set up the run

```sh
mkdir -p RUN/data RUN/img RUN/pages
```

Write `RUN/inputs.json`:

```json
{"lat": 35.6586, "lon": 139.7454, "label": "Short name", "purpose": "second home",
 "tz_hours": 9, "sun_year": 2027,
 "reference_points": [{"name": "Nearest station", "lat": 35.655, "lon": 139.757}]}
```

`reference_points` is optional. Take its coordinates from a data source, never
from memory.

If you were given an address, run `LR.geocode('山梨県…')` in the page (step 2).
It is exact only to the district. When the lot itself matters, show the
candidates and ask for a map pin. Confirm any point with `LR.identify`.

## 2. Load the toolkit in the browser

`scripts/lr.js` runs in a page on `https://maps.gsi.go.jp/`, because the
Japanese map and hazard servers answer that origin. Use a 1200×900 viewport.

**In omp**, in JavaScript eval cells (the first line is a cell of its own):

```js
%load "SKILL/scripts/collect.omp.js"
```
```js
const land = await landReport({ skill: "SKILL", run: "RUN" });
await land.data("identity", "LR.identify(lat, lon)");           // RUN/data/identity.json
await land.map("loc_z14", "LR.render({ lat, lon, z: 14, layers: [{ url: 'https://cyberjapandata.gsi.go.jp/xyz/std/{z}/{x}/{y}.png' }], title: 'District · 周辺', attribution: 'GSI 地理院地図', ...frame })");
```

Give long cells a long timeout. Call `land.close()` at the end.

**With any other browser tool**, evaluate the whole of `scripts/lr.js` in the
page, then do by hand what the driver does:

- **Data:** start `LR.job('terrain', async () => …)`, poll
  `LR.jobs.terrain.done`, and save `LR.jobs.terrain.r` as
  `RUN/data/terrain.json`. Check `LR.jobs.terrain.err` first.
- **Maps:** call the render function once per part, with `grid: 2` and `part`
  set to `[0,0]`, `[1,0]`, `[0,1]`, `[1,1]`. After each call save
  `document.querySelector('canvas').toDataURL('image/png')`. If the browser
  refuses because a server sends no CORS header, take a screenshot instead.
  Join the parts in that order:
  `uv run SKILL/scripts/stitch.py RUN/img/NAME.png 2 PART PART PART PART`.

Rendering a map replaces the page body, but `LR` and its data stay. Navigating
the tab loses them, so open other sites in other tabs.

## 3. Collect the data

File names matter: the scripts read the ones marked *.

| File                          | Expression                                                                                                                                                                                                                |
| ----------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `identity`                    | `LR.identify(lat, lon)`                                                                                                                                                                                                   |
| `terrain` *                   | `LR.loadDEM(lat, lon, 1500).then(() => LR.terrain())`                                                                                                                                                                     |
| `horizon` *                   | `Promise.all([LR.horizon(lat, lon, 40, 11), LR.horizon(lat, lon, 80, 10)]).then(([near, far]) => ({ ...near, radius_km: 80, horizon: near.horizon.map((h, i) => far.horizon[i][1] > h[1] ? far.horizon[i] : h) }))`       |
| `skyline` *                   | `LR.peaks(lat, lon).then(p => LR.skyline(lat, lon, { eye: p.eye, peaks: p.peaks }))`                                                                                                                                      |
| `jshis`                       | `LR.jshis(lat, lon)`                                                                                                                                                                                                      |
| `sediment`                    | `LR.sampleMany({ ...LR.HAZARDS.sediment, ...LR.HAZARDS.landslide_scars }, lat, lon, { z: 16, radius_m: 1500 })`                                                                                                           |
| `flood`                       | `LR.sampleMany(LR.HAZARDS.flood, lat, lon, { z: 16, radius_m: 1500 })`                                                                                                                                                    |
| `volcanoes` *                 | `LR.geojsonTiles('https://maps.gsi.go.jp/xyz/active_volcanoes/{z}/{x}/{y}.geojson', lat, lon, 2, 1).then(f => f.map(v => ({ name: v.properties.name, lat: v.geometry.coordinates[1], lon: v.geometry.coordinates[0] })))` |
| `geology`                     | `LR.gsjGeology(lat, lon)`                                                                                                                                                                                                 |
| `services`, `linear`          | `LR.services(lat, lon, 15000)`, `LR.linear(lat, lon, 5000)`                                                                                                                                                               |
| `facilities`, `crowd`         | `LR.facilities(lat, lon, 30000)`, `LR.crowd(lat, lon, 100000)`                                                                                                                                                            |
| `routes`, `culture`           | `LR.routes(lat, lon)`, `LR.culture(lat, lon, 3000)`                                                                                                                                                                       |
| `evacuation`, `buildings`     | `LR.evacSites(lat, lon)`, `LR.buildingsFGD(lat, lon, 500)`                                                                                                                                                                |
| `neighbours`, `noise_sources` | `LR.neighbours(lat, lon)`, `LR.noiseSources(lat, lon)`                                                                                                                                                                    |
| `air`                         | `LR.airQuality(lat, lon)`                                                                                                                                                                                                 |
| `climate` *                   | `LR.climate(lat, lon, 1995, 2024)`                                                                                                                                                                                        |
| `climate_tokyo` *             | `LR.climate(35.6812, 139.7671, 1995, 2024)`                                                                                                                                                                               |
| `extras` *                    | `LR.dailyExtras(lat, lon, 1995, 2024)`                                                                                                                                                                                    |
| `future_climate` *            | `LR.futureClimate(lat, lon)`                                                                                                                                                                                              |

- Run `terrain` first: `horizon` and `skyline` take the eye height from it.
- Run the last four one after another. They share Open-Meteo's free rate
  limit, and `future_climate` waits a minute between its two requests.
- Overpass servers are often busy. If one of the OpenStreetMap jobs fails, run
  it again by itself. `LR.overpassPing()` shows which servers answer.
- For hazard zones not found within 1.5 km, sample again with
  `{ z: 14, radius_m: 5000, radii: [1000, 2000, 5000] }`.

### Reading the results

- **Hazard layers:** an empty tile means no designated zone.
  `tiles_timeout` above 0 means the answer is unknown: run it again, and never
  report it as "no hazard".
- **GSI GeoJSON layers** exist only at one zoom each: `active_volcanoes` and
  `active_fault` z2, `disaster_lore_all` z7,
  `experimental_landformclassification1` z10. Use `LR.geojsonTiles`, `LR.pip`
  and `LR.nearestOnGeom`. Do not measure fault distance from the `afm` raster:
  it is a filled base map.
- **GSI's `seamlessphoto`** is a patchwork, and the tile over the site can be
  decades old. Use Esri World Imagery for the current view.
- **ERA5 climate** overstates rain and sunshine; its temperatures and
  frost-day counts are good. Check against the nearest JMA station's normals.
- **The GSJ geology service** is sometimes down. Say so and use literature.

## 4. Draw the maps

The XML lists the maps for each page. Use `grid: 2` for the key ones (aerial
views, relief, hazards) and `grid: 1` for the rest.

- `LR.render` draws tile layers; `LR.renderDEM` draws relief and contours from
  the loaded elevation model. Both take `title` (English · 日本語), `subtitle`,
  `rings`, `legend` and `attribution`. Always give the attribution.
- To add vectors, chain
  `.then(r => (LR.drawFeatures([{ type: 'point', coords: [lon, lat], label }]), r))`.
- Hazard composite: a pale base map plus
  `...Object.values(LR.HAZARDS.sediment).map(url => ({ url, opacity: 0.7, maxz: 17 }))`.
- Old maps and scanned sheets (`LR.prewar`, `LR.sheetCrop`, `LR.edoView`) are
  described on the XML's history page. Scanned sheets must be read from a tab
  on the site that hosts them.
- Look at every image: the pink marker sits in the centre and no tiles are
  missing.

## 5. Compute and chart

```sh
uv run SKILL/scripts/sun.py RUN
uv run SKILL/scripts/geo.py RUN
uv run SKILL/scripts/views.py RUN
uv run SKILL/scripts/charts.py RUN all
uv run SKILL/scripts/outlook_charts.py RUN all
uv run SKILL/scripts/noise.py RUN AADT HEAVY_SHARE DISTANCE_M
```

`noise.py` needs the road's daily traffic and heavy-vehicle share from the
road census. `outlook_charts.py` also charts land prices and public sentiment
once you have written `data/value.json` and `data/sns.json`; its docstring
defines both files. `geo.py` measures the distance to nuclear plants from a
built-in list, so check each plant's current status in the news.

## 6. Research the rest

Use web search for what each page's `websearch` sources ask: zoning and
building rules, groundwater and sewage, land prices, population, municipal
finances, wildlife, local news. Prefer the municipality, the prefecture and
ministries. Cite every source.

`scripts/sns.js` counts public posts by theme and tone. Evaluate it in a page
on `https://search.yahoo.co.jp/realtime/`. Check the site's robots.txt and
terms first, and skip the page if they do not allow it. Report totals and
themes only; never quote, name or link a person.

If a site shows a CAPTCHA or needs a login, do not work around it. List it as a
follow-up.

## 7. Write the pages

Write `RUN/pages/<id>.json` for each page in the XML. The docstring of
`scripts/build_report.py` defines the format.

- `answers` follow the order of the XML's questions. Ratings follow its rubric.
- Copy numbers from `data/*.json` with a script, so they stay exact.
- What public data cannot settle is `unknown`, and goes in `flags` with the
  office to ask.
- Write in English. Give every Japanese term on the page a glossary row.
- Write `summary.json` last: verdict, strengths, risks. The overall score is
  the mean of the ratings unless you set it.

## 8. Build and check

```sh
uv run SKILL/scripts/build_report.py RUN      # report.html and report.pdf
uv run SKILL/scripts/pdf_pages.py RUN         # RUN/review: pages and contact sheets
```

Look at the contact sheets, then at any doubtful page, for missing images,
unanswered questions and tables that overflow. Fix and build again. Then give
the owner the path of `report.pdf`, the verdict and the main risks.

## Rules

- Never invent a coordinate or a fact. Take it from a result, cite it, or mark
  it unknown.
- Hazard maps show designated zones only. Say so, and set them beside local
  history: disaster monuments and past events.
- The report is not a legal or engineering opinion. Its checklist page names
  what to confirm with the municipality, a licensed agent (宅建士) and a
  surveyor.
- The site's location can be private. Keep run folders out of public
  repositories.

---
name: "japan-land-report"
description: "Build a rated, translated land due-diligence PDF (hazards, terrain, sun, climate, zoning, services) for a coordinate or address in Japan."
---

# Japan land report

Turns a coordinate (preferred) or a Japanese address into a multi-page PDF report on a piece of land, written for someone thinking of buying it. Every section answers fixed questions, shows print-resolution maps, gives a 1–5 rating (or `unknown` / `n/a`), and adds a Japanese glossary in plain words. The spec and toolkit live on the toolkit artifact:

**Toolkit artifact:** https://claude.ai/artifact/HaMbKPTTB5iuMaJ45DLQEP

Files there: `land-report.xml` (the spec: sections, questions, sources, steps, rating rubric, glossary), `js/lr.js` (browser toolkit, `window.LR`), and `py/sun.py`, `py/geo.py`, `py/charts.py`, `py/stitch.py`, `py/grab.sh`, `py/build_report.py` (the page-JSON schema is in its docstring). A sample run is at `sample/shiroizawa-report.pdf`.

## 0. Setup
1. Fetch the toolkit: Artifact `read` with that URL, `paths` = all files above, `out_dir` = `<workdir>/land-report` (keep the folder layout). `chmod +x py/grab.sh`.
2. Make a run folder `runs/<slug>/{data,img,pages}` and `inputs.json` with `lat, lon, label, purpose, tz_hours: 9, sun_year`, plus optional `reference_points` (nearest stations etc., coordinates taken from OSM results, not memory).
3. Read `land-report.xml` once. It is the contract for what each section must answer.
4. Task list: data collection → maps → analysis/charts → page JSON → build → check.

## 1. Browser
- The cloud shell cannot reach GSI, J-SHIS, Open-Meteo or Overpass, so all data collection runs in the browser pane (built-in browser preferred; load its skill first).
- Open `https://maps.gsi.go.jp/` (request site access). From that origin, `fetch` and CORS images work for cyberjapandata(2).gsi.go.jp, maps.gsi.go.jp/xyz, disaportaldata.gsi.go.jp, j-shis.bosai.go.jp, archive-api.open-meteo.com, nominatim, overpass, server.arcgisonline.com and NASA GIBS.
- Paste the whole of `js/lr.js` into `javascript_tool`. If `localStorage.LR_src` exists from an earlier run and `LR.version` matches the file, `eval(localStorage.LR_src)` instead. After pasting, store it: wrap the file in `window.__LRF=function(){...}` and set `localStorage.LR_src='('+__LRF+')()'`.
- `LR.render` replaces the page body with a canvas. Never navigate the working tab afterwards, because that loses `LR` and the DEM. `preview_start` reuses the active tab; use `tabs_create` for other sites. Background tabs do not paint, so screenshots of them come back blank.
- `javascript_tool` times out after ~45 s. Run anything slow as `LR.job('name', () => ...)` and poll `LR.jobs.name`.
- Data reaches the container only through tool output. Return compact JSON (rounded numbers, no raw grids) and write it into `data/*.json` yourself.

## 2. Address input
`await LR.geocode('山梨県北杜市長坂町…')` → candidates. GSI AddressSearch is district-precision, so if the lot itself matters, show the candidate and ask for a map pin or coordinates. Then confirm with `LR.identify(lat, lon)`.

## 3. Data jobs (start in parallel; the limiter caps concurrency at 16)
```js
window.SITE={lat,lon};
LR.job('identity',()=>LR.identify(lat,lon));
LR.job('dem',async()=>({...(await LR.loadDEM(lat,lon,1500)), terrain:LR.terrain()}));
LR.job('h40',()=>LR.horizon(lat,lon,40,11)); LR.job('h80',()=>LR.horizon(lat,lon,80,10));  // merge: max angle per azimuth
LR.job('jshis',()=>LR.jshis(lat,lon));
LR.job('climate',()=>LR.climate(lat,lon,1995,2024));   // run climate_tokyo afterwards, not at the same moment (rate limit)
LR.job('services',()=>LR.services(lat,lon,15000)); LR.job('linear',()=>LR.linear(lat,lon,3000));
LR.job('hz16',()=>LR.sampleMany({...disaportal layers...},lat,lon,{z:16,radius_m:1500}));
LR.job('hz14',()=>LR.sampleMany({...},lat,lon,{z:14,radius_m:5000,radii:[1000,2000,5000]}));
```
Notes learned from the first run:
- Disaportal layer ids and the NIED landslide map (`https://www.j-shis.bosai.go.jp/map/xyz/landslide/{z}/{x}/{y}.png`, max z15) are listed in the XML. A 404 tile means no designated area. `tiles_timeout > 0` means unknown, so rerun; never report that as "no hazard".
- J-SHIS accepts **one `attr` per request**, so `LR.jshis` loops over the attributes. Use the newest version that answers (Y2024 at last run).
- GSI GeoJSON layers only exist at their native zoom: `active_volcanoes` z2, `active_fault` (HERP major zones) z2, `disaster_lore_all` z7, `experimental_landformclassification1` z10 (regional codes). Use `https://cyberjapandata.gsi.go.jp/xyz/<id>/{z}/{x}/{y}.geojson` with `LR.geojsonTiles`, `LR.pip` and `LR.nearestOnGeom`. The 都市圏活断層図 raster (`afm`) is a filled base map; don't sample it for distances.
- GSI's `seamlessphoto` is a patchwork, so the tile over the site may be decades old. Check the old eras (`ort_USA10`, `ort_old10`, `gazo1`–`gazo4`) and use Esri World Imagery for the current view.
- GSJ seamless geology (`gbank.gsj.jp/seamless/v2/api/1.2/legend.json?point=lat,lon`) can be down for maintenance. If so, record that and use the literature.
- Overpass: the large `services` query can take 60+ s, so retry once on its own if it aborts.

## 4. Maps
Set the viewport with `resize_window` to 1200×900. For each map:
1. `await LR.render({lat,lon,z,grid:2,part:[i,j],layers:[...],title:'English · 日本語',subtitle,rings,legend,attribution})`, or `LR.renderDEM({radius_m:700,contour:2,grid:2,part})` for shaded relief from the loaded DEM.
2. Take a **throwaway screenshot at scale 0.1, wait 1 s, then take the real screenshot at scale 1.** Without this the capture can lag one render behind. Check the pink site marker sits in the expected corner (part [0,0] = bottom-right corner, [1,0] = bottom-left, [0,1] = top-right, [1,1] = top-left).
3. `py/grab.sh RUN OUTNAME 2 <id00> <id10> <id01> <id11>`, using the random suffixes of the saved screenshot files. This gives 1600×1200 images.
- Use grid 2 for key maps (cover aerial z17, Esri z17, DEM relief, hazard composite at z14). Use grid 1 for the rest: historical eras at z16, faults/volcanoes at z9 with `LR.drawFeatures` lines/triangles, services at z13 with markers, NASA Black Marble at z9 (`maxz:8`), regional at z8, hummock/relief at z14.
- Reset the viewport (`preset:'desktop'`) when finished.
- reinfolib and eMAFF 農地ナビ need a foreground tab. If you can't get one, list them as follow-ups.

## 5. Analysis
- `python3 py/sun.py RUN` (needs `data/horizon.json`), `py/geo.py RUN` (needs `data/volcanoes.json` for the volcano table), `py/charts.py RUN all`.
- Web research (WebSearch/WebFetch) for: nearest JMA AMeDAS normals (cross-check ERA5; ERA5 over-estimates rain and sunshine but its temperatures and frost-day counts are good), official land-price points and whether they are inside a 都市計画区域, the prefecture and city groundwater rules, water and sewer, landscape plan, natural-park boundary, population, bears. Cite every source.
- Write `pages/<id>.json` for every XML page (an id-keyed Python script that reads `data/*.json` keeps the numbers exact). `answers` follow the XML question order. Ratings follow the XML rubric. Anything public data can't settle goes in `flags`, with the office to ask.
- Write `summary.json` last: verdict, strengths, risks. The overall score is the mean of the integer ratings unless set.
- Language: English prose. For every Japanese term on a page, add a glossary row (ja, reading, en) in simple, plain Japanese.

## 6. Build and check
`python3 py/build_report.py RUN` → `report.html` and `report.pdf` (large PNGs are converted to JPEG automatically). Render pages with `pdftoppm -r 45` into a contact sheet and look at it: missing images, empty answers, overflowing tables. Then check two or three pages at higher resolution. Send the PDF with SendUserFile and give the headline verdict plus the top risks in the reply.

## Guardrails
- Don't invent coordinates or facts. Take them from tool results, cite them, or mark them unknown.
- Hazard maps show designated zones only. Say so, and pair them with local history (disaster monuments, past events).
- This is not a legal or engineering opinion. The checklist page lists what to confirm with the municipality, a licensed agent (宅建士) and a surveyor.
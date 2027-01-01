// Land report browser toolkit. Evaluate this file in a page on https://maps.gsi.go.jp: GSI, disaportal and
// J-SHIS answer that origin with CORS. Everything hangs off window.LR.
// Long work: call LR.job("name", asyncFn), then poll LR.jobs.name until done.
(() => {
const LR = window.LR = {jobs:{}, version:'1.6.0'};
const D2R = Math.PI/180, R_EARTH = 6371008.8;
LR.job = (name, fn) => { LR.jobs[name] = {done:false}; fn().then(r => LR.jobs[name] = {done:true, r}).catch(e => LR.jobs[name] = {done:true, err:String(e)}); return 'started '+name; };
// tile URL templates: {z}/{x}/{y}, {-y} = TMS row (flipped, e.g. 今昔マップ), or {bbox} = EPSG:3857 tile bounds (ArcGIS export / WMS GetMap)
LR.tileUrl = (tpl, z, x, y) => { if (tpl.includes('{-y}')) return tpl.replace('{z}', z).replace('{x}', x).replace('{-y}', 2**z-1-y);
  if (!tpl.includes('{bbox}')) return tpl.replace('{z}', z).replace('{x}', x).replace('{y}', y);
  const R = 20037508.342789244, s = 2*R/2**z, x0 = -R + x*s, y1 = R - y*s; return tpl.replace('{bbox}', `${x0},${y1 - s},${x0 + s},${y1}`); };
LR.tile = (lat, lon, z) => { const n = 2**z; return [ (lon+180)/360*n, (1-Math.log(Math.tan(lat*D2R)+1/Math.cos(lat*D2R))/Math.PI)/2*n ]; };
LR.unTile = (x, y, z) => { const n = 2**z; return [ Math.atan(Math.sinh(Math.PI*(1-2*y/n)))/D2R, x/n*360-180 ]; };
LR.pxSize = (lat, z) => 40075016.686/(2**z*256)*Math.cos(lat*D2R);   // metres per pixel
LR.dist = (la1, lo1, la2, lo2) => { const a = Math.sin((la2-la1)*D2R/2)**2 + Math.cos(la1*D2R)*Math.cos(la2*D2R)*Math.sin((lo2-lo1)*D2R/2)**2; return 2*R_EARTH*Math.asin(Math.sqrt(a)); };
LR.bearing = (la1, lo1, la2, lo2) => { const y = Math.sin((lo2-lo1)*D2R)*Math.cos(la2*D2R), x = Math.cos(la1*D2R)*Math.sin(la2*D2R)-Math.sin(la1*D2R)*Math.cos(la2*D2R)*Math.cos((lo2-lo1)*D2R); return (Math.atan2(y,x)/D2R+360)%360; };
LR.compass = b => ['N','NNE','NE','ENE','E','ESE','SE','SSE','S','SSW','SW','WSW','W','WNW','NW','NNW'][Math.round(b/22.5)%16];
LR.r = (v, d=1) => v==null||isNaN(v) ? null : Math.round(v*10**d)/10**d;

// ---------- prewar / old topographic maps (今昔マップ on the web, 谷謙二; republished GSI 旧版地形図) ----------
// Tiles: https://ktgis.net/kjmapw/kjtilemap/<dataset>/<era>/{z}/{x}/{-y}.png  (TMS rows, max z15, era '00' = oldest).
// LR.prewar(lat, lon) probes datasets x eras at the site tile and returns those with real map content (tile loads, opaque, not blank).
// Era years differ per dataset: read them from the 今昔マップ legend (ktgis.net/kjmapw) before captioning. Known: kanto 00≈1894–1915, 01≈1928–1945, 02≈1972–1982, 03≈1988–2008.
LR.KJ = { tpl: (d, e) => `https://ktgis.net/kjmapw/kjtilemap/${d}/${e}/{z}/{x}/{-y}.png`,
  datasets: ['kanto','tokyo50','chukyo','keihansin','sapporo','sendai','hiroshima','fukuoka','nagano','kofu','shizuoka','niigata','okayama','kumamoto','kagoshima','tohoku_pacific_coast','kanazawa','toyama','gifu','fukushima','mito','utsunomiya','maebashi','nagasaki','matsuyama','kochi','takamatsu','tokushima','wakayama','nara','tottori','yamagata','akita','aomori','morioka','hakodate','asahikawa','obihiro','kushiro','muroran','okinawa'] };
LR.prewar = async (lat, lon, o={}) => {
  const z = o.z ?? 14, eras = o.eras ?? ['00','01','02','03','04','05','06','07'], ds = o.datasets ?? LR.KJ.datasets;
  const [xf, yf] = LR.tile(lat, lon, z), x = Math.floor(xf), y = Math.floor(yf);
  const probe = u => new Promise(res => { const i = new Image(); i.crossOrigin = 'anonymous'; let done = false; const fin = v => { if (!done) { done = true; res(v); } };
    i.onload = () => { try { const c = document.createElement('canvas'); c.width = c.height = 64; const g = c.getContext('2d'); g.drawImage(i, 0, 0, 64, 64); const d = g.getImageData(0, 0, 64, 64).data;
      let op = 0, s = 0, s2 = 0; for (let k = 0; k < d.length; k += 4) if (d[k+3] > 0) { const v = (d[k]+d[k+1]+d[k+2])/3; op++; s += v; s2 += v*v; }
      const m = op ? s/op : 0, sd = op ? Math.sqrt(Math.max(0, s2/op - m*m)) : 0; fin({ ok: op > 3000 && sd > 8, mean: Math.round(m), sd: Math.round(sd) }); } catch (e) { fin({ ok: true, tainted: true }); } };
    i.onerror = () => fin({ ok: false }); setTimeout(() => fin({ ok: false, timeout: true }), o.timeout ?? 8000); i.src = u; });
  const jobs = []; for (const d of ds) for (const e of eras) { const url = LR.KJ.tpl(d, e); jobs.push(probe(LR.tileUrl(url, z, x, y)).then(r => ({ dataset: d, era: e, url, ...r }))); }
  return (await Promise.all(jobs)).filter(r => r.ok);
};

// ---- v1.6: scanned-sheet maps (土地分類基本調査, AMS L774, Edo 国絵図 via IIIF) ----
// JGD2000/2011 -> Tokyo datum (approx., ±~1 m in Japan; inverse of the GSI 3-parameter formula, iterated)
LR.toTokyo = (lat, lon) => { let B = lat, L = lon;
  for (let i = 0; i < 6; i++) { const b = B - 0.00010695*B + 0.000017464*L + 0.0046017, l = L - 0.000046038*B - 0.000083043*L + 0.010040; B += lat - b; L += lon - l; }
  return [B, L]; };
// Japanese 1:50,000 sheet grid (10' lat x 15' lon). Returns Tokyo-datum bounds of the sheet containing a point.
LR.sheet50k = (lat, lon) => { const [B, L] = LR.toTokyo(lat, lon); const s = Math.floor(B*6)/6, w = Math.floor(L*4)/4; return { s, n: s + 1/6, w, e: w + 0.25, tokyo: [B, L] }; };
LR.loadSheet = (url) => new Promise((res, rej) => { const i = new Image(); i.crossOrigin = 'anonymous'; i.onload = () => res(i); i.onerror = () => { const j = new Image(); j.onload = () => res(j); j.onerror = rej; j.src = url; }; i.src = url; });
// Bilinear map from Tokyo-datum lat/lon to sheet pixels, given the 4 neatline corners in pixels [TL, TR, BL, BR]
LR.sheetPx = (corners, b, B, L) => { const u = (L - b.w)/(b.e - b.w), v = (b.n - B)/(b.n - b.s); const [tl, tr, bl, br] = corners;
  return [tl[0]*(1-u)*(1-v) + tr[0]*u*(1-v) + bl[0]*(1-u)*v + br[0]*u*v, tl[1]*(1-u)*(1-v) + tr[1]*u*(1-v) + bl[1]*(1-u)*v + br[1]*u*v]; };
// Show a zoomed view of the 4 corner regions of a sheet so the neatline corners can be read off a screenshot.
// guess = [[x,y] x4] (TL,TR,BL,BR) in sheet px; each panel shows a w x h area at 2x with a labelled 50-px grid.
LR.cornerView = (img, guess, w = 300, h = 225) => { const c = LR._canvas(); const g = c.getContext('2d');
  guess.forEach(([cx, cy], i) => { const ox = (i%2)*600, oy = Math.floor(i/2)*450; g.drawImage(img, cx-w/2, cy-h/2, w, h, ox, oy, 600, 450);
    g.strokeStyle = '#f00'; g.lineWidth = 1; g.fillStyle = '#d00'; g.font = '11px sans-serif';
    for (let k = 0; k <= 6; k++) { const X = ox + k*100, Y = oy + k*75; g.beginPath(); g.moveTo(X, oy); g.lineTo(X, oy+450); g.stroke(); g.beginPath(); g.moveTo(ox, Y); g.lineTo(ox+600, Y); g.stroke();
      g.fillText(String(Math.round(cx - w/2 + k*w/6)), X+2, oy+12); g.fillText(String(Math.round(cy - h/2 + k*h/6)), ox+2, Y-2); } });
  return 'panel px -> sheet px: x = cx - w/2 + px*w/600, y = cy - h/2 + py*h/450 (panel origin per quadrant)'; };
// Overview of a whole sheet with a 10% labelled grid (for rough corner guesses).
LR.sheetOverview = (img) => { const c = LR._canvas(), g = c.getContext('2d'); const s = Math.min(1200/img.width, 900/img.height); g.drawImage(img, 0, 0, img.width*s, img.height*s);
  g.strokeStyle = '#ff000080'; g.fillStyle = '#d00'; g.font = '12px sans-serif';
  for (let i = 1; i < 10; i++) { const X = i*img.width*s/10, Y = i*img.height*s/10; g.beginPath(); g.moveTo(X, 0); g.lineTo(X, img.height*s); g.stroke(); g.beginPath(); g.moveTo(0, Y); g.lineTo(img.width*s, Y); g.stroke();
    g.fillText(String(Math.round(i*img.width/10)), X+2, 14); g.fillText(String(Math.round(i*img.height/10)), 2, Y-2); } return { scale: s, w: img.width, h: img.height }; };
LR._canvas = () => { document.body.innerHTML = ''; document.body.style.margin = '0'; const c = document.createElement('canvas'); c.width = 1200; c.height = 900; c.style.display = 'block'; document.body.appendChild(c); const g = c.getContext('2d'); g.fillStyle = '#fff'; g.fillRect(0, 0, 1200, 900); return c; };
// Crop a scanned sheet around the site and draw title, marker, rings, attribution.
// o: {img, corners:[TL,TR,BL,BR], bounds:{n,s,w,e} (Tokyo datum, sheet neatline), lat, lon (JGD), radius_m, title, subtitle, attribution, rings:[m], legendImg?}
LR.sheetCrop = (o) => { const c = LR._canvas(), g = c.getContext('2d'); const [B, L] = LR.toTokyo(o.lat, o.lon); const [px, py] = LR.sheetPx(o.corners, o.bounds, B, L);
  const mPerPxX = (o.bounds.e - o.bounds.w)*111320*Math.cos(B*Math.PI/180) / Math.hypot(o.corners[1][0]-o.corners[0][0], o.corners[1][1]-o.corners[0][1]);
  const r = o.radius_m ?? 2000, half = r / mPerPxX, sw = half*2*(4/3), sh = half*2; const sx = px - sw/2, sy = py - sh/2;
  g.drawImage(o.img, sx, sy, sw, sh, 0, 0, 1200, 900); const k = 1200/sw, X = 600, Y = 450;
  g.strokeStyle = '#ff2d8a'; g.lineWidth = 3; g.setLineDash([8, 6]); (o.rings ?? []).forEach(m => { g.beginPath(); g.arc(X, Y, m/mPerPxX*k, 0, 2*Math.PI); g.stroke(); }); g.setLineDash([]);
  g.lineWidth = 4; g.beginPath(); g.arc(X, Y, 16, 0, 2*Math.PI); g.stroke(); g.beginPath(); g.moveTo(X-28, Y); g.lineTo(X-8, Y); g.moveTo(X+8, Y); g.lineTo(X+28, Y); g.moveTo(X, Y-28); g.lineTo(X, Y-8); g.moveTo(X, Y+8); g.lineTo(X, Y+28); g.stroke();
  g.fillStyle = '#ffffffe6'; g.fillRect(12, 12, Math.max(g.measureText(o.title||'').width, 520)+40, o.subtitle ? 58 : 36); g.fillStyle = '#111'; g.font = 'bold 20px sans-serif'; g.fillText(o.title || '', 22, 38); g.font = '14px sans-serif'; if (o.subtitle) g.fillText(o.subtitle, 22, 60);
  // scale bar
  const bar = r >= 2000 ? 1000 : 500, bw = bar/mPerPxX*k; g.fillStyle = '#ffffffe6'; g.fillRect(14, 846, bw+80, 34); g.fillStyle = '#111'; g.fillRect(24, 866, bw, 6); g.font = '13px sans-serif'; g.fillText(bar >= 1000 ? `${bar/1000} km` : `${bar} m`, 30+bw, 874);
  g.font = '12px sans-serif'; const at = o.attribution || ''; const aw = g.measureText(at).width; g.fillStyle = '#ffffffe6'; g.fillRect(1200-aw-20, 878, aw+20, 22); g.fillStyle = '#333'; g.fillText(at, 1200-aw-10, 894);
  LR._lastCrop = { o, px, py, k, mPerPxX };
  return { px: Math.round(px), py: Math.round(py), m_per_px: +mPerPxX.toFixed(2), tokyo: [+B.toFixed(6), +L.toFixed(6)] }; };
// Registration check: overlay today's motorways/trunk roads/railways from OpenStreetMap (green dots) on the last LR.sheetCrop.
// If the dots follow the same roads/rail on the old sheet, the corners and bounds are right. Re-render the crop without it for the report.
LR.osmCheck = async (o = {}) => { const C = LR._lastCrop; if (!C) return 'run LR.sheetCrop first'; const r = o.radius_m ?? 4000, lat = C.o.lat, lon = C.o.lon;
  const q = `[out:json][timeout:25];(way["highway"~"motorway|trunk|primary"](around:${r},${lat},${lon});way["railway"="rail"](around:${r},${lat},${lon}););out geom;`;
  const j = await (await fetch('https://overpass-api.de/api/interpreter', { method: 'POST', body: 'data=' + encodeURIComponent(q) })).json();
  const g = document.querySelector('canvas').getContext('2d'); let n = 0;
  for (const w of j.elements) { g.fillStyle = w.tags?.railway ? '#00e5ff' : '#00ff3c'; for (const p of w.geometry || []) { const [tb, tl] = LR.toTokyo(p.lat, p.lon); const [x, y] = LR.sheetPx(C.o.corners, C.o.bounds, tb, tl);
    const X = 600 + (x - C.px)*C.k, Y = 450 + (y - C.py)*C.k; if (X > 0 && X < 1200 && Y > 0 && Y < 900) { g.fillRect(X-3, Y-3, 6, 6); n++; } } }
  return { points: n, ways: j.elements.length, note: 'green = roads, cyan = rail (OSM today)' }; };
// 土地分類基本調査 (MLIT, 1:50,000, by prefecture). Sheet code = 2-digit pref + 2-digit sheet no. from the prefecture page.
LR.LC = { index: pref => `https://nlftp.mlit.go.jp/kokjo/inspect/landclassification/land/5-1/prefecture${String(pref).padStart(2,'0')}.html`,
  img: (code, kind) => `https://nlftp.mlit.go.jp/kokjo/tochimizu/F3/data/${kind}/${code}${kind}.jpg`,
  pdf: code => `https://nlftp.mlit.go.jp/kokjo/tochimizu/F3/data/pdf/${code}t.pdf`,
  kinds: { L: '地形分類図 Landform', G: '表層地質図 Surface geology', S: '土壌図 Soils', U: '土地利用現況図 Land use (at survey)' } };
// U.S. Army Map Service series L774, Japan 1:50,000 (1944-46), UT Austin PCL scans. Sheet bounds = Japanese 1:50k sheet (Tokyo datum).
LR.AMS = { index: 'https://maps.lib.utexas.edu/maps/ams/japan_city_plans/', honshu: 'https://maps.lib.utexas.edu/maps/ams/central_honshu/',
  note: 'Index pages: maps.lib.utexas.edu/maps/ams/<region>/ (e.g. central_honshu, northern_honshu, southern_honshu, kyushu, shikoku, hokkaido). Files: txu-pclmaps-oclc-6615273-<name>-<sheet>-<n>-<year>.jpg. Corner longitudes are printed with +10.4" (old Tokyo meridian); bounds are still the Japanese sheet bounds.' };
// Edo-period provincial maps (国絵図) from 国立公文書館 via IIIF. Not to scale: locate the village visually by its old name.
LR.EDO = { tenpo: { // 天保国絵図 (1838). id = digital.archives image id; iiif = image service base
    kai: { id: 3146787, iiif: 'https://www.digital.archives.go.jp/api/content/pub/da12/C100189197900/iiif/026_kai.jp2' } },
  pick: 'https://www.digital.archives.go.jp/pickup/41/44', manifest: id => `https://www.digital.archives.go.jp/api/iiif/${id}/manifest.json` };
LR.edoInfo = async (iiif) => (await fetch(iiif + '/info.json')).json();
// Show a region of an IIIF image (pixels in full-res space), max 3000 px output on 国立公文書館 (level 1).
LR.edoView = async (iiif, x, y, w, h, o = {}) => { const c = LR._canvas(), g = c.getContext('2d'); const img = await LR.loadSheet(`${iiif}/${Math.round(x)},${Math.round(y)},${Math.round(w)},${Math.round(h)}/1200,/0/default.jpg`);
  const s = Math.min(1200/img.width, 900/img.height); g.drawImage(img, 0, 0, img.width*s, img.height*s);
  if (o.grid) { g.strokeStyle = '#f008'; g.fillStyle = '#d00'; g.font = '12px sans-serif'; for (let i = 1; i < 10; i++) { const X = i*img.width*s/10, Y = i*img.height*s/10; g.beginPath(); g.moveTo(X, 0); g.lineTo(X, 900); g.stroke(); g.beginPath(); g.moveTo(0, Y); g.lineTo(1200, Y); g.stroke(); g.fillText(String(Math.round(x + i*w/10)), X+2, 14); g.fillText(String(Math.round(y + i*h/10)), 2, Y-2); } }
  if (o.mark) { const [mx, my] = o.mark, X = (mx-x)/w*img.width*s, Y = (my-y)/h*img.height*s; g.strokeStyle = '#ff2d8a'; g.lineWidth = 4; g.beginPath(); g.ellipse(X, Y, o.rx ?? 60, o.ry ?? 40, 0, 0, 2*Math.PI); g.stroke(); }
  if (o.title) { g.fillStyle = '#ffffffe6'; g.font = 'bold 20px sans-serif'; const tw = Math.max(g.measureText(o.title).width, 400); g.fillRect(12, 12, tw+30, o.subtitle ? 58 : 36); g.fillStyle = '#111'; g.fillText(o.title, 22, 38); g.font = '14px sans-serif'; if (o.subtitle) g.fillText(o.subtitle, 22, 60); }
  if (o.attribution) { g.font = '12px sans-serif'; const aw = g.measureText(o.attribution).width; g.fillStyle = '#ffffffe6'; g.fillRect(1200-aw-20, 878, aw+20, 22); g.fillStyle = '#333'; g.fillText(o.attribution, 1200-aw-10, 894); }
  return { w: img.width, h: img.height, scale: s }; };

// ---------- identity ----------
LR.identify = async (lat, lon) => {
  const j = async u => { try { return await (await LR.fetchT(u)).json(); } catch(e) { return {err:String(e)}; } };
  const rev = await j(`https://mreversegeocoder.gsi.go.jp/reverse-geocoder/LonLatToAddress?lat=${lat}&lon=${lon}`);
  const elev = await j(`https://cyberjapandata2.gsi.go.jp/general/dem/scripts/getelevation.php?lon=${lon}&lat=${lat}&outtype=JSON`);
  const osm = await j(`https://nominatim.openstreetmap.org/reverse?format=json&zoom=18&accept-language=ja&lat=${lat}&lon=${lon}`);
  let muni = null; try { const t = await (await LR.fetchT('https://maps.gsi.go.jp/js/muni.js')).text(); const code = String(+rev.results.muniCd);
    const m = t.match(new RegExp(`\\[['"]?${code}['"]?\\]\\s*=\\s*['"]([^'"]+)['"]`)); muni = m ? m[1] : null; } catch(e) {}
  // JIS mesh codes (1st/2nd/3rd/half/quarter)
  const p = Math.floor(lat*1.5), u = Math.floor(lon-100), q = Math.floor((lat*1.5-p)*8), v = Math.floor((lon-100-u)*8);
  const r3 = Math.floor(((lat*1.5-p)*8-q)*10), w3 = Math.floor(((lon-100-u)*8-v)*10);
  const mesh3 = `${p}${u}${q}${v}${r3}${w3}`;
  return {lat, lon, reverse:rev.results||rev, municipality_table:muni, elevation:elev, osm:osm.display_name, osm_address:osm.address, mesh1:`${p}${u}`, mesh2:`${p}${u}${q}${v}`, mesh3,
          dms:[lat,lon].map(d=>{const a=Math.abs(d),dd=Math.floor(a),mm=Math.floor((a-dd)*60),ss=((a-dd)*60-mm)*60;return `${dd}°${mm}′${ss.toFixed(2)}″`;})};
};
LR.geocode = async q => (await (await LR.fetchT('https://msearch.gsi.go.jp/address-search/AddressSearch?q='+encodeURIComponent(q))).json()).slice(0,5).map(f=>({title:f.properties.title, lon:f.geometry.coordinates[0], lat:f.geometry.coordinates[1]}));

// ---------- DEM ----------
// GSI text DEM tiles: dem5a (laser 5 m) at z15 with dem5b/dem10b fallback; dem10b down to z14; 'e' = no data
LR.loadDEM = async (lat, lon, radius_m=1500, z=15, layers=['dem5a','dem5b','dem10b']) => {
  const [xf, yf] = LR.tile(lat, lon, z), ps = LR.pxSize(lat, z), rt = Math.ceil(radius_m/ps/256);
  const x0 = Math.floor(xf)-rt, y0 = Math.floor(yf)-rt, nT = 2*rt+1, W = nT*256, E = new Float32Array(W*W).fill(NaN);
  const jobs = [];
  for (let a=0;a<nT;a++) for (let b=0;b<nT;b++) jobs.push((async () => {
    for (const L of layers) {
      let txt; try { const r = await LR.fetchT(`https://cyberjapandata.gsi.go.jp/xyz/${L}/${z}/${x0+a}/${y0+b}.txt`); if (!r.ok) continue; txt = await r.text(); } catch(e) { continue; }
      const rows = txt.trim().split('\n'); let filled = 0;
      for (let r=0;r<256;r++) { const c = rows[r].split(','); for (let k=0;k<256;k++) { const i=(b*256+r)*W+a*256+k; if (isNaN(E[i]) && c[k]!=='e') { E[i]=+c[k]; filled++; } } }
      if (filled === 0) continue;
      let gaps = 0; for (let r=0;r<256;r++) for (let k=0;k<256;k++) if (isNaN(E[(b*256+r)*W+a*256+k])) gaps++;
      if (!gaps) break;
    }
  })());
  await Promise.all(jobs);
  let nan = 0; for (const v of E) if (isNaN(v)) nan++;
  // fill remaining holes (ponds, buildings masked out) by neighbour averaging; keep a water/no-data mask
  const mask = new Uint8Array(W*W); for (let i=0;i<E.length;i++) if (isNaN(E[i])) mask[i]=1;
  for (let pass=0; pass<400; pass++) { let left=0; const F=E.slice(); for (let i=0;i<E.length;i++) { if (!isNaN(E[i])) continue; const x=i%W, y=(i/W)|0; let s=0,k=0; for (const [dx,dy] of [[1,0],[-1,0],[0,1],[0,-1]]) { const X=x+dx, Y=y+dy; if (X<0||Y<0||X>=W||Y>=W) continue; const w=E[Y*W+X]; if (!isNaN(w)) { s+=w; k++; } } if (k) F[i]=s/k; else left++; } E.set(F); if (!left) break; }
  const dem = {E, mask, W, z, ps, x0, y0, cx:(xf-x0)*256, cy:(yf-y0)*256, lat, lon, nanFrac:nan/E.length};
  dem.at = (e_m, n_m) => { const x=Math.round(dem.cx+e_m/ps), y=Math.round(dem.cy-n_m/ps); return (x<0||y<0||x>=W||y>=W)?NaN:E[y*W+x]; };
  LR.dem = dem; return {W, z, ps:LR.r(ps,2), nanFrac:LR.r(dem.nanFrac,4)};
};

// Terrain analysis around the point using LR.dem
LR.terrain = (opts={}) => {
  const d = LR.dem, at = d.at, z0 = at(0,0), ps = d.ps;
  const g = 25; const gx = (at(g,0)-at(-g,0))/(2*g), gy = (at(0,g)-at(0,-g))/(2*g);
  const slope = Math.hypot(gx,gy), aspect = (Math.atan2(-gx,-gy)/D2R+360)%360;
  // directional search for where ground flattens ("base") and lowest point within 900 m
  const dirs = {};
  for (let deg=0; deg<360; deg+=30) { const s=Math.sin(deg*D2R), c=Math.cos(deg*D2R); let min=[1e9,0], base=null;
    for (let r=0;r<=900;r+=10) { const zz=at(s*r,c*r); if (zz<min[0]) min=[zz,r];
      if (!base && r>=40) { const a=at(s*(r-20),c*(r-20)), b=at(s*(r+20),c*(r+20)); if (Math.abs(b-a)/40<0.03 && zz<z0-8) base=[r, LR.r(zz)]; } }
    dirs[LR.compass(deg)] = {flat_at_m:base?base[0]:null, flat_elev:base?base[1]:null, drop_to_flat:base?LR.r(z0-base[1]):null, at200:LR.r(at(s*200,c*200)), at500:LR.r(at(s*500,c*500)), min900:[LR.r(min[0]),min[1]]}; }
  // profiles (50 m step, +-1200 m)
  const prof = (dx,dy) => { const o=[]; for (let r=-1200;r<=1200;r+=50) o.push(LR.r(at(dx*r,dy*r),0)); return o; };
  const profiles = {WE:prof(1,0), NS:prof(0,-1), SWNE:prof(Math.SQRT1_2,Math.SQRT1_2), NWSE:prof(Math.SQRT1_2,-Math.SQRT1_2)};
  // local peaks within 800 m (local max over 80 m radius) with height above nearby flat ground (20th pct within 400 m)
  const W=d.W, E=d.E, rr=Math.round(80/ps), RR=Math.round(800/ps), peaks=[];
  for (let j=-RR;j<=RR;j+=3) for (let i=-RR;i<=RR;i+=3) { if (i*i+j*j>RR*RR) continue; const x=Math.round(d.cx+i), y=Math.round(d.cy+j), v=E[y*W+x]; let ok=true;
    for (let b=-rr;b<=rr&&ok;b+=3) for (let a=-rr;a<=rr;a+=3) if (E[(y+b)*W+x+a]>v) { ok=false; break; }
    if (ok) peaks.push({elev:LR.r(v), E_m:Math.round(i*ps), N_m:Math.round(-j*ps), dist_m:Math.round(Math.hypot(i,j)*ps)}); }
  // percentile of point elevation within 500 m / 1 km
  const pct = rad => { const R=Math.round(rad/ps); let n=0,below=0; for (let j=-R;j<=R;j+=2) for (let i=-R;i<=R;i+=2) { if (i*i+j*j>R*R) continue; n++; if (E[Math.round(d.cy+j)*W+Math.round(d.cx+i)]<z0) below++; } return LR.r(100*below/n,0); };
  // relief statistics within 1 km
  const st = rad => { const R=Math.round(rad/ps), a=[]; for (let j=-R;j<=R;j+=3) for (let i=-R;i<=R;i+=3) if (i*i+j*j<=R*R) a.push(E[Math.round(d.cy+j)*W+Math.round(d.cx+i)]); a.sort((p,q)=>p-q); return {min:LR.r(a[0]),p10:LR.r(a[a.length*0.1|0]),median:LR.r(a[a.length/2|0]),p90:LR.r(a[a.length*0.9|0]),max:LR.r(a[a.length-1])}; };
  // water / no-data pixels within 1 km (ponds, rivers) – nearest
  let water=null; { const R=Math.round(1000/ps); for (let j=-R;j<=R;j++) for (let i=-R;i<=R;i++) { const x=Math.round(d.cx+i), y=Math.round(d.cy+j); if (d.mask[y*W+x]) { const r=Math.hypot(i,j)*ps; if (!water||r<water.dist_m) water={dist_m:Math.round(r), bearing:LR.compass((Math.atan2(i,-j)/D2R+360)%360)}; } } }
  peaks.sort((a,b)=>a.dist_m-b.dist_m);
  return {elev:LR.r(z0), slope_pct:LR.r(slope*100), slope_deg:LR.r(Math.atan(slope)/D2R), aspect_deg:LR.r(aspect,0), aspect:LR.compass(aspect),
    percentile_500m:pct(500), percentile_1km:pct(1000), stats_500m:st(500), stats_1km:st(1000), directions:dirs, peaks:peaks.slice(0,12), nearest_nodata_or_water:water, profiles, profile_step_m:50};
};

// Horizon profile (terrain-aware first/last light). Uses dem10b z11 (~60 m px) out to radius_km.
LR.horizon = async (lat, lon, radius_km=40, z=11) => {
  const [xf,yf]=LR.tile(lat,lon,z), ps=LR.pxSize(lat,z), rt=Math.ceil(radius_km*1000/ps/256);
  const x0=Math.floor(xf)-rt, y0=Math.floor(yf)-rt, nT=2*rt+1, W=nT*256, E=new Float32Array(W*W).fill(NaN);
  await Promise.all(Array.from({length:nT*nT},(_,k)=>(async()=>{ const a=k%nT,b=(k/nT)|0; try { const r=await LR.fetchT(`https://cyberjapandata.gsi.go.jp/xyz/dem/${z}/${x0+a}/${y0+b}.txt`); if(!r.ok) return; const rows=(await r.text()).trim().split('\n'); for(let rr=0;rr<256;rr++){const c=rows[rr].split(',');for(let kk=0;kk<256;kk++)E[(b*256+rr)*W+a*256+kk]=c[kk]==='e'?0:+c[kk];} } catch(e){} })()));
  const cx=(xf-x0)*256, cy=(yf-y0)*256;
  const z0 = (LR.dem && Math.abs(LR.dem.lat-lat)<1e-6) ? LR.dem.at(0,0) : E[Math.round(cy)*W+Math.round(cx)];
  const eye = z0 + 1.6, out = [];
  for (let az=0; az<360; az+=1) { const s=Math.sin(az*D2R), c=Math.cos(az*D2R); let best=-90, bestD=0;
    for (let r=100; r<=radius_km*1000; r+= r<2000?30:ps) { const x=cx+s*r/ps, y=cy-c*r/ps; if (x<0||y<0||x>=W||y>=W) break; const h=E[Math.round(y)*W+Math.round(x)]; if (isNaN(h)) continue;
      const drop = r*r/(2*R_EARTH)*(1-0.13); const ang = Math.atan2(h-drop-eye, r)/D2R; if (ang>best) { best=ang; bestD=r; } }
    out.push([az, LR.r(best,2), Math.round(bestD)]); }
  return {eye_elev:LR.r(eye), radius_km, horizon:out};
};

// ---------- raster overlay sampling (hazard maps etc.) ----------
// Official hazard zones, by report page: pass one group to LR.sampleMany, or its values to LR.render.
const DISAPORTAL = n => `https://disaportaldata.gsi.go.jp/raster/${n}/{z}/{x}/{y}.png`;
LR.HAZARDS = {
  sediment: { debris_flow_zone: DISAPORTAL('05_dosekiryukeikaikuiki'), steep_slope_zone: DISAPORTAL('05_kyukeishakeikaikuiki'), landslide_zone: DISAPORTAL('05_jisuberikeikaikuiki'),
    debris_flow_stream: DISAPORTAL('05_dosekiryukikenkeiryu'), steep_slope_site: DISAPORTAL('05_kyukeisyachihoukaikikenkasyo'), landslide_site: DISAPORTAL('05_jisuberikikenkasyo') },
  landslide_scars: { nied_landslide: { url: 'https://www.j-shis.bosai.go.jp/map/xyz/landslide/{z}/{x}/{y}.png', opts: { z: 15 } } },
  flood: { flood_max: DISAPORTAL('01_flood_l2_shinsuishin_data'), flood_planned: DISAPORTAL('01_flood_l1_shinsuishin_newlegend_data'), flood_duration: DISAPORTAL('01_flood_l2_keizoku_data'),
    collapse_overflow: DISAPORTAL('01_flood_l2_kaokutoukai_hanran_data'), collapse_bank_erosion: DISAPORTAL('01_flood_l2_kaokutoukai_kagan_data'), inland_flood: DISAPORTAL('02_naisui_data'),
    storm_surge: DISAPORTAL('03_hightide_l2_shinsuishin_data'), tsunami: DISAPORTAL('04_tsunami_newlegend_data') } };
// Returns, per layer: hit at the point, nearest coloured pixel (distance, bearing, RGB), coloured area within radii, colour histogram
LR.sampleMany = async (layers, lat, lon, opts) => { const o={}; await Promise.all(Object.entries(layers).map(async([k,t])=>{ o[k]=await LR.sampleLayer(t.url||t, lat, lon, {...opts, ...(t.opts||{})}); })); return o; };

// ---------- external APIs ----------
LR.jshis = async (lat, lon) => {   // J-SHIS accepts ONE attr per request
  const p = `position=${lon},${lat}&epsg=4326`, out = {hazard:{}, version:null};
  for (const v of ['Y2024','Y2022','Y2020']) { const t = await (await LR.fetchT(`https://www.j-shis.bosai.go.jp/map/api/pshm/${v}/AVR/TTL_MTTL/meshinfo.geojson?${p}&attr=T30_I55_PS`)).json(); if (t.status==='Success') { out.version=v; break; } }
  for (const a of ['T30_I45_PS','T30_I50_PS','T30_I55_PS','T30_I60_PS','T30_P03_SI','T30_P06_SI']) { try { const t = await (await LR.fetchT(`https://www.j-shis.bosai.go.jp/map/api/pshm/${out.version}/AVR/TTL_MTTL/meshinfo.geojson?${p}&attr=${a}`)).json(); out.hazard[a] = t.status==='Success' ? t.features[0].properties[a] : t.error?.message; } catch(e) { out.hazard[a]=String(e); } }
  try { const t = await (await LR.fetchT(`https://www.j-shis.bosai.go.jp/map/api/sstrct/V3/meshinfo.geojson?${p}`)).json(); out.subsurface = t.features[0].properties; } catch(e) {}
  return out; };
// Open-Meteo ERA5 archive: 30 years of daily data, aggregated in the browser
LR.climate = async (lat, lon, y0=1995, y1=2024) => {
  const vars='temperature_2m_max,temperature_2m_min,precipitation_sum,snowfall_sum,rain_sum,wind_gusts_10m_max,sunshine_duration,shortwave_radiation_sum';
  const j = await LR.omGet(`https://archive-api.open-meteo.com/v1/archive?latitude=${lat}&longitude=${lon}&start_date=${y0}-01-01&end_date=${y1}-12-31&daily=${vars}&timezone=Asia%2FTokyo`);
  const d=j.daily, n=d.time.length, M=Array.from({length:12},()=>({tmax:0,tmin:0,prcp:0,snow:0,frost:0,ice:0,wetfreeze:0,sun_h:0,rad:0,days:0}));
  const years={}; let gustMax=[0,''], tminMin=[99,''], tmaxMax=[-99,''];
  for (let i=0;i<n;i++) { const m=+d.time[i].slice(5,7)-1, y=d.time[i].slice(0,4), o=M[m], tn=d.temperature_2m_min[i], tx=d.temperature_2m_max[i];
    if (tn==null) continue; o.days++; o.tmax+=tx; o.tmin+=tn; o.prcp+=d.precipitation_sum[i]; o.snow+=d.snowfall_sum[i]; o.sun_h+=d.sunshine_duration[i]/3600; o.rad+=d.shortwave_radiation_sum[i];
    if (tn<0) o.frost++; if (tx<0) o.ice++;
    const wetPrev = i>0 && (d.precipitation_sum[i-1]>=0.5 || d.snowfall_sum[i-1]>0); if (tn<0 && wetPrev) o.wetfreeze++;
    const Y=years[y]=years[y]||{snow:0,frost:0,prcp:0,maxSnowDay:0}; Y.snow+=d.snowfall_sum[i]; Y.prcp+=d.precipitation_sum[i]; if (tn<0) Y.frost++; Y.maxSnowDay=Math.max(Y.maxSnowDay,d.snowfall_sum[i]);
    if (d.wind_gusts_10m_max[i]>gustMax[0]) gustMax=[d.wind_gusts_10m_max[i],d.time[i]]; if (tn<tminMin[0]) tminMin=[tn,d.time[i]]; if (tx>tmaxMax[0]) tmaxMax=[tx,d.time[i]]; }
  const ny=y1-y0+1, months=M.map((o,i)=>({m:i+1, tmax:LR.r(o.tmax/o.days), tmin:LR.r(o.tmin/o.days), prcp_mm:LR.r(o.prcp/ny,0), snow_cm:LR.r(o.snow/ny,0), frost_days:LR.r(o.frost/ny), ice_days:LR.r(o.ice/ny), wet_then_freeze_days:LR.r(o.wetfreeze/ny), sun_h:LR.r(o.sun_h/ny,0), rad_MJm2:LR.r(o.rad/ny,0)}));
  const yr=Object.entries(years).map(([y,o])=>({y:+y, snow_cm:LR.r(o.snow,0), frost_days:o.frost, prcp_mm:LR.r(o.prcp,0), max_snow_day_cm:LR.r(o.maxSnowDay,0)}));
  return {source:'Open-Meteo ERA5 archive (reanalysis, ~9-25 km grid, elevation-adjusted)', grid_lat:j.latitude, grid_lon:j.longitude, grid_elev:j.elevation, period:`${y0}-${y1}`, months, years:yr, extremes:{gust_max_kmh:gustMax, tmin_record:tminMin, tmax_record:tmaxMax}};
};
// OpenStreetMap Overpass: nearest services
// Fallback when Overpass is at capacity: Nominatim keyword search in a bounding box (≤1 request/s per Nominatim policy). Coarser: may miss or mislabel places.
LR.servicesNominatim = async (lat, lon, radius_km=10) => {
  const cats = {hospital:'hospital', urgent_care:'urgent care', pharmacy:'pharmacy', school:'school', supermarket:'supermarket', convenience:'convenience store', fuel:'gas station', fire_station:'fire station', police:'police', post_office:'post office', library:'library', rail_station:'train station', ferry:'ferry terminal'};
  const dLat=radius_km/111.32, dLon=radius_km/(111.32*Math.cos(lat*Math.PI/180)), vb=`${lon-dLon},${lat+dLat},${lon+dLon},${lat-dLat}`, out={};
  for (const [k,q] of Object.entries(cats)) { try { const j = await (await LR.fetchT(`https://nominatim.openstreetmap.org/search?format=json&limit=8&bounded=1&viewbox=${vb}&q=${encodeURIComponent(q)}`)).json();
      out[k] = j.map(r=>({name:(r.name||r.display_name.split(',')[0]), dist_km:LR.r(LR.dist(lat,lon,+r.lat,+r.lon)/1000,2), dir:LR.compass(LR.bearing(lat,lon,+r.lat,+r.lon)), lat:+(+r.lat).toFixed(5), lon:+(+r.lon).toFixed(5), type:r.type})).sort((a,b)=>a.dist_km-b.dist_km).slice(0,3); } catch(e) { out[k]={err:String(e)}; }
    await new Promise(r=>setTimeout(r,1100)); }
  return {source:'Nominatim search (OSM) within '+radius_km+' km — fallback, verify names', nearest:out}; };
LR.services = async (lat, lon, radius=15000) => {
  const cats = {hospital:'["amenity"="hospital"]', clinic:'["amenity"~"clinic|doctors"]', pharmacy:'["amenity"="pharmacy"]', school:'["amenity"="school"]', kindergarten:'["amenity"~"kindergarten|childcare"]',
    supermarket:'["shop"="supermarket"]', convenience:'["shop"="convenience"]', fuel:'["amenity"="fuel"]', fire_station:'["amenity"="fire_station"]', police:'["amenity"="police"]', post_office:'["amenity"="post_office"]',
    townhall:'["amenity"="townhall"]', rail_station:'["railway"="station"]', motorway_junction:'["highway"="motorway_junction"]', hot_spring:'["amenity"="public_bath"]', home_centre:'["shop"~"doityourself|hardware"]'};
  const q = '[out:json][timeout:60];(' + Object.values(cats).map(f=>`nwr${f}(around:${radius},${lat},${lon});`).join('') + ');out center tags;';
  let j=null, err=null; try { j = await LR.overpass(q, 70000); } catch(e) { err = String(e); }
  if (!j) { const n = await LR.servicesNominatim(lat, lon, Math.min(radius/1000, 12)); n.overpass_error = err; return n; }   // Overpass often at capacity → Nominatim fallback
  const out = {};
  for (const el of j.elements) { const la=el.lat??el.center?.lat, lo=el.lon??el.center?.lon; if (la==null) continue; const t=el.tags||{};
    for (const [k,f] of Object.entries(cats)) { const m=f.match(/"(\w+)"(=|~)"([^"]+)"/); const val=t[m[1]]; if (!val) continue; if (m[2]==='=' ? val!==m[3] : !new RegExp(`^(${m[3]})$`).test(val)) continue;
      (out[k]=out[k]||[]).push({name:t['name:ja']||t.name||t.ref||'(unnamed)', dist_km:LR.r(LR.dist(lat,lon,la,lo)/1000,2), dir:LR.compass(LR.bearing(lat,lon,la,lo)), lat:LR.r(la,5), lon:LR.r(lo,5)}); } }
  for (const k in out) out[k] = out[k].sort((a,b)=>a.dist_km-b.dist_km).slice(0,3);
  return {radius_km:radius/1000, nearest:out, missing:Object.keys(cats).filter(k=>!out[k])};
};
LR.gsjGeology = async (lat, lon) => { try { return await (await LR.fetchT(`https://gbank.gsj.jp/seamless/v2/api/1.2/legend.json?point=${lat},${lon}`)).json(); } catch(e) { return {err:String(e)}; } };

// ---------- network: global concurrency limiter (many parallel jobs otherwise time out silently) ----------
LR._q = []; LR._active = 0; LR.MAXC = 16;
LR.slot = () => new Promise(res => { const go = () => { LR._active++; res(() => { LR._active--; const n = LR._q.shift(); if (n) n(); }); }; LR._active < LR.MAXC ? go() : LR._q.push(go); });
LR.fetchT = async (url, opt={}, ms=30000) => { const rel = await LR.slot(); const c = new AbortController(); const t = setTimeout(()=>c.abort(), ms); try { return await fetch(url, {...opt, signal:c.signal}); } finally { clearTimeout(t); rel(); } };
LR.loadImg = async (url, ms=30000, noCors=false) => { const rel = await LR.slot(); try { return await new Promise(res => { const im = new Image(); if (!noCors) im.crossOrigin = 'anonymous';   // noCors: display-only layers from servers without CORS (canvas becomes tainted: render only, no sampling)
 const t = setTimeout(()=>res({img:null, status:'timeout'}), ms); im.onload = () => { clearTimeout(t); res({img:im, status:'ok'}); }; im.onerror = () => { clearTimeout(t); res({img:null, status:'missing'}); }; im.src = url; }); } finally { rel(); } };
// GeoJSON tile helpers. Native zooms: active_volcanoes z2, active_fault z2, disaster_lore_all z7, experimental_landformclassification1 z10 (regional codes)
LR.geojsonTiles = async (tpl, lat, lon, z, r=1) => { const [xf,yf]=LR.tile(lat,lon,z); const feats=[]; const jobs=[];
  for (let a=-r;a<=r;a++) for (let b=-r;b<=r;b++) jobs.push((async()=>{ try { const res=await LR.fetchT(tpl.replace('{z}',z).replace('{x}',Math.floor(xf)+a).replace('{y}',Math.floor(yf)+b)); if(!res.ok) return; const j=await res.json(); (j.features||[]).forEach(f=>feats.push(f)); } catch(e){} })());
  await Promise.all(jobs); return feats; };
LR.pip = (pt, poly) => { let inside=false; for (const ring of poly) { for (let i=0,j=ring.length-1;i<ring.length;j=i++) { const [xi,yi]=ring[i],[xj,yj]=ring[j]; if (((yi>pt[1])!==(yj>pt[1])) && (pt[0] < (xj-xi)*(pt[1]-yi)/(yj-yi)+xi)) inside=!inside; } } return inside; };
LR.nearestOnGeom = (lat, lon, g) => { let best=1e12; const visit=c=>{ if (typeof c[0]==='number') { const d=LR.dist(lat,lon,c[1],c[0]); if (d<best) best=d; } else c.forEach(visit); }; visit(g.coordinates); return best; };
LR.geomLines = g => g.type==='LineString'?[g.coordinates]:g.type==='MultiLineString'?g.coordinates:g.type==='Polygon'?g.coordinates:g.type==='MultiPolygon'?g.coordinates.flat():[];
// raster overlay sampling: missing tile (404) = no designated area; timeouts counted separately (never read them as "no hazard")
LR.sampleLayer = async (tpl, lat, lon, {z=16, radius_m=1500, radii=[100,500,1000]}={}) => {
  const [xf,yf]=LR.tile(lat,lon,z), ps=LR.pxSize(lat,z), rt=Math.ceil(radius_m/ps/256);
  let ok=0, miss=0, tout=0, near=null, at=null; const area=Object.fromEntries(radii.map(r=>[r,0])), hist={};
  await Promise.all(Array.from({length:(2*rt+1)**2},(_,k)=>(async()=>{ const tx=Math.floor(xf)-rt+k%(2*rt+1), ty=Math.floor(yf)-rt+((k/(2*rt+1))|0);
    const r = await LR.loadImg(LR.tileUrl(tpl,z,tx,ty)); if (r.status==='missing') { miss++; return; } if (r.status==='timeout') { tout++; return; } ok++;
    const cv=document.createElement('canvas'); cv.width=cv.height=256; const cx=cv.getContext('2d'); cx.drawImage(r.img,0,0); const dd=cx.getImageData(0,0,256,256).data;
    for (let i=0;i<65536;i++) { if (dd[i*4+3]<60) continue; const dx=(tx+(i%256)/256-xf)*256*ps, dy=-(ty+((i/256)|0)/256-yf)*256*ps, rr=Math.hypot(dx,dy);
      const rgb=`${dd[i*4]},${dd[i*4+1]},${dd[i*4+2]}`; if (rr<=radius_m) hist[rgb]=(hist[rgb]||0)+1;
      for (const R of radii) if (rr<=R) area[R]+=ps*ps;
      if (rr<ps*1.5) at=rgb;
      if (!near||rr<near.dist_m) near={dist_m:Math.round(rr), bearing:LR.compass((Math.atan2(dx,dy)/D2R+360)%360), rgb}; } })()));
  const top=Object.entries(hist).sort((a,b)=>b[1]-a[1]).slice(0,6).map(([c,n])=>({rgb:c, area_m2:Math.round(n*ps*ps)}));
  return {tiles_ok:ok, tiles_empty:miss, tiles_timeout:tout, at_point:at, nearest:near, area_m2:Object.fromEntries(Object.entries(area).map(([k,v])=>[k,Math.round(v)])), colours:top};
};
// motorways, railways, power lines (noise / easements)
LR.linear = async (lat, lon, radius=3000) => {
  const q = `[out:json][timeout:50];(way["highway"~"^(motorway|trunk|primary)$"](around:${radius},${lat},${lon});way["railway"="rail"](around:${radius},${lat},${lon});way["power"="line"](around:${radius},${lat},${lon}););out geom tags;`;
  let j=null, err=null; try { j = await LR.overpass(q, 60000); } catch(e) { err = String(e); }
  if (!j) return {err};
  const best={};
  for (const w of j.elements) { const t=w.tags||{}; const k=t.highway?('road_'+t.highway):t.railway?'railway':'power_line';
    for (const p of w.geometry||[]) { const dd=LR.dist(lat,lon,p.lat,p.lon); if (!best[k]||dd<best[k].dist_m) best[k]={dist_m:Math.round(dd), dir:LR.compass(LR.bearing(lat,lon,p.lat,p.lon)), name:t['name:ja']||t.name||t.ref||'', voltage:t.voltage}; } }
  return best; };

// ---------- map renderer ----------
// Clean full-window map. For print resolution the logical frame is grid x grid viewports; call once per part [i,j]
// (row-major: [0,0],[1,0],[0,1],[1,1]), capture each, then stitch with scripts/stitch.py.
// layers: [{url, opacity, blend:'multiply'|..., maxz, pixelated, timeout}]
LR._frame = (n, part) => { const vw=window.innerWidth, vh=window.innerHeight; document.body.innerHTML=''; document.body.style.cssText='margin:0;overflow:hidden;background:#fff';
  const dpr=window.devicePixelRatio||1, cv=document.createElement('canvas'); cv.width=vw*dpr; cv.height=vh*dpr; cv.style.cssText=`position:fixed;left:0;top:0;width:${vw}px;height:${vh}px;z-index:99999`; document.body.appendChild(cv);
  const ctx=cv.getContext('2d'); ctx.setTransform(dpr,0,0,dpr,-part[0]*vw*dpr,-part[1]*vh*dpr); ctx.fillStyle='#fff'; ctx.fillRect(0,0,vw*n,vh*n); return {ctx, W:vw*n, H:vh*n, vw, vh, dpr}; };
LR._overlays = (ctx, W, H, u, ps, {title='', subtitle='', rings=[], legend=[], marker=true, attribution='', note=''}) => {
  const cxp=W/2, cyp=H/2, F='"Noto Sans JP","Hiragino Sans",sans-serif';
  // measure the title, legend, scale bar and north arrow first, so the legend can step below a wide title and ring labels can avoid all of them
  let tw=0, tR=0, tB=0, lg=null;
  if (title) { ctx.font=`bold ${22*u}px ${F}`; tw=ctx.measureText(title).width; ctx.font=`${16*u}px ${F}`; if (subtitle) tw=Math.max(tw,ctx.measureText(subtitle).width); tR=12*u+tw+26*u; tB=12*u+(subtitle?68:44)*u; }
  if (legend.length) { ctx.font=`${15*u}px ${F}`; const lw=Math.max(...legend.map(l=>ctx.measureText(l.label).width))+50*u, lh=legend.length*23*u+16*u, lx=W-lw-12*u, ly=(title && lx<tR+8*u) ? tB+8*u : 12*u; lg={lx,ly,lw,lh}; }
  const nice=[5,10,20,50,100,200,250,500,1000,2000,5000,10000,20000,50000,100000,200000]; const target=W*0.2*ps; const sb=nice.reduce((a,b)=>Math.abs(b-target)<Math.abs(a-target)?b:a), sbp=sb/ps;
  const boxes=[[16*u,H-58*u,44*u+sbp,H-16*u],[W-62*u,H-86*u,W-18*u,H-16*u]];
  if (title) boxes.push([12*u,12*u,tR,tB]); if (lg) boxes.push([lg.lx,lg.ly,lg.lx+lg.lw,lg.ly+lg.lh]);
  const free=(x,y,w,h)=>x>0 && x+w<W && y-h>0 && y<H && !boxes.some(b=>x<b[2] && x+w>b[0] && y-h<b[3] && y>b[1]);
  for (const r of rings) { ctx.beginPath(); ctx.arc(cxp,cyp,r/ps,0,2*Math.PI); ctx.strokeStyle='rgba(220,0,90,.9)'; ctx.setLineDash([10*u,6*u]); ctx.lineWidth=2.5*u; ctx.stroke(); ctx.setLineDash([]);
    ctx.font=`bold ${18*u}px sans-serif`; const lbl=r>=1000?(r/1000)+' km':r+' m', lw2=ctx.measureText(lbl).width, th=18*u, d=r/ps*0.71; let pos=null;
    for (const [sx,sy] of [[1,-1],[1,1],[-1,1],[-1,-1]]) { const x=sx>0?cxp+d+4*u:cxp-d-4*u-lw2, y=sy<0?cyp-d-4*u:cyp+d+th+4*u; if (free(x,y,lw2,th)) { pos=[x,y]; break; } }
    pos=pos||[cxp+d+4*u,cyp-d-4*u]; ctx.fillStyle='rgb(220,0,90)'; ctx.strokeStyle='#fff'; ctx.lineWidth=4*u; ctx.strokeText(lbl,pos[0],pos[1]); ctx.fillText(lbl,pos[0],pos[1]); }
  if (marker) { ctx.beginPath(); ctx.arc(cxp,cyp,9*u,0,2*Math.PI); ctx.fillStyle='rgba(220,0,90,.95)'; ctx.fill(); ctx.lineWidth=3.5*u; ctx.strokeStyle='#fff'; ctx.stroke(); }
  ctx.fillStyle='rgba(255,255,255,.9)'; ctx.fillRect(16*u,H-58*u,sbp+28*u,42*u); ctx.fillStyle='#111'; ctx.fillRect(30*u,H-28*u,sbp,5*u); ctx.font=`bold ${16*u}px sans-serif`; ctx.fillText(sb>=1000?(sb/1000)+' km':sb+' m',30*u,H-36*u);
  ctx.save(); ctx.translate(W-40*u,H-56*u); ctx.fillStyle='rgba(255,255,255,.9)'; ctx.fillRect(-22*u,-30*u,44*u,70*u); ctx.fillStyle='#111'; ctx.beginPath(); ctx.moveTo(0,-23*u); ctx.lineTo(10*u,9*u); ctx.lineTo(0,2*u); ctx.lineTo(-10*u,9*u); ctx.fill(); ctx.font=`bold ${16*u}px sans-serif`; ctx.textAlign='center'; ctx.fillText('N',0,31*u); ctx.restore();
  if (title) { ctx.fillStyle='rgba(255,255,255,.92)'; ctx.fillRect(12*u,12*u,tw+26*u,(subtitle?68:44)*u); ctx.fillStyle='#111'; ctx.font=`bold ${22*u}px ${F}`; ctx.fillText(title,25*u,42*u);
    if (subtitle) { ctx.font=`${16*u}px ${F}`; ctx.fillStyle='#333'; ctx.fillText(subtitle,25*u,67*u); } }
  if (lg) { const {lx,ly,lw,lh}=lg; ctx.font=`${15*u}px ${F}`;
    ctx.fillStyle='rgba(255,255,255,.93)'; ctx.fillRect(lx,ly,lw,lh); legend.forEach((l,i)=>{ ctx.fillStyle=l.color; ctx.fillRect(lx+10*u,ly+10*u+i*23*u,22*u,16*u); ctx.strokeStyle='#555'; ctx.lineWidth=1*u; ctx.strokeRect(lx+10*u,ly+10*u+i*23*u,22*u,16*u); ctx.fillStyle='#111'; ctx.fillText(l.label,lx+40*u,ly+23*u+i*23*u); }); }
  const foot=[attribution,note].filter(Boolean).join('  |  '); if (foot) { ctx.font=`${12*u}px sans-serif`; const aw=ctx.measureText(foot).width; ctx.fillStyle='rgba(255,255,255,.85)'; ctx.fillRect(W-aw-100*u,H-24*u,aw+12*u,18*u); ctx.fillStyle='#333'; ctx.fillText(foot,W-aw-94*u,H-10*u); }
};
LR.render = async (o) => {
  const {lat, lon, z=16, layers, grid=1, part=[0,0]} = o; const {ctx, W, H} = LR._frame(grid, part); const u=grid;
  const zEff = z + Math.log2(grid), ps = LR.pxSize(lat, zEff); let ok=0, fail=0;
  const vw=window.innerWidth, vh=window.innerHeight, x0=part[0]*vw, y0=part[1]*vh;
  const loaded = await Promise.all(layers.map(async L => {
    const tz = Math.min(Math.round(zEff), L.maxz ?? 18), scale = 2**(zEff-tz), ts = 256*scale, [xf,yf]=LR.tile(lat,lon,tz), ox=W/2-xf*ts, oy=H/2-yf*ts;
    const xs=Math.floor((x0-ox)/ts), xe=Math.floor((x0+vw-ox)/ts), ys=Math.floor((y0-oy)/ts), ye=Math.floor((y0+vh-oy)/ts), jobs=[];
    for (let tx=xs;tx<=xe;tx++) for (let ty=ys;ty<=ye;ty++) jobs.push(LR.loadImg(LR.tileUrl(L.url,tz,tx,ty), L.timeout||15000, !!L.noCors).then(r=>{ if(r.img) ok++; else fail++; return r.img?[r.img,tx,ty]:null; }));
    return {L, ts, ox, oy, got: await Promise.all(jobs)}; }));
  for (const {L, ts, ox, oy, got} of loaded) { ctx.save(); ctx.globalAlpha=L.opacity??1; ctx.globalCompositeOperation=L.blend||'source-over'; ctx.imageSmoothingEnabled=!L.pixelated;
    for (const g of got) if (g) ctx.drawImage(g[0], ox+g[1]*ts, oy+g[2]*ts, ts+0.5, ts+0.5); ctx.restore(); }
  LR._overlays(ctx, W, H, u, ps, o);
  LR._last = {lat, lon, zEff, W, H, grid, part, o};
  return {frame:[W,H], part, tiles_ok:ok, tiles_failed:fail, metres_per_frame_px:LR.r(ps,2), view_m:[Math.round(W*ps),Math.round(H*ps)]};
};
// vector overlay on the last LR.render frame: [{type:'point'|'line', coords, label, color, size, shape:'tri', width, font}]
LR.drawFeatures = (features, redrawOverlays=true) => {
  const L = LR._last, cv = document.querySelector('canvas'), ctx = cv.getContext('2d'), dpr = window.devicePixelRatio||1, vw=innerWidth, vh=innerHeight, u=L.grid;
  ctx.setTransform(dpr,0,0,dpr,-L.part[0]*vw*dpr,-L.part[1]*vh*dpr);
  const [cx,cy] = LR.tile(L.lat, L.lon, L.zEff), P = (lon,lat) => { const [x,y]=LR.tile(lat,lon,L.zEff); return [L.W/2+(x-cx)*256, L.H/2+(y-cy)*256]; };
  for (const f of features) {
    ctx.strokeStyle = f.color||'#c00'; ctx.fillStyle = f.color||'#c00'; ctx.lineWidth=(f.width||3)*u;
    if (f.type==='line') { if (f.dash) ctx.setLineDash(f.dash.map(v=>v*u)); for (const line of f.coords) { ctx.beginPath(); line.forEach((c,i)=>{ const [x,y]=P(c[0],c[1]); i?ctx.lineTo(x,y):ctx.moveTo(x,y); }); ctx.stroke(); } ctx.setLineDash([]); }
    else if (f.type==='poly') { ctx.beginPath(); for (const ring of f.coords) ring.forEach((c,i)=>{ const [x,y]=P(c[0],c[1]); i?ctx.lineTo(x,y):ctx.moveTo(x,y); });   // rings: [[lon,lat],…]; holes via even-odd
      if (f.fill) { ctx.fillStyle=f.fill; ctx.fill('evenodd'); } if (f.width!==0) ctx.stroke(); }
    else { const [x,y]=P(f.coords[0],f.coords[1]), sz=f.size ?? (f.shape==='tri' ? 9 : 6);   // size:0 = label only
      if (sz>0) { ctx.beginPath(); if (f.shape==='tri') { const s=sz*u; ctx.moveTo(x,y-s); ctx.lineTo(x+s,y+s*0.8); ctx.lineTo(x-s,y+s*0.8); ctx.closePath(); } else ctx.arc(x,y,sz*u,0,2*Math.PI); ctx.fill(); ctx.lineWidth=2*u; ctx.strokeStyle='#fff'; ctx.stroke(); }
      if (f.label) { const dx=sz>0?10*u:0; ctx.font=`bold ${(f.font||14)*u}px "Noto Sans JP",sans-serif`; ctx.lineWidth=4*u; ctx.strokeStyle='#fff'; ctx.strokeText(f.label,x+dx,y+5*u); ctx.fillStyle='#111'; ctx.fillText(f.label,x+dx,y+5*u); } } }
  if (redrawOverlays) LR._overlays(ctx, L.W, L.H, u, LR.pxSize(L.lat, L.zEff), {...L.o, rings:[], marker:L.o.marker!==false});
  return 'drawn '+features.length;
};
// Shaded relief + contours from LR.dem (3x3 smoothed, bilinear). Same grid/part mechanics as LR.render.
LR._prepDEM = () => { const d=LR.dem; if (d.atS) return; const W=d.W, E=d.E, S=new Float32Array(E.length);
  for (let y=1;y<W-1;y++) for (let x=1;x<W-1;x++) { let s=0; for (let j=-1;j<=1;j++) for (let i=-1;i<=1;i++) s+=E[(y+j)*W+x+i]; S[y*W+x]=s/9; }
  d.atS=(e,n)=>{ const fx=d.cx+e/d.ps, fy=d.cy-n/d.ps, x=Math.floor(fx), y=Math.floor(fy), ax=fx-x, ay=fy-y; if (x<1||y<1||x>=W-2||y>=W-2) return NaN; const i=y*W+x; return S[i]*(1-ax)*(1-ay)+S[i+1]*ax*(1-ay)+S[i+W]*(1-ax)*ay+S[i+W+1]*ax*ay; }; };
LR.renderDEM = (o={}) => {
  LR._prepDEM(); const {radius_m=1000, contour=5, grid=1, part=[0,0]} = o; const d=LR.dem, {ctx, W, H, vw, vh, dpr} = LR._frame(grid, part), u=grid, at=d.atS;
  const mpp = 2*radius_m/Math.min(W,H); let lo=1e9, hi=-1e9;
  for (let y=0;y<H;y+=8) for (let x=0;x<W;x+=8) { const v=at((x-W/2)*mpp,(H/2-y)*mpp); if (v<lo) lo=v; if (v>hi) hi=v; }
  const ramp=t=>{ const s=[[0,[48,110,70]],[.25,[120,165,90]],[.5,[214,205,130]],[.75,[200,150,95]],[1,[150,100,70]]]; for (let i=1;i<s.length;i++) if (t<=s[i][0]) { const a=s[i-1],b=s[i],q=(t-a[0])/(b[0]-a[0]); return a[1].map((c,k)=>c+(b[1][k]-c)*q); } return s[4][1]; };
  const pw=vw*dpr, ph=vh*dpr, img=ctx.createImageData(pw,ph), step=1/dpr, h=Math.max(2,mpp*2);
  for (let py=0;py<ph;py++) for (let px=0;px<pw;px++) { const x=part[0]*vw+px*step, y=part[1]*vh+py*step, e=(x-W/2)*mpp, n=(H/2-y)*mpp;
    const v=at(e,n), dx=(at(e+h,n)-at(e-h,n))/(2*h), dy=(at(e,n+h)-at(e,n-h))/(2*h);
    const sl=Math.atan(Math.hypot(dx,dy)), asp=Math.atan2(dy,-dx), zen=Math.PI/4, az=(360-315+90)*Math.PI/180; const hs=Math.max(0,Math.cos(zen)*Math.cos(sl)+Math.sin(zen)*Math.sin(sl)*Math.cos(az-asp));
    const c=ramp((v-lo)/(hi-lo||1)), f=0.35+0.85*hs, i=(py*pw+px)*4;
    const lvl=v/contour, frac=lvl-Math.floor(lvl), gpx=Math.hypot(dx,dy)*mpp/contour; const onC = Math.min(frac,1-frac) < gpx*0.6; const major = onC && Math.round(lvl)%5===0;
    let r=c[0]*f, g=c[1]*f, b=c[2]*f; if (onC) { const k=major?0.3:0.62; r*=k; g*=k; b*=k; }
    if (d.mask[Math.round(d.cy-n/d.ps)*d.W+Math.round(d.cx+e/d.ps)]) { r=105; g=155; b=225; }
    img.data[i]=r; img.data[i+1]=g; img.data[i+2]=b; img.data[i+3]=255; }
  ctx.save(); ctx.setTransform(1,0,0,1,0,0); ctx.putImageData(img,0,0); ctx.restore();
  const oo = {...o, legend:[{color:'rgb(105,155,225)',label:'water / no data'}, {color:'rgb(70,55,40)',label:`contours ${contour} m (bold ${contour*5} m)`}, ...(o.legend||[])], note:`relief ${LR.r(lo,0)}–${LR.r(hi,0)} m`};
  LR._overlays(ctx, W, H, u, mpp, oo);
  // register the frame so LR.drawFeatures can overlay vectors (zEff from metres per frame pixel)
  LR._last = {lat:d.lat, lon:d.lon, zEff:Math.log2(156543.03392*Math.cos(d.lat*D2R)/mpp), W, H, grid, part, o:oo};
  return {lo:LR.r(lo), hi:LR.r(hi), contour_m:contour, metres_per_frame_px:LR.r(mpp,2)};
};
// ---------- v1.4: societal, environmental and local-knowledge helpers ----------
// Overpass runner shared by the helpers below (tries three public endpoints)
// Public Overpass endpoints go down independently; the first one that answers is remembered (LR._opGood). Quick check: LR.overpassPing().
LR.OVERPASS = ['https://overpass-api.de/api/interpreter','https://overpass.openstreetmap.fr/api/interpreter','https://overpass.kumi.systems/api/interpreter','https://overpass.private.coffee/api/interpreter','https://maps.mail.ru/osm/tools/overpass/api/interpreter'];
LR.overpass = async (q, ms=70000) => { const err=[];
  for (const ep of (LR._opGood ? [LR._opGood, ...LR.OVERPASS.filter(e=>e!==LR._opGood)] : LR.OVERPASS)) {
    try { const r = await LR.fetchT(ep, {method:'POST', body:'data='+encodeURIComponent(q)}, ms); if (r.ok) { LR._opGood = ep; return await r.json(); } err.push(ep.split('/')[2]+':'+r.status); } catch(e) { err.push(ep.split('/')[2]+':'+String(e).slice(0,30)); } }
  throw new Error('overpass failed: '+err.join(', ')); };
LR.overpassPing = async () => { const o={}; await Promise.all(LR.OVERPASS.map(async ep=>{ const c=new AbortController(), t=setTimeout(()=>c.abort(),10000); try { const r=await fetch(ep+'?data='+encodeURIComponent('[out:json];node(1);out;'),{signal:c.signal}); o[ep.split('/')[2]]=r.status; if (r.ok && !LR._opGood) LR._opGood=ep; } catch(e) { o[ep.split('/')[2]]='timeout'; } finally { clearTimeout(t); } })); return o; };
LR._el = (lat, lon, el) => { const la=el.lat??el.center?.lat, lo=el.lon??el.center?.lon; if (la==null) return null; const t=el.tags||{};
  return {name:t['name:ja']||t.name||t['name:en']||t.ref||'(unnamed)', dist_km:LR.r(LR.dist(lat,lon,la,lo)/1000,2), dir:LR.compass(LR.bearing(lat,lon,la,lo)), lat:LR.r(la,5), lon:LR.r(lo,5), tags:t}; };
// Air quality: Open-Meteo / CAMS global reanalysis+forecast (hourly, ~2022-08 onward; ~40 km grid). Aggregates to monthly means and exceedance days.
LR.airQuality = async (lat, lon, start='2023-01-01', end=null) => {
  end = end || new Date(Date.now()-3*864e5).toISOString().slice(0,10);
  const v='pm2_5,pm10,nitrogen_dioxide,ozone,sulphur_dioxide,dust';
  const j = await (await LR.fetchT(`https://air-quality-api.open-meteo.com/v1/air-quality?latitude=${lat}&longitude=${lon}&hourly=${v}&start_date=${start}&end_date=${end}&timezone=auto`, {}, 60000)).json();
  if (!j.hourly) return {err:j.reason||'no data'};
  const H=j.hourly, days={};
  H.time.forEach((t,i)=>{ const d=t.slice(0,10); const o=days[d]=days[d]||{n:0,pm25:0,pm10:0,no2:0,o3max:0,so2:0,dust:0}; if (H.pm2_5[i]==null) return; o.n++; o.pm25+=H.pm2_5[i]; o.pm10+=H.pm10[i]; o.no2+=H.nitrogen_dioxide[i]; o.so2+=H.sulphur_dioxide[i]; o.dust=Math.max(o.dust,H.dust[i]||0); o.o3max=Math.max(o.o3max,H.ozone[i]); });
  const D=Object.entries(days).filter(([,o])=>o.n>=18).map(([d,o])=>({d, pm25:o.pm25/o.n, pm10:o.pm10/o.n, no2:o.no2/o.n, so2:o.so2/o.n, o3max:o.o3max, dust:o.dust}));
  const mean=k=>LR.r(D.reduce((s,x)=>s+x[k],0)/D.length,1), cnt=f=>D.filter(f).length, yrs=D.length/365.25;
  const M=Array.from({length:12},(_,m)=>{ const a=D.filter(x=>+x.d.slice(5,7)===m+1); return {m:m+1, pm25:LR.r(a.reduce((s,x)=>s+x.pm25,0)/a.length,1), o3max:LR.r(a.reduce((s,x)=>s+x.o3max,0)/a.length,0), dust_max:LR.r(Math.max(...a.map(x=>x.dust)),0)}; });
  const worst=[...D].sort((a,b)=>b.pm25-a.pm25).slice(0,5).map(x=>[x.d,LR.r(x.pm25,0)]);
  return {source:'Open-Meteo air-quality API (CAMS global, ~40 km grid; modelled, not measured)', period:`${D[0].d}..${D[D.length-1].d}`, days:D.length,
    mean_ugm3:{pm25:mean('pm25'), pm10:mean('pm10'), no2:mean('no2'), so2:mean('so2')},
    per_year:{pm25_over_15:LR.r(cnt(x=>x.pm25>15)/yrs,0), pm25_over_35:LR.r(cnt(x=>x.pm25>35)/yrs,0), o3_hour_over_120:LR.r(cnt(x=>x.o3max>120)/yrs,0), o3_hour_over_180:LR.r(cnt(x=>x.o3max>180)/yrs,0), dust_over_50:LR.r(cnt(x=>x.dust>50)/yrs,0)},
    months:M, worst_pm25_days:worst, guide:'WHO 2021: PM2.5 annual 5, 24-h 15 µg/m³; NO2 annual 10; Japan PM2.5 standard: annual 15, daily 35 µg/m³'}; };
// Nuisance / strategic / crowd-magnet facilities: nearest of each class within radius (default 30 km)
LR.facilities = async (lat, lon, radius=30000) => {
  const C = {military:'["landuse"="military"]', military_site:'["military"~"base|airfield|barracks|naval_base|range"]', prison:'["amenity"="prison"]', landfill:'["landuse"="landfill"]',
    waste_plant:'["amenity"="waste_disposal"]', incinerator:'["plant:source"="waste"]', wastewater:'["man_made"="wastewater_plant"]', crematorium:'["amenity"="crematorium"]', quarry:'["landuse"="quarry"]',
    power_plant:'["power"="plant"]', solar_farm:'["plant:source"="solar"]', wind_farm:'["plant:source"="wind"]', substation:'["power"="substation"]["voltage"~"[0-9]{6}"]', airport:'["aeroway"="aerodrome"]["iata"]', airfield:'["aeroway"="aerodrome"]',
    heliport:'["aeroway"="heliport"]', industrial_chem:'["industrial"~"chemical|oil|refinery|gas"]', storage_tanks:'["man_made"="storage_tank"]["content"~"oil|fuel|gas|chemical"]', dam:'["waterway"="dam"]', port:'["industrial"="port"]',
    stadium:'["leisure"="stadium"]', mall:'["shop"="mall"]', livestock:'["landuse"="farmyard"]', racetrack:'["leisure"="track"]["sport"~"motor"]', shooting_range:'["sport"="shooting"]', pachinko_gambling:'["leisure"~"adult_gaming_centre|amusement_arcade"]'};
  const q='[out:json][timeout:90];(' + Object.values(C).map(f=>`nwr${f}(around:${radius},${lat},${lon});`).join('') + ');out center tags;';
  const j = await LR.overpass(q, 95000), out={};
  for (const el of j.elements) { const e=LR._el(lat,lon,el); if (!e) continue; const t=e.tags;
    for (const [k,f] of Object.entries(C)) { const ok=[...f.matchAll(/\["([^"]+)"(=|~)"([^"]+)"\]/g)].every(([,a,op,b])=> t[a]!=null && (op==='=' ? t[a]===b : new RegExp(b).test(t[a]))); if (ok) (out[k]=out[k]||[]).push(e); } }
  for (const k in out) out[k]=out[k].sort((a,b)=>a.dist_km-b.dist_km).slice(0,3).map(({tags,...e})=>({...e, kind:tags.military||tags['plant:source']||tags.industrial||tags.content||tags.operator||undefined}));
  return {radius_km:radius/1000, nearest:out, none_within_radius:Object.keys(C).filter(k=>!out[k])}; };
// People and crowds: populated places (OSM place nodes with population) within radius; "people within X km" from tagged populations (rough);
// crowd magnets within 5 km (stations, shelters/assembly points, malls, stadiums, motorway exits, big attractions, campsites).
LR.crowd = async (lat, lon, radius=100000) => {
  const q=`[out:json][timeout:90];(node["place"~"^(city|town)$"](around:${radius},${lat},${lon});node["place"~"^(village|suburb|quarter|hamlet)$"]["population"](around:20000,${lat},${lon});`+
    `nwr["railway"="station"](around:5000,${lat},${lon});nwr["emergency"~"assembly_point|disaster_shelter"](around:5000,${lat},${lon});nwr["amenity"="shelter"]["shelter_type"~"disaster|emergency"](around:5000,${lat},${lon});`+
    `nwr["shop"="mall"](around:5000,${lat},${lon});nwr["leisure"="stadium"](around:5000,${lat},${lon});nwr["highway"="motorway_junction"](around:5000,${lat},${lon});nwr["tourism"~"theme_park|attraction|zoo"](around:5000,${lat},${lon});nwr["tourism"="camp_site"](around:5000,${lat},${lon});nwr["highway"="services"](around:5000,${lat},${lon}););out center tags;`;
  const j = await LR.overpass(q, 95000), places=[], magnets={};
  for (const el of j.elements) { const e=LR._el(lat,lon,el); if (!e) continue; const t=e.tags;
    if (t.place) { places.push({name:e.name, place:t.place, population:+String(t.population||'').replace(/[^0-9]/g,'')||null, dist_km:e.dist_km, dir:e.dir}); continue; }
    const k = t.railway?'station':t.emergency||t.shelter_type?'shelter_or_assembly':t.shop?'mall':t.leisure?'stadium':t.highway==='motorway_junction'?'motorway_exit':t.highway==='services'?'motorway_services':t.tourism==='camp_site'?'campsite':'attraction';
    (magnets[k]=magnets[k]||[]).push({name:e.name, dist_km:e.dist_km, dir:e.dir}); }
  for (const k in magnets) magnets[k]=magnets[k].sort((a,b)=>a.dist_km-b.dist_km).slice(0,4);
  places.sort((a,b)=>a.dist_km-b.dist_km);
  const within=r=>places.filter(p=>p.dist_km<=r&&p.population).reduce((s,p)=>s+p.population,0);
  const big=n=>places.filter(p=>p.population>=n).slice(0,3);
  return {source:'OpenStreetMap place nodes (population tags are incomplete; use census figures for the final numbers)', tagged_population_within_km:{10:within(10),25:within(25),50:within(50),100:within(100)},
    nearest_100k:big(1e5), nearest_1m:big(1e6), nearest_places:places.slice(0,8), crowd_magnets_5km:magnets}; };
// Escape-route redundancy: count distinct roads crossing rings around the site (graph-free proxy), plus bridges / tunnels on them within 5 km
LR.routes = async (lat, lon, rings=[500,1500,3000]) => {
  const R=Math.max(...rings)+500, cls='^(motorway|trunk|primary|secondary|tertiary|unclassified|residential|motorway_link|trunk_link|primary_link|secondary_link|tertiary_link)$';
  const j = await LR.overpass(`[out:json][timeout:90];way["highway"~"${cls}"](around:${R},${lat},${lon});out geom tags;`, 95000);
  const res={};
  for (const ring of rings) { const xs=new Map(); let major=0;
    for (const w of j.elements) { const g=w.geometry||[]; for (let i=1;i<g.length;i++) { const a=LR.dist(lat,lon,g[i-1].lat,g[i-1].lon)-ring, b=LR.dist(lat,lon,g[i].lat,g[i].lon)-ring;
      if (a*b<0) { const brg=Math.round(LR.bearing(lat,lon,g[i].lat,g[i].lon)/10)*10, key=(w.tags.name||w.tags.ref||w.id)+'@'+brg; if (!xs.has(key)) { xs.set(key,{road:w.tags.name||w.tags.ref||w.tags.highway, cls:w.tags.highway, dir:LR.compass(brg)}); if (/motorway|trunk|primary|secondary|tertiary/.test(w.tags.highway)) major++; } } } }
    res[ring]={crossings:xs.size, major_road_crossings:major, sample:[...xs.values()].slice(0,10)}; }
  const bridges=[], tunnels=[]; for (const w of j.elements) { if (!/motorway|trunk|primary|secondary|tertiary/.test(w.tags.highway)) continue; const c=w.geometry?.[Math.floor((w.geometry.length-1)/2)]; if (!c) continue; const d=LR.dist(lat,lon,c.lat,c.lon)/1000; if (d>5) continue;
    if (w.tags.bridge) bridges.push({name:w.tags.name||w.tags.ref||w.tags.highway, dist_km:LR.r(d,2), dir:LR.compass(LR.bearing(lat,lon,c.lat,c.lon))}); if (w.tags.tunnel) tunnels.push({name:w.tags.name||w.tags.ref||w.tags.highway, dist_km:LR.r(d,2)}); }
  bridges.sort((a,b)=>a.dist_km-b.dist_km);
  const near = j.elements.map(w=>({w, d:Math.min(...(w.geometry||[]).map(p=>LR.dist(lat,lon,p.lat,p.lon)))})).sort((a,b)=>a.d-b.d)[0];
  return {note:'distinct named roads crossing each ring (by road + 10° sector); low numbers at 500 m–1.5 km = few ways out', rings:res, bridges_on_main_roads_5km:bridges.slice(0,8), tunnels_5km:tunnels.slice(0,5),
    nearest_road:near?{name:near.w.tags.name||near.w.tags.ref||'', cls:near.w.tags.highway, dist_m:Math.round(near.d)}:null}; };
// Culture and local knowledge: shrines/temples/churches, historic sites, museums, viewpoints, attractions, onsen, local festivals tagged in OSM
LR.culture = async (lat, lon, radius=3000) => {
  const q=`[out:json][timeout:60];(nwr["amenity"="place_of_worship"](around:${radius},${lat},${lon});nwr["historic"](around:${radius},${lat},${lon});nwr["tourism"~"museum|viewpoint|attraction|artwork|gallery"](around:${radius},${lat},${lon});nwr["natural"~"peak|spring|waterfall|tree"]["name"](around:${radius},${lat},${lon});nwr["amenity"~"community_centre|townhall"](around:${radius},${lat},${lon});nwr["leisure"~"park|nature_reserve"]["name"](around:${radius},${lat},${lon}););out center tags;`;
  const j = await LR.overpass(q), out={};
  for (const el of j.elements) { const e=LR._el(lat,lon,el); if (!e) continue; const t=e.tags; if (e.name==='(unnamed)' && !t.historic) continue;
    const k=t.amenity==='place_of_worship'?(t.religion||'worship'):t.historic?'historic':t.tourism?t.tourism:t.natural?t.natural:t.amenity?t.amenity:t.leisure;
    (out[k]=out[k]||[]).push({name:e.name, dist_km:e.dist_km, dir:e.dir, detail:t.historic||t.denomination||t['name:en']||undefined}); }
  for (const k in out) out[k]=out[k].sort((a,b)=>a.dist_km-b.dist_km).slice(0,6);
  return {radius_km:radius/1000, items:out}; };
// Japan: designated emergency evacuation sites (GSI 指定緊急避難場所, skhb01–08 = flood, sediment, storm surge, earthquake, tsunami, large fire, inland flood, volcano). Native zoom 10.
LR.evacSites = async (lat, lon) => { const kinds=['flood','sediment','storm_surge','earthquake','tsunami','large_fire','inland_flood','volcano'], out={};
  await Promise.all(kinds.map(async (k,i)=>{ const f=await LR.geojsonTiles(`https://cyberjapandata.gsi.go.jp/xyz/skhb0${i+1}/{z}/{x}/{y}.geojson`, lat, lon, 10, 1);
    out[k]=f.map(x=>({name:x.properties.name||x.properties['名称'], addr:x.properties.address||x.properties['所在地'], dist_km:LR.r(LR.dist(lat,lon,x.geometry.coordinates[1],x.geometry.coordinates[0])/1000,2), dir:LR.compass(LR.bearing(lat,lon,x.geometry.coordinates[1],x.geometry.coordinates[0]))})).sort((a,b)=>a.dist_km-b.dist_km).slice(0,3); }));
  return out; };
// ---------- v1.5: future climate, fire weather + growing season, peaks (views), neighbours + cell masts ----------
// Open-Meteo with rate-limit handling. Requests are weighted (about days/14 x variables/10 x models) and the free tier allows about 600 weighted calls a minute,
// so run multi-decade requests one at a time (never in parallel jobs); on 'limit exceeded' wait 65 s and retry.
LR.omGet = async (url, ms=120000) => { for (let i=0;i<3;i++) { const j = await (await LR.fetchT(url, {}, ms)).json(); if (!j.error) return j; if (!/limit/i.test(j.reason||'')) throw new Error('open-meteo: '+j.reason); await new Promise(r=>setTimeout(r,65000)); } throw new Error('open-meteo: rate limit'); };
// Future climate: CMIP6 HighResMIP models via the Open-Meteo climate API (daily, ~10–50 km grids, 1950–2050).
// Delta method per model: (2041–2050 mean) − (1995–2014 mean, the IPCC AR6 baseline; HighResMIP future runs follow SSP5-8.5); report the ensemble mean and the model range. Model baselines are biased, so apply deltas to observed/ERA5 values.
LR.futureClimate = async (lat, lon, models=['MRI_AGCM3_2_S','EC_Earth3P_HR','MPI_ESM1_2_XR','CMCC_CM2_VHR4'], base=[1995,2014], fut=[2041,2050]) => {
  const vars='temperature_2m_max,temperature_2m_min,precipitation_sum,snowfall_sum';
  const get = async (y0,y1) => LR.omGet(`https://climate-api.open-meteo.com/v1/climate?latitude=${lat}&longitude=${lon}&start_date=${y0}-01-01&end_date=${y1}-12-31&models=${models.join(',')}&daily=${vars}`);
  const stats = (j, m) => { const d=j.daily, k=v=>d[`${v}_${m}`]||d[v]; const tx=k('temperature_2m_max'), tn=k('temperature_2m_min'), pr=k('precipitation_sum'), sn=k('snowfall_sum'); if (!tx) return null;
    const yrs={}; d.time.forEach((t,i)=>{ if (tx[i]==null) return; const y=t.slice(0,4), mo=+t.slice(5,7); const o=yrs[y]=yrs[y]||{n:0,tmean:0,hot30:0,hot35:0,tropn:0,frost:0,ice:0,pr:0,pr50:0,rx1:0,snow:0,augmax:0,augn:0,janmin:0,jann:0};
      o.n++; o.tmean+=(tx[i]+tn[i])/2; if (tx[i]>=30) o.hot30++; if (tx[i]>=35) o.hot35++; if (tn[i]>=25) o.tropn++; if (tn[i]<0) o.frost++; if (tx[i]<0) o.ice++;
      o.pr+=pr[i]||0; if ((pr[i]||0)>=50) o.pr50++; o.rx1=Math.max(o.rx1,pr[i]||0); o.snow+=sn?.[i]||0; if (mo===8) { o.augmax+=tx[i]; o.augn++; } if (mo===1) { o.janmin+=tn[i]; o.jann++; } });
    const Y=Object.values(yrs).filter(o=>o.n>=360), avg=f=>Y.reduce((s,o)=>s+f(o),0)/Y.length;
    return {years:Y.length, tmean:avg(o=>o.tmean/o.n), aug_tmax:avg(o=>o.augmax/o.augn), jan_tmin:avg(o=>o.janmin/o.jann), hot30:avg(o=>o.hot30), hot35:avg(o=>o.hot35), tropical_nights:avg(o=>o.tropn), frost:avg(o=>o.frost), ice:avg(o=>o.ice), precip:avg(o=>o.pr), pr50:avg(o=>o.pr50), rx1:avg(o=>o.rx1), snow_cm:avg(o=>o.snow)}; };
  const B = await get(...base); await new Promise(r=>setTimeout(r,65000)); const F = await get(...fut);   // one at a time: each request is weighted by days x models
  const per={}, keys=['tmean','aug_tmax','jan_tmin','hot30','hot35','tropical_nights','frost','ice','precip','pr50','rx1','snow_cm'];
  for (const m of models) { const b=stats(B,m), f=stats(F,m); if (!b||!f) continue; per[m]={base:Object.fromEntries(keys.map(k=>[k,LR.r(b[k],1)])), delta:Object.fromEntries(keys.map(k=>[k,LR.r(f[k]-b[k],1)]))}; }
  const ms=Object.keys(per), ens=Object.fromEntries(keys.map(k=>{ const v=ms.map(m=>per[m].delta[k]); return [k,{mean:LR.r(v.reduce((s,x)=>s+x,0)/v.length,1), min:Math.min(...v), max:Math.max(...v)}]; }));
  const rel=k=>{ const v=ms.map(m=>per[m].base[k]?100*per[m].delta[k]/per[m].base[k]:0); return LR.r(v.reduce((s,x)=>s+x,0)/v.length,0); };
  return {source:'Open-Meteo climate API (CMIP6 HighResMIP, daily); delta = '+fut.join('–')+' minus '+base.join('–'), grid_elev:B.elevation, models:ms, ensemble_delta:ens, precip_change_pct:rel('precip'), snow_change_pct:rel('snow_cm'), per_model:per}; };
// One ERA5 daily fetch → growing season (frost dates, frost-free days, GDD10) and fire weather (dry + windy days by month, dry spells).
LR.dailyExtras = async (lat, lon, y0=1995, y1=2024, tz='auto') => {
  const v='temperature_2m_max,temperature_2m_min,precipitation_sum,relative_humidity_2m_min,wind_gusts_10m_max,et0_fao_evapotranspiration';
  const j = await LR.omGet(`https://archive-api.open-meteo.com/v1/archive?latitude=${lat}&longitude=${lon}&start_date=${y0}-01-01&end_date=${y1}-12-31&daily=${v}&timezone=${tz}`);
  const d=j.daily, n=d.time.length, Y={};
  for (let i=0;i<n;i++) { const t=d.time[i], y=t.slice(0,4), mo=+t.slice(5,7), doy=Math.round((Date.parse(t)-Date.parse(y+'-01-01'))/864e5)+1; const o=Y[y]=Y[y]||{last0:null,first0:null,last2:null,first2:null,gdd:0,fire:Array(12).fill(0),dry:Array(12).fill(0),spell:0,maxspell:0,et0:0,pr:0,d25:0,d30:0,d35:0,tmax:-99};
    const tn=d.temperature_2m_min[i], tx=d.temperature_2m_max[i], pr=d.precipitation_sum[i]||0, rh=d.relative_humidity_2m_min[i], g=d.wind_gusts_10m_max[i]; if (tn==null) continue;
    if (mo<7) { if (tn<=0) o.last0=doy; if (tn<=-2) o.last2=doy; } else { if (tn<=0 && o.first0==null) o.first0=doy; if (tn<=-2 && o.first2==null) o.first2=doy; }
    if (mo>=4 && mo<=10) o.gdd+=Math.max(0,(tx+tn)/2-10);
    if (tx>=25) o.d25++; if (tx>=30) o.d30++; if (tx>=35) o.d35++; if (tx>o.tmax) o.tmax=tx;
    let p5=0; for (let k=Math.max(0,i-5);k<i;k++) p5+=d.precipitation_sum[k]||0;
    if (rh!=null && rh<30 && pr<1 && p5<5) { o.dry[mo-1]++; if (g>=40) o.fire[mo-1]++; }
    o.spell = pr<1 ? o.spell+1 : 0; o.maxspell=Math.max(o.maxspell,o.spell); o.et0+=d.et0_fao_evapotranspiration[i]||0; o.pr+=pr; }
  const ys=Object.values(Y), q=(a,p)=>{ const s=a.filter(x=>x!=null).sort((x,y)=>x-y); return s.length?s[Math.min(s.length-1,Math.floor(p*(s.length-1)+0.5))]:null; };
  const md=doy=>{ if (doy==null) return null; const dt=new Date(Date.UTC(2001,0,doy)); return dt.toISOString().slice(5,10); };
  const L0=ys.map(o=>o.last0), F0=ys.map(o=>o.first0), FF=ys.map(o=>o.first0&&o.last0?o.first0-o.last0-1:null);
  return {source:'Open-Meteo ERA5 archive daily '+y0+'–'+y1, grid_elev:j.elevation,
    growing:{last_frost_0C:{median:md(q(L0,.5)), late_1in10:md(q(L0,.9))}, first_frost_0C:{median:md(q(F0,.5)), early_1in10:md(q(F0,.1))},
      last_hard_frost_m2C:md(q(ys.map(o=>o.last2),.5)), first_hard_frost_m2C:md(q(ys.map(o=>o.first2),.5)), frost_free_days:{median:q(FF,.5), short_1in10:q(FF,.1)}, gdd10_apr_oct:{median:LR.r(q(ys.map(o=>o.gdd),.5),0)}},
    fire_weather:{rule:'day with min RH <30%, <1 mm rain and <5 mm in the previous 5 days; "windy" adds max gust ≥40 km/h', dry_days_per_month:ys[0].dry.map((_,m)=>LR.r(ys.reduce((s,o)=>s+o.dry[m],0)/ys.length,1)), dry_windy_days_per_month:ys[0].fire.map((_,m)=>LR.r(ys.reduce((s,o)=>s+o.fire[m],0)/ys.length,1)),
      worst_year_dry_windy:Math.max(...ys.map(o=>o.fire.reduce((s,x)=>s+x,0))), longest_dry_spell_days:{median:q(ys.map(o=>o.maxspell),.5), max:Math.max(...ys.map(o=>o.maxspell))}},
    water_balance:{precip_mm:LR.r(ys.reduce((s,o)=>s+o.pr,0)/ys.length,0), et0_mm:LR.r(ys.reduce((s,o)=>s+o.et0,0)/ys.length,0)},
    heat:(()=>{ const yk=Object.keys(Y), av=(k,f=()=>true)=>{ const s=yk.filter(f); return LR.r(s.reduce((a,y)=>a+Y[y][k],0)/s.length,1); };
      return {d25:av('d25'), d30:av('d30'), d35:av('d35'), d30_first_decade:av('d30',y=>+y<y0+10), d30_last_decade:av('d30',y=>+y>y1-10), record_max:LR.r(Math.max(...yk.map(y=>Y[y].tmax)),1)}; })()}; };
// Views, step 1: named peaks (OSM natural=peak with name + ele) within radius that rise above −1° from the eye (curvature + refraction k=0.13),
// keeping the 3 highest-appearing per degree of azimuth. eye = ground + 1.6 m (pass horizon.json eye_elev; falls back to LR.dem, then Open-Meteo's 90 m DEM).
LR.peaks = async (lat, lon, radius=150000, minEle=800, eye=null) => {
  if (eye == null) eye = LR.dem && Math.abs(LR.dem.lat-lat)<1e-6 ? LR.dem.at(0,0) + 1.6 : (await (await LR.fetchT(`https://api.open-meteo.com/v1/elevation?latitude=${lat}&longitude=${lon}`)).json()).elevation[0] + 1.6;
  const j = await LR.overpass(`[out:json][timeout:120];node["natural"="peak"]["ele"]["name"](around:${radius},${lat},${lon});out;`, 125000);
  const P = j.elements.map(e=>({name:e.tags['name:ja']||e.tags.name, name_en:e.tags['name:en']||e.tags['name:ja-Latn']||null, ele:parseFloat(String(e.tags.ele).replace(',','.').replace(/[^0-9.]/g,'')), lat:LR.r(e.lat,5), lon:LR.r(e.lon,5)}))
    .filter(p=>p.ele>=minEle && p.ele<9000).map(p=>{ const d=LR.dist(lat,lon,p.lat,p.lon); return {...p, dist_km:LR.r(d/1000,2), az:LR.r(LR.bearing(lat,lon,p.lat,p.lon),2), alt:LR.r(Math.atan2(p.ele-d*d/(2*6371000)*(1-0.13)-eye, d)*180/Math.PI,3)}; })
    .filter(p=>p.alt>-1);
  const bins={}; for (const p of P) (bins[Math.floor(p.az)]=bins[Math.floor(p.az)]||[]).push(p);
  const keep=[]; for (const b in bins) keep.push(...bins[b].sort((x,y)=>y.alt-x.alt).slice(0,3));
  return {osm_peaks:j.elements.length, eye:LR.r(eye,1), candidates:keep.length, peaks:keep}; };
// Views, step 2: far skyline. Highest terrain angle in distance bands along 720 rays (0.5°) out to R, from GSI DEM text tiles (Japan, src 'gsi')
// or AWS Terrarium PNG tiles (anywhere, src 'terrarium'). With o.peaks (from LR.peaks) also returns each peak's visibility margin = its angle minus the
// highest terrain in front of it (< 0 hidden). Save the whole result as data/skyline.json for scripts/views.py.
LR.skyline = async (lat, lon, o={}) => {
  const z=o.z??10, R=o.R??152000, src=o.src??'gsi', bands=o.bands??[[1000,4000],[4000,12000],[12000,30000],[30000,60000],[60000,150000]];
  const [xf,yf]=LR.tile(lat,lon,z), ps=LR.pxSize(lat,z), rt=Math.ceil(R/ps/256), x0=Math.floor(xf)-rt, y0=Math.floor(yf)-rt, nT=2*rt+1, W=nT*256, E=new Float32Array(W*W).fill(NaN); let fail=0, miss=0;
  await Promise.all(Array.from({length:nT*nT},(_,k)=>(async()=>{ const a=k%nT, b=(k/nT)|0, put=(rr,kk,v)=>{ E[(b*256+rr)*W+a*256+kk]=v; };
    if (src==='terrarium') { let r={}; for (let t=0;t<4&&!r.img;t++) { if (t) await new Promise(f=>setTimeout(f,400*t)); r=await LR.loadImg(`https://s3.amazonaws.com/elevation-tiles-prod/terrarium/${z}/${x0+a}/${y0+b}.png`, 60000); }   // retries: an image error is often transient
      if (!r.img) { if (r.status==='missing') miss++; else fail++; return; }
      const c=document.createElement('canvas'); c.width=c.height=256; const g=c.getContext('2d'); g.drawImage(r.img,0,0); const d=g.getImageData(0,0,256,256).data;
      for (let i=0;i<65536;i++) put((i/256)|0, i%256, d[i*4]*256+d[i*4+1]+d[i*4+2]/256-32768); return; }
    try { const r=await LR.fetchT(`https://cyberjapandata.gsi.go.jp/xyz/dem/${z}/${x0+a}/${y0+b}.txt`,{},60000); if (!r.ok) { if (r.status===404) miss++; else fail++; return; }
      const rows=(await r.text()).trim().split('\n'); for (let rr=0;rr<256;rr++) { const c=rows[rr].split(','); for (let kk=0;kk<256;kk++) put(rr,kk,c[kk]==='e'?0:+c[kk]); } } catch(e) { fail++; } })()));
  const cx=(xf-x0)*256, cy=(yf-y0)*256, D2R=Math.PI/180, RE=6371000;
  const eye = o.eye ?? ((LR.dem && Math.abs(LR.dem.lat-lat)<1e-6 ? LR.dem.at(0,0) : E[Math.round(cy)*W+Math.round(cx)]) + 1.6);
  const ray=(az,r0,r1)=>{ const s=Math.sin(az*D2R), c=Math.cos(az*D2R); let best=-90; for (let r=r0; r<=r1; r+=ps/2) { const x=cx+s*r/ps, y=cy-c*r/ps; if (x<0||y<0||x>=W-1||y>=W-1) break;
      const ix=Math.floor(x), iy=Math.floor(y), fx=x-ix, fy=y-iy, h=E[iy*W+ix]*(1-fx)*(1-fy)+E[iy*W+ix+1]*fx*(1-fy)+E[(iy+1)*W+ix]*(1-fx)*fy+E[(iy+1)*W+ix+1]*fx*fy; if (isNaN(h)) continue;
      const ang=Math.atan2(h - r*r/(2*RE)*(1-0.13) - eye, r)/D2R; if (ang>best) best=ang; } return best; };
  const prof=[]; for (let az=0; az<360; az+=0.5) prof.push(bands.map(([a,b])=>ray(az,a,b)));
  let peaks=null;
  if (o.peaks) { const best={}; for (const p of o.peaks) { const D=p.dist_km*1000, ang=Math.atan2(p.ele-D*D/(2*RE)*(1-0.13)-eye, D)/D2R, m=ang-ray(p.az,1000,D-Math.max(600,D*0.02)); if (m<-0.3) continue;
      (best[Math.floor(p.az*2)]=best[Math.floor(p.az*2)]||[]).push([p.name, p.name_en||'', p.ele, p.dist_km, p.az, LR.r(ang,2), LR.r(m,2)]); }
    peaks=[]; for (const k in best) peaks.push(...best[k].sort((a,b)=>b[5]-a[5]).slice(0,2)); peaks.sort((a,b)=>a[4]-b[4]); }
  return {src, z, ps:LR.r(ps,1), eye:LR.r(eye,1), tiles:nT*nT, fail, miss, bands, prof_txt:prof.map(r=>r.map(v=>v<=-89?'x':v.toFixed(2)).join(',')).join(';'),
    peaks_fields:['name','name_en','ele_m','dist_km','az_deg','apparent_alt_deg','margin_deg'], peaks}; };
// Japan: buildings from GSI 基盤地図情報 (experimental_fgd z18 GeoJSON; 1:25,000-level outlines, dated) — far more complete than OSM in rural Japan.
LR.buildingsFGD = async (lat, lon, radius=500) => {
  const [xf,yf]=LR.tile(lat,lon,18), tw=40075016.686*Math.cos(lat*Math.PI/180)/2**18, R=Math.ceil(radius/tw)+1, x0=Math.floor(xf), y0=Math.floor(yf), G={}; let fail=0;
  await Promise.all([...Array((2*R+1)**2).keys()].map(async i=>{ const dx=i%(2*R+1)-R, dy=Math.floor(i/(2*R+1))-R;
    try { const r=await LR.fetchT(`https://cyberjapandata.gsi.go.jp/xyz/experimental_fgd/18/${x0+dx}/${y0+dy}.geojson`,{},30000); if (!r.ok) { if (r.status!==404) fail++; return; } const j=await r.json();
      for (const f of j.features) { const c=f.properties.class; if (c!=='BldL' && c!=='BldA') continue; const g=G[f.properties.fid]=G[f.properties.fid]||{type:f.properties.type, pts:[], date:f.properties.lfSpanFr};
        const co=f.geometry.type==='LineString'?f.geometry.coordinates:f.geometry.type==='Polygon'?f.geometry.coordinates[0]:f.geometry.coordinates.flat(); g.pts.push(...co); } } catch(e) { fail++; } }));
  const B=Object.values(G).map(g=>{ const n=g.pts.length, cx=g.pts.reduce((s,p)=>s+p[0],0)/n, cy=g.pts.reduce((s,p)=>s+p[1],0)/n;
    return {type:g.type, d:LR.dist(lat,lon,cy,cx), edge:Math.min(...g.pts.map(p=>LR.dist(lat,lon,p[1],p[0]))), az:LR.bearing(lat,lon,cy,cx), date:g.date}; }).sort((a,b)=>a.d-b.d);
  const cnt=r=>B.filter(b=>b.d<=r).length, types={}, dates={}; B.filter(b=>b.d<=radius).forEach(b=>{ types[b.type]=(types[b.type]||0)+1; dates[b.date]=(dates[b.date]||0)+1; });
  const sect={}; B.filter(b=>b.d<=250).forEach(b=>{ const k=['N','NE','E','SE','S','SW','W','NW'][Math.round(b.az/45)%8]; sect[k]=(sect[k]||0)+1; });
  return {source:'GSI 基盤地図情報 building outlines (experimental_fgd z18)', tiles_failed:fail, buildings_within_m:{50:cnt(50),100:cnt(100),250:cnt(250),[radius]:cnt(radius)},
    nearest:B.slice(0,8).map(b=>({d:Math.round(b.d), edge:Math.round(b.edge), dir:LR.compass(b.az), type:b.type})), types, data_dates:dates, within_250_by_sector:sect}; };
// Noise sources: nearest motorways / trunk / primary roads and railways (point-to-segment distance, bearing, OSM lanes/maxspeed) within radius.
// Japan: also a GSI elevation profile toward the nearest motorway (is the road below, level or screened by a ridge?). Feed the distance to scripts/noise.py.
LR.noiseSources = async (lat, lon, radius=3000, profile=true) => {
  const j = await LR.overpass(`[out:json][timeout:90];(way["highway"~"^(motorway|trunk|primary)$"](around:${radius},${lat},${lon});way["railway"="rail"](around:${radius*2},${lat},${lon});nwr["highway"="services"](around:${radius},${lat},${lon}););out geom tags;`, 95000);
  const k=Math.cos(lat*Math.PI/180), near=w=>{ let best=1e9, bp=null; const g=w.geometry||[]; for (let i=1;i<g.length;i++) { const ax=(g[i-1].lon-lon)*111320*k, ay=(g[i-1].lat-lat)*110540, bx=(g[i].lon-lon)*111320*k, by=(g[i].lat-lat)*110540, dx=bx-ax, dy=by-ay, L=dx*dx+dy*dy;
      let t=L?-(ax*dx+ay*dy)/L:0; t=Math.max(0,Math.min(1,t)); const px=ax+t*dx, py=ay+t*dy, d=Math.hypot(px,py); if (d<best) { best=d; bp=[px,py]; } } return {d:Math.round(best), az:bp?Math.round((Math.atan2(bp[0],bp[1])*180/Math.PI+360)%360):null}; };
  const roads={}, rails={}, services=[];
  for (const e of j.elements) { const t=e.tags||{};
    if (e.type==='way' && t.highway && t.highway!=='services') { const n=near(e), key=(t.name||t.ref||t.highway)+'|'+t.highway; if (!roads[key]||roads[key].d>n.d) roads[key]={...n, dir:LR.compass(n.az), name:t.name||'', ref:t.ref||'', cls:t.highway, lanes:t.lanes||null, maxspeed:t.maxspeed||null, cutting:t.cutting||null, embankment:t.embankment||null, bridge:t.bridge||null}; }
    else if (e.type==='way' && t.railway==='rail') { const n=near(e), key=t.name||t.operator||'rail'; if (!rails[key]||rails[key].d>n.d) rails[key]={...n, dir:LR.compass(n.az), name:t.name||'', usage:t.usage||'', electrified:t.electrified||''}; }
    else if (t.highway==='services') { const la=e.lat??e.center?.lat??e.geometry?.[0]?.lat, lo=e.lon??e.center?.lon??e.geometry?.[0]?.lon; if (la!=null) services.push({name:t.name||'', d:Math.round(LR.dist(lat,lon,la,lo)), dir:LR.compass(LR.bearing(lat,lon,la,lo))}); } }
  const R=Object.values(roads).sort((a,b)=>a.d-b.d), out={roads:R.slice(0,8), rails:Object.values(rails).sort((a,b)=>a.d-b.d).slice(0,4), services:services.sort((a,b)=>a.d-b.d).slice(0,4)};
  const m=R.find(r=>r.cls==='motorway');
  if (profile && m) { const pts=[]; for (let r=0; r<=m.d+60; r+=Math.max(25,Math.round(m.d/12))) { const a=m.az*Math.PI/180, la=lat+r*Math.cos(a)/110540, lo=lon+r*Math.sin(a)/(111320*k);
      try { const q=await (await LR.fetchT(`https://cyberjapandata2.gsi.go.jp/general/dem/scripts/getelevation.php?lon=${lo}&lat=${la}&outtype=JSON`)).json(); pts.push([r, q.elevation]); } catch(e) { pts.push([r, null]); } }
    out.profile_to_motorway={az:m.az, points:pts, note:'ground elevation (m) every step from the site toward the nearest motorway point (GSI elevation API; Japan only)'}; }
  return out; };
// Neighbours (OSM buildings within 500 m) and mobile masts within 5 km (coverage proxy).
LR.neighbours = async (lat, lon, radius=500) => {
  const q=`[out:json][timeout:90];(way["building"](around:${radius},${lat},${lon});nwr["man_made"~"^(mast|tower|communications_tower)$"](around:5000,${lat},${lon});nwr["communication:mobile_phone"="yes"](around:5000,${lat},${lon}););out center tags;`;
  const j = await LR.overpass(q, 95000), B=[], M=[];
  for (const el of j.elements) { const e=LR._el(lat,lon,el); if (!e) continue; const t=e.tags;
    if (t.building) B.push({d:e.dist_km*1000, dir:e.dir, type:t.building});
    else if (/communication|mobile/.test((t['tower:type']||'')+(t['communication:mobile_phone']||'')+(t.man_made||'')) || t['communication:mobile_phone']) M.push({name:e.name, dist_km:e.dist_km, dir:e.dir, operator:t.operator||t['operator:ja']||null, height:t.height||null}); }
  B.sort((a,b)=>a.d-b.d); const cnt=r=>B.filter(b=>b.d<=r).length, types={}; B.forEach(b=>types[b.type]=(types[b.type]||0)+1);
  return {note:'OSM buildings (coverage varies; check against the aerial photo); masts = OSM communication towers', buildings_within_m:{50:cnt(50),100:cnt(100),250:cnt(250),500:cnt(500)}, nearest_building:B[0]?{dist_m:Math.round(B[0].d), dir:B[0].dir, type:B[0].type}:null,
    building_types:types, masts_5km:M.sort((a,b)=>a.dist_km-b.dist_km).slice(0,8), masts_count_5km:M.length}; };
LR.hideUI = () => { const s=document.createElement('style'); s.textContent='#header,.gsi_header,#gsi-leaflet-control-zoom,.leaflet-control-container,#footer,.footer,.gsi-footer{display:none!important}'; document.head.appendChild(s); return 'ok'; };
return 'LR loaded';
})();

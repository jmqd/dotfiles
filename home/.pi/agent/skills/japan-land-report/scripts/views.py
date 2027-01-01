#!/usr/bin/env python3
# /// script
# requires-python = ">=3.12"
# dependencies = ["matplotlib==3.10.7"]
# ///
"""Views and skyline: a labelled 360° panorama of the terrain seen from the site, and where the sun meets that skyline.

usage: views.py RUN_DIR
needs  data/skyline.json        the result of LR.skyline with peaks: prof_txt holds 720 rows 'b1,b2,b3,b4,b5' joined by ';' for az 0, 0.5 … 359.5,
                                the highest terrain angle (deg above the eye) in the distance bands 1–4, 4–12, 12–30, 30–60 and 60–150 km
       data/horizon.json        optional, [[az, angle, dist_m], ...]; used as the near layer where the horizon is closer than 4 km
       inputs.json              lat, lon, tz_hours, sun_year
writes img/panorama.png, data/views.json
Bare earth: trees and buildings are not in the DEM, so the view is what a cleared site (or an upper floor above the trees) would see.
"""
import json, logging, math, sys, datetime as dt
from pathlib import Path
from zoneinfo import ZoneInfo
sys.path.insert(0, str(Path(__file__).parent))
from sun import solar
import matplotlib; matplotlib.use('Agg'); import matplotlib.pyplot as plt

logging.getLogger('matplotlib.font_manager').setLevel(logging.ERROR)   # the font list is a set of alternatives
plt.rcParams['font.family'] = ['Noto Sans CJK JP', 'Noto Sans JP', 'Hiragino Sans', 'Yu Gothic', 'DejaVu Sans']
INK, INK2, MUTED, GRID, AXIS = '#0b0b0b', '#52514e', '#898781', '#e1e0d9', '#c3c2b7'
BANDS = ['1–4 km', '4–12 km', '12–30 km', '30–60 km', '60–150 km']
FILL = ['#1c5cab', '#3987e5', '#6da7ec', '#9ec5f4', '#cde2fb']      # near → far: one blue ramp, far = lighter (aerial perspective)
SUN = '#eb6834'
# English labels and priority for well-known peaks (key: Japanese name, minimum elevation to disambiguate)
KNOWN = [('剣ヶ峰', 3700, 'Mt Fuji', 10), ('北岳', 3100, 'Kita-dake', 9), ('駒ヶ岳', 2900, 'Kai-Komagatake', 9), ('赤岳', 2800, 'Aka-dake', 9),
         ('観音ヶ岳', 2800, 'Kannon-ga-take', 8), ('薬師ヶ岳', 2700, 'Yakushi-ga-take', 7), ('地蔵ヶ岳', 2700, 'Jizō-ga-take', 7), ('金峰山', 2500, 'Kinpu-san', 8),
         ('瑞牆山', 2200, 'Mizugaki-yama', 8), ('権現岳', 2700, 'Gongen-dake', 7), ('編笠山', 2520, 'Amigasa-yama', 7), ('鋸岳', 2600, 'Nokogiri-dake', 7),
         ('茅ヶ岳', 1700, 'Kaya-ga-take', 7), ('金ヶ岳', 1750, 'Kana-ga-take', 5), ('三ツ峠山', 1780, 'Mitsutōge-yama', 6), ('黒岳', 1790, 'Kuro-dake', 5),
         ('甘利山', 1700, 'Amari-yama', 6), ('千頭星山', 2100, 'Sentōboshi-yama', 5), ('入笠山', 1900, 'Nyūkasa-yama', 6), ('小川山', 2400, 'Ogawa-yama', 5),
         ('飯盛山', 1600, 'Meshimori-yama', 5), ('横尾山', 1800, 'Yokoo-yama', 4), ('日向山', 1600, 'Hinata-yama', 4), ('雨乞岳', 2000, 'Amagoi-dake', 4),
         ('三ッ頭', 2500, 'Mitsugashira', 5), ('西岳', 2390, 'Nishi-dake', 4), ('毛無山', 1900, 'Kenashi-yama', 5), ('高嶺', 2700, 'Takane', 4),
         ('アサヨ峰', 2700, 'Asayo-mine', 5), ('辻山', 2500, 'Tsuji-yama', 4), ('節刀ヶ岳', 1700, 'Settō-ga-take', 4), ('釜無山', 2100, 'Kamanashi-yama', 4),
         ('天女山', 1500, 'Tennyo-san', 3), ('牛首山', 2200, 'Ushikubi-yama', 3), ('鞍掛山', 2000, 'Kurakake-yama', 3), ('曲岳', 1600, 'Magari-dake', 3)]

def known(name, ele):
    for n, mn, en, pr in KNOWN:
        if name == n and ele >= mn: return en, pr
    if name and name.isascii():                                      # outside Japan (OSM names already English): rank by elevation
        return None, (6 if ele >= 2500 else 4 if ele >= 2000 else 2 if ele >= 1500 else 1)
    return None, 0

def load(run):
    S = json.loads((run / 'data' / 'skyline.json').read_text())
    rows = S['prof_txt'].split(';')
    B = [[float(v) if v != 'x' else -90.0 for v in r.split(',')] for r in rows]
    az = [i * 0.5 for i in range(len(B))]
    near = [-90.0] * len(B)
    hp = run / 'data' / 'horizon.json'
    if hp.exists():
        h = {int(a): (ang, d) for a, ang, d in json.loads(hp.read_text())['horizon']}
        for i, a in enumerate(az):
            ang, d = h[int(a) % 360]
            if d < 4000: near[i] = ang
    peaks = [dict(zip(S['peaks_fields'], p)) for p in S['peaks']]
    return az, B, near, peaks, f"{S['src'].upper()} DEM z{S['z']}"

def skyline(B, near):
    return [max(max(b), n) for b, n in zip(B, near)]

def sky_at(sky, a):
    i = (a % 360) / 0.5; i0 = int(math.floor(i)) % len(sky); i1 = (i0 + 1) % len(sky); f = i - math.floor(i)
    return sky[i0] * (1 - f) + sky[i1] * f

def sun_events(lat, lon, tz, year, sky):
    """For every day: sunrise / sunset over the terrain skyline (sun centre crosses it), azimuth and local time.
    tz = IANA name (daylight saving applied) or a fixed UTC offset in hours."""
    zi = ZoneInfo(tz) if isinstance(tz, str) else dt.timezone(dt.timedelta(hours=tz)); out = []
    d = dt.date(year, 1, 1)
    while d.year == year:
        start = dt.datetime(d.year, d.month, d.day, tzinfo=zi); prev = None; rise = sset = None
        for m in range(180, 1410):                                   # 03:00–23:30 (high-latitude summer, daylight saving)
            t = start + dt.timedelta(minutes=m); _, aa, z = solar(lat, lon, t.astimezone(dt.timezone.utc))
            up = aa > sky_at(sky, z)
            if prev is not None:
                if up and not prev and rise is None: rise = (t, z, aa)
                if prev and not up: sset = (t, z, aa)
            prev = up
        out.append((d, rise, sset)); d += dt.timedelta(days=1)
    return out

def main(run):
    run = Path(run); inp = json.loads((run / 'inputs.json').read_text())
    az, B, near, peaks, src = load(run)
    for i in range(len(B)): B[i][0] = max(B[i][0], near[i])           # near field (5 m DEM) joins the 1–4 km layer
    sky = skyline(B, near)
    for p in peaks:
        en, pr = known(p['name'], p['ele_m']); p['label_en'] = en or (p['name_en'] or None); p['priority'] = pr
    vis = [p for p in peaks if p['margin_deg'] >= 0]
    # ---- sun on the skyline ----
    ev = sun_events(inp['lat'], inp['lon'], inp.get('tz') or inp.get('tz_hours', 9), inp.get('sun_year', dt.date.today().year), sky)
    key = {'Mar 20': (3, 20), 'Jun 21': (6, 21), 'Sep 23': (9, 23), 'Dec 22': (12, 22)}
    sunkey = {}
    for lab, (mo, da) in key.items():
        for d, r, s in ev:
            if d.month == mo and d.day == da:
                sunkey[lab] = {'rise_time': r[0].strftime('%H:%M') if r else None, 'rise_az': round(r[1], 1) if r else None, 'rise_alt': round(r[2], 1) if r else None,
                               'set_time': s[0].strftime('%H:%M') if s else None, 'set_az': round(s[1], 1) if s else None, 'set_alt': round(s[2], 1) if s else None}
    diamonds = {}
    for p in [p for p in vis if p['margin_deg'] >= 0.15 and p['ele_m'] >= 1500]:
        for d, r, s in ev:
            for kind, e in (('sunrise', r), ('sunset', s)):
                if e and abs(((e[1] - p['az_deg'] + 180) % 360) - 180) <= 0.35 and abs(e[2] - p['apparent_alt_deg']) <= 0.6:
                    diamonds.setdefault((p['name'], p['ele_m'], kind), []).append(d)
    dia = []
    for (n, ele, kind), ds in diamonds.items():
        ds = sorted(ds); spans = []; s0 = prev = ds[0]
        for d in ds[1:]:
            if (d - prev).days > 2: spans.append((s0, prev)); s0 = d
            prev = d
        spans.append((s0, prev))
        en, _ = known(n, ele)
        dia.append({'peak': n, 'peak_en': en, 'ele_m': ele, 'event': kind, 'dates': [f"{a.strftime('%b %d')}–{b.strftime('%b %d')}" if a != b else a.strftime('%b %d') for a, b in spans]})
    dia.sort(key=lambda x: -x['ele_m'])
    # ---- panorama ----
    strips = [(0, 120), (120, 240), (240, 360)]
    ymin = math.floor(min(min(r) for r in B if min(r) > -89) * 2) / 2 - 0.5; ymax = max(sky) + 8
    fig, axs = plt.subplots(3, 1, figsize=(11, 8.6), dpi=170)
    for ax, (a0, a1) in zip(axs, strips):
        idx = [i for i, a in enumerate(az) if a0 <= a <= a1]; xs = [az[i] for i in idx]
        if a1 == 360: idx.append(0); xs.append(360.0)
        for k in range(4, -1, -1):                                   # far → near
            ys = [B[i][k] if B[i][k] > -89 else ymin for i in idx]
            ax.fill_between(xs, ys, ymin, color=FILL[k], lw=0, zorder=2 + (4 - k))
        ax.plot(xs, [sky[i] for i in idx], color=INK, lw=0.6, zorder=9)
        ax.axhline(0, color=MUTED, lw=0.6, ls=(0, (4, 3)), zorder=10)
        # labels: priority first, then elevation; keep ≥1.25° apart
        cand = sorted([p for p in vis if a0 <= p['az_deg'] < a1 and (p['priority'] > 0 or (p['ele_m'] >= 2500 and len(p['name']) <= 4))], key=lambda p: (-p['priority'], -p['ele_m']))
        placed = []
        for p in cand:
            if any(abs(p['az_deg'] - q['az_deg']) < 1.25 for q in placed): continue
            placed.append(p)
        for p in placed:
            x = p['az_deg']; ytop = max(sky_at(sky, x + dx) for dx in (-0.6, -0.3, 0, 0.3, 0.6)); yl = ytop + 0.55
            fuji = p['name'] == '剣ヶ峰' and p['ele_m'] > 3700
            ax.plot([x, x], [p['apparent_alt_deg'] + 0.08, yl - 0.1], color=INK2, lw=0.45, zorder=12)
            nm = '富士山' if fuji else p['name']
            en = (known(p['name'], p['ele_m'])[0] if not fuji else 'Mt Fuji') or ''
            if p['name'].isascii(): en = ''                            # English OSM name: no second label
            txt = f"{nm} {en} {p['ele_m']:,.0f}".replace('  ', ' ')
            ax.text(x, yl, txt, rotation=90, ha='center', va='bottom', fontsize=6.6 if fuji else 5.6, color=INK, fontweight='bold' if fuji or p['priority'] >= 8 else 'normal', zorder=12)
        # sun on the skyline at solstices / equinox (labels merged when two dates share an azimuth)
        pts = []
        for lab, e in sunkey.items():
            for kind in ('rise', 'set'):
                z, al = e.get(f'{kind}_az'), e.get(f'{kind}_alt')
                if z is None or not (a0 <= z < a1): continue
                m = next((q for q in pts if q['kind'] == kind and abs(q['z'] - z) < 1.5), None)
                if m: m['labs'].append(f"{lab} {e[f'{kind}_time']}")
                else: pts.append({'kind': kind, 'z': z, 'al': al, 'labs': [f"{lab} {e[f'{kind}_time']}"]})
        for q in pts:
            ax.scatter([q['z']], [q['al']], s=26, color=SUN, edgecolor='white', linewidths=0.8, zorder=13)
            ha = 'left' if q['z'] - a0 < 4 else ('right' if a1 - q['z'] < 4 else 'center')
            ax.annotate(f"sun{q['kind']}\n" + '\n'.join(q['labs']), (q['z'], q['al']), xytext=(0, -9), textcoords='offset points', ha=ha, va='top', fontsize=5.6, color='white', zorder=13,
                        bbox=dict(boxstyle='round,pad=0.25', fc='#0d366b', ec='none', alpha=0.85))
        ax.set_xlim(a0, a1); ax.set_ylim(ymin, ymax)
        ticks = list(range(a0, a1 + 1, 10)); names = {0: 'N', 45: 'NE', 90: 'E', 135: 'SE', 180: 'S', 225: 'SW', 270: 'W', 315: 'NW', 360: 'N'}
        ax.set_xticks(ticks); ax.set_xticklabels([f"{names[t]}\n{t % 360}°" if t in names else f"{t % 360}°" for t in ticks], fontsize=6.5, color=INK2)
        ax.set_yticks([v for v in range(int(math.ceil(ymin)), int(ymax) + 1, 2)]); ax.tick_params(axis='y', labelsize=6.5, colors=INK2)
        ax.set_ylabel('degrees above eye', fontsize=6.5, color=INK2)
        for sp in ('top', 'right'): ax.spines[sp].set_visible(False)
        for sp in ('left', 'bottom'): ax.spines[sp].set_color(AXIS)
        ax.set_aspect('auto')
    handles = [plt.Rectangle((0, 0), 1, 1, color=c) for c in FILL] + [plt.Line2D([], [], marker='o', ls='', color=SUN, markeredgecolor='white'), plt.Line2D([], [], color=MUTED, lw=0.8, ls=(0, (4, 3)))]
    fig.legend(handles, ['terrain ' + b for b in BANDS] + ['sun on the skyline', 'eye level (0°)'], ncol=7, fontsize=6.5, loc='lower center', frameon=False, bbox_to_anchor=(0.5, 0.0))
    fig.suptitle('360° skyline from the site (bare earth, eye 1.6 m above ground) — peaks labelled where they top the skyline', x=0.01, ha='left', fontsize=9.5, color=INK)
    fig.tight_layout(rect=(0, 0.035, 1, 0.97)); fig.canvas.draw()
    bb = axs[0].get_window_extent(); exag = (120 / bb.width) / ((ymax - ymin) / bb.height)
    fig.suptitle(f'360° skyline from the site (bare earth, eye 1.6 m above ground; vertical scale ×{exag:.1f}) — peaks labelled where they top the skyline', x=0.01, ha='left', fontsize=9.5, color=INK)
    fig.savefig(run / 'img' / 'panorama.png'); plt.close(fig)
    # ---- summary ----
    n = len(sky); open2 = sum(1 for s in sky if s < 2) / n; mean = sum(sky) / n
    imax = max(range(n), key=lambda i: sky[i])
    def sect(a0, a1): s = [sky[i] for i in range(n) if a0 <= az[i] < a1]; return round(sum(s) / len(s), 1)
    fuji = next((p for p in peaks if p['name'] == '剣ヶ峰' and p['ele_m'] > 3700), None)
    top = max(vis, key=lambda p: p['apparent_alt_deg'], default=None)
    res = {'method': f'{src}: rays to 150 km in five distance bands + near field; OSM named peaks; refraction k=0.13; bare earth (no trees or buildings)',
           'landmark': {k: top[k] for k in ('name', 'ele_m', 'dist_km', 'az_deg', 'apparent_alt_deg', 'margin_deg')} if top else None,
           'skyline': {'mean_deg': round(mean, 2), 'max_deg': round(sky[imax], 2), 'max_az': az[imax], 'share_below_2deg_pct': round(100 * open2),
                       'sector_mean_deg': {'N (315–45)': round((sect(315, 360) + sect(0, 45)) / 2, 1), 'E (45–135)': sect(45, 135), 'S (135–225)': sect(135, 225), 'W (225–315)': sect(225, 315)}},
           'visible_count': len(vis), 'hidden_count_near_miss': len([p for p in peaks if p['margin_deg'] < 0]),
           'fuji': {'visible': bool(fuji and fuji['margin_deg'] >= 0), 'az': fuji['az_deg'] if fuji else None, 'dist_km': fuji['dist_km'] if fuji else None,
                    'apparent_alt_deg': fuji['apparent_alt_deg'] if fuji else None, 'margin_deg': fuji['margin_deg'] if fuji else None,
                    'visible_top_m': round(math.tan(math.radians(fuji['margin_deg'])) * fuji['dist_km'] * 1000) if fuji and fuji['margin_deg'] > 0 else 0},
           'notable_visible': [{k: p[k] for k in ('name', 'label_en', 'ele_m', 'dist_km', 'az_deg', 'apparent_alt_deg', 'margin_deg')} for p in sorted(vis, key=lambda p: (-p['priority'], -p['ele_m']))[:24]],
           'sun_on_skyline': sunkey, 'sun_alignments': dia}
    (run / 'data' / 'views.json').write_text(json.dumps(res, ensure_ascii=False, indent=1)); print(json.dumps({k: res[k] for k in ('skyline', 'visible_count', 'fuji', 'sun_on_skyline', 'sun_alignments')}, ensure_ascii=False, indent=1))

if __name__ == '__main__':
    main(sys.argv[1])

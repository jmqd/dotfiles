#!/usr/bin/env python3
# /// script
# requires-python = ">=3.12"
# dependencies = ["matplotlib==3.10.7"]
# ///
"""Sun times, twilight, and terrain-aware direct sunlight for a site.

usage: sun.py RUN_DIR            (reads RUN_DIR/inputs.json {lat, lon, tz (IANA, e.g. America/Los_Angeles) or tz_hours} and optional RUN_DIR/data/horizon.json)
writes RUN_DIR/data/sun.json and RUN_DIR/img/sun_path.png, RUN_DIR/img/sun_hours.png

Solar position: NOAA spreadsheet algorithm (accuracy ~1 min for 1900-2100).
Terrain: horizon.json from LR.horizon() = [[azimuth_deg, elevation_angle_deg, distance_m], ...] for az 0..359.
"First light" = sun's upper limb clears the terrain horizon; "flat" times use the standard -0.833 deg.
"""
import json, logging, math, sys, datetime as dt
from zoneinfo import ZoneInfo
from pathlib import Path

def solar(lat, lon, when_utc):
    """Return (geometric altitude, azimuth deg from N clockwise, apparent altitude incl. refraction) — note order below."""
    jd = when_utc.timestamp() / 86400.0 + 2440587.5
    T = (jd - 2451545.0) / 36525.0
    L0 = (280.46646 + T * (36000.76983 + T * 0.0003032)) % 360
    M = 357.52911 + T * (35999.05029 - 0.0001537 * T)
    e = 0.016708634 - T * (0.000042037 + 0.0000001267 * T)
    Mr = math.radians(M)
    C = math.sin(Mr) * (1.914602 - T * (0.004817 + 0.000014 * T)) + math.sin(2 * Mr) * (0.019993 - 0.000101 * T) + math.sin(3 * Mr) * 0.000289
    true_long = L0 + C
    omega = 125.04 - 1934.136 * T
    lam = true_long - 0.00569 - 0.00478 * math.sin(math.radians(omega))
    eps0 = 23 + (26 + (21.448 - T * (46.815 + T * (0.00059 - T * 0.001813))) / 60) / 60
    eps = eps0 + 0.00256 * math.cos(math.radians(omega))
    decl = math.degrees(math.asin(math.sin(math.radians(eps)) * math.sin(math.radians(lam))))
    y = math.tan(math.radians(eps / 2)) ** 2
    L0r = math.radians(L0)
    eqt = 4 * math.degrees(y * math.sin(2 * L0r) - 2 * e * math.sin(Mr) + 4 * e * y * math.sin(Mr) * math.cos(2 * L0r)
                           - 0.5 * y * y * math.sin(4 * L0r) - 1.25 * e * e * math.sin(2 * Mr))
    minutes = when_utc.hour * 60 + when_utc.minute + when_utc.second / 60
    tst = (minutes + eqt + 4 * lon) % 1440
    ha = tst / 4 - 180
    latr, decr, har = map(math.radians, (lat, decl, ha))
    cz = math.sin(latr) * math.sin(decr) + math.cos(latr) * math.cos(decr) * math.cos(har)
    zen = math.degrees(math.acos(max(-1, min(1, cz))))
    alt = 90 - zen
    # refraction (NOAA)
    if alt > 85: r = 0
    elif alt > 5: t = math.tan(math.radians(alt)); r = 58.1 / t - 0.07 / t**3 + 0.000086 / t**5
    elif alt > -0.575: r = 1735 + alt * (-518.2 + alt * (103.4 + alt * (-12.79 + alt * 0.711)))
    else: r = -20.774 / math.tan(math.radians(alt))
    alt_app = alt + r / 3600
    az = (math.degrees(math.atan2(math.sin(har), math.cos(har) * math.sin(latr) - math.tan(decr) * math.cos(latr))) + 180) % 360
    return alt, alt_app, az

def day_series(lat, lon, date, tz, step_min=1):
    zi = ZoneInfo(tz) if isinstance(tz, str) else dt.timezone(dt.timedelta(hours=tz))
    start = dt.datetime(date.year, date.month, date.day, tzinfo=zi)
    out = []
    for m in range(0, 1440, step_min):
        t = start + dt.timedelta(minutes=m)
        a, aa, z = solar(lat, lon, t.astimezone(dt.timezone.utc))
        out.append((t, a, z, aa))   # (time, geometric alt, azimuth, apparent alt)
    return out

def crossings(series, test):
    """first time test() becomes true (rise) and last time it is true (set)."""
    on = [s for s in series if test(s)]
    if not on: return None, None
    return on[0][0], on[-1][0]

def fmt(t): return t.strftime('%H:%M') if t else '—'

def main(run):
    run = Path(run)
    inp = json.loads((run / 'inputs.json').read_text())
    lat, lon, tz = inp['lat'], inp['lon'], inp.get('tz', inp.get('tz_hours', 9))   # IANA name (DST-aware) or fixed hours
    hz = None
    hp = run / 'data' / 'horizon.json'
    if hp.exists():
        hz = [h[1] for h in json.loads(hp.read_text())['horizon']]
    def horizon_at(az):
        if not hz: return 0.0
        i = int(az) % 360; f = az - int(az)
        return hz[i] * (1 - f) + hz[(i + 1) % 360] * f
    year = inp.get('sun_year', dt.date.today().year)
    keys = {'Winter solstice': dt.date(year, 12, 21), 'Spring equinox': dt.date(year, 3, 20), 'Summer solstice': dt.date(year, 6, 21), 'Autumn equinox': dt.date(year, 9, 23)}
    if inp.get('extra_dates'):
        for d in inp['extra_dates']: keys[d] = dt.date.fromisoformat(d)
    table, paths = [], {}
    for name, d in keys.items():
        s = day_series(lat, lon, d, tz)
        rise, set_ = crossings(s, lambda p: p[1] > -0.833)
        civ = crossings(s, lambda p: p[1] > -6)
        nau = crossings(s, lambda p: p[1] > -12)
        ast = crossings(s, lambda p: p[1] > -18)
        trise, tset = crossings(s, lambda p: p[3] + 0.27 > horizon_at(p[2]) and p[1] > -1.5)
        direct = sum(1 for p in s if p[3] + 0.27 > horizon_at(p[2]) and p[1] > -1.5) / 60
        flat = sum(1 for p in s if p[1] > -0.833) / 60
        noon = max(s, key=lambda p: p[1])
        table.append({'date': d.isoformat(), 'name': name, 'astro_dawn': fmt(ast[0]), 'nautical_dawn': fmt(nau[0]), 'civil_dawn (first light)': fmt(civ[0]),
                      'sunrise (flat)': fmt(rise), 'first direct sun (terrain)': fmt(trise), 'solar noon': fmt(noon[0]), 'noon altitude': round(noon[1], 1),
                      'last direct sun (terrain)': fmt(tset), 'sunset (flat)': fmt(set_), 'civil dusk (last light)': fmt(civ[1]), 'nautical_dusk': fmt(nau[1]), 'astro_dusk': fmt(ast[1]),
                      'daylength_flat_h': round(flat, 2), 'direct_sun_h_terrain': round(direct, 2), 'lost_to_terrain_h': round(flat - direct, 2),
                      'sunrise_azimuth': round([p for p in s if p[1] > -0.833][0][2], 1) if rise else None, 'sunset_azimuth': round([p for p in s if p[1] > -0.833][-1][2], 1) if rise else None})
        paths[name] = [(p[2], p[1], p[0].hour, p[0].minute) for p in s if p[1] > -2]
    # whole-year direct sun hours (step 5 min, every 7 days)
    yearly = []
    d = dt.date(year, 1, 1)
    while d.year == year:
        s = day_series(lat, lon, d, tz, 5)
        yearly.append({'date': d.isoformat(), 'flat_h': round(sum(1 for p in s if p[1] > -0.833) * 5 / 60, 2),
                       'terrain_h': round(sum(1 for p in s if p[3] + 0.27 > horizon_at(p[2]) and p[1] > -1.5) * 5 / 60, 2)})
        d += dt.timedelta(days=7)
    hz_summary = None
    if hz:
        hzd = json.loads(hp.read_text())['horizon']
        hi = max(hzd, key=lambda h: h[1])
        def sector(a, b): v = [h for h in hzd if a <= h[0] <= b]; m = max(v, key=lambda h: h[1]); return {'max_deg': m[1], 'at_az': m[0], 'dist_km': round(m[2] / 1000, 1)}
        hz_summary = {'highest': {'deg': hi[1], 'az': hi[0], 'dist_km': round(hi[2] / 1000, 1)}, 'east_60_120': sector(60, 120), 'south_150_210': sector(150, 210), 'west_240_300': sector(240, 300), 'north_330_30': sector(0, 30)}
    (run / 'data').mkdir(exist_ok=True)
    json.dump({'lat': lat, 'lon': lon, 'tz': tz, 'year': year, 'key_dates': table, 'weekly': yearly, 'horizon_summary': hz_summary}, open(run / 'data' / 'sun.json', 'w'), ensure_ascii=False, indent=1)

    import matplotlib; matplotlib.use('Agg'); import matplotlib.pyplot as plt
    logging.getLogger('matplotlib.font_manager').setLevel(logging.ERROR)   # the font list is a set of alternatives
    plt.rcParams['font.family'] = ['Noto Sans CJK JP', 'Noto Sans JP', 'Hiragino Sans', 'Yu Gothic', 'DejaVu Sans']
    fig, ax = plt.subplots(figsize=(11, 5.2), dpi=170)
    if hz:
        azs = list(range(360)) + [360]; hv = hz + [hz[0]]
        ax.fill_between(azs, [-5] * len(azs), hv, color='#7d8c6a', alpha=.85, label='Terrain horizon (bare-earth DEM)', zorder=3)
    else:
        ax.axhline(0, color='k')
    cols = {'Summer solstice': '#d1495b', 'Spring equinox': '#edae49', 'Autumn equinox': '#edae49', 'Winter solstice': '#00798c'}
    for name, pts in paths.items():
        if name == 'Autumn equinox': continue
        c = cols.get(name, '#555')
        ax.plot([p[0] for p in pts], [p[1] for p in pts], color=c, lw=2.2, label=name + (' / Autumn equinox' if name == 'Spring equinox' else ''), zorder=2)
        for p in pts:
            if p[3] == 0 and p[1] > 0: ax.plot(p[0], p[1], 'o', color=c, ms=3.5, zorder=4); ax.annotate(f'{p[2]}', (p[0], p[1]), textcoords='offset points', xytext=(0, 5), ha='center', fontsize=7, color=c)
    ax.set_xlim(40, 320); ax.set_ylim(-3, 82); ax.set_xticks([45, 90, 135, 180, 225, 270, 315]); ax.set_xticklabels(['NE 45°', 'E 90°', 'SE 135°', 'S 180°', 'SW 225°', 'W 270°', 'NW 315°'])
    ax.set_ylabel('Sun altitude (°)'); ax.grid(alpha=.3); ax.legend(loc='upper right', fontsize=8, framealpha=.9)
    ax.set_title('Sun paths over the real horizon (dots = full hours, local time)', fontsize=11, loc='left')
    fig.tight_layout(); fig.savefig(run / 'img' / 'sun_path.png'); plt.close(fig)

    fig, ax = plt.subplots(figsize=(11, 3.4), dpi=170)
    xs = [dt.date.fromisoformat(w['date']) for w in yearly]
    ax.fill_between(xs, [w['flat_h'] for w in yearly], color='#f2d49b', label='Daylength (flat horizon)')
    ax.fill_between(xs, [w['terrain_h'] for w in yearly], color='#e0a030', label='Possible direct sun (terrain horizon, clear sky)')
    ax.set_ylabel('hours / day'); ax.grid(alpha=.3); ax.legend(fontsize=8, loc='lower center'); ax.set_ylim(0, 16)
    import matplotlib.dates as mdates; ax.xaxis.set_major_formatter(mdates.DateFormatter('%b'))
    fig.tight_layout(); fig.savefig(run / 'img' / 'sun_hours.png'); plt.close(fig)
    print(json.dumps(table, ensure_ascii=False, indent=1))

if __name__ == '__main__':
    main(sys.argv[1])

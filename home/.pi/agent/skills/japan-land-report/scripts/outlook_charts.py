#!/usr/bin/env python3
# /// script
# requires-python = ">=3.12"
# dependencies = ["matplotlib==3.10.7"]
# ///
"""Outlook charts: land value trend, land deals, climate in 2050, fire weather, growing season, SNS sentiment and themes.

usage: outlook_charts.py RUN_DIR [value|future|fire|growing|sns|all]     ("all" skips charts whose data file is missing)
value  : data/value.json                         → img/value_trend.png, img/value_deals.png
future : data/future_climate.json + climate.json + extras.json → img/future_climate.png, data/future_summary.json
fire   : data/extras.json                        → img/fire_season.png
growing: data/extras.json                        → img/growing_season.png
sns    : data/sns.json                           → img/sns_sentiment.png, img/sns_themes.png

The analyst writes these two files from web research; every other input comes from lr.js.
value.json {
  "series":   [{"label": "Town average", "yen_m2": {"1995": 41000, ...}}, ...],          up to 4, official prices by year
  "sales":    [{"label": "...", "year": 2023.6, "yen_m2": 7300}, ...],                   optional, actual sales
  "scenario": {"label": "...", "from": [2024, 7000], "to_year": 2034, "low": 5000, "mid": 6000, "high": 7500},   optional
  "deals":    {"area": "...", "count": {"2015": 120, ...}, "median_total_yen": {"2015": 4200000, ...}}           optional, same years in both
}
sns.json {
  "window": "1–30 June 2026",
  "near":        [{"label": "the town", "kw": "...", "posts": 1200, "pos": 70, "neg": 30}, ...],   from SNS.volume; pos/neg may be null
  "comparators": [same shape],
  "themes": {"area": "...", ...the result of SNS.themes}
}
Colours: validated reference palette (blue, orange, aqua, yellow in that order; diverging blue↔red); text stays in neutral ink.
"""
import json, logging, sys, datetime as dt
from pathlib import Path
import matplotlib; matplotlib.use('Agg'); import matplotlib.pyplot as plt

logging.getLogger('matplotlib.font_manager').setLevel(logging.ERROR)   # the font list is a set of alternatives
plt.rcParams['font.family'] = ['Noto Sans CJK JP', 'Noto Sans JP', 'Hiragino Sans', 'Yu Gothic', 'DejaVu Sans']
plt.rcParams['axes.spines.top'] = False; plt.rcParams['axes.spines.right'] = False
CAT = ['#2a78d6', '#eb6834', '#1baf7a', '#eda100']
POS, NEG, MID = '#2a78d6', '#e34948', '#f0efec'
INK, INK2, MUTED, GRID, AXIS = '#0b0b0b', '#52514e', '#898781', '#e1e0d9', '#c3c2b7'
M = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec']

def style(ax, grid='y'):
    for sp in ('left', 'bottom'): ax.spines[sp].set_color(AXIS)
    ax.tick_params(colors=INK2, labelsize=8)
    if grid: ax.grid(axis=grid, color=GRID, lw=0.6); ax.set_axisbelow(True)

def J(run, f): return json.loads((run / 'data' / f).read_text())

def value(run):
    v = J(run, 'value.json')
    if len(v['series']) > len(CAT): raise SystemExit(f"value.json: at most {len(CAT)} series fit one chart, got {len(v['series'])}")
    fig, ax = plt.subplots(figsize=(11, 4.6), dpi=170); style(ax)
    for s, c in zip(v['series'], CAT):
        ys = sorted(int(y) for y in s['yen_m2']); vals = [s['yen_m2'][str(y)] for y in ys]
        ax.plot(ys, vals, color=c, lw=2, marker='o' if len(ys) < 6 else None, ms=4, label=s['label'])
        ax.annotate(f"¥{vals[-1]:,.0f}", (ys[-1], vals[-1]), xytext=(6, 0), textcoords='offset points', va='center', fontsize=8, color=INK)
    for sale in v.get('sales', []):
        ax.scatter([sale['year']], [sale['yen_m2']], marker='D', s=40, color=INK, zorder=5, label=sale['label'])
        ax.annotate(f"¥{sale['yen_m2']:,.0f}", (sale['year'], sale['yen_m2']), xytext=(-8, -12), textcoords='offset points', ha='right', fontsize=8, color=INK)
    if 'scenario' in v:
        f = v['scenario']; (y0, now), y1 = f['from'], f['to_year']
        ax.fill_between([y0, y1], [now, f['low']], [now, f['high']], color=MUTED, alpha=0.18, lw=0, label=f['label'])
        ax.plot([y0, y1], [now, f['mid']], color=MUTED, lw=1.2, ls=(0, (3, 2)))
    ax.margins(x=0.06); ax.set_ylim(0, None); ax.set_ylabel('yen per m²', color=INK2, fontsize=8.5)
    ax.yaxis.set_major_formatter(matplotlib.ticker.FuncFormatter(lambda x, _: f"¥{x:,.0f}"))
    ax.legend(fontsize=7.5, loc='lower left', frameon=False)
    ax.set_title('Official land prices near the lot, residential (yen per m²)', loc='left', fontsize=10, color=INK)
    fig.tight_layout(); fig.savefig(run / 'img' / 'value_trend.png'); plt.close(fig)

    if 'deals' not in v: return
    d = v['deals']; ys = sorted(int(y) for y in d['count'])
    fig, axs = plt.subplots(1, 2, figsize=(11, 3.3), dpi=170)
    for ax, key, lab, fmt in ((axs[0], 'median_total_yen', f"Median land deal, {d['area']} (¥ million)", lambda x: f"{x/1e6:.1f}"), (axs[1], 'count', f"Land deals reported per year, {d['area']} (latest year may be incomplete)", lambda x: f"{x:.0f}")):
        style(ax); vals = [d[key][str(y)] for y in ys]
        ax.bar(ys, vals, color=CAT[0], width=0.7)
        for y, x in zip(ys, vals):
            if y in (ys[0], ys[-1]) or x == max(vals): ax.annotate(fmt(x), (y, x), xytext=(0, 2), textcoords='offset points', ha='center', fontsize=7, color=INK)
        ax.set_title(lab, loc='left', fontsize=9, color=INK); ax.set_xticks(ys[::2])
        if key == 'median_total_yen': ax.yaxis.set_major_formatter(matplotlib.ticker.FuncFormatter(lambda x, _: f"{x/1e6:.0f}"))
    fig.tight_layout(); fig.savefig(run / 'img' / 'value_deals.png'); plt.close(fig)

def future(run):
    fc = J(run, 'future_climate.json'); c = J(run, 'climate.json'); pm = fc['per_model']
    hot = J(run, 'extras.json')['heat']
    Y = c['years']; snow_base = sum(y['snow_cm'] for y in Y if y['y'] <= 2014) / len([y for y in Y if y['y'] <= 2014])
    frost_obs = sum(m['frost_days'] for m in c['months']); ice_obs = sum(m['ice_days'] for m in c['months'])
    def rel(k, models=None):
        ms = [m for m in (models or pm) if pm[m]['base'][k] > 0]; r = [pm[m]['delta'][k] / pm[m]['base'][k] for m in ms]
        return sum(r) / len(r), min(r), max(r)
    items = []
    e = fc['ensemble_delta']['hot30']; items.append(('Hot days (max ≥ 30 °C)', hot['d30'], hot['d30'] + e['mean'], hot['d30'] + e['min'], hot['d30'] + e['max'], 'days/yr'))
    r = rel('frost'); items.append(('Frost nights (min < 0 °C)', frost_obs, frost_obs * (1 + r[0]), frost_obs * (1 + r[2]), frost_obs * (1 + r[1]), 'days/yr'))
    r = rel('ice'); items.append(('Ice days (max < 0 °C)', ice_obs, ice_obs * (1 + r[0]), ice_obs * (1 + r[2]), ice_obs * (1 + r[1]), 'days/yr'))
    tm = sum((m['tmax'] + m['tmin']) / 2 for m in c['months']) / 12; e = fc['ensemble_delta']['tmean']
    items.insert(0, ('Annual mean temperature', tm, tm + e['mean'], tm + e['min'], tm + e['max'], '°C'))
    fig, axs = plt.subplots(1, len(items), figsize=(11, 3.4), dpi=170)
    out = []
    for ax, (lab, a, b, lo, hi, unit) in zip(axs, items):
        style(ax); ax.bar([0], [a], color=CAT[0], width=0.6); ax.bar([1], [b], color=CAT[1], width=0.6)
        ax.errorbar([1], [b], yerr=[[b - min(lo, hi)], [max(lo, hi) - b]], color=INK, capsize=4, lw=1)
        for x, val in ((0, a), (1, b)): ax.annotate(f"{val:.1f}" if unit == '°C' else f"{val:.0f}", (x, val), xytext=(-12 if x else 0, 3), textcoords='offset points', ha='center', fontsize=8.5, color=INK)
        ax.set_xticks([0, 1]); ax.set_xticklabels(['now', '2041–50'], fontsize=8); ax.set_title(f"{lab}\n({unit})", fontsize=8.5, color=INK, loc='left')
        out.append({'item': lab, 'now': round(a, 1), 'future': round(b, 1), 'range': [round(min(lo, hi), 1), round(max(lo, hi), 1)], 'unit': unit})
    rs = rel('snow_cm'); out.append({'item': 'Snowfall change vs 1995–2014', 'pct': round(100 * rs[0]), 'range_pct': [round(100 * rs[1]), round(100 * rs[2])], 'base_1995_2014_cm': round(snow_base)})
    fig.text(0.01, 0.01, f"now = ERA5 1995–2024 at the site; 2041–50 = now + (or ×) the change in 4 CMIP6 HighResMIP models (high-emissions pathway, vs 1995–2014); whisker = model range. Snowfall: {100*rs[0]:+.0f}% ({100*rs[1]:+.0f} to {100*rs[2]:+.0f}%).", fontsize=7, color=INK2)
    fig.tight_layout(rect=(0, 0.05, 1, 1)); fig.savefig(run / 'img' / 'future_climate.png'); plt.close(fig)
    (run / 'data' / 'future_summary.json').write_text(json.dumps(out, ensure_ascii=False, indent=1))
    return out

def fire(run):
    e = J(run, 'extras.json')['fire_weather']
    fig, ax = plt.subplots(figsize=(11, 3.4), dpi=170); style(ax); w = 0.38; xs = list(range(12))
    ax.bar([x - w / 2 for x in xs], e['dry_days_per_month'], w, color=CAT[0], label='dry days (min humidity < 30 %, no rain for 5 days)')
    ax.bar([x + w / 2 for x in xs], e['dry_windy_days_per_month'], w, color=CAT[1], label='… and windy (gusts ≥ 40 km/h)')
    for x, v in zip(xs, e['dry_windy_days_per_month']):
        if v >= 0.5: ax.annotate(f"{v:.1f}", (x + w / 2, v), xytext=(0, 2), textcoords='offset points', ha='center', fontsize=7, color=INK)
    ax.set_xticks(xs); ax.set_xticklabels(M); ax.set_ylabel('days per month (average)', fontsize=8, color=INK2); ax.legend(fontsize=7.5, frameon=False)
    ax.set_title('Fire-weather days by month (ERA5 1995–2024)', loc='left', fontsize=10, color=INK)
    fig.tight_layout(); fig.savefig(run / 'img' / 'fire_season.png'); plt.close(fig)

def growing(run):
    g = J(run, 'extras.json')['growing']; yr = 2001
    D = lambda md: dt.date(yr, int(md[:2]), int(md[3:])).timetuple().tm_yday
    fig, ax = plt.subplots(figsize=(11, 2.4), dpi=170); style(ax, grid='x')
    lf, lf9, ff, ff1 = D(g['last_frost_0C']['median']), D(g['last_frost_0C']['late_1in10']), D(g['first_frost_0C']['median']), D(g['first_frost_0C']['early_1in10'])
    ax.barh([1], [ff1 - lf9], left=lf9, color=CAT[2], height=0.42, label=f"frost-free in 9 years out of 10 (≈{ff1 - lf9} days)")
    ax.barh([1], [lf9 - lf], left=lf, color=CAT[1], height=0.42, label=f"frost in some years (median {g['frost_free_days']['median']}-day season starts / ends here)")
    ax.barh([1], [ff - ff1], left=ff1, color=CAT[1], height=0.42)
    for d, lab in ((lf, f"last frost (median)\n{g['last_frost_0C']['median']}"), (lf9, f"1 yr in 10\n{g['last_frost_0C']['late_1in10']}"), (ff1, f"1 yr in 10\n{g['first_frost_0C']['early_1in10']}"), (ff, f"first frost (median)\n{g['first_frost_0C']['median']}")):
        ax.annotate(lab.replace('-', '/'), (d, 1.24), ha='right' if d in (lf, ff1) else 'left', va='bottom', fontsize=7, color=INK)
    hs = [D(g['last_hard_frost_m2C']), D(g['first_hard_frost_m2C'])]
    ax.scatter(hs, [0.55, 0.55], marker='v', color=INK, s=22, zorder=4, label='median last / first hard frost (−2 °C)')
    ticks = [dt.date(yr, m, 1).timetuple().tm_yday for m in range(1, 13)]
    ax.set_xticks(ticks); ax.set_xticklabels(M); ax.set_xlim(1, 366); ax.set_ylim(0.2, 1.9); ax.set_yticks([])
    ax.spines['left'].set_visible(False); ax.legend(fontsize=7, ncol=2, frameon=False, loc='upper left', bbox_to_anchor=(0, -0.18))
    ax.set_title(f"Growing season at the site (ERA5 1995–2024; growing degree-days above 10 °C, Apr–Oct ≈ {g['gdd10_apr_oct']['median']})", loc='left', fontsize=10, color=INK)
    fig.tight_layout(); fig.savefig(run / 'img' / 'growing_season.png'); plt.close(fig)

def sns(run):
    s = J(run, 'sns.json')
    near = [r for r in s['near'] if r['pos'] is not None]
    comp = [r for r in s['comparators'] if r['pos'] is not None]
    rows = [('Around the lot', near), ('Comparable areas', comp)]
    labels, pos, neg, posts, ypos, heads = [], [], [], [], [], []; y = 0
    for grp, rs in rows:
        heads.append((y, grp)); y += 1
        for r in rs:
            labels.append(f"{r['label']}  {r['kw']}"); pos.append(r['pos']); neg.append(r['neg']); posts.append(r['posts']); ypos.append(y); y += 1
        y += 0.4
    fig, ax = plt.subplots(figsize=(11, 4.8), dpi=170); style(ax, grid=None)
    ax.barh(ypos, pos, color=POS, height=0.7, label='positive'); ax.barh(ypos, neg, left=pos, color=NEG, height=0.7, label='negative')
    for yy, p, n_, c in zip(ypos, pos, neg, posts):
        ax.text(p - 1.5, yy, f"{p}%", ha='right', va='center', fontsize=7.5, color='white'); ax.text(101.5, yy, f"{c:,} posts", va='center', fontsize=7.5, color=INK2)
    ax.axvline(50, color=INK2, lw=0.8, ls=(0, (3, 3)))
    ax.set_yticks(ypos + [h[0] for h in heads]); ax.set_yticklabels(labels + [h[1] for h in heads], fontsize=7.8, color=INK)
    for t in ax.get_yticklabels()[len(labels):]: t.set_fontweight('bold')
    ax.invert_yaxis(); ax.set_xlim(0, 112); ax.set_xticks([0, 25, 50, 75, 100])
    ax.set_xticklabels(['0', '25', '50', '75', '100 %'], fontsize=8, color=INK2)
    ax.legend(fontsize=7.5, frameon=False, loc='lower right', bbox_to_anchor=(1.0, 1.0), ncol=2)
    ax.set_title(f"Tone of public posts on X, {s['window']} (Yahoo! real-time search classifier)", loc='left', fontsize=10, color=INK)
    fig.tight_layout(); fig.savefig(run / 'img' / 'sns_sentiment.png'); plt.close(fig)

    t = s['themes']; names = {'scenery': 'scenery, mountains, stars', 'events_tourism': 'events, tourism, museums', 'food': 'food and drink', 'politics': 'politics',
        'culture_history': 'shrines, history, legends', 'farming': 'farming and harvest', 'wildlife': 'bears and wildlife', 'lost_pets': 'lost pets', 'jobs': 'jobs',
        'property_moving': 'property and moving', 'incidents': 'accidents, outages, crime', 'energy': 'hydrogen and solar'}
    items = sorted(t['counts'].items(), key=lambda kv: kv[1])
    fig, ax = plt.subplots(figsize=(11, 3.6), dpi=170); style(ax, grid='x')
    ax.barh(range(len(items)), [v for _, v in items], color=CAT[0], height=0.66)
    for i, (_, v) in enumerate(items): ax.text(v + 0.6, i, str(v), va='center', fontsize=7.5, color=INK)
    ax.set_yticks(range(len(items))); ax.set_yticklabels([names.get(k, k) for k, _ in items], fontsize=8, color=INK)
    ax.set_title(f"What public posts about {t['area']} talk about ({t['classified']} posts, {' to '.join(t['range'])}; a post can have several themes)", loc='left', fontsize=10, color=INK)
    fig.tight_layout(); fig.savefig(run / 'img' / 'sns_themes.png'); plt.close(fig)

if __name__ == '__main__':
    run = Path(sys.argv[1]); what = sys.argv[2] if len(sys.argv) > 2 else 'all'
    (run / 'img').mkdir(exist_ok=True)
    for name, fn, needs in (('value', value, ['value.json']), ('future', future, ['future_climate.json', 'climate.json', 'extras.json']), ('fire', fire, ['extras.json']),
                            ('growing', growing, ['extras.json']), ('sns', sns, ['sns.json'])):
        if what == name or (what == 'all' and all((run / 'data' / f).exists() for f in needs)):
            r = fn(run)
            if r: print(name, json.dumps(r, ensure_ascii=False))

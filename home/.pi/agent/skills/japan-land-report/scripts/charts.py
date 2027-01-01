#!/usr/bin/env python3
# /// script
# requires-python = ">=3.12"
# dependencies = ["matplotlib==3.10.7"]
# ///
"""Charts from collected JSON.   usage: charts.py RUN_DIR [profiles|climate|all]
profiles: data/terrain.json → img/topo_profiles.png
climate : data/climate.json (+ optional data/climate_tokyo.json) → img/climate_monthly.png, img/climate_winter.png, img/climate_years.png
"""
import json, logging, sys
from pathlib import Path
import matplotlib; matplotlib.use('Agg'); import matplotlib.pyplot as plt
logging.getLogger('matplotlib.font_manager').setLevel(logging.ERROR)   # the font list is a set of alternatives
plt.rcParams['font.family'] = ['Noto Sans CJK JP', 'Noto Sans JP', 'Hiragino Sans', 'Yu Gothic', 'DejaVu Sans']; plt.rcParams['axes.spines.top'] = False; plt.rcParams['axes.spines.right'] = False
C = ['#2a6f97', '#c44536', '#6a994e', '#bc6c25']
M = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec']

def profiles(run):
    t = json.loads((run / 'data' / 'terrain.json').read_text()); step = t.get('profile_step_m', 50)
    fig, ax = plt.subplots(figsize=(11, 4.2), dpi=170)
    labels = {'WE': 'West → East', 'NS': 'North → South', 'SWNE': 'SW → NE', 'NWSE': 'NW → SE'}
    for i, (k, v) in enumerate(t['profiles'].items()):
        n = len(v); xs = [(j - n // 2) * step for j in range(n)]
        ax.plot(xs, v, color=C[i % 4], lw=2 if i < 2 else 1.2, ls='-' if i < 2 else '--', label=labels.get(k, k))
    ax.axvline(0, color='k', lw=.8, ls=':'); ax.annotate(f"site {t['elev']} m", (0, t['elev']), xytext=(8, 10), textcoords='offset points', fontsize=9)
    ax.set_xlabel('distance from site (m; negative = first direction named)'); ax.set_ylabel('elevation (m)'); ax.grid(alpha=.3); ax.legend(fontsize=8, ncol=4, loc='upper center')
    ax.set_title(f"Ground profiles through the site ({t.get('dem_label', 'GSI 5 m DEM')})", loc='left', fontsize=11)
    fig.tight_layout(); fig.savefig(run / 'img' / 'topo_profiles.png'); plt.close(fig)

def climate(run):
    c = json.loads((run / 'data' / 'climate.json').read_text()); m = c['months']
    tk = None; tp = run / 'data' / 'climate_tokyo.json'
    if tp.exists(): tk = json.loads(tp.read_text())['months']
    fig, ax = plt.subplots(figsize=(11, 4.4), dpi=170); ax2 = ax.twinx()
    ax2.bar(range(12), [x['prcp_mm'] for x in m], color='#9ec5e8', alpha=.8, label='precipitation (mm)'); ax2.bar(range(12), [x['snow_cm'] * 10 / 10 for x in m], color='#ffffff', edgecolor='#5a7fa8', hatch='//', alpha=.9, width=.5, label='snowfall (cm)')
    ax2.set_ylabel('mm / cm per month'); ax2.spines['right'].set_visible(True)
    ax.plot(range(12), [x['tmax'] for x in m], color=C[1], marker='o', lw=2, label='mean daily max'); ax.plot(range(12), [x['tmin'] for x in m], color=C[0], marker='o', lw=2, label='mean daily min')
    if tk:
        ax.plot(range(12), [x['tmax'] for x in tk], color=C[1], ls=':', lw=1.2, label='Tokyo max'); ax.plot(range(12), [x['tmin'] for x in tk], color=C[0], ls=':', lw=1.2, label='Tokyo min')
    ax.axhline(0, color='k', lw=.6); ax.set_zorder(ax2.get_zorder() + 1); ax.patch.set_visible(False)
    ax.set_xticks(range(12)); ax.set_xticklabels(M); ax.set_ylabel('°C'); ax.grid(alpha=.25)
    try: imperial = json.loads((run / 'inputs.json').read_text()).get('units') == 'imperial'
    except Exception: imperial = False
    if imperial:
        lo, hi = ax.get_ylim(); ax.set_ylabel('°C  (°F in brackets)')
        ax.set_yticks(ax.get_yticks()); ax.set_yticklabels([f"{t:.0f} ({t*9/5+32:.0f}°F)" for t in ax.get_yticks()]); ax.set_ylim(lo, hi)
    h1, l1 = ax.get_legend_handles_labels(); h2, l2 = ax2.get_legend_handles_labels(); ax.legend(h1 + h2, l1 + l2, fontsize=8, ncol=3, loc='upper left')
    ax.set_title(f"Climate {c['period']} — {c['source']}", loc='left', fontsize=10)
    fig.tight_layout(); fig.savefig(run / 'img' / 'climate_monthly.png'); plt.close(fig)

    fig, ax = plt.subplots(figsize=(11, 3.6), dpi=170); w = .27; xs = range(12)
    ax.bar([x - w for x in xs], [x['frost_days'] for x in m], w, color='#7fb3d5', label='frost nights (min < 0 °C)')
    ax.bar(xs, [x['wet_then_freeze_days'] for x in m], w, color='#1f4e79', label='wet day → freezing night (black-ice proxy)')
    ax.bar([x + w for x in xs], [x['ice_days'] for x in m], w, color='#c0392b', label='ice days (max < 0 °C)')
    for i, x in enumerate(m):
        if x['frost_days'] >= 1: ax.annotate(f"{x['frost_days']:.0f}", (i - w, x['frost_days']), ha='center', xytext=(0, 2), textcoords='offset points', fontsize=7)
    ax.set_xticks(list(xs)); ax.set_xticklabels(M); ax.set_ylabel('days / month'); ax.grid(alpha=.25, axis='y'); ax.legend(fontsize=8); ax.set_title('Winter conditions (average days per month)', loc='left', fontsize=10)
    fig.tight_layout(); fig.savefig(run / 'img' / 'climate_winter.png'); plt.close(fig)

    y = c['years']; fig, ax = plt.subplots(figsize=(11, 3.2), dpi=170)
    ax.bar([r['y'] for r in y], [r['snow_cm'] for r in y], color='#5a7fa8', label='total snowfall (cm)')
    ax.plot([r['y'] for r in y], [r['max_snow_day_cm'] for r in y], color='#c0392b', marker='o', ms=3, lw=1, label='biggest single-day snowfall (cm)')
    ax.set_ylabel('cm'); ax.grid(alpha=.25, axis='y'); ax.legend(fontsize=8); ax.set_title('Snow by year (reanalysis estimate)', loc='left', fontsize=10)
    fig.tight_layout(); fig.savefig(run / 'img' / 'climate_years.png'); plt.close(fig)

if __name__ == '__main__':
    run = Path(sys.argv[1]); what = sys.argv[2] if len(sys.argv) > 2 else 'all'
    (run / 'img').mkdir(exist_ok=True)
    if what in ('profiles', 'all') and (run / 'data' / 'terrain.json').exists(): profiles(run)
    if what in ('climate', 'all') and (run / 'data' / 'climate.json').exists(): climate(run)
    print('ok')

#!/usr/bin/env python3
# /// script
# requires-python = ">=3.12"
# dependencies = []
# ///
"""Rough road-noise estimate for a receiver near a long straight road (screening only, not a noise survey).

usage: noise.py RUN_DIR AADT HEAVY_SHARE DIST_M [--v 90,80] [--day-share 0.8] [--night-heavy 0.45] [--pave -3,-2] [--excess -4,-1,-9] [--label 'Chuo Expressway'] [--region jp|pnw]
       rural two-lane highways: --day-share 0.9 (≈10% of traffic at night), --pave 0,0 (ordinary asphalt)
       writes data/noise.json

Method (simplified ASJ RTN-Model 2018, steady flow, two vehicle classes):
  sound power   L_WA = 46.7 + 30 log10 V (light), 53.2 + 30 log10 V (heavy)  [dB, V in km/h]; + pavement correction (porous asphalt ≈ -2 to -5 dB)
  pass-by       L_AE = L_WA - 8 + 10 log10(pi / (d v))      [hemispherical spreading, d in m, v in m/s]
  hourly level  L_Aeq,1h = L_AE + 10 log10(N per hour) - 10 log10(3600)
  excess attenuation (air, ground, trees, terrain) is one number with a range, because it is site-specific.
Day = 06–22 h, night = 22–06 h. Benchmarks: Japan's environmental quality standard for noise, general residential areas (A/B) 55 dB day / 45 dB night;
areas facing trunk roads 70 / 65 dB. WHO 2018 guideline for road traffic: Lden 53 dB, Lnight 45 dB.
"""
import json, math, sys
from pathlib import Path

def leq(n_per_h, lwa, d, v_kmh):
    if n_per_h <= 0: return -99
    v = v_kmh / 3.6
    lae = lwa - 8 + 10 * math.log10(math.pi / (d * v))
    return lae + 10 * math.log10(n_per_h) - 10 * math.log10(3600)

def esum(*ls): return 10 * math.log10(sum(10 ** (l / 10) for l in ls if l > -90))

def estimate(aadt, heavy, d, v=(90, 80), day_share=0.8, night_heavy=0.45, pave=(-3, -2), excess=(-4, -1, -9)):
    day_heavy = (heavy - (1 - day_share) * night_heavy) / day_share          # keeps the daily heavy share
    out = {}
    for per, share, hours, hs in (('day', day_share, 16, day_heavy), ('night', 1 - day_share, 8, night_heavy)):
        n = aadt * share / hours; nh = n * hs; nl = n - nh
        ll = leq(nl, 46.7 + 30 * math.log10(v[0]) + pave[0], d, v[0]); lh = leq(nh, 53.2 + 30 * math.log10(v[1]) + pave[1], d, v[1])
        free = esum(ll, lh)
        out[per] = {'veh_per_h': round(n), 'heavy_per_h': round(nh), 'free_field_dB': round(free, 1), 'estimate_dB': round(free + excess[0], 1),
                    'range_dB': [round(free + excess[2], 1), round(free + excess[1], 1)], 'heavy_share_of_energy_pct': round(100 * 10 ** (lh / 10) / 10 ** (free / 10))}
    return out

if __name__ == '__main__':
    a = sys.argv[1:]; run = Path(a[0]); aadt, heavy, d = float(a[1]), float(a[2]), float(a[3])
    opt = {a[i]: a[i + 1] for i in range(4, len(a) - 1, 2)}
    f = lambda k, dflt: tuple(float(x) for x in opt[k].split(',')) if k in opt else dflt
    res = estimate(aadt, heavy, d, v=f('--v', (90, 80)), day_share=float(opt.get('--day-share', 0.8)), night_heavy=float(opt.get('--night-heavy', 0.45)),
                   pave=f('--pave', (-3, -2)), excess=f('--excess', (-4, -1, -9)))
    res.update({'road': opt.get('--label', 'road'), 'aadt': aadt, 'heavy_share': heavy, 'distance_m': d,
                'assumptions': {'speeds_kmh': f('--v', (90, 80)), 'day_share': float(opt.get('--day-share', 0.8)), 'night_heavy_share': float(opt.get('--night-heavy', 0.45)),
                                'pavement_dB': f('--pave', (-3, -2)), 'excess_attenuation_dB': f('--excess', (-4, -1, -9))},
                'benchmarks': ({'jp_general_residential': [55, 45], 'jp_facing_trunk_road': [70, 65], 'who_2018_road': {'Lden': 53, 'Lnight': 45}} if opt.get('--region', 'jp') == 'jp'
                               else {'who_2018_road': {'Lden': 53, 'Lnight': 45}, 'note': 'Canada and the US have no general residential noise standard; WHO 2018 is the health benchmark'}),
                'method': 'simplified ASJ RTN-Model 2018 (steady flow, two classes), infinite straight road, single excess-attenuation term'})
    (run / 'data' / 'noise.json').write_text(json.dumps(res, ensure_ascii=False, indent=1)); print(json.dumps(res, ensure_ascii=False, indent=1))

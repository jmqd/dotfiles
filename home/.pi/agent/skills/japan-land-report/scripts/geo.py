#!/usr/bin/env python3
# /// script
# requires-python = ">=3.12"
# dependencies = []
# ///
"""Distance tables: nuclear plants (built in), reference places, volcanoes (data/volcanoes.json from the GSI active_volcanoes layer).

usage: geo.py RUN_DIR   → RUN_DIR/data/geo.json
inputs.json may contain "reference_points": [{"name":..., "lat":..., "lon":...}] to add custom places.
"""
import json, math, sys
from pathlib import Path

NPP = [  # approximate reactor-site coordinates; status as of 2026 is NOT tracked here — check news for restarts/decommissioning
    ('Tomari 泊', 43.036, 140.512), ('Higashidori 東通', 41.188, 141.390), ('Onagawa 女川', 38.401, 141.500),
    ('Fukushima Daiichi 福島第一 (decommissioning)', 37.421, 141.033), ('Fukushima Daini 福島第二 (decommissioning)', 37.317, 141.025),
    ('Tokai Daini 東海第二', 36.466, 140.607), ('Kashiwazaki-Kariwa 柏崎刈羽', 37.429, 138.597), ('Shika 志賀', 37.061, 136.726),
    ('Tsuruga 敦賀', 35.752, 136.017), ('Mihama 美浜', 35.703, 135.963), ('Ohi 大飯', 35.541, 135.652), ('Takahama 高浜', 35.522, 135.505),
    ('Hamaoka 浜岡', 34.624, 138.143), ('Shimane 島根', 35.538, 132.999), ('Ikata 伊方', 33.491, 132.311), ('Genkai 玄海', 33.515, 129.837),
    ('Sendai 川内', 31.834, 130.190), ('Ohma 大間 (under construction)', 41.508, 140.910)]
NPP_PNW = [  # operating / closed reactors within ~1,500 km of the Pacific Northwest
    ('Columbia Generating Station (Richland, WA)', 46.471, -119.333), ('Trojan (OR, decommissioned 1993)', 46.039, -122.885),
    ('Diablo Canyon (CA)', 35.211, -120.856), ('Palo Verde (AZ)', 33.389, -112.864), ('Cooper (NE)', 40.362, -95.641)]
VOLC_PNW = [  # Cascade arc + Garibaldi belt (USGS / NRCan); lat, lon of summit
    ('Mount Baker', 48.7768, -121.8145), ('Glacier Peak', 48.1125, -121.1139), ('Mount Rainier', 46.8523, -121.7603), ('Mount St. Helens', 46.1912, -122.1944),
    ('Mount Adams', 46.2024, -121.4909), ('Mount Hood', 45.3736, -121.6959), ('Mount Jefferson', 44.6743, -121.7997), ('Mount Garibaldi (BC)', 49.8506, -123.0042),
    ('Mount Cayley (BC)', 50.1200, -123.2900), ('Mount Meager (BC)', 50.6300, -123.5000), ('Silverthrone (BC)', 51.4300, -126.3000)]
REF_PNW = [('Downtown Seattle', 47.6062, -122.3321), ('Downtown Vancouver, BC', 49.2827, -123.1207), ('Victoria, BC', 48.4284, -123.3656), ('Seattle–Tacoma Intl (SEA)', 47.4502, -122.3088), ('Vancouver Intl (YVR)', 49.1967, -123.1815)]
REF = [('Tokyo Station 東京駅', 35.6812, 139.7671), ('Shinjuku Station 新宿駅', 35.6896, 139.7006), ('Narita Airport 成田空港', 35.7720, 140.3929), ('Haneda Airport 羽田空港', 35.5494, 139.7798)]

def dist(a, b, c, d):
    p = math.pi / 180
    h = math.sin((c - a) * p / 2) ** 2 + math.cos(a * p) * math.cos(c * p) * math.sin((d - b) * p / 2) ** 2
    return 2 * 6371.0088 * math.asin(math.sqrt(h))

def bearing(a, b, c, d):
    p = math.pi / 180
    y = math.sin((d - b) * p) * math.cos(c * p); x = math.cos(a * p) * math.sin(c * p) - math.sin(a * p) * math.cos(c * p) * math.cos((d - b) * p)
    return (math.atan2(y, x) / p + 360) % 360

def compass(b): return ['N', 'NNE', 'NE', 'ENE', 'E', 'ESE', 'SE', 'SSE', 'S', 'SSW', 'SW', 'WSW', 'W', 'WNW', 'NW', 'NNW'][round(b / 22.5) % 16]

def row(lat, lon, name, la, lo, **extra):
    b = bearing(lat, lon, la, lo)
    return {'name': name, 'km': round(dist(lat, lon, la, lo), 1), 'bearing': round(b), 'dir': compass(b), **extra}

def main(run):
    run = Path(run); inp = json.loads((run / 'inputs.json').read_text()); lat, lon = inp['lat'], inp['lon']
    pnw = inp.get('region') == 'pnw'
    out = {'npp': sorted([row(lat, lon, n, a, b) for n, a, b in (NPP_PNW if pnw else NPP)], key=lambda r: r['km'])}
    refs = (REF_PNW if pnw else REF) + [(r['name'], r['lat'], r['lon']) for r in inp.get('reference_points', [])]
    if pnw and not (run / 'data' / 'volcanoes.json').exists():
        json.dump([{'name': n, 'lat': a, 'lon': b} for n, a, b in VOLC_PNW], open(run / 'data' / 'volcanoes.json', 'w'))
    out['reference'] = sorted([row(lat, lon, n, a, b) for n, a, b in refs], key=lambda r: r['km'])
    vp = run / 'data' / 'volcanoes.json'
    if vp.exists():
        v = json.loads(vp.read_text())
        # site_downwind: volcano lies W of the site, so prevailing westerlies carry its ash toward the site
        rows = [row(lat, lon, x['name'], x['lat'], x['lon'], site_downwind=(225 <= bearing(lat, lon, x['lat'], x['lon']) <= 315)) for x in v]
        out['volcanoes'] = sorted([r for r in rows if r['km'] <= 400], key=lambda r: r['km'])
    json.dump(out, open(run / 'data' / 'geo.json', 'w'), ensure_ascii=False, indent=1)
    print(json.dumps({k: v[:6] for k, v in out.items()}, ensure_ascii=False, indent=1))

if __name__ == '__main__':
    main(sys.argv[1])

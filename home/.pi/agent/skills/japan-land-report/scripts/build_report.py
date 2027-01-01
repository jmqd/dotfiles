#!/usr/bin/env python3
# /// script
# requires-python = ">=3.12"
# dependencies = ["markdown==3.10", "pillow==12.0.0"]
# ///
"""Assemble the land report:  land-report.xml (structure) + RUN_DIR/pages/<id>.json (content) + RUN_DIR/img/* → report.html → report.pdf

usage: build_report.py RUN_DIR [--spec path/to/land-report.xml] [--html-only]
The PDF is printed by an installed Chrome or Chromium; $CHROME overrides the search.

Page JSON schema (all keys optional except id):
{
  "id": "topography",                       # must match a <page id> in the XML
  "rating": 4 | "unknown" | "n/a",          # 1..5 per <ratingScale>
  "headline": "one-sentence finding",       # shown under the title and in the scorecard
  "answers": ["answer to q1", "answer to q2", ...]   # same order as the XML <questions>; or [{"q":..,"a":..}]
  "facts": [["label", "value"], ...],       # key-value table
  "tables": [{"title": "...", "columns": [...], "rows": [[...], ...], "note": "..."}],
  "images": [{"file": "img/x.png", "caption": "...", "width": "100%"|"48%"}],
  "body": "markdown: analysis / interpretation",
  "glossary": [["日本語", "よみ", "English"], ...],  # added to XML glossary
  "sources": [["title", "url"], ...],
  "flags": ["verify: ...", ...]             # copied to the follow-up list on the summary page
}
summary.json may add: "verdict" (markdown), "strengths": [...], "risks": [...], "overall": number.
cover.json may add: "label", "address_ja", "address_en", "subtitle", "images".
"""
import json, os, shutil, subprocess, sys, tempfile, time, html, re, datetime as dt
from pathlib import Path
import xml.etree.ElementTree as ET
import markdown as md

HERE = Path(__file__).resolve().parent
COLORS = {5: '#2e7d32', 4: '#7cb342', 3: '#f9a825', 2: '#ef6c00', 1: '#c62828', 'unknown': '#78909c', 'n/a': '#b0bec5'}
WORDS = {5: 'Excellent', 4: 'Good', 3: 'Fair', 2: 'Poor', 1: 'Serious', 'unknown': 'Unknown', 'n/a': 'N/A'}

def esc(s): return html.escape(str(s)) if s is not None else ''
def mdx(s): return md.markdown(s or '', extensions=['tables', 'sane_lists']) if s else ''
def badge(r, big=False):
    if r is None: return ''
    c = COLORS.get(r, '#78909c'); w = WORDS.get(r, str(r))
    num = f'<b>{r}</b>/5 ' if isinstance(r, int) else ''
    return f'<span class="badge{" big" if big else ""}" style="background:{c}">{num}{w}</span>'

def load_spec(p):
    root = ET.parse(p).getroot(); pages = []
    for pg in root.findall('page'):
        t = pg.find('title')
        pages.append({'id': pg.get('id'), 'order': int(pg.get('order', 99)), 'category': pg.get('category', ''),
                      'en': t.get('en') if t is not None else pg.get('id'), 'ja': t.get('ja') if t is not None else '',
                      'questions': [q.text.strip() for q in pg.findall('questions/q')],
                      'glossary': [[g.get('ja'), g.get('reading', ''), g.get('en')] for g in pg.findall('glossary/term')],
                      'purpose': (pg.findtext('purpose') or '').strip(),
                      'items': [{k: it.get(k) for k in ('ja', 'en', 'where')} for it in pg.findall('items/item')],
                      'spec_sources': [{k: s.get(k) for k in ('org', 'label', 'url', 'query', 'access')} for s in pg.findall('sources/source')]})
    return sorted(pages, key=lambda p: p['order']), root

def spec_meta(root):
    m = root.find('meta')
    k = (m.findtext('kicker') if m is not None else None) or 'Land due-diligence report · 土地調査レポート'
    d = (m.findtext('disclaimer') if m is not None else None) or 'Built from public data (GSI, NIED J-SHIS, MLIT, JMA/ERA5, OpenStreetMap). Not a legal or engineering opinion; verify all findings with the municipality, a licensed agent (宅建士) and a surveyor before purchase.'
    return k.strip(), d.strip()

def web_img(f):
    """Large PNG screenshots → cached JPEG (keeps the PDF small); charts stay PNG."""
    f = Path(f)
    if f.suffix.lower() != '.png' or f.stat().st_size < 700_000: return f
    out = f.parent / '_jpg' / (f.stem + '.jpg')
    if not out.exists() or out.stat().st_mtime < f.stat().st_mtime:
        from PIL import Image
        out.parent.mkdir(exist_ok=True); Image.open(f).convert('RGB').save(out, quality=86, optimize=True)
    return out

def img_html(run, im):
    f = run / im['file']
    if not f.exists(): return f'<div class="missing">missing image: {esc(im["file"])}</div>'
    f = web_img(f)
    w = im.get('width', '100%')
    return f'<figure style="width:{w}"><img src="{Path(f).resolve().as_uri()}"/><figcaption>{esc(im.get("caption", ""))}</figcaption></figure>'

def table_html(t):
    head = ''.join(f'<th>{esc(c)}</th>' for c in t.get('columns', []))
    rows = ''.join('<tr>' + ''.join(f'<td>{esc(c)}</td>' for c in r) + '</tr>' for r in t.get('rows', []))
    return (f'<h4>{esc(t.get("title", ""))}</h4>' if t.get('title') else '') + f'<table class="data"><thead><tr>{head}</tr></thead><tbody>{rows}</tbody></table>' + (f'<p class="note">{esc(t["note"])}</p>' if t.get('note') else '')

CHROMES = ('/Applications/Google Chrome.app/Contents/MacOS/Google Chrome', '/Applications/Chromium.app/Contents/MacOS/Chromium',
           'google-chrome', 'google-chrome-stable', 'chromium', 'chromium-browser', 'chrome')

def print_pdf(page, pdf, timeout=300):
    """Print an HTML file with headless Chrome. Waits for the finished file, not the process: Chrome can hang in shutdown."""
    chrome = os.environ.get('CHROME') or next(filter(None, map(shutil.which, CHROMES)), None)
    if not chrome: raise SystemExit(f'no Chrome or Chromium found: install one, set $CHROME, or print {page} to PDF from any browser')
    with tempfile.TemporaryDirectory(prefix='land-report-', ignore_cleanup_errors=True) as scratch:
        made = Path(scratch) / 'report.pdf'
        proc = subprocess.Popen([chrome, '--headless=new', '--disable-gpu', '--no-first-run', '--disable-extensions', f'--user-data-dir={scratch}/profile',
                                 '--no-pdf-header-footer', f'--print-to-pdf={made}', page.resolve().as_uri()], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        size, stable, deadline = -1, 0, time.monotonic() + timeout
        while proc.poll() is None and stable < 3 and time.monotonic() < deadline:
            time.sleep(0.4); now = made.stat().st_size if made.exists() else -1
            stable = stable + 1 if now > 0 and now == size else 0; size = now
        if proc.poll() is None:
            proc.terminate()
            try: proc.wait(timeout=5)
            except subprocess.TimeoutExpired: proc.kill(); proc.wait()
        if not made.exists() or not made.read_bytes().rstrip().endswith(b'%%EOF'): raise SystemExit(f'Chrome did not finish the PDF (exit {proc.returncode})')
        shutil.move(made, pdf)

CSS = r'''
@page { size: A4; margin: 13mm 13mm 15mm; @bottom-left { content: "Land report"; font-size: 7px; color: #889; } @bottom-right { content: counter(page) "/" counter(pages); font-size: 7px; color: #889; } }
* { box-sizing: border-box; }
body { font-family: "Noto Sans CJK JP", "Noto Sans JP", "Hiragino Sans", "Yu Gothic", sans-serif; font-size: 9.6pt; line-height: 1.5; color: #1d2733; margin: 0; }
h1, h2, h3, h4 { margin: 0; line-height: 1.25; }
.section { page-break-before: always; }
.head { display: flex; justify-content: space-between; align-items: flex-end; border-bottom: 3px solid #1d3557; padding-bottom: 5px; margin-bottom: 8px; }
.head .cat { font-size: 7.5pt; letter-spacing: .12em; text-transform: uppercase; color: #6c7a89; }
.head h2 { font-size: 17pt; color: #1d3557; } .head .ja { font-size: 10.5pt; color: #4a5a6a; margin-left: 8px; font-weight: 500; }
.headline { font-size: 11pt; font-weight: 600; margin: 6px 0 10px; color: #1d3557; }
.badge { color: #fff; border-radius: 4px; padding: 2px 8px; font-size: 8.5pt; white-space: nowrap; } .badge.big { font-size: 11pt; padding: 4px 12px; }
.qa { background: #f4f7fa; border-left: 4px solid #457b9d; padding: 6px 10px; margin: 6px 0 10px; }
.qa div.q { font-weight: 600; color: #1d3557; margin-top: 4px; } .qa div.a { margin: 1px 0 4px 0; }
.qa div.a p { margin: 0 0 3px; }
table { border-collapse: collapse; width: 100%; margin: 4px 0 8px; font-size: 8.6pt; page-break-inside: auto; } tr { page-break-inside: avoid; }
table.facts td { border-bottom: 1px solid #dde3ea; padding: 3px 6px; vertical-align: top; } table.facts td:first-child { width: 34%; color: #4a5a6a; }
table.data th { background: #1d3557; color: #fff; text-align: left; padding: 3px 5px; font-weight: 500; } table.data td { border-bottom: 1px solid #dde3ea; padding: 2px 5px; }
table.data tr:nth-child(even) td { background: #f7f9fb; }
h4 { font-size: 9.5pt; margin: 8px 0 2px; color: #1d3557; break-after: avoid; page-break-after: avoid; }
.figs { display: flex; flex-wrap: wrap; gap: 2%; justify-content: space-between; }
figure { margin: 4px 0 8px; page-break-inside: avoid; } figure img { width: 100%; border: 1px solid #cfd8e3; } figcaption { font-size: 7.8pt; color: #4a5a6a; margin-top: 2px; }
.body p { margin: 0 0 6px; } .body ul { margin: 2px 0 6px 16px; padding: 0; }
.gloss { font-size: 8pt; } .gloss td { padding: 1px 6px; border-bottom: 1px solid #eef1f4; } .gloss td:first-child { font-weight: 600; white-space: nowrap; }
.src { font-size: 7.6pt; color: #4a5a6a; word-break: break-all; } .src li { margin-bottom: 1px; }
.flags { border: 1px solid #f9a825; background: #fffbea; padding: 5px 10px; margin: 6px 0; font-size: 8.8pt; } .flags li { margin: 0; }
.cover { height: 265mm; display: flex; flex-direction: column; }
.cover .kicker { font-size: 9pt; letter-spacing: .25em; color: #6c7a89; text-transform: uppercase; margin-top: 4mm; }
.cover h1 { font-size: 27pt; color: #1d3557; margin-top: 2mm; } .cover .addr { font-size: 13pt; margin-top: 2mm; } .cover .addr2 { color: #4a5a6a; font-size: 10pt; }
.cover .imgs { display: flex; gap: 3mm; margin-top: 6mm; } .cover .imgs img { width: 100%; border: 1px solid #cfd8e3; }
.cover .meta { margin-top: auto; font-size: 8.5pt; color: #4a5a6a; border-top: 1px solid #cfd8e3; padding-top: 3mm; }
.score td { padding: 3px 6px; border-bottom: 1px solid #dde3ea; vertical-align: top; } .score td:first-child { white-space: nowrap; font-weight: 600; width: 28%; }
.cols { display: flex; gap: 5%; } .cols > div { flex: 1; }
.missing { padding: 20px; border: 1px dashed #c62828; color: #c62828; }
.note { font-size: 7.8pt; color: #6c7a89; }
'''

PNW = False
def page_text(d):
    """All visible text of a page JSON, lower-cased (used to decide which spec glossary terms the page needs)."""
    d = d or {}
    parts = [d.get('headline', ''), d.get('body', ''), json.dumps(d.get('answers', []), ensure_ascii=False), json.dumps(d.get('facts', []), ensure_ascii=False),
             json.dumps(d.get('tables', []), ensure_ascii=False), ' '.join(d.get('flags', [])), ' '.join(im.get('caption', '') for im in d.get('images', []))]
    return ' '.join(str(x) for x in parts).lower()

def page_gloss(p, d):
    """Spec glossary + page glossary. PNW specs are shared by WA and BC, so a spec term is kept only when the page text uses it
    (e.g. 'Vashon till' appears on Puget Sound reports, not on a Whistler one). Japan specs keep every term."""
    spec = p['glossary']
    if PNW:
        txt = page_text(d)
        def used(term):
            t = (term or '').lower().strip()
            if not t: return False
            cands = {t, t.split(' (')[0].strip()}
            w = t.split()
            if len(w) > 2: cands.add(' '.join(w[:2]))
            if len(w) > 1 and len(re.sub(r'\W', '', w[0])) >= 5: cands.add(w[0])   # 'alpha angle' is needed when the page says 'alpha'
            return any(c and re.search(r'(?<!\w)' + re.escape(c) + r'(?!\w)', txt) for c in cands)
        spec = [g for g in spec if used(g[0])]
    seen, out = set(), []
    for g in spec + (d or {}).get('glossary', []):
        if g[0] not in seen: seen.add(g[0]); out.append(g)
    return out

def build(run, spec_path, html_only=False):
    global PNW
    run = Path(run); pages, root = load_spec(spec_path); KICKER, DISCL = spec_meta(root); PNW = root.get("region") == "pnw"
    content = {}
    for f in sorted((run / 'pages').glob('*.json')):
        d = json.loads(f.read_text()); content[d.get('id', f.stem)] = d
    inp = json.loads((run / 'inputs.json').read_text()) if (run / 'inputs.json').exists() else {}
    all_gloss, all_src, flags = {}, [], []
    out = [f'<!doctype html><html lang="en"><head><meta charset="utf-8"><title>Land report — {esc(inp.get("label", run.name))}</title><style>{CSS}</style></head><body>']
    for p in pages:
        d = content.get(p['id'])
        for g in page_gloss(p, d): all_gloss.setdefault(g[0], g)
        if d:
            for s in d.get('sources', []):
                if s not in all_src: all_src.append(s)
            flags += [(p['en'], f) for f in d.get('flags', [])]
    # ---- cover
    cv = content.get('cover', {})
    imgs = ''.join(f'<div style="flex:{im.get("flex", 1)}"><img src="{web_img(run / im["file"]).resolve().as_uri()}"/><div class="note">{esc(im.get("caption", ""))}</div></div>' for im in cv.get('images', []) if (run / im['file']).exists())
    facts = ''.join(f'<tr><td>{esc(k)}</td><td>{esc(v)}</td></tr>' for k, v in cv.get('facts', []))
    out.append(f'''<div class="cover"><div class="kicker">{esc(KICKER)}</div><h1>{esc(cv.get("label", inp.get("label", "")))}</h1>
      <div class="addr">{esc(cv.get("address_ja", ""))}</div><div class="addr2">{esc(cv.get("address_en", ""))}</div>
      <div class="imgs">{imgs}</div><table class="facts" style="margin-top:5mm">{facts}</table>
      <div class="meta">Generated {dt.date.today().isoformat()} · purpose: {esc(inp.get("purpose", ""))} · {esc(DISCL)}</div></div>''')
    # ---- summary
    sm = content.get('summary', {})
    rows = ''
    rated = []
    for p in pages:
        if p['id'] in ('cover', 'summary', 'appendix', 'checklist'): continue
        d = content.get(p['id'])
        if not d: continue
        r = d.get('rating'); rated += [r] if isinstance(r, int) else []
        rows += f'<tr><td>{esc(p["en"])}{'' if PNW else f'<br><span class="note">{esc(p["ja"])}</span>'}</td><td>{badge(r)}</td><td>{esc(d.get("headline", ""))}</td></tr>'
    overall = sm.get('overall') or (round(sum(rated) / len(rated), 1) if rated else None)
    lst = lambda xs: '<ul>' + ''.join(f'<li>{mdx(x)[3:-4] if mdx(x).startswith("<p>") else esc(x)}</li>' for x in xs) + '</ul>'
    out.append(f'''<div class="section"><div class="head"><div><div class="cat">summary</div><h2>Executive summary{"" if PNW else "<span class=\"ja\">概要と評価</span>"}</h2></div><div>{f'<span class="badge big" style="background:#1d3557">Overall {overall}/5</span>' if overall else ''}</div></div>
      <div class="body">{mdx(sm.get("verdict", ""))}</div>
      <div class="cols"><div><h4>Strengths</h4>{lst(sm.get("strengths", []))}</div><div><h4>Risks &amp; constraints</h4>{lst(sm.get("risks", []))}</div></div>
      <h4>Scorecard</h4><table class="score">{rows}</table>
      {('<h4>Follow-up list (verify before purchase)</h4><div class="flags"><ul>' + ''.join(f'<li><b>{esc(a)}:</b> {esc(b)}</li>' for a, b in flags) + '</ul></div>') if flags else ''}</div>''')
    # ---- sections
    for p in pages:
        if p['id'] in ('cover', 'summary', 'appendix'): continue
        d = content.get(p['id'])
        if d is None and p['id'] != 'checklist': continue
        d = d or {}
        h = [f'<div class="section"><div class="head"><div><div class="cat">{esc(p["category"])}</div><h2>{esc(p["en"])}{'' if PNW else f'<span class="ja">{esc(p["ja"])}</span>'}</h2></div><div>{badge(d.get("rating"), True)}</div></div>']
        if d.get('headline'): h.append(f'<div class="headline">{esc(d["headline"])}</div>')
        ans = d.get('answers', [])
        if p['questions'] or ans:
            qa = []
            if ans and isinstance(ans[0], dict):
                qa = [(a.get('q', ''), a.get('a', '')) for a in ans]
            else:
                for i, q in enumerate(p['questions']):
                    qa.append((q, ans[i] if i < len(ans) else '<i>not answered — see follow-up list</i>'))
            h.append('<div class="qa">' + ''.join(f'<div class="q">Q. {esc(q)}</div><div class="a">{mdx(a)}</div>' for q, a in qa) + '</div>')
        if d.get('facts'): h.append('<table class="facts">' + ''.join(f'<tr><td>{esc(k)}</td><td>{esc(v)}</td></tr>' for k, v in d['facts']) + '</table>')
        if d.get('images'): h.append('<div class="figs">' + ''.join(img_html(run, im) for im in d['images']) + '</div>')
        for t in d.get('tables', []): h.append(table_html(t))
        if d.get('body'): h.append(f'<div class="body">{mdx(d["body"])}</div>')
        if p['id'] == 'checklist' and p['items']:
            h.append(table_html({'title': 'Standard checks', 'columns': ['Item' if PNW else '日本語', 'What / why', 'Where to ask'], 'rows': [[i['ja'], i['en'], i['where']] for i in p['items']]}))
        if d.get('flags'): h.append('<div class="flags"><b>Verify:</b><ul>' + ''.join(f'<li>{esc(f)}</li>' for f in d['flags']) + '</ul></div>')
        gl = page_gloss(p, d)
        if gl: h.append('<h4>Terms on this page</h4><table class="gloss">' + ''.join(f'<tr><td>{esc(g[0])}</td><td>{esc(g[1])}</td><td>{esc(g[2])}</td></tr>' for g in gl) + '</table>')
        if d.get('sources'): h.append('<h4>Sources</h4><ol class="src">' + ''.join(f'<li>{esc(s[0])} — {esc(s[1])}</li>' for s in d['sources']) + '</ol>')
        h.append('</div>'); out.append(''.join(h))
    # ---- appendix
    ap = content.get('appendix', {})
    out.append('<div class="section"><div class="head"><div><div class="cat">back matter</div><h2>Glossary, sources &amp; method' + ('' if PNW else '<span class="ja">用語集・出典・方法</span>') + '</h2></div></div>')
    out.append(f'<div class="body">{mdx(ap.get("body", ""))}</div>')
    out.append('<h4>Glossary</h4><table class="gloss">' + ''.join(f'<tr><td>{esc(g[0])}</td><td>{esc(g[1])}</td><td>{esc(g[2])}</td></tr>' for g in sorted(all_gloss.values(), key=lambda g: g[1] or g[0])) + '</table>')
    out.append('<h4>All sources</h4><ol class="src">' + ''.join(f'<li>{esc(s[0])} — {esc(s[1])}</li>' for s in all_src) + '</ol></div>')
    out.append('</body></html>')
    (run / 'report.html').write_text('\n'.join(out))
    if html_only: return run / 'report.html'
    print_pdf(run / 'report.html', run / 'report.pdf')
    return run / 'report.pdf'

if __name__ == '__main__':
    args = sys.argv[1:]; spec = HERE.parent / 'references' / 'land-report.xml'
    if '--spec' in args: i = args.index('--spec'); spec = Path(args[i + 1]); del args[i:i + 2]
    print(build(args[0], spec, '--html-only' in args))

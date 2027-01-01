#!/usr/bin/env python3
# /// script
# requires-python = ">=3.12"
# dependencies = ["pillow==12.0.0", "pypdfium2==5.0.0"]
# ///
"""Render the report's pages as images, to look at them: RUN_DIR/report.pdf → RUN_DIR/review/page-NNN.png and contact-NN.png (12 pages each).

usage: pdf_pages.py RUN_DIR
"""
import sys
from pathlib import Path

import pypdfium2
from PIL import Image

COLUMNS, PER_SHEET = 4, 12

run = Path(sys.argv[1]); out = run / 'review'; out.mkdir(exist_ok=True)
for stale in out.glob('*.png'): stale.unlink()   # pages of an earlier, longer build
pages = [page.render(scale=1.5).to_pil() for page in pypdfium2.PdfDocument(run / 'report.pdf')]
for n, page in enumerate(pages, 1): page.save(out / f'page-{n:03d}.png')
for first in range(0, len(pages), PER_SHEET):
    thumbs = [p.resize((p.width // 2, p.height // 2)) for p in pages[first:first + PER_SHEET]]
    w, h = thumbs[0].size
    sheet = Image.new('RGB', (w * COLUMNS, h * -(-len(thumbs) // COLUMNS)), 'grey')
    for i, t in enumerate(thumbs): sheet.paste(t, (i % COLUMNS * w, i // COLUMNS * h))
    sheet.save(out / f'contact-{first // PER_SHEET + 1:02d}.png')
print(f'{len(pages)} pages in {out}')

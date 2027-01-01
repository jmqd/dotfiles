#!/usr/bin/env python3
# /// script
# requires-python = ">=3.12"
# dependencies = ["pillow==12.0.0"]
# ///
"""Stitch grid screenshots into one image.
usage: stitch.py OUT.png N part_0_0 part_1_0 part_0_1 part_1_1 ...   (row-major: for row j, for col i → LR.render part=[i,j])
A single part (N=1) is just copied/converted.
"""
import sys
from PIL import Image
out, n, parts = sys.argv[1], int(sys.argv[2]), sys.argv[3:]
assert len(parts) == n * n, f'need {n*n} parts, got {len(parts)}'
ims = [Image.open(p).convert('RGB') for p in parts]
w, h = ims[0].size
canvas = Image.new('RGB', (w * n, h * n), 'white')
for k, im in enumerate(ims):
    if im.size != (w, h): im = im.resize((w, h))
    canvas.paste(im, ((k % n) * w, (k // n) * h))
canvas.save(out, optimize=True)
print(out, canvas.size)

#!/usr/bin/env python3
"""Generate the bundled splash / login poster art.

All seven images are drawn procedurally here (abstract "ink on manuscript
paper" compositions: screentone, focus lines, panel frames, brush strokes).
No third-party artwork is used, so the output can ship under the project's
license. Re-run to regenerate:

    python3 web/scripts/gen-splash-art.py      # needs Pillow and `cwebp`

Output: web/src/assets/splash-art/art-0{1..7}.webp (1066x1600).
"""
from __future__ import annotations

import math
import random
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

from PIL import Image, ImageDraw, ImageFilter

W, H = 1066, 1600
S = 2  # supersampling factor
OUT = Path(__file__).resolve().parent.parent / "src" / "assets" / "splash-art"

PAPER = (242, 236, 221)
PAPER_DARK = (22, 19, 16)
INK = (28, 28, 28)
INK_LIGHT = (232, 224, 205)
HANKO = (217, 56, 44)
GOLD = (201, 168, 106)


def canvas(bg):
    return Image.new("RGB", (W * S, H * S), bg)


def paper_grain(img, rng, dark=False, n=60000):
    d = ImageDraw.Draw(img)
    w, h = img.size
    for _ in range(n):
        x, y = rng.randrange(w), rng.randrange(h)
        v = rng.randint(-14, 14)
        base = img.getpixel((x, y))
        c = tuple(max(0, min(255, ch + v)) for ch in base)
        d.point((x, y), fill=c)


def screentone(d, box, spacing, rmax, color, fn=lambda u, v: 1.0, angle=45):
    """Halftone dots in box; fn(u, v) in [0,1] scales dot radius (u,v normalised)."""
    x0, y0, x1, y1 = box
    a = math.radians(angle)
    ca, sa = math.cos(a), math.sin(a)
    diag = int(math.hypot(x1 - x0, y1 - y0)) + spacing
    cx, cy = (x0 + x1) / 2, (y0 + y1) / 2
    for i in range(-diag // spacing, diag // spacing + 1):
        for j in range(-diag // spacing, diag // spacing + 1):
            px = cx + (i * ca - j * sa) * spacing
            py = cy + (i * sa + j * ca) * spacing
            if not (x0 <= px <= x1 and y0 <= py <= y1):
                continue
            r = rmax * fn((px - x0) / (x1 - x0), (py - y0) / (y1 - y0))
            if r > 0.6:
                d.ellipse((px - r, py - r, px + r, py + r), fill=color)


def brush_stroke(d, pts, width, color, rng, jitter=0.18):
    """Variable-width polyline that tapers at both ends."""
    n = len(pts)
    for k in range(n - 1):
        t = k / (n - 1)
        taper = math.sin(math.pi * t) ** 0.6
        wv = max(1, width * taper * (1 + rng.uniform(-jitter, jitter)))
        (xa, ya), (xb, yb) = pts[k], pts[k + 1]
        d.line((xa, ya, xb, yb), fill=color, width=int(wv))
        r = wv / 2
        d.ellipse((xb - r, yb - r, xb + r, yb + r), fill=color)


def hanko(d, x, y, size, rng, text_lines=2):
    d.rectangle((x, y, x + size, y + size), fill=HANKO)
    inset = size * 0.12
    d.rectangle((x + inset, y + inset, x + size - inset, y + size - inset), outline=PAPER, width=max(2, int(size * 0.05)))
    # abstract glyph strokes
    for k in range(text_lines):
        gx = x + size * (0.3 + 0.4 * k)
        d.line((gx, y + size * 0.25, gx, y + size * 0.75), fill=PAPER, width=max(2, int(size * 0.07)))
        d.line((gx - size * 0.1, y + size * 0.45, gx + size * 0.1, y + size * 0.45), fill=PAPER, width=max(2, int(size * 0.05)))


def manuscript_grid(d, color, step=40 * S, margin=70 * S):
    for x in range(margin, W * S - margin + 1, step):
        d.line((x, margin, x, H * S - margin), fill=color, width=1)
    for y in range(margin, H * S - margin + 1, step):
        d.line((margin, y, W * S - margin, y), fill=color, width=1)


def finish(img, path, rng, dark=False):
    img = img.resize((W, H), Image.LANCZOS)
    paper_grain(img, rng, dark)
    img = img.filter(ImageFilter.SMOOTH)
    with tempfile.TemporaryDirectory() as td:
        png = Path(td) / "a.png"
        img.save(png)
        subprocess.run(["cwebp", "-quiet", "-q", "82", "-m", "6", str(png), "-o", str(path)], check=True)
    small = img.resize((1, 1), Image.BOX).getpixel((0, 0))
    return "#%02x%02x%02x" % small


# ---------------------------------------------------------------- compositions

def art_enso(rng):
    img = canvas(PAPER)
    d = ImageDraw.Draw(img)
    manuscript_grid(d, (222, 212, 190))
    cx, cy, r = W * S * 0.5, H * S * 0.44, W * S * 0.3
    pts = []
    start = rng.uniform(-0.6, -0.2)
    for k in range(260):
        a = start + k / 259 * math.pi * 1.86
        rr = r * (1 + 0.025 * math.sin(a * 3.1))
        pts.append((cx + rr * math.cos(a), cy + rr * math.sin(a)))
    brush_stroke(d, pts, 70 * S, INK, rng)
    # dry-brush flecks along the stroke tail
    for _ in range(500):
        p = pts[rng.randrange(200, 260)]
        ox, oy = rng.gauss(0, 14 * S), rng.gauss(0, 14 * S)
        rad = rng.uniform(1, 4) * S
        d.ellipse((p[0] + ox - rad, p[1] + oy - rad, p[0] + ox + rad, p[1] + oy + rad), fill=INK)
    # vertical text columns (abstract)
    for c in range(3):
        x = W * S * (0.2 + c * 0.06)
        y = H * S * 0.74
        for _ in range(rng.randint(5, 8)):
            h = rng.randint(18, 34) * S
            d.rectangle((x, y, x + 22 * S, y + h * 0.28), fill=INK)
            y += h
    hanko(d, int(W * S * 0.68), int(H * S * 0.78), 120 * S, rng)
    return img, False


def art_panels(rng):
    img = canvas(PAPER)
    d = ImageDraw.Draw(img)
    m, g = 60 * S, 22 * S
    w, h = W * S, H * S
    # irregular panel layout
    rows = [0.0, 0.31, 0.58, 1.0]
    panels = []
    for i in range(3):
        y0 = m + (h - 2 * m) * rows[i] + (g / 2 if i else 0)
        y1 = m + (h - 2 * m) * rows[i + 1] - (g / 2 if i < 2 else 0)
        if i == 1:
            split = rng.uniform(0.38, 0.5)
            panels.append((m, y0, m + (w - 2 * m) * split - g / 2, y1, i))
            panels.append((m + (w - 2 * m) * split + g / 2, y0, w - m, y1, i + 10))
        else:
            panels.append((m, y0, w - m, y1, i))
    for (x0, y0, x1, y1, tag) in panels:
        if tag == 0:  # sky with gradient tone
            screentone(d, (x0, y0, x1, y1), 14 * S, 6 * S, INK, lambda u, v: 1 - v)
            # birds
            for _ in range(7):
                bx, by = rng.uniform(x0 + 60, x1 - 60), rng.uniform(y0 + 60, y1 - 160 * S)
                s = rng.uniform(14, 24) * S
                d.arc((bx - s, by - s / 2, bx, by + s / 2), 200, 340, fill=INK, width=4 * S)
                d.arc((bx, by - s / 2, bx + s, by + s / 2), 200, 340, fill=INK, width=4 * S)
        elif tag == 1:  # speed lines
            for _ in range(90):
                yy = rng.uniform(y0, y1)
                xa = rng.uniform(x0, x0 + (x1 - x0) * 0.4)
                d.line((xa, yy, x1, yy), fill=INK, width=rng.randint(1, 3) * S)
        elif tag == 11:  # big vermilion dot + rings
            cx, cy = (x0 + x1) / 2, (y0 + y1) / 2
            r = min(x1 - x0, y1 - y0) * 0.28
            for k in range(5, 0, -1):
                d.ellipse((cx - r * k * 0.33, cy - r * k * 0.33, cx + r * k * 0.33, cy + r * k * 0.33), outline=INK, width=3 * S)
            d.ellipse((cx - r * 0.4, cy - r * 0.4, cx + r * 0.4, cy + r * 0.4), fill=HANKO)
        elif tag == 2:  # ground hatching
            step = 16 * S
            for k in range(int((x1 - x0 + y1 - y0) / step)):
                xa = x0 + k * step
                d.line((xa, y1, xa - (y1 - y0), y0), fill=INK, width=2 * S)
            d.rectangle((x0, y0, x1, y0 + (y1 - y0) * 0.45), fill=PAPER)
            # horizon hills
            pts = [(x0, y0 + (y1 - y0) * 0.45)]
            for k in range(1, 30):
                xx = x0 + (x1 - x0) * k / 29
                pts.append((xx, y0 + (y1 - y0) * (0.35 + 0.1 * math.sin(k * 0.7 + rng.random()))))
            pts += [(x1, y0 + (y1 - y0) * 0.5), (x0, y0 + (y1 - y0) * 0.5)]
            d.polygon(pts, fill=INK)
    # mask outside panels to clean edges then draw frames
    mask = Image.new("L", img.size, 255)
    md = ImageDraw.Draw(mask)
    for (x0, y0, x1, y1, _) in panels:
        md.rectangle((x0, y0, x1, y1), fill=0)
    img.paste(Image.new("RGB", img.size, PAPER), (0, 0), mask)
    d = ImageDraw.Draw(img)
    for (x0, y0, x1, y1, _) in panels:
        d.rectangle((x0, y0, x1, y1), outline=INK, width=6 * S)
    return img, False


def art_focus(rng):
    img = canvas(PAPER_DARK)
    d = ImageDraw.Draw(img)
    cx, cy = W * S * rng.uniform(0.42, 0.58), H * S * rng.uniform(0.38, 0.5)
    R = math.hypot(W * S, H * S)
    for _ in range(420):
        a = rng.uniform(0, 2 * math.pi)
        inner = rng.uniform(0.16, 0.3) * W * S
        wdt = rng.uniform(0.004, 0.018)
        p1 = (cx + inner * math.cos(a), cy + inner * math.sin(a))
        p2 = (cx + R * math.cos(a - wdt), cy + R * math.sin(a - wdt))
        p3 = (cx + R * math.cos(a + wdt), cy + R * math.sin(a + wdt))
        d.polygon([p1, p2, p3], fill=INK_LIGHT)
    r = W * S * 0.11
    d.ellipse((cx - r, cy - r, cx + r, cy + r), fill=HANKO)
    d.ellipse((cx - r * 1.35, cy - r * 1.35, cx + r * 1.35, cy + r * 1.35), outline=GOLD, width=4 * S)
    return img, True


def art_mountains(rng):
    img = canvas(PAPER)
    d = ImageDraw.Draw(img)
    w, h = W * S, H * S
    screentone(d, (0, 0, w, h * 0.62), 18 * S, 7 * S, (90, 84, 74), lambda u, v: max(0, 0.9 - v * 1.3))
    # moon
    mx, my, mr = w * 0.7, h * 0.2, w * 0.1
    d.ellipse((mx - mr, my - mr, mx + mr, my + mr), fill=PAPER, outline=INK, width=4 * S)
    layers = [(0.42, (150, 142, 126)), (0.52, (98, 92, 82)), (0.63, (58, 54, 48)), (0.76, INK)]
    for li, (base, col) in enumerate(layers):
        pts = [(0, h)]
        amp = h * (0.09 - li * 0.012)
        ph = rng.uniform(0, 6)
        for k in range(0, 81):
            x = w * k / 80
            y = h * base - amp * (math.sin(k * 0.19 + ph) * 0.6 + math.sin(k * 0.53 + ph * 2) * 0.3 + rng.uniform(-0.08, 0.08))
            pts.append((x, y))
        pts.append((w, h))
        d.polygon(pts, fill=col)
    # mist bands
    for k in range(3):
        y = h * (0.5 + k * 0.11)
        d.rectangle((0, y, w, y + 10 * S), fill=PAPER)
    hanko(d, int(w * 0.08), int(h * 0.06), 90 * S, rng, text_lines=1)
    return img, False


def art_waves(rng):
    img = canvas((231, 222, 202))
    d = ImageDraw.Draw(img)
    w, h = W * S, H * S
    r = 74 * S
    rows = int(h / (r * 0.5)) + 3
    for row in range(rows):
        y = row * r * 0.5
        off = (row % 2) * r
        for col in range(-1, int(w / (2 * r)) + 2):
            x = col * 2 * r + off
            fill = INK if (row + col) % 7 else HANKO
            for k in range(5):
                rr = r * (1 - k * 0.19)
                d.ellipse((x - rr, y - rr, x + rr, y + rr), fill=(231, 222, 202) if k % 2 else fill)
    # paper band with a big brush stroke
    by = h * 0.62
    d.rectangle((0, by, w, by + h * 0.18), fill=PAPER)
    pts = [(w * 0.1 + w * 0.8 * t, by + h * 0.09 + math.sin(t * 5) * 14 * S) for t in [k / 120 for k in range(121)]]
    brush_stroke(d, pts, 46 * S, INK, rng)
    return img, False


def art_city(rng):
    img = canvas((30, 26, 22))
    d = ImageDraw.Draw(img)
    w, h = W * S, H * S
    # rain
    for _ in range(900):
        x, y = rng.uniform(0, w), rng.uniform(0, h)
        ln = rng.uniform(30, 90) * S
        d.line((x, y, x - ln * 0.18, y + ln), fill=(70, 64, 56), width=S)
    x = 0
    while x < w:
        bw = rng.uniform(90, 200) * S
        bh = rng.uniform(0.22, 0.58) * h
        top = h - bh
        d.rectangle((x, top, x + bw, h), fill=(12, 10, 9), outline=(60, 55, 48), width=2 * S)
        for wy in range(int(top + 30 * S), h - 40 * S, 34 * S):
            for wx in range(int(x + 18 * S), int(x + bw - 30 * S), 30 * S):
                if rng.random() < 0.22:
                    d.rectangle((wx, wy, wx + 14 * S, wy + 18 * S), fill=GOLD if rng.random() < 0.8 else HANKO)
        x += bw + rng.uniform(4, 16) * S
    # moon disc in screentone
    cx, cy, r = w * 0.3, h * 0.22, w * 0.14
    screentone(d, (cx - r, cy - r, cx + r, cy + r), 12 * S, 5 * S, INK_LIGHT,
               lambda u, v: 1.0 if (u - 0.5) ** 2 + (v - 0.5) ** 2 < 0.25 else 0)
    return img, True


def art_book(rng):
    img = canvas(PAPER)
    d = ImageDraw.Draw(img)
    w, h = W * S, H * S
    manuscript_grid(d, (226, 217, 196), step=52 * S)
    # open book silhouette
    cx, top, bot = w / 2, h * 0.3, h * 0.72
    for side in (-1, 1):
        pts = [(cx, top + 30 * S)]
        for k in range(41):
            t = k / 40
            pts.append((cx + side * w * 0.38 * t, top - math.sin(t * math.pi) * 40 * S + t * 20 * S))
        pts += [(cx + side * w * 0.38, bot), (cx, bot + 30 * S)]
        d.polygon(pts, fill=(251, 247, 238), outline=INK)
        d.line(pts, fill=INK, width=5 * S)
        # text lines on page
        for k in range(14):
            yy = top + 60 * S + k * 26 * S
            ln = rng.uniform(0.55, 0.92)
            xa = cx + side * 40 * S
            xb = cx + side * (40 * S + (w * 0.3) * ln)
            d.line((min(xa, xb), yy, max(xa, xb), yy), fill=(120, 112, 98), width=5 * S)
    d.line((cx, top + 30 * S, cx, bot + 30 * S), fill=INK, width=6 * S)
    # ribbon bookmark
    d.polygon([(cx + 60 * S, top), (cx + 92 * S, top), (cx + 92 * S, h * 0.86), (cx + 76 * S, h * 0.83), (cx + 60 * S, h * 0.86)], fill=HANKO)
    # stack of spines below
    y = h * 0.86
    for k in range(3):
        bw = w * rng.uniform(0.5, 0.7)
        x0 = cx - bw / 2 + rng.uniform(-40, 40) * S
        d.rectangle((x0, y, x0 + bw, y + 36 * S), fill=[INK, GOLD, (80, 74, 64)][k], outline=INK, width=3 * S)
        y += 40 * S
    return img, False


ARTS = [art_enso, art_panels, art_focus, art_mountains, art_waves, art_city, art_book]


def main():
    if not shutil.which("cwebp"):
        sys.exit("cwebp not found")
    OUT.mkdir(parents=True, exist_ok=True)
    for i, fn in enumerate(ARTS, 1):
        rng = random.Random(1000 + i)
        img, dark = fn(rng)
        color = finish(img, OUT / f"art-{i:02d}.webp", rng, dark)
        print(f"art-{i:02d}.webp {W}x{H} {color} ({fn.__name__})")


if __name__ == "__main__":
    main()

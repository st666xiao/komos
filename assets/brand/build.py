#!/usr/bin/env python3
"""生成 Komos 品牌资产（SVG + PNG + favicon.ico）。

    python3 assets/brand/build.py          # 只写 SVG
    python3 assets/brand/build.py --png    # 再用 Chrome 栅格化出 PNG / ICO（需要 Pillow）

两种跑法最后都会把网页用的图标复制到 web/public/。

字标轮廓来自 src/komos-fredoka-semibold.json，由 src/glyphs.swift 从 Fredoka[wdth,wght].ttf（wght=600）提取，
见 README.md。图形标几何见 docs/design/brand/DECISION.md。
"""
import json
import math
import re
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
SVG_DIR = HERE / "svg"
PNG_DIR = HERE / "png"

C = {
    "light": dict(under="#fbf7ee", page="#1c1c1c", red="#d9382c", tone="#a82319", shadow="#000000", sh=".28",
                  word="#1c1c1c", bg="#f2ecdd"),
    "dark": dict(under="#241f19", page="#e8e0cd", red="#e04536", tone="#b0261b", shadow="#5a4c3c", sh=".35",
                 word="#e8e0cd", bg="#161310"),
}

PAGE = "M4 4H60V60H37L4 27Z"
CURL = "M4 27C14.8 27.2 22.8 28 28.4 29.8Q33.8 31.4 34.4 36.8C36 42.4 36.8 50.2 37 60L4 27Z"
CURL_SHADOW = "M4 27C16 25.8 26.2 25.4 32 27.6Q38.2 29.8 38.6 35.8C39.2 42 38.6 50.2 37 60L4 27Z"
TILE = '<rect x="4" y="4" width="56" height="56" rx="10"'


def tone_dots(step=3.0):
    out = []
    for i in range(-30, 31):
        for j in range(-30, 31):
            x = 32 + (i + j) * step / math.sqrt(2)
            y = 32 + (j - i) * step / math.sqrt(2)
            if not (2 < x < 40 and 24 < y < 62):
                continue
            d = (x - y + 23) / math.sqrt(2)  # 到折线的距离，翻角一侧为正
            r = 1.25 * max(0, 1 - d / 16)
            if d > -1 and r > 0.15:
                out.append(f'<circle cx="{x:.2f}" cy="{y:.2f}" r="{r:.2f}"/>')
    return "".join(out)


def mark_body(theme, tone=True, p="k"):
    c = C[theme]
    dots = (f'<g clip-path="url(#{p}c)" fill="{c["tone"]}">{tone_dots()}</g>' if tone else "")
    defs = f'<clipPath id="{p}t">{TILE}/></clipPath>' + (f'<clipPath id="{p}c"><path d="{CURL}"/></clipPath>' if tone else "")
    body = (f'{TILE} fill="{c["under"]}"/>'
            f'<g clip-path="url(#{p}t)">'
            f'<path d="{PAGE}" fill="{c["page"]}"/>'
            f'<path d="{CURL_SHADOW}" fill="{c["shadow"]}" fill-opacity="{c["sh"]}"/>'
            f'<path d="{CURL}" fill="{c["red"]}"/>{dots}</g>')
    return defs, body


def svg(w, h, defs, body, title):
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w:g} {h:g}" width="{w:g}" height="{h:g}" '
            f'role="img" aria-label="{title}"><title>{title}</title><defs>{defs}</defs>{body}</svg>\n')


def mark(theme, tone=True):
    d, b = mark_body(theme, tone)
    return svg(64, 64, d, b, "Komos")


def mark_mono():
    """单色：没有底页，翻角和墨页之间留一道缝。fill 用 currentColor，嵌进网页时跟随文字颜色。"""
    defs = ('<mask id="m" maskUnits="userSpaceOnUse" x="0" y="0" width="64" height="64">'
            '<rect width="64" height="64" fill="#fff"/>'
            f'<path d="{CURL}" fill="none" stroke="#000" stroke-width="3" stroke-linejoin="round"/></mask>'
            f'<clipPath id="t">{TILE}/></clipPath>')
    body = (f'<g clip-path="url(#t)" fill="currentColor"><path d="{PAGE}" mask="url(#m)"/>'
            f'<path d="{CURL}" mask="url(#m)"/></g>')
    return svg(64, 64, defs, body, "Komos")


def favicon_svg():
    """浏览器标签用：小尺寸扁平版，跟随系统深浅色。"""
    l, d = C["light"], C["dark"]
    style = (f'<style>.u{{fill:{l["under"]}}}.p{{fill:{l["page"]}}}.r{{fill:{l["red"]}}}.s{{fill:{l["shadow"]};fill-opacity:{l["sh"]}}}'
             f'@media (prefers-color-scheme:dark){{.u{{fill:{d["under"]}}}.p{{fill:{d["page"]}}}.r{{fill:{d["red"]}}}'
             f'.s{{fill:{d["shadow"]};fill-opacity:{d["sh"]}}}}}</style>')
    body = (f'{TILE} class="u"/><g clip-path="url(#t)"><path d="{PAGE}" class="p"/>'
            f'<path d="{CURL_SHADOW}" class="s"/><path d="{CURL}" class="r"/></g>')
    return svg(64, 64, style + f'<clipPath id="t">{TILE}/></clipPath>', body, "Komos")


# ---------------------------------------------------------------- 字标

GLYPHS = json.loads((HERE / "src" / "komos-fredoka-semibold.json").read_text())
CAP = GLYPHS["capHeight"]  # 字号 100 时的大写高度
TRACK = 6.0                # 字距 +0.06em
NUM = re.compile(r"-?\d+(?:\.\d+)?")


def shift(d, dx):
    """路径里的坐标都是成对的「x y」：给每对的 x 加 dx。"""
    nums = iter(NUM.findall(d))
    toks = re.split(r"(-?\d+(?:\.\d+)?)", d)
    out, k = [], 0
    for t in toks:
        if NUM.fullmatch(t):
            v = float(next(nums))
            out.append(f"{v + dx if k % 2 == 0 else v:.2f}")
            k += 1
        else:
            out.append(t)
    return "".join(out)


def word_path():
    parts = [shift(g["d"], g["x"] + i * TRACK) for i, g in enumerate(GLYPHS["glyphs"])]
    last = GLYPHS["glyphs"][-1]
    width = last["x"] + last["adv"] + (len(GLYPHS["glyphs"]) - 1) * TRACK
    return "".join(parts), width


WORD_D, WORD_W = word_path()


def bbox_x(d):
    xs = [float(v) for i, v in enumerate(NUM.findall(d)) if i % 2 == 0]
    return min(xs), max(xs)


WX0, WX1 = bbox_x(WORD_D)  # 实际墨迹左右边


def word_g(scale, x, baseline, color):
    return (f'<path transform="translate({x - WX0 * scale:.2f} {baseline:.2f}) scale({scale:.4f})" '
            f'd="{WORD_D}" fill="{color}"/>')


YS = [float(v) for i, v in enumerate(NUM.findall(WORD_D)) if i % 2 == 1]
WY0, WY1 = min(YS), max(YS)  # 上下边（圆字母会略超出大写高和基线）


def wordmark(theme):
    s = 0.4
    w = (WX1 - WX0) * s
    h = (WY1 - WY0) * s
    return svg(round(w, 2), round(h, 2), "", word_g(s, 0, -WY0 * s, C[theme]["word"]), "KOMOS")


def lockup_h(theme):
    """横排：图形标主体 56 高，字的大写高 = 主体 / 1.75，间距 = 主体 / 4。"""
    cap = 56 / 1.75
    s = cap / CAP
    x = 60 + 14
    w = x + (WX1 - WX0) * s + 4
    d, b = mark_body(theme, True)
    return svg(round(w, 2), 64, d, b + word_g(s, x, 32 + cap / 2, C[theme]["word"]), "Komos")


def lockup_v(theme):
    """竖排：图形标居中在上，字宽约为图形标主体的 2.9 倍。"""
    s = 160 / (WX1 - WX0)
    cap = CAP * s
    w = 168
    d, b = mark_body(theme, True)
    mx = (w - 64) / 2
    h = 64 + 14 + cap + 4
    body = f'<g transform="translate({mx:g} 0)">{b}</g>' + word_g(s, (w - 160) / 2, 64 + 14 + cap, C[theme]["word"])
    return svg(w, round(h, 2), d, body, "Komos")


FILES = {
    "logo-mark.svg": lambda: mark("light"),
    "logo-mark-dark.svg": lambda: mark("dark"),
    "logo-mark-small.svg": lambda: mark("light", tone=False),
    "logo-mark-small-dark.svg": lambda: mark("dark", tone=False),
    "logo-mono.svg": mark_mono,
    "logo-wordmark-light.svg": lambda: wordmark("light"),
    "logo-wordmark-dark.svg": lambda: wordmark("dark"),
    "logo-horizontal-light.svg": lambda: lockup_h("light"),
    "logo-horizontal-dark.svg": lambda: lockup_h("dark"),
    "logo-stacked-light.svg": lambda: lockup_v("light"),
    "logo-stacked-dark.svg": lambda: lockup_v("dark"),
    "favicon.svg": favicon_svg,
}


ROOT = {"logo-mark.svg", "logo-horizontal-light.svg", "logo-horizontal-dark.svg", "logo-mono.svg", "favicon.svg"}

# ---------------------------------------------------------------- PNG

CHROME = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"


def render(svg_text, w, h, bg=None):
    """Chrome 无头截图，透明背景；先画大再缩，缩小时抗锯齿更好。"""
    from PIL import Image
    with tempfile.TemporaryDirectory() as td:
        html = Path(td) / "a.html"
        png = Path(td) / "a.png"
        html.write_text(f'<html><body style="margin:0;background:{bg or "transparent"}">'
                        f'<div style="width:{w}px;height:{h}px">{svg_text.replace("<svg ", "<svg style=\"width:100%;height:100%;display:block\" ", 1)}</div></body></html>')
        subprocess.run([CHROME, "--headless=new", "--disable-gpu", "--hide-scrollbars", "--default-background-color=00000000",
                        f"--window-size={w},{h}", f"--screenshot={png}", f"file://{html}"],
                       check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        return Image.open(png).convert("RGBA").crop((0, 0, w, h))


def png_all():
    from PIL import Image
    PNG_DIR.mkdir(exist_ok=True)
    for old in PNG_DIR.glob("*.png"):
        old.unlink()
    big = render(mark("light"), 1024, 1024)
    big_d = render(mark("dark"), 1024, 1024)
    small = render(mark("light", tone=False), 1024, 1024)

    # 根目录：任务书第二批要的那几样
    small.resize((256, 256), Image.LANCZOS).save(HERE / "favicon.ico", sizes=[(16, 16), (32, 32), (48, 48)])
    for n in (192, 512):
        big.resize((n, n), Image.LANCZOS).save(HERE / f"icon-{n}.png")
    # 不透明原稿纸底。maskable 会被系统裁成圆 / 圆角方，图形标缩到 60%，整块落在中间 80% 的安全区里
    for name, n, frac in (("apple-touch-icon.png", 180, .80), ("icon-512-maskable.png", 512, .60)):
        k = int(1024 * frac)
        canvas = Image.new("RGBA", (1024, 1024), C["light"]["bg"])
        canvas.alpha_composite(big.resize((k, k), Image.LANCZOS), ((1024 - k) // 2, (1024 - k) // 2))
        canvas.convert("RGB").resize((n, n), Image.LANCZOS).save(HERE / name)

    # png/：其余尺寸，≤48 用不带网点的小号版
    for n in (16, 32, 48):
        small.resize((n, n), Image.LANCZOS).save(PNG_DIR / f"logo-mark-{n}.png")
    for n in (64, 128, 256, 1024):
        big.resize((n, n), Image.LANCZOS).save(PNG_DIR / f"logo-mark-{n}.png")
        big_d.resize((n, n), Image.LANCZOS).save(PNG_DIR / f"logo-mark-dark-{n}.png")
    for theme in ("light", "dark"):
        t = lockup_h(theme)
        w, h = (float(v) for v in re.search(r'viewBox="0 0 ([\d.]+) ([\d.]+)"', t).groups())
        render(t, 2400, round(2400 * h / w)).resize((1200, round(1200 * h / w)), Image.LANCZOS).save(
            PNG_DIR / f"logo-horizontal-{theme}-1200.png")


WEB_PUBLIC = HERE.parents[1] / "web" / "public"
WEB_FILES = ("favicon.svg", "favicon.ico", "apple-touch-icon.png", "icon-192.png", "icon-512.png", "icon-512-maskable.png")


WEB_PATHS = HERE.parents[1] / "web" / "src" / "components" / "brand" / "brandPaths.ts"


def web_paths_ts():
    """前端 BrandLogo.vue 用的几何数据。横排组合的排法和 lockup_h() 一样。"""
    cap = 56 / 1.75
    s = cap / CAP
    x = 74
    width = x + (WX1 - WX0) * s + 4
    dots = re.findall(r'cx="([\d.]+)" cy="([\d.]+)" r="([\d.]+)"', tone_dots())
    return (
        "// 由 assets/brand/build.py 生成，不要手改。\n"
        f"export const PAGE = '{PAGE}'\n"
        f"export const CURL = '{CURL}'\n"
        f"export const CURL_SHADOW = '{CURL_SHADOW}'\n"
        "/** 翻角上的网点：[cx, cy, r] */\n"
        f"export const TONE: readonly (readonly [number, number, number])[] = [{', '.join(f'[{a}, {b}, {c}]' for a, b, c in dots)}]\n"
        f"export const WORD = '{WORD_D}'\n"
        f"/** 横排组合：viewBox 0 0 {width:.2f} 64，字标 transform */\n"
        f"export const LOCKUP_WIDTH = {width:.2f}\n"
        f"export const LOCKUP_WORD_TRANSFORM = 'translate({x - WX0 * s:.2f} {32 + cap / 2:.2f}) scale({s:.4f})'\n"
    )


def sync_web():
    """把网页要用的图标复制到 web/public/（Vite 原样拷进 dist 根目录），并写出 brandPaths.ts。"""
    import shutil
    WEB_PUBLIC.mkdir(exist_ok=True)
    for name in WEB_FILES:
        shutil.copyfile(HERE / name, WEB_PUBLIC / name)
    WEB_PATHS.parent.mkdir(parents=True, exist_ok=True)
    WEB_PATHS.write_text(web_paths_ts())


if __name__ == "__main__":
    SVG_DIR.mkdir(exist_ok=True)
    for old in SVG_DIR.glob("*.svg"):
        old.unlink()
    for name, fn in FILES.items():
        target = HERE / name if name in ROOT else SVG_DIR / name
        target.write_text(fn())
    print("svg:", len(FILES))
    if "--png" in sys.argv:
        png_all()
        print("png: done")
    if WEB_PUBLIC.parent.is_dir():
        sync_web()
        print("web/public: synced")

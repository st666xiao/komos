"""GitHub 社交预览图（1280×640）。

    python3 assets/brand/social.py              # 生成定稿版 social-preview.png
    python3 assets/brand/social.py all <目录>   # 几个方向各出一张，放到 <目录> 里对比

图形和字标取自 build.py；说明文字用系统字体（macOS 上是 PingFang SC / Avenir Next），
所以换机器重画时字形可能略有不同。GitHub 建议重要内容离四边至少 40px。
"""
import math
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parent.parent
sys.path.insert(0, str(HERE))
import build  # noqa: E402

W, H = 1280, 640
FINAL = "center"

THEMES = {
    "light": dict(bg="#f2ecdd", ink="#1c1c1c", muted="#6b6156", red="#d9382c", line="#d8cfbd"),
    "dark": dict(bg="#161310", ink="#e8e0cd", muted="#a39784", red="#e04536", line="#3a332b"),
}

ZH = "装在 NAS 里的漫画小说书房"
ZH2 = "书库、阅读、同步一站搞定 · 更轻更快，空闲只占约 20 MB"
EN = "A light, fast home for your comics and novels, right on your NAS."
URL = "github.com/st666xiao/komos"


def tag(svg_text, cls):
    return svg_text.replace("<svg ", f'<svg class="{cls}" ', 1)


def dots(w, h, color, opacity):
    """右下角往外渐淡的 45° 网点，和图形标翻角里的网点同一种做法。"""
    step = 14
    out = []
    for j in range(-2, int(h / step) + 3):
        for i in range(-2, int(w / step) + 3):
            x = i * step + (j % 2) * step / 2
            y = j * step * 0.5 * math.sqrt(3)
            d = ((w - x) + (h - y)) / math.sqrt(2)
            r = 4.2 * max(0.0, 1 - d / 330)
            if r > 0.35:
                out.append(f'<circle cx="{x:.1f}" cy="{y:.1f}" r="{r:.2f}"/>')
    return (f'<svg class="dots" viewBox="0 0 {w} {h}" width="{w}" height="{h}">'
            f'<g fill="{color}" fill-opacity="{opacity}">{"".join(out)}</g></svg>')


BASE = """
html,body{{margin:0}}
.c{{position:relative;width:{W}px;height:{H}px;overflow:hidden;background:{bg};color:{ink};
  font-family:"Avenir Next","PingFang SC","Hiragino Sans GB",sans-serif}}
.zh,.zh2{{font-family:"PingFang SC","Hiragino Sans GB",sans-serif}}
.zh{{font-size:40px;font-weight:600;letter-spacing:.04em}}
.zh2{{font-size:24px;color:{muted};letter-spacing:.03em}}
.en{{font-size:22px;color:{muted}}}
.url{{font-size:20px;color:{muted};letter-spacing:.02em}}
.rule{{width:56px;height:4px;background:{red};border-radius:2px}}
.dots{{position:absolute;right:0;bottom:0}}
"""


def side(theme):
    """左边字、右边图形标。"""
    t = THEMES[theme]
    css = """
.word{position:absolute;left:104px;top:178px;height:96px;width:auto}
.rule{position:absolute;left:106px;top:296px}
.zh{position:absolute;left:106px;top:318px}
.zh2{position:absolute;left:106px;top:378px}
.en{position:absolute;left:106px;top:418px}
.url{position:absolute;left:106px;bottom:62px}
.mark{position:absolute;width:340px;height:340px;right:112px;top:146px}
"""
    body = (tag(build.wordmark(theme), "word") + '<div class="rule"></div>'
            f'<div class="zh">{ZH}</div><div class="zh2">{ZH2}</div><div class="en">{EN}</div>'
            f'<div class="url">{URL}</div>' + tag(build.mark(theme), "mark"))
    return t, css, body


def center():
    """居中横排组合，右下角一片淡网点。"""
    t = THEMES["light"]
    css = """
.stack{position:absolute;inset:0;display:flex;flex-direction:column;align-items:center;justify-content:center;
  text-align:center;padding-bottom:24px}
.lock{height:132px;width:auto;margin-bottom:44px}
.zh{margin-bottom:14px}.zh2{margin-bottom:8px}
.url{position:absolute;left:0;right:0;bottom:52px;text-align:center}
"""
    body = (dots(W, H, t["red"], .16)
            + '<div class="stack">' + tag(build.lockup_h("light"), "lock")
            + f'<div class="zh">{ZH}</div><div class="zh2">{ZH2}</div><div class="en">{EN}</div></div>'
            + f'<div class="url">{URL}</div>')
    return t, css, body


def shot():
    """左边字，右边露出半张首页截图。"""
    t = THEMES["light"]
    img = (REPO / "docs/screenshots/01-home.png").as_uri()
    css = """
.word{position:absolute;left:88px;top:136px;height:64px;width:auto}
.rule{position:absolute;left:90px;top:226px}
.zh{position:absolute;left:90px;top:246px;font-size:34px;line-height:1.3}
.zh2{position:absolute;left:90px;top:352px;font-size:21px;width:420px;line-height:1.55}
.en{position:absolute;left:90px;top:434px;font-size:19px;width:400px;line-height:1.45}
.url{position:absolute;left:90px;bottom:56px;font-size:18px}
.shot{position:absolute;left:560px;top:72px;width:900px;border-radius:10px;
  box-shadow:0 2px 0 rgba(0,0,0,.06),0 24px 60px rgba(60,40,20,.22);border:1px solid #d8cfbd}
"""
    zh = "装在 NAS 里的<br>漫画小说书房"
    zh2 = "书库、阅读、同步一站搞定<br>更轻更快，空闲只占约 20 MB"
    body = (tag(build.wordmark("light"), "word") + '<div class="rule"></div>'
            f'<div class="zh">{zh}</div><div class="zh2">{zh2}</div><div class="en">{EN}</div>'
            f'<div class="url">{URL}</div><img class="shot" src="{img}">')
    return t, css, body


VARIANTS = {
    "paper": lambda: side("light"),
    "ink": lambda: side("dark"),
    "center": center,
    "shot": shot,
}


def page(name):
    t, css, body = VARIANTS[name]()
    style = BASE.format(W=W, H=H, **t) + css
    return f'<!doctype html><html><head><meta charset="utf-8"><style>{style}</style></head><body><div class="c">{body}</div></body></html>'


def render(name, out):
    from PIL import Image
    with tempfile.TemporaryDirectory() as td:
        html = Path(td) / "s.html"
        png = Path(td) / "s.png"
        html.write_text(page(name), encoding="utf-8")
        subprocess.run([build.CHROME, "--headless=new", "--disable-gpu", "--hide-scrollbars",
                        "--allow-file-access-from-files", "--force-device-scale-factor=2",
                        f"--window-size={W},{H}", f"--screenshot={png}", html.as_uri()],
                       check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        img = Image.open(png).convert("RGB").crop((0, 0, W * 2, H * 2)).resize((W, H), Image.LANCZOS)
        img.save(out, optimize=True)
    print(out, out.stat().st_size, "bytes")


if __name__ == "__main__":
    if len(sys.argv) > 2 and sys.argv[1] == "all":
        d = Path(sys.argv[2])
        d.mkdir(parents=True, exist_ok=True)
        for n in VARIANTS:
            render(n, d / f"social-{n}.png")
    else:
        render(FINAL, HERE / "social-preview.png")

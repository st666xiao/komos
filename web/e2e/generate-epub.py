#!/usr/bin/env python3
"""Generate deterministic Chinese reflowable EPUB fixtures (LTR + RTL vertical) for e2e."""

import argparse
from pathlib import Path
from zipfile import ZIP_DEFLATED, ZIP_STORED, ZipFile

PNG_1X1 = bytes.fromhex(
    "89504e470d0a1a0a0000000d49484452000000010000000108000000003a7e9b55"
    "0000000a49444154789c636000000002000148afa4710000000049454e44ae426082"
)


def write_epub(
    dest: Path, *, title: str, direction: str, chapters: list[dict], extra_nav: str = "",
    writing_mode: str = "",
):
    manifest_items = [
        '<item id="nav" properties="nav" href="nav.xhtml" media-type="application/xhtml+xml"/>',
        '<item id="cover" properties="cover-image" href="cover.png" media-type="image/png"/>',
    ]
    spine_items = []
    nav_items = []
    for ch in chapters:
        cid = ch["id"]
        href = f"{cid}.xhtml"
        manifest_items.append(f'<item id="{cid}" href="{href}" media-type="application/xhtml+xml"/>')
        spine_items.append(f'<itemref idref="{cid}"/>')
        children_html = ""
        if ch.get("children"):
            sub = "".join(
                f'<li><a href="{href}#{child["anchor"]}">{child["title"]}</a></li>'
                for child in ch["children"]
            )
            children_html = f"<ol>{sub}</ol>"
        nav_items.append(f'<li><a href="{href}">{ch["title"]}</a>{children_html}</li>')

    opf = f'''<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" xml:lang="zh">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:identifier id="pub-id">urn:komga-rs:synthetic:{dest.stem}</dc:identifier>
    <dc:title>{title}</dc:title>
    <dc:creator>林深</dc:creator>
    <dc:language>zh</dc:language>
    <dc:publisher>合成书局</dc:publisher>
    <meta property="rendition:layout">reflowable</meta>
  </metadata>
  <manifest>
    {"".join(manifest_items)}
  </manifest>
  <spine page-progression-direction="{direction}">
    {"".join(spine_items)}
  </spine>
</package>'''

    nav = f'''<?xml version="1.0" encoding="utf-8"?>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops" xml:lang="zh" lang="zh">
<head><title>目录</title></head>
<body>
  <nav epub:type="toc">
    <ol>{"".join(nav_items)}</ol>
  </nav>
  {extra_nav}
</body>
</html>'''

    with ZipFile(dest, "w", ZIP_DEFLATED) as zf:
        zf.writestr("mimetype", "application/epub+zip", compress_type=ZIP_STORED)
        zf.writestr(
            "META-INF/container.xml",
            '<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">'
            '<rootfiles><rootfile full-path="OPS/book.opf" media-type="application/oebps-package+xml"/></rootfiles>'
            "</container>",
        )
        zf.writestr("OPS/book.opf", opf)
        zf.writestr("OPS/nav.xhtml", nav)
        zf.writestr("OPS/cover.png", PNG_1X1)
        writing_style = f"<style>html {{ writing-mode: {writing_mode}; }}</style>" if writing_mode else ""
        for ch in chapters:
            body = ch["body"]
            xhtml = f'''<?xml version="1.0" encoding="utf-8"?>
<html xmlns="http://www.w3.org/1999/xhtml" xml:lang="zh" lang="zh">
<head><title>{ch["title"]}</title>{writing_style}</head>
<body>
  <h2>{ch["title"]}</h2>
  {body}
</body>
</html>'''
            zf.writestr(f'OPS/{ch["id"]}.xhtml', xhtml)


def para(seed: str, count: int) -> str:
    return "\n".join(
        f"<p>{seed} 第{i + 1}段：海风穿过灯塔下的石阶，夜色把港口的灯火推得很远，值和班的记录本摊在橡木桌上，墨水还没有干透，远处货轮的汽笛声沿着防波堤慢慢散开。</p>"
        for i in range(count)
    )


def generate(folder: Path, *, s4_navigation: bool = False):
    (folder / "Lighthouse").mkdir(parents=True, exist_ok=True)
    (folder / "VerticalMemo").mkdir(parents=True, exist_ok=True)
    lighthouse_chapters = [
        {
            "id": "ch0",
            "title": "序 · 港口的规定",
            "body": para("港口规定晚上六点关掉半数路灯。", 36),
        },
        {
            "id": "ch1",
            "title": "第一章 · 防波堤",
            "body": (
                '<p id="quote-target">所谓值班，其实就是替一座城市记住它自己还醒着。</p>\n'
                + para("阿澄沿着防波堤走到底端。", 36)
            ),
        },
        {
            "id": "ch2",
            "title": "第二章 · 搪瓷杯",
            "body": para("桌上放着一只积了茶垢的白色搪瓷杯。", 32),
        },
        {
            "id": "ch3",
            "title": "第三章 · 灯塔的值班表",
            "children": [
                {"anchor": "wind", "title": "风向"},
                {"anchor": "step7", "title": "第七级台阶"},
            ],
            "body": (
                para("值班表上用圆珠笔记录着风向与潮汐。", 16)
                + '<h3 id="wind">风向</h3>\n'
                + para("十点钟风向由东南转成正东。", 14)
                + '<h3 id="step7">第七级台阶</h3>\n'
                + '<p id="ticket">午夜巡楼时，她在第七级台阶发现了一张二十年前的旧船票，票根边角已经磨圆。</p>\n'
                + para("她把旧船票夹回值班表里面。", 12)
            ),
        },
    ]
    extra_nav = ""
    if s4_navigation:
        lighthouse_chapters[0]["body"] = (
            '<p><a href="ch2.xhtml#cup">查看搪瓷杯注记</a></p>' + lighthouse_chapters[0]["body"]
        )
        lighthouse_chapters[2]["body"] = '<h2 id="cup">搪瓷杯注记</h2>' + lighthouse_chapters[2]["body"]
        extra_nav = """
  <nav epub:type="landmarks">
    <ol><li><a epub:type="bodymatter" href="ch2.xhtml#cup">正文地标</a></li></ol>
  </nav>
  <nav epub:type="page-list">
    <ol><li><a href="ch3.xhtml#step7">57</a></li></ol>
  </nav>"""
    write_epub(
        folder / "Lighthouse" / "Lighthouse.epub",
        title="灯塔与船票",
        direction="ltr",
        chapters=lighthouse_chapters,
        extra_nav=extra_nav,
    )

    vertical_chapters = [
        {
            "id": "v1",
            "title": "卷一 · 潮汐志",
            "body": para("山海之间的潮汐按月相起伏，纸墨横直各有气象。", 90),
        },
        {
            "id": "v2",
            "title": "卷二 · 泊舟记",
            "body": para("暮色四合时渔火泊在浅湾，书页向右展开。", 45),
        },
        {
            "id": "v3",
            "title": "卷三 · 归帆录",
            "body": para("天明之前风起东南，灯火逐一熄灭。", 40),
        },
    ]
    write_epub(
        folder / "VerticalMemo" / "VerticalMemo.epub", title="山海札记",
        direction="rtl", chapters=vertical_chapters, writing_mode="vertical-rl",
    )


def write_epub2_large_ncx(dest: Path, *, title: str, chapters: int):
    dest.parent.mkdir(parents=True, exist_ok=True)
    manifest_items = ['<item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>']
    spine_items = []
    nav_points = []
    for i in range(1, chapters + 1):
        cid = f"ch{i:04d}"
        href = f"Text/{cid}.xhtml"
        manifest_items.append(f'<item id="{cid}" href="{href}" media-type="application/xhtml+xml"/>')
        spine_items.append(f'<itemref idref="{cid}"/>')
        nav_points.append(
            f'<navPoint id="navPoint-{i}" playOrder="{i}">'
            f'<navLabel><text>第 {i} 章</text></navLabel>'
            f'<content src="{href}"/>'
            f"</navPoint>"
        )

    opf = f'''<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" unique-identifier="BookId" version="2.0">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
    <dc:identifier id="BookId">urn:komga-rs:synthetic:{dest.stem}</dc:identifier>
    <dc:title>{title}</dc:title>
    <dc:creator>合成作者</dc:creator>
    <dc:language>zh</dc:language>
  </metadata>
  <manifest>
    {"".join(manifest_items)}
  </manifest>
  <spine toc="ncx">
    {"".join(spine_items)}
  </spine>
</package>'''

    ncx = f'''<?xml version="1.0" encoding="utf-8"?>
<!DOCTYPE ncx PUBLIC "-//NISO//DTD ncx 2005-1//EN" "http://www.daisy.org/z3986/2005/ncx-2005-1.dtd">
<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1">
  <head>
    <meta name="dtb:uid" content="urn:komga-rs:synthetic:{dest.stem}"/>
    <meta name="dtb:depth" content="1"/>
  </head>
  <docTitle><text>{title}</text></docTitle>
  <navMap>
    {"".join(nav_points)}
  </navMap>
</ncx>'''

    with ZipFile(dest, "w", ZIP_DEFLATED) as zf:
        zf.writestr("mimetype", "application/epub+zip", compress_type=ZIP_STORED)
        zf.writestr(
            "META-INF/container.xml",
            '<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">'
            '<rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>'
            "</container>",
        )
        zf.writestr("OEBPS/content.opf", opf)
        zf.writestr("OEBPS/toc.ncx", ncx)
        for i in range(1, chapters + 1):
            xhtml = f'''<?xml version="1.0" encoding="utf-8"?>
<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.1//EN" "http://www.w3.org/TR/xhtml11/DTD/xhtml11.dtd">
<html xmlns="http://www.w3.org/1999/xhtml" xml:lang="zh">
<head><title>第 {i} 章</title></head>
<body>
  <h2>第 {i} 章</h2>
  <p>第 {i} 章正文：这是长目录测试的第 {i} 节。</p>
</body>
</html>'''
            zf.writestr(f"OEBPS/Text/ch{i:04d}.xhtml", xhtml)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument("--large-ncx", action="store_true")
    parser.add_argument("--s4-navigation", action="store_true")
    args = parser.parse_args()
    if args.large_ncx:
        write_epub2_large_ncx(args.folder / "LargeNcx" / "LargeNcx.epub", title="千章长卷", chapters=2000)
    else:
        generate(args.folder, s4_navigation=args.s4_navigation)

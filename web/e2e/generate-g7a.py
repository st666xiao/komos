#!/usr/bin/env python3
"""Generate deterministic CBZ and EPUB fixtures for G7a e2e tests."""

import argparse
from pathlib import Path
import struct
from xml.etree.ElementTree import Element, SubElement, tostring
from zipfile import ZIP_DEFLATED, ZIP_STORED, ZipFile
import zlib

PNG_1X1 = bytes.fromhex(
    "89504e470d0a1a0a0000000d49484452000000010000000108000000003a7e9b55"
    "0000000a49444154789c636000000002000148afa4710000000049454e44ae426082"
)


def _chunk(kind: bytes, payload: bytes) -> bytes:
    return struct.pack(">I", len(payload)) + kind + payload + struct.pack(">I", zlib.crc32(kind + payload))


def page_png(rgb: tuple[int, int, int], width: int = 240, height: int = 360) -> bytes:
    row = b"\x00" + bytes(rgb) * width
    raw = row * height
    ihdr = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + _chunk(b"IHDR", ihdr) + _chunk(b"IDAT", zlib.compress(raw)) + _chunk(b"IEND", b"")


def write_cbz(dest: Path, series: str, title: str, number: int, rgb: tuple[int, int, int]):
    dest.parent.mkdir(parents=True, exist_ok=True)
    meta = Element("ComicInfo")
    for k, v in (("Series", series), ("Title", title), ("Number", str(number)), ("Writer", "合成作者")):
        SubElement(meta, k).text = v
    with ZipFile(dest, "w", ZIP_STORED) as zf:
        zf.writestr("ComicInfo.xml", tostring(meta, encoding="utf-8"))
        zf.writestr("01.png", page_png(rgb))
        zf.writestr("02.png", page_png((rgb[1], rgb[2], rgb[0])))


def write_epub(dest: Path, *, title: str, series_title: str, number: int, chapters: list[dict]):
    dest.parent.mkdir(parents=True, exist_ok=True)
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
        nav_items.append(f'<li><a href="{href}">{ch["title"]}</a></li>')

    opf = f'''<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" xml:lang="zh">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:identifier id="pub-id">urn:komga-rs:g7a:{dest.stem}</dc:identifier>
    <dc:title>{title}</dc:title>
    <dc:creator>林深</dc:creator>
    <dc:language>zh</dc:language>
    <dc:publisher>合成书局</dc:publisher>
    <meta property="rendition:layout">reflowable</meta>
    <meta property="belongs-to-collection" id="c01">{series_title}</meta>
    <meta refines="#c01" property="collection-type">series</meta>
    <meta refines="#c01" property="group-position">{number}</meta>
  </metadata>
  <manifest>
    {"".join(manifest_items)}
  </manifest>
  <spine page-progression-direction="ltr">
    {"".join(spine_items)}
  </spine>
</package>'''

    nav = f'''<?xml version="1.0" encoding="utf-8"?>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops" xml:lang="zh" lang="zh">
<head><title>目录</title></head>
<body>
  <nav epub:type="toc"><ol>{"".join(nav_items)}</ol></nav>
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
        for ch in chapters:
            xhtml = f'''<?xml version="1.0" encoding="utf-8"?>
<html xmlns="http://www.w3.org/1999/xhtml" xml:lang="zh" lang="zh">
<head><title>{ch["title"]}</title></head>
<body><h2>{ch["title"]}</h2>{ch["body"]}</body>
</html>'''
            zf.writestr(f'OPS/{ch["id"]}.xhtml', xhtml)


def para(text: str, count: int) -> str:
    return "\n".join(f"<p>{text} 第{i + 1}段：铁轨沿着雪原向北延伸。</p>" for i in range(count))


def init_home(main_dir: Path, private_dir: Path):
    write_cbz(main_dir / "SeriesA" / "01.cbz", "海港町物语", "海港町物语 第 1 卷", 1, (48, 86, 114))
    write_cbz(main_dir / "SeriesB" / "01.cbz", "未读测试系列", "未读测试系列 第 1 卷", 1, (104, 72, 92))
    write_cbz(main_dir / "SeriesC" / "01.cbz", "星屑邮局", "星屑邮局 第 1 卷", 1, (64, 108, 84))
    write_cbz(main_dir / "SeriesC" / "02.cbz", "星屑邮局", "星屑邮局 第 2 卷", 2, (74, 118, 94))
    write_cbz(main_dir / "SeriesD" / "01.cbz", "月下的图书馆", "月下的图书馆 第 1 卷", 1, (90, 82, 130))
    write_cbz(main_dir / "SeriesD" / "02.cbz", "月下的图书馆", "月下的图书馆 第 2 卷", 2, (100, 92, 140))
    write_cbz(main_dir / "SeriesE" / "01.cbz", "夏日短篇合集", "夏日短篇合集", 1, (132, 84, 52))
    write_cbz(main_dir / "SeriesF" / "01.cbz", "冬季短篇集", "冬季短篇集 上", 1, (72, 92, 108))
    write_cbz(private_dir / "PrivateSeries" / "01.cbz", "私有书库系列", "私有书库 第 1 卷", 1, (110, 52, 52))


def add_follow(main_dir: Path):
    write_cbz(main_dir / "SeriesA" / "02.cbz", "海港町物语", "海港町物语 第 2 卷", 2, (58, 96, 124))
    write_cbz(main_dir / "SeriesA" / "03.cbz", "海港町物语", "海港町物语 第 3 卷", 3, (68, 106, 134))


def init_epub(epub_dir: Path):
    for vol in (1, 2, 3):
        write_epub(
            epub_dir / "NorthRail" / f"0{vol}.epub",
            title=f"北方铁道纪行 · 第 {vol} 卷",
            series_title="北方铁道纪行",
            number=vol,
            chapters=[
                {"id": "c1", "title": f"第 {vol} 卷 · 第一章", "body": para(f"第{vol}卷起点站。", 10)},
                {"id": "c2", "title": f"第 {vol} 卷 · 终点站", "body": para(f"第{vol}卷终点站。", 10)},
            ],
        )
    write_epub(
        epub_dir / "SnowNote" / "01.epub",
        title="雪国手帖",
        series_title="雪国手帖",
        number=1,
        chapters=[
            {"id": "s1", "title": "雪国序章", "body": para("雪国手帖正文。", 8)},
        ],
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    sub = parser.add_subparsers(dest="cmd", required=True)
    p1 = sub.add_parser("init-home")
    p1.add_argument("main_dir", type=Path)
    p1.add_argument("private_dir", type=Path)
    p2 = sub.add_parser("add-follow")
    p2.add_argument("main_dir", type=Path)
    p3 = sub.add_parser("epub")
    p3.add_argument("epub_dir", type=Path)
    args = parser.parse_args()
    if args.cmd == "init-home":
        init_home(args.main_dir, args.private_dir)
    elif args.cmd == "add-follow":
        add_follow(args.main_dir)
    elif args.cmd == "epub":
        init_epub(args.epub_dir)

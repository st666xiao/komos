"""Small, reproducible manga shelves for M6-1. Only synthetic images and metadata."""
from pathlib import Path
import struct
import sys
from xml.etree.ElementTree import Element, SubElement, tostring
from zipfile import ZIP_STORED, ZipFile
import zlib


PALETTES = (
    ((41, 86, 111), (221, 172, 95), (252, 230, 185)),
    ((41, 95, 86), (166, 192, 156), (233, 214, 153)),
    ((117, 66, 80), (217, 122, 114), (248, 214, 175)),
    ((81, 77, 133), (172, 130, 190), (240, 214, 174)),
    ((132, 81, 49), (211, 164, 117), (248, 224, 173)),
)


def chunk(kind, payload):
    return struct.pack(">I", len(payload)) + kind + payload + struct.pack(">I", zlib.crc32(kind + payload))


def page_image(seed, page):
    width, height = (720, 360) if page == 2 else (240, 360)
    ink, middle, paper = PALETTES[seed % len(PALETTES)]
    rows = bytearray()
    for y in range(height):
        rows.append(0)
        for x in range(width):
            peak = 236 - abs((x + seed * 17) % 250 - 129) // 2
            ridge = peak + 36 + abs((x + 83) % 219 - 112) // 3
            sun = (x - width * (0.36 + (seed % 4) / 20)) ** 2 + (y - 94) ** 2 < 44 ** 2
            if x < 8 or y < 8 or x >= width - 8 or y >= height - 8:
                pixel = paper
            elif x % max(1, width // 3) in (0, 1) and page == 3:
                pixel = paper
            elif y > ridge:
                pixel = ink if (x * 2 + y) % 27 > 1 else middle
            elif y > peak:
                pixel = middle
            else:
                pixel = paper if sun else ink
            rows.extend(pixel)
    header = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b"")


def make_volume(root, name, title, seed, tags, full=False):
    series = root / name
    series.mkdir(parents=True)
    metadata = Element("ComicInfo")
    for field, value in (("Series", name), ("Title", title), ("Number", "1"), ("Tags", tags),
                         ("Genre", tags.split(",")[0]), ("Writer", "合成作者")):
        SubElement(metadata, field).text = value
    with ZipFile(series / "01.cbz", "w", ZIP_STORED) as archive:
        archive.writestr("ComicInfo.xml", tostring(metadata, encoding="utf-8"))
        archive.writestr("01.png", page_image(seed, 1))
        if full:
            archive.writestr("02.png", page_image(seed, 2))
            archive.writestr("03.png", page_image(seed, 3))


if __name__ == "__main__":
    root = Path(sys.argv[1])
    make_volume(root, "海风来信", "The Complete Book", 0, "旅行,日常", full=True)
    make_volume(root, "山城摄影簿", "山城摄影簿", 1, "旅行,摄影")
    make_volume(root, "漫长的站台", "漫长的站台", 2, "日常")
    make_volume(root, "湖面邮局", "湖面邮局", 3, "旅行")
    for issue in range(22):
        make_volume(root, f"纸上风景 {issue + 1:02}", f"纸上风景 第 {issue + 1:02} 册", issue + 4,
                    ("摄影", "科幻", "旅行", "日常", "短篇")[issue % 5])

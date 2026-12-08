"""为 G1b 生成 65 本轻量合成 CBZ（4 部系列，不同页数/作者/标签），用于验证分页加载 60->65、合集与批量编辑。"""
from pathlib import Path
import struct
import sys
from xml.etree.ElementTree import Element, SubElement, tostring
from zipfile import ZIP_STORED, ZipFile
import zlib


def make_png(width: int, height: int, rgb: tuple[int, int, int]) -> bytes:
    row = bytes([0]) + bytes(rgb) * width
    raw = row * height
    ihdr = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)

    def chunk(kind: bytes, payload: bytes) -> bytes:
        return (
            struct.pack(">I", len(payload))
            + kind
            + payload
            + struct.pack(">I", zlib.crc32(kind + payload))
        )

    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b"")


PALETTE = [
    make_png(120, 180, (44, 88, 114)),
    make_png(120, 180, (48, 102, 82)),
    make_png(120, 180, (138, 66, 60)),
    make_png(120, 180, (112, 84, 52)),
]


def write_cbz(
    folder: Path,
    filename: str,
    series: str,
    title: str,
    number: int,
    pages: int,
    writer: str,
    tags: str,
    seed: int,
) -> None:
    folder.mkdir(parents=True, exist_ok=True)
    metadata = Element("ComicInfo")
    for field, value in (
        ("Series", series),
        ("Title", title),
        ("Number", str(number)),
        ("Writer", writer),
        ("Tags", tags),
        ("Summary", f"{series} 第 {number} 卷合成简介"),
    ):
        SubElement(metadata, field).text = value

    img = PALETTE[seed % len(PALETTE)]
    with ZipFile(folder / filename, "w", ZIP_STORED) as archive:
        archive.writestr("ComicInfo.xml", tostring(metadata, encoding="utf-8"))
        for page in range(1, pages + 1):
            archive.writestr(f"{page:02}.png", img)


if __name__ == "__main__":
    root = Path(sys.argv[1])
    write_cbz(root / "夏日水族馆", "01.cbz", "夏日水族馆", "水母与玻璃", 1, 2, "水野晴", "日常,海边", 0)
    write_cbz(root / "夏日水族馆", "02.cbz", "夏日水族馆", "夜光水槽", 2, 6, "水野晴", "日常,海边", 0)

    write_cbz(root / "星降之夜", "01.cbz", "星降之夜", "天文台来客", 1, 4, "星野灯", "科幻,日常", 1)
    write_cbz(root / "星降之夜", "02.cbz", "星降之夜", "彗星信号", 2, 10, "星野灯", "科幻,日常", 1)

    write_cbz(root / "海边画室", "01.cbz", "海边画室", "海风写生", 1, 8, "白石风", "摄影,旅行", 2)
    write_cbz(root / "海边画室", "02.cbz", "海边画室", "白昼暗房", 2, 14, "白石风", "摄影,旅行", 2)

    for issue in range(1, 60):
        pages = 20 if issue == 59 else 2
        writer = "水野晴" if issue == 1 else "长篇作者"
        write_cbz(
            root / "长篇连载",
            f"{issue:02}.cbz",
            "长篇连载",
            f"长篇连载 第 {issue:02} 卷",
            issue,
            pages,
            writer,
            "连载",
            3,
        )

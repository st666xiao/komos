"""Build a small synthetic library for the administration browser tests."""
import os
import struct
import sys
import zlib
from pathlib import Path
from runpy import run_path
from zipfile import ZipFile, ZipInfo


def png(blank):
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    width, height = 48, 64
    pixels = b"".join(b"\x00" + bytes(
        255 if blank else (32 if (x // 8 + y // 8) % 2 else 224)
        for x in range(width)
    ) for y in range(height))
    return (b"\x89PNG\r\n\x1a\n"
            + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 0, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(pixels)) + chunk(b"IEND", b""))


def write_book(path, *pages):
    with ZipFile(path, "w") as archive:
        for index, image in enumerate(pages, start=1):
            archive.writestr(ZipInfo(f"{index:02}.png"), image)


def make_library(base, with_conversion):
    shelf = base / "Library"
    series = shelf / "Synthetic Series"
    series.mkdir(parents=True)

    color = png(False)
    solid = png(True)
    write_book(series / "Blank Cover.cbz", solid, color)
    write_book(series / "Copy Keep.cbz", color, solid)
    (series / "Copy Remove.cbz").write_bytes((series / "Copy Keep.cbz").read_bytes())
    write_book(base / "repaired.cbz", color)
    (base / "cover.png").write_bytes(color)
    repaired = (base / "repaired.cbz").read_bytes()
    (series / "Broken Archive.cbz").write_bytes(repaired[:-22] + bytes(22))
    if with_conversion:
        fixture = run_path(Path(__file__).resolve().parents[2] / "tests/fixtures/gen_rar.py")
        fixture["generate"](series / "Convert Me.cbr", 5, [("01.png", color)])


if __name__ == "__main__":
    base = Path(sys.argv[1])
    if sys.argv[2] == "repair":
        broken = base / "Library/Synthetic Series/Broken Archive.cbz"
        previous = broken.stat()
        repaired = (base / "repaired.cbz").read_bytes()
        assert len(repaired) == previous.st_size
        broken.write_bytes(repaired)
        os.utime(broken, ns=(previous.st_atime_ns, previous.st_mtime_ns))
    else:
        make_library(base, with_conversion=sys.argv[2] == "write")

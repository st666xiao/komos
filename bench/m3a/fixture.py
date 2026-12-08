#!/usr/bin/env python3
"""Create a synthetic CBZ with a roughly 15 MiB PNG, using bounded memory."""
import argparse
from pathlib import Path
import random
import struct
import tempfile
import zipfile
import zlib


def chunk(file, kind, payload):
    file.write(struct.pack(">I", len(payload)))
    file.write(kind)
    file.write(payload)
    file.write(struct.pack(">I", zlib.crc32(payload, zlib.crc32(kind))))


def make_large_png(path):
    width, height = 5200, 4000
    noise_size = width // 4 * 3
    rng = random.Random(0xC0FFEE)
    row = bytearray(1 + width * 3)
    compressor = zlib.compressobj(level=6)
    with path.open("wb") as file:
        file.write(b"\x89PNG\r\n\x1a\n")
        chunk(file, b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
        for _ in range(height):
            row[1:1 + noise_size] = rng.randbytes(noise_size)
            payload = compressor.compress(row)
            if payload:
                chunk(file, b"IDAT", payload)
        chunk(file, b"IDAT", compressor.flush())
        chunk(file, b"IEND", b"")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("archive", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as temp:
        png = Path(temp) / "page.png"
        make_large_png(png)
        print(f"png_bytes={png.stat().st_size} dimensions=5200x4000 rgb8")
        with zipfile.ZipFile(args.archive, "x", compression=zipfile.ZIP_STORED) as archive:
            archive.write(png, arcname="page.png")


if __name__ == "__main__":
    main()

"""Generate synthetic EAN-13 images and CBZ fixtures using the standard library."""

import argparse
from pathlib import Path
import struct
from zipfile import ZipFile
import zlib

LEFT = ("0001101", "0011001", "0010011", "0111101", "0100011",
        "0110001", "0101111", "0111011", "0110111", "0001011")
PARITY = ("LLLLLL", "LLGLGG", "LLGGLG", "LLGGGL", "LGLLGG",
          "LGGLLG", "LGGGLL", "LGLGLG", "LGLGGL", "LGGLGL")
ISBN = "9780306406157"
OTHER_EAN = "4006381333931"


def png(digits=None):
    def invert(bits):
        return bits.translate(str.maketrans("01", "10"))

    modules = ""
    if digits:
        left = "".join(
            LEFT[int(digit)] if parity == "L" else invert(LEFT[int(digit)])[::-1]
            for parity, digit in zip(PARITY[int(digits[0])], digits[1:7])
        )
        right = "".join(invert(LEFT[int(digit)]) for digit in digits[7:])
        modules = "101" + left + "01010" + right + "101"
    row = bytes(0 if bit == "1" else 255 for bit in modules.ljust(95, "0"))
    row = b"\xff" * 48 + b"".join(bytes([pixel]) * 5 for pixel in row) + b"\xff" * 48
    blank = b"\x00" + b"\xff" * len(row)
    data = blank * 48 + (b"\x00" + row) * 160 + blank * 48

    def chunk(kind, data):
        return (struct.pack(">I", len(data)) + kind + data
                + struct.pack(">I", zlib.crc32(kind + data)))

    return (b"\x89PNG\r\n\x1a\n"
            + chunk(b"IHDR", struct.pack(">IIBBBBB", len(row), 256, 8, 0, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(data)) + chunk(b"IEND", b""))


def generate(folder):
    folder.mkdir(parents=True, exist_ok=True)
    for name, pages in {
        "Last": {7: ISBN}, "First": {1: ISBN},
        "Invalid": {7: OTHER_EAN}, "Absent": {}, "Middle": {4: ISBN},
        "PageOrder": {7: ISBN, 1: "9780140328721"}, "Priority": {7: ISBN},
    }.items():
        with ZipFile(folder / f"{name}.cbz", "w") as archive:
            for page in range(1, 8):
                archive.writestr(f"{page}.png", png(pages.get(page)))
            if name == "Priority":
                archive.writestr("ComicInfo.xml", """<ComicInfo><Title>Comic fixture</Title>
                    <Series>Comic Series</Series><GTIN>9780140328721</GTIN></ComicInfo>""")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    generate(parser.parse_args().folder)

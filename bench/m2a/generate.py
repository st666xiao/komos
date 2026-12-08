#!/usr/bin/env python3
"""Generate the synthetic M2a scan workload from deterministic PNGs."""

import argparse
import json
from pathlib import Path
from struct import pack
from xml.etree.ElementTree import Element, SubElement, tostring
from zipfile import ZIP_STORED, ZipFile, ZipInfo
from zlib import compress, crc32

ZIP_TIME = (2026, 1, 1, 0, 0, 0)
PNG_SIGNATURE = b"\x89PNG\r\n\x1a\n"
LARGE_PADDING_BYTES = 2 * 1024**3
BLOCK_BYTES = 4 * 1024**2


def png_chunk(tag, data):
    checksum = crc32(data, crc32(tag))
    return pack(">I", len(data)) + tag + data + pack(">I", checksum)


def png_parts(color):
    width, height = 8, 8
    header = pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    row = b"\x00" + bytes((color, 255 - color, 127)) * width
    return (
        PNG_SIGNATURE + png_chunk(b"IHDR", header),
        png_chunk(b"IDAT", compress(row * height)) + png_chunk(b"IEND", b""),
    )


def pages():
    return [b"".join(png_parts(color)) for color in range(60)]


def zip_info(name):
    entry = ZipInfo(name, ZIP_TIME)
    entry.compress_type = ZIP_STORED
    entry.create_system = 3
    entry.external_attr = 0o100644 << 16
    return entry


def comic_info(series, number):
    root = Element("ComicInfo")
    for key, value in {
        "Series": series,
        "Title": f"{series} - Synthetic book {number}",
        "Number": str(number),
        "Writer": "Synthetic author",
        "Genre": "Fixture",
    }.items():
        SubElement(root, key).text = value
    return tostring(root, encoding="utf-8")


def small_book(path, images, count, number):
    with ZipFile(path, "x") as archive:
        archive.writestr(zip_info("ComicInfo.xml"), comic_info(path.parent.name, number))
        for index in range(count):
            archive.writestr(zip_info(f"p{index:02}.png"), images[index])


def large_book(path, images):
    # A private ancillary PNG chunk can carry arbitrary bytes while keeping the
    # image valid. Repeating a 4 MiB chunk streams the ZIP > 2 GiB at low RSS.
    prefix, suffix = png_parts(0)
    chunk = png_chunk(b"raNd", bytes(BLOCK_BYTES))
    total_page_bytes = len(prefix) + len(suffix) + len(chunk) * (LARGE_PADDING_BYTES // BLOCK_BYTES)

    with ZipFile(path, "x") as archive:
        archive.writestr(zip_info("ComicInfo.xml"), comic_info(path.parent.name, 1))
        with archive.open(zip_info("p00.png"), "w", force_zip64=True) as page:
            page.write(prefix)
            for _ in range(LARGE_PADDING_BYTES // BLOCK_BYTES):
                page.write(chunk)
            page.write(suffix)
        for index in range(1, 21):
            archive.writestr(zip_info(f"p{index:02}.png"), images[index])

    assert path.stat().st_size > LARGE_PADDING_BYTES
    return total_page_bytes


def generate(destination, small_count, include_large):
    destination.mkdir(parents=True, exist_ok=True)
    library = destination / "library"
    library.mkdir()
    images = pages()
    totals = {
        "book_count": 0,
        "series_count": 0,
        "page_count": 0,
        "largest_archive_bytes": 0,
        "largest_page_bytes": None,
        "largest_archive_allocated_bytes": 0,
    }

    for index in range(small_count):
        series, number = (
            (f"Single-{index + 1:04}", 1)
            if index < 3300
            else (f"Series-{(index - 3300) // 20 + 1:03}", (index - 3300) % 20 + 1)
        )
        folder = library / series
        if number == 1:
            folder.mkdir()
            totals["series_count"] += 1
        path = folder / f"Book {number}.cbz"
        count = 20 + index % 41
        small_book(path, images, count, number)
        totals["book_count"] += 1
        totals["page_count"] += count
        stat = path.stat()
        if stat.st_size > totals["largest_archive_bytes"]:
            totals["largest_archive_bytes"] = stat.st_size
            totals["largest_archive_allocated_bytes"] = stat.st_blocks * 512

    if include_large:
        folder = library / "Large-ZIP64"
        folder.mkdir()
        path = folder / "Synthetic ZIP64.cbz"
        totals["largest_page_bytes"] = large_book(path, images)
        stat = path.stat()
        totals["largest_archive_bytes"] = stat.st_size
        totals["largest_archive_allocated_bytes"] = stat.st_blocks * 512
        totals["book_count"] += 1
        totals["series_count"] += 1
        totals["page_count"] += 21

    summary = json.dumps(totals, indent=2, sort_keys=True)
    (destination / "manifest.json").write_text(summary + "\n", encoding="utf-8")
    print(summary)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("destination", type=Path)
    parser.add_argument("--small-count", type=int, default=5500)
    parser.add_argument("--include-large", action="store_true", help="generate the 2 GiB+ ZIP64 CBZ")
    args = parser.parse_args()
    if args.small_count < 1:
        parser.error("--small-count must be positive")
    generate(args.destination, args.small_count, args.include_large)


if __name__ == "__main__":
    main()

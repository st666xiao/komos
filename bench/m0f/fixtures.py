#!/usr/bin/env python3
"""Export only search fields from the offline snapshot, or generate a private PNG."""
import argparse
from collections import Counter
import json
from pathlib import Path
import random
import re
import sqlite3
import struct
import sys
import zlib

QUERY = """
SELECT COALESCE(bm.TITLE, b.NAME),
       COALESCE(sm.TITLE, '') || ' ' || COALESCE((
         SELECT group_concat(a.TITLE, ' ') FROM SERIES_METADATA_ALTERNATE_TITLE a
         WHERE a.SERIES_ID = b.SERIES_ID
       ), ''),
       COALESCE((
         SELECT group_concat(a.NAME, ' ') FROM BOOK_METADATA_AUTHOR a
         WHERE a.BOOK_ID = b.ID
       ), ''),
       COALESCE((
         SELECT group_concat(t.TAG, ' ') FROM BOOK_METADATA_TAG t
         WHERE t.BOOK_ID = b.ID
       ), '')
FROM BOOK b
LEFT JOIN BOOK_METADATA bm ON bm.BOOK_ID = b.ID
LEFT JOIN SERIES_METADATA sm ON sm.SERIES_ID = b.SERIES_ID
ORDER BY b.ID
"""

HAN = r"[\u3400-\u9fff]"
KANA = r"[\u3041-\u30ff]"
FIELDS = ("title", "series", "authors", "tags")


def export(database):
    with sqlite3.connect(database.resolve().as_uri() + "?mode=ro&immutable=1", uri=True) as db:
        for i, row in enumerate(db.execute(QUERY)):
            print(json.dumps((i, *[value.lower() for value in row]), ensure_ascii=False))


def probes(rows_file, output):
    with rows_file.open(encoding="utf-8") as source:
        rows = [json.loads(line) for line in source]
    assert len(rows) == 5538
    cases = []
    specs = [
        ("han_2", HAN, 2, "title"),
        ("han_3", HAN, 3, "series"),
        ("kana_2", KANA, 2, "title"),
        ("kana_3", KANA, 3, "title"),
        ("latin_5", r"[a-z]", 5, "title"),
        ("han_4", HAN, 4, "title"),
    ]
    for name, alphabet, length, field in specs:
        texts = [row[FIELDS.index(field) + 1] for row in rows]
        pattern = re.compile(rf"(?=({alphabet}{{{length}}}))")
        tokens = Counter(token for text in texts for token in set(pattern.findall(text)))
        candidates = [(abs(count - 10), token, count) for token, count in tokens.items()]
        _, token, count = min(candidates)
        cases.append((name, token, count, field))
    cases.append(("no_hit", "零穹未析荒界", 0, "title"))
    output.write_text(json.dumps(cases, ensure_ascii=False), encoding="utf-8")
    print(f"rows={len(rows)} probes={len(cases)}")


def chunk(out, label, payload):
    out.write(struct.pack(">I", len(payload)))
    out.write(label)
    out.write(payload)
    out.write(struct.pack(">I", zlib.crc32(payload, zlib.crc32(label))))


def make_png(path):
    width, height = 6071, 8598
    rng = random.Random(1301)
    compressor = zlib.compressobj(level=1)
    with path.open("wb") as out:
        out.write(b"\x89PNG\r\n\x1a\n")
        chunk(out, b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0))
        for y in range(height):
            # Independent entropy in roughly one quarter of the rows keeps the
            # physical input near the real sample while retaining a full RGBA surface.
            pixels = rng.randbytes(width * 4) if y < 2117 else bytes((y % 256, 64, 160, 255)) * width
            payload = compressor.compress(b"\0" + pixels)
            if payload:
                chunk(out, b"IDAT", payload)
        chunk(out, b"IDAT", compressor.flush())
        chunk(out, b"IEND", b"")
    length = path.stat().st_size
    print(f"png_bytes={length} png_mib={length / (1024 * 1024):.3f} dimensions={width}x{height} RGBA8")


parser = argparse.ArgumentParser(description=__doc__)
sub = parser.add_subparsers(dest="command", required=True)
sub.add_parser("export").add_argument("database", type=Path)
p = sub.add_parser("probes")
p.add_argument("rows", type=Path)
p.add_argument("output", type=Path)
sub.add_parser("png").add_argument("output", type=Path)
args = parser.parse_args()
if args.command == "export":
    export(args.database)
elif args.command == "probes":
    probes(args.rows, args.output)
else:
    make_png(args.output)

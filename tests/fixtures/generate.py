#!/usr/bin/env python3
"""W1 deterministic synthetic CBZ fixture-library generator.

Python 3 standard library ONLY. No real comics, no NAS, no network.

Usage:
    python3 generate.py DEST

Creates inside DEST:
    root/           the synthetic library tree (all books are synthetic CBZ/ZIP)
    expected.json   the W1 manifest describing every series/book/page

Every run is byte-for-byte deterministic: no timestamps, no randomness, no
locale-dependent ordering. ZIP bytes are emitted directly with ``struct`` so
the generator can control flag bits, Unicode Path extra fields (valid and
invalid CRC), duplicate names, a deliberately wrong CRC, and a standalone
ZIP64 end-of-central-directory record with 0xFFFF/0xFFFFFFFF placeholders in
the classic EOCD.

The behaviour baseline is docs/progress/M0-komga-rules.md §1 (directory scan,
exclusions, oneshots, symlinks, permissions) and §3 (natural sort, media-type
by magic, cover rules). See README.md in this directory for the full scenario
list and how to run the independent self-check.
"""

import io
import json
import os
import struct
import sys
import zlib

# --------------------------------------------------------------------------- #
# Valid, minimal (1x1) images. All three were verified to decode with Pillow
# 13.0.0; here they are frozen as deterministic bytes (no build-time encoder).
# --------------------------------------------------------------------------- #

PNG = bytes.fromhex(
    "89504e470d0a1a0a0000000d49484452000000010000000108000000003a7e9b55"
    "0000000a49444154789c636000000002000148afa4710000000049454e44ae426082"
)
WEBP = bytes.fromhex(
    "524946461c000000574542505650384c0f0000002f000000000710fd8ffe0722a2ff0100"
)
JPG = bytes.fromhex(
    "ffd8ffe000104a46494600010100000100010000ffdb00430001010101010101"
    "0101010101010101010101010101010101010101010101010101010101010101"
    "01010101010101010101010101010101010101010101010101ffc0000b080001"
    "000101011100ffc40014000001000000000000000000000000000000ffc40014"
    "100001000000000000000000000000000000ffda0008010100003f0000ffd9"
)

COVER_WEBP = WEBP  # 1x1 lossless WEBP sidecar cover
COVER_JPG = JPG    # 1x1 JPEG sidecar cover

# AppleDouble (macOS resource fork) magic: NOT a recognised image magic.
APPLEDOUBLE_MAGIC = bytes.fromhex("00051607")
APPLEDOUBLE_BLOB = APPLEDOUBLE_MAGIC + b"\x00\x02\x00\x00" + b"\x00" * 8

# Fixed DOS timestamp for deterministic ZIP headers (1980-01-01 00:00:00).
DOS_TIME = 0
DOS_DATE = 0x0021

ZIP_LOCAL_SIG = b"PK\x03\x04"
ZIP_CEN_SIG = b"PK\x01\x02"
ZIP_EOCD_SIG = b"PK\x05\x06"
ZIP_EOCD64_SIG = b"PK\x06\x06"
ZIP_EOCD64_LOC_SIG = b"PK\x06\x07"


class ZipEntry:
    """One ZIP entry, with explicit control over all header fields."""

    def __init__(self, name_bytes, data, encoding="cp437", bit11=False,
                 unicode_path=None, unicode_path_crc=None, method=0,
                 crc=None, force_zip64=False):
        self.name_bytes = name_bytes            # raw central/local name bytes
        self.uncompressed_size = len(data)
        if method == 8:
            compressor = zlib.compressobj(level=6, wbits=-15)
            self.data = compressor.compress(data) + compressor.flush()
        else:
            self.data = data
        self.encoding = encoding                # declared policy encoding
        self.bit11 = bit11                      # general purpose bit 11 (UTF-8)
        self.unicode_path = unicode_path        # str or None -> 0x7075 extra
        self.unicode_path_crc = unicode_path_crc  # override CRC (for bad-CRC case)
        self.method = method                    # 0 = stored, 8 = deflate
        self.crc = crc if crc is not None else (zlib.crc32(data) & 0xFFFFFFFF)
        self.force_zip64 = force_zip64
        self.offset = 0

    @property
    def flags(self):
        return 0x0800 if self.bit11 else 0x0000

    def extra_field(self):
        out = b""
        if self.unicode_path is not None:
            up = self.unicode_path.encode("utf-8")
            crc = self.unicode_path_crc
            if crc is None:
                crc = zlib.crc32(self.name_bytes) & 0xFFFFFFFF
            body = struct.pack("<BI", 1, crc) + up
            out += struct.pack("<HH", 0x7075, len(body)) + body
        if self.force_zip64:
            # ZIP64 extended information: 8-byte uncompressed + 8-byte
            # compressed sizes; offsets stay 32-bit (0xFFFFFFFF resolved from
            # the extra only if needed). We keep offsets real so the classic
            # EOCD can still address the central directory directly.
            body = struct.pack("<QQ", self.uncompressed_size, len(self.data))
            out += struct.pack("<HH", 0x0001, len(body)) + body
        return out


def build_zip(entries, zip64=False):
    """Serialise entries into deterministic ZIP bytes.

    When ``zip64`` is True, emit a standalone ZIP64 EOCD record plus locator,
    and put 0xFFFF / 0xFFFFFFFF placeholders into the classic EOCD for entry
    count, central-directory size, and central-directory offset (exactly the
    shape a strict reader must resolve via the ZIP64 records).
    """
    out = io.BytesIO()
    for e in entries:
        e.offset = out.tell()
        extra = e.extra_field()
        out.write(ZIP_LOCAL_SIG)
        out.write(struct.pack("<HHHHHIIIHH", 20, e.flags, e.method, DOS_TIME,
                              DOS_DATE, e.crc, len(e.data), e.uncompressed_size,
                              len(e.name_bytes), len(extra)))
        out.write(e.name_bytes)
        out.write(extra)
        out.write(e.data)

    cd_start = out.tell()
    for e in entries:
        extra = e.extra_field()
        out.write(ZIP_CEN_SIG)
        out.write(struct.pack("<HHHHHHIIIHHHHHII",
                              20, 20, e.flags, e.method, DOS_TIME, DOS_DATE,
                              e.crc, len(e.data), e.uncompressed_size,
                              len(e.name_bytes), len(extra), 0, 0, 0,
                              0, e.offset))
        out.write(e.name_bytes)
        out.write(extra)
    cd_size = out.tell() - cd_start

    if zip64:
        z64_off = out.tell()
        # ZIP64 EOCD: sig, size-of-record, versions, disk numbers, entry counts
        # (8 bytes), central directory size (8) and offset (8).
        out.write(ZIP_EOCD64_SIG)
        out.write(struct.pack("<QHHIIQQQQ", 44, 45, 45, 0, 0,
                              len(entries), len(entries), cd_size, cd_start))
        # ZIP64 EOCD locator: sig, disk with EOCD, relative offset, total disks.
        out.write(ZIP_EOCD64_LOC_SIG)
        out.write(struct.pack("<IQI", 0, z64_off, 1))
        # Classic EOCD with 0xFFFF / 0xFFFFFFFF placeholders.
        out.write(ZIP_EOCD_SIG)
        out.write(struct.pack("<HHHHIIH", 0, 0, 0xFFFF, 0xFFFF,
                              0xFFFFFFFF, 0xFFFFFFFF, 0))
    else:
        out.write(ZIP_EOCD_SIG)
        out.write(struct.pack("<HHHHIIH", 0, 0, len(entries), len(entries),
                              cd_size, cd_start, 0))
    return out.getvalue()


def img(name, data=PNG, **kw):
    return ZipEntry(name.encode("cp437"), data, **kw)


# --------------------------------------------------------------------------- #
# XML builders
# --------------------------------------------------------------------------- #

def comicinfo_bytes(fields):
    """Build a ComicInfo.xml from semantic fields (XML element name -> value).

    ``fields`` values may be str or int. Unknown/ignored tags are still emitted
    verbatim so they exercise the "ignore unknown tag" rule.
    """
    lines = ['<?xml version="1.0" encoding="utf-8"?>', "<ComicInfo>"]
    for key, value in fields.items():
        lines.append("  <%s>%s</%s>" % (key, value, key))
    lines.append("</ComicInfo>")
    return "\n".join(lines).encode("utf-8")


COMPLETE_METADATA = {
    "Series": "Complete Series",
    "Title": "The Complete Book",
    "Number": "1",
    "Summary": "A complete summary.",
    "Writer": "Writer One, Writer Two",
    "Penciller": "Penciller One",
    "Inker": "Inker One",
    "Colorist": "Colorist One",
    "Letterer": "Letterer One",
    "CoverArtist": "Cover Artist One",
    "Editor": "Editor One",
    "Translator": "Translator One",
    "Year": 2020,
    "Month": 5,
    "Day": 17,
    "Tags": "Action, Sci-Fi",
    "Web": "https://a.example https://b.example/path",
    "GTIN": "9781234567897",
    "SeriesGroup": "Group A, Group B",
    "Locations": "Tokyo, Mars",
    "Teams": "Team A, Team B",
    "Characters": "Hero, Villain",
    "Publisher": "Publisher One",
    "Genre": "Action, Sci-Fi",
    "LanguageISO": "en",
    "AgeRating": "Teen",
    "Manga": "YesAndRightToLeft",
    "Count": 12,
    "Volume": 2,
    # Ignored by Komga but must be present in the input manifest semantics:
    "Notes": "ignored note",
    "PageCount": 3,
}

PARTIAL_METADATA = {
    "Series": "Partial Series",
    "Number": "7",
    "Writer": "Solo Writer",
}

# A deliberately malformed ComicInfo.xml: mismatched tags.
DAMAGED_XML = b'<?xml version="1.0"?><ComicInfo><Series>Broken</Title></ComicInfo>'


# --------------------------------------------------------------------------- #
# Manifest + tree assembly
# --------------------------------------------------------------------------- #

class Fixture:
    def __init__(self, dest):
        self.dest = os.path.abspath(dest)
        # Manifest paths are DEST-relative and begin with "root/".
        self.root = self.dest
        self.manifest = {"series": [], "unreadable": []}

    # -- low-level writers -------------------------------------------------- #

    def write_bytes(self, relpath, data):
        path = os.path.join(self.dest, relpath)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "wb") as f:
            f.write(data)
        return path

    def mkdir(self, relpath):
        path = os.path.join(self.dest, relpath)
        os.makedirs(path, exist_ok=True)
        return path

    def add_series(self, path, oneshot=False, cover=None, books=None):
        self.manifest["series"].append({
            "path": path,
            "oneshot": oneshot,
            "cover": cover,
            "books": books or [],
        })

    def add_book(self, relpath, data, status="READY", encoding="cp437",
                 pages=None, metadata=None, fixture=None):
        self.write_bytes(relpath, data)
        b = {
            "path": relpath,
            "status": status,
            "encoding": encoding,
            "pages": pages or [],
            "metadata": metadata,
        }
        if fixture:
            b["fixture"] = fixture
        return b

    # -- scenario builders -------------------------------------------------- #

    def build_normal_tree(self):
        """Nested dirs, empty dirs, non-book-only dirs, exclusions, hidden."""
        # Multi-level nesting: book directly in a nested series directory.
        self.mkdir("root/Author/Series_Nested")
        nested = self.add_book(
            "root/Author/Series_Nested/Nested.cbz",
            build_zip([img("001.png"), img("002.png", method=8)]),
            pages=["001.png", "002.png"],
        )
        self.add_series("root/Author/Series_Nested", books=[nested])

        # Empty directory and a directory containing only a non-book file.
        self.mkdir("root/EmptySeries")
        self.write_bytes("root/NonBookOnly/notes.txt", b"not a comic\n")
        # No series emitted for either (postVisitDirectory only emits series
        # with directly contained books).

        # Default directory exclusions: books inside must NOT appear in the
        # manifest. The paths use substring-style names from the rules doc.
        for pat in ("@eaDir", "#recycle", "@Recycle"):
            self.add_book(
                "root/Series_Excluded/%s/hidden.cbz" % pat,
                build_zip([img("01.png")]),
                pages=["01.png"],
            )
        # A real series in the same tree so exclusions are meaningfully tested.
        real = self.add_book(
            "root/Series_Excluded/Visible.cbz",
            build_zip([img("01.png")]),
            pages=["01.png"],
        )
        self.add_series("root/Series_Excluded", books=[real])

        # Hidden directory and hidden file: skipped by the scanner.
        self.write_bytes("root/.hidden/hidden.cbz", build_zip([img("01.png")]))
        self.write_bytes("root/Series_HiddenFile/.DS_Store", b"\x00\x01hidden\n")
        vis = self.add_book(
            "root/Series_HiddenFile/Visible.cbz",
            build_zip([img("01.png")]),
            pages=["01.png"],
        )
        self.add_series("root/Series_HiddenFile", books=[vis])

        # __MACOSX/._* sidecar files at library level (not books).
        self.write_bytes("root/__MACOSX/._cover", APPLEDOUBLE_BLOB)

    def build_oneshots(self):
        """oneshotsDirectory = "oneshots" (case-insensitive path substring)."""
        for name in ("First One", "Second One"):
            p = "root/oneshots/%s.cbz" % name
            b = self.add_book(
                p,
                build_zip([img("01.png")]),
                pages=["01.png"],
                fixture={"oneshot": True},
            )
            # url of a oneshot series points at the book file itself.
            self.add_series(p, oneshot=True, books=[b])

    def build_covers(self):
        """cover.webp and cover.jpg sidecars in different series."""
        self.write_bytes("root/Series_CoverWebP/cover.webp", COVER_WEBP)
        w = self.add_book("root/Series_CoverWebP/Book.cbz",
                          build_zip([img("01.png")]), pages=["01.png"])
        self.add_series("root/Series_CoverWebP",
                        cover="root/Series_CoverWebP/cover.webp", books=[w])

        self.write_bytes("root/Series_CoverJPG/cover.jpg", COVER_JPG)
        j = self.add_book("root/Series_CoverJPG/Book.cbz",
                          build_zip([img("01.png")]), pages=["01.png"])
        self.add_series("root/Series_CoverJPG",
                        cover="root/Series_CoverJPG/cover.jpg", books=[j])

    def build_comicinfo(self):
        # Full ComicInfo.xml.
        full = self.add_book(
            "root/Series_Complete/Complete.cbz",
            build_zip([
                img("ComicInfo.xml", comicinfo_bytes(COMPLETE_METADATA)),
                img("01.png"), img("02.png"), img("03.png"),
            ]),
            pages=["01.png", "02.png", "03.png"],
            metadata=dict(COMPLETE_METADATA),
        )
        self.add_series("root/Series_Complete", books=[full])

        # Partial ComicInfo.xml (only a few tags present).
        partial = self.add_book(
            "root/Series_Partial/Partial.cbz",
            build_zip([
                img("ComicInfo.xml", comicinfo_bytes(PARTIAL_METADATA)),
                img("01.png"),
            ]),
            pages=["01.png"],
            metadata=dict(PARTIAL_METADATA),
        )
        self.add_series("root/Series_Partial", books=[partial])

        # Damaged ComicInfo.xml -> unparseable -> metadata null, book READY.
        damaged = self.add_book(
            "root/Series_Damaged/Damaged.cbz",
            build_zip([img("ComicInfo.xml", DAMAGED_XML), img("01.png")]),
            pages=["01.png"],
            metadata=None,
            fixture={"damaged_xml": True},
        )
        self.add_series("root/Series_Damaged", books=[damaged])

        # Missing ComicInfo.xml -> metadata null.
        missing = self.add_book(
            "root/Series_NoMeta/NoMeta.cbz",
            build_zip([img("01.png")]),
            pages=["01.png"],
            metadata=None,
            fixture={"no_xml": True},
        )
        self.add_series("root/Series_NoMeta", books=[missing])

    def build_statuses(self):
        # No image entries (only a text file) -> ERROR.
        noimg = self.add_book(
            "root/Series_NoImage/NoImage.cbz",
            build_zip([img("readme.txt", b"no pictures here\n")]),
            status="ERROR",
            pages=[],
            fixture={"no_image": True},
        )
        self.add_series("root/Series_NoImage", books=[noimg])

        # Bad CRC on ONE page: that page is dropped, the rest stay READY.
        bad_name = "bad.png"
        entries = [
            img("good1.png"),
            ZipEntry(bad_name.encode("cp437"), PNG, crc=(zlib.crc32(PNG) ^ 0xFFFFFFFF) & 0xFFFFFFFF),
            img("good2.png"),
        ]
        bad = self.add_book(
            "root/Series_BadCRC/BadCRC.cbz",
            build_zip(entries),
            status="READY",
            pages=["good1.png", "good2.png"],
            fixture={"bad_crc_page": bad_name},
        )
        self.add_series("root/Series_BadCRC", books=[bad])

        # Zero-byte file -> ERROR.
        empty = self.add_book(
            "root/Series_Empty/Empty.cbz", b"",
            status="ERROR", pages=[], fixture={"empty": True},
        )
        self.add_series("root/Series_Empty", books=[empty])

        # .cbz extension but not a ZIP -> UNSUPPORTED.
        fake = self.add_book(
            "root/Series_Fake/Fake.cbz", b"this is definitely not a zip\x00\x01",
            status="UNSUPPORTED", pages=[], fixture={"fake_zip": True},
        )
        self.add_series("root/Series_Fake", books=[fake])

    def build_zip64(self):
        """Small sample with a standalone ZIP64 EOCD and placeholders."""
        b = self.add_book(
            "root/Series_ZIP64/ZIP64.cbz",
            build_zip([img("01.png"), img("02.png")], zip64=True),
            pages=["01.png", "02.png"],
            fixture={"zip64_standalone": True, "entry_count": 2},
        )
        self.add_series("root/Series_ZIP64", books=[b])

    def build_pack_entries(self):
        """Comic-internal subdirectories, duplicate names, non-image entries,
        and AppleDouble resource forks excluded by magic (not by name)."""
        entries = [
            img("folder/page1.png"),        # subdirectory entry
            img("notes.xml", b"<notes/>"),  # non-image
            img("dup.png", PNG),            # first duplicate
            img("dup.png", WEBP),           # second duplicate, same raw name
            ZipEntry(("__MACOSX/._dup.png").encode("cp437"), APPLEDOUBLE_BLOB),
        ]
        b = self.add_book(
            "root/Series_Pack/Pack.cbz",
            build_zip(entries),
            pages=["dup.png", "dup.png", "folder/page1.png"],
            metadata=None,
            fixture={
                "entry_count": 5,
                "duplicate_names": True,
                "subdirectory_entry": True,
                "apple_double_in_zip": True,
            },
        )
        self.add_series("root/Series_Pack", books=[b])

    def build_encodings(self):
        # Shift-JIS name, no Bit 11: CP437 decode would be wrong; book's
        # declared library encoding is shift-jis.
        sjis_name = "日本語.png".encode("shift-jis")
        sjis = self.add_book(
            "root/Series_ShiftJIS/ShiftJIS.cbz",
            build_zip([ZipEntry(sjis_name, PNG, encoding="shift-jis")]),
            encoding="shift-jis",
            pages=["日本語.png"],
        )
        self.add_series("root/Series_ShiftJIS", books=[sjis])

        gbk_name = "中文.png".encode("gbk")
        gbk = self.add_book(
            "root/Series_GBK/GBK.cbz",
            build_zip([ZipEntry(gbk_name, PNG, encoding="gbk")]),
            encoding="gbk",
            pages=["中文.png"],
        )
        self.add_series("root/Series_GBK", books=[gbk])

        big5_name = "中文.png".encode("big5")
        big5 = self.add_book(
            "root/Series_Big5/Big5.cbz",
            build_zip([ZipEntry(big5_name, PNG, encoding="big5")]),
            encoding="big5",
            pages=["中文.png"],
        )
        self.add_series("root/Series_Big5", books=[big5])

        # UTF-8 name with Bit 11: decoder wins as UTF-8 regardless of policy.
        utf8 = self.add_book(
            "root/Series_UTF8/UTF8.cbz",
            build_zip([ZipEntry("日本語.png".encode("utf-8"), PNG, bit11=True)]),
            encoding="cp437",
            pages=["日本語.png"],
            fixture={"bit11": True},
        )
        self.add_series("root/Series_UTF8", books=[utf8])

        # Unicode Path extra with a VALID CRC over the raw (CP437-safe) name.
        raw_name = b"name.png"
        upath_valid = self.add_book(
            "root/Series_UnicodePath/UnicodePath.cbz",
            build_zip([ZipEntry(raw_name, PNG,
                                unicode_path="日本語.png",
                                unicode_path_crc=(zlib.crc32(raw_name) & 0xFFFFFFFF))]),
            encoding="cp437",
            pages=["日本語.png"],
            fixture={"unicode_path_crc_ok": True},
        )
        self.add_series("root/Series_UnicodePath", books=[upath_valid])

        # Unicode Path extra with a BAD CRC: strict reader must ignore it and
        # fall back to the raw CP437-decoded name.
        bad_crc = 0
        upath_bad = self.add_book(
            "root/Series_UnicodePathBad/UnicodePathBad.cbz",
            build_zip([ZipEntry(raw_name, PNG,
                                unicode_path="wrong.png",
                                unicode_path_crc=bad_crc)]),
            encoding="cp437",
            pages=["name.png"],
            fixture={"unicode_path_crc_bad": True},
        )
        self.add_series("root/Series_UnicodePathBad", books=[upath_bad])

        # Priority: an entry that sets BOTH Bit 11 and a Unicode Path extra.
        # The rules give Bit 11 precedence, so the Bit 11 name must win.
        prio = self.add_book(
            "root/Series_Priority/Priority.cbz",
            build_zip([ZipEntry("bit11_win.png".encode("utf-8"), PNG,
                                bit11=True, unicode_path="unicode_loses.png")]),
            encoding="cp437",
            pages=["bit11_win.png"],
            fixture={"bit11_and_unicode_path": True},
        )
        self.add_series("root/Series_Priority", books=[prio])

    def build_natsort(self):
        pages = ["1.png", "2.png", "002.png", "10.png", "a.png", "p2.png",
                 "p002.png", "p9.png", "p10.png", "p２.png"]
        # Archive order is chosen so that ties under the comparator (p2 == p002)
        # keep their insertion order, and ASCII digits sort before letters.
        archive_order = ["p2.png", "p002.png", "a.png", "p２.png",
                         "p9.png", "p10.png", "10.png", "2.png", "002.png",
                         "1.png"]
        entries = [ZipEntry(n.encode("utf-8"), PNG, bit11=True)
                   for n in archive_order]
        b = self.add_book(
            "root/Series_NatSort/NatSort.cbz",
            build_zip(entries),
            pages=pages,
            fixture={"natsort": True},
        )
        self.add_series("root/Series_NatSort", books=[b])

    def build_links_and_permissions(self):
        lib = os.path.join(self.dest, "root")
        # Directory symlink loop pointing at the library root. The scanner
        # follows directory links (FOLLOW_LINKS) but must detect FileSystemLoop.
        loop = os.path.join(lib, "loop")
        if not os.path.lexists(loop):
            os.symlink(".", loop)

        # File symlink pointing at a real book; scanners skip symlinked files.
        target = os.path.join(lib, "Series_Complete", "Complete.cbz")
        flink = os.path.join(lib, "Series_Link", "linked.cbz")
        os.makedirs(os.path.dirname(flink), exist_ok=True)
        if not os.path.lexists(flink):
            os.symlink(os.path.relpath(target, os.path.dirname(flink)), flink)

        locked_rel = "root/Series_Locked"
        self.write_bytes(locked_rel + "/Locked.cbz", build_zip([img("01.png")]))
        self.manifest["unreadable"].append(locked_rel)
        os.chmod(os.path.join(self.dest, locked_rel), 0o000)

    def build(self):
        lib = os.path.join(self.dest, "root")
        if os.path.lexists(lib) or os.path.lexists(os.path.join(self.dest, "expected.json")):
            raise FileExistsError("use a fresh destination")
        os.makedirs(lib)

        self.build_normal_tree()
        self.build_oneshots()
        self.build_covers()
        self.build_comicinfo()
        self.build_statuses()
        self.build_zip64()
        self.build_pack_entries()
        self.build_encodings()
        self.build_natsort()
        self.build_links_and_permissions()

        # Deterministic ordering: series by path, books by path.
        self.manifest["series"].sort(key=lambda s: s["path"])
        for s in self.manifest["series"]:
            s["books"].sort(key=lambda b: b["path"])

        with open(os.path.join(self.dest, "expected.json"), "w",
                  encoding="utf-8", newline="\n") as f:
            json.dump(self.manifest, f, ensure_ascii=False, indent=2)
            f.write("\n")


def main(argv):
    if len(argv) != 2:
        print("usage: python3 generate.py DEST", file=sys.stderr)
        return 2
    dest = os.path.abspath(argv[1])
    os.makedirs(dest, exist_ok=True)
    Fixture(dest).build()
    print("generated %s (root/ + expected.json)" % dest)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))

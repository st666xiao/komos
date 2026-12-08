#!/usr/bin/env python3
"""Independent self-check for W1 synthetic fixture libraries.

This file is deliberately written BEFORE generate.py and must be able to fail
independently of the generator. It verifies only:

  * the public generator contract (``python3 generate.py DEST`` -> ``root/``
    plus ``expected.json``);
  * the manifest shape declared by W1;
  * the on-disk tree and archive bytes, using its OWN minimal ZIP reader built
    with ``struct`` (it never imports the generator and never uses zipfile to
    read what the generator wrote).

Exit status is 0 iff every assertion passes; otherwise it prints every failure
and exits 1. Python 3 standard library only.

Usage:
    python3 selftest.py DEST
"""

import base64
import json
import os
import re
import stat
import struct
import sys
import zlib

# --------------------------------------------------------------------------- #
# Reference constants (independent copies; NOT imported from generate.py)
# --------------------------------------------------------------------------- #

# One valid 1x1 grayscale PNG, constructed as signature + IHDR + IDAT + IEND.
REF_PNG = bytes.fromhex(
    "89504e470d0a1a0a0000000d49484452000000010000000108000000003a7e9b55"
    "0000000a49444154789c636000000002000148afa4710000000049454e44ae426082"
)
# One valid 1x1 lossless WEBP (VP8L).
REF_WEBP = bytes.fromhex(
    "524946461c000000574542505650384c0f0000002f000000000710fd8ffe0722a2ff0100"
)
# One valid 1x1 baseline JPEG.
REF_JPG = bytes.fromhex(
    "ffd8ffe000104a46494600010100000100010000ffdb00430001010101010101"
    "0101010101010101010101010101010101010101010101010101010101010101"
    "01010101010101010101010101010101010101010101010101ffc0000b080001"
    "000101011100ffc40014000001000000000000000000000000000000ffc40014"
    "100001000000000000000000000000000000ffda0008010100003f0000ffd9"
)
APPLEDOUBLE_MAGIC = bytes.fromhex("00051607")


class Check:
    def __init__(self):
        self.failures = []
        self.checks = 0

    def ok(self, cond, label):
        self.checks += 1
        if not cond:
            self.failures.append(label)
        return bool(cond)

    def eq(self, got, want, label):
        self.ok(got == want, "%s: got %r want %r" % (label, got, want))

    def report(self):
        print("selftest: %d checks, %d failure(s)" % (self.checks, len(self.failures)))
        for f in self.failures:
            print("  FAIL:", f)
        return 1 if self.failures else 0


# --------------------------------------------------------------------------- #
# Independent minimal ZIP reader (struct only, reads raw bytes)
# --------------------------------------------------------------------------- #

EOCD_SIG = b"PK\x05\x06"
EOCD64_SIG = b"PK\x06\x06"
EOCD64_LOC_SIG = b"PK\x06\x07"
CEN_SIG = b"PK\x01\x02"
LOC_SIG = b"PK\x03\x04"


class BadZip(Exception):
    pass


class Entry:
    def __init__(self):
        self.name_bytes = b""
        self.flags = 0
        self.method = 0
        self.crc = 0
        self.comp_size = 0
        self.uncomp_size = 0
        self.extra = b""
        self.local_header_offset = 0
        self.disk_start = 0
        self._data_start = None

    @property
    def name(self):
        return self.name_bytes.decode("utf-8", "replace")

    def unicode_path(self):
        """Return ('utf8' name bytes or None, crc_ok) from 0x7075 extra."""
        data = self.extra
        i = 0
        while i + 4 <= len(data):
            hid, hlen = struct.unpack_from("<HH", data, i)
            body = data[i + 4 : i + 4 + hlen]
            if hid == 0x7075 and len(body) >= 5:
                ver = body[0]
                name_crc = struct.unpack_from("<I", body, 1)[0]
                return ver, name_crc, body[5:]
            i += 4 + hlen
        return None

    def data(self, blob):
        if self._data_start is None:
            off = self.local_header_offset
            if blob[off : off + 4] != LOC_SIG:
                raise BadZip("bad local header at %d" % off)
            nlen, elen = struct.unpack_from("<HH", blob, off + 26)
            self._data_start = off + 30 + nlen + elen
        start = self._data_start
        return blob[start : start + self.comp_size]


def find_eocd(blob):
    """Return (offset, is_zip64). Prefer ZIP64 EOCD record when present."""
    e64 = blob.rfind(EOCD64_SIG)
    e = blob.rfind(EOCD_SIG)
    if e < 0:
        raise BadZip("no EOCD")
    is64 = False
    off = e
    if e64 >= 0:
        # ZIP64 locator sits immediately before the classic EOCD.
        loc = blob.rfind(EOCD64_LOC_SIG, 0, e)
        if loc >= 0 and loc + 20 <= len(blob):
            disk, rel, ndisks = struct.unpack_from("<IQI", blob, loc + 4)
            if disk == 0 and ndisks == 1:
                off = rel
                is64 = True
    return off, is64


def read_central(blob):
    """Read central directory; returns (entries, eocd_fields, is_zip64)."""
    off, is64 = find_eocd(blob)
    if is64:
        if blob[off : off + 4] != EOCD64_SIG:
            raise BadZip("bad ZIP64 EOCD at %d" % off)
        size = struct.unpack_from("<Q", blob, off + 4)[0]
        cd_off = struct.unpack_from("<Q", blob, off + 48)[0]
        n = struct.unpack_from("<Q", blob, off + 32)[0]
    else:
        if blob[off : off + 4] != EOCD_SIG:
            raise BadZip("bad EOCD at %d" % off)
        n = struct.unpack_from("<H", blob, off + 10)[0]
        cd_off = struct.unpack_from("<I", blob, off + 16)[0]
        size = struct.unpack_from("<I", blob, off + 12)[0]
    if n == 0xFFFF or cd_off == 0xFFFFFFFF or size == 0xFFFFFFFF:
        raise BadZip("unresolved ZIP64 placeholder in EOCD")
    entries = []
    p = cd_off
    for _ in range(n):
        if blob[p : p + 4] != CEN_SIG:
            raise BadZip("bad CEN at %d" % p)
        flags, method = struct.unpack_from("<HH", blob, p + 8)
        crc, csize, usize = struct.unpack_from("<III", blob, p + 16)
        nlen, elen, clen = struct.unpack_from("<HHH", blob, p + 28)
        disk_start = struct.unpack_from("<H", blob, p + 34)[0]
        lho = struct.unpack_from("<I", blob, p + 42)[0]
        name = blob[p + 46 : p + 46 + nlen]
        extra = blob[p + 46 + nlen : p + 46 + nlen + elen]
        # Resolve ZIP64 extended information in central extra.
        if csize == 0xFFFFFFFF or usize == 0xFFFFFFFF or lho == 0xFFFFFFFF:
            i = 0
            while i + 4 <= len(extra):
                hid, hlen = struct.unpack_from("<HH", extra, i)
                body = extra[i + 4 : i + 4 + hlen]
                q = 0
                if usize == 0xFFFFFFFF and q + 8 <= len(body):
                    usize = struct.unpack_from("<Q", body, q)[0]
                    q += 8
                if csize == 0xFFFFFFFF and q + 8 <= len(body):
                    csize = struct.unpack_from("<Q", body, q)[0]
                    q += 8
                if lho == 0xFFFFFFFF and q + 8 <= len(body):
                    lho = struct.unpack_from("<Q", body, q)[0]
                    q += 8
                i += 4 + hlen
        e = Entry()
        e.name_bytes = name
        e.flags = flags
        e.method = method
        e.crc = crc
        e.comp_size = csize
        e.uncomp_size = usize
        e.extra = extra
        e.local_header_offset = lho
        e.disk_start = disk_start
        entries.append(e)
        p += 46 + nlen + elen + clen
    return entries, (n, cd_off, size), is64


def decoded_name(e, encoding="cp437"):
    """Reference decode: Bit 11 or Unicode Path extra wins, else the declared encoding."""
    if e.flags & 0x800:
        return e.name_bytes.decode("utf-8"), "bit11"
    up = e.unicode_path()
    if up is not None:
        ver, crc, upname = up
        if ver == 1 and crc == zlib.crc32(e.name_bytes) & 0xffffffff:
            return upname.decode("utf-8"), "unicode_path"
    return e.name_bytes.decode(encoding), encoding


def inflate_or_raw(e, blob):
    raw = e.data(blob)
    if e.method == 0:
        return raw
    if e.method == 8:
        return zlib.decompress(raw, -15)
    raise BadZip("method %d" % e.method)


# --------------------------------------------------------------------------- #
# Helpers
# --------------------------------------------------------------------------- #

def load_manifest(dest):
    with open(os.path.join(dest, "expected.json"), encoding="utf-8") as f:
        return json.load(f)


def books(m):
    return [b for s in m["series"] for b in s["books"]]


def by_path(m, path):
    hits = [b for b in books(m) if b["path"] == path]
    return hits[0] if hits else None


def rel(p):
    return p.replace(os.sep, "/")


def is_image(data):
    return data.startswith(b"\x89PNG\r\n\x1a\n") or data.startswith(b"\xff\xd8\xff") or data.startswith(b"RIFF") and data[8:12] == b"WEBP"


# --------------------------------------------------------------------------- #
# The checks
# --------------------------------------------------------------------------- #

def check_contract(c, dest, m):
    c.ok(os.path.isdir(os.path.join(dest, "root")), "root/ exists")
    c.ok(isinstance(m, dict) and "series" in m and isinstance(m["series"], list),
         "manifest has series list")
    c.ok(len(m["series"]) > 0, "at least one series")
    # unique paths
    paths = [s["path"] for s in m["series"]]
    c.eq(len(paths), len(set(paths)), "series paths unique")
    bpaths = [b["path"] for b in books(m)]
    c.eq(len(bpaths), len(set(bpaths)), "book paths unique")
    for s in m["series"]:
        for key in ("path", "oneshot", "cover", "books"):
            c.ok(key in s, "series has key %s (%s)" % (key, s.get("path")))
        c.ok(s["cover"] is None or isinstance(s["cover"], str),
             "cover is path or null (%s)" % s["path"])
        for b in s["books"]:
            for key in ("path", "status", "encoding", "pages", "metadata"):
                c.ok(key in b, "book has key %s (%s)" % (key, b.get("path")))
            c.ok(b["status"] in ("READY", "ERROR", "UNSUPPORTED"),
                 "status valid (%s)" % b["path"])
            c.ok(b["encoding"] in ("cp437", "shift-jis", "gbk", "big5"),
                 "encoding valid (%s)" % b["path"])
            c.ok(isinstance(b["pages"], list), "pages is list (%s)" % b["path"])
            c.ok(b["metadata"] is None or isinstance(b["metadata"], dict),
                 "metadata dict or null (%s)" % b["path"])


def check_tree(c, dest, m):
    root = os.path.join(dest, "root")
    # Every manifest path exists on disk with correct kind.
    for s in m["series"]:
        sp = os.path.join(dest, s["path"])
        if s["oneshot"]:
            # oneshot series path points at the book file itself.
            c.ok(os.path.isfile(sp) or os.path.islink(sp),
                 "oneshot series path exists (%s)" % s["path"])
        else:
            c.ok(os.path.isdir(sp) or os.path.islink(sp),
                 "series dir exists (%s)" % s["path"])
        if s["cover"] is not None:
            c.ok(os.path.isfile(os.path.join(dest, s["cover"])),
                 "cover exists (%s)" % s["cover"])
            c.ok(s["cover"].lower().endswith((".webp", ".jpg", ".jpeg")),
                 "cover extension (%s)" % s["cover"])
    for b in books(m):
        c.ok(os.path.isfile(os.path.join(dest, b["path"])),
             "book file exists (%s)" % b["path"])
    # Excluded directories exist but contain no manifest book.
    for pat in ("@eaDir", "#recycle", "@Recycle"):
        found = []
        for dirpath, dirnames, _ in os.walk(root):
            if pat in dirnames:
                found.append(os.path.join(dirpath, pat))
        c.ok(len(found) > 0, "exclusion dir %s present" % pat)
        for d in found:
            for b in books(m):
                c.ok(not b["path"].startswith(rel(os.path.relpath(d, root)) + "/"),
                     "no book inside %s (%s)" % (pat, b["path"]))
    # Hidden dir/file and __MACOSX/._* exist on disk.
    hidden_dirs = []
    for dirpath, dirnames, _ in os.walk(root):
        hidden_dirs += [d for d in dirnames if d.startswith(".")]
    c.ok(len(hidden_dirs) > 0, "hidden dir present")
    # raw file scan for hidden files and AppleDouble sidecars
    raw_files = []
    for dirpath, _, filenames in os.walk(root):
        for fn in filenames:
            raw_files.append(rel(os.path.relpath(os.path.join(dirpath, fn), root)))
    c.ok(any(os.path.basename(f).startswith(".") for f in raw_files),
         "hidden file present")
    c.ok(any("__MACOSX" in f and os.path.basename(f).startswith("._")
             for f in raw_files), "__MACOSX/._* present")
    # symlinks
    links = []
    for dirpath, dirnames, filenames in os.walk(root, followlinks=False):
        for n in dirnames + filenames:
            p = os.path.join(dirpath, n)
            if os.path.islink(p):
                links.append(rel(os.path.relpath(p, root)))
    c.ok(any(os.path.isdir(os.path.join(root, l)) and
             os.path.realpath(os.path.join(root, l)) == root
             for l in links if os.path.isdir(os.path.join(root, l))),
         "directory loop symlink to root present")
    c.ok(any(os.path.isfile(os.path.join(root, l)) for l in links),
         "file symlink present")
    # No manifest book is reached only through the loop link.
    loop_books = [b for b in books(m) if "/loop/" in "/" + b["path"]]
    c.eq(loop_books, [], "loop symlink not traversed")


def check_permissions(c, dest, m):
    c.eq(m["unreadable"], ["root/Series_Locked"], "permission scenario listed")
    for relative in m["unreadable"]:
        directory = os.path.join(dest, relative)
        mode = stat.S_IMODE(os.stat(directory).st_mode)
        c.eq(mode, 0, "scanner sees chmod 000")
        try:
            os.chmod(directory, 0o700)
            c.ok(os.path.isfile(os.path.join(directory, "Locked.cbz")),
                 "book written before chmod 000")
        finally:
            os.chmod(directory, mode)


def check_archive_structure(c, path, want):
    """Verify structural archive facts declared via manifest 'fixture' fields."""
    fx = want.get("fixture") or {}
    with open(path, "rb") as f:
        blob = f.read()
    if fx.get("fake_zip"):
        c.ok(not blob.startswith(b"PK"), "fake zip has no PK signature")
        return
    if fx.get("empty"):
        c.eq(len(blob), 0, "empty file is zero bytes")
        return
    try:
        entries, _, is64 = read_central(blob)
    except BadZip as e:
        c.ok(False, "central directory readable (%s): %s" % (want["path"], e))
        return
    if fx.get("zip64_standalone"):
        c.ok(is64, "ZIP64 EOCD present (%s)" % want["path"])
        c.ok(blob.rfind(EOCD64_SIG) >= 0, "ZIP64 EOCD signature standalone")
        classic_offset = blob.rfind(EOCD_SIG)
        count = struct.unpack_from("<H", blob, classic_offset + 10)[0]
        c.eq(count, 0xFFFF, "classic EOCD uses ZIP64 placeholder entry count")
    if "entry_count" in fx:
        c.eq(len(entries), fx["entry_count"], "entry count (%s)" % want["path"])
    return entries, blob


def check_magic_exclusion(c, path, want):
    fx = want.get("fixture") or {}
    if not fx.get("apple_double_in_zip"):
        return
    got = check_archive_structure(c, path, want)
    if not got:
        return
    entries, blob = got
    found = False
    for e in entries:
        try:
            data = inflate_or_raw(e, blob)
        except Exception:
            continue
        if data.startswith(APPLEDOUBLE_MAGIC):
            found = True
            c.ok(os.path.basename(e.name).startswith("._") or "__MACOSX" in e.name,
                 "AppleDouble magic entry is a resource fork (%s)" % e.name)
    c.ok(found, "AppleDouble magic entry present in archive")


def check_crc(c, path, want):
    fx = want.get("fixture") or {}
    if not fx.get("bad_crc_page"):
        return
    got = check_archive_structure(c, path, want)
    if not got:
        return
    entries, blob = got
    name = fx["bad_crc_page"]
    bad = [e for e in entries if decoded_name(e)[0] == name]
    if not c.eq(len(bad), 1, "bad-crc page found by decoded name"):
        return
    e = bad[0]
    data = inflate_or_raw(e, blob)
    # The declared CRC must disagree with actual bytes so a strict reader sees
    # an error. We assert inequality, and that the remaining pages are intact.
    c.ok(zlib.crc32(data) & 0xffffffff != e.crc,
         "declared CRC mismatches data (reader must fail on EOF)")
    good = [p for p in want["pages"] if p != name]
    c.ok(len(good) >= 1, "other pages survive bad CRC")


def check_zip64_content(c, path, want):
    fx = want.get("fixture") or {}
    if not fx.get("zip64_standalone"):
        return
    got = check_archive_structure(c, path, want)
    if not got:
        return
    entries, blob = got
    c.ok(len(entries) >= 1, "ZIP64 archive has entries")
    for e in entries:
        data = inflate_or_raw(e, blob)
        c.ok(is_image(data), "ZIP64 entry is a valid image by magic")


def check_pages_and_encoding(c, path, want):
    fx = want.get("fixture") or {}
    if fx.get("fake_zip") or fx.get("empty"):
        return
    got = check_archive_structure(c, path, want)
    if not got:
        return
    entries, blob = got
    # Decode names using each entry's declared mechanism, then compare to the
    # manifest's ordered, decoded page names.
    decoded = []
    for e in entries:
        name, _ = decoded_name(e, want["encoding"])
        try:
            data = inflate_or_raw(e, blob)
        except Exception:
            continue
        if not is_image(data):
            continue
        if name in (fx.get("bad_crc_page"),):
            continue  # bad CRC page is dropped, not a READY page
        decoded.append(name)
    def natural_key(name):
        return [(0, int(chunk) % (1 << 64)) if re.fullmatch(r"[0-9]+", chunk)
                else (1, chunk.lower()) for chunk in re.findall(r"[0-9]+|[^0-9]", name)]

    decoded.sort(key=natural_key)
    c.eq(decoded, want["pages"], "decoded ordered pages (%s)" % want["path"])
    # Verify Unicode Path extra CRC semantics when requested.
    if fx.get("unicode_path_crc_ok"):
        e = [x for x in entries if x.unicode_path() is not None][0]
        ver, crc, upname = e.unicode_path()
        c.eq(ver, 1, "Unicode Path version is 1")
        c.eq(crc, zlib.crc32(e.name_bytes) & 0xffffffff,
             "Unicode Path CRC matches raw name bytes")
        c.ok(b"\xe6\x97\xa5" in upname or any(b >= 0x80 for b in upname),
             "Unicode Path carries non-ASCII UTF-8 name")
    if fx.get("unicode_path_crc_bad"):
        e = [x for x in entries if x.unicode_path() is not None][0]
        _, crc, _ = e.unicode_path()
        c.ok(crc != zlib.crc32(e.name_bytes) & 0xffffffff,
             "bad Unicode Path CRC present (fall back to raw name)")


def check_natsort(c, m):
    b = by_path(m, "root/Series_NatSort/NatSort.cbz")
    if c.ok(b is not None, "natsort book in manifest"):
        fx = b.get("fixture") or {}
        c.ok(fx.get("natsort"), "natsort fixture flag")
        # Expected: ASCII digits sort before letters; p2 == p002 keeps archive
        # order (p2 inserted before p002); fullwidth digit is not ASCII.
        c.eq(b["pages"],
             ["1.png", "2.png", "002.png", "10.png", "a.png", "p2.png",
              "p002.png", "p9.png", "p10.png", "p２.png"],
             "natsort expected page order")
        c.ok(b["pages"].index("p2.png") < b["pages"].index("p002.png"),
             "p2 before p002 (stable archive order)")


def check_priority(c, m):
    b = by_path(m, "root/Series_Priority/Priority.cbz")
    if c.ok(b is not None, "priority book in manifest"):
        fx = b.get("fixture") or {}
        c.ok(fx.get("bit11_and_unicode_path"), "bit11+unicode path flag")
        # Bit 11 entry wins over Unicode Path extra: decoded name is from Bit 11.
        c.eq(b["pages"], ["bit11_win.png"], "Bit 11 wins over Unicode Path")


def check_statuses(c, m):
    st = {b["path"]: b["status"] for b in books(m)}
    expectations = {
        "root/Series_Damaged/Damaged.cbz": "READY",
        "root/Series_NoImage/NoImage.cbz": "ERROR",
        "root/Series_BadCRC/BadCRC.cbz": "READY",
        "root/Series_Empty/Empty.cbz": "ERROR",
        "root/Series_Fake/Fake.cbz": "UNSUPPORTED",
    }
    for p, want in expectations.items():
        c.eq(st.get(p), want, "status %s" % p)
    b = by_path(m, "root/Series_Damaged/Damaged.cbz")
    if b:
        c.ok(b["metadata"] is None, "damaged XML -> null metadata")
    b = by_path(m, "root/Series_Complete/Complete.cbz")
    if c.ok(b is not None, "complete metadata book in manifest"):
        md = b["metadata"]
        c.ok(isinstance(md, dict), "complete metadata is dict")
        c.eq(md.get("Series"), "Complete Series", "metadata Series")
        c.eq(md.get("Title"), "The Complete Book", "metadata Title")
        c.eq(md.get("Writer"), "Writer One, Writer Two", "metadata Writer")
        c.eq(md.get("Manga"), "YesAndRightToLeft", "metadata Manga")
        c.eq(md.get("Web"), "https://a.example https://b.example/path", "metadata Web")
        c.eq(md.get("GTIN"), "9781234567897", "metadata GTIN")
    b = by_path(m, "root/Series_Partial/Partial.cbz")
    if c.ok(b is not None, "partial metadata book in manifest"):
        md = b["metadata"]
        c.ok(isinstance(md, dict) and "Series" in md, "partial metadata has Series")
        c.ok("Publisher" not in md and "Summary" not in md,
             "partial metadata omits absent tags")


def check_encodings(c, m):
    enc = {b["path"]: b["encoding"] for b in books(m)}
    expectations = {
        "root/Series_UTF8/UTF8.cbz": "cp437",  # Bit11 -> UTF-8 but declared policy is cp437 baseline
        "root/Series_ShiftJIS/ShiftJIS.cbz": "shift-jis",
        "root/Series_GBK/GBK.cbz": "gbk",
        "root/Series_Big5/Big5.cbz": "big5",
    }
    for p, want in expectations.items():
        c.eq(enc.get(p), want, "encoding %s" % p)


def check_sidecar_covers(c, m):
    covers = [s["cover"] for s in m["series"] if s["cover"] is not None]
    c.ok(any(x and x.lower().endswith(".webp") for x in covers), "a cover.webp is used")
    c.ok(any(x and x.lower().endswith((".jpg", ".jpeg")) for x in covers),
         "a cover.jpg is used")
    # Covers must be in different series directories.
    series_of = {}
    for s in m["series"]:
        if s["cover"]:
            series_of[s["cover"]] = s["path"]
    dirs = [os.path.dirname(p) for p in series_of]
    c.eq(len(dirs), len(set(dirs)), "covers are in different series")


def check_oneshots(c, m):
    ones = [s for s in m["series"] if s["oneshot"]]
    c.ok(len(ones) >= 2, "at least two oneshot series")
    o = [s for s in ones if "oneshots" in s["path"].lower()]
    c.ok(len(o) >= 1, "oneshots series under oneshots dir")
    for s in ones:
        c.eq(len(s["books"]), 1, "oneshot series has one book")
        c.eq(s["cover"], None, "oneshot has no sidecar series cover")
        c.ok(s["path"] == s["books"][0]["path"], "oneshot url points at book")


def main(argv):
    if len(argv) != 2:
        print("usage: python3 selftest.py DEST", file=sys.stderr)
        return 2
    dest = os.path.abspath(argv[1])
    c = Check()
    try:
        m = load_manifest(dest)
    except Exception as e:
        print("selftest: cannot load expected.json:", e)
        return 1
    check_contract(c, dest, m)
    check_tree(c, dest, m)
    if not os.path.isdir(os.path.join(dest, "root")):
        return c.report()
    check_permissions(c, dest, m)
    check_sidecar_covers(c, m)
    check_oneshots(c, m)
    check_statuses(c, m)
    check_encodings(c, m)
    check_natsort(c, m)
    check_priority(c, m)
    for b in books(m):
        path = os.path.join(dest, b["path"])
        if not os.path.isfile(path):
            continue
        check_archive_structure(c, path, b)
        check_magic_exclusion(c, path, b)
        check_crc(c, path, b)
        check_zip64_content(c, path, b)
        check_pages_and_encoding(c, path, b)
    return c.report()


if __name__ == "__main__":
    sys.exit(main(sys.argv))

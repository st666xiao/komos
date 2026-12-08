"""Generate synthetic STORE-only RAR4/RAR5 comic fixtures.

Layouts: https://github.com/php/pecl-file_formats-rar/blob/master/technote.txt
and https://www.rarlab.com/technote.htm.
"""
import argparse
import struct
import zlib
from pathlib import Path


def png(gray):
    def chunk(kind, payload):
        return (struct.pack(">I", len(payload)) + kind + payload
                + struct.pack(">I", zlib.crc32(kind + payload)))

    return (b"\x89PNG\r\n\x1a\n"
            + chunk(b"IHDR", struct.pack(">IIBBBBB", 1, 1, 8, 0, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(bytes((0, gray))))
            + chunk(b"IEND", b""))


def vint(value):
    encoded = bytearray()
    while value >= 128:
        encoded.append((value & 127) | 128)
        value >>= 7
    encoded.append(value)
    return bytes(encoded)


def block4(kind, flags, body=b""):
    header = struct.pack("<BHH", kind, flags, 7 + len(body)) + body
    return struct.pack("<H", zlib.crc32(header) & 65535) + header


def block5(kind, flags, body=b""):
    header = vint(kind) + vint(flags) + body
    header = vint(len(header)) + header
    return struct.pack("<I", zlib.crc32(header)) + header


def generate(path, version, entries, padding_mib=0):
    with path.open("wb") as output:
        if version == 4:
            output.write(b"Rar!\x1a\x07\x00" + block4(0x73, 0, bytes(6)))
        else:
            output.write(b"Rar!\x1a\x07\x01\x00" + block5(1, 0, vint(0)))
        if padding_mib:
            entries = [("padding.bin", b"")] + list(entries)
        for name, data in entries:
            padding = padding_mib if name == "padding.bin" else 0
            name = name.encode()
            size = len(data) + padding * 1024**2
            crc = zlib.crc32(data)
            if padding:
                zeros = bytes(1024**2)
                for _ in range(padding):
                    crc = zlib.crc32(zeros, crc)
            if version == 4:
                fields = struct.pack("<IIBIIBBHI", size, size, 3, crc, 0x00210000,
                                     20, 0x30, len(name), 0o100644)
                output.write(block4(0x74, 0x8000, fields + name))
            else:
                fields = (vint(size) + vint(4) + vint(size) + vint(0o100644)
                          + struct.pack("<I", crc) + vint(0) + vint(1)
                          + vint(len(name)) + name)
                output.write(block5(2, 2, fields))
            output.write(data)
            if padding:
                output.seek(padding * 1024**2, 1)
        output.write(block4(0x7B, 0) if version == 4 else block5(5, 0, vint(0)))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("path", type=Path)
    parser.add_argument("--version", type=int, choices=(4, 5), required=True)
    parser.add_argument("--padding-mib", type=int, default=0)
    args = parser.parse_args()
    generate(args.path, args.version, [("10.png", png(120)), ("2.png", png(40))],
             args.padding_mib)

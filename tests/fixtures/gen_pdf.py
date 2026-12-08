"""Generate deterministic, synthetic PDF 1.4 fixtures without external tools."""

import argparse
from hashlib import md5
from pathlib import Path


def document(objects, trailer=b""):
    output = bytearray(b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n")
    offsets = [0]
    for i, value in enumerate(objects, 1):
        offsets.append(len(output))
        output.extend(f"{i} 0 obj\n".encode() + value + b"\nendobj\n")
    xref = len(output)
    output.extend(f"xref\n0 {len(offsets)}\n0000000000 65535 f \n".encode())
    for offset in offsets[1:]:
        output.extend(f"{offset:010d} 00000 n \n".encode())
    output.extend(f"trailer\n<< /Size {len(offsets)} /Root 1 0 R ".encode() + trailer)
    output.extend(f" >>\nstartxref\n{xref}\n%%EOF\n".encode())
    return bytes(output)


def pages(specs):
    objects = [b"<< /Type /Catalog /Pages 2 0 R >>", b""]
    children = []
    for width, height, transform, color in specs:
        number = len(objects) + 1
        children.append(f"{number} 0 R")
        objects.append(
            f"<< /Type /Page /Parent 2 0 R /Resources << >> /MediaBox [0 0 {width} {height}] "
            f"{transform} /Contents {number + 1} 0 R >>".encode()
        )
        commands = f"{color} rg 0 0 {width} {height} re f\n".encode()
        objects.append(f"<< /Length {len(commands)} >>\nstream\n".encode() + commands + b"endstream")
    objects[1] = f"<< /Type /Pages /Count {len(children)} /Kids [{' '.join(children)}] >>".encode()
    return document(objects)


def rc4(key, value):
    permutation = list(range(256))
    j = 0
    for i in range(256):
        j = (j + permutation[i] + key[i % len(key)]) % 256
        permutation[i], permutation[j] = permutation[j], permutation[i]
    i = j = 0
    output = bytearray()
    for byte in value:
        i = (i + 1) % 256
        j = (j + permutation[i]) % 256
        permutation[i], permutation[j] = permutation[j], permutation[i]
        output.append(byte ^ permutation[(permutation[i] + permutation[j]) % 256])
    return output


def encrypted():
    # Standard security handler revision 2. The empty page has no streams or
    # strings to encrypt. These fixed credentials belong only to this fixture.
    padding = bytes.fromhex("28bf4e5e4e758a4164004e56fffa01082e2e00b6d0683e802f0ca9fe6453697a")
    identifier = md5(b"synthetic PDF fixture").digest()
    owner = rc4(md5((b"fixture owner" + padding)[:32]).digest()[:5],
                (b"fixture reader" + padding)[:32])
    permissions = -4
    key = md5((b"fixture reader" + padding)[:32] + owner
              + permissions.to_bytes(4, "little", signed=True) + identifier).digest()[:5]
    user = rc4(key, padding)
    return document([
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
        b"<< /Type /Page /Parent 2 0 R /Resources << >> /MediaBox [0 0 160 200] >>",
        f"<< /Filter /Standard /V 1 /R 2 /O <{owner.hex()}> /U <{user.hex()}> /P {permissions} >>".encode(),
    ], f"/Encrypt 4 0 R /ID [<{identifier.hex()}> <{identifier.hex()}>]".encode())


def generate(folder, many=False, oversized=False):
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "Pages.pdf").write_bytes(pages([
        (160, 200, "", "1 0 0"),
        (400, 260, "/CropBox [20 30 220 180] /Rotate 90", "0 1 0"),
        (160, 160, "", "0 0 1"),
    ]))
    (folder / "Encrypted.pdf").write_bytes(encrypted())
    (folder / "Damaged.pdf").write_bytes(b"%PDF-1.4\n1 0 obj\n<< /Type /Catalog\n")
    if oversized:
        (folder / "Oversized.pdf").write_bytes(pages([(2000, 100, "", "0 0 0")]))
    if many:
        (folder / "Many.pdf").write_bytes(pages([(160, 200, "", "1 0 0")] * 2000))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument("--many", action="store_true")
    parser.add_argument("--oversized", action="store_true")
    args = parser.parse_args()
    generate(args.folder, args.many, args.oversized)

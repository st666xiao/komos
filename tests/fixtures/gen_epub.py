"""Generate deterministic EPUBs containing synthetic text and pixels only."""

import argparse
from pathlib import Path
from zipfile import ZIP_DEFLATED, ZIP_STORED, ZipFile, ZipInfo

from gen_rar import png


def generate(folder, *, adversarial=False, large=False, metadata=False):
    folder.mkdir(parents=True, exist_ok=True)
    for name in ("Ncx", "Nav", "Fixed", "Images", "Kepub", "Entity", "Traversal", "Large"):
        if name in ("Entity", "Traversal") and not adversarial:
            continue
        if name == "Large" and not large:
            continue
        epub2 = name == "Ncx"
        images = name == "Images"
        paragraphs = ("字é🙂 synthetic text " * 54 + " ").join(
            f'<span class="koboSpan" id="kobo.1.{i}">abcdefgh</span>' for i in range(1, 7)
        ) if name == "Kepub" else "Synthetic chapter text. " * 140
        content = '<img src="art.png"/>' * 2 if images else paragraphs
        nav = '<nav epub:type="toc"><ol><li><a href="one.xhtml#start">Start</a><ol><li><a href="two.xhtml">Next</a></li></ol></li></ol></nav>'
        nav += '<nav epub:type="landmarks"><ol><li><a href="one.xhtml">Body</a></li></ol></nav>'
        nav += '<nav epub:type="page-list"><ol><li><a href="two.xhtml">2</a></li></ol></nav>'
        ncx = '<ncx><navMap><navPoint><navLabel><text>Start</text></navLabel><content src="one.xhtml#start"/></navPoint></navMap><pageList><pageTarget><navLabel><text>2</text></navLabel><content src="two.xhtml"/></pageTarget></pageList></ncx>'
        layout = '<meta property="rendition:layout">pre-paginated</meta>' if name == "Fixed" else ""
        guide = '<guide><reference title="Body" href="one.xhtml"/></guide>' if epub2 else ""
        nav_item = '<item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>' if epub2 else '<item id="nav" properties="nav" href="nav.xhtml" media-type="application/xhtml+xml"/>'
        large_item = '<item id="big" href="large.bin" media-type="application/octet-stream"/>' if name == "Large" else ""
        hostile = '<!DOCTYPE package [<!ENTITY outside SYSTEM "file:///nonexistent-synthetic-entity">]>' if name == "Entity" else ""
        extra = ""
        if name == "Traversal":
            extra = '<item id="outside" href="../../outside.xhtml" media-type="application/xhtml+xml"/>'
        if name == "Nav":
            extra = ('<item id="css" href="style%20sheet.css" media-type="text/css"/>'
                     '<item id="font" href="reader.woff" media-type="font/woff"/>')
        title = name
        fields = ""
        direction = ""
        if metadata:
            title = "Zephyrlantern " + name
            publisher = "Minority Press" if name == "Ncx" else "Synthetic Press"
            fields = f"""<dc:description>&lt;b&gt;A synthetic summary&lt;/b&gt;</dc:description>
                <dc:creator id="a">Fixture Author</dc:creator>
                <dc:creator xmlns:opf="http://www.idpf.org/2007/opf" opf:role="ill">Fixture Artist</dc:creator>
                <meta refines="#a" property="role" scheme="marc:relators">trl</meta>
                <dc:date>2024-03-12T14:30:00Z</dc:date>
                <dc:identifier>arbitrary</dc:identifier><dc:identifier>ISBN:9780306406157</dc:identifier>
                <dc:publisher>{publisher}</dc:publisher><dc:language>en-us</dc:language>
                <dc:subject>{name} fiction</dc:subject>
                <meta id="c" property="belongs-to-collection">Fixture Collection</meta>
                <meta refines="#c" property="group-position">2.5</meta>"""
            direction = ' page-progression-direction="rtl"'
        opf = f'''{hostile}<package xmlns="http://www.idpf.org/2007/opf" version="{'2.0' if epub2 else '3.0'}">
          <metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>{title}</dc:title>{fields}{layout}</metadata>
          <manifest><item id="one" href="one.xhtml" media-type="application/xhtml+xml"/>
            <item id="two" href="two.xhtml" media-type="application/xhtml+xml"/>
            <item id="art" href="art.png" media-type="image/png" properties="cover-image"/>
            {nav_item}{extra}{large_item}
          </manifest><spine{direction}><itemref idref="one"/><itemref idref="two"/></spine>{guide}</package>'''
        with ZipFile(folder / f"{name}.epub", "w", ZIP_DEFLATED) as archive:
            archive.writestr("mimetype", "application/epub+zip", compress_type=ZIP_STORED)
            archive.writestr("META-INF/container.xml", '<container><rootfiles><rootfile full-path="OPS/book.opf"/></rootfiles></container>')
            archive.writestr("OPS/book.opf", opf)
            archive.writestr("OPS/one.xhtml", f'<html xmlns="http://www.w3.org/1999/xhtml"><body><p id="start">{content}</p></body></html>')
            archive.writestr("OPS/two.xhtml", f'<html><body>{content if images else "Second short chapter."}</body></html>')
            archive.writestr("OPS/art.png", png(128))
            archive.writestr("OPS/toc.ncx" if epub2 else "OPS/nav.xhtml", ncx if epub2 else f'<html xmlns:epub="http://www.idpf.org/2007/ops"><body>{nav}</body></html>')
            archive.writestr("OPS/unlisted.txt", "not in manifest")
            if name == "Nav":
                font = Path(__file__).resolve().parents[2] / "crates/server/assets/fonts/OpenDyslexic/OpenDyslexic-Regular.woff"
                archive.writestr("OPS/style sheet.css", "body { color: black; }")
                archive.write(font, "OPS/reader.woff")
            if name == "Large":
                with archive.open("OPS/large.bin", "w") as payload:
                    chunk = b"large synthetic EPUB resource\n" * 32768
                    for _ in range(192):
                        payload.write(chunk)
                with archive.open(ZipInfo("OPS/unlisted-large.bin"), "w") as payload:
                    chunk = b"\x00" * (1024 * 1024)
                    for _ in range(96):
                        payload.write(chunk)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument("--large", action="store_true")
    parser.add_argument("--metadata", action="store_true")
    args = parser.parse_args()
    generate(args.folder, adversarial=True, large=args.large, metadata=args.metadata)

"""在合成多卷书库旁补足 40 部以上作品。"""
from pathlib import Path
from runpy import run_path
import sys
from xml.etree.ElementTree import Element, SubElement, tostring
from zipfile import ZipFile

root = Path(sys.argv[1])
page_image = run_path(str(Path(__file__).with_name("generate-daily.py")))["page_image"]
covers = [page_image(seed, 1) for seed in range(5)]
for index in range(39):
    title = f"海岸短篇 {index + 1:02}"
    folder = root / title
    folder.mkdir()
    metadata = Element("ComicInfo")
    SubElement(metadata, "Title").text = title
    with ZipFile(folder / "01.cbz", "w") as archive:
        archive.writestr("ComicInfo.xml", tostring(metadata, encoding="utf-8"))
        archive.writestr("01.png", covers[index % len(covers)])

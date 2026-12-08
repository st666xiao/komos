"""合成多卷、长页与受限书，用于 M6-2。"""
from pathlib import Path
from runpy import run_path
import sys
from xml.etree.ElementTree import Element, SubElement, tostring
from zipfile import ZipFile

# 复用日刊合成画面的 PNG 生成函数。
page_image = run_path(str(Path(__file__).with_name("generate-daily.py")))["page_image"]
root = Path(sys.argv[1])

entries = (
    ("海风来信", "灯塔来信", 1, 3, 0),
    ("海风来信", "潮汐手札", 2, 16, 1),
    ("海风来信", "远海回声", 3, 3, 2),
    ("私人稿本", "受限测试原名", 1, 2, 3),
)
if "--one-page" in sys.argv:
    entries += (("合成单页", "只有一页", 1, 1, 0),)

for series, title, number, count, ink in entries:
    folder = root / series
    folder.mkdir(parents=True, exist_ok=True)
    metadata = Element("ComicInfo")
    for key, value in {"Series": series, "Title": title, "Number": str(number),
                       "Writer": "合成作者", "Tags": "海岸,旅行",
                       "Summary": "沿海小镇的三册手札，记录回信、潮汐和远航。"}.items():
        SubElement(metadata, key).text = value
    with ZipFile(folder / f"{number:02}.cbz", "w") as archive:
        archive.writestr("ComicInfo.xml", tostring(metadata, encoding="utf-8"))
        images = [page_image(ink, page) for page in range(1, 4)]
        for page in range(1, count + 1):
            archive.writestr(f"{page:02}.png", images[(page - 1) % 3])

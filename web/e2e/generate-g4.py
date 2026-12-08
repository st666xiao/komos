"""G4 的微型三书库，用于区分分面与跨库命中。"""
import sys
from pathlib import Path
from runpy import run_path
from zipfile import ZipFile

page_image = run_path(str(Path(__file__).with_name("generate-daily.py")))["page_image"]
root = Path(sys.argv[1])
for library, series, count, ink in (
    (0, "远航灯塔", 3, 0), (0, "远航怪谈", 1, 1), (0, "远航短篇", 1, 2),
    (0, "远航山林", 1, 3), (1, "远航山站", 1, 4), (2, "远航城市", 1, 5),
):
    folder = root / str(library) / series
    folder.mkdir(parents=True)
    cover = page_image(ink, 1)
    for number in range(1, count + 1):
        with ZipFile(folder / f"{series} {number:02}.cbz", "w") as archive:
            archive.writestr("01.png", cover)

"""合成 M7c 作者与社团验收书库：包含活动标记、多作者社团、别名候选与 60+ 填充作者。"""
from pathlib import Path
from runpy import run_path
import sys
from zipfile import ZIP_STORED, ZipFile

page_image = run_path(str(Path(__file__).with_name("generate-daily.py")))["page_image"]
root = Path(sys.argv[1])

tiny_pages = [page_image(i, 1) for i in range(4)]


def write_cbz(rel: str, count: int = 2, ink: int = 0) -> None:
    path = root / rel
    path.parent.mkdir(parents=True, exist_ok=True)
    with ZipFile(path, "w", compression=ZIP_STORED) as zf:
        for p in range(1, count + 1):
            zf.writestr(f"{p:02}.png", tiny_pages[(ink + p - 1) % len(tiny_pages)])


main_books = [
    ("みずのみず堂/夏の水族館/(C105) [みずのみず堂 (水野みずの)] 夏の終わりのアクアリウム (オリジナル) [中文].cbz", 2, 0),
    ("みずのみず堂/星降る夜/(C104) [みずのみず堂 (水野みずの)] 星降る夜に (オリジナル) [中文].cbz", 2, 1),
    ("みずのみず堂/放課後/(COMIC1☆24) [みずのみず堂 (みずの)] 放課後シークレット (オリジナル) [中文].cbz", 2, 2),
    ("みずのみず堂/雨宿り/(C105) [みずのみず堂 (ゲスト作家)] 雨宿りの午後 (オリジナル) [中文].cbz", 2, 3),
    ("みずのみず堂/合宿/[みずのみず堂 (水野みずの)] ないしょの合宿 [中文].cbz", 2, 0),
    ("みずのみず堂/連続シリーズ/[みずのみず堂 (水野みずの)] 連続本 01 [中文].cbz", 2, 1),
    ("みずのみず堂/連続シリーズ/[みずのみず堂 (水野みずの)] 連続本 02 [中文].cbz", 2, 2),
    ("合同誌サークル/冬のひだまり/[合同誌サークル (水野みずの)] 冬のひだまり (オリジナル) [中文].cbz", 2, 3),
    ("別サークル/海辺のアトリエ/(C103) [別サークル (水野)] 海辺のアトリエ (オリジナル) [中文].cbz", 2, 0),
]

for rel, count, ink in main_books:
    write_cbz(rel, count, ink)

for idx in range(1, 31):
    write_cbz(f"Filler/A_{idx:02}/[FillerCircle_{idx:02} (Aoi_{idx:02})] Work A{idx:02} [中文].cbz", 1, idx % 4)
    write_cbz(f"Filler/K_{idx:02}/[FillerCircle_{idx + 30:02} (さくら_{idx:02})] Work K{idx:02} [中文].cbz", 1, (idx + 1) % 4)

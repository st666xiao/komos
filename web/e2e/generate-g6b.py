"""G6b 验收用的合成本子书库生成与 E 站标签 / EhTag 中文名夹具写入。"""
import sqlite3
import sys
from pathlib import Path
from runpy import run_path
from zipfile import ZipFile

page_image = run_path(str(Path(__file__).with_name("generate-daily.py")))["page_image"]


_IMG_CACHE: dict[tuple[int, int], bytes] = {}


def cached_image(ink: int, page: int) -> bytes:
    key = (ink % 5, 1 if page != 2 else 2)
    if key not in _IMG_CACHE:
        _IMG_CACHE[key] = page_image(key[0], key[1])
    return _IMG_CACHE[key]


def make_cbz(path: Path, pages: int, ink: int, comic_info: str | None = None) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with ZipFile(path, "w") as archive:
        if comic_info:
            archive.writestr("ComicInfo.xml", comic_info)
        for p in range(1, pages + 1):
            archive.writestr(f"{p:02}.png", cached_image(ink, p))


def generate_libraries(doujin_root: Path, normal_root: Path) -> None:
    # 本子书库（>50% 带展会/社团文件名，会被自动判断为 doujin）
    doujin_books = [
        (
            "夏の終わりの約束",
            "(C104) [某某工房 (青空ミナト)] 夏の終わりの約束 (原神) [中国翻訳] [DL版].cbz",
            6,
            0,
            None,
        ),
        (
            "夏の終わりの約束_jp",
            "(C104) [某某工房 (青空ミナト)] 夏の終わりの約束 (原神) [DL版].cbz",
            6,
            1,
            None,
        ),
        (
            "夏の終わりの約束_b",
            "(C104) [某某工房 (青空ミナト)] 夏の終わりの約束 (原神) [星月汉化组] [DL版].cbz",
            6,
            2,
            None,
        ),
        (
            "雷電さんとお祭り",
            "(C105) [某某工房 (青空ミナト)] 雷電さんとお祭り (原神) [中国翻訳] [无修正].cbz",
            5,
            3,
            None,
        ),
        (
            "胡桃の夜",
            "(C105) [青空ラボ (白石ユウ)] 胡桃の夜 (原神) [中国翻訳] [AI生成].cbz",
            4,
            4,
            None,
        ),
        (
            "星穹の休日",
            "(C103) [月見堂 (月見)] 星穹の休日 (崩坏：星穹铁道) [中国翻訳] [全彩].cbz",
            5,
            5,
            None,
        ),
        (
            "放課後の約束",
            "[青空ミナト] 放課後の約束 [单行本].cbz",
            8,
            6,
            """<?xml version="1.0" encoding="utf-8"?>
<ComicInfo>
  <Title>放課後の約束</Title>
  <Publisher>ワニマガジン</Publisher>
  <Writer>青空ミナト</Writer>
  <Year>2024</Year>
  <Month>3</Month>
  <Day>29</Day>
  <Summary>收录篇目：
1. 放課後の約束 (COMIC 快楽天 2023.04) p.1
2. 雨宿りの午後 (COMIC 快楽天 2023.07) p.3
3. 描き下ろし p.7</Summary>
</ComicInfo>""",
        ),
    ]
    for folder, filename, pages, ink, ci in doujin_books:
        make_cbz(doujin_root / folder / filename, pages, ink, ci)

    # 普通书库（普通漫画，用于确认普通书库书墙不受影响）
    make_cbz(normal_root / "普通连载" / "普通连载 01.cbz", 4, 2, None)
    make_cbz(normal_root / "普通连载" / "普通连载 02.cbz", 4, 3, None)


def seed_sqlite(db_path: Path) -> None:
    conn = sqlite3.connect(str(db_path))
    cur = conn.cursor()

    # EhTag 中文名映射（不连外网）
    ehtag_rows = [
        ("parody", "genshin impact", "原神"),
        ("parody", "honkai star rail", "崩坏：星穹铁道"),
        ("character", "raiden shogun", "雷电将军"),
        ("character", "hu tao", "胡桃"),
        ("character", "yae miko", "八重神子"),
        ("female", "swimsuit", "泳装"),
        ("female", "glasses", "眼镜"),
        ("other", "ai generated", "AI 生成"),
        ("other", "full color", "全彩"),
        ("other", "digital", "DL 版"),
        ("other", "tankoubon", "单行本"),
        ("language", "chinese", "中文"),
        ("language", "japanese", "日文"),
        ("language", "translated", "翻译"),
    ]
    cur.executemany(
        "INSERT OR REPLACE INTO rr_ehtag_tag_name (namespace, tag, name_zh) VALUES (?, ?, ?)",
        ehtag_rows,
    )

    books = cur.execute("SELECT id, name, path FROM book").fetchall()
    for book_id, name, path in books:
        src = f"{name} {path}"
        if "夏の終わりの約束" in src:
            tags = [
                ("parody", "genshin impact", 0),
                ("character", "raiden shogun", 1),
                ("character", "yae miko", 2),
                ("female", "swimsuit", 3),
                ("other", "digital", 4),
            ]
            if "中国翻訳" in src:
                tags.extend([("language", "chinese", 5), ("language", "translated", 6)])
                cur.execute(
                    "INSERT OR REPLACE INTO rr_book_doujin_translator (book_id, name) VALUES (?, ?)",
                    (book_id, "某某汉化组"),
                )
                cur.execute(
                    "UPDATE rr_book_doujin SET translators_json = '[\"某某汉化组\"]', language = 'chinese', parody = 'genshin impact' WHERE book_id = ?",
                    (book_id,),
                )
            elif "星月汉化组" in src:
                tags.extend([("language", "chinese", 5), ("language", "translated", 6)])
                cur.execute(
                    "INSERT OR REPLACE INTO rr_book_doujin_translator (book_id, name) VALUES (?, ?)",
                    (book_id, "星月汉化组"),
                )
                cur.execute(
                    "UPDATE rr_book_doujin SET translators_json = '[\"星月汉化组\"]', language = 'chinese', parody = 'genshin impact' WHERE book_id = ?",
                    (book_id,),
                )
            else:
                tags.append(("language", "japanese", 5))
                cur.execute(
                    "UPDATE rr_book_doujin SET language = 'japanese', parody = 'genshin impact' WHERE book_id = ?",
                    (book_id,),
                )
            cur.executemany(
                "INSERT OR REPLACE INTO rr_book_tag (book_id, namespace, value, ord) VALUES (?, ?, ?, ?)",
                [(book_id, ns, val, o) for ns, val, o in tags],
            )
            cur.execute(
                "INSERT OR REPLACE INTO rr_book_ext_meta (book_id, eh_gid, eh_token, eh_url, eh_category, eh_posted, eh_rating) VALUES (?, ?, ?, ?, ?, ?, ?)",
                (book_id, 2981001, "abcdef1234", "https://exhentai.org/g/2981001/abcdef1234/", "Doujinshi", "2024-08-11", 4.6),
            )
        elif "雷電さんとお祭り" in src:
            tags = [
                ("parody", "genshin impact", 0),
                ("character", "raiden shogun", 1),
                ("female", "swimsuit", 2),
                ("language", "chinese", 3),
            ]
            cur.execute(
                "UPDATE rr_book_doujin SET language = 'chinese', parody = 'genshin impact' WHERE book_id = ?",
                (book_id,),
            )
            cur.executemany(
                "INSERT OR REPLACE INTO rr_book_tag (book_id, namespace, value, ord) VALUES (?, ?, ?, ?)",
                [(book_id, ns, val, o) for ns, val, o in tags],
            )
        elif "胡桃の夜" in src:
            tags = [
                ("parody", "genshin impact", 0),
                ("character", "hu tao", 1),
                ("female", "glasses", 2),
                ("other", "ai generated", 3),
                ("language", "chinese", 4),
            ]
            cur.execute(
                "UPDATE rr_book_doujin SET language = 'chinese', parody = 'genshin impact' WHERE book_id = ?",
                (book_id,),
            )
            cur.execute(
                "INSERT OR REPLACE INTO rr_book_doujin_flag (book_id, flag) VALUES (?, 'ai')",
                (book_id,),
            )
            cur.executemany(
                "INSERT OR REPLACE INTO rr_book_tag (book_id, namespace, value, ord) VALUES (?, ?, ?, ?)",
                [(book_id, ns, val, o) for ns, val, o in tags],
            )
        elif "星穹の休日" in src:
            tags = [
                ("parody", "honkai star rail", 0),
                ("other", "full color", 1),
                ("language", "chinese", 2),
            ]
            cur.execute(
                "UPDATE rr_book_doujin SET language = 'chinese', parody = 'honkai star rail' WHERE book_id = ?",
                (book_id,),
            )
            cur.executemany(
                "INSERT OR REPLACE INTO rr_book_tag (book_id, namespace, value, ord) VALUES (?, ?, ?, ?)",
                [(book_id, ns, val, o) for ns, val, o in tags],
            )
        elif "放課後の約束" in src:
            tags = [
                ("other", "tankoubon", 0),
                ("language", "japanese", 1),
            ]
            cur.execute(
                "UPDATE rr_book_doujin SET language = 'japanese' WHERE book_id = ?",
                (book_id,),
            )
            cur.execute(
                "INSERT OR REPLACE INTO rr_book_doujin_flag (book_id, flag) VALUES (?, 'tankoubon')",
                (book_id,),
            )
            cur.execute(
                "UPDATE book_metadata SET isbn = '978-4-86269-999-1', release_date = '2024-03-29' WHERE book_id = ?",
                (book_id,),
            )
            cur.executemany(
                "INSERT OR REPLACE INTO rr_book_tag (book_id, namespace, value, ord) VALUES (?, ?, ?, ?)",
                [(book_id, ns, val, o) for ns, val, o in tags],
            )

    conn.commit()
    conn.close()


if __name__ == "__main__":
    mode = sys.argv[1]
    if mode == "generate":
        generate_libraries(Path(sys.argv[2]), Path(sys.argv[3]))
    elif mode == "seed-db":
        seed_sqlite(Path(sys.argv[2]))
    else:
        raise SystemExit(f"unknown mode: {mode}")

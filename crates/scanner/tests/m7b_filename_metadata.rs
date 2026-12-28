use komga_core::{DatabaseConfig, HeavyWorkGate, TsidGenerator};
use komga_db::DbPools;
use komga_jobs::{JobQueue, LOW_PRIORITY, Task};
use komga_scanner::Scanner;
use std::fs;
use std::path::Path;
use std::sync::Arc;

const PNG: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0,
    0, 0, 58, 126, 155, 85, 0, 0, 0, 10, 73, 68, 65, 84, 120, 156, 99, 96, 0, 0, 0, 2, 0, 1, 72,
    175, 164, 113, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffff_u32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

fn write_stored_cbz(path: &Path, entries: &[(&str, &[u8])]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in entries {
        let offset = out.len() as u32;
        let name_bytes = name.as_bytes();
        let name_len = name_bytes.len() as u16;
        let size = data.len() as u32;
        let crc = crc32(data);

        out.extend_from_slice(b"PK\x03\x04");
        out.extend_from_slice(&20_u16.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);

        central.extend_from_slice(b"PK\x01\x02");
        central.extend_from_slice(&20_u16.to_le_bytes());
        central.extend_from_slice(&20_u16.to_le_bytes());
        central.extend_from_slice(&0_u16.to_le_bytes());
        central.extend_from_slice(&0_u16.to_le_bytes());
        central.extend_from_slice(&0_u16.to_le_bytes());
        central.extend_from_slice(&0_u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&name_len.to_le_bytes());
        central.extend_from_slice(&0_u16.to_le_bytes());
        central.extend_from_slice(&0_u16.to_le_bytes());
        central.extend_from_slice(&0_u16.to_le_bytes());
        central.extend_from_slice(&0_u16.to_le_bytes());
        central.extend_from_slice(&0_u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }
    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    let count = entries.len() as u16;
    out.extend_from_slice(&central);
    out.extend_from_slice(b"PK\x05\x06");
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    fs::write(path, out).unwrap();
}

async fn open(path: &Path) -> DbPools {
    DbPools::connect(&DatabaseConfig {
        path: path.into(),
        ..Default::default()
    })
    .await
    .unwrap()
}

fn make_scanner(pools: &DbPools) -> Scanner {
    Scanner::new(
        pools.clone(),
        Arc::new(TsidGenerator::new_random_node()),
        2,
        HeavyWorkGate::new(2),
    )
}

async fn drain(pools: &DbPools) {
    let queue = JobQueue::new(pools.clone());
    let scanner = make_scanner(pools);
    while queue.run_once(|c| scanner.execute(c)).await.unwrap() {}
}

#[tokio::test]
async fn scan_populates_authors_and_circle_mode_on_synthetic_doujinshi_library() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("shelf");
    fs::create_dir_all(&root).unwrap();

    // 25 synthetic doujinshi files that SHOULD parse authors + 5 anti-examples that MUST NOT.
    let expected_parse = [
        (
            "Doujin01",
            "[たなか屋 (たなかイチミ)] 作品01 (オリジナル) [中国翻訳].cbz",
            Some("たなか屋"),
            vec!["たなかイチミ"],
        ),
        (
            "Doujin02",
            "(C99) [ゆらゆら (せゆーら)] 作品02 (東方Project) [DL版].cbz",
            Some("ゆらゆら"),
            vec!["せゆーら"],
        ),
        (
            "Doujin03",
            "(COMIC1☆20) [SigMart (SigMa)] 作品03 (原神) [無修正].cbz",
            Some("SigMart"),
            vec!["SigMa"],
        ),
        (
            "Doujin04",
            "[星井工房 (星井ガル、助手B)] 作品04 [整合版汉化].cbz",
            Some("星井工房"),
            vec!["星井ガル", "助手B"],
        ),
        (
            "Doujin05",
            "[安德鲁 & Gokkio] 作品05 [Chinese].cbz",
            None,
            vec!["安德鲁", "Gokkio"],
        ),
        (
            "Doujin06",
            "[ちゃえ] 作品06 [中国翻訳].cbz",
            None,
            vec!["ちゃえ"],
        ),
        (
            "Doujin07",
            "【桜庭亭（桜庭ユウ）】作品07（艦これ）【中国語】.cbz",
            Some("桜庭亭"),
            vec!["桜庭ユウ"],
        ),
        (
            "Doujin08",
            "(例大祭20) [幻想堂 (霧雨)] 作品08 [English].cbz",
            Some("幻想堂"),
            vec!["霧雨"],
        ),
        (
            "Doujin09",
            "[中文] [りゆさ] 作品09 [DL版].cbz",
            None,
            vec!["りゆさ"],
        ),
        (
            "Doujin10",
            "[Circle10 (Artist10A & Artist10B)] 作品10.cbz",
            Some("Circle10"),
            vec!["Artist10A", "Artist10B"],
        ),
        (
            "Doujin11",
            "[Circle11 (Artist11A × Artist11B)] 作品11 [全彩].cbz",
            Some("Circle11"),
            vec!["Artist11A", "Artist11B"],
        ),
        (
            "Doujin12",
            "[Circle12 (Artist12)] 作品12 | 副标题 (Parody12) [个人汉化].cbz",
            Some("Circle12"),
            vec!["Artist12"],
        ),
        (
            "Doujin13",
            "(C104) [Circle13 (Artist13)] 作品13 [AI生成].cbz",
            Some("Circle13"),
            vec!["Artist13"],
        ),
        (
            "Doujin14",
            "[Circle14 (Artist14)] 作品14 (39) [无修正].cbz",
            Some("Circle14"),
            vec!["Artist14"],
        ),
        (
            "Doujin15",
            "[C102] [Circle15 (Artist15)] 作品15 [日本語].cbz",
            Some("Circle15"),
            vec!["Artist15"],
        ),
        ("Doujin16", "[Artist16] 作品16.cbz", None, vec!["Artist16"]),
        (
            "Doujin17",
            "[Artist17A, Artist17B] 作品17.cbz",
            None,
            vec!["Artist17A", "Artist17B"],
        ),
        (
            "Doujin18",
            "[Circle18 (Artist18)] 作品18 [电子版].cbz",
            Some("Circle18"),
            vec!["Artist18"],
        ),
        (
            "Doujin19",
            "(COMITIA145) [Circle19 (Artist19)] 作品19.cbz",
            Some("Circle19"),
            vec!["Artist19"],
        ),
        (
            "Doujin20",
            "[Circle20 (Artist20)] 作品20 [韓国翻訳].cbz",
            Some("Circle20"),
            vec!["Artist20"],
        ),
    ];

    for (series_name, file_name, _, _) in &expected_parse {
        write_stored_cbz(&root.join(series_name).join(file_name), &[("01.png", PNG)]);
    }

    // Multi-book series to verify circle mode (2x MajorityCircle vs 1x MinorityCircle)
    write_stored_cbz(
        &root.join("ModeSeries/[MinorityCircle (AuthorM1)] Book 1.cbz"),
        &[("01.png", PNG)],
    );
    write_stored_cbz(
        &root.join("ModeSeries/[MajorityCircle (AuthorM2)] Book 2.cbz"),
        &[("01.png", PNG)],
    );
    write_stored_cbz(
        &root.join("ModeSeries/[MajorityCircle (AuthorM3)] Book 3.cbz"),
        &[("01.png", PNG)],
    );

    // Anti-examples that must NOT parse authors
    let anti = [
        ("NormalManga1", "海贼王 第105卷.cbz"),
        ("NormalManga2", "某单行本 [某某汉化组] [DL版].cbz"),
        ("NormalManga3", "[Pixiv] 月度合集.cbz"),
        ("NormalManga4", "[2024] 合集.cbz"),
        ("NormalManga5", "[未闭合括号 标题.cbz"),
    ];
    for (series_name, file_name) in &anti {
        write_stored_cbz(&root.join(series_name).join(file_name), &[("01.png", PNG)]);
    }

    let pools = open(&dir.path().join("db.sqlite")).await;
    sqlx::query(
        "INSERT INTO library(id,name,root,hash_files,hash_pages) VALUES ('lib','Test',?,0,0)",
    )
    .bind(root.to_str().unwrap())
    .execute(&pools.writer)
    .await
    .unwrap();

    JobQueue::new(pools.clone())
        .request_scan("lib", false)
        .await
        .unwrap();
    drain(&pools).await;

    let mut parsed_ok = 0usize;
    let mut failed_samples = Vec::new();
    for (series_name, file_name, exp_circle, exp_authors) in &expected_parse {
        let actual_authors: Vec<String> = sqlx::query_scalar(
            "SELECT ba.name FROM book_author ba
             JOIN book b ON b.id=ba.book_id
             JOIN series s ON s.id=b.series_id
             WHERE s.name=? AND ba.role='writer'
             ORDER BY ba.ord",
        )
        .bind(series_name)
        .fetch_all(&pools.reader)
        .await
        .unwrap();
        let actual_pub: String = sqlx::query_scalar(
            "SELECT sm.publisher FROM series_metadata sm JOIN series s ON s.id=sm.series_id WHERE s.name=?",
        )
        .bind(series_name)
        .fetch_one(&pools.reader)
        .await
        .unwrap();
        let exp_pub = exp_circle.unwrap_or("");
        if actual_authors == *exp_authors && actual_pub == exp_pub {
            parsed_ok += 1;
        } else {
            failed_samples.push(format!(
                "{file_name}: got authors={actual_authors:?} pub={actual_pub:?}"
            ));
        }
    }
    eprintln!(
        "M7b synthetic scan: {parsed_ok}/{} expected doujinshi parsed cleanly; failed={failed_samples:?}",
        expected_parse.len()
    );
    assert_eq!(
        parsed_ok,
        expected_parse.len(),
        "failures: {failed_samples:?}"
    );

    let mode_pub: String = sqlx::query_scalar(
        "SELECT sm.publisher FROM series_metadata sm JOIN series s ON s.id=sm.series_id WHERE s.name='ModeSeries'",
    )
    .fetch_one(&pools.reader)
    .await
    .unwrap();
    assert_eq!(mode_pub, "MajorityCircle");

    for (series_name, _) in &anti {
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM book_author ba JOIN book b ON b.id=ba.book_id JOIN series s ON s.id=b.series_id WHERE s.name=?",
        )
        .bind(series_name)
        .fetch_one(&pools.reader)
        .await
        .unwrap();
        assert_eq!(
            count, 0,
            "anti-example {series_name} should have no authors"
        );
        let pub_val: String = sqlx::query_scalar(
            "SELECT sm.publisher FROM series_metadata sm JOIN series s ON s.id=sm.series_id WHERE s.name=?",
        )
        .bind(series_name)
        .fetch_one(&pools.reader)
        .await
        .unwrap();
        assert_eq!(
            pub_val, "",
            "anti-example {series_name} should have empty publisher"
        );
    }

    // Also verify switch off + ReparseFilenames job backfill
    let root2 = dir.path().join("shelf2");
    fs::create_dir_all(&root2).unwrap();
    write_stored_cbz(
        &root2.join("LateSeries/[LateCircle (LateAuthor)] Late Book.cbz"),
        &[("01.png", PNG)],
    );
    sqlx::query(
        "INSERT INTO library(id,name,root,hash_files,hash_pages,parse_filename_metadata) VALUES ('lib2','L2',?,0,0,0)",
    )
    .bind(root2.to_str().unwrap())
    .execute(&pools.writer)
    .await
    .unwrap();
    JobQueue::new(pools.clone())
        .request_scan("lib2", false)
        .await
        .unwrap();
    drain(&pools).await;

    let before_reparse: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM book_author ba JOIN book b ON b.id=ba.book_id WHERE b.library_id='lib2'",
    )
    .fetch_one(&pools.reader)
    .await
    .unwrap();
    assert_eq!(before_reparse, 0);

    sqlx::query("UPDATE library SET parse_filename_metadata=1 WHERE id='lib2'")
        .execute(&pools.writer)
        .await
        .unwrap();
    JobQueue::new(pools.clone())
        .enqueue(
            &Task::ReparseFilenames {
                library_id: "lib2".into(),
            },
            LOW_PRIORITY,
        )
        .await
        .unwrap();
    drain(&pools).await;

    let after_reparse: Vec<String> = sqlx::query_scalar(
        "SELECT ba.name FROM book_author ba JOIN book b ON b.id=ba.book_id WHERE b.library_id='lib2'",
    )
    .fetch_all(&pools.reader)
    .await
    .unwrap();
    assert_eq!(after_reparse, vec!["LateAuthor"]);
    let late_pub: String = sqlx::query_scalar(
        "SELECT sm.publisher FROM series_metadata sm JOIN series s ON s.id=sm.series_id WHERE s.library_id='lib2'",
    )
    .fetch_one(&pools.reader)
    .await
    .unwrap();
    assert_eq!(late_pub, "LateCircle");
}

/// Books that came from another server have never had their file names read.
/// A scan notices them in a doujin library and reads them, once.
#[tokio::test]
async fn scan_backfills_imported_doujin_libraries_by_default() {
    let dir = tempfile::tempdir().unwrap();
    let pools = open(&dir.path().join("db.sqlite")).await;
    let doujin = "(C103) [Circle (Artist)] Work";
    // (library, kind, parse switch, file names, expected to be read)
    let cases: [(&str, &str, i64, [&str; 3], bool); 5] = [
        (
            "auto-doujin",
            "auto",
            1,
            [doujin, "Plain A", "Plain B"],
            true,
        ),
        ("auto-comic", "auto", 1, ["Vol 1", "Vol 2", "Vol 3"], false),
        ("set-doujin", "doujin", 1, ["Vol 1", "Vol 2", "Vol 3"], true),
        ("set-normal", "normal", 1, [doujin, "Vol 2", "Vol 3"], false),
        (
            "switched-off",
            "doujin",
            0,
            [doujin, "Vol 2", "Vol 3"],
            false,
        ),
    ];
    for (id, kind, parse, names, _) in &cases {
        let root = dir.path().join(id);
        for (index, name) in names.iter().enumerate() {
            write_stored_cbz(
                &root.join(format!("S{index}/{name}.cbz")),
                &[("01.png", PNG)],
            );
        }
        sqlx::query(
            "INSERT INTO library(id,name,root,hash_files,hash_pages,parse_filename_metadata,rr_kind)
             VALUES (?1,?1,?2,0,0,?3,?4)",
        )
        .bind(id)
        .bind(root.to_str().unwrap())
        .bind(parse)
        .bind(kind)
        .execute(&pools.writer)
        .await
        .unwrap();
        JobQueue::new(pools.clone())
            .request_scan(id, false)
            .await
            .unwrap();
    }
    drain(&pools).await;
    // What an import leaves behind: books and series, but nothing read from names.
    for sql in [
        "DELETE FROM rr_book_doujin",
        "DELETE FROM book_author",
        "UPDATE series_metadata SET publisher=''",
    ] {
        sqlx::query(sql).execute(&pools.writer).await.unwrap();
    }

    for (id, ..) in &cases {
        JobQueue::new(pools.clone())
            .request_scan(id, false)
            .await
            .unwrap();
    }
    drain(&pools).await;
    for (id, _, _, _, expected) in &cases {
        let read: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM rr_book_doujin d JOIN book b ON b.id=d.book_id WHERE b.library_id=?",
        )
        .bind(id)
        .fetch_one(&pools.reader)
        .await
        .unwrap();
        assert_eq!(read, if *expected { 3 } else { 0 }, "{id}");
    }
    let circle: String = sqlx::query_scalar(
        "SELECT sm.publisher FROM series_metadata sm JOIN series s ON s.id=sm.series_id
         WHERE s.library_id='auto-doujin' AND sm.publisher<>''",
    )
    .fetch_one(&pools.reader)
    .await
    .unwrap();
    assert_eq!(circle, "Circle");

    // Everything has been read, so later scans leave the library alone.
    let mut tx = pools.writer.begin().await.unwrap();
    for id in ["auto-doujin", "set-doujin"] {
        assert!(
            !komga_metadata::doujin_backfill_needed(&mut tx, id)
                .await
                .unwrap()
        );
    }
}

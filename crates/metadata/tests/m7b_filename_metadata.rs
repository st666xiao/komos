use komga_archive::epub::{Creator, PackageMetadata};
use komga_core::DatabaseConfig;
use komga_db::DbPools;
use komga_metadata::{
    parse_filename, refresh_book, refresh_epub_book, refresh_series, reparse_library_filenames,
};
use sqlx::SqlitePool;
use std::path::PathBuf;

async fn db(path: PathBuf) -> SqlitePool {
    DbPools::connect(&DatabaseConfig {
        path,
        reader_max_connections: 1,
        busy_timeout_ms: 1000,
        run_migrations: true,
        cache_size_mb: 0,
    })
    .await
    .unwrap()
    .writer
}

#[test]
fn parses_36_realistic_doujinshi_and_anti_example_filenames() {
    struct Case {
        input: &'static str,
        groups: &'static [&'static str],
        artists: &'static [&'static str],
        event: Option<&'static str>,
        parody: Option<&'static str>,
        language: Option<&'static str>,
    }

    let cases = [
        // 1-10: Standard [Circle (Author)] & variations
        Case {
            input: "[たなか屋 (たなかイチミ)] 総集編 [中国翻訳].cbz",
            groups: &["たなか屋"],
            artists: &["たなかイチミ"],
            event: None,
            parody: None,
            language: Some("chinese"),
        },
        Case {
            input: "[とっとこSたろう (MだSたろう)] 分かってますよね フリーナ様 (原神).cbz",
            groups: &["とっとこSたろう"],
            artists: &["MだSたろう"],
            event: None,
            parody: Some("原神"),
            language: None,
        },
        Case {
            input: "[星井工房 (星井ガル)] エトワール 傀儡化敗北 [整合版汉化].zip",
            groups: &["星井工房"],
            artists: &["星井ガル"],
            event: None,
            parody: None,
            language: Some("chinese"),
        },
        Case {
            input: "(C99) [ゆらゆらせゆーら (せゆーら)] 妹の声で堕ちるお姉ちゃん (オリジナル) [DL版].cbz",
            groups: &["ゆらゆらせゆーら"],
            artists: &["せゆーら"],
            event: Some("C99"),
            parody: Some("オリジナル"),
            language: None,
        },
        Case {
            input: "(COMIC1☆20) [SigMart (SigMa)] クール系店員さんをお持ち帰りしちゃった話4 (ブルーアーカイブ) [中国翻訳] [無修正].cbz",
            groups: &["SigMart"],
            artists: &["SigMa"],
            event: Some("COMIC1☆20"),
            parody: Some("ブルーアーカイブ"),
            language: Some("chinese"),
        },
        Case {
            input: "(COMITIA145) [ビッチモーターズ (吉村ビッチモーター)] JKと7人 [Digital].rar",
            groups: &["ビッチモーターズ"],
            artists: &["吉村ビッチモーター"],
            event: Some("COMITIA145"),
            parody: None,
            language: None,
        },
        Case {
            input: "(例大祭20) [幻想堂 (霧雨)] 博麗神社日誌 (東方Project) [English] [DL版].cbr",
            groups: &["幻想堂"],
            artists: &["霧雨"],
            event: Some("例大祭20"),
            parody: Some("東方Project"),
            language: Some("english"),
        },
        Case {
            input: "[C102] [夜の森 (黒猫)] 夏休みの記録 (アイドルマスター) [個人漢化].cbz",
            groups: &["夜の森"],
            artists: &["黒猫"],
            event: Some("C102"),
            parody: Some("アイドルマスター"),
            language: Some("chinese"),
        },
        Case {
            input: "[サンクリ2023 Winter] [白玉屋 (白玉)] 冬の日 [日本語].cbz",
            groups: &["白玉屋"],
            artists: &["白玉"],
            event: Some("サンクリ2023 Winter"),
            parody: None,
            language: Some("japanese"),
        },
        Case {
            input: "【桜庭亭（桜庭ユウ）】春の訪れ（艦隊これくしょん -艦これ-）【中国語】【DL版】.cbz",
            groups: &["桜庭亭"],
            artists: &["桜庭ユウ"],
            event: None,
            parody: Some("艦隊これくしょん -艦これ-"),
            language: Some("chinese"),
        },
        // 11-16: Multiple artists with CJK and ASCII separators
        Case {
            input: "[合作社团 (作者A、作者B)] 夏日合志 (原神) [中国翻訳].cbz",
            groups: &["合作社团"],
            artists: &["作者A", "作者B"],
            event: None,
            parody: Some("原神"),
            language: Some("chinese"),
        },
        Case {
            input: "[DualStudio (Alpha, Beta)] Side Story [English].cbz",
            groups: &["DualStudio"],
            artists: &["Alpha", "Beta"],
            event: None,
            parody: None,
            language: Some("english"),
        },
        Case {
            input: "[TripleLab (One & Two & Three)] Joint Work [韓国翻訳].cbz",
            groups: &["TripleLab"],
            artists: &["One", "Two", "Three"],
            event: None,
            parody: None,
            language: Some("korean"),
        },
        Case {
            input: "[CrossCircle (作者甲 × 作者乙)] 联名短篇集 [无修正].cbz",
            groups: &["CrossCircle"],
            artists: &["作者甲", "作者乙"],
            event: None,
            parody: None,
            language: None,
        },
        Case {
            input: "[安德鲁 & Gokkio] 恶女勾勾缠 [Chinese].cbz",
            groups: &[],
            artists: &["安德鲁", "Gokkio"],
            event: None,
            parody: None,
            language: Some("chinese"),
        },
        Case {
            input: "[SaraJin & ttwook & 孔心] 痒乐多阿姨 [中文].cbz",
            groups: &[],
            artists: &["SaraJin", "ttwook", "孔心"],
            event: None,
            parody: None,
            language: Some("chinese"),
        },
        // 17-23: Author only (no circle), nested parens, multi-title, leading lang/flag, epub/pdf
        Case {
            input: "[ちゃえ] 隣のおばさんがシコれる。 [中国翻訳].cbz",
            groups: &[],
            artists: &["ちゃえ"],
            event: None,
            parody: None,
            language: Some("chinese"),
        },
        Case {
            input: "[えびてん] SUMMER VACATION RE [AI Translation].cbz",
            groups: &[],
            artists: &["えびてん"],
            event: None,
            parody: None,
            language: None,
        },
        Case {
            input: "[たろバウム] 火野ナツキ (39) [無修正].cbz",
            groups: &[],
            artists: &["たろバウム"],
            event: None,
            parody: Some("39"),
            language: None,
        },
        Case {
            input: "[中文] [りゆさ] メイドさんシリーズ EP1-EP12 [DL版].pdf",
            groups: &[],
            artists: &["りゆさ"],
            event: None,
            parody: None,
            language: Some("chinese"),
        },
        Case {
            input: "[DL版] [CircleX (Artist (Pen))] Title One | 中文标题 (Parody) [全彩].epub",
            groups: &["CircleX"],
            artists: &["Artist (Pen)"],
            event: None,
            parody: Some("Parody"),
            language: None,
        },
        Case {
            input: "〔木漏れ日 (森田さん)〕 放課後の秘密 (オリジナル) [某某汉化组] [AI生成].cbz",
            groups: &["木漏れ日"],
            artists: &["森田さん"],
            event: None,
            parody: Some("オリジナル"),
            language: Some("chinese"),
        },
        Case {
            input: "(C104) [CircleY (Yuki、Yuna)] First | Second (Game (2024)) [中国語] [电子版].7z",
            groups: &["CircleY"],
            artists: &["Yuki", "Yuna"],
            event: Some("C104"),
            parody: Some("Game (2024)"),
            language: Some("chinese"),
        },
        // 24-36: Anti-examples (NO authors, NO groups)
        Case {
            input: "海贼王 第105卷.cbz",
            groups: &[],
            artists: &[],
            event: None,
            parody: None,
            language: None,
        },
        Case {
            input: "进击的巨人 Vol.01.cbz",
            groups: &[],
            artists: &[],
            event: None,
            parody: None,
            language: None,
        },
        Case {
            input: "Chainsaw Man v12 (2023).cbz",
            groups: &[],
            artists: &[],
            event: None,
            parody: Some("2023"),
            language: None,
        },
        Case {
            input: "某商业漫画 [某某汉化组].cbz",
            groups: &[],
            artists: &[],
            event: None,
            parody: None,
            language: Some("chinese"),
        },
        Case {
            input: "某单行本 [个人翻译] [DL版] [无修正].cbz",
            groups: &[],
            artists: &[],
            event: None,
            parody: None,
            language: Some("chinese"),
        },
        Case {
            input: "[某某汉化组] 某连载漫画 第01话.cbz",
            groups: &[],
            artists: &[],
            event: None,
            parody: None,
            language: Some("chinese"),
        },
        Case {
            input: "[中国翻訳] 商业短篇.cbz",
            groups: &[],
            artists: &[],
            event: None,
            parody: None,
            language: Some("chinese"),
        },
        Case {
            input: "[DL版] 某电子书.cbz",
            groups: &[],
            artists: &[],
            event: None,
            parody: None,
            language: None,
        },
        Case {
            input: "[Pixiv] 月度合集 2024-05.cbz",
            groups: &[],
            artists: &[],
            event: None,
            parody: None,
            language: None,
        },
        Case {
            input: "[Fanbox] 特典图包.cbz",
            groups: &[],
            artists: &[],
            event: None,
            parody: None,
            language: None,
        },
        Case {
            input: "[2024] 年末总集篇.cbz",
            groups: &[],
            artists: &[],
            event: None,
            parody: None,
            language: None,
        },
        Case {
            input: "[Vol.01] 某轻小说插画集.cbz",
            groups: &[],
            artists: &[],
            event: None,
            parody: None,
            language: None,
        },
        Case {
            input: "[未闭合括号 标题.cbz",
            groups: &[],
            artists: &[],
            event: None,
            parody: None,
            language: None,
        },
    ];

    assert!(cases.len() >= 30);
    for case in &cases {
        let parsed = parse_filename(case.input);
        assert_eq!(
            parsed.groups,
            case.groups
                .iter()
                .map(|s| (*s).to_owned())
                .collect::<Vec<_>>(),
            "groups mismatch for {}",
            case.input
        );
        assert_eq!(
            parsed.artists,
            case.artists
                .iter()
                .map(|s| (*s).to_owned())
                .collect::<Vec<_>>(),
            "artists mismatch for {}",
            case.input
        );
        assert_eq!(
            parsed.event.as_deref(),
            case.event,
            "event mismatch for {}",
            case.input
        );
        assert_eq!(
            parsed.parody.as_deref(),
            case.parody,
            "parody mismatch for {}",
            case.input
        );
        assert_eq!(
            parsed.language.as_deref(),
            case.language,
            "language mismatch for {}",
            case.input
        );
    }

    let multi = parse_filename("[CircleX (Artist)] Title One | 中文标题 (Parody).cbz");
    assert_eq!(multi.titles, vec!["Title One", "中文标题"]);
}

#[tokio::test]
async fn source_priority_locks_mode_switch_and_reparse_rules() {
    let dir = tempfile::tempdir().unwrap();
    let pool = db(dir.path().join("test.sqlite")).await;
    let mut tx = pool.begin().await.unwrap();

    sqlx::raw_sql(
        "INSERT INTO library(id, name, root) VALUES ('lib1', 'L1', '/lib1');
         INSERT INTO series(id, library_id, name, path, file_last_modified)
             VALUES ('s1', 'lib1', 'S1', '/lib1/S1', ''),
                    ('s2', 'lib1', 'S2', '/lib1/S2', '');
         INSERT INTO book(id, series_id, library_id, name, path, number, file_last_modified)
             VALUES ('b_ci', 's1', 'lib1', '[FnCircle (FnAuthor)] CI Book', '/lib1/S1/[FnCircle (FnAuthor)] CI Book.cbz', 1, ''),
                    ('b_ext', 's1', 'lib1', '[FnCircle2 (FnAuthor2)] Ext Book', '/lib1/S1/[FnCircle2 (FnAuthor2)] Ext Book.cbz', 2, ''),
                    ('b_fn1', 's1', 'lib1', '[ModeCircle (FnOnly1)] Fn Book 1', '/lib1/S1/[ModeCircle (FnOnly1)] Fn Book 1.cbz', 3, ''),
                    ('b_fn2', 's1', 'lib1', '[ModeCircle (FnOnly2)] Fn Book 2', '/lib1/S1/[ModeCircle (FnOnly2)] Fn Book 2.cbz', 4, ''),
                    ('b_epub', 's2', 'lib1', '[FnCircleEpub (FnAuthorEpub)] Epub Book', '/lib1/S2/[FnCircleEpub (FnAuthorEpub)] Epub Book.epub', 1, ''),
                    ('b_mode_a', 's2', 'lib1', '[CircleA (ArtistA)] Mode A', '/lib1/S2/[CircleA (ArtistA)] Mode A.cbz', 2, ''),
                    ('b_mode_b1', 's2', 'lib1', '[CircleB (ArtistB1)] Mode B1', '/lib1/S2/[CircleB (ArtistB1)] Mode B1.cbz', 3, ''),
                    ('b_mode_b2', 's2', 'lib1', '[CircleB (ArtistB2)] Mode B2', '/lib1/S2/[CircleB (ArtistB2)] Mode B2.cbz', 4, '');
         INSERT INTO ext_book_tag(book_id, namespace, value, ord)
             VALUES ('b_ci', 'artist', 'ExtShouldLose', 0),
                    ('b_ci', 'group', 'ExtGroupLose', 0),
                    ('b_ext', 'artist', 'ExtWinner', 0),
                    ('b_ext', 'group', 'ExtCircle', 0);",
    )
    .execute(&mut *tx)
    .await
    .unwrap();

    // 1. ComicInfo beats ext_book_tag and filename.
    refresh_book(
        &mut tx,
        "b_ci",
        Some(br#"<ComicInfo><Writer>ComicInfoAuthor</Writer><Publisher>ComicInfoPub</Publisher></ComicInfo>"#),
        None,
    )
    .await
    .unwrap();
    let ci_authors: Vec<(String, String)> =
        sqlx::query_as("SELECT role, name FROM book_author WHERE book_id='b_ci' ORDER BY ord")
            .fetch_all(&mut *tx)
            .await
            .unwrap();
    assert_eq!(
        ci_authors,
        vec![("writer".into(), "ComicInfoAuthor".into())]
    );

    // 2. ext_book_tag beats filename.
    refresh_book(&mut tx, "b_ext", None, None).await.unwrap();
    let ext_authors: Vec<(String, String)> =
        sqlx::query_as("SELECT role, name FROM book_author WHERE book_id='b_ext' ORDER BY ord")
            .fetch_all(&mut *tx)
            .await
            .unwrap();
    assert_eq!(ext_authors, vec![("writer".into(), "ExtWinner".into())]);

    // 3. Filename fallback writes writer.
    refresh_book(&mut tx, "b_fn1", None, None).await.unwrap();
    let fn1_authors: Vec<(String, String)> =
        sqlx::query_as("SELECT role, name FROM book_author WHERE book_id='b_fn1' ORDER BY ord")
            .fetch_all(&mut *tx)
            .await
            .unwrap();
    assert_eq!(fn1_authors, vec![("writer".into(), "FnOnly1".into())]);

    // 4. Locked book authors_lock=1 prevents overwrite.
    refresh_book(&mut tx, "b_fn2", None, None).await.unwrap();
    sqlx::query("DELETE FROM book_author WHERE book_id='b_fn2'")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("INSERT INTO book_author(book_id, name, role, ord) VALUES ('b_fn2', 'LockedAuthor', 'writer', 0)")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("UPDATE book_metadata SET authors_lock=1 WHERE book_id='b_fn2'")
        .execute(&mut *tx)
        .await
        .unwrap();
    refresh_book(&mut tx, "b_fn2", None, None).await.unwrap();
    let locked_authors: Vec<String> =
        sqlx::query_scalar("SELECT name FROM book_author WHERE book_id='b_fn2'")
            .fetch_all(&mut *tx)
            .await
            .unwrap();
    assert_eq!(locked_authors, vec!["LockedAuthor"]);

    // 5. EPUB OPF beats filename.
    refresh_book(&mut tx, "b_epub", None, None).await.unwrap();
    refresh_epub_book(
        &mut tx,
        "b_epub",
        Some(&PackageMetadata {
            title: Some("EPUB Title".into()),
            creators: vec![Creator {
                name: "EpubAuthor".into(),
                role: "aut".into(),
            }],
            publisher: None,
            ..Default::default()
        }),
    )
    .await
    .unwrap();
    let epub_authors: Vec<String> =
        sqlx::query_scalar("SELECT name FROM book_author WHERE book_id='b_epub'")
            .fetch_all(&mut *tx)
            .await
            .unwrap();
    assert_eq!(epub_authors, vec!["EpubAuthor"]);

    // 6. Series publisher priority & mode: s1 has ComicInfo Publisher -> stays ComicInfoPub.
    refresh_series(&mut tx, "s1", None).await.unwrap();
    let s1_pub: String =
        sqlx::query_scalar("SELECT publisher FROM series_metadata WHERE series_id='s1'")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(s1_pub, "ComicInfoPub");

    // s2 has no ComicInfo/EPUB/ext publisher -> takes mode from filenames (CircleB appears 2x vs CircleA 1x, FnCircleEpub 1x).
    refresh_series(&mut tx, "s2", None).await.unwrap();
    let s2_pub: String =
        sqlx::query_scalar("SELECT publisher FROM series_metadata WHERE series_id='s2'")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(s2_pub, "CircleB");

    // Existing non-empty publisher is NOT overwritten even when unlocked and new books are added.
    sqlx::query(
        "INSERT INTO book(id, series_id, library_id, name, path, number, file_last_modified)
         VALUES ('b_mode_c1', 's2', 'lib1', '[CircleC (C1)] C1', '/lib1/S2/[CircleC (C1)] C1.cbz', 5, ''),
                ('b_mode_c2', 's2', 'lib1', '[CircleC (C2)] C2', '/lib1/S2/[CircleC (C2)] C2.cbz', 6, ''),
                ('b_mode_c3', 's2', 'lib1', '[CircleC (C3)] C3', '/lib1/S2/[CircleC (C3)] C3.cbz', 7, '')",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    refresh_series(&mut tx, "s2", None).await.unwrap();
    let s2_pub_after: String =
        sqlx::query_scalar("SELECT publisher FROM series_metadata WHERE series_id='s2'")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(s2_pub_after, "CircleB");

    // 7. Switch off -> filename parsing skipped.
    sqlx::query("UPDATE library SET parse_filename_metadata=0 WHERE id='lib1'")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO book(id, series_id, library_id, name, path, number, file_last_modified)
         VALUES ('b_off', 's2', 'lib1', '[OffCircle (OffAuthor)] Off Book', '/lib1/S2/[OffCircle (OffAuthor)] Off Book.cbz', 8, '')",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    refresh_book(&mut tx, "b_off", None, None).await.unwrap();
    let off_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM book_author WHERE book_id='b_off'")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(off_count, 0);

    // 8. Reparse only fills empty unlocked fields when switch is ON.
    sqlx::query("UPDATE library SET parse_filename_metadata=1 WHERE id='lib1'")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO series(id, library_id, name, path, file_last_modified) VALUES ('s3', 'lib1', 'S3', '/lib1/S3', '');
         INSERT INTO book(id, series_id, library_id, name, path, number, file_last_modified)
             VALUES ('b_empty', 's3', 'lib1', '[ReparseCircle (ReparseAuthor)] Empty Book', '/lib1/S3/[ReparseCircle (ReparseAuthor)] Empty Book.cbz', 1, '');",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    reparse_library_filenames(&mut tx, "lib1").await.unwrap();
    let reparsed_off: Vec<String> =
        sqlx::query_scalar("SELECT name FROM book_author WHERE book_id='b_off'")
            .fetch_all(&mut *tx)
            .await
            .unwrap();
    assert_eq!(reparsed_off, vec!["OffAuthor"]);
    let reparsed_empty: Vec<String> =
        sqlx::query_scalar("SELECT name FROM book_author WHERE book_id='b_empty'")
            .fetch_all(&mut *tx)
            .await
            .unwrap();
    assert_eq!(reparsed_empty, vec!["ReparseAuthor"]);
    let s3_pub: String =
        sqlx::query_scalar("SELECT publisher FROM series_metadata WHERE series_id='s3'")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(s3_pub, "ReparseCircle");
    // b_ext must NOT have been overwritten by filename
    let ext_still: Vec<String> =
        sqlx::query_scalar("SELECT name FROM book_author WHERE book_id='b_ext'")
            .fetch_all(&mut *tx)
            .await
            .unwrap();
    assert_eq!(ext_still, vec!["ExtWinner"]);
}

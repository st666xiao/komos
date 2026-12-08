use komga_core::DatabaseConfig;
use komga_db::DbPools;
use komga_metadata::{
    Artwork, LocalArtworkProvider, refresh_book, refresh_book_number, refresh_series,
};
use sqlx::{SqliteConnection, SqlitePool};
use std::path::{Path, PathBuf};

const FULL: &[u8] = br#"<?xml version="1.0" encoding="UTF-8"?>
<ComicInfo xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
  <Title> The &amp; <![CDATA[Original]]> </Title>
  <Series>The Example</Series><Volume>2</Volume><Number>010</Number><Count>3</Count>
  <Summary>Summary text</Summary><Year>2022</Year><Month>9</Month>
  <Writer>W, W, X</Writer><Penciller>P</Penciller><Inker>I</Inker><Colorist>C</Colorist>
  <Letterer>L</Letterer><CoverArtist>Cover</CoverArtist><Editor>E</Editor><Translator>T</Translator>
  <Characters>Hero, Sidekick</Characters><Teams>Team</Teams><Locations>Place</Locations>
  <Publisher>Publisher</Publisher><Genre>Mystery, Action</Genre><Tags>First, FIRST, Second</Tags>
  <Web>https://example.test/a  https://example.org/b bad</Web><GTIN>0-306-40615-2</GTIN>
  <AlternateSeries>Reading</AlternateSeries><AlternateNumber>4</AlternateNumber>
  <StoryArc>Arc 1, Arc 2, Arc 3</StoryArc><StoryArcNumber>2,x,3</StoryArcNumber>
  <SeriesGroup>Collection, Extra</SeriesGroup><LanguageISO>fra-be</LanguageISO>
  <Manga>YesAndRightToLeft</Manga><AgeRating>Mature 17+</AgeRating>
  <Pages><Page Image="1" Type="FrontCover"/></Pages><FutureField>ignore</FutureField>
</ComicInfo>"#;

async fn seed(conn: &mut SqliteConnection) {
    sqlx::raw_sql(
        "INSERT INTO library(id, name, root) VALUES ('l', 'Library', '/fixture');
         INSERT INTO series(id, library_id, name, path, file_last_modified)
             VALUES ('s', 'l', 'The Folder', '/fixture', '');
         INSERT INTO book(id, series_id, library_id, name, path, number, file_last_modified)
             VALUES ('b', 's', 'l', 'Volume 2', '/fixture/a.cbz', 1, ''),
                    ('c', 's', 'l', 'Volume 3', '/fixture/b.cbz', 2, ''),
                    ('d', 's', 'l', 'Volume 4', '/fixture/c.cbz', 3, '');",
    )
    .execute(&mut *conn)
    .await
    .unwrap();
}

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

#[tokio::test]
async fn imports_comicinfo_fields_and_aggregates_series() {
    let dir = tempfile::tempdir().unwrap();
    let db = db(dir.path().join("test.sqlite")).await;
    let mut tx = db.begin().await.unwrap();
    seed(&mut tx).await;
    refresh_book(&mut tx, "b", Some(FULL), None).await.unwrap();
    refresh_book(
        &mut tx, "c",
        Some(br#"<ComicInfo><Title>Second</Title><Series>Other</Series><Count>5</Count><Manga>Yes</Manga>
                  <Number>EX</Number><Summary>Earlier in sort</Summary><Year>2020</Year>
                  <Writer>W,Y</Writer><Genre>Adventure</Genre><AgeRating>R18+</AgeRating></ComicInfo>"#), None)
    .await
    .unwrap();
    refresh_book(
        &mut tx,
        "d",
        Some(
            br#"<ComicInfo><Series>The Example</Series><Volume>2</Volume><Year>2023</Year>
                  <SeriesGroup>Collection</SeriesGroup><Manga>No</Manga></ComicInfo>"#,
        ),
        None,
    )
    .await
    .unwrap();
    refresh_series(&mut tx, "s", None).await.unwrap();

    let row: (String, String, String, f64, String, String) = sqlx::query_as(
        "SELECT title, summary, number, number_sort, release_date, isbn FROM book_metadata WHERE book_id='b'",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(
        row,
        (
            "The & Original".into(),
            "Summary text".into(),
            "010".into(),
            10.0,
            "2022-09-01".into(),
            "9780306406157".into()
        )
    );

    let series: (String, String, String, i64, i64, String, String) = sqlx::query_as(
        "SELECT title, title_sort, reading_direction, total_book_count, age_rating, language, publisher FROM series_metadata WHERE series_id='s'",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(
        series,
        (
            "The Example (2)".into(),
            "The Example (2)".into(),
            "RIGHT_TO_LEFT".into(),
            5,
            18,
            "fr-BE".into(),
            "Publisher".into()
        )
    );

    let authors: Vec<String> = sqlx::query_scalar(
        "SELECT role || ':' || name FROM book_author WHERE book_id='b' ORDER BY ord",
    )
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    assert_eq!(
        authors,
        [
            "writer:W",
            "writer:X",
            "penciller:P",
            "inker:I",
            "colorist:C",
            "letterer:L",
            "cover:Cover",
            "editor:E",
            "translator:T"
        ]
    );
    let entities: Vec<String> = sqlx::query_scalar(
        "SELECT kind || ':' || name FROM book_notable_entity WHERE book_id='b' ORDER BY ord",
    )
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    assert_eq!(
        entities,
        [
            "location:Place",
            "team:Team",
            "character:Hero",
            "character:Sidekick"
        ]
    );

    let links: Vec<String> = sqlx::query_scalar(
        "SELECT label || ':' || url FROM book_link WHERE book_id='b' ORDER BY ord",
    )
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    assert_eq!(
        links,
        [
            "example.test:https://example.test/a",
            "example.org:https://example.org/b"
        ]
    );
    let genres: Vec<String> =
        sqlx::query_scalar("SELECT genre FROM series_genre WHERE series_id='s' ORDER BY genre")
            .fetch_all(&mut *tx)
            .await
            .unwrap();
    assert_eq!(genres, ["action", "adventure", "mystery"]);

    let lists: Vec<(String, i64)> = sqlx::query_as(
        "SELECT name, position FROM readlist JOIN readlist_book ON readlist_id=id ORDER BY name",
    )
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    assert_eq!(
        lists,
        [
            ("Arc 1".into(), 2),
            ("Arc 3".into(), 3),
            ("Reading".into(), 4)
        ]
    );
    let collections: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM collection JOIN collection_series ON collection_id=id ORDER BY name",
    )
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    assert_eq!(collections, ["Collection", "Extra"]);

    let (summary, number, date, authors, entities, tags): (String, String, String, String, String, String) =
        sqlx::query_as("SELECT summary,summary_number,release_date,authors_json,notable_entities_json,tags_json FROM series_book_metadata_aggregation WHERE series_id='s'")
            .fetch_one(&mut *tx).await.unwrap();
    assert_eq!(
        (summary.as_str(), number.as_str(), date.as_str()),
        ("Earlier in sort", "EX", "2020-01-01")
    );
    assert_eq!(
        serde_json::from_str::<Vec<serde_json::Value>>(&authors)
            .unwrap()
            .len(),
        10
    );
    assert_eq!(
        serde_json::from_str::<Vec<serde_json::Value>>(&entities)
            .unwrap()
            .len(),
        4
    );
    assert_eq!(
        serde_json::from_str::<Vec<String>>(&tags).unwrap(),
        ["first", "second"]
    );
}

#[tokio::test]
async fn respects_locks_switches_and_missing_fields_and_reorders_from_cache() {
    let dir = tempfile::tempdir().unwrap();
    let db = db(dir.path().join("test.sqlite")).await;
    let mut tx = db.begin().await.unwrap();
    seed(&mut tx).await;
    refresh_book(&mut tx, "b", None, None).await.unwrap();
    refresh_series(&mut tx, "s", None).await.unwrap();
    sqlx::raw_sql(
        "UPDATE book_metadata SET title='Manual', title_lock=1, authors_lock=1 WHERE book_id='b';
         UPDATE series_metadata SET title_sort='Manual Sort', title_sort_lock=1, genres_lock=1 WHERE series_id='s';
         UPDATE library SET import_comicinfo_readlist=0, import_comicinfo_series_append_volume=0;
         UPDATE book SET number=8 WHERE id='b';",
    ).execute(&mut *tx).await.unwrap();
    refresh_book(&mut tx, "b", Some(FULL), None).await.unwrap();
    refresh_book_number(&mut tx, "b").await.unwrap();
    refresh_series(&mut tx, "s", None).await.unwrap();

    let (title, number, number_sort, count): (String, String, f64, i64) = sqlx::query_as(
        "SELECT title, number, number_sort, (SELECT COUNT(*) FROM book_author WHERE book_id='b')
         FROM book_metadata WHERE book_id='b'",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(
        (title.as_str(), number.as_str(), number_sort, count),
        ("Manual", "010", 10.0, 0)
    );

    let (title, sort, count, lists): (String,String,i64,i64) = sqlx::query_as(
        "SELECT title, title_sort, (SELECT COUNT(*) FROM series_genre), (SELECT COUNT(*) FROM readlist)
         FROM series_metadata WHERE series_id='s'",
    ).fetch_one(&mut *tx).await.unwrap();
    assert_eq!(
        (title.as_str(), sort.as_str(), count, lists),
        ("The Example", "Manual Sort", 0, 0)
    );

    sqlx::raw_sql(
        "UPDATE library SET import_comicinfo_book=0, import_comicinfo_series=0, import_comicinfo_collection=0;
         UPDATE book_metadata SET number_sort_lock=1 WHERE book_id='b';",
    ).execute(&mut *tx).await.unwrap();
    refresh_book(&mut tx, "b", Some(br#"<ComicInfo><Summary>Blocked</Summary><Series>Blocked</Series><SeriesGroup>Blocked</SeriesGroup></ComicInfo>"#), None).await.unwrap();
    refresh_book_number(&mut tx, "b").await.unwrap();
    refresh_series(&mut tx, "s", None).await.unwrap();

    let (summary, number, number_sort, added): (String, String, f64, i64) = sqlx::query_as(
        "SELECT summary, number, number_sort, (SELECT COUNT(*) FROM collection WHERE name='Blocked')
         FROM book_metadata WHERE book_id='b'",
    ).fetch_one(&mut *tx).await.unwrap();
    assert_eq!(
        (summary.as_str(), number.as_str(), number_sort, added),
        ("Summary text", "8", 10.0, 0)
    );

    sqlx::raw_sql("UPDATE library SET import_comicinfo_book=1, import_comicinfo_series=1; UPDATE book SET deleted_at='old' WHERE id!='b'; UPDATE series SET oneshot=1;")
        .execute(&mut *tx).await.unwrap();
    refresh_book(
        &mut tx,
        "b",
        Some(br#"<ComicInfo><Title>malformed</Title>"#),
        None,
    )
    .await
    .unwrap();
    refresh_series(&mut tx, "s", None).await.unwrap();
    let one: (String, String, String, i64) = sqlx::query_as(
        "SELECT title,status,summary,total_book_count FROM series_metadata WHERE series_id='s'",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(
        one,
        ("Manual".into(), "ENDED".into(), "Summary text".into(), 1)
    );
}

#[test]
fn artwork_names_follow_komga_and_selection_is_stable() {
    assert!(LocalArtworkProvider::is_series_candidate(Path::new(
        "/series/CoVeR.WEBP"
    )));
    assert!(LocalArtworkProvider::is_series_candidate(Path::new(
        "/series/poster.tbn"
    )));
    assert!(!LocalArtworkProvider::is_series_candidate(Path::new(
        "/series/my-cover.jpg"
    )));
    assert!(LocalArtworkProvider::is_book_candidate(
        Path::new("/series/A [1]-23.JPG"),
        "a [1]"
    ));
    assert!(!LocalArtworkProvider::is_book_candidate(
        Path::new("/series/A [1]-x.jpg"),
        "a [1]"
    ));
    let candidates = [
        Artwork {
            path: "/series/poster.jpg".into(),
            file_size: 32,
            media_type: "image/jpeg".into(),
            width: None,
            height: None,
        },
        Artwork {
            path: "/series/COVER.webp".into(),
            file_size: 48,
            media_type: "image/webp".into(),
            width: Some(1),
            height: Some(1),
        },
    ];
    assert_eq!(
        LocalArtworkProvider::series_cover(&candidates)
            .unwrap()
            .path,
        Path::new("/series/COVER.webp")
    );
}

use komga_core::DatabaseConfig;
use komga_db::DbPools;
use sqlx::Connection;
use sqlx::migrate::{Migrate, Migrator};
use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};

static MIGRATIONS: Migrator = sqlx::migrate!("./migrations");
const LEGACY_HASH: &str = "7a2c42f7fb5b1c5d0da768b5998c3812";

#[tokio::test]
async fn upgrades_an_m1_database_without_losing_pages_or_reader_state() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let path = directory.path().join("m1.sqlite");
    let mut old = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(&path)
            .create_if_missing(true)
            .foreign_keys(true),
    )
    .await
    .unwrap();

    let m1 = MIGRATIONS.iter().next().unwrap();
    assert_eq!(m1.version, 1);
    old.ensure_migrations_table().await.unwrap();
    old.apply(m1).await.unwrap();
    sqlx::raw_sql(
        "INSERT INTO library(id,name,root) VALUES ('library','Synthetic library','/fixture');
         INSERT INTO series(id,library_id,name,path,file_last_modified)
         VALUES ('series','library','Synthetic series','/fixture/series','2020-01-01T00:00:00.000Z');
         INSERT INTO book(id,series_id,library_id,name,path,file_last_modified)
         VALUES ('book','series','library','Synthetic book','/fixture/series/book.cbz','2020-01-01T00:00:00.000Z');
         INSERT INTO book_metadata(book_id,title) VALUES ('book','Synthetic book');
         INSERT INTO \"user\"(id,email,password_hash) VALUES ('reader','reader@example.invalid','fixture');
         INSERT INTO read_progress(book_id,user_id,page,completed,device_id)
         VALUES ('book','reader',2,1,'fixture-reader');
         INSERT INTO user_book_state(user_id,book_id,favorite,hidden,want)
         VALUES ('reader','book',1,0,1);
         INSERT INTO book_page(book_id,page_number,file_name,media_type)
         VALUES ('book',1,'001.png','image/png'),('book',2,'002.png','image/png');",
    )
    .execute(&mut old)
    .await
    .unwrap();
    sqlx::query("UPDATE book_page SET file_hash=? WHERE book_id='book' AND page_number=1")
        .bind(LEGACY_HASH)
        .execute(&mut old)
        .await
        .unwrap();

    // Prove this is still M1 before entering the application's upgrade path.
    assert!(
        sqlx::query("SELECT hash_version FROM book_page")
            .fetch_one(&mut old)
            .await
            .is_err()
    );
    assert!(
        sqlx::query("SELECT key FROM job")
            .fetch_all(&mut old)
            .await
            .is_err()
    );
    old.close().await.unwrap();

    let pools = DbPools::connect(&DatabaseConfig {
        path,
        ..Default::default()
    })
    .await
    .unwrap();
    let pages: Vec<(i64, String, String, Option<String>)> = sqlx::query_as(
        "SELECT page_number,file_name,file_hash,hash_version
         FROM book_page WHERE book_id='book' ORDER BY page_number",
    )
    .fetch_all(&pools.reader)
    .await
    .unwrap();
    assert_eq!(
        pages,
        [
            (
                1,
                "001.png".into(),
                LEGACY_HASH.into(),
                Some("komga-legacy".into())
            ),
            (2, "002.png".into(), String::new(), None),
        ]
    );
    let state: (i64, bool, String, bool, bool, bool) = sqlx::query_as(
        "SELECT p.page,p.completed,p.device_id,s.favorite,s.hidden,s.want
         FROM read_progress p JOIN user_book_state s
           ON p.book_id=s.book_id AND p.user_id=s.user_id
         WHERE p.book_id='book' AND p.user_id='reader'",
    )
    .fetch_one(&pools.reader)
    .await
    .unwrap();
    assert_eq!(state, (2, true, "fixture-reader".into(), true, false, true));
    // Rows from before 0035 get an estimate; later writes keep or clear it.
    let mut completed = Vec::new();
    for update in [
        "UPDATE read_progress SET page=2 WHERE book_id='book'",
        "UPDATE read_progress SET completed=1,read_at='2030-01-01T00:00:00Z' WHERE book_id='book'",
        "UPDATE read_progress SET completed=0 WHERE book_id='book'",
        "UPDATE read_progress SET completed=1,read_at='2031-01-01T00:00:00Z' WHERE book_id='book'",
    ] {
        sqlx::query(update).execute(&pools.writer).await.unwrap();
        let at: Option<String> =
            sqlx::query_scalar("SELECT completed_at FROM read_progress WHERE book_id='book'")
                .fetch_one(&pools.reader)
                .await
                .unwrap();
        completed.push(at);
    }
    assert!(completed[0].is_some());
    assert_eq!(completed[1], completed[0]);
    assert_eq!(completed[2], None);
    assert_eq!(completed[3].as_deref(), Some("2031-01-01T00:00:00.000Z"));
    let defaults: (String, i64, bool, Option<i64>, Option<Vec<u8>>) = sqlx::query_as(
        "SELECT l.archive_name_encoding,b.archive_revision,m.notable_entities_lock,
                p.archive_entry_index,p.archive_raw_name
         FROM book b JOIN library l ON l.id=b.library_id
           JOIN book_metadata m ON m.book_id=b.id JOIN book_page p ON p.book_id=b.id
         WHERE b.id='book' AND p.page_number=1",
    )
    .fetch_one(&pools.reader)
    .await
    .unwrap();
    assert_eq!(defaults, ("cp437".into(), 0, false, None, None));

    sqlx::query(
        "INSERT INTO job(key,kind,entity_id,priority)
         VALUES ('scan_library:library','scan_library','library',8)",
    )
    .execute(&pools.writer)
    .await
    .unwrap();
    let task: (bool, i64, i64, Option<String>, Option<i64>, bool) = sqlx::query_as(
        "SELECT deep,generation,attempts,owner,lease_until_ms,enqueued_at_ms > 0
         FROM job WHERE key='scan_library:library'",
    )
    .fetch_one(&pools.reader)
    .await
    .unwrap();
    assert_eq!(task, (false, 1, 0, None, None, true));
    pools.close().await;
}

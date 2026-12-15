use komga_core::{DatabaseConfig, HeavyWorkGate, TsidGenerator};
use komga_db::DbPools;
use komga_jobs::JobQueue;
use komga_scanner::Scanner;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

async fn open(path: &Path) -> DbPools {
    DbPools::connect(&DatabaseConfig {
        path: path.into(),
        ..Default::default()
    })
    .await
    .unwrap()
}

fn generate(dest: &Path) -> PathBuf {
    assert!(
        Command::new("python3")
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/generate.py"))
            .arg(dest)
            .status()
            .unwrap()
            .success()
    );
    let root = dest.join("root");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(
            root.join("Series_Locked"),
            fs::Permissions::from_mode(0o700),
        )
        .unwrap();
    }
    root
}

async fn library(pools: &DbPools, id: &str, root: &Path) {
    sqlx::query("INSERT INTO library(id,name,root,hash_pages) VALUES (?1,?1,?2,1)")
        .bind(id)
        .bind(root.to_str().unwrap())
        .execute(&pools.writer)
        .await
        .unwrap();
}

async fn scan(pools: &DbPools, id: &str, deep: bool) {
    let queue = JobQueue::new(pools.clone());
    let scanner = Scanner::new(
        pools.clone(),
        Arc::new(TsidGenerator::default()),
        2,
        HeavyWorkGate::new(2),
    );
    queue.request_scan(id, deep).await.unwrap();
    while queue
        .run_once(|claim| scanner.execute(claim))
        .await
        .unwrap()
    {}
}

async fn sole_book(pools: &DbPools) -> (String, String, i64) {
    sqlx::query_as("SELECT id, series_id, archive_revision FROM book WHERE deleted_at IS NULL")
        .fetch_one(&pools.reader)
        .await
        .unwrap()
}

#[tokio::test]
async fn rename_and_target_first_cross_library_move_keep_reading_state() {
    cross_library_move_keeps_reading_state(false, false).await;
}

#[tokio::test]
async fn source_first_cross_library_move_keeps_reading_state_with_automatic_trash() {
    cross_library_move_keeps_reading_state(true, true).await;
}

async fn cross_library_move_keeps_reading_state(source_first: bool, auto_empty: bool) {
    let dest = tempfile::tempdir().unwrap();
    let fixture = generate(&dest.path().join("fixture"));
    let root_a = dest.path().join("root-a");
    let root_b = dest.path().join("root-b");
    fs::create_dir_all(root_a.join("Series")).unwrap();
    fs::create_dir(&root_b).unwrap();
    let source = root_a.join("Series/issue.cbz");
    let sample = fixture.join("Series_Complete/Complete.cbz");
    fs::copy(sample, &source).unwrap();
    let pools = open(&dest.path().join("m2a.sqlite")).await;
    library(&pools, "a", &root_a).await;
    library(&pools, "b", &root_b).await;
    if auto_empty {
        enable_automatic_trash(&pools, "a").await;
    }
    scan(&pools, "a", false).await;
    let (book, series, revision) = sole_book(&pools).await;
    assert!(revision > 0);
    sqlx::query("INSERT INTO \"user\"(id,email,password_hash) VALUES ('u','fixture@example.invalid','test')")
        .execute(&pools.writer).await.unwrap();
    sqlx::query("INSERT INTO read_progress(user_id,book_id,page,completed) VALUES ('u',?1,2,1)")
        .bind(&book)
        .execute(&pools.writer)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO user_book_state(user_id,book_id,favorite,hidden,want) VALUES ('u',?1,1,1,1)",
    )
    .bind(&book)
    .execute(&pools.writer)
    .await
    .unwrap();
    sqlx::query("INSERT INTO user_series_state(user_id,series_id,hidden,want) VALUES ('u',?1,1,1)")
        .bind(&series)
        .execute(&pools.writer)
        .await
        .unwrap();

    fs::rename(source, root_a.join("Series/renamed.cbz")).unwrap();
    scan(&pools, "a", false).await;
    assert_eq!(
        sole_book(&pools).await,
        (book.clone(), series.clone(), revision)
    );

    fs::rename(root_a.join("Series"), root_b.join("Moved")).unwrap();
    let order = if source_first { ["a", "b"] } else { ["b", "a"] };
    for id in order {
        scan(&pools, id, false).await;
    }
    let (moved_book, moved_series, _) = sole_book(&pools).await;
    assert_eq!((moved_book, moved_series), (book.clone(), series.clone()));
    let state: (i64, i64, i64, i64, i64, i64, i64) = sqlx::query_as(
        "SELECT p.page,p.completed,b.favorite,b.hidden,b.want,s.hidden,s.want FROM read_progress p
        JOIN user_book_state b ON b.book_id=p.book_id AND b.user_id=p.user_id
        JOIN user_series_state s ON s.series_id=?2 AND s.user_id=p.user_id WHERE p.book_id=?1",
    )
    .bind(&book)
    .bind(&series)
    .fetch_one(&pools.reader)
    .await
    .unwrap();
    assert_eq!(state, (2, 1, 1, 1, 1, 1, 1));
}

async fn enable_automatic_trash(pools: &DbPools, id: &str) {
    sqlx::query("UPDATE library SET empty_trash_after_scan=1 WHERE id=?")
        .bind(id)
        .execute(&pools.writer)
        .await
        .unwrap();
}

async fn book_in_trash(pools: &DbPools, id: &str) -> Option<bool> {
    sqlx::query_scalar("SELECT deleted_at IS NOT NULL FROM book WHERE id=?")
        .bind(id)
        .fetch_optional(&pools.reader)
        .await
        .unwrap()
}

#[cfg(unix)]
#[tokio::test]
async fn temporarily_unavailable_directory_link_does_not_empty_trash() {
    use std::os::unix::fs::symlink;

    let dest = tempfile::tempdir().unwrap();
    let root = dest.path().join("root");
    let target = dest.path().join("linked-series");
    let offline = dest.path().join("offline");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&target).unwrap();
    fs::write(target.join("issue.cbz"), b"fictional broken archive").unwrap();
    symlink(&target, root.join("Series")).unwrap();
    let pools = open(&dest.path().join("m2a.sqlite")).await;
    library(&pools, "lib", &root).await;
    enable_automatic_trash(&pools, "lib").await;
    scan(&pools, "lib", false).await;
    let identity = sole_book(&pools).await;

    fs::rename(&target, &offline).unwrap();
    scan(&pools, "lib", false).await;
    assert_eq!(book_in_trash(&pools, &identity.0).await, Some(false));

    fs::rename(&offline, &target).unwrap();
    scan(&pools, "lib", false).await;
    assert_eq!(sole_book(&pools).await, identity);

    fs::remove_file(root.join("Series")).unwrap();
    scan(&pools, "lib", false).await;
    assert_eq!(book_in_trash(&pools, &identity.0).await, None);
}

#[tokio::test]
async fn whole_series_move_keeps_the_ids_of_distinguishable_duplicate_books() {
    let dest = tempfile::tempdir().unwrap();
    let root = dest.path().join("root");
    let source = root.join("Series");
    let target = root.join("Moved");
    fs::create_dir_all(&source).unwrap();
    let sample = source.join("issue2.cbz");
    fs::write(&sample, b"fictional broken archive").unwrap();
    fs::copy(&sample, source.join("issue10.cbz")).unwrap();
    let pools = open(&dest.path().join("m2a.sqlite")).await;
    library(&pools, "lib", &root).await;
    scan(&pools, "lib", false).await;

    let original: Vec<(String, String)> =
        sqlx::query_as("SELECT id,series_id FROM book WHERE deleted_at IS NULL ORDER BY number")
            .fetch_all(&pools.reader)
            .await
            .unwrap();
    assert_eq!(original.len(), 2);
    sqlx::query(
        "INSERT INTO user(id,email,password_hash) VALUES ('u','duplicates@example.invalid','test')",
    )
    .execute(&pools.writer)
    .await
    .unwrap();
    sqlx::query("INSERT INTO user_book_state(user_id,book_id,favorite) VALUES ('u',?,1)")
        .bind(&original[0].0)
        .execute(&pools.writer)
        .await
        .unwrap();

    fs::rename(source, &target).unwrap();
    fs::rename(target.join("issue10.cbz"), target.join("issue1.cbz")).unwrap();
    scan(&pools, "lib", false).await;
    let moved: Vec<(String, String, String, bool)> = sqlx::query_as(
        "SELECT b.name,b.id,b.series_id,COALESCE(s.favorite,0) FROM book b
         LEFT JOIN user_book_state s ON s.book_id=b.id AND s.user_id='u'
         WHERE b.deleted_at IS NULL ORDER BY b.number",
    )
    .fetch_all(&pools.reader)
    .await
    .unwrap();
    assert_eq!(
        moved,
        vec![
            (
                "issue1".into(),
                original[1].0.clone(),
                original[1].1.clone(),
                false
            ),
            (
                "issue2".into(),
                original[0].0.clone(),
                original[0].1.clone(),
                true
            ),
        ]
    );

    let second_target = root.join("Moved again");
    fs::rename(target, &second_target).unwrap();
    fs::rename(
        second_target.join("issue1.cbz"),
        second_target.join("new1.cbz"),
    )
    .unwrap();
    fs::rename(
        second_target.join("issue2.cbz"),
        second_target.join("new2.cbz"),
    )
    .unwrap();
    scan(&pools, "lib", false).await;
    for (book_id, _) in &original {
        assert_eq!(book_in_trash(&pools, book_id).await, Some(true));
    }
    let series_book_count: i64 =
        sqlx::query_scalar("SELECT book_count FROM series WHERE id=? AND deleted_at IS NULL")
            .bind(&original[0].1)
            .fetch_one(&pools.reader)
            .await
            .unwrap();
    assert_eq!(series_book_count, 2);
}

#[tokio::test]
async fn protected_trash_waits_for_its_own_verified_scan_after_another_library_finishes() {
    let dest = tempfile::tempdir().unwrap();
    let nas = dest.path().join("nas");
    let other = dest.path().join("other");
    let marker = nas.join(".komos-library");
    let path = nas.join("issue.cbz");
    let contents = b"fictional broken archive";
    fs::create_dir(&nas).unwrap();
    fs::create_dir(&other).unwrap();
    fs::write(&marker, b"").unwrap();
    fs::write(&path, contents).unwrap();
    let db = dest.path().join("scan.sqlite");
    let pools = open(&db).await;
    library(&pools, "nas", &nas).await;
    library(&pools, "other", &other).await;
    enable_automatic_trash(&pools, "nas").await;
    sqlx::query("UPDATE library SET scan_require_marker=1 WHERE id='nas'")
        .execute(&pools.writer)
        .await
        .unwrap();
    scan(&pools, "nas", false).await;
    let (book, series, _) = sole_book(&pools).await;
    sqlx::query(
        "INSERT INTO \"user\"(id,email,password_hash) VALUES ('u','reader@example.invalid','test')",
    )
    .execute(&pools.writer)
    .await
    .unwrap();
    sqlx::query("INSERT INTO read_progress(user_id,book_id,page) VALUES ('u',?,7)")
        .bind(&book)
        .execute(&pools.writer)
        .await
        .unwrap();
    sqlx::query("INSERT INTO user_book_state(user_id,book_id,favorite) VALUES ('u',?,1)")
        .bind(&book)
        .execute(&pools.writer)
        .await
        .unwrap();

    // The book is in trash, waiting for a possible cross-library move.
    fs::remove_file(&path).unwrap();
    scan(&pools, "nas", false).await;
    assert_eq!(book_in_trash(&pools, &book).await, Some(true));
    // An empty series can also be waiting in trash, with no book left to protect it.
    sqlx::query(
        "INSERT INTO series(id,library_id,name,path,file_last_modified,deleted_at)
         VALUES ('empty','nas','empty','empty','old','old')",
    )
    .execute(&pools.writer)
    .await
    .unwrap();
    pools.close().await;
    fs::remove_file(&marker).unwrap();
    let pools = open(&db).await;
    // No NAS scan has yet noticed the outage. The last stored status is still success.
    scan(&pools, "other", false).await;
    assert_eq!(book_in_trash(&pools, &book).await, Some(true));
    let empty_series = "SELECT EXISTS(SELECT 1 FROM series WHERE id='empty')";
    assert!(
        sqlx::query_scalar::<_, bool>(empty_series)
            .fetch_one(&pools.reader)
            .await
            .unwrap()
    );
    scan(&pools, "nas", true).await;
    assert_eq!(book_in_trash(&pools, &book).await, Some(true));

    fs::write(&path, contents).unwrap();
    fs::write(&marker, b"").unwrap();
    scan(&pools, "nas", false).await;
    assert!(
        !sqlx::query_scalar::<_, bool>(empty_series)
            .fetch_one(&pools.reader)
            .await
            .unwrap()
    );
    let restored: (String, String, i64, bool) = sqlx::query_as(
        "SELECT b.id,b.series_id,p.page,s.favorite FROM book b
         JOIN read_progress p ON p.book_id=b.id AND p.user_id='u'
         JOIN user_book_state s ON s.book_id=b.id AND s.user_id='u'
         WHERE b.library_id='nas' AND b.deleted_at IS NULL",
    )
    .fetch_one(&pools.reader)
    .await
    .unwrap();
    assert_eq!(restored, (book.clone(), series, 7, true));

    // A genuine removal is still cleaned up once both libraries have reconciled.
    fs::remove_file(&path).unwrap();
    scan(&pools, "nas", false).await;
    scan(&pools, "other", false).await;
    assert_eq!(book_in_trash(&pools, &book).await, Some(true));
    scan(&pools, "nas", false).await;
    assert_eq!(book_in_trash(&pools, &book).await, None);
}

#[tokio::test]
async fn automatic_trash_waits_for_an_available_destination_then_removes_unclaimed_books() {
    let dest = tempfile::tempdir().unwrap();
    let root_a = dest.path().join("root-a");
    let root_b = dest.path().join("root-b");
    fs::create_dir(&root_a).unwrap();
    fs::create_dir(&root_b).unwrap();
    fs::write(root_a.join("issue.cbz"), b"fictional broken archive").unwrap();
    let pools = open(&dest.path().join("m2a.sqlite")).await;
    library(&pools, "a", &root_a).await;
    library(&pools, "b", &root_b).await;
    enable_automatic_trash(&pools, "a").await;
    scan(&pools, "a", false).await;
    scan(&pools, "b", false).await;
    let (book, series, _) = sole_book(&pools).await;

    fs::remove_dir(&root_b).unwrap();
    fs::remove_file(root_a.join("issue.cbz")).unwrap();
    scan(&pools, "a", false).await;
    scan(&pools, "b", false).await;
    scan(&pools, "a", false).await;
    assert_eq!(book_in_trash(&pools, &book).await, Some(true));

    let db_path = dest.path().join("m2a.sqlite");
    pools.close().await;
    let pools = open(&db_path).await;
    fs::create_dir(&root_b).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let link = root_b.join("Unverified");
        symlink(dest.path().join("missing"), &link).unwrap();
        scan(&pools, "b", false).await;
        assert_eq!(book_in_trash(&pools, &book).await, Some(true));
        fs::remove_file(link).unwrap();
    }
    scan(&pools, "b", false).await;
    assert_eq!(book_in_trash(&pools, &book).await, None);
    let series_exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM series WHERE id=?)")
        .bind(series)
        .fetch_one(&pools.reader)
        .await
        .unwrap();
    assert!(!series_exists);
}

#[cfg(unix)]
#[tokio::test]
async fn automatic_trash_waits_while_the_source_scan_is_incomplete() {
    use std::os::unix::fs::symlink;

    let dest = tempfile::tempdir().unwrap();
    let root_a = dest.path().join("root-a");
    let root_b = dest.path().join("root-b");
    fs::create_dir(&root_a).unwrap();
    fs::create_dir(&root_b).unwrap();
    let path = root_a.join("issue.cbz");
    fs::write(&path, b"fictional broken archive").unwrap();
    let pools = open(&dest.path().join("m2a.sqlite")).await;
    library(&pools, "a", &root_a).await;
    library(&pools, "b", &root_b).await;
    enable_automatic_trash(&pools, "a").await;
    scan(&pools, "a", false).await;
    let (book, _, _) = sole_book(&pools).await;

    fs::remove_file(path).unwrap();
    scan(&pools, "a", false).await;
    let link = root_a.join("Unverified");
    symlink(dest.path().join("missing"), &link).unwrap();
    scan(&pools, "a", false).await;
    scan(&pools, "b", false).await;
    assert_eq!(book_in_trash(&pools, &book).await, Some(true));

    fs::remove_file(link).unwrap();
    scan(&pools, "a", false).await;
    assert_eq!(book_in_trash(&pools, &book).await, None);
}

#[tokio::test]
async fn inaccessible_root_preserves_ids_and_trash_only_removes_missing_books() {
    let dest = tempfile::tempdir().unwrap();
    let root = dest.path().join("root");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("one.cbz"), b"fictional broken archive").unwrap();
    let pools = open(&dest.path().join("m2a.sqlite")).await;
    library(&pools, "lib", &root).await;
    scan(&pools, "lib", false).await;
    let (book, _, _) = sole_book(&pools).await;

    fs::rename(&root, dest.path().join("offline")).unwrap();
    scan(&pools, "lib", false).await;
    let unavailable: Option<String> =
        sqlx::query_scalar("SELECT unavailable_at FROM library WHERE id='lib'")
            .fetch_one(&pools.reader)
            .await
            .unwrap();
    assert!(unavailable.is_some());
    assert_eq!(sole_book(&pools).await.0, book);

    fs::create_dir(&root).unwrap();
    scan(&pools, "lib", false).await;
    let deleted: Option<String> = sqlx::query_scalar("SELECT deleted_at FROM book WHERE id=?1")
        .bind(&book)
        .fetch_one(&pools.reader)
        .await
        .unwrap();
    assert!(deleted.is_some());

    let scanner = Scanner::new(
        pools.clone(),
        Arc::new(TsidGenerator::default()),
        1,
        HeavyWorkGate::new(1),
    );
    let queue = JobQueue::new(pools.clone());
    queue
        .enqueue(
            &komga_jobs::Task::EmptyTrash {
                library_id: "lib".into(),
            },
            0,
        )
        .await
        .unwrap();
    while queue
        .run_once(|claim| scanner.execute(claim))
        .await
        .unwrap()
    {}
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM book")
            .fetch_one(&pools.reader)
            .await
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn missing_nas_marker_preserves_identity_and_progress_until_the_mount_returns() {
    let dest = tempfile::tempdir().unwrap();
    let fixture = generate(&dest.path().join("fixture"));
    let source = dest.path().join("nas");
    let target = dest.path().join("local");
    let offline = dest.path().join("offline");
    fs::create_dir(&source).unwrap();
    fs::create_dir(&target).unwrap();
    fs::write(source.join(".komos-library"), b"").unwrap();
    fs::copy(
        fixture.join("Series_Complete/Complete.cbz"),
        source.join("issue.cbz"),
    )
    .unwrap();
    let pools = open(&dest.path().join("scan.sqlite")).await;
    library(&pools, "nas", &source).await;
    library(&pools, "local", &target).await;
    enable_automatic_trash(&pools, "nas").await;
    sqlx::query("UPDATE library SET scan_require_marker=1 WHERE id='nas'")
        .execute(&pools.writer)
        .await
        .unwrap();
    scan(&pools, "nas", false).await;
    let (book, series, revision) = sole_book(&pools).await;
    sqlx::query("INSERT INTO \"user\"(id,email,password_hash) VALUES ('u','fixture@example.invalid','test')")
        .execute(&pools.writer).await.unwrap();
    sqlx::query("INSERT INTO read_progress(user_id,book_id,page) VALUES ('u',?,2)")
        .bind(&book)
        .execute(&pools.writer)
        .await
        .unwrap();

    fs::rename(&source, &offline).unwrap();
    fs::create_dir(&source).unwrap();
    fs::copy(offline.join("issue.cbz"), target.join("copy.cbz")).unwrap();
    // Scanning a duplicate before detecting the outage must also leave the original ID in place.
    scan(&pools, "local", false).await;
    scan(&pools, "nas", false).await;
    scan(&pools, "local", false).await;
    let unavailable: bool =
        sqlx::query_scalar("SELECT unavailable_at IS NOT NULL FROM library WHERE id='nas'")
            .fetch_one(&pools.reader)
            .await
            .unwrap();
    assert!(unavailable);

    fs::remove_dir(&source).unwrap();
    fs::rename(&offline, &source).unwrap();
    scan(&pools, "nas", false).await;
    let restored: (String, String, i64, bool, i64) = sqlx::query_as(
        "SELECT b.id,b.series_id,b.archive_revision,l.unavailable_at IS NULL,p.page
         FROM book b JOIN library l ON l.id=b.library_id
         JOIN read_progress p ON p.book_id=b.id AND p.user_id='u'
         WHERE b.library_id='nas' AND b.deleted_at IS NULL",
    )
    .fetch_one(&pools.reader)
    .await
    .unwrap();
    assert_eq!(restored, (book, series, revision, true, 2));
}

#[tokio::test]
async fn cover_selection_uses_metadata_order_and_read_progress() {
    use komga_scanner::CoverSource;
    let dest = tempfile::tempdir().unwrap();
    let root = dest.path().join("root");
    fs::create_dir(&root).unwrap();
    let fixture = generate(&dest.path().join("fixture"));
    let image_book = fixture.join("Series_Complete/Complete.cbz");
    fs::copy(&image_book, root.join("issue10.cbz")).unwrap();
    fs::copy(&image_book, root.join("issue2.cbz")).unwrap();
    let pools = open(&dest.path().join("m2a.sqlite")).await;
    library(&pools, "lib", &root).await;
    scan(&pools, "lib", false).await;
    let scanner = Scanner::new(
        pools.clone(),
        Arc::new(TsidGenerator::default()),
        1,
        HeavyWorkGate::new(1),
    );
    let (series_id,): (String,) = sqlx::query_as("SELECT id FROM series")
        .fetch_one(&pools.reader)
        .await
        .unwrap();
    let (first, last): (String, String) =
        sqlx::query_as("SELECT min(id),max(id) FROM book WHERE series_id=?")
            .bind(&series_id)
            .fetch_one(&pools.reader)
            .await
            .unwrap();
    // Explicit ComicInfo Number ties here. Distinct metadata numbers determine order.
    sqlx::query("UPDATE book_metadata SET number_sort=CASE book_id WHEN ?1 THEN 4 ELSE 6 END")
        .bind(&last)
        .execute(&pools.writer)
        .await
        .unwrap();
    assert_eq!(
        scanner.series_cover(&series_id, None).await.unwrap(),
        Some(CoverSource::Page {
            book_id: last.clone(),
            page_number: 1
        })
    );
    sqlx::query(
        "INSERT INTO \"user\"(id,email,password_hash) VALUES ('u','cover@example.invalid','test')",
    )
    .execute(&pools.writer)
    .await
    .unwrap();
    sqlx::query("INSERT INTO read_progress(user_id,book_id,page,completed) VALUES ('u',?1,1,1)")
        .bind(&last)
        .execute(&pools.writer)
        .await
        .unwrap();
    sqlx::query("UPDATE library SET series_cover='FIRST_UNREAD_OR_LAST'")
        .execute(&pools.writer)
        .await
        .unwrap();
    assert_eq!(
        scanner.series_cover(&series_id, Some("u")).await.unwrap(),
        Some(CoverSource::Page {
            book_id: first,
            page_number: 1
        })
    );
}

#[tokio::test]
async fn ambiguous_copies_do_not_take_the_id_of_a_moved_book() {
    let dest = tempfile::tempdir().unwrap();
    let root = dest.path().join("root");
    fs::create_dir_all(root.join("Old")).unwrap();
    fs::write(root.join("Old/issue.cbz"), b"fictional broken archive").unwrap();
    let pools = open(&dest.path().join("m2a.sqlite")).await;
    library(&pools, "lib", &root).await;
    scan(&pools, "lib", false).await;
    let (book, series, _) = sole_book(&pools).await;

    fs::rename(root.join("Old"), root.join("NewA")).unwrap();
    fs::create_dir(root.join("NewB")).unwrap();
    fs::copy(root.join("NewA/issue.cbz"), root.join("NewB/issue.cbz")).unwrap();
    scan(&pools, "lib", false).await;
    let (deleted_book, deleted_series, live_books): (bool, bool, i64) = sqlx::query_as(
        "SELECT (SELECT deleted_at IS NOT NULL FROM book WHERE id=?1),
                (SELECT deleted_at IS NOT NULL FROM series WHERE id=?2),
                (SELECT count(*) FROM book WHERE deleted_at IS NULL)",
    )
    .bind(&book)
    .bind(&series)
    .fetch_one(&pools.reader)
    .await
    .unwrap();
    assert_eq!((deleted_book, deleted_series, live_books), (true, true, 2));
}

#[tokio::test]
async fn deep_scan_keeps_ready_pages_until_forced_analysis_commits() {
    let dest = tempfile::tempdir().unwrap();
    let fixtures = generate(&dest.path().join("fixture"));
    let root = dest.path().join("root");
    fs::create_dir(&root).unwrap();
    let path = root.join("issue.cbz");
    fs::copy(fixtures.join("Series_Complete/Complete.cbz"), &path).unwrap();
    let pools = open(&dest.path().join("m2a.sqlite")).await;
    library(&pools, "lib", &root).await;
    scan(&pools, "lib", false).await;
    let (id, _, revision) = sole_book(&pools).await;
    let read_page = || async {
        sqlx::query_as::<_, (String, String, i64)>(
            "SELECT m.status,p.file_name,b.archive_revision FROM book b
             JOIN media m ON m.book_id=b.id
             JOIN book_page p ON p.book_id=b.id AND p.page_number=1 WHERE b.id=?",
        )
        .bind(&id)
        .fetch_one(&pools.reader)
        .await
        .unwrap()
    };
    let before = read_page().await;
    assert_eq!(before.0, "READY");
    let queue = JobQueue::new(pools.clone());
    let scanner = Scanner::new(
        pools.clone(),
        Arc::new(TsidGenerator::default()),
        1,
        HeavyWorkGate::new(1),
    );
    queue.request_scan("lib", true).await.unwrap();
    assert!(
        queue
            .run_once(|claim| scanner.execute(claim))
            .await
            .unwrap()
    );
    assert_eq!(read_page().await, before);
    let force: bool =
        sqlx::query_scalar("SELECT deep FROM job WHERE kind='analyze_book' AND entity_id=?")
            .bind(&id)
            .fetch_one(&pools.reader)
            .await
            .unwrap();
    assert!(force);
    while queue
        .run_once(|claim| scanner.execute(claim))
        .await
        .unwrap()
    {}
    let after = read_page().await;
    assert_eq!(after, ("READY".to_owned(), before.1, revision + 1));

    // Seed a matching fingerprint with a previously readable index, then make
    // the inspection return a non-READY result for that same scanned version.
    fs::write(&path, b"not an archive").unwrap();
    let metadata = fs::metadata(&path).unwrap();
    let modified = komga_scanner::stamp(komga_scanner::tree::updated_time(&metadata).unwrap());
    let fingerprint = komga_archive::fingerprint_file(&path).unwrap();
    sqlx::query(
        "UPDATE book SET file_size=?,file_last_modified=?,file_fingerprint=?,
                 file_fingerprint_version=? WHERE id=?",
    )
    .bind(metadata.len() as i64)
    .bind(modified)
    .bind(fingerprint.digest)
    .bind(fingerprint.version)
    .bind(&id)
    .execute(&pools.writer)
    .await
    .unwrap();
    queue.request_scan("lib", true).await.unwrap();
    while queue
        .run_once(|claim| scanner.execute(claim))
        .await
        .unwrap()
    {}
    assert_eq!(read_page().await, after);
}

#[tokio::test]
async fn touch_reuses_media_and_deep_scan_detects_same_size_and_time_replacement() {
    use std::fs::{File, FileTimes};
    use std::time::{Duration, SystemTime};
    let dest = tempfile::tempdir().unwrap();
    let root = dest.path().join("root");
    fs::create_dir(&root).unwrap();
    let path = root.join("issue.cbz");
    fs::write(&path, b"aaaa").unwrap();
    let pools = open(&dest.path().join("m2a.sqlite")).await;
    library(&pools, "lib", &root).await;
    scan(&pools, "lib", false).await;
    let (id, series, revision) = sole_book(&pools).await;

    let mtime = SystemTime::now() + Duration::from_secs(2);
    File::open(&path)
        .unwrap()
        .set_times(FileTimes::new().set_modified(mtime))
        .unwrap();
    scan(&pools, "lib", false).await;
    assert_eq!(
        sole_book(&pools).await,
        (id.clone(), series.clone(), revision)
    );
    fs::write(&path, b"bbbb").unwrap();
    File::open(&path)
        .unwrap()
        .set_times(FileTimes::new().set_modified(mtime))
        .unwrap();
    scan(&pools, "lib", false).await;
    assert_eq!(
        sole_book(&pools).await,
        (id.clone(), series.clone(), revision)
    );
    scan(&pools, "lib", true).await;
    assert_eq!(sole_book(&pools).await, (id.clone(), series, revision + 1));
    let hash: String = sqlx::query_scalar("SELECT file_hash FROM book WHERE id=?")
        .bind(&id)
        .fetch_one(&pools.reader)
        .await
        .unwrap();
    assert_eq!(hash, komga_archive::hash_file(&path).unwrap());
}

#[tokio::test]
async fn imports_epub_and_mylar_during_background_scan() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path().join("library");
    let series = root.join("Series");
    assert!(
        Command::new("python3")
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/gen_epub.py"))
            .arg(&series)
            .arg("--metadata")
            .status()
            .unwrap()
            .success()
    );
    let pools = open(&scratch.path().join("db.sqlite")).await;
    library(&pools, "metadata", &root).await;
    sqlx::query(
        "UPDATE library SET scan_epub=1, import_epub_book=1, import_epub_series=1,
         import_mylar_series=1 WHERE id='metadata'",
    )
    .execute(&pools.writer)
    .await
    .unwrap();
    let sidecar = series.join("series.json");
    fs::write(&sidecar, br#"{"metadata":{"type":"comic","publisher":"Sidecar Press","name":"Sidecar Title","cid":"123","year":2024,"volume":2,"booktype":"Print","comic_image":"fixture.png","total_issues":10,"publication_run":"2024","status":"Continuing"}}"#).unwrap();
    scan(&pools, "metadata", true).await;

    let (title, isbn): (String, String) = sqlx::query_as(
        "SELECT m.title, m.isbn FROM book_metadata m JOIN book b ON b.id=m.book_id WHERE b.name='Nav'",
    )
    .fetch_one(&pools.reader)
    .await
    .unwrap();
    assert_eq!(title, "Zephyrlantern Nav");
    assert_eq!(isbn, "9780306406157");

    let metadata: (String, String, String, String, i32) = sqlx::query_as(
        "SELECT title, publisher, language, status, total_book_count FROM series_metadata",
    )
    .fetch_one(&pools.reader)
    .await
    .unwrap();
    assert_eq!(
        metadata,
        (
            "Sidecar Title (2024)".into(),
            "Sidecar Press".into(),
            "en-US".into(),
            "ONGOING".into(),
            10
        )
    );
}

#[tokio::test]
async fn koreader_hash_backfills_and_changes_with_file() {
    let dest = tempfile::tempdir().unwrap();
    let fixture = generate(&dest.path().join("fixture"));
    let root = dest.path().join("shelf");
    fs::create_dir_all(root.join("Series")).unwrap();
    let file = root.join("Series/issue.cbz");
    fs::copy(fixture.join("Series_Complete/Complete.cbz"), &file).unwrap();
    let pools = open(&dest.path().join("catalog.sqlite")).await;
    library(&pools, "l", &root).await;
    let digest = || {
        sqlx::query_scalar::<_, String>(
            "SELECT file_hash_koreader FROM book WHERE deleted_at IS NULL",
        )
        .fetch_one(&pools.reader)
    };
    scan(&pools, "l", false).await;
    assert_eq!(digest().await.unwrap(), "");
    sqlx::query("UPDATE library SET hash_koreader=1 WHERE id='l'")
        .execute(&pools.writer)
        .await
        .unwrap();
    scan(&pools, "l", false).await;
    let expected = |path: &Path| {
        let result = Command::new("python3")
            .args(["-c", "import hashlib,sys; f=open(sys.argv[1],'rb'); h=hashlib.md5(); [(f.seek(offset), h.update(f.read(1024))) for offset in [0]+[1024 << (2*i) for i in range(11)]]; print(h.hexdigest())"])
            .arg(path)
            .output()
            .unwrap();
        assert!(result.status.success());
        String::from_utf8(result.stdout).unwrap().trim().to_owned()
    };
    let first = expected(&file);
    assert_eq!(digest().await.unwrap(), first);
    let mut replacement = fs::read(&file).unwrap();
    replacement.resize(replacement.len().max(2048) + 1, 0);
    replacement[1024] ^= 1;
    fs::write(&file, replacement).unwrap();
    scan(&pools, "l", false).await;
    assert_ne!(expected(&file), first);
    assert_eq!(digest().await.unwrap(), expected(&file));
}

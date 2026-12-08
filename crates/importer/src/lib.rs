//! Transactional import from an offline Komga 1.26.3 SQLite snapshot.
use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, SecondsFormat, Utc};
use komga_archive::FileFingerprint;
use komga_core::DatabaseConfig;
use komga_db::{DbPools, custom_thumbnail::PendingThumbnail};
use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{Connection, QueryBuilder, Sqlite, SqliteConnection};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

mod thumbnails;
use url::Url;

pub const DEFAULT_SOURCE_TZ: &str = "UTC";

pub struct ImportOptions {
    pub source: PathBuf,
    pub target: PathBuf,
    pub data_dir: PathBuf,
    pub path_rewrite: Option<(PathBuf, PathBuf)>,
    pub owner_id: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ImportReport {
    pub already_imported: bool,
    pub counts: BTreeMap<String, i64>,
    pub adjusted_progress: i64,
    pub invalid_pins_skipped: i64,
}

pub async fn import(options: ImportOptions) -> Result<ImportReport> {
    let (source, digest) = check_files(&options)?;
    check_existing_destination(&options.target).await?;
    let mut uri =
        Url::from_file_path(&source).map_err(|_| anyhow::anyhow!("invalid snapshot path"))?;
    uri.query_pairs_mut()
        .append_pair("mode", "ro")
        .append_pair("immutable", "1");
    let source_identity = format!("{digest}:{:?}:{:?}", options.path_rewrite, options.owner_id);
    let pools = DbPools::connect(&DatabaseConfig {
        path: options.target.clone(),
        ..Default::default()
    })
    .await?;
    let mut thumbnail_files: Vec<PendingThumbnail> = Vec::new();
    let result = async {
        let mut conn = pools.writer.acquire().await?;
        sqlx::query("ATTACH DATABASE ? AS legacy").bind(uri.as_str())
            .execute(&mut *conn).await.context("opening offline Komga snapshot")?;
        let mut tx = conn.begin_with("BEGIN IMMEDIATE").await?;
        if let Some((identity, adjusted_progress, invalid_pins, thumbnails_imported, settings_imported, page_hashes_imported, sync_points_imported, fingerprints_imported)) = sqlx::query_as::<_, (String,i64,i64,i64,bool,bool,bool,bool)>(
            "SELECT identity,adjusted_progress,invalid_pins,thumbnails_imported,settings_imported,page_hashes_imported,sync_points_imported,fingerprints_imported FROM komga_import_receipt WHERE id=1"
        ).fetch_optional(&mut *tx).await?
        {
            ensure!(identity == source_identity, "this destination already has a different import");
            if thumbnails_imported < thumbnails::IMPORT_VERSION {
                thumbnails::import(&mut tx, &options.data_dir, &mut thumbnail_files, thumbnails_imported).await?;
                sqlx::query("UPDATE komga_import_receipt SET thumbnails_imported=? WHERE id=1")
                    .bind(thumbnails::IMPORT_VERSION)
                    .execute(&mut *tx).await?;
            }
            if !settings_imported {
                import_server_settings(&mut tx).await?;
                sqlx::query("UPDATE komga_import_receipt SET settings_imported=1 WHERE id=1")
                    .execute(&mut *tx).await?;
            }
            if !page_hashes_imported {
                import_page_hashes(&mut tx).await?;
                sqlx::query("UPDATE komga_import_receipt SET page_hashes_imported=1 WHERE id=1")
                    .execute(&mut *tx).await?;
            }
            if !sync_points_imported {
                import_sync_points(&mut tx).await?;
                sqlx::query("UPDATE komga_import_receipt SET sync_points_imported=1 WHERE id=1")
                    .execute(&mut *tx).await?;
            }
            if !fingerprints_imported {
                import_book_fingerprints(&mut tx).await?;
                sqlx::query("UPDATE komga_import_receipt SET fingerprints_imported=1 WHERE id=1")
                    .execute(&mut *tx).await?;
            }
            let report = report(&mut tx, true, adjusted_progress, invalid_pins).await?;
            tx.commit().await?;
            return Ok(report);
        }
        let occupied: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT id FROM main.library UNION ALL SELECT id FROM main.\"user\"
             UNION ALL SELECT id FROM main.collection UNION ALL SELECT id FROM main.readlist
             UNION ALL SELECT key FROM main.global_pref)"
        ).fetch_one(&mut *tx).await?;
        ensure!(!occupied, "import requires an empty komga-rs database");
        let source_version: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM legacy.sqlite_schema WHERE type='table' AND name IN ('LIBRARY','BOOK','READ_PROGRESS','MEDIA_PAGE','USER')"
        ).fetch_one(&mut *tx).await?;
        ensure!(source_version == 5, "snapshot does not match the supported Komga schema");
        let owner = legacy_owner(&mut tx, options.owner_id.as_deref()).await?;
        import_paths(&mut tx, options.path_rewrite.as_ref()).await?;
        sqlx::query("INSERT INTO rr_book_search_bulk(id) VALUES (1)")
            .execute(&mut *tx).await.context("deferring search updates during bulk import")?;
        for (sql, description) in [
            (include_str!("catalog.sql"), "catalog"),
            (include_str!("metadata.sql"), "metadata"),
            (include_str!("accounts.sql"), "accounts and reading progress"),
        ] {
            sqlx::raw_sql(sql).execute(&mut *tx).await.with_context(|| format!("importing {description}"))?;
        }
        import_epub_extensions(&mut tx).await.context("importing EPUB analysis")?;
        import_sync_points(&mut tx).await?;
        import_progress_locators(&mut tx).await.context("importing reading progress locators")?;
        import_notable_entities(&mut tx).await.context("importing book notable entities")?;
        import_book_aggregation(&mut tx).await.context("importing series book aggregation")?;
        import_history(&mut tx).await.context("importing historical events")?;
        import_authentication_activity(&mut tx).await.context("importing authentication activity")?;
        import_server_settings(&mut tx).await?;
        import_page_hashes(&mut tx).await?;
        sqlx::query("CREATE TEMP TABLE import_owner (id TEXT)").execute(&mut *tx).await?;
        if let Some(owner) = owner {
            sqlx::query("INSERT INTO import_owner(id) VALUES (?)").bind(owner).execute(&mut *tx).await?;
        }
        sqlx::raw_sql(include_str!("states.sql")).execute(&mut *tx).await.context("importing personalized state")?;
        let adjusted_progress = sqlx::query_scalar(
            "SELECT count(*) FROM legacy.read_progress r JOIN main.read_progress t
             ON r.user_id=t.user_id AND r.book_id=t.book_id WHERE r.page<>t.page"
        ).fetch_one(&mut *tx).await?;
        let invalid_pins = sqlx::query_scalar(
            "SELECT count(*) FROM import_pin WHERE NOT valid"
        ).fetch_one(&mut *tx).await?;
        verify(&mut tx).await?;
        sqlx::raw_sql(
            "INSERT INTO rr_book_search_document(book_id,document)
             SELECT book_id,document FROM rr_book_search_source;
             DELETE FROM rr_book_search_bulk WHERE id=1;",
        ).execute(&mut *tx).await.context("building search index from imported metadata")?;
        thumbnails::import(&mut tx, &options.data_dir, &mut thumbnail_files, 0).await?;
        import_book_fingerprints(&mut tx).await.context("computing fingerprints for imported books")?;
        sqlx::query("INSERT INTO komga_import_receipt
            (id,identity,adjusted_progress,invalid_pins,thumbnails_imported,settings_imported,page_hashes_imported,sync_points_imported,fingerprints_imported)
            VALUES (1,?,?,?,?,1,1,1,1)")
            .bind(source_identity).bind(adjusted_progress).bind(invalid_pins).bind(thumbnails::IMPORT_VERSION)
            .execute(&mut *tx).await?;
        let report = report(&mut tx, false, adjusted_progress, invalid_pins).await?;
        tx.commit().await?;
        anyhow::Ok(report)
    }.await;
    if result.is_ok() {
        thumbnail_files.into_iter().for_each(PendingThumbnail::keep);
    }
    pools.close().await;
    result
}

async fn import_book_fingerprints(db: &mut SqliteConnection) -> Result<()> {
    // SQLite rounds fractional seconds. Trim extra digits before converting
    // the legacy timestamp to UTC, preserving any timezone suffix.
    let rows: Vec<(String, String, i64, String, bool)> = sqlx::query_as(
        "WITH source AS (
            SELECT id,file_size,strftime('%Y-%m-%dT%H:%M:%fZ',file_last_modified) AS rounded,
              strftime('%Y-%m-%dT%H:%M:%fZ',CASE
                WHEN substr(file_last_modified,5,1)='-' AND instr(file_last_modified,'.')>0
                THEN substr(file_last_modified,1,instr(file_last_modified,'.')+3)
                     || ltrim(substr(file_last_modified,instr(file_last_modified,'.')+4),'0123456789')
                ELSE file_last_modified END) AS modified
            FROM legacy.book
         )
         SELECT b.id,b.path,b.file_size,source.modified,
                b.file_fingerprint<>'' OR b.file_fingerprint_version IS NOT NULL
         FROM main.book b JOIN source ON source.id=b.id
           AND source.file_size=b.file_size
           AND b.file_last_modified IN (source.rounded,source.modified)
         WHERE b.deleted_at IS NULL
           AND (b.file_fingerprint='' OR b.file_fingerprint_version IS DISTINCT FROM ?)",
    )
    .bind(komga_archive::FILE_FINGERPRINT_VERSION)
    .fetch_all(&mut *db)
    .await?;
    for (id, path, size, modified, had_fingerprint) in rows {
        let fingerprint = imported_fingerprint(Path::new(&path), size, &modified);
        if fingerprint.is_none() && !had_fingerprint {
            continue;
        }
        sqlx::query(
            "UPDATE main.book SET file_fingerprint=?,file_fingerprint_version=?,
             file_last_modified=COALESCE(?,file_last_modified) WHERE id=?",
        )
        .bind(fingerprint.as_ref().map_or("", |fp| fp.digest.as_str()))
        .bind(fingerprint.as_ref().map(|fp| fp.version))
        .bind(fingerprint.as_ref().map(|_| modified.as_str()))
        .bind(id)
        .execute(&mut *db)
        .await?;
    }
    Ok(())
}

fn imported_fingerprint(path: &Path, size: i64, modified: &str) -> Option<FileFingerprint> {
    let before = fs::symlink_metadata(path).ok()?;
    let mtime = before.modified().ok()?;
    let created = before.created().ok();
    // Match scanner::tree::updated_time and scanner::stamp.
    let updated = created.map_or(mtime, |created| created.max(mtime));
    if !before.is_file()
        || u64::try_from(size).ok()? != before.len()
        || DateTime::<Utc>::from(updated).to_rfc3339_opts(SecondsFormat::Millis, true) != modified
    {
        return None;
    }
    let fingerprint = komga_archive::fingerprint_file(path).ok()?;
    let after = fs::symlink_metadata(path).ok()?;
    // Check full precision at both ends of the read, including replacements on Unix.
    if !after.is_file()
        || before.len() != after.len()
        || after.modified().ok()? != mtime
        || after.created().ok() != created
    {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (
            before.dev(),
            before.ino(),
            before.ctime(),
            before.ctime_nsec(),
        ) != (after.dev(), after.ino(), after.ctime(), after.ctime_nsec())
        {
            return None;
        }
    }
    Some(fingerprint)
}

async fn import_sync_points(db: &mut SqliteConnection) -> Result<()> {
    let tables: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM legacy.sqlite_schema WHERE type='table' AND lower(name) IN (
            'sync_point', 'sync_point_book', 'sync_point_book_removed_synced',
            'sync_point_readlist', 'sync_point_readlist_book', 'sync_point_readlist_removed_synced'
        )",
    )
    .fetch_one(&mut *db)
    .await?;
    let has_thumbnail: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('sync_point_book', 'legacy')
                       WHERE lower(name)='book_thumbnail_id')",
    )
    .fetch_one(&mut *db)
    .await?;
    if tables == 6 && has_thumbnail {
        sqlx::raw_sql(include_str!("sync_points.sql"))
            .execute(db)
            .await
            .context("importing Kobo sync points")?;
    }
    Ok(())
}

async fn import_server_settings(db: &mut SqliteConnection) -> Result<()> {
    for (table, insert) in [
        (
            "server_settings",
            "INSERT OR IGNORE INTO main.server_setting(key,value)
          SELECT key,value FROM legacy.server_settings WHERE value IS NOT NULL AND key<>'KOBO_PROXY' COLLATE NOCASE",
        ),
        (
            "announcements_read",
            "INSERT OR IGNORE INTO main.announcements_read(user_id,announcement_id)
          SELECT a.user_id,a.announcement_id FROM legacy.announcements_read a
          JOIN main.\"user\" u ON u.id=a.user_id",
        ),
    ] {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM legacy.sqlite_schema WHERE type='table' AND name=? COLLATE NOCASE)",
        ).bind(table).fetch_one(&mut *db).await?;
        if exists {
            sqlx::query(insert)
                .execute(&mut *db)
                .await
                .with_context(|| format!("importing {table}"))?;
        }
    }
    Ok(())
}

fn check_files(options: &ImportOptions) -> Result<(PathBuf, String)> {
    let source = options
        .source
        .canonicalize()
        .context("locating the offline source snapshot")?;
    let meta = fs::metadata(&source)?;
    ensure!(meta.is_file(), "source snapshot must be a regular file");
    let wal = PathBuf::from(format!("{}-wal", source.display()));
    ensure!(
        !wal.exists(),
        "use a checkpointed offline snapshot without a WAL sidecar"
    );
    if let Ok(target) = options.target.canonicalize() {
        ensure!(
            target != source,
            "source and destination must be separate files"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let target_meta = fs::metadata(&target)?;
            ensure!(
                (meta.dev(), meta.ino()) != (target_meta.dev(), target_meta.ino()),
                "source and destination must be separate files"
            );
        }
    }
    if let Some((from, to)) = &options.path_rewrite {
        ensure!(
            from.is_absolute() && to.is_absolute(),
            "path rewrite requires two absolute paths"
        );
    }
    let mut file = fs::File::open(&source)?;
    let mut signature = [0_u8; 16];
    file.read_exact(&mut signature)?;
    ensure!(&signature == b"SQLite format 3\0", "source is not SQLite");
    let mut hasher = Sha256::new();
    hasher.update(signature);
    io::copy(&mut file, &mut hasher)?;
    Ok((source, format!("{:x}", hasher.finalize())))
}

async fn check_existing_destination(path: &std::path::Path) -> Result<()> {
    if !fs::metadata(path).is_ok_and(|metadata| metadata.len() > 0) {
        return Ok(());
    }
    let mut conn =
        SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(path).read_only(true))
            .await
            .context("checking the existing destination database")?;
    let is_komga_rs: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='_sqlx_migrations')
          AND EXISTS(SELECT 1 FROM pragma_table_info('book') WHERE name='archive_revision')",
    )
    .fetch_one(&mut conn)
    .await?;
    ensure!(
        is_komga_rs,
        "destination is an existing database outside this project"
    );
    Ok(())
}

async fn import_page_hashes(db: &mut SqliteConnection) -> Result<()> {
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT lower(name) FROM legacy.sqlite_schema
         WHERE type='table' AND lower(name) IN ('page_hash','page_hash_thumbnail')",
    )
    .fetch_all(&mut *db)
    .await?;
    if tables.iter().any(|name| name == "page_hash") {
        let thumbnail = if tables.iter().any(|name| name == "page_hash_thumbnail") {
            "(SELECT t.thumbnail FROM legacy.page_hash_thumbnail t WHERE t.hash=h.hash)"
        } else {
            "NULL"
        };
        sqlx::query(&format!(
            "INSERT INTO main.page_hash(hash,size,action,delete_count,created_at,updated_at,algorithm,thumbnail)
             SELECT h.hash,h.size,h.action,h.delete_count,h.created_date,h.last_modified_date,
                    'komga-legacy',{thumbnail}
             FROM legacy.page_hash h WHERE true ON CONFLICT(hash) DO NOTHING",
        ))
        .execute(db)
        .await
        .context("importing known page hashes")?;
    }
    Ok(())
}

async fn import_authentication_activity(db: &mut SqliteConnection) -> Result<()> {
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM legacy.sqlite_schema
          WHERE type='table' AND name='authentication_activity' COLLATE NOCASE)",
    )
    .fetch_one(&mut *db)
    .await?;
    if exists {
        // The Komga table has no declared primary key. Its rowid identifies the event.
        sqlx::query(
            "INSERT INTO main.authentication_activity
               (id,user_id,email,api_key_id,api_key_comment,ip,user_agent,success,error,date_time,source)
             SELECT rowid,user_id,email,api_key_id,api_key_comment,ip,user_agent,success,error,date_time,source
             FROM legacy.authentication_activity",
        )
        .execute(&mut *db)
        .await?;
    }
    Ok(())
}

async fn import_history(db: &mut SqliteConnection) -> Result<()> {
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT upper(name) FROM legacy.sqlite_schema WHERE type='table'
         AND upper(name) IN ('HISTORICAL_EVENT','HISTORICAL_EVENT_PROPERTIES')",
    )
    .fetch_all(&mut *db)
    .await?;
    if tables.iter().any(|name| name == "HISTORICAL_EVENT") {
        sqlx::query(
            "INSERT INTO main.historical_event(id,type,book_id,series_id,timestamp)
             SELECT id,type,book_id,series_id,replace(timestamp,' ','T')
             FROM legacy.historical_event",
        )
        .execute(&mut *db)
        .await?;
    }
    if tables
        .iter()
        .any(|name| name == "HISTORICAL_EVENT_PROPERTIES")
    {
        sqlx::query(
            "INSERT INTO main.historical_event_property(event_id,key,value)
             SELECT p.id,p.key,p.value FROM legacy.historical_event_properties p
             JOIN main.historical_event e ON e.id=p.id",
        )
        .execute(&mut *db)
        .await?;
    }
    Ok(())
}

async fn import_epub_extensions(db: &mut SqliteConnection) -> Result<()> {
    use komga_archive::epub::{EXTENSION_BYTES, Extension, MAX_POSITIONS, safe_name};

    sqlx::query(
        "UPDATE media SET status='OUTDATED'
         WHERE media_type='application/epub+zip' AND status='READY'",
    )
    .execute(&mut *db)
    .await?;
    let has_extension: bool = sqlx::query_scalar(
        "SELECT count(*)=2 FROM pragma_table_info('media','legacy')
         WHERE lower(name) IN ('extension_class','extension_value_blob')",
    )
    .fetch_one(&mut *db)
    .await?;
    let has_files: bool = sqlx::query_scalar(
        "SELECT count(*)=5 FROM pragma_table_info('media_file','legacy')
         WHERE lower(name) IN ('book_id','file_name','media_type','sub_type','file_size')",
    )
    .fetch_one(&mut *db)
    .await?;
    if !has_extension || !has_files {
        return Ok(());
    }

    let mut last = i64::MIN;
    while let Some((row, id, compressed)) = sqlx::query_as::<_, (i64, String, Vec<u8>)>(
        "SELECT rowid,book_id,extension_value_blob FROM legacy.media
         WHERE rowid>? AND media_type='application/epub+zip' AND status='READY'
           AND extension_class='org.gotson.komga.domain.model.MediaExtensionEpub'
           AND length(extension_value_blob)<=? ORDER BY rowid LIMIT 1",
    )
    .bind(last)
    .bind(EXTENSION_BYTES as i64)
    .fetch_optional(&mut *db)
    .await?
    {
        last = row;
        let mut payload = String::new();
        if flate2::read::GzDecoder::new(compressed.as_slice())
            .take(EXTENSION_BYTES + 1)
            .read_to_string(&mut payload)
            .is_err()
            || payload.len() as u64 > EXTENSION_BYTES
        {
            continue;
        }
        let Ok(extension) = serde_json::from_str::<Extension>(&payload) else {
            continue;
        };
        if extension.positions.len() > MAX_POSITIONS
            || extension
                .positions
                .iter()
                .any(|position| !safe_name(&position.href))
        {
            continue;
        }
        let files: Vec<(String, String, i64, bool)> = sqlx::query_as(
            "SELECT file_name,coalesce(media_type,''),file_size,sub_type='EPUB_PAGE'
             FROM legacy.media_file WHERE book_id=? AND file_size>=0
               AND sub_type IN ('EPUB_PAGE','EPUB_ASSET') ORDER BY rowid LIMIT 20001",
        )
        .bind(&id)
        .fetch_all(&mut *db)
        .await?;
        if files.len() > 20_000 || files.iter().any(|(name, _, _, _)| !safe_name(name)) {
            continue;
        }
        sqlx::query("INSERT INTO epub_extension(book_id,payload) VALUES (?,?)")
            .bind(&id)
            .bind(payload)
            .execute(&mut *db)
            .await?;
        for (index, (name, mime, size, spine)) in files.into_iter().enumerate() {
            sqlx::query(
                "INSERT INTO epub_resource(book_id,ordinal,file_name,media_type,file_size,spine)
                 VALUES (?,?,?,?,?,?)",
            )
            .bind(&id)
            .bind(index as i64)
            .bind(name)
            .bind(mime)
            .bind(size)
            .bind(spine)
            .execute(&mut *db)
            .await?;
        }
        sqlx::query("UPDATE media SET status='READY' WHERE book_id=?")
            .bind(id)
            .execute(&mut *db)
            .await?;
    }
    Ok(())
}

async fn import_progress_locators(db: &mut SqliteConnection) -> Result<()> {
    let has_locator: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('read_progress','legacy') WHERE lower(name)='locator')",
    ).fetch_one(&mut *db).await?;
    if !has_locator {
        return Ok(());
    }
    let mut last = i64::MIN;
    loop {
        let rows: Vec<(i64, String, String, Vec<u8>)> = sqlx::query_as(
            "SELECT rowid,book_id,user_id,locator FROM legacy.read_progress
             WHERE rowid>? AND locator IS NOT NULL ORDER BY rowid LIMIT 128",
        )
        .bind(last)
        .fetch_all(&mut *db)
        .await?;
        if rows.is_empty() {
            return Ok(());
        }
        for (row, book_id, user_id, compressed) in rows {
            let mut locator = String::new();
            let limit = 1024 * 1024;
            flate2::read::GzDecoder::new(compressed.as_slice())
                .take(limit + 1)
                .read_to_string(&mut locator)?;
            ensure!(
                locator.len() as u64 <= limit,
                "Reading progress locator exceeds the import limit"
            );
            ensure!(
                serde_json::from_str::<serde_json::Value>(&locator)?.is_object(),
                "Invalid reading progress locator"
            );
            sqlx::query("UPDATE read_progress SET locator_json=? WHERE book_id=? AND user_id=?")
                .bind(locator)
                .bind(book_id)
                .bind(user_id)
                .execute(&mut *db)
                .await?;
            last = row;
        }
    }
}

async fn import_notable_entities(db: &mut SqliteConnection) -> Result<()> {
    let present: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM legacy.sqlite_schema WHERE type='table'
                        AND upper(name)='BOOK_METADATA_NOTABLE_ENTITIES')",
    )
    .fetch_one(&mut *db)
    .await?;
    if present {
        sqlx::raw_sql(
            "INSERT INTO main.book_notable_entity(book_id,kind,name,ord)
             SELECT e.book_id,e.kind,e.name,min(e.rowid)
             FROM legacy.book_metadata_notable_entities e JOIN main.book b ON b.id=e.book_id
             GROUP BY e.book_id,e.kind,e.name;
             UPDATE main.book_metadata AS m SET notable_entities_lock=coalesce(
                (SELECT e.notable_entities_lock FROM legacy.book_metadata e WHERE e.book_id=m.book_id),0);",
        )
        .execute(&mut *db)
        .await?;
    }
    Ok(())
}

async fn import_book_aggregation(db: &mut SqliteConnection) -> Result<()> {
    let legacy_tables: Vec<String> = sqlx::query_scalar(
        "SELECT upper(name) FROM legacy.sqlite_schema
         WHERE type='table' AND upper(name) LIKE 'BOOK_METADATA_AGGREGATION%'",
    )
    .fetch_all(&mut *db)
    .await?;
    if !legacy_tables
        .iter()
        .any(|name| name == "BOOK_METADATA_AGGREGATION")
    {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO main.series_book_metadata_aggregation
           (series_id, summary, summary_number, release_date, authors_json, tags_json, created_at, updated_at)
         SELECT a.series_id,a.summary,a.summary_number,a.release_date,
           (SELECT json_group_array(json_object('name',name,'role',role))
            FROM (SELECT name,role FROM legacy.book_metadata_aggregation_author
                  WHERE series_id=a.series_id ORDER BY rowid)),
           (SELECT json_group_array(tag)
            FROM (SELECT tag FROM legacy.book_metadata_aggregation_tag
                  WHERE series_id=a.series_id ORDER BY rowid)),
           strftime('%Y-%m-%dT%H:%M:%fZ',a.created_date),
           strftime('%Y-%m-%dT%H:%M:%fZ',a.last_modified_date)
         FROM legacy.book_metadata_aggregation a JOIN main.series s ON s.id=a.series_id",
    )
    .execute(&mut *db)
    .await?;
    if legacy_tables
        .iter()
        .any(|name| name == "BOOK_METADATA_AGGREGATION_NOTABLE_ENTITIES")
    {
        sqlx::query(
            "UPDATE main.series_book_metadata_aggregation AS a SET notable_entities_json =
             (SELECT json_group_array(json_object('kind',kind,'name',name))
              FROM (SELECT kind,name FROM legacy.book_metadata_aggregation_notable_entities
                    WHERE series_id=a.series_id ORDER BY rowid))",
        )
        .execute(&mut *db)
        .await?;
    }
    Ok(())
}

async fn legacy_owner(
    db: &mut SqliteConnection,
    requested: Option<&str>,
) -> Result<Option<String>> {
    if let Some(id) = requested {
        let exists: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM legacy.\"USER\" WHERE id=?)")
                .bind(id)
                .fetch_one(&mut *db)
                .await?;
        ensure!(exists, "legacy state owner does not exist");
        return Ok(Some(id.to_owned()));
    }
    let personal_state: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM legacy.readlist WHERE trim(name) IN ('♥ 喜欢','想读'))
         OR (EXISTS(SELECT 1 FROM legacy.series_metadata_sharing WHERE trim(label)='不想看')
           AND NOT EXISTS(SELECT 1 FROM legacy.user_sharing WHERE trim(label)='不想看' AND allow=0))"
    ).fetch_one(&mut *db).await?;
    if !personal_state {
        return Ok(None);
    }
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT user_id FROM legacy.user_role WHERE role='ADMIN' LIMIT 2",
    )
    .fetch_all(&mut *db)
    .await?;
    match ids.as_slice() {
        [id] => Ok(Some(id.clone())),
        _ => bail!("specify --owner-user-id to import the legacy personal lists"),
    }
}

async fn import_paths(
    db: &mut SqliteConnection,
    rewrite: Option<&(PathBuf, PathBuf)>,
) -> Result<()> {
    sqlx::query(
        "CREATE TEMP TABLE import_path(kind TEXT,id TEXT,path TEXT NOT NULL,PRIMARY KEY(kind,id))",
    )
    .execute(&mut *db)
    .await?;
    for (kind, statement) in [
        ("library", "SELECT id,root FROM legacy.library ORDER BY id"),
        ("series", "SELECT id,url FROM legacy.series ORDER BY id"),
        ("book", "SELECT id,url FROM legacy.book ORDER BY id"),
    ] {
        let rows: Vec<(String, String)> = sqlx::query_as(statement).fetch_all(&mut *db).await?;
        for chunk in rows.chunks(250) {
            let mut values = Vec::with_capacity(chunk.len());
            for (id, url) in chunk {
                values.push((
                    id,
                    decode_path(url, rewrite)
                        .with_context(|| format!("invalid {kind} path at id {id}"))?,
                ));
            }
            let mut query = QueryBuilder::<Sqlite>::new("INSERT INTO import_path(kind,id,path) ");
            query.push_values(values, |mut row, (id, path)| {
                row.push_bind(kind).push_bind(id).push_bind(path);
            });
            query.build().execute(&mut *db).await?;
        }
    }
    Ok(())
}

fn decode_path(value: &str, rewrite: Option<&(PathBuf, PathBuf)>) -> Result<String> {
    let mut path = if value.starts_with("file:") {
        let url = Url::parse(value)?;
        ensure!(
            url.query().is_none() && url.fragment().is_none(),
            "unexpected file URL components"
        );
        url.to_file_path()
            .map_err(|_| anyhow::anyhow!("expected a local file URL"))?
    } else {
        PathBuf::from(value)
    };
    ensure!(path.is_absolute(), "relative archive path");
    if let Some((from, to)) = rewrite
        && let Ok(suffix) = path.strip_prefix(from)
    {
        path = to.join(suffix);
    }
    path.into_os_string()
        .into_string()
        .map_err(|_| anyhow::anyhow!("path is not UTF-8"))
}

async fn verify(db: &mut SqliteConnection) -> Result<()> {
    for (label, query) in [
        (
            "libraries",
            "SELECT count(*) FROM (SELECT id FROM legacy.library EXCEPT SELECT id FROM main.library)",
        ),
        (
            "series",
            "SELECT count(*) FROM (SELECT id FROM legacy.series EXCEPT SELECT id FROM main.series)",
        ),
        (
            "books",
            "SELECT count(*) FROM (SELECT id FROM legacy.book EXCEPT SELECT id FROM main.book)",
        ),
        (
            "pages",
            "SELECT count(*) FROM (SELECT book_id,number+1,file_name FROM legacy.media_page EXCEPT SELECT book_id,page_number,file_name FROM main.book_page)",
        ),
        (
            "credential hashes",
            "SELECT count(*) FROM (SELECT id,password FROM legacy.\"USER\" EXCEPT SELECT id,password_hash FROM main.\"user\")",
        ),
        (
            "API key hashes",
            "SELECT count(*) FROM (SELECT id,user_id,api_key FROM legacy.user_api_key EXCEPT SELECT id,user_id,key_hash FROM main.api_key)",
        ),
        (
            "reading progress keys",
            "SELECT count(*) FROM (SELECT user_id,book_id,completed FROM legacy.read_progress EXCEPT SELECT user_id,book_id,completed FROM main.read_progress)",
        ),
        (
            "foreign keys",
            "SELECT count(*) FROM pragma_foreign_key_check",
        ),
    ] {
        let missing: i64 = sqlx::query_scalar(query).fetch_one(&mut *db).await?;
        ensure!(
            missing == 0,
            "{label} verification reported {missing} incompatible records"
        );
    }
    Ok(())
}

async fn report(
    db: &mut SqliteConnection,
    already_imported: bool,
    adjusted_progress: i64,
    invalid_pins_skipped: i64,
) -> Result<ImportReport> {
    let entries: Vec<(String, i64)> = sqlx::query_as(
        "SELECT 'libraries',count(*) FROM main.library UNION ALL
         SELECT 'series',count(*) FROM main.series UNION ALL
         SELECT 'books',count(*) FROM main.book UNION ALL
         SELECT 'pages',count(*) FROM main.book_page UNION ALL
         SELECT 'users',count(*) FROM main.\"user\" UNION ALL
         SELECT 'api_keys',count(*) FROM main.api_key UNION ALL
         SELECT 'authentication_activity',count(*) FROM main.authentication_activity UNION ALL
         SELECT 'reading_progress',count(*) FROM main.read_progress UNION ALL
         SELECT 'read_lists',count(*) FROM main.readlist UNION ALL
         SELECT 'collections',count(*) FROM main.collection UNION ALL
         SELECT 'custom_thumbnails',count(*) FROM main.custom_thumbnail UNION ALL
         SELECT 'book_state',count(*) FROM main.user_book_state UNION ALL
         SELECT 'series_state',count(*) FROM main.user_series_state UNION ALL
         SELECT 'pinned_pages',count(*) FROM main.pinned_page",
    )
    .fetch_all(&mut *db)
    .await?;
    Ok(ImportReport {
        already_imported,
        counts: entries.into_iter().collect(),
        adjusted_progress,
        invalid_pins_skipped,
    })
}

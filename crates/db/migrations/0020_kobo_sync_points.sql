CREATE TABLE sync_point (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES user(id) ON DELETE CASCADE,
    api_key_id TEXT,
    created_date TEXT NOT NULL
);
CREATE INDEX sync_point_user_key ON sync_point(user_id, api_key_id);

-- Catalog rows can disappear while the device still needs a removal notice.
CREATE TABLE sync_point_book (
    sync_point_id TEXT NOT NULL REFERENCES sync_point(id) ON DELETE CASCADE,
    book_id TEXT NOT NULL,
    book_created_date TEXT NOT NULL,
    book_last_modified_date TEXT NOT NULL,
    book_file_last_modified TEXT NOT NULL,
    book_file_size INTEGER NOT NULL,
    book_file_hash TEXT NOT NULL,
    book_metadata_last_modified_date TEXT NOT NULL,
    book_read_progress_last_modified_date TEXT,
    book_thumbnail_id TEXT,
    synced INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (sync_point_id, book_id)
);
CREATE TABLE sync_point_book_removed_synced (
    sync_point_id TEXT NOT NULL REFERENCES sync_point(id) ON DELETE CASCADE,
    book_id TEXT NOT NULL,
    PRIMARY KEY (sync_point_id, book_id)
);

CREATE TABLE sync_point_readlist (
    sync_point_id TEXT NOT NULL REFERENCES sync_point(id) ON DELETE CASCADE,
    readlist_id TEXT NOT NULL,
    readlist_name TEXT NOT NULL,
    readlist_created_date TEXT NOT NULL,
    readlist_last_modified_date TEXT NOT NULL,
    synced INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (sync_point_id, readlist_id)
);
CREATE TABLE sync_point_readlist_book (
    sync_point_id TEXT NOT NULL,
    readlist_id TEXT NOT NULL,
    book_id TEXT NOT NULL,
    PRIMARY KEY (sync_point_id, readlist_id, book_id),
    FOREIGN KEY (sync_point_id, readlist_id)
        REFERENCES sync_point_readlist(sync_point_id, readlist_id) ON DELETE CASCADE
);
CREATE TABLE sync_point_readlist_removed_synced (
    sync_point_id TEXT NOT NULL REFERENCES sync_point(id) ON DELETE CASCADE,
    readlist_id TEXT NOT NULL,
    PRIMARY KEY (sync_point_id, readlist_id)
);

ALTER TABLE komga_import_receipt ADD COLUMN sync_points_imported INTEGER NOT NULL DEFAULT 0;

-- The previously inert setting may have been imported from Java.
DELETE FROM server_setting WHERE key='KOBO_PROXY';

CREATE VIEW kobo_thumbnail AS
SELECT b.id AS book_id, coalesce(t.id, CASE
    WHEN a.book_id IS NOT NULL AND coalesce(c.source,'') <> 'GENERATED' THEN 'sidecar-' || b.id
    WHEN b.deleted_at IS NULL AND m.status='READY' AND (
        EXISTS(SELECT 1 FROM epub_extension e WHERE e.book_id=b.id AND e.cover_name IS NOT NULL)
        OR EXISTS(SELECT 1 FROM book_page p WHERE p.book_id=b.id AND p.page_number=1
            AND (m.media_type='application/pdf' OR (m.media_type IN (
                'application/epub+zip','application/zip','application/x-rar-compressed',
                'application/x-rar-compressed; version=4','application/x-rar-compressed; version=5'
            ) AND p.file_size IS NOT NULL)))
    ) THEN 'generated-' || b.id END) AS thumbnail_id
FROM book b
LEFT JOIN custom_thumbnail t ON t.owner_kind='book' AND t.owner_id=b.id AND t.selected
LEFT JOIN catalog_thumbnail_choice c ON c.owner_kind='book' AND c.owner_id=b.id
LEFT JOIN book_artwork a ON a.book_id=b.id
LEFT JOIN media m ON m.book_id=b.id;

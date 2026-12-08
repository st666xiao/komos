-- Komga LIBRARY has no equivalent for ZIP filename decoding. This policy is per library.
ALTER TABLE library ADD COLUMN archive_name_encoding TEXT NOT NULL DEFAULT 'cp437'
    CHECK (archive_name_encoding IN ('cp437', 'shift-jis', 'gbk', 'big5'));

-- Komga BOOK.FILE_LAST_MODIFIED/FILE_SIZE/FILE_HASH/DELETED_DATE and
-- SERIES.FILE_LAST_MODIFIED/DELETED_DATE, LIBRARY.UNAVAILABLE_DATE are already in 0001.
-- Local generation prevents applying stale archive analysis to a changed BOOK.
ALTER TABLE book ADD COLUMN archive_revision INTEGER NOT NULL DEFAULT 0;
CREATE INDEX idx_book_library_path ON book(library_id, path);
CREATE INDEX idx_series_library_path ON series(library_id, path);

-- MEDIA_PAGE.FILE_HASH existed in 0001. Older populated rows are from Komga.
ALTER TABLE book_page ADD COLUMN hash_version TEXT
    CHECK (hash_version IN ('rr-v1', 'komga-legacy'));
UPDATE book_page SET hash_version = 'komga-legacy' WHERE file_hash <> '';

-- MEDIA_PAGE.FILE_NAME already stores the decoded string. ZIP locator is local.
ALTER TABLE book_page ADD COLUMN archive_entry_index INTEGER;
ALTER TABLE book_page ADD COLUMN archive_raw_name BLOB;

-- Komga MEDIA_FILE.FILE_NAME / FILE_SIZE. Ordinal preserves duplicate names.
CREATE TABLE media_file (
    book_id TEXT NOT NULL REFERENCES book(id) ON DELETE CASCADE,
    archive_entry_index INTEGER NOT NULL,
    archive_raw_name BLOB NOT NULL,
    file_name TEXT NOT NULL,
    file_size INTEGER NOT NULL,
    PRIMARY KEY (book_id, archive_entry_index)
);

-- Selected SIDECARs from Komga THUMBNAIL_BOOK / THUMBNAIL_SERIES and SIDECAR.
-- Path corresponds to URL; descriptor fields correspond to FILE_SIZE,
-- MEDIA_TYPE, DIMENSION_WIDTH and DIMENSION_HEIGHT. Source file stays on disk.
CREATE TABLE book_artwork (
    book_id TEXT PRIMARY KEY REFERENCES book(id) ON DELETE CASCADE,
    path TEXT NOT NULL,
    file_size INTEGER NOT NULL,
    media_type TEXT NOT NULL,
    width INTEGER,
    height INTEGER
);

CREATE TABLE series_artwork (
    series_id TEXT PRIMARY KEY REFERENCES series(id) ON DELETE CASCADE,
    path TEXT NOT NULL,
    file_size INTEGER NOT NULL,
    media_type TEXT NOT NULL,
    width INTEGER,
    height INTEGER
);

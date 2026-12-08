CREATE TABLE page_hash (
    hash TEXT PRIMARY KEY NOT NULL,
    size INTEGER,
    action TEXT NOT NULL CHECK (action IN ('DELETE_AUTO', 'DELETE_MANUAL', 'IGNORE')),
    delete_count INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    algorithm TEXT NOT NULL CHECK (algorithm IN ('rr-v1', 'komga-legacy')),
    thumbnail BLOB
);

CREATE INDEX idx_book_page_hash ON book_page(file_hash, book_id) WHERE file_hash <> '';

ALTER TABLE komga_import_receipt ADD COLUMN page_hashes_imported INTEGER NOT NULL DEFAULT 0;

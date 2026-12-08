CREATE TABLE custom_thumbnail (
    id TEXT NOT NULL,
    owner_kind TEXT NOT NULL,
    owner_id TEXT NOT NULL,
    type TEXT NOT NULL,
    selected INTEGER NOT NULL DEFAULT 0 CHECK(selected IN (0, 1)),
    media_type TEXT NOT NULL,
    file_size INTEGER NOT NULL CHECK(file_size >= 0),
    width INTEGER NOT NULL CHECK(width >= 0),
    height INTEGER NOT NULL CHECK(height >= 0),
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f', 'now')),
    PRIMARY KEY (owner_kind, id)
);
CREATE INDEX idx_custom_thumbnail_owner ON custom_thumbnail (owner_kind, owner_id);

-- Existing receipts need one thumbnail backfill when their snapshot is rerun.
CREATE TABLE IF NOT EXISTS komga_import_receipt (
    id INTEGER PRIMARY KEY CHECK(id=1),
    identity TEXT NOT NULL,
    adjusted_progress INTEGER NOT NULL,
    invalid_pins INTEGER NOT NULL
);
ALTER TABLE komga_import_receipt ADD COLUMN thumbnails_imported INTEGER NOT NULL DEFAULT 0;

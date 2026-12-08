-- A15: book_art_scan tracking table, analyze_book_art job kind, and partial indexes for /api/rr/v1/home/art.

CREATE TABLE IF NOT EXISTS book_art_scan (
    book_id TEXT PRIMARY KEY REFERENCES book(id) ON DELETE CASCADE,
    file_size INTEGER NOT NULL,
    file_fingerprint TEXT NOT NULL DEFAULT '',
    scanned_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    version INTEGER NOT NULL
);

-- Widen job.kind CHECK to include 'analyze_book_art' while preserving queued/running jobs.
ALTER TABLE job RENAME TO job_old;
DROP INDEX idx_job_ready;
DROP INDEX idx_job_leases;

CREATE TABLE job (
    key TEXT PRIMARY KEY NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN (
        'scan_library', 'analyze_book', 'refresh_book', 'refresh_series', 'empty_trash',
        'regenerate_thumbnails', 'regenerate_book_thumbnail', 'hash_koreader', 'hash_book_files',
        'reparse_filenames', 'scan_blank_posters', 'analyze_book_art'
    )),
    entity_id TEXT NOT NULL,
    deep INTEGER NOT NULL DEFAULT 0 CHECK (deep IN (0, 1)),
    priority INTEGER NOT NULL,
    generation INTEGER NOT NULL DEFAULT 1,
    owner TEXT,
    lease_until_ms INTEGER,
    attempts INTEGER NOT NULL DEFAULT 0,
    enqueued_at_ms INTEGER NOT NULL DEFAULT (CAST(unixepoch('subsec') * 1000 AS INTEGER)),
    available_at_ms INTEGER NOT NULL DEFAULT (CAST(unixepoch('subsec') * 1000 AS INTEGER)),
    last_error TEXT,
    failed_at_ms INTEGER,
    started_at_ms INTEGER,
    CHECK ((owner IS NULL) = (lease_until_ms IS NULL))
);

INSERT INTO job (
    key, kind, entity_id, deep, priority, generation, owner, lease_until_ms,
    attempts, enqueued_at_ms, available_at_ms, last_error, failed_at_ms, started_at_ms
)
SELECT
    key, kind, entity_id, deep, priority, generation, owner, lease_until_ms,
    attempts, enqueued_at_ms, available_at_ms, last_error, failed_at_ms, started_at_ms
FROM job_old;
DROP TABLE job_old;

CREATE INDEX idx_job_ready ON job(priority DESC, enqueued_at_ms, key) WHERE failed_at_ms IS NULL;
CREATE INDEX idx_job_leases ON job(lease_until_ms) WHERE owner IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_book_page_art_color
    ON book_page(book_id, page_number, width, height, is_ad_suspect)
    WHERE is_color = 1;

CREATE INDEX IF NOT EXISTS idx_book_page_art_color_wide
    ON book_page(book_id, page_number, width, height, is_ad_suspect)
    WHERE is_color = 1
      AND width IS NOT NULL AND height IS NOT NULL AND height > 0
      AND width * 5 > height * 6;

CREATE INDEX IF NOT EXISTS idx_book_page_art_wide_scanned
    ON book_page(book_id, page_number, width, height, is_color, is_ad_suspect)
    WHERE is_color IS NOT NULL
      AND width IS NOT NULL AND height IS NOT NULL AND height > 0
      AND width * 5 > height * 6;

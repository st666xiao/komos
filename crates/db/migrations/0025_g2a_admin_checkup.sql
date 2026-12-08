-- G2a: blank/failed poster tracking, fast checkup indexes, and scan_blank_posters job kind.
ALTER TABLE book ADD COLUMN poster_status TEXT CHECK (poster_status IS NULL OR poster_status IN ('OK', 'BLANK', 'FAILED'));
ALTER TABLE book ADD COLUMN poster_luma_stddev REAL;
ALTER TABLE book ADD COLUMN poster_error TEXT;
ALTER TABLE book ADD COLUMN poster_checked_revision INTEGER;

ALTER TABLE series ADD COLUMN poster_status TEXT CHECK (poster_status IS NULL OR poster_status IN ('OK', 'BLANK', 'FAILED'));
ALTER TABLE series ADD COLUMN poster_luma_stddev REAL;
ALTER TABLE series ADD COLUMN poster_error TEXT;

CREATE INDEX idx_book_poster_status ON book(poster_status, id) WHERE deleted_at IS NULL AND poster_status IN ('BLANK', 'FAILED');
CREATE INDEX idx_book_poster_unchecked ON book(library_id, id) WHERE deleted_at IS NULL AND poster_status IS NULL;
CREATE INDEX idx_series_poster_status ON series(poster_status, id) WHERE deleted_at IS NULL AND poster_status IN ('BLANK', 'FAILED');
CREATE INDEX idx_media_status_book ON media(status, book_id);
CREATE INDEX idx_media_poster ON media(book_id, status, media_type);
CREATE INDEX idx_book_series_active ON book(series_id) WHERE deleted_at IS NULL;
CREATE INDEX idx_book_page_cover ON book_page(book_id, file_size) WHERE page_number = 1;

-- Widen job.kind CHECK to include 'scan_blank_posters' while preserving queued/running jobs.
ALTER TABLE job RENAME TO job_old;
DROP INDEX idx_job_ready;
DROP INDEX idx_job_leases;

CREATE TABLE job (
    key TEXT PRIMARY KEY NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN (
        'scan_library', 'analyze_book', 'refresh_book', 'refresh_series', 'empty_trash',
        'regenerate_thumbnails', 'regenerate_book_thumbnail', 'hash_koreader', 'hash_book_files',
        'reparse_filenames', 'scan_blank_posters'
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

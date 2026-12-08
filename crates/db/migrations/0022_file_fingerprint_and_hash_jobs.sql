ALTER TABLE book ADD COLUMN file_fingerprint TEXT NOT NULL DEFAULT '';
ALTER TABLE book ADD COLUMN file_fingerprint_version TEXT;
CREATE INDEX idx_book_size_fingerprint ON book(file_size, file_fingerprint) WHERE file_fingerprint <> '';
CREATE INDEX idx_book_missing_file_hash ON book(library_id, id) WHERE deleted_at IS NULL AND file_hash = '';

ALTER TABLE komga_import_receipt ADD COLUMN fingerprints_imported INTEGER NOT NULL DEFAULT 0 CHECK (fingerprints_imported IN (0, 1));

-- Widen job.kind CHECK to include 'hash_book_files' while preserving queued/running jobs.
ALTER TABLE job RENAME TO job_old;
DROP INDEX idx_job_ready;
DROP INDEX idx_job_leases;

CREATE TABLE job (
    key TEXT PRIMARY KEY NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN (
        'scan_library', 'analyze_book', 'refresh_book', 'refresh_series', 'empty_trash',
        'regenerate_thumbnails', 'regenerate_book_thumbnail', 'hash_koreader', 'hash_book_files'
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

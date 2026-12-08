-- Keep the existing task keys and leases while widening the set of task kinds.
ALTER TABLE job RENAME TO job_old;
DROP INDEX idx_job_ready;
DROP INDEX idx_job_leases;

CREATE TABLE job (
    key TEXT PRIMARY KEY NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN (
        'scan_library', 'analyze_book', 'refresh_book', 'refresh_series', 'empty_trash',
        'regenerate_thumbnails', 'regenerate_book_thumbnail', 'hash_koreader'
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
    CHECK ((owner IS NULL) = (lease_until_ms IS NULL))
);

INSERT INTO job SELECT * FROM job_old;
DROP TABLE job_old;

CREATE INDEX idx_job_ready ON job(priority DESC, enqueued_at_ms, key) WHERE failed_at_ms IS NULL;
CREATE INDEX idx_job_leases ON job(lease_until_ms) WHERE owner IS NOT NULL;
CREATE INDEX idx_book_koreader_hash ON book(file_hash_koreader) WHERE file_hash_koreader <> '';

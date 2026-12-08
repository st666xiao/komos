ALTER TABLE library ADD COLUMN parse_filename_metadata INTEGER NOT NULL DEFAULT 1
    CHECK (parse_filename_metadata IN (0, 1));

CREATE TABLE ext_book_tag (
    book_id TEXT NOT NULL REFERENCES book(id) ON DELETE CASCADE,
    namespace TEXT NOT NULL CHECK (namespace IN ('artist', 'group')),
    value TEXT NOT NULL,
    ord INTEGER NOT NULL DEFAULT 0,
    fetched_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    PRIMARY KEY (book_id, namespace, value)
);
CREATE INDEX idx_ext_book_tag_book ON ext_book_tag(book_id, namespace, ord);

CREATE TABLE rr_creator_alias (
    kind TEXT NOT NULL CHECK (kind IN ('author', 'circle')),
    alias TEXT NOT NULL,
    canonical TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    PRIMARY KEY (kind, alias),
    CHECK (trim(alias) <> '' AND trim(canonical) <> '' AND alias <> canonical)
);
CREATE INDEX idx_rr_creator_alias_canonical ON rr_creator_alias(kind, canonical);

-- Widen job.kind CHECK to include 'reparse_filenames' while preserving queued/running jobs.
ALTER TABLE job RENAME TO job_old;
DROP INDEX idx_job_ready;
DROP INDEX idx_job_leases;

CREATE TABLE job (
    key TEXT PRIMARY KEY NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN (
        'scan_library', 'analyze_book', 'refresh_book', 'refresh_series', 'empty_trash',
        'regenerate_thumbnails', 'regenerate_book_thumbnail', 'hash_koreader', 'hash_book_files',
        'reparse_filenames'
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

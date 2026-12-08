-- L2a: Novel (book source) plugin schema.
-- Note: chapter content cache lives on disk under data_dir/novel/chapters/; only metadata/LRU live here.

CREATE TABLE novel_source (
    id TEXT PRIMARY KEY NOT NULL,
    source_url TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    group_name TEXT NOT NULL DEFAULT '',
    enabled INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    custom_order INTEGER NOT NULL DEFAULT 0,
    last_update_time INTEGER NOT NULL DEFAULT 0,
    raw_json TEXT NOT NULL,
    needs_js INTEGER NOT NULL DEFAULT 0 CHECK (needs_js IN (0, 1)),
    needs_login INTEGER NOT NULL DEFAULT 0 CHECK (needs_login IN (0, 1)),
    needs_browser INTEGER NOT NULL DEFAULT 0 CHECK (needs_browser IN (0, 1)),
    missing_java_apis_json TEXT NOT NULL DEFAULT '[]',
    check_category TEXT NOT NULL DEFAULT 'ready' CHECK (check_category IN ('ready', 'limited', 'invalid')),
    check_issues_json TEXT NOT NULL DEFAULT '[]',
    last_test_status TEXT CHECK (last_test_status IS NULL OR last_test_status IN ('ok', 'partial', 'failed')),
    last_test_ms INTEGER,
    last_test_detail_json TEXT,
    last_tested_at TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
CREATE INDEX idx_novel_source_order ON novel_source(enabled, custom_order, name);

-- Encrypted per-source credentials (AES-256-GCM using data_dir/novel/secret.key).
CREATE TABLE novel_source_secret (
    source_url TEXT PRIMARY KEY NOT NULL,
    login_info_enc BLOB,
    login_header_enc BLOB,
    logged_in INTEGER NOT NULL DEFAULT 0 CHECK (logged_in IN (0, 1)),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

-- Encrypted per-source persistent cookies (AES-256-GCM).
CREATE TABLE novel_source_cookie (
    source_url TEXT PRIMARY KEY NOT NULL,
    cookies_enc BLOB NOT NULL,
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

-- Per-user novel bookshelf (network books and local TXT books).
CREATE TABLE novel_book (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES user(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('network', 'local_txt')),
    source_url TEXT,
    source_name TEXT NOT NULL DEFAULT '',
    book_url TEXT NOT NULL DEFAULT '',
    toc_url TEXT,
    local_file_path TEXT,
    local_encoding TEXT,
    title TEXT NOT NULL,
    author TEXT NOT NULL DEFAULT '',
    cover_url TEXT,
    intro TEXT,
    tags_json TEXT NOT NULL DEFAULT '[]',
    word_count TEXT,
    latest_chapter_title TEXT,
    total_chapters INTEGER NOT NULL DEFAULT 0,
    unread_new_chapters INTEGER NOT NULL DEFAULT 0,
    variable TEXT,
    added_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    last_checked_at TEXT
);
CREATE INDEX idx_novel_book_user ON novel_book(user_id, updated_at DESC);
CREATE UNIQUE INDEX idx_novel_book_user_network ON novel_book(user_id, source_url, book_url)
    WHERE kind = 'network';

-- Cached TOC and chapter metadata + LRU tracking for cached chapter content files.
CREATE TABLE novel_chapter (
    book_id TEXT NOT NULL REFERENCES novel_book(id) ON DELETE CASCADE,
    chapter_index INTEGER NOT NULL,
    title TEXT NOT NULL,
    chapter_url TEXT NOT NULL DEFAULT '',
    volume_name TEXT,
    is_volume INTEGER NOT NULL DEFAULT 0 CHECK (is_volume IN (0, 1)),
    is_vip INTEGER NOT NULL DEFAULT 0 CHECK (is_vip IN (0, 1)),
    is_pay INTEGER NOT NULL DEFAULT 0 CHECK (is_pay IN (0, 1)),
    byte_start INTEGER,
    byte_end INTEGER,
    is_cached INTEGER NOT NULL DEFAULT 0 CHECK (is_cached IN (0, 1)),
    cache_path TEXT,
    cache_bytes INTEGER NOT NULL DEFAULT 0,
    cache_accessed_at INTEGER NOT NULL DEFAULT 0,
    purify_removed_count INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (book_id, chapter_index)
);
CREATE INDEX idx_novel_chapter_lru ON novel_chapter(cache_accessed_at) WHERE is_cached = 1;

-- Per-user reading progress.
CREATE TABLE novel_read_progress (
    user_id TEXT NOT NULL REFERENCES user(id) ON DELETE CASCADE,
    book_id TEXT NOT NULL REFERENCES novel_book(id) ON DELETE CASCADE,
    chapter_index INTEGER NOT NULL DEFAULT 0,
    chapter_title TEXT NOT NULL DEFAULT '',
    chapter_offset INTEGER NOT NULL DEFAULT 0,
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    PRIMARY KEY (user_id, book_id)
);

-- Legado replace/purify rules (global, per-source, or per-book).
CREATE TABLE novel_purify_rule (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    pattern TEXT NOT NULL,
    replacement TEXT NOT NULL DEFAULT '',
    is_regex INTEGER NOT NULL DEFAULT 1 CHECK (is_regex IN (0, 1)),
    scope_type TEXT NOT NULL CHECK (scope_type IN ('global', 'source', 'book')),
    scope_target TEXT NOT NULL DEFAULT '',
    enabled INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    sort_order INTEGER NOT NULL DEFAULT 0,
    origin_source_url TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
CREATE INDEX idx_novel_purify_scope ON novel_purify_rule(scope_type, scope_target, enabled, sort_order);

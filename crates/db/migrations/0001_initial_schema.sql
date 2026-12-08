-- M1 initial schema for komga-rs (v1, compatible with Komga 1.26.3 TSID & importer)
PRAGMA foreign_keys = ON;

-- 1. Libraries & exclusions
CREATE TABLE IF NOT EXISTS library (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    root TEXT NOT NULL,
    scan_interval TEXT NOT NULL DEFAULT 'DISABLED',
    scan_on_startup INTEGER NOT NULL DEFAULT 0,
    scan_force_modified_time INTEGER NOT NULL DEFAULT 0,
    scan_cbx INTEGER NOT NULL DEFAULT 1,
    oneshots_directory TEXT,
    series_cover TEXT NOT NULL DEFAULT 'FIRST',
    empty_trash_after_scan INTEGER NOT NULL DEFAULT 0,
    hash_files INTEGER NOT NULL DEFAULT 1,
    hash_pages INTEGER NOT NULL DEFAULT 0,
    hash_koreader INTEGER NOT NULL DEFAULT 0,
    analyze_dimensions INTEGER NOT NULL DEFAULT 1,
    import_comicinfo_book INTEGER NOT NULL DEFAULT 1,
    import_comicinfo_series INTEGER NOT NULL DEFAULT 1,
    import_comicinfo_series_append_volume INTEGER NOT NULL DEFAULT 1,
    import_comicinfo_collection INTEGER NOT NULL DEFAULT 1,
    import_comicinfo_readlist INTEGER NOT NULL DEFAULT 1,
    import_local_artwork INTEGER NOT NULL DEFAULT 1,
    import_barcode_isbn INTEGER NOT NULL DEFAULT 1,
    unavailable_at TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE TABLE IF NOT EXISTS library_exclusion (
    library_id TEXT NOT NULL REFERENCES library(id) ON DELETE CASCADE,
    pattern TEXT NOT NULL,
    PRIMARY KEY (library_id, pattern)
);
CREATE INDEX IF NOT EXISTS idx_library_exclusion_lib ON library_exclusion(library_id);

-- 2. Series & metadata
CREATE TABLE IF NOT EXISTS series (
    id TEXT PRIMARY KEY,
    library_id TEXT NOT NULL REFERENCES library(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    path TEXT NOT NULL,
    file_last_modified TEXT NOT NULL,
    book_count INTEGER NOT NULL DEFAULT 0,
    oneshot INTEGER NOT NULL DEFAULT 0,
    deleted_at TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
CREATE INDEX IF NOT EXISTS idx_series_library ON series(library_id);
CREATE INDEX IF NOT EXISTS idx_series_created ON series(created_at);
CREATE INDEX IF NOT EXISTS idx_series_updated ON series(updated_at);

CREATE TABLE IF NOT EXISTS series_metadata (
    series_id TEXT PRIMARY KEY REFERENCES series(id) ON DELETE CASCADE,
    status TEXT NOT NULL DEFAULT 'ONGOING',
    title TEXT NOT NULL,
    title_sort TEXT NOT NULL,
    summary TEXT NOT NULL DEFAULT '',
    reading_direction TEXT,
    publisher TEXT NOT NULL DEFAULT '',
    age_rating INTEGER,
    language TEXT NOT NULL DEFAULT '',
    total_book_count INTEGER,
    status_lock INTEGER NOT NULL DEFAULT 0,
    title_lock INTEGER NOT NULL DEFAULT 0,
    title_sort_lock INTEGER NOT NULL DEFAULT 0,
    summary_lock INTEGER NOT NULL DEFAULT 0,
    reading_direction_lock INTEGER NOT NULL DEFAULT 0,
    publisher_lock INTEGER NOT NULL DEFAULT 0,
    age_rating_lock INTEGER NOT NULL DEFAULT 0,
    language_lock INTEGER NOT NULL DEFAULT 0,
    genres_lock INTEGER NOT NULL DEFAULT 0,
    tags_lock INTEGER NOT NULL DEFAULT 0,
    total_book_count_lock INTEGER NOT NULL DEFAULT 0,
    sharing_labels_lock INTEGER NOT NULL DEFAULT 0,
    links_lock INTEGER NOT NULL DEFAULT 0,
    alternate_titles_lock INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
CREATE INDEX IF NOT EXISTS idx_series_metadata_title ON series_metadata(title);

CREATE TABLE IF NOT EXISTS series_genre (
    series_id TEXT NOT NULL REFERENCES series(id) ON DELETE CASCADE,
    genre TEXT NOT NULL,
    PRIMARY KEY (series_id, genre)
);

CREATE TABLE IF NOT EXISTS series_tag (
    series_id TEXT NOT NULL REFERENCES series(id) ON DELETE CASCADE,
    tag TEXT NOT NULL,
    PRIMARY KEY (series_id, tag)
);

CREATE TABLE IF NOT EXISTS series_sharing_label (
    series_id TEXT NOT NULL REFERENCES series(id) ON DELETE CASCADE,
    label TEXT NOT NULL,
    PRIMARY KEY (series_id, label)
);

CREATE TABLE IF NOT EXISTS series_link (
    series_id TEXT NOT NULL REFERENCES series(id) ON DELETE CASCADE,
    label TEXT NOT NULL,
    url TEXT NOT NULL,
    ord INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (series_id, label, url)
);

CREATE TABLE IF NOT EXISTS series_alternate_title (
    series_id TEXT NOT NULL REFERENCES series(id) ON DELETE CASCADE,
    label TEXT NOT NULL,
    title TEXT NOT NULL,
    ord INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (series_id, label, title)
);

-- 3. Book, Media, 1-based Page & Metadata
CREATE TABLE IF NOT EXISTS book (
    id TEXT PRIMARY KEY,
    series_id TEXT NOT NULL REFERENCES series(id) ON DELETE CASCADE,
    library_id TEXT NOT NULL REFERENCES library(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    path TEXT NOT NULL,
    number INTEGER NOT NULL DEFAULT 0,
    file_size INTEGER NOT NULL DEFAULT 0,
    file_hash TEXT NOT NULL DEFAULT '',
    file_hash_koreader TEXT NOT NULL DEFAULT '',
    file_last_modified TEXT NOT NULL,
    oneshot INTEGER NOT NULL DEFAULT 0,
    deleted_at TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
CREATE INDEX IF NOT EXISTS idx_book_series ON book(series_id);
CREATE INDEX IF NOT EXISTS idx_book_library ON book(library_id);
CREATE INDEX IF NOT EXISTS idx_book_created ON book(created_at);
CREATE INDEX IF NOT EXISTS idx_book_size_hash ON book(file_size, file_hash);

CREATE TABLE IF NOT EXISTS media (
    book_id TEXT PRIMARY KEY REFERENCES book(id) ON DELETE CASCADE,
    media_type TEXT,
    status TEXT NOT NULL DEFAULT 'UNKNOWN',
    comment TEXT,
    page_count INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
CREATE INDEX IF NOT EXISTS idx_media_status ON media(status);

-- page_number is strictly 1-based (importer adds +1 to Komga MEDIA_PAGE.NUMBER)
CREATE TABLE IF NOT EXISTS book_page (
    book_id TEXT NOT NULL REFERENCES book(id) ON DELETE CASCADE,
    page_number INTEGER NOT NULL,
    file_name TEXT NOT NULL,
    media_type TEXT NOT NULL,
    width INTEGER,
    height INTEGER,
    file_size INTEGER,
    file_hash TEXT NOT NULL DEFAULT '',
    is_color INTEGER,
    is_ad_suspect INTEGER,
    PRIMARY KEY (book_id, page_number)
);

CREATE TABLE IF NOT EXISTS book_metadata (
    book_id TEXT PRIMARY KEY REFERENCES book(id) ON DELETE CASCADE,
    title TEXT NOT NULL,
    summary TEXT NOT NULL DEFAULT '',
    number TEXT NOT NULL DEFAULT '',
    number_sort REAL NOT NULL DEFAULT 0.0,
    release_date TEXT,
    isbn TEXT NOT NULL DEFAULT '',
    title_lock INTEGER NOT NULL DEFAULT 0,
    summary_lock INTEGER NOT NULL DEFAULT 0,
    number_lock INTEGER NOT NULL DEFAULT 0,
    number_sort_lock INTEGER NOT NULL DEFAULT 0,
    release_date_lock INTEGER NOT NULL DEFAULT 0,
    authors_lock INTEGER NOT NULL DEFAULT 0,
    tags_lock INTEGER NOT NULL DEFAULT 0,
    isbn_lock INTEGER NOT NULL DEFAULT 0,
    links_lock INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
CREATE INDEX IF NOT EXISTS idx_book_metadata_number_sort ON book_metadata(number_sort);
CREATE INDEX IF NOT EXISTS idx_book_metadata_release_date ON book_metadata(release_date);

CREATE TABLE IF NOT EXISTS book_author (
    book_id TEXT NOT NULL REFERENCES book(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    role TEXT NOT NULL,
    ord INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (book_id, name, role)
);

CREATE TABLE IF NOT EXISTS book_tag (
    book_id TEXT NOT NULL REFERENCES book(id) ON DELETE CASCADE,
    tag TEXT NOT NULL,
    PRIMARY KEY (book_id, tag)
);

CREATE TABLE IF NOT EXISTS book_link (
    book_id TEXT NOT NULL REFERENCES book(id) ON DELETE CASCADE,
    label TEXT NOT NULL,
    url TEXT NOT NULL,
    ord INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (book_id, label, url)
);

-- 4. Collections & Readlists
CREATE TABLE IF NOT EXISTS collection (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    ordered INTEGER NOT NULL DEFAULT 0,
    series_count INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE TABLE IF NOT EXISTS collection_series (
    collection_id TEXT NOT NULL REFERENCES collection(id) ON DELETE CASCADE,
    series_id TEXT NOT NULL REFERENCES series(id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    PRIMARY KEY (collection_id, series_id)
);

CREATE TABLE IF NOT EXISTS readlist (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    summary TEXT NOT NULL DEFAULT '',
    ordered INTEGER NOT NULL DEFAULT 0,
    book_count INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE TABLE IF NOT EXISTS readlist_book (
    readlist_id TEXT NOT NULL REFERENCES readlist(id) ON DELETE CASCADE,
    book_id TEXT NOT NULL REFERENCES book(id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    PRIMARY KEY (readlist_id, book_id)
);

-- 5. Users, Roles, API Keys, Sessions & Login Rate Limiting
CREATE TABLE IF NOT EXISTS "user" (
    id TEXT PRIMARY KEY,
    email TEXT NOT NULL UNIQUE COLLATE NOCASE,
    password_hash TEXT NOT NULL,
    shared_all_libraries INTEGER NOT NULL DEFAULT 1,
    age_restriction INTEGER,
    age_restriction_allow_only INTEGER,
    disabled INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE TABLE IF NOT EXISTS user_role (
    user_id TEXT NOT NULL REFERENCES "user"(id) ON DELETE CASCADE,
    role TEXT NOT NULL,
    PRIMARY KEY (user_id, role)
);

CREATE TABLE IF NOT EXISTS user_library_access (
    user_id TEXT NOT NULL REFERENCES "user"(id) ON DELETE CASCADE,
    library_id TEXT NOT NULL REFERENCES library(id) ON DELETE CASCADE,
    PRIMARY KEY (user_id, library_id)
);

CREATE TABLE IF NOT EXISTS user_label_restriction (
    user_id TEXT NOT NULL REFERENCES "user"(id) ON DELETE CASCADE,
    label TEXT NOT NULL,
    allow INTEGER NOT NULL,
    PRIMARY KEY (user_id, label, allow)
);

-- key_hash holds 128-char lowercase SHA-512 hex digest (matching Komga USER_API_KEY)
CREATE TABLE IF NOT EXISTS api_key (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES "user"(id) ON DELETE CASCADE,
    key_hash TEXT NOT NULL UNIQUE,
    comment TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
CREATE INDEX IF NOT EXISTS idx_api_key_user ON api_key(user_id);

CREATE TABLE IF NOT EXISTS session (
    token_hash TEXT PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES "user"(id) ON DELETE CASCADE,
    expires_at INTEGER NOT NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
CREATE INDEX IF NOT EXISTS idx_session_user ON session(user_id);
CREATE INDEX IF NOT EXISTS idx_session_expires ON session(expires_at);

CREATE TABLE IF NOT EXISTS login_attempt (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    client_ip TEXT NOT NULL,
    account_lower TEXT NOT NULL,
    success INTEGER NOT NULL,
    attempted_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_login_attempt_ip_acc_time ON login_attempt(client_ip, account_lower, attempted_at);
CREATE INDEX IF NOT EXISTS idx_login_attempt_ip_time ON login_attempt(client_ip, attempted_at);

-- 6. Reading Progress, New States, Events, Pinned Pages & Prefs
CREATE TABLE IF NOT EXISTS read_progress (
    book_id TEXT NOT NULL REFERENCES book(id) ON DELETE CASCADE,
    user_id TEXT NOT NULL REFERENCES "user"(id) ON DELETE CASCADE,
    page INTEGER NOT NULL,
    completed INTEGER NOT NULL DEFAULT 0,
    device_id TEXT NOT NULL DEFAULT '',
    device_name TEXT NOT NULL DEFAULT '',
    locator_json TEXT,
    read_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    PRIMARY KEY (book_id, user_id)
);

CREATE TABLE IF NOT EXISTS user_book_state (
    user_id TEXT NOT NULL REFERENCES "user"(id) ON DELETE CASCADE,
    book_id TEXT NOT NULL REFERENCES book(id) ON DELETE CASCADE,
    favorite INTEGER NOT NULL DEFAULT 0,
    hidden INTEGER NOT NULL DEFAULT 0,
    want INTEGER NOT NULL DEFAULT 0,
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    PRIMARY KEY (user_id, book_id)
);

CREATE TABLE IF NOT EXISTS user_series_state (
    user_id TEXT NOT NULL REFERENCES "user"(id) ON DELETE CASCADE,
    series_id TEXT NOT NULL REFERENCES series(id) ON DELETE CASCADE,
    hidden INTEGER NOT NULL DEFAULT 0,
    want INTEGER NOT NULL DEFAULT 0,
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    PRIMARY KEY (user_id, series_id)
);

CREATE TABLE IF NOT EXISTS read_event (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES "user"(id) ON DELETE CASCADE,
    book_id TEXT NOT NULL REFERENCES book(id) ON DELETE CASCADE,
    started_at TEXT NOT NULL,
    ended_at TEXT NOT NULL,
    pages_seen INTEGER NOT NULL DEFAULT 0,
    last_page INTEGER NOT NULL DEFAULT 1
);
CREATE INDEX IF NOT EXISTS idx_read_event_user_book ON read_event(user_id, book_id, ended_at);

CREATE TABLE IF NOT EXISTS pinned_page (
    user_id TEXT NOT NULL REFERENCES "user"(id) ON DELETE CASCADE,
    book_id TEXT NOT NULL REFERENCES book(id) ON DELETE CASCADE,
    page INTEGER NOT NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    PRIMARY KEY (user_id, book_id, page)
);

CREATE TABLE IF NOT EXISTS user_pref (
    user_id TEXT NOT NULL REFERENCES "user"(id) ON DELETE CASCADE,
    key TEXT NOT NULL,
    value TEXT NOT NULL,
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    PRIMARY KEY (user_id, key)
);

CREATE TABLE IF NOT EXISTS global_pref (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL,
    allow_unauthorized INTEGER NOT NULL DEFAULT 0,
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

-- 7. External scraper mirror tables
CREATE TABLE IF NOT EXISTS ext_rating (
    book_id TEXT NOT NULL REFERENCES book(id) ON DELETE CASCADE,
    source TEXT NOT NULL,
    score REAL,
    fav_count INTEGER,
    sales INTEGER,
    fetched_at TEXT NOT NULL,
    PRIMARY KEY (book_id, source)
);

CREATE TABLE IF NOT EXISTS display_title (
    entity TEXT NOT NULL,
    target_id TEXT NOT NULL,
    title TEXT NOT NULL,
    source TEXT NOT NULL,
    PRIMARY KEY (entity, target_id)
);

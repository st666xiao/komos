ALTER TABLE library ADD COLUMN rr_kind TEXT NOT NULL DEFAULT 'auto'
    CHECK (rr_kind IN ('normal', 'doujin', 'auto'));

CREATE TABLE rr_book_doujin (
    book_id TEXT PRIMARY KEY REFERENCES book(id) ON DELETE CASCADE,
    event TEXT,
    event_kind TEXT,
    event_num INTEGER,
    event_key TEXT,
    event_sort INTEGER,
    parody TEXT,
    language TEXT,
    translators_json TEXT NOT NULL DEFAULT '[]',
    flags_json TEXT NOT NULL DEFAULT '[]',
    groups_json TEXT NOT NULL DEFAULT '[]',
    artists_json TEXT NOT NULL DEFAULT '[]',
    clean_title TEXT,
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
CREATE INDEX idx_rr_book_doujin_event ON rr_book_doujin(event);
CREATE INDEX idx_rr_book_doujin_event_kind ON rr_book_doujin(event_kind);
CREATE INDEX idx_rr_book_doujin_event_key ON rr_book_doujin(event_key);
CREATE INDEX idx_rr_book_doujin_event_sort ON rr_book_doujin(event_sort);
CREATE INDEX idx_rr_book_doujin_parody ON rr_book_doujin(parody COLLATE NOCASE);
CREATE INDEX idx_rr_book_doujin_language ON rr_book_doujin(language);
CREATE INDEX idx_rr_book_doujin_clean_title ON rr_book_doujin(clean_title);

CREATE TABLE rr_book_doujin_translator (
    book_id TEXT NOT NULL REFERENCES book(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    PRIMARY KEY (book_id, name)
);
CREATE INDEX idx_rr_book_doujin_translator_name ON rr_book_doujin_translator(name, book_id);

CREATE TABLE rr_book_doujin_flag (
    book_id TEXT NOT NULL REFERENCES book(id) ON DELETE CASCADE,
    flag TEXT NOT NULL,
    PRIMARY KEY (book_id, flag)
);
CREATE INDEX idx_rr_book_doujin_flag_flag ON rr_book_doujin_flag(flag, book_id);

CREATE TABLE rr_book_tag (
    book_id TEXT NOT NULL REFERENCES book(id) ON DELETE CASCADE,
    namespace TEXT NOT NULL,
    value TEXT NOT NULL,
    ord INTEGER NOT NULL DEFAULT 0,
    fetched_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    PRIMARY KEY (book_id, namespace, value)
);
CREATE INDEX idx_rr_book_tag_book ON rr_book_tag(book_id, namespace, ord);
CREATE INDEX idx_rr_book_tag_ns_val ON rr_book_tag(namespace, value, book_id);

CREATE TABLE rr_book_ext_meta (
    book_id TEXT PRIMARY KEY REFERENCES book(id) ON DELETE CASCADE,
    eh_gid INTEGER,
    eh_token TEXT,
    eh_url TEXT,
    eh_category TEXT,
    eh_posted TEXT,
    eh_rating REAL,
    fetched_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE TABLE rr_ehtag_tag_name (
    namespace TEXT NOT NULL,
    tag TEXT NOT NULL,
    name_zh TEXT NOT NULL,
    PRIMARY KEY (namespace, tag)
);
CREATE INDEX idx_rr_ehtag_tag_name_zh ON rr_ehtag_tag_name(name_zh COLLATE NOCASE);
CREATE INDEX idx_rr_ehtag_tag_name_ns_zh ON rr_ehtag_tag_name(namespace, name_zh COLLATE NOCASE);

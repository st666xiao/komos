CREATE TABLE rr_ehtag_meta (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    version TEXT NOT NULL DEFAULT '',
    source_url TEXT NOT NULL DEFAULT '',
    synced_at TEXT,
    entries_count INTEGER NOT NULL DEFAULT 0,
    last_error TEXT
);

CREATE TABLE rr_ehtag_entry (
    namespace TEXT NOT NULL CHECK (namespace IN ('artist', 'group')),
    tag TEXT NOT NULL,
    name TEXT NOT NULL,
    raw_name TEXT NOT NULL,
    intro TEXT NOT NULL DEFAULT '',
    links_json TEXT NOT NULL DEFAULT '[]',
    image_urls_json TEXT NOT NULL DEFAULT '[]',
    groups_json TEXT NOT NULL DEFAULT '[]',
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    PRIMARY KEY (namespace, tag)
);
CREATE INDEX idx_rr_ehtag_entry_ns ON rr_ehtag_entry(namespace);

CREATE TABLE rr_creator_profile (
    kind TEXT NOT NULL CHECK (kind IN ('author', 'circle')),
    canonical TEXT NOT NULL,
    user_bio TEXT,
    user_links_json TEXT,
    user_avatar_hash TEXT,
    user_avatar_file TEXT,
    user_json_file TEXT,
    user_source TEXT,
    user_updated_at TEXT,
    pixiv_user_id TEXT,
    pixiv_bio TEXT,
    pixiv_links_json TEXT,
    pixiv_avatar_hash TEXT,
    pixiv_avatar_url TEXT,
    pixiv_updated_at TEXT,
    pixiv_last_error TEXT,
    ehtag_tag TEXT,
    ehtag_bind_source TEXT CHECK (ehtag_bind_source IS NULL OR ehtag_bind_source IN ('auto', 'manual')),
    ehtag_bio TEXT,
    ehtag_links_json TEXT,
    ehtag_avatar_hash TEXT,
    ehtag_avatar_url TEXT,
    ehtag_updated_at TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    PRIMARY KEY (kind, canonical)
);

CREATE TABLE rr_creator_profile_rejected (
    kind TEXT NOT NULL CHECK (kind IN ('author', 'circle')),
    canonical TEXT NOT NULL,
    ehtag_tag TEXT NOT NULL,
    rejected_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    PRIMARY KEY (kind, canonical, ehtag_tag)
);

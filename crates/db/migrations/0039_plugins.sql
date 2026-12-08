CREATE TABLE plugin_repo (
    id TEXT PRIMARY KEY NOT NULL,
    url TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    public_key TEXT NOT NULL,
    serial INTEGER NOT NULL,
    index_json TEXT NOT NULL,
    checked_at TEXT NOT NULL,
    error TEXT
);

CREATE TABLE plugin (
    id TEXT PRIMARY KEY NOT NULL,
    kind TEXT NOT NULL,
    manifest TEXT NOT NULL,
    version TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    access TEXT NOT NULL DEFAULT 'admin' CHECK (access IN ('admin', 'all')),
    granted TEXT NOT NULL,
    repo_id TEXT REFERENCES plugin_repo(id) ON DELETE SET NULL,
    origin_repo_id TEXT,
    origin TEXT,
    installed_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    last_used_at TEXT,
    last_error TEXT,
    last_error_at TEXT,
    failures INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE plugin_data (
    plugin_id TEXT NOT NULL REFERENCES plugin(id) ON DELETE CASCADE,
    area TEXT NOT NULL,
    key TEXT NOT NULL,
    value BLOB NOT NULL,
    PRIMARY KEY (plugin_id, area, key)
);

CREATE TABLE plugin_scraper (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    enabled INTEGER NOT NULL CHECK (enabled IN (0, 1))
);

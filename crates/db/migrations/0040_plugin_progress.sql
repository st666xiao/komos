CREATE TABLE plugin_progress (
    user_id TEXT NOT NULL REFERENCES "user"(id) ON DELETE CASCADE,
    plugin_id TEXT NOT NULL REFERENCES plugin(id) ON DELETE CASCADE,
    item_id TEXT NOT NULL,
    item_title TEXT NOT NULL,
    cover_seen TEXT,
    chapter_id TEXT NOT NULL,
    chapter_title TEXT NOT NULL,
    page INTEGER NOT NULL,
    pages INTEGER NOT NULL CHECK (page BETWEEN 1 AND pages AND pages <= 2000),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    PRIMARY KEY (user_id, plugin_id, item_id)
);

CREATE INDEX plugin_progress_recent ON plugin_progress(user_id, plugin_id, updated_at DESC);
CREATE INDEX plugin_progress_plugin ON plugin_progress(plugin_id);

CREATE TABLE plugin_chapter_progress (
    user_id TEXT NOT NULL REFERENCES "user"(id) ON DELETE CASCADE,
    plugin_id TEXT NOT NULL REFERENCES plugin(id) ON DELETE CASCADE,
    item_id TEXT NOT NULL,
    chapter_id TEXT NOT NULL,
    page INTEGER NOT NULL,
    pages INTEGER NOT NULL CHECK (page BETWEEN 1 AND pages AND pages <= 2000),
    completed INTEGER NOT NULL CHECK (completed = (page = pages)),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    PRIMARY KEY (user_id, plugin_id, item_id, chapter_id)
);

CREATE INDEX plugin_chapter_progress_recent
    ON plugin_chapter_progress(user_id, plugin_id, item_id, updated_at DESC);
CREATE INDEX plugin_chapter_progress_plugin ON plugin_chapter_progress(plugin_id);

CREATE TABLE plugin_saved (
    plugin_id TEXT NOT NULL REFERENCES plugin(id) ON DELETE CASCADE,
    item_id TEXT NOT NULL,
    chapter_id TEXT NOT NULL,
    library_id TEXT NOT NULL REFERENCES library(id) ON DELETE CASCADE,
    series_id TEXT NOT NULL,
    book_id TEXT NOT NULL,
    saved_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    PRIMARY KEY (plugin_id, item_id, chapter_id)
);

CREATE INDEX plugin_saved_book ON plugin_saved(book_id);

-- EPUB bookmarks, highlights and notes: one row per entry.
-- Old `epub.annotations.<bookId>` preferences are moved in by the server on first use.
-- legacy_notes: notes an old client is known to have written for this entry (JSON array),
-- NULL when the entry never came from one. Rows with deleted = 1 are kept only so that a
-- stale old tab cannot bring a deleted entry back.
CREATE TABLE epub_annotation (
    user_id TEXT NOT NULL REFERENCES "user"(id) ON DELETE CASCADE,
    book_id TEXT NOT NULL REFERENCES book(id) ON DELETE CASCADE,
    id TEXT NOT NULL,
    data TEXT NOT NULL,
    legacy_notes TEXT,
    deleted INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    PRIMARY KEY (user_id, book_id, id)
);

CREATE INDEX idx_epub_annotation_book ON epub_annotation(book_id);

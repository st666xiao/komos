CREATE TABLE book_epub_metadata (
    book_id TEXT PRIMARY KEY REFERENCES book(id) ON DELETE CASCADE,
    patch_json TEXT NOT NULL
);

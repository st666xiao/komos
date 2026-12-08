CREATE TABLE epub_extension (
    book_id TEXT PRIMARY KEY REFERENCES book(id) ON DELETE CASCADE,
    payload TEXT NOT NULL CHECK(json_valid(payload)),
    cover_name TEXT
) STRICT;

CREATE TABLE epub_resource (
    book_id TEXT NOT NULL REFERENCES epub_extension(book_id) ON DELETE CASCADE,
    ordinal INTEGER NOT NULL,
    file_name TEXT NOT NULL,
    media_type TEXT NOT NULL,
    file_size INTEGER NOT NULL CHECK(file_size >= 0),
    spine INTEGER NOT NULL CHECK(spine IN (0,1)),
    PRIMARY KEY(book_id,ordinal)
) STRICT;

CREATE INDEX epub_resource_name ON epub_resource(book_id,file_name);

UPDATE media SET status='OUTDATED' WHERE media_type='application/epub+zip' AND status='READY';

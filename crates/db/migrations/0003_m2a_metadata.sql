-- Komga 1.30.1 BOOK_METADATA.NOTABLE_ENTITIES_LOCK.
ALTER TABLE book_metadata ADD COLUMN notable_entities_lock INTEGER NOT NULL DEFAULT 0;

-- Komga 1.30.1 BOOK_METADATA_NOTABLE_ENTITY.
CREATE TABLE book_notable_entity (
    book_id TEXT NOT NULL REFERENCES book(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    ord INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (book_id, kind, name)
);

-- Local provider cache, derived from the embedded root ComicInfo.xml (no direct Komga column).
-- The cache enables series refresh and book numbering without opening every archive again.
CREATE TABLE book_comicinfo (
    book_id TEXT PRIMARY KEY REFERENCES book(id) ON DELETE CASCADE,
    patch_json TEXT NOT NULL
);

-- Komga BOOK_METADATA_AGGREGATION plus its AUTHOR / NOTABLE_ENTITY / TAG associations.
CREATE TABLE series_book_metadata_aggregation (
    series_id TEXT PRIMARY KEY REFERENCES series(id) ON DELETE CASCADE,
    summary TEXT NOT NULL DEFAULT '',
    summary_number TEXT NOT NULL DEFAULT '',
    release_date TEXT,
    authors_json TEXT NOT NULL DEFAULT '[]',
    notable_entities_json TEXT NOT NULL DEFAULT '[]',
    tags_json TEXT NOT NULL DEFAULT '[]'
);

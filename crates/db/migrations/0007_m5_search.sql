-- Stable integer row IDs keep FTS aligned when SQLite compacts the catalog.
CREATE TABLE rr_book_search_document (
    id INTEGER PRIMARY KEY,
    book_id TEXT NOT NULL UNIQUE REFERENCES book(id) ON DELETE CASCADE,
    document TEXT NOT NULL
);

CREATE VIRTUAL TABLE rr_book_search_fts USING fts5(
    document,
    content='rr_book_search_document',
    content_rowid='id',
    tokenize='trigram'
);

CREATE TRIGGER rr_search_document_insert AFTER INSERT ON rr_book_search_document BEGIN
    INSERT INTO rr_book_search_fts(rowid,document) VALUES (NEW.id,NEW.document);
END;
CREATE TRIGGER rr_search_document_update AFTER UPDATE OF document ON rr_book_search_document BEGIN
    INSERT INTO rr_book_search_fts(rr_book_search_fts,rowid,document) VALUES ('delete',OLD.id,OLD.document);
    INSERT INTO rr_book_search_fts(rowid,document) VALUES (NEW.id,NEW.document);
END;
CREATE TRIGGER rr_search_document_delete AFTER DELETE ON rr_book_search_document BEGIN
    INSERT INTO rr_book_search_fts(rr_book_search_fts,rowid,document) VALUES ('delete',OLD.id,OLD.document);
END;

CREATE VIEW rr_book_search_source AS
SELECT b.id AS book_id, s.id AS series_id,
    concat_ws(char(10), b.name, bm.title, bm.isbn, s.name, sm.title, sm.title_sort, sm.publisher,
      (SELECT group_concat(title,char(10)) FROM series_alternate_title WHERE series_id=s.id),
      (SELECT group_concat(title,char(10)) FROM display_title WHERE entity='book' AND target_id=b.id),
      (SELECT group_concat(title,char(10)) FROM display_title WHERE entity='series' AND target_id=s.id),
      (SELECT group_concat(name,char(10)) FROM book_author WHERE book_id=b.id),
      (SELECT group_concat(tag,char(10)) FROM book_tag WHERE book_id=b.id),
      (SELECT group_concat(tag,char(10)) FROM series_tag WHERE series_id=s.id),
      (SELECT group_concat(name,char(10)) FROM book_notable_entity WHERE book_id=b.id)
    ) AS document
FROM book b
JOIN series s ON s.id=b.series_id
LEFT JOIN book_metadata bm ON bm.book_id=b.id
LEFT JOIN series_metadata sm ON sm.series_id=s.id;

-- Source triggers refresh the same projection in the metadata transaction.
-- An offline bulk import sets the marker and clears it in the same transaction.
CREATE TABLE rr_book_search_bulk (id INTEGER PRIMARY KEY CHECK (id=1));
CREATE VIEW rr_book_search_refresh AS SELECT book_id FROM rr_book_search_document WHERE 0;
CREATE TRIGGER rr_search_refresh INSTEAD OF INSERT ON rr_book_search_refresh
WHEN NOT EXISTS (SELECT 1 FROM rr_book_search_bulk)
BEGIN
    INSERT INTO rr_book_search_document(book_id,document)
    SELECT book_id,document FROM rr_book_search_source WHERE book_id=NEW.book_id
    ON CONFLICT(book_id) DO UPDATE SET document=excluded.document
    WHERE rr_book_search_document.document<>excluded.document;
END;

INSERT INTO rr_book_search_document(book_id,document)
SELECT book_id,document FROM rr_book_search_source;

CREATE TRIGGER rr_search_book_insert AFTER INSERT ON book BEGIN
    INSERT INTO rr_book_search_refresh VALUES (NEW.id);
END;
CREATE TRIGGER rr_search_book_update AFTER UPDATE OF name,series_id ON book
WHEN OLD.name IS NOT NEW.name OR OLD.series_id IS NOT NEW.series_id BEGIN
    INSERT INTO rr_book_search_refresh VALUES (NEW.id);
END;
CREATE TRIGGER rr_search_series_update AFTER UPDATE OF name ON series
WHEN OLD.name IS NOT NEW.name BEGIN
    INSERT INTO rr_book_search_refresh SELECT id FROM book WHERE series_id=NEW.id;
END;

CREATE TRIGGER rr_search_book_metadata_insert AFTER INSERT ON book_metadata BEGIN
    INSERT INTO rr_book_search_refresh SELECT NEW.book_id;
END;
CREATE TRIGGER rr_search_book_metadata_update AFTER UPDATE OF book_id,title,isbn ON book_metadata
WHEN OLD.book_id IS NOT NEW.book_id OR OLD.title IS NOT NEW.title OR OLD.isbn IS NOT NEW.isbn BEGIN
    INSERT INTO rr_book_search_refresh SELECT OLD.book_id WHERE OLD.book_id<>NEW.book_id;
    INSERT INTO rr_book_search_refresh SELECT NEW.book_id;
END;
CREATE TRIGGER rr_search_book_metadata_delete AFTER DELETE ON book_metadata BEGIN
    INSERT INTO rr_book_search_refresh SELECT OLD.book_id;
END;

CREATE TRIGGER rr_search_book_author_insert AFTER INSERT ON book_author BEGIN
    INSERT INTO rr_book_search_refresh SELECT NEW.book_id;
END;
CREATE TRIGGER rr_search_book_author_update AFTER UPDATE OF book_id,name,role ON book_author
WHEN OLD.book_id IS NOT NEW.book_id OR OLD.name IS NOT NEW.name OR OLD.role IS NOT NEW.role BEGIN
    INSERT INTO rr_book_search_refresh SELECT OLD.book_id WHERE OLD.book_id<>NEW.book_id;
    INSERT INTO rr_book_search_refresh SELECT NEW.book_id;
END;
CREATE TRIGGER rr_search_book_author_delete AFTER DELETE ON book_author BEGIN
    INSERT INTO rr_book_search_refresh SELECT OLD.book_id;
END;

CREATE TRIGGER rr_search_book_tag_insert AFTER INSERT ON book_tag BEGIN
    INSERT INTO rr_book_search_refresh SELECT NEW.book_id;
END;
CREATE TRIGGER rr_search_book_tag_update AFTER UPDATE OF book_id,tag ON book_tag
WHEN OLD.book_id IS NOT NEW.book_id OR OLD.tag IS NOT NEW.tag BEGIN
    INSERT INTO rr_book_search_refresh SELECT OLD.book_id WHERE OLD.book_id<>NEW.book_id;
    INSERT INTO rr_book_search_refresh SELECT NEW.book_id;
END;
CREATE TRIGGER rr_search_book_tag_delete AFTER DELETE ON book_tag BEGIN
    INSERT INTO rr_book_search_refresh SELECT OLD.book_id;
END;

CREATE TRIGGER rr_search_book_notable_entity_insert AFTER INSERT ON book_notable_entity BEGIN
    INSERT INTO rr_book_search_refresh SELECT NEW.book_id;
END;
CREATE TRIGGER rr_search_book_notable_entity_update AFTER UPDATE OF book_id,name,kind ON book_notable_entity
WHEN OLD.book_id IS NOT NEW.book_id OR OLD.name IS NOT NEW.name OR OLD.kind IS NOT NEW.kind BEGIN
    INSERT INTO rr_book_search_refresh SELECT OLD.book_id WHERE OLD.book_id<>NEW.book_id;
    INSERT INTO rr_book_search_refresh SELECT NEW.book_id;
END;
CREATE TRIGGER rr_search_book_notable_entity_delete AFTER DELETE ON book_notable_entity BEGIN
    INSERT INTO rr_book_search_refresh SELECT OLD.book_id;
END;

CREATE TRIGGER rr_search_series_metadata_insert AFTER INSERT ON series_metadata BEGIN
    INSERT INTO rr_book_search_refresh SELECT id FROM book WHERE series_id=NEW.series_id;
END;
CREATE TRIGGER rr_search_series_metadata_update AFTER UPDATE OF series_id,title,title_sort,publisher ON series_metadata
WHEN OLD.series_id IS NOT NEW.series_id OR OLD.title IS NOT NEW.title OR OLD.title_sort IS NOT NEW.title_sort OR OLD.publisher IS NOT NEW.publisher BEGIN
    INSERT INTO rr_book_search_refresh SELECT id FROM book WHERE series_id=OLD.series_id AND OLD.series_id<>NEW.series_id;
    INSERT INTO rr_book_search_refresh SELECT id FROM book WHERE series_id=NEW.series_id;
END;
CREATE TRIGGER rr_search_series_metadata_delete AFTER DELETE ON series_metadata BEGIN
    INSERT INTO rr_book_search_refresh SELECT id FROM book WHERE series_id=OLD.series_id;
END;

CREATE TRIGGER rr_search_series_alternate_title_insert AFTER INSERT ON series_alternate_title BEGIN
    INSERT INTO rr_book_search_refresh SELECT id FROM book WHERE series_id=NEW.series_id;
END;
CREATE TRIGGER rr_search_series_alternate_title_update AFTER UPDATE OF series_id,title ON series_alternate_title
WHEN OLD.series_id IS NOT NEW.series_id OR OLD.title IS NOT NEW.title BEGIN
    INSERT INTO rr_book_search_refresh SELECT id FROM book WHERE series_id=OLD.series_id AND OLD.series_id<>NEW.series_id;
    INSERT INTO rr_book_search_refresh SELECT id FROM book WHERE series_id=NEW.series_id;
END;
CREATE TRIGGER rr_search_series_alternate_title_delete AFTER DELETE ON series_alternate_title BEGIN
    INSERT INTO rr_book_search_refresh SELECT id FROM book WHERE series_id=OLD.series_id;
END;

CREATE TRIGGER rr_search_series_tag_insert AFTER INSERT ON series_tag BEGIN
    INSERT INTO rr_book_search_refresh SELECT id FROM book WHERE series_id=NEW.series_id;
END;
CREATE TRIGGER rr_search_series_tag_update AFTER UPDATE OF series_id,tag ON series_tag
WHEN OLD.series_id IS NOT NEW.series_id OR OLD.tag IS NOT NEW.tag BEGIN
    INSERT INTO rr_book_search_refresh SELECT id FROM book WHERE series_id=OLD.series_id AND OLD.series_id<>NEW.series_id;
    INSERT INTO rr_book_search_refresh SELECT id FROM book WHERE series_id=NEW.series_id;
END;
CREATE TRIGGER rr_search_series_tag_delete AFTER DELETE ON series_tag BEGIN
    INSERT INTO rr_book_search_refresh SELECT id FROM book WHERE series_id=OLD.series_id;
END;

CREATE TRIGGER rr_search_display_title_insert AFTER INSERT ON display_title BEGIN
    INSERT INTO rr_book_search_refresh SELECT NEW.target_id WHERE NEW.entity='book';
    INSERT INTO rr_book_search_refresh SELECT id FROM book WHERE NEW.entity='series' AND series_id=NEW.target_id;
END;
CREATE TRIGGER rr_search_display_title_update AFTER UPDATE OF target_id,entity,title ON display_title
WHEN OLD.target_id IS NOT NEW.target_id OR OLD.entity IS NOT NEW.entity OR OLD.title IS NOT NEW.title BEGIN
    INSERT INTO rr_book_search_refresh SELECT OLD.target_id WHERE OLD.entity='book'
        AND (OLD.target_id<>NEW.target_id OR OLD.entity<>NEW.entity);
    INSERT INTO rr_book_search_refresh SELECT id FROM book WHERE OLD.entity='series' AND series_id=OLD.target_id
        AND (OLD.target_id<>NEW.target_id OR OLD.entity<>NEW.entity);
    INSERT INTO rr_book_search_refresh SELECT NEW.target_id WHERE NEW.entity='book';
    INSERT INTO rr_book_search_refresh SELECT id FROM book WHERE NEW.entity='series' AND series_id=NEW.target_id;
END;
CREATE TRIGGER rr_search_display_title_delete AFTER DELETE ON display_title BEGIN
    INSERT INTO rr_book_search_refresh SELECT OLD.target_id WHERE OLD.entity='book';
    INSERT INTO rr_book_search_refresh SELECT id FROM book WHERE OLD.entity='series' AND series_id=OLD.target_id;
END;

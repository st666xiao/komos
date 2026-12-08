-- Internal scan order, independent of filesystem and wall-clock timestamps.
CREATE TABLE scan_clock (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    generation INTEGER NOT NULL
);
INSERT INTO scan_clock (id, generation) VALUES (1, 0);

ALTER TABLE library ADD COLUMN last_complete_scan INTEGER NOT NULL DEFAULT 0;
ALTER TABLE library ADD COLUMN last_scan_incomplete INTEGER NOT NULL DEFAULT 0
    CHECK (last_scan_incomplete IN (0, 1));
ALTER TABLE book ADD COLUMN deleted_scan INTEGER;

CREATE INDEX idx_book_deleted_scan ON book(library_id, deleted_scan) WHERE deleted_at IS NOT NULL;

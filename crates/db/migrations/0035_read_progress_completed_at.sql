-- When the book became completed. Triggers keep it right for every writer
-- (compat, Kobo, KOReader, Tachiyomi, progression and the Komga importer).
ALTER TABLE read_progress ADD COLUMN completed_at TEXT;

-- Older rows only have the last reading time, so this is an estimate.
UPDATE read_progress
SET completed_at = coalesce(strftime('%Y-%m-%dT%H:%M:%fZ', read_at), strftime('%Y-%m-%dT%H:%M:%fZ', updated_at))
WHERE completed <> 0;

CREATE INDEX idx_read_progress_user_completed_at
    ON read_progress(user_id, completed_at) WHERE completed_at IS NOT NULL;

-- A writer may supply completed_at itself, for example when copying a row.
CREATE TRIGGER read_progress_completed_insert AFTER INSERT ON read_progress
WHEN NEW.completed <> 0 AND NEW.completed_at IS NULL BEGIN
    UPDATE read_progress
    SET completed_at = coalesce(strftime('%Y-%m-%dT%H:%M:%fZ', NEW.read_at), strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
    WHERE book_id = NEW.book_id AND user_id = NEW.user_id;
END;

CREATE TRIGGER read_progress_completed_set AFTER UPDATE OF completed ON read_progress
WHEN NEW.completed <> 0 AND OLD.completed = 0 AND NEW.completed_at IS NULL BEGIN
    UPDATE read_progress
    SET completed_at = coalesce(strftime('%Y-%m-%dT%H:%M:%fZ', NEW.read_at), strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
    WHERE book_id = NEW.book_id AND user_id = NEW.user_id;
END;

CREATE TRIGGER read_progress_completed_clear AFTER UPDATE OF completed ON read_progress
WHEN NEW.completed = 0 AND NEW.completed_at IS NOT NULL BEGIN
    UPDATE read_progress SET completed_at = NULL
    WHERE book_id = NEW.book_id AND user_id = NEW.user_id;
END;

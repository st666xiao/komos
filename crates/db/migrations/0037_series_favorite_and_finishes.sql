-- Favourite series used to be one `seriesFavorite.<id>` preference each.
ALTER TABLE user_series_state ADD COLUMN favorite INTEGER NOT NULL DEFAULT 0;

INSERT INTO user_series_state(user_id, series_id, favorite)
SELECT p.user_id, s.id, 1
FROM user_pref p JOIN series s ON s.id = substr(p.key, length('seriesFavorite.') + 1)
WHERE p.key GLOB 'seriesFavorite.*' AND p.value = 'true'
ON CONFLICT(user_id, series_id) DO UPDATE SET favorite = 1;

DELETE FROM user_pref WHERE key GLOB 'seriesFavorite.*';

-- One row each time a book goes from unfinished to finished, so a reread counts again
-- and does not move the earlier month. read_progress only keeps the latest one.
CREATE TABLE read_finish (
    id INTEGER PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES "user"(id) ON DELETE CASCADE,
    book_id TEXT NOT NULL REFERENCES book(id) ON DELETE CASCADE,
    finished_at TEXT NOT NULL
);

CREATE INDEX idx_read_finish_user_time ON read_finish(user_id, finished_at);
CREATE INDEX idx_read_finish_book ON read_finish(book_id, user_id);

INSERT INTO read_finish(user_id, book_id, finished_at)
SELECT user_id, book_id, completed_at FROM read_progress WHERE completed_at IS NOT NULL;

-- The 0035 triggers fill completed_at in a nested update, which lands here too.
CREATE TRIGGER read_finish_insert AFTER INSERT ON read_progress
WHEN NEW.completed_at IS NOT NULL BEGIN
    INSERT INTO read_finish(user_id, book_id, finished_at)
    VALUES (NEW.user_id, NEW.book_id, NEW.completed_at);
END;

CREATE TRIGGER read_finish_set AFTER UPDATE OF completed_at ON read_progress
WHEN NEW.completed_at IS NOT NULL AND OLD.completed_at IS NULL BEGIN
    INSERT INTO read_finish(user_id, book_id, finished_at)
    VALUES (NEW.user_id, NEW.book_id, NEW.completed_at);
END;

-- Marking unread deletes the progress row. Within a day that is an undo; later it only
-- forgets where the reader was, and the finish stays in its month.
CREATE TRIGGER read_finish_undo AFTER DELETE ON read_progress
WHEN OLD.completed_at IS NOT NULL
 AND julianday(OLD.completed_at) > julianday('now') - 1 BEGIN
    DELETE FROM read_finish
    WHERE user_id = OLD.user_id AND book_id = OLD.book_id AND finished_at = OLD.completed_at;
END;

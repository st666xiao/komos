CREATE INDEX IF NOT EXISTS idx_read_progress_user_completed_read_at
    ON read_progress(user_id, completed, read_at DESC);

CREATE INDEX IF NOT EXISTS idx_read_progress_user_book
    ON read_progress(user_id, book_id);

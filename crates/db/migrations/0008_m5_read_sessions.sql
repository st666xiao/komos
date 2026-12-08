-- Legacy rows already represent a closed reading event.
-- During an open session, ended_at is the timestamp of the last recorded sample.
ALTER TABLE read_event ADD COLUMN active INTEGER NOT NULL DEFAULT 0;
ALTER TABLE read_event ADD COLUMN active_ms INTEGER;
ALTER TABLE read_event ADD COLUMN client_session_id TEXT;

CREATE UNIQUE INDEX idx_read_event_client_session
    ON read_event(user_id, book_id, client_session_id)
    WHERE client_session_id IS NOT NULL;
CREATE INDEX idx_read_event_user_recent ON read_event(user_id, ended_at DESC, id DESC);

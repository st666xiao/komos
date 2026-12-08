CREATE TABLE authentication_activity (
    id INTEGER PRIMARY KEY,
    user_id TEXT REFERENCES "user"(id) ON DELETE CASCADE,
    email TEXT,
    api_key_id TEXT,
    api_key_comment TEXT,
    ip TEXT,
    user_agent TEXT,
    success INTEGER NOT NULL,
    error TEXT,
    date_time TEXT NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f', 'now')),
    source TEXT
);
CREATE INDEX idx_authentication_activity_user ON authentication_activity(user_id, date_time DESC);
CREATE INDEX idx_authentication_activity_email ON authentication_activity(email, date_time DESC);
CREATE INDEX idx_authentication_activity_time ON authentication_activity(date_time DESC);

-- Guard session creation and cached Basic credentials against concurrent account changes.
ALTER TABLE "user" ADD COLUMN auth_revision INTEGER NOT NULL DEFAULT 0;

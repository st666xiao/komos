-- Library settings from the 1.30.1 DTO already have columns in 0001 and 0006.
CREATE TABLE server_setting (
    key TEXT PRIMARY KEY NOT NULL,
    value TEXT NOT NULL
);

CREATE TABLE announcements_read (
    user_id TEXT NOT NULL REFERENCES "user"(id) ON DELETE CASCADE,
    announcement_id TEXT NOT NULL,
    PRIMARY KEY (user_id, announcement_id)
);

ALTER TABLE komga_import_receipt ADD COLUMN settings_imported INTEGER NOT NULL DEFAULT 0;

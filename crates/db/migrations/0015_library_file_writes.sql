ALTER TABLE library ADD COLUMN allow_file_writes INTEGER NOT NULL DEFAULT 0
    CHECK (allow_file_writes IN (0, 1));

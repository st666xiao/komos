ALTER TABLE library ADD COLUMN last_scan_at TEXT;
ALTER TABLE library ADD COLUMN last_scan_status TEXT
    CHECK (last_scan_status IS NULL OR last_scan_status IN ('SUCCESS', 'INCOMPLETE', 'FAILED'));

ALTER TABLE job ADD COLUMN started_at_ms INTEGER;

-- Komga event IDs and optional book/series references outlive deleted content.
CREATE TABLE historical_event (
    id TEXT PRIMARY KEY NOT NULL,
    type TEXT NOT NULL,
    book_id TEXT,
    series_id TEXT,
    timestamp TEXT NOT NULL
);
CREATE INDEX historical_event_timestamp ON historical_event(timestamp);
CREATE TABLE historical_event_property (
    event_id TEXT NOT NULL REFERENCES historical_event(id) ON DELETE CASCADE,
    key TEXT NOT NULL,
    value TEXT NOT NULL,
    PRIMARY KEY (event_id, key)
);

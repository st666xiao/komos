-- Presence of generated videos from the configured Komga scraper.
CREATE TABLE ext_series_motion (
    series_id TEXT PRIMARY KEY REFERENCES series(id) ON DELETE CASCADE
);

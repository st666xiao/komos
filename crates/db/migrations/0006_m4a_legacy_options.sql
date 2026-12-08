-- Preserve imported library options for compatible catalogs and later format work.
-- These values do not grant writes to the book mount.
ALTER TABLE library ADD COLUMN scan_pdf INTEGER NOT NULL DEFAULT 0;
ALTER TABLE library ADD COLUMN scan_epub INTEGER NOT NULL DEFAULT 0;
ALTER TABLE library ADD COLUMN import_epub_book INTEGER NOT NULL DEFAULT 1;
ALTER TABLE library ADD COLUMN import_epub_series INTEGER NOT NULL DEFAULT 1;
ALTER TABLE library ADD COLUMN import_mylar_series INTEGER NOT NULL DEFAULT 1;
ALTER TABLE library ADD COLUMN repair_extensions INTEGER NOT NULL DEFAULT 0;
ALTER TABLE library ADD COLUMN convert_to_cbz INTEGER NOT NULL DEFAULT 0;
ALTER TABLE media ADD COLUMN epub_divina_compatible INTEGER NOT NULL DEFAULT 0;
ALTER TABLE media ADD COLUMN epub_is_kepub INTEGER NOT NULL DEFAULT 0;
ALTER TABLE series_book_metadata_aggregation ADD COLUMN created_at TEXT;
ALTER TABLE series_book_metadata_aggregation ADD COLUMN updated_at TEXT;

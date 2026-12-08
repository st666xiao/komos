INSERT INTO main.sync_point(id,user_id,api_key_id,created_date)
SELECT id,user_id,api_key_id,strftime('%Y-%m-%dT%H:%M:%fZ',created_date)
FROM legacy.sync_point WHERE user_id IN (SELECT id FROM main.user)
ON CONFLICT(id) DO NOTHING;

INSERT INTO main.sync_point_book(
    sync_point_id,book_id,book_created_date,book_last_modified_date,book_file_last_modified,
    book_file_size,book_file_hash,book_metadata_last_modified_date,
    book_read_progress_last_modified_date,book_thumbnail_id,synced
)
SELECT sync_point_id,book_id,strftime('%Y-%m-%dT%H:%M:%fZ',book_created_date),
       strftime('%Y-%m-%dT%H:%M:%fZ',book_last_modified_date),
       strftime('%Y-%m-%dT%H:%M:%fZ',book_file_last_modified),book_file_size,book_file_hash,
       strftime('%Y-%m-%dT%H:%M:%fZ',book_metadata_last_modified_date),
       strftime('%Y-%m-%dT%H:%M:%fZ',book_read_progress_last_modified_date),book_thumbnail_id,synced
FROM legacy.sync_point_book WHERE sync_point_id IN (SELECT id FROM main.sync_point)
ON CONFLICT DO NOTHING;

INSERT INTO main.sync_point_book_removed_synced
SELECT sync_point_id,book_id FROM legacy.sync_point_book_removed_synced
WHERE sync_point_id IN (SELECT id FROM main.sync_point) ON CONFLICT DO NOTHING;

INSERT INTO main.sync_point_readlist
SELECT sync_point_id,readlist_id,readlist_name,
       strftime('%Y-%m-%dT%H:%M:%fZ',readlist_created_date),
       strftime('%Y-%m-%dT%H:%M:%fZ',readlist_last_modified_date),synced
FROM legacy.sync_point_readlist WHERE sync_point_id IN (SELECT id FROM main.sync_point)
ON CONFLICT DO NOTHING;

INSERT INTO main.sync_point_readlist_book
SELECT sync_point_id,readlist_id,book_id FROM legacy.sync_point_readlist_book l
WHERE EXISTS (SELECT 1 FROM main.sync_point_readlist r
    WHERE r.sync_point_id=l.sync_point_id AND r.readlist_id=l.readlist_id)
ON CONFLICT DO NOTHING;

INSERT INTO main.sync_point_readlist_removed_synced
SELECT sync_point_id,readlist_id FROM legacy.sync_point_readlist_removed_synced
WHERE sync_point_id IN (SELECT id FROM main.sync_point) ON CONFLICT DO NOTHING;

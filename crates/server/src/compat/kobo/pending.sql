WITH books AS (
    SELECT current.book_id AS id,current.book_created_date AS created,
           current.book_file_last_modified AS modified,
           CASE
               WHEN previous.book_id IS NULL THEN 0
               WHEN current.book_file_last_modified IS NOT previous.book_file_last_modified
                    OR current.book_file_size <> previous.book_file_size
                    OR current.book_file_hash <> previous.book_file_hash
                    OR current.book_metadata_last_modified_date IS NOT previous.book_metadata_last_modified_date
                    OR current.book_thumbnail_id IS NOT previous.book_thumbnail_id THEN 1
               WHEN current.book_read_progress_last_modified_date IS NOT previous.book_read_progress_last_modified_date THEN 3
           END AS kind
    FROM sync_point_book current LEFT JOIN sync_point_book previous
        ON previous.sync_point_id=?2 AND previous.book_id=current.book_id
    WHERE current.sync_point_id=?1 AND NOT current.synced
), tags AS (
    SELECT current.readlist_id AS id,current.readlist_name AS name,current.readlist_created_date AS created,
           current.readlist_last_modified_date AS modified,
           CASE
               WHEN previous.readlist_id IS NULL THEN 4
               WHEN current.readlist_last_modified_date IS NOT previous.readlist_last_modified_date
                    OR current.readlist_name <> previous.readlist_name
                    OR EXISTS (
                        SELECT book_id FROM sync_point_readlist_book WHERE sync_point_id=?1 AND readlist_id=current.readlist_id
                        EXCEPT SELECT book_id FROM sync_point_readlist_book WHERE sync_point_id=?2 AND readlist_id=current.readlist_id
                    )
                    OR EXISTS (
                        SELECT book_id FROM sync_point_readlist_book WHERE sync_point_id=?2 AND readlist_id=current.readlist_id
                        EXCEPT SELECT book_id FROM sync_point_readlist_book WHERE sync_point_id=?1 AND readlist_id=current.readlist_id
                    ) THEN 5
           END AS kind
    FROM sync_point_readlist current LEFT JOIN sync_point_readlist previous
        ON previous.sync_point_id=?2 AND previous.readlist_id=current.readlist_id
    WHERE current.sync_point_id=?1 AND NOT current.synced
)
SELECT kind,id,created,modified,NULL AS name FROM books WHERE kind IS NOT NULL
UNION ALL
SELECT 2,b.book_id,b.book_created_date,b.book_file_last_modified,NULL
FROM sync_point_book b
WHERE b.sync_point_id=?2 AND NOT EXISTS (
    SELECT 1 FROM sync_point_book c WHERE c.sync_point_id=?1 AND c.book_id=b.book_id
) AND NOT EXISTS (
    SELECT 1 FROM sync_point_book_removed_synced r WHERE r.sync_point_id=?1 AND r.book_id=b.book_id
)
UNION ALL
SELECT kind,id,created,modified,name FROM tags WHERE kind IS NOT NULL
UNION ALL
SELECT 6,l.readlist_id,l.readlist_created_date,l.readlist_last_modified_date,l.readlist_name
FROM sync_point_readlist l
WHERE l.sync_point_id=?2 AND NOT EXISTS (
    SELECT 1 FROM sync_point_readlist c WHERE c.sync_point_id=?1 AND c.readlist_id=l.readlist_id
) AND NOT EXISTS (
    SELECT 1 FROM sync_point_readlist_removed_synced r WHERE r.sync_point_id=?1 AND r.readlist_id=l.readlist_id
)
ORDER BY kind,id LIMIT ?3

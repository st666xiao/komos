INSERT INTO main.series_metadata (
    series_id, status, title, title_sort, summary, reading_direction,
    publisher, age_rating, language, total_book_count,
    status_lock, title_lock, title_sort_lock, summary_lock,
    reading_direction_lock, publisher_lock, age_rating_lock, language_lock,
    genres_lock, tags_lock, total_book_count_lock, sharing_labels_lock,
    links_lock, alternate_titles_lock, created_at, updated_at
)
SELECT
    sm.SERIES_ID,
    sm.STATUS,
    sm.TITLE,
    sm.TITLE_SORT,
    sm.SUMMARY,
    sm.READING_DIRECTION,
    sm.PUBLISHER,
    sm.AGE_RATING,
    sm.LANGUAGE,
    sm.TOTAL_BOOK_COUNT,
    COALESCE(sm.STATUS_LOCK, 0) <> 0,
    COALESCE(sm.TITLE_LOCK, 0) <> 0,
    COALESCE(sm.TITLE_SORT_LOCK, 0) <> 0,
    COALESCE(sm.SUMMARY_LOCK, 0) <> 0,
    COALESCE(sm.READING_DIRECTION_LOCK, 0) <> 0,
    COALESCE(sm.PUBLISHER_LOCK, 0) <> 0,
    COALESCE(sm.AGE_RATING_LOCK, 0) <> 0,
    COALESCE(sm.LANGUAGE_LOCK, 0) <> 0,
    COALESCE(sm.GENRES_LOCK, 0) <> 0,
    COALESCE(sm.TAGS_LOCK, 0) <> 0,
    COALESCE(sm.TOTAL_BOOK_COUNT_LOCK, 0) <> 0,
    COALESCE(sm.SHARING_LABELS_LOCK, 0) <> 0,
    COALESCE(sm.LINKS_LOCK, 0) <> 0,
    COALESCE(sm.ALTERNATE_TITLES_LOCK, 0) <> 0,
    strftime('%Y-%m-%dT%H:%M:%fZ', sm.CREATED_DATE),
    strftime('%Y-%m-%dT%H:%M:%fZ', sm.LAST_MODIFIED_DATE)
FROM legacy.SERIES_METADATA AS sm
JOIN main.series AS s ON s.id = sm.SERIES_ID;

INSERT INTO main.series_metadata (
    series_id, status, title, title_sort, summary, reading_direction,
    publisher, age_rating, language, total_book_count,
    status_lock, title_lock, title_sort_lock, summary_lock,
    reading_direction_lock, publisher_lock, age_rating_lock, language_lock,
    genres_lock, tags_lock, total_book_count_lock, sharing_labels_lock,
    links_lock, alternate_titles_lock, created_at, updated_at
)
SELECT
    s.id,
    'ONGOING',
    s.name,
    s.name,
    '',
    NULL,
    '',
    NULL,
    '',
    NULL,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    strftime('%Y-%m-%dT%H:%M:%fZ', s.created_at),
    strftime('%Y-%m-%dT%H:%M:%fZ', s.updated_at)
FROM main.series AS s
WHERE NOT EXISTS (
    SELECT 1
    FROM legacy.SERIES_METADATA AS sm
    WHERE sm.SERIES_ID = s.id
);

INSERT INTO main.book_metadata (
    book_id, title, summary, number, number_sort, release_date, isbn,
    title_lock, summary_lock, number_lock, number_sort_lock,
    release_date_lock, authors_lock, tags_lock, isbn_lock, links_lock,
    created_at, updated_at
)
SELECT
    bm.BOOK_ID,
    bm.TITLE,
    bm.SUMMARY,
    bm.NUMBER,
    CASE
        WHEN bm.NUMBER_SORT IS NULL THEN 0.0
        WHEN bm.NUMBER_SORT <> bm.NUMBER_SORT THEN 0.0
        WHEN bm.NUMBER_SORT > 1.7976931348623157e308 THEN 0.0
        WHEN bm.NUMBER_SORT < -1.7976931348623157e308 THEN 0.0
        ELSE bm.NUMBER_SORT
    END,
    CASE
        WHEN bm.RELEASE_DATE IS NULL THEN NULL
        WHEN bm.RELEASE_DATE GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'
             AND strftime('%Y-%m-%d', bm.RELEASE_DATE) = bm.RELEASE_DATE
        THEN bm.RELEASE_DATE
        ELSE NULL
    END,
    bm.ISBN,
    COALESCE(bm.TITLE_LOCK, 0) <> 0,
    COALESCE(bm.SUMMARY_LOCK, 0) <> 0,
    COALESCE(bm.NUMBER_LOCK, 0) <> 0,
    COALESCE(bm.NUMBER_SORT_LOCK, 0) <> 0,
    COALESCE(bm.RELEASE_DATE_LOCK, 0) <> 0,
    COALESCE(bm.AUTHORS_LOCK, 0) <> 0,
    COALESCE(bm.TAGS_LOCK, 0) <> 0,
    COALESCE(bm.ISBN_LOCK, 0) <> 0,
    COALESCE(bm.LINKS_LOCK, 0) <> 0,
    strftime('%Y-%m-%dT%H:%M:%fZ', bm.CREATED_DATE),
    strftime('%Y-%m-%dT%H:%M:%fZ', bm.LAST_MODIFIED_DATE)
FROM legacy.BOOK_METADATA AS bm
JOIN main.book AS b ON b.id = bm.BOOK_ID;

INSERT INTO main.book_metadata (
    book_id, title, summary, number, number_sort, release_date, isbn,
    title_lock, summary_lock, number_lock, number_sort_lock,
    release_date_lock, authors_lock, tags_lock, isbn_lock, links_lock,
    created_at, updated_at
)
SELECT
    b.id,
    b.name,
    '',
    CAST(b.number AS text),
    b.number,
    NULL,
    '',
    0, 0, 0, 0, 0, 0, 0, 0, 0,
    strftime('%Y-%m-%dT%H:%M:%fZ', b.created_at),
    strftime('%Y-%m-%dT%H:%M:%fZ', b.updated_at)
FROM main.book AS b
WHERE NOT EXISTS (
    SELECT 1
    FROM legacy.BOOK_METADATA AS bm
    WHERE bm.BOOK_ID = b.id
);

INSERT INTO main.series_genre (series_id, genre)
SELECT
    sg.SERIES_ID,
    lower(trim(sg.GENRE))
FROM legacy.SERIES_METADATA_GENRE AS sg
JOIN main.series AS s ON s.id = sg.SERIES_ID
WHERE trim(sg.GENRE) <> ''
GROUP BY sg.SERIES_ID, lower(trim(sg.GENRE))
ORDER BY MIN(sg.rowid);

INSERT INTO main.series_tag (series_id, tag)
SELECT
    st.SERIES_ID,
    lower(trim(st.TAG))
FROM legacy.SERIES_METADATA_TAG AS st
JOIN main.series AS s ON s.id = st.SERIES_ID
WHERE trim(st.TAG) <> ''
GROUP BY st.SERIES_ID, lower(trim(st.TAG))
ORDER BY MIN(st.rowid);

INSERT INTO main.series_sharing_label (series_id, label)
SELECT
    sh.SERIES_ID,
    lower(trim(sh.LABEL))
FROM legacy.SERIES_METADATA_SHARING AS sh
JOIN main.series AS s ON s.id = sh.SERIES_ID
WHERE trim(sh.LABEL) <> ''
  AND lower(trim(sh.LABEL)) <> '不想看'
GROUP BY sh.SERIES_ID, lower(trim(sh.LABEL))
ORDER BY MIN(sh.rowid);

UPDATE main.series_metadata AS m
SET sharing_labels_lock = 0
WHERE m.sharing_labels_lock <> 0
  AND EXISTS (
      SELECT 1
      FROM legacy.SERIES_METADATA_SHARING AS sh
      WHERE sh.SERIES_ID = m.series_id
        AND lower(trim(sh.LABEL)) = '不想看'
  )
  AND NOT EXISTS (
      SELECT 1
      FROM main.series_sharing_label AS sl
      WHERE sl.series_id = m.series_id
  );

WITH link_src AS (
    SELECT
        SERIES_ID,
        LABEL,
        URL,
        MIN(rowid) AS first_rowid
    FROM legacy.SERIES_METADATA_LINK
    GROUP BY SERIES_ID, LABEL, URL
),
link_ord AS (
    SELECT
        SERIES_ID,
        LABEL,
        URL,
        ROW_NUMBER() OVER (
            PARTITION BY SERIES_ID
            ORDER BY first_rowid
        ) - 1 AS ord
    FROM link_src
)
INSERT INTO main.series_link (series_id, label, url, ord)
SELECT
    l.SERIES_ID,
    l.LABEL,
    l.URL,
    l.ord
FROM link_ord AS l
JOIN main.series AS s ON s.id = l.SERIES_ID;

WITH alt_src AS (
    SELECT
        SERIES_ID,
        LABEL,
        TITLE,
        MIN(rowid) AS first_rowid
    FROM legacy.SERIES_METADATA_ALTERNATE_TITLE
    GROUP BY SERIES_ID, LABEL, TITLE
),
alt_ord AS (
    SELECT
        SERIES_ID,
        LABEL,
        TITLE,
        ROW_NUMBER() OVER (
            PARTITION BY SERIES_ID
            ORDER BY first_rowid
        ) - 1 AS ord
    FROM alt_src
)
INSERT INTO main.series_alternate_title (series_id, label, title, ord)
SELECT
    a.SERIES_ID,
    a.LABEL,
    a.TITLE,
    a.ord
FROM alt_ord AS a
JOIN main.series AS s ON s.id = a.SERIES_ID;

WITH author_src AS (
    SELECT
        BOOK_ID,
        trim(NAME) AS name,
        ROLE,
        MIN(rowid) AS first_rowid
    FROM legacy.BOOK_METADATA_AUTHOR
    WHERE trim(NAME) <> ''
    GROUP BY BOOK_ID, trim(NAME), ROLE
),
author_ord AS (
    SELECT
        BOOK_ID,
        name,
        ROLE,
        ROW_NUMBER() OVER (
            PARTITION BY BOOK_ID
            ORDER BY first_rowid
        ) - 1 AS ord
    FROM author_src
)
INSERT INTO main.book_author (book_id, name, role, ord)
SELECT
    a.BOOK_ID,
    a.name,
    a.ROLE,
    a.ord
FROM author_ord AS a
JOIN main.book AS b ON b.id = a.BOOK_ID;

INSERT INTO main.book_tag (book_id, tag)
SELECT
    bt.BOOK_ID,
    lower(trim(bt.TAG))
FROM legacy.BOOK_METADATA_TAG AS bt
JOIN main.book AS b ON b.id = bt.BOOK_ID
WHERE trim(bt.TAG) <> ''
GROUP BY bt.BOOK_ID, lower(trim(bt.TAG))
ORDER BY MIN(bt.rowid);

WITH book_link_src AS (
    SELECT
        BOOK_ID,
        LABEL,
        URL,
        MIN(rowid) AS first_rowid
    FROM legacy.BOOK_METADATA_LINK
    GROUP BY BOOK_ID, LABEL, URL
),
book_link_ord AS (
    SELECT
        BOOK_ID,
        LABEL,
        URL,
        ROW_NUMBER() OVER (
            PARTITION BY BOOK_ID
            ORDER BY first_rowid
        ) - 1 AS ord
    FROM book_link_src
)
INSERT INTO main.book_link (book_id, label, url, ord)
SELECT
    l.BOOK_ID,
    l.LABEL,
    l.URL,
    l.ord
FROM book_link_ord AS l
JOIN main.book AS b ON b.id = l.BOOK_ID;

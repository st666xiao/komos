INSERT INTO user_book_state(user_id,book_id,favorite,want,updated_at)
SELECT o.id,rb.book_id,MAX(trim(r.name)='♥ 喜欢'),MAX(trim(r.name)='想读'),
  MAX(strftime('%Y-%m-%dT%H:%M:%fZ',r.last_modified_date))
FROM legacy.readlist_book rb JOIN legacy.readlist r ON r.id=rb.readlist_id
CROSS JOIN import_owner o WHERE trim(r.name) IN ('♥ 喜欢','想读') GROUP BY o.id,rb.book_id;

CREATE TEMP VIEW import_hidden_snapshot AS
SELECT p.user_id,s.id AS series_id,
  CASE WHEN json_valid(p.value) THEN p.value ELSE '{}' END AS value
FROM legacy.client_settings_user p JOIN main.series s
  ON lower(s.id)=lower(substr(p.key,length('komga.nextui.hidden.')+1))
WHERE p.key LIKE 'komga.nextui.hidden.%';

INSERT INTO user_series_state(user_id,series_id,hidden,want)
SELECT st.user_id,b.series_id,0,1 FROM user_book_state st JOIN book b ON b.id=st.book_id
WHERE st.want GROUP BY st.user_id,b.series_id;

INSERT INTO user_series_state(user_id,series_id,hidden)
SELECT p.user_id,p.series_id,1 FROM import_hidden_snapshot p
UNION
SELECT us.user_id,sh.series_id,1 FROM legacy.user_sharing us CROSS JOIN legacy.series_metadata_sharing sh
WHERE trim(us.label)='不想看' AND us.allow=0 AND trim(sh.label)='不想看'
UNION
SELECT o.id,sh.series_id,1 FROM import_owner o CROSS JOIN legacy.series_metadata_sharing sh
WHERE trim(sh.label)='不想看'
  AND NOT EXISTS(SELECT 1 FROM legacy.user_sharing u WHERE trim(u.label)='不想看' AND u.allow=0)
  AND NOT EXISTS(SELECT 1 FROM import_hidden_snapshot snap WHERE snap.series_id=sh.series_id)
ON CONFLICT(user_id,series_id) DO UPDATE SET hidden=1;

INSERT INTO series_sharing_label(series_id,label)
SELECT DISTINCT p.series_id,lower(trim(j.value))
FROM import_hidden_snapshot p JOIN json_each(p.value,'$.labels') j
WHERE j.type='text' AND trim(j.value)<>'' AND trim(j.value)<>'不想看'
ON CONFLICT(series_id,label) DO NOTHING;

UPDATE series_metadata SET sharing_labels_lock=1
WHERE EXISTS (
  SELECT 1 FROM import_hidden_snapshot p JOIN json_each(p.value,'$.labels') j
  WHERE p.series_id=series_metadata.series_id AND j.type='text' AND trim(j.value)<>'' AND trim(j.value)<>'不想看'
);

CREATE TEMP TABLE import_pin AS
SELECT p.user_id,
  CASE WHEN j.type='object' THEN json_extract(j.value,'$.b') END AS book_id,
  CASE WHEN j.type='object' THEN json_extract(j.value,'$.p') END AS page,
  CASE WHEN j.type='object' THEN
    CASE WHEN json_type(j.value,'$.t')='integer' AND json_extract(j.value,'$.t')>0
      THEN strftime('%Y-%m-%dT%H:%M:%fZ',json_extract(j.value,'$.t')/1000.0,'unixepoch') END
  END AS created_at,
  0 AS valid
FROM legacy.client_settings_user p JOIN json_each(CASE WHEN json_valid(p.value) THEN CASE WHEN json_type(p.value)='array' THEN p.value ELSE '[]' END ELSE '[]' END) j
WHERE p.key='readingroom.pages.pinned';

UPDATE import_pin AS p SET valid=1
WHERE typeof(p.page)='integer' AND p.page>=1 AND EXISTS(
    SELECT 1 FROM book b LEFT JOIN media m ON m.book_id=b.id
    WHERE b.id=p.book_id AND b.deleted_at IS NULL AND (m.page_count IS NULL OR m.page_count=0 OR p.page<=m.page_count)
);

INSERT INTO pinned_page(user_id,book_id,page,created_at)
SELECT user_id,book_id,page,COALESCE(MAX(created_at),strftime('%Y-%m-%dT%H:%M:%fZ','now'))
FROM import_pin WHERE valid GROUP BY user_id,book_id,page;

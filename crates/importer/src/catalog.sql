INSERT INTO library (
  id,name,root,scan_interval,scan_on_startup,scan_force_modified_time,
  scan_cbx,oneshots_directory,series_cover,empty_trash_after_scan,hash_files,
  hash_pages,hash_koreader,analyze_dimensions,import_comicinfo_book,import_comicinfo_series,
  import_comicinfo_series_append_volume,import_comicinfo_collection,import_comicinfo_readlist,
  import_local_artwork,import_barcode_isbn,scan_pdf,scan_epub,import_epub_book,import_epub_series,
  import_mylar_series,repair_extensions,convert_to_cbz,unavailable_at,created_at,updated_at
)
SELECT l.id,l.name,p.path,l.scan_interval,l.scan_startup,l.scan_force_modified_time,
  l.scan_cbx,l.oneshots_directory,l.series_cover,l.empty_trash_after_scan,l.hash_files,
  l.hash_pages,l.hash_koreader,l.analyze_dimensions,l.import_comicinfo_book,l.import_comicinfo_series,
  l.import_comicinfo_series_append_volume,l.import_comicinfo_collection,l.import_comicinfo_readlist,
  l.import_local_artwork,l.import_barcode_isbn,l.scan_pdf,l.scan_epub,l.import_epub_book,l.import_epub_series,
  l.import_mylar_series,l.repair_extensions,l.convert_to_cbz,strftime('%Y-%m-%dT%H:%M:%fZ',l.unavailable_date),
  strftime('%Y-%m-%dT%H:%M:%fZ',l.created_date),strftime('%Y-%m-%dT%H:%M:%fZ',l.last_modified_date)
FROM legacy.library l JOIN import_path p ON p.kind='library' AND p.id=l.id;

INSERT INTO library_exclusion(library_id,pattern)
SELECT DISTINCT library_id,exclusion FROM legacy.library_exclusions;

INSERT INTO series(id,library_id,name,path,file_last_modified,book_count,oneshot,deleted_at,created_at,updated_at)
SELECT s.id,s.library_id,s.name,p.path,strftime('%Y-%m-%dT%H:%M:%fZ',s.file_last_modified),
  s.book_count,s.oneshot,strftime('%Y-%m-%dT%H:%M:%fZ',s.deleted_date),
  strftime('%Y-%m-%dT%H:%M:%fZ',s.created_date),strftime('%Y-%m-%dT%H:%M:%fZ',s.last_modified_date)
FROM legacy.series s JOIN import_path p ON p.kind='series' AND p.id=s.id;

INSERT INTO book(id,series_id,library_id,name,path,number,file_size,file_hash,file_hash_koreader,
  file_last_modified,oneshot,deleted_at,created_at,updated_at)
SELECT b.id,b.series_id,b.library_id,b.name,p.path,b.number,b.file_size,b.file_hash,b.file_hash_koreader,
  strftime('%Y-%m-%dT%H:%M:%fZ',b.file_last_modified),b.oneshot,strftime('%Y-%m-%dT%H:%M:%fZ',b.deleted_date),
  strftime('%Y-%m-%dT%H:%M:%fZ',b.created_date),strftime('%Y-%m-%dT%H:%M:%fZ',b.last_modified_date)
FROM legacy.book b JOIN import_path p ON p.kind='book' AND p.id=b.id;

INSERT INTO media(book_id,media_type,status,comment,page_count,epub_divina_compatible,epub_is_kepub,created_at,updated_at)
SELECT book_id,media_type,status,comment,page_count,epub_divina_compatible,epub_is_kepub,
  strftime('%Y-%m-%dT%H:%M:%fZ',created_date),strftime('%Y-%m-%dT%H:%M:%fZ',last_modified_date)
FROM legacy.media;

INSERT INTO book_page(book_id,page_number,file_name,media_type,width,height,file_size,file_hash,hash_version)
SELECT book_id,number+1,file_name,media_type,width,height,file_size,coalesce(file_hash,''),
  CASE WHEN coalesce(file_hash,'')<>'' THEN 'komga-legacy' END
FROM legacy.media_page;

INSERT INTO collection(id,name,ordered,series_count,created_at,updated_at)
SELECT c.id,c.name,c.ordered,(SELECT count(*) FROM legacy.collection_series cs WHERE cs.collection_id=c.id),
  strftime('%Y-%m-%dT%H:%M:%fZ',c.created_date),strftime('%Y-%m-%dT%H:%M:%fZ',c.last_modified_date)
FROM legacy.collection c;

INSERT INTO collection_series(collection_id,series_id,position)
SELECT collection_id,series_id,number FROM legacy.collection_series;

INSERT INTO readlist(id,name,summary,ordered,book_count,created_at,updated_at)
SELECT r.id,r.name,r.summary,r.ordered,(SELECT count(*) FROM legacy.readlist_book rb WHERE rb.readlist_id=r.id),
  strftime('%Y-%m-%dT%H:%M:%fZ',r.created_date),strftime('%Y-%m-%dT%H:%M:%fZ',r.last_modified_date)
FROM legacy.readlist r WHERE trim(r.name) NOT IN ('♥ 喜欢','想读');

INSERT INTO readlist_book(readlist_id,book_id,position)
SELECT rb.readlist_id,rb.book_id,rb.number FROM legacy.readlist_book rb JOIN main.readlist r ON r.id=rb.readlist_id;

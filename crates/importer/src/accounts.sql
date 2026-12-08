INSERT INTO "user"(id,email,password_hash,shared_all_libraries,age_restriction,age_restriction_allow_only,created_at,updated_at)
SELECT id,email,password,shared_all_libraries,age_restriction,age_restriction_allow_only,
 strftime('%Y-%m-%dT%H:%M:%fZ',created_date),strftime('%Y-%m-%dT%H:%M:%fZ',last_modified_date)
FROM legacy."USER";

INSERT INTO user_role(user_id,role)
SELECT user_id,role FROM legacy.user_role;

INSERT INTO user_library_access(user_id,library_id)
SELECT user_id,library_id FROM legacy.user_library_sharing;

INSERT INTO user_label_restriction(user_id,label,allow)
SELECT user_id,label,allow FROM legacy.user_sharing WHERE NOT (trim(label)='不想看' AND allow=0);

INSERT INTO api_key(id,user_id,key_hash,comment,created_at,updated_at)
SELECT id,user_id,api_key,comment,strftime('%Y-%m-%dT%H:%M:%fZ',created_date),
 strftime('%Y-%m-%dT%H:%M:%fZ',last_modified_date)
FROM legacy.user_api_key;

INSERT INTO read_progress(book_id,user_id,page,completed,device_id,device_name,read_at,created_at,updated_at)
SELECT r.book_id,r.user_id,CASE WHEN m.media_type='application/epub+zip' THEN r.page
       WHEN m.page_count>0 THEN min(m.page_count,max(1,r.page)) ELSE max(1,r.page) END,
 r.completed,coalesce(r.device_id,''),coalesce(r.device_name,''),
 strftime('%Y-%m-%dT%H:%M:%fZ',coalesce(r.read_date,r.last_modified_date)),
 strftime('%Y-%m-%dT%H:%M:%fZ',r.created_date),strftime('%Y-%m-%dT%H:%M:%fZ',r.last_modified_date)
FROM legacy.read_progress r LEFT JOIN main.media m ON m.book_id=r.book_id;

INSERT INTO global_pref(key,value,allow_unauthorized)
SELECT key,value,allow_unauthorized FROM legacy.client_settings_global;

INSERT INTO user_pref(user_id,key,value)
SELECT user_id,key,value FROM legacy.client_settings_user
WHERE key NOT LIKE 'komga.nextui.hidden.%' AND key <> 'readingroom.pages.pinned';

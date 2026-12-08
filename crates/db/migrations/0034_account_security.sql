ALTER TABLE api_key ADD COLUMN last_used_at TEXT;

-- Login history only keeps about a month, so older use stays unknown.
UPDATE api_key SET last_used_at = used.last_used_at
FROM (
    SELECT api_key_id, user_id, strftime('%Y-%m-%dT%H:%M:%fZ', max(date_time)) AS last_used_at
    FROM authentication_activity
    WHERE success AND api_key_id IS NOT NULL
    GROUP BY api_key_id, user_id
) AS used
WHERE used.api_key_id = api_key.id AND used.user_id = api_key.user_id;

-- Part of the remember-me signature. The empty default keeps existing cookies valid.
ALTER TABLE "user" ADD COLUMN remember_me_salt TEXT NOT NULL DEFAULT '';

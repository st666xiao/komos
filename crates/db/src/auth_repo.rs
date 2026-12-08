use crate::DbPools;
use komga_core::{AppError, AppResult, AuthUser, Role};
use sqlx::SqliteConnection;

#[derive(Debug, Clone)]
pub struct UserRecord {
    pub user: AuthUser,
    pub password_hash: String,
    pub remember_me_salt: String,
}

pub struct ApiKeyRecord {
    pub id: String,
    pub user_id: String,
    pub comment: String,
    pub created_at: String,
}

pub struct ApiKeyUse {
    pub id: String,
    pub last_used_at: Option<String>,
}

pub struct ApiKeyIdentity {
    pub user: AuthUser,
    pub id: String,
    pub comment: String,
    /// The stored last use is old enough to be written again.
    pub use_is_stale: bool,
}

#[derive(Debug, Clone)]
pub struct AuthRepo {
    pools: DbPools,
    events: komga_core::events::EventBus,
}

const CLEANUP_BATCH_SIZE: i64 = 5_000;
const API_KEY_USE_INTERVAL: &str = "-5 minutes";

type UserRow = (
    String,
    String,
    String,
    bool,
    Option<i64>,
    Option<bool>,
    bool,
    i64,
    String,
);

const SELECT_USER: &str = "SELECT id,email,password_hash,shared_all_libraries,
    age_restriction,age_restriction_allow_only,disabled,auth_revision,remember_me_salt FROM user";

impl AuthRepo {
    pub fn new(pools: DbPools) -> Self {
        Self::with_events(pools, Default::default())
    }

    pub fn with_events(pools: DbPools, events: komga_core::events::EventBus) -> Self {
        Self { pools, events }
    }

    fn expire_sse(&self, user_id: &str, session: Option<&str>) {
        self.events
            .publish(komga_core::events::Event::session_expired(user_id, session));
    }

    pub async fn count_users(&self) -> AppResult<i64> {
        sqlx::query_scalar("SELECT count(*) FROM user")
            .fetch_one(&self.pools.reader)
            .await
            .map_err(db_err)
    }

    pub async fn create_user(
        &self,
        id: &str,
        email: &str,
        password_hash: &str,
        roles: &[Role],
        shared_all_libraries: bool,
    ) -> AppResult<AuthUser> {
        self.create_account(
            AuthUser {
                id: id.into(),
                email: email.into(),
                roles: roles.to_vec(),
                shared_all_libraries,
                shared_library_ids: Vec::new(),
                age_restriction: None,
                age_restriction_allow_only: None,
                disabled: false,
                auth_revision: 0,
                labels_allow: Vec::new(),
                labels_exclude: Vec::new(),
            },
            password_hash,
            false,
        )
        .await
    }

    pub async fn create_account(
        &self,
        mut user: AuthUser,
        password_hash: &str,
        claim: bool,
    ) -> AppResult<AuthUser> {
        let mut tx = self
            .pools
            .writer
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(db_err)?;
        if claim
            && sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM user)")
                .fetch_one(&mut *tx)
                .await
                .map_err(db_err)?
        {
            return Err(AppError::BadRequest(
                "This server has already been claimed".into(),
            ));
        }
        sqlx::query(
            "INSERT INTO user(id,email,password_hash,shared_all_libraries,age_restriction,age_restriction_allow_only)
             VALUES (?,?,?,?,?,?)",
        )
        .bind(&user.id)
        .bind(&user.email)
        .bind(password_hash)
        .bind(user.shared_all_libraries)
        .bind(user.age_restriction)
        .bind(user.age_restriction_allow_only)
        .execute(&mut *tx)
        .await
        .map_err(|error| match &error {
            sqlx::Error::Database(db) if db.is_unique_violation() =>
                AppError::BadRequest("A user with this email already exists".into()),
            _ => db_err(error),
        })?;
        resolve_library_ids(&mut tx, &mut user).await?;
        insert_access(&mut tx, &user).await?;
        tx.commit().await.map_err(db_err)?;
        Ok(user)
    }

    pub async fn update_account(
        &self,
        id: &str,
        apply: impl FnOnce(&mut AuthUser),
    ) -> AppResult<bool> {
        let mut tx = self
            .pools
            .writer
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(db_err)?;
        let original = find_user(&mut tx, " WHERE id=?", id)
            .await?
            .ok_or_else(|| AppError::NotFound("User not found".into()))?
            .user;
        let mut updated = original.clone();
        apply(&mut updated);
        resolve_library_ids(&mut tx, &mut updated).await?;
        if original == updated {
            tx.commit().await.map_err(db_err)?;
            return Ok(false);
        }
        sqlx::query(
            "UPDATE user SET shared_all_libraries=?,age_restriction=?,age_restriction_allow_only=?,
             auth_revision=auth_revision+1,updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?",
        )
        .bind(updated.shared_all_libraries)
        .bind(updated.age_restriction)
        .bind(updated.age_restriction_allow_only)
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
        for statement in [
            "DELETE FROM user_role WHERE user_id=?",
            "DELETE FROM user_library_access WHERE user_id=?",
            "DELETE FROM user_label_restriction WHERE user_id=?",
        ] {
            sqlx::query(statement)
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(db_err)?;
        }
        insert_access(&mut tx, &updated).await?;
        delete_sessions(&mut tx, id).await?;
        tx.commit().await.map_err(db_err)?;
        self.expire_sse(id, None);
        Ok(true)
    }

    pub async fn list_users(&self) -> AppResult<Vec<AuthUser>> {
        let mut tx = self.pools.reader.begin().await.map_err(db_err)?;
        let rows: Vec<UserRow> = sqlx::query_as(&format!("{SELECT_USER} ORDER BY id"))
            .fetch_all(&mut *tx)
            .await
            .map_err(db_err)?;
        let mut users = Vec::with_capacity(rows.len());
        for row in rows {
            users.push(hydrate_user_record(&mut tx, row).await?.user);
        }
        tx.commit().await.map_err(db_err)?;
        Ok(users)
    }

    pub async fn find_by_email(&self, email: &str) -> AppResult<Option<UserRecord>> {
        let mut tx = self.pools.reader.begin().await.map_err(db_err)?;
        let user = find_user(&mut tx, " WHERE email=? COLLATE NOCASE", email.trim()).await?;
        tx.commit().await.map_err(db_err)?;
        Ok(user)
    }

    pub async fn find_by_id(&self, user_id: &str) -> AppResult<Option<UserRecord>> {
        let mut tx = self.pools.reader.begin().await.map_err(db_err)?;
        let user = find_user(&mut tx, " WHERE id=?", user_id).await?;
        tx.commit().await.map_err(db_err)?;
        Ok(user)
    }

    pub async fn find_by_api_key_hash(
        &self,
        key_sha512_hex: &str,
    ) -> AppResult<Option<ApiKeyIdentity>> {
        let mut tx = self.pools.reader.begin().await.map_err(db_err)?;
        let row: Option<(String, String, String, bool)> = sqlx::query_as(
            "SELECT ak.user_id,ak.id,ak.comment,
               (ak.last_used_at IS NULL OR ak.last_used_at<strftime('%Y-%m-%dT%H:%M:%fZ','now',?))
             FROM api_key ak
             JOIN user u ON u.id=ak.user_id WHERE ak.key_hash=? AND NOT u.disabled",
        )
        .bind(API_KEY_USE_INTERVAL)
        .bind(key_sha512_hex)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_err)?;
        let Some((user_id, id, comment, use_is_stale)) = row else {
            return Ok(None);
        };
        let user = find_user(&mut tx, " WHERE id=?", &user_id).await?;
        tx.commit().await.map_err(db_err)?;
        Ok(user.map(|record| ApiKeyIdentity {
            user: record.user,
            id,
            comment,
            use_is_stale,
        }))
    }

    pub async fn record_api_key_use(&self, id: &str) -> AppResult<()> {
        // Repeat the age check so that parallel requests store one update per interval.
        sqlx::query(
            "UPDATE api_key SET last_used_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')
             WHERE id=? AND (last_used_at IS NULL
               OR last_used_at<strftime('%Y-%m-%dT%H:%M:%fZ','now',?))",
        )
        .bind(id)
        .bind(API_KEY_USE_INTERVAL)
        .execute(&self.pools.writer)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    pub async fn insert_api_key(
        &self,
        id: &str,
        user_id: &str,
        key_sha512_hex: &str,
        comment: &str,
    ) -> AppResult<()> {
        sqlx::query(
            r#"
            INSERT INTO api_key (id, user_id, key_hash, comment)
            VALUES (?, ?, ?, ?)
            "#,
        )
        .bind(id)
        .bind(user_id)
        .bind(key_sha512_hex)
        .bind(comment)
        .execute(&self.pools.writer)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    pub async fn list_api_keys(&self, user_id: &str) -> AppResult<Vec<ApiKeyRecord>> {
        let rows: Vec<(String, String, String)> =
            sqlx::query_as("SELECT id,comment,created_at FROM api_key WHERE user_id=? ORDER BY id")
                .bind(user_id)
                .fetch_all(&self.pools.reader)
                .await
                .map_err(db_err)?;
        Ok(rows
            .into_iter()
            .map(|(id, comment, created_at)| ApiKeyRecord {
                id,
                user_id: user_id.into(),
                comment,
                created_at,
            })
            .collect())
    }

    pub async fn list_api_key_use(&self, user_id: &str) -> AppResult<Vec<ApiKeyUse>> {
        // Keys imported after the migration fall back to the imported login history.
        let rows: Vec<(String, Option<String>)> = sqlx::query_as(
            "SELECT ak.id,COALESCE(ak.last_used_at,(
               SELECT strftime('%Y-%m-%dT%H:%M:%fZ',max(a.date_time)) FROM authentication_activity a
               WHERE a.user_id=ak.user_id AND a.api_key_id=ak.id AND a.success))
             FROM api_key ak WHERE ak.user_id=? ORDER BY ak.id",
        )
        .bind(user_id)
        .fetch_all(&self.pools.reader)
        .await
        .map_err(db_err)?;
        Ok(rows
            .into_iter()
            .map(|(id, last_used_at)| ApiKeyUse { id, last_used_at })
            .collect())
    }

    pub async fn create_api_key(
        &self,
        id: &str,
        user_id: &str,
        hash: &str,
        comment: &str,
    ) -> AppResult<Option<ApiKeyRecord>> {
        let mut tx = self
            .pools
            .writer
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(db_err)?;
        let duplicate: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM api_key WHERE user_id=? AND comment=? COLLATE NOCASE)",
        )
        .bind(user_id)
        .bind(comment)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_err)?;
        if duplicate {
            return Err(AppError::BadRequest("ERR_1034".into()));
        }
        let created_at: Option<String> = sqlx::query_scalar(
            "INSERT INTO api_key(id,user_id,key_hash,comment) VALUES (?,?,?,?)
             ON CONFLICT(key_hash) DO NOTHING RETURNING created_at",
        )
        .bind(id)
        .bind(user_id)
        .bind(hash)
        .bind(comment)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_err)?;
        tx.commit().await.map_err(db_err)?;
        Ok(created_at.map(|created_at| ApiKeyRecord {
            id: id.into(),
            user_id: user_id.into(),
            comment: comment.into(),
            created_at,
        }))
    }

    pub async fn delete_api_key(&self, user_id: &str, id: &str) -> AppResult<bool> {
        let affected = sqlx::query("DELETE FROM api_key WHERE user_id=? AND id=?")
            .bind(user_id)
            .bind(id)
            .execute(&self.pools.writer)
            .await
            .map_err(db_err)?
            .rows_affected();
        Ok(affected != 0)
    }

    pub async fn upgrade_password_hash(
        &self,
        user_id: &str,
        old_hash: &str,
        new_hash: &str,
    ) -> AppResult<()> {
        sqlx::query(
            "UPDATE user SET password_hash=?,updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')
             WHERE id=? AND password_hash=?",
        )
        .bind(new_hash)
        .bind(user_id)
        .bind(old_hash)
        .execute(&self.pools.writer)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    pub async fn change_password(
        &self,
        user_id: &str,
        revision: Option<i64>,
        new_hash: &str,
    ) -> AppResult<()> {
        let mut tx = self.pools.writer.begin().await.map_err(db_err)?;
        let changed = sqlx::query(
            "UPDATE user SET password_hash=?,auth_revision=auth_revision+1,
             updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')
             WHERE id=? AND (? IS NULL OR auth_revision=?)",
        )
        .bind(new_hash)
        .bind(user_id)
        .bind(revision)
        .bind(revision)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?
        .rows_affected();
        if changed == 0 {
            return Err(if revision.is_some() {
                AppError::Unauthorized("Account credentials have changed".into())
            } else {
                AppError::NotFound("User not found".into())
            });
        }
        delete_sessions(&mut tx, user_id).await?;
        tx.commit().await.map_err(db_err)?;
        self.expire_sse(user_id, None);
        Ok(())
    }

    /// Changes the login email and ends every browser login of the account.
    pub async fn change_email(
        &self,
        user_id: &str,
        email: &str,
        remember_me_salt: &str,
    ) -> AppResult<bool> {
        let mut tx = self
            .pools
            .writer
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(db_err)?;
        let current: Option<String> = sqlx::query_scalar("SELECT email FROM user WHERE id=?")
            .bind(user_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_err)?;
        let current = current.ok_or_else(|| AppError::NotFound("User not found".into()))?;
        if current == email {
            return Ok(false);
        }
        sqlx::query(
            "UPDATE user SET email=?,remember_me_salt=?,auth_revision=auth_revision+1,
             updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?",
        )
        .bind(email)
        .bind(remember_me_salt)
        .bind(user_id)
        .execute(&mut *tx)
        .await
        .map_err(|error| match &error {
            sqlx::Error::Database(db) if db.is_unique_violation() => {
                AppError::BadRequest("A user with this email already exists".into())
            }
            _ => db_err(error),
        })?;
        // Login history is matched by email too. Rows left under the old address would
        // show up for whoever gets that address next.
        sqlx::query("UPDATE authentication_activity SET email=? WHERE user_id=?")
            .bind(email)
            .bind(user_id)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        delete_sessions(&mut tx, user_id).await?;
        tx.commit().await.map_err(db_err)?;
        self.expire_sse(user_id, None);
        Ok(true)
    }

    pub async fn set_disabled(&self, user_id: &str, disabled: bool) -> AppResult<u64> {
        let mut tx = self
            .pools
            .writer
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(db_err)?;
        if disabled {
            let is_admin: Option<bool> = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM user_role WHERE user_id=? AND role='ADMIN')
                 FROM \"user\" WHERE id=?",
            )
            .bind(user_id)
            .bind(user_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_err)?;
            if is_admin == Some(true) {
                let other_enabled_admins: i64 = sqlx::query_scalar(
                    "SELECT COUNT(*) FROM \"user\" u
                     JOIN user_role r ON r.user_id=u.id
                     WHERE r.role='ADMIN' AND u.disabled=0 AND u.id<>?",
                )
                .bind(user_id)
                .fetch_one(&mut *tx)
                .await
                .map_err(db_err)?;
                if other_enabled_admins == 0 {
                    return Err(AppError::BadRequest(
                        "Cannot disable the last enabled administrator".into(),
                    ));
                }
            }
        }
        let res = sqlx::query(
            "UPDATE user SET disabled=?,auth_revision=auth_revision+1,
             updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?",
        )
        .bind(disabled)
        .bind(user_id)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
        delete_sessions(&mut tx, user_id).await?;
        tx.commit().await.map_err(db_err)?;
        if res.rows_affected() != 0 {
            self.expire_sse(user_id, None);
        }
        Ok(res.rows_affected())
    }

    pub async fn delete_user(&self, user_id: &str) -> AppResult<u64> {
        let mut tx = self.pools.writer.begin().await.map_err(db_err)?;
        sqlx::query(
            "DELETE FROM authentication_activity WHERE email=(SELECT email FROM user WHERE id=?)",
        )
        .bind(user_id)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
        let res = sqlx::query("DELETE FROM user WHERE id=?")
            .bind(user_id)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        tx.commit().await.map_err(db_err)?;
        if res.rows_affected() != 0 {
            self.expire_sse(user_id, None);
        }
        Ok(res.rows_affected())
    }

    pub async fn create_session(
        &self,
        token_hash: &str,
        user_id: &str,
        expires_at_epoch: i64,
    ) -> AppResult<()> {
        sqlx::query("INSERT INTO session (token_hash, user_id, expires_at) VALUES (?, ?, ?)")
            .bind(token_hash)
            .bind(user_id)
            .bind(expires_at_epoch)
            .execute(&self.pools.writer)
            .await
            .map_err(db_err)?;
        Ok(())
    }

    pub async fn create_session_for_user(
        &self,
        token_hash: &str,
        user: &AuthUser,
        expires_at: i64,
    ) -> AppResult<()> {
        let inserted = sqlx::query(
            "INSERT INTO session(token_hash,user_id,expires_at)
             SELECT ?,id,? FROM user WHERE id=? AND auth_revision=? AND NOT disabled",
        )
        .bind(token_hash)
        .bind(expires_at)
        .bind(&user.id)
        .bind(user.auth_revision)
        .execute(&self.pools.writer)
        .await
        .map_err(db_err)?
        .rows_affected();
        if inserted == 0 {
            return Err(AppError::Unauthorized(
                "Account credentials have changed".into(),
            ));
        }
        Ok(())
    }

    pub async fn find_user_by_session(
        &self,
        token_hash: &str,
        now_epoch: i64,
    ) -> AppResult<Option<(AuthUser, i64)>> {
        let mut tx = self.pools.reader.begin().await.map_err(db_err)?;
        let row: Option<(String, i64)> = sqlx::query_as(
            r#"
            SELECT s.user_id, s.expires_at
            FROM session s
            JOIN "user" u ON u.id = s.user_id
            WHERE s.token_hash = ? AND s.expires_at > ? AND u.disabled = 0
            LIMIT 1
            "#,
        )
        .bind(token_hash)
        .bind(now_epoch)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_err)?;

        let Some((user_id, expires_at)) = row else {
            return Ok(None);
        };
        let user = find_user(&mut tx, " WHERE id=?", &user_id).await?;
        tx.commit().await.map_err(db_err)?;
        Ok(user.map(|record| (record.user, expires_at)))
    }

    pub async fn renew_session(
        &self,
        token_hash: &str,
        now: i64,
        renewal_cutoff: i64,
        new_expiry: i64,
    ) -> AppResult<()> {
        // Check the cutoff again under the write lock in case another request renewed the row.
        sqlx::query(
            "UPDATE session SET expires_at = ?
             WHERE token_hash = ? AND expires_at > ? AND expires_at < ?",
        )
        .bind(new_expiry)
        .bind(token_hash)
        .bind(now)
        .bind(renewal_cutoff)
        .execute(&self.pools.writer)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    pub async fn delete_session(&self, token_hash: &str) -> AppResult<()> {
        let mut tx = self.pools.writer.begin().await.map_err(db_err)?;
        let user_id: Option<String> =
            sqlx::query_scalar("DELETE FROM session WHERE token_hash=? RETURNING user_id")
                .bind(token_hash)
                .fetch_optional(&mut *tx)
                .await
                .map_err(db_err)?;
        tx.commit().await.map_err(db_err)?;
        if let Some(user_id) = user_id {
            self.expire_sse(&user_id, Some(token_hash));
        }
        Ok(())
    }

    /// Ends every other session of the user and invalidates issued remember-me cookies.
    pub async fn delete_other_sessions(
        &self,
        user_id: &str,
        kept_token_hash: &str,
        remember_me_salt: &str,
    ) -> AppResult<()> {
        let mut tx = self
            .pools
            .writer
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(db_err)?;
        // Another device may have ended this session while the request was on its way.
        let alive: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM session WHERE user_id=? AND token_hash=?)",
        )
        .bind(user_id)
        .bind(kept_token_hash)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_err)?;
        if !alive {
            return Err(AppError::Unauthorized("Authentication required".into()));
        }
        sqlx::query("UPDATE user SET remember_me_salt=? WHERE id=?")
            .bind(remember_me_salt)
            .bind(user_id)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        let ended: Vec<String> = sqlx::query_scalar(
            "DELETE FROM session WHERE user_id=? AND token_hash<>? RETURNING token_hash",
        )
        .bind(user_id)
        .bind(kept_token_hash)
        .fetch_all(&mut *tx)
        .await
        .map_err(db_err)?;
        tx.commit().await.map_err(db_err)?;
        for token_hash in &ended {
            self.expire_sse(user_id, Some(token_hash));
        }
        Ok(())
    }

    pub async fn delete_user_sessions(&self, user_id: &str) -> AppResult<()> {
        sqlx::query("DELETE FROM session WHERE user_id = ?")
            .bind(user_id)
            .execute(&self.pools.writer)
            .await
            .map_err(db_err)?;
        self.expire_sse(user_id, None);
        Ok(())
    }

    pub async fn record_login_attempt(
        &self,
        client_ip: &str,
        account_lower: &str,
        success: bool,
        attempted_at: i64,
    ) -> AppResult<()> {
        sqlx::query(
            r#"
            INSERT INTO login_attempt (client_ip, account_lower, success, attempted_at)
            VALUES (?, ?, ?, ?)
            "#,
        )
        .bind(client_ip)
        .bind(account_lower)
        .bind(if success { 1i64 } else { 0i64 })
        .bind(attempted_at)
        .execute(&self.pools.writer)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    pub async fn cleanup_expired_auth(
        &self,
        now: i64,
        login_attempt_retention_days: u32,
    ) -> AppResult<(u64, u64, u64)> {
        let sessions = self
            .cleanup_batches(
                "DELETE FROM session WHERE token_hash IN (
                     SELECT token_hash FROM session WHERE expires_at <= ? LIMIT ?
                 )",
                now,
            )
            .await?;
        let attempt_cutoff = now - i64::from(login_attempt_retention_days) * 86_400;
        let attempts = self
            .cleanup_batches(
                "DELETE FROM login_attempt WHERE id IN (
                     SELECT id FROM login_attempt WHERE attempted_at < ? LIMIT ?
                 )",
                attempt_cutoff,
            )
            .await?;
        // SQLite's floor modifier clamps month-end dates, as LocalDateTime.minusMonths does.
        let activity = self
            .cleanup_batches(
                "DELETE FROM authentication_activity WHERE id IN (
                     SELECT id FROM authentication_activity
                     WHERE date_time < strftime('%Y-%m-%d %H:%M:%f', ?, 'unixepoch', '-1 month', 'floor')
                     LIMIT ?
                 )",
                now,
            )
            .await?;
        Ok((sessions, attempts, activity))
    }

    async fn cleanup_batches(&self, query: &str, cutoff: i64) -> AppResult<u64> {
        let mut deleted = 0;
        loop {
            // Each statement releases the sole writer connection before the next batch.
            let batch = sqlx::query(query)
                .bind(cutoff)
                .bind(CLEANUP_BATCH_SIZE)
                .execute(&self.pools.writer)
                .await
                .map_err(db_err)?
                .rows_affected();
            deleted += batch;
            if batch < CLEANUP_BATCH_SIZE as u64 {
                return Ok(deleted);
            }
        }
    }
}

async fn find_user(
    conn: &mut SqliteConnection,
    predicate: &str,
    value: &str,
) -> AppResult<Option<UserRecord>> {
    let row = sqlx::query_as(&format!("{SELECT_USER}{predicate}"))
        .bind(value)
        .fetch_optional(&mut *conn)
        .await
        .map_err(db_err)?;
    match row {
        Some(row) => hydrate_user_record(conn, row).await.map(Some),
        None => Ok(None),
    }
}

async fn hydrate_user_record(conn: &mut SqliteConnection, row: UserRow) -> AppResult<UserRecord> {
    let (
        id,
        email,
        password_hash,
        shared_all_libraries,
        age_restriction,
        age_restriction_allow_only,
        disabled,
        auth_revision,
        remember_me_salt,
    ) = row;
    let roles: Vec<String> =
        sqlx::query_scalar("SELECT role FROM user_role WHERE user_id=? ORDER BY role")
            .bind(&id)
            .fetch_all(&mut *conn)
            .await
            .map_err(db_err)?;
    let shared_library_ids = sqlx::query_scalar(
        "SELECT library_id FROM user_library_access WHERE user_id=? ORDER BY library_id",
    )
    .bind(&id)
    .fetch_all(&mut *conn)
    .await
    .map_err(db_err)?;
    let labels: Vec<(String, bool)> = sqlx::query_as(
        "SELECT label,allow FROM user_label_restriction WHERE user_id=? ORDER BY label",
    )
    .bind(&id)
    .fetch_all(&mut *conn)
    .await
    .map_err(db_err)?;
    let mut labels_allow = Vec::new();
    let mut labels_exclude = Vec::new();
    for (label, allow) in labels {
        if allow {
            labels_allow.push(label);
        } else {
            labels_exclude.push(label);
        }
    }
    Ok(UserRecord {
        user: AuthUser {
            id,
            email,
            roles: roles
                .iter()
                .filter_map(|role| Role::from_db_str(role))
                .collect(),
            shared_all_libraries,
            shared_library_ids,
            age_restriction,
            age_restriction_allow_only,
            disabled,
            auth_revision,
            labels_allow,
            labels_exclude,
        },
        password_hash,
        remember_me_salt,
    })
}

async fn resolve_library_ids(conn: &mut SqliteConnection, user: &mut AuthUser) -> AppResult<()> {
    if user.shared_library_ids.is_empty() {
        return Ok(());
    }
    if user.shared_all_libraries {
        user.shared_library_ids.clear();
        return Ok(());
    }
    user.shared_library_ids.sort_unstable();
    user.shared_library_ids.dedup();
    let mut existing = Vec::new();
    for id in &user.shared_library_ids {
        if sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM library WHERE id=?)")
            .bind(id)
            .fetch_one(&mut *conn)
            .await
            .map_err(db_err)?
        {
            existing.push(id.clone());
        }
    }
    user.shared_library_ids = existing;
    Ok(())
}

async fn insert_access(conn: &mut SqliteConnection, user: &AuthUser) -> AppResult<()> {
    for role in &user.roles {
        sqlx::query("INSERT INTO user_role(user_id,role) VALUES (?,?)")
            .bind(&user.id)
            .bind(role.as_str())
            .execute(&mut *conn)
            .await
            .map_err(db_err)?;
    }
    for library in &user.shared_library_ids {
        sqlx::query("INSERT INTO user_library_access(user_id,library_id) VALUES (?,?)")
            .bind(&user.id)
            .bind(library)
            .execute(&mut *conn)
            .await
            .map_err(db_err)?;
    }
    for (labels, allow) in [(&user.labels_allow, true), (&user.labels_exclude, false)] {
        for label in labels {
            sqlx::query("INSERT INTO user_label_restriction(user_id,label,allow) VALUES (?,?,?)")
                .bind(&user.id)
                .bind(label)
                .bind(allow)
                .execute(&mut *conn)
                .await
                .map_err(db_err)?;
        }
    }
    Ok(())
}

async fn delete_sessions(conn: &mut SqliteConnection, user_id: &str) -> AppResult<()> {
    sqlx::query("DELETE FROM session WHERE user_id=?")
        .bind(user_id)
        .execute(conn)
        .await
        .map_err(db_err)?;
    Ok(())
}

fn db_err(e: sqlx::Error) -> AppError {
    AppError::Database(e.to_string())
}

use std::path::Path;
use std::time::Duration;

use kutup_home_oidc_client::{Identity, LinkRefusal, OidcConfig, SignInRefusal};
use serde::Serialize;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::{AssertSqlSafe, FromRow, SqlitePool};

pub async fn open(path: &Path) -> anyhow::Result<SqlitePool> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        tokio::fs::create_dir_all(dir).await?;
    }
    let opts = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true)
        .foreign_keys(true)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal)
        .busy_timeout(Duration::from_secs(5));
    let pool = SqlitePoolOptions::new().max_connections(8).connect_with(opts).await?;
    sqlx::migrate!().run(&pool).await?;
    crate::works::backfill(&pool).await?;
    crate::slugs::backfill(&pool).await?;
    Ok(pool)
}

#[cfg(test)]
pub async fn test_pool() -> SqlitePool {
    use std::str::FromStr;
    let opts = SqliteConnectOptions::from_str("sqlite::memory:").unwrap().foreign_keys(true);
    let pool = SqlitePoolOptions::new().max_connections(1).connect_with(opts).await.unwrap();
    sqlx::migrate!().run(&pool).await.unwrap();
    pool
}

// --- users and sessions ---

#[derive(Debug, Clone, FromRow)]
pub struct UserAuth {
    pub id: i64,
    pub password_hash: String,
    pub disabled: bool,
}

#[derive(Debug, Clone, FromRow, Serialize)]
pub struct SessionUser {
    pub id: i64,
    pub username: String,
    pub is_admin: bool,
    #[serde(skip)]
    pub last_seen: i64,
    /// Fixed end of the session (sessions that began with Kutup sign-in).
    #[serde(skip)]
    pub absolute_expires_at: Option<i64>,
}

/// What a session that began with Kutup sign-in carries.
#[derive(Debug, Clone, Copy)]
pub struct KutupSession<'a> {
    /// The session is never valid after this, however active it is.
    pub absolute_expires_at: i64,
    /// The ID token of the sign-in, for signing out at the provider too.
    pub id_token: &'a str,
}

#[derive(Debug, Clone, FromRow, Serialize)]
pub struct User {
    pub id: i64,
    pub username: String,
    pub is_admin: bool,
    pub disabled: bool,
    pub created_at: i64,
    pub last_login_at: Option<i64>,
    /// linked to a Kutup account ("Sign in with Kutup")
    pub kutup_linked: bool,
}

pub async fn user_count(pool: &SqlitePool) -> sqlx::Result<i64> {
    sqlx::query_scalar("SELECT COUNT(*) FROM users").fetch_one(pool).await
}

/// `None` when the username is taken.
pub async fn create_user(pool: &SqlitePool, username: &str, hash: &str, admin: bool, now: i64) -> sqlx::Result<Option<i64>> {
    let r = sqlx::query("INSERT INTO users (username, password_hash, is_admin, created_at) VALUES (?, ?, ?, ?) ON CONFLICT(username) DO NOTHING")
        .bind(username)
        .bind(hash)
        .bind(admin)
        .bind(now)
        .execute(pool)
        .await?;
    Ok((r.rows_affected() == 1).then(|| r.last_insert_rowid()))
}

pub async fn list_users(pool: &SqlitePool) -> sqlx::Result<Vec<User>> {
    sqlx::query_as("SELECT id, username, is_admin, disabled, created_at, last_login_at, oidc_sub IS NOT NULL AS kutup_linked FROM users ORDER BY username")
        .fetch_all(pool)
        .await
}

pub async fn delete_user(pool: &SqlitePool, id: i64) -> sqlx::Result<bool> {
    Ok(sqlx::query("DELETE FROM users WHERE id = ?").bind(id).execute(pool).await?.rows_affected() == 1)
}

pub async fn user_auth(pool: &SqlitePool, username: &str) -> sqlx::Result<Option<UserAuth>> {
    sqlx::query_as("SELECT id, password_hash, disabled FROM users WHERE username = ?")
        .bind(username)
        .fetch_optional(pool)
        .await
}

pub async fn user_hash(pool: &SqlitePool, id: i64) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("SELECT password_hash FROM users WHERE id = ?").bind(id).fetch_optional(pool).await
}

pub async fn set_password(pool: &SqlitePool, id: i64, hash: &str) -> sqlx::Result<()> {
    sqlx::query("UPDATE users SET password_hash = ? WHERE id = ?").bind(hash).bind(id).execute(pool).await?;
    Ok(())
}

pub async fn touch_login(pool: &SqlitePool, id: i64, now: i64) -> sqlx::Result<()> {
    sqlx::query("UPDATE users SET last_login_at = ? WHERE id = ?").bind(now).bind(id).execute(pool).await?;
    Ok(())
}

/// `kutup` is set for a session that began with Kutup sign-in: it has a fixed end, whatever
/// `expires` (the sliding expiry) says.
pub async fn create_session(pool: &SqlitePool, token_hash: &str, user_id: i64, now: i64, expires: i64, kutup: Option<KutupSession<'_>>) -> sqlx::Result<()> {
    let absolute = kutup.map(|k| k.absolute_expires_at);
    sqlx::query("INSERT INTO sessions (token_hash, user_id, created_at, last_seen, expires_at, absolute_expires_at, id_token) VALUES (?, ?, ?, ?, ?, ?, ?)")
        .bind(token_hash)
        .bind(user_id)
        .bind(now)
        .bind(now)
        .bind(absolute.map_or(expires, |a| a.min(expires)))
        .bind(absolute)
        .bind(kutup.map(|k| k.id_token))
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn session_user(pool: &SqlitePool, token_hash: &str, now: i64) -> sqlx::Result<Option<SessionUser>> {
    sqlx::query_as(
        "SELECT u.id, u.username, u.is_admin, s.last_seen, s.absolute_expires_at FROM sessions s JOIN users u ON u.id = s.user_id
         WHERE s.token_hash = ?1 AND s.expires_at > ?2
           AND (s.absolute_expires_at IS NULL OR s.absolute_expires_at > ?2) AND u.disabled = 0",
    )
    .bind(token_hash)
    .bind(now)
    .fetch_optional(pool)
    .await
}

pub async fn touch_session(pool: &SqlitePool, token_hash: &str, now: i64, expires: i64) -> sqlx::Result<()> {
    sqlx::query("UPDATE sessions SET last_seen = ?, expires_at = ? WHERE token_hash = ?")
        .bind(now)
        .bind(expires)
        .bind(token_hash)
        .execute(pool)
        .await?;
    Ok(())
}

/// Ends a session. Returns the ID token it began with, if it began with Kutup sign-in.
pub async fn delete_session(pool: &SqlitePool, token_hash: &str) -> sqlx::Result<Option<String>> {
    let id_token: Option<Option<String>> =
        sqlx::query_scalar("DELETE FROM sessions WHERE token_hash = ? RETURNING id_token").bind(token_hash).fetch_optional(pool).await?;
    Ok(id_token.flatten())
}

/// Signs a user out everywhere, except the session `keep` (if given).
pub async fn delete_user_sessions(pool: &SqlitePool, user_id: i64, keep: Option<&str>) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM sessions WHERE user_id = ? AND token_hash != ?")
        .bind(user_id)
        .bind(keep.unwrap_or(""))
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn prune_sessions(pool: &SqlitePool, now: i64) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM sessions WHERE expires_at <= ?1 OR absolute_expires_at <= ?1").bind(now).execute(pool).await?;
    Ok(())
}

/// Finds or creates the local user for a Kutup sign-in.
///
/// The local user is the one linked to the provider's stable subject (`oidc_sub`). The
/// provider's username is only the name of a user created here on the first sign-in; it never
/// links to an existing local account, whoever holds that name at the provider would otherwise
/// take the account over. An existing account is linked explicitly: by its owner from a signed-in
/// session, or by an admin ([`link_oidc`]).
pub async fn oidc_user(pool: &SqlitePool, who: &Identity, cfg: &OidcConfig, now: i64) -> sqlx::Result<Result<i64, SignInRefusal>> {
    if !who.allowed(cfg) {
        return Ok(Err(SignInRefusal::NotAllowed));
    }
    let linked: Option<i64> = sqlx::query_scalar("SELECT id FROM users WHERE oidc_sub = ?").bind(&who.subject).fetch_optional(pool).await?;
    let id = match linked {
        Some(i) => i,
        None => {
            let taken: Option<i64> = sqlx::query_scalar("SELECT id FROM users WHERE username = ?").bind(&who.username).fetch_optional(pool).await?;
            let new = match who.new_user(cfg, crate::auth::check_username(&who.username).is_ok(), taken.is_some()) {
                Ok(n) => n,
                Err(why) => return Ok(Err(why)),
            };
            // '!' is not a password hash: no passphrase signs this user in
            let r = sqlx::query("INSERT INTO users (username, password_hash, is_admin, created_at, oidc_sub) VALUES (?, '!', ?, ?, ?) ON CONFLICT DO NOTHING")
                .bind(&new.username)
                .bind(new.is_admin)
                .bind(now)
                .bind(&who.subject)
                .execute(pool)
                .await?;
            if r.rows_affected() == 0 {
                // someone took the name in this instant
                return Ok(Err(SignInRefusal::UsernameTaken));
            }
            r.last_insert_rowid()
        }
    };
    if let Some(admin) = who.admin(cfg) {
        sqlx::query("UPDATE users SET is_admin = ? WHERE id = ?").bind(admin).bind(id).execute(pool).await?;
    }
    let disabled: bool = sqlx::query_scalar("SELECT disabled FROM users WHERE id = ?").bind(id).fetch_one(pool).await?;
    Ok(if disabled { Err(SignInRefusal::Disabled) } else { Ok(id) })
}

/// Links the local user `user_id` to the provider subject `subject`. Only ever called for an
/// explicit request: the user's own signed-in session, or an admin.
pub async fn link_oidc(pool: &SqlitePool, user_id: i64, subject: &str) -> sqlx::Result<Result<(), LinkRefusal>> {
    let mut tx = pool.begin().await?;
    let current: Option<Option<String>> = sqlx::query_scalar("SELECT oidc_sub FROM users WHERE id = ?").bind(user_id).fetch_optional(&mut *tx).await?;
    let refusal = match current {
        None => Some(LinkRefusal::NoSuchUser),
        Some(Some(s)) if s == subject => return Ok(Ok(())),
        Some(Some(_)) => Some(LinkRefusal::AlreadyLinked),
        Some(None) => {
            let other: Option<i64> = sqlx::query_scalar("SELECT id FROM users WHERE oidc_sub = ?").bind(subject).fetch_optional(&mut *tx).await?;
            other.map(|_| LinkRefusal::InUse)
        }
    };
    if let Some(r) = refusal {
        return Ok(Err(r));
    }
    sqlx::query("UPDATE users SET oidc_sub = ? WHERE id = ?").bind(subject).bind(user_id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Ok(()))
}

/// The provider subject the user is linked to.
pub async fn user_oidc_subject(pool: &SqlitePool, user_id: i64) -> sqlx::Result<Option<String>> {
    Ok(sqlx::query_scalar::<_, Option<String>>("SELECT oidc_sub FROM users WHERE id = ?").bind(user_id).fetch_optional(pool).await?.flatten())
}

/// Removes the link and ends the user's sessions that began with Kutup sign-in; `false` when
/// the user does not exist or was not linked.
pub async fn unlink_oidc(pool: &SqlitePool, user_id: i64) -> sqlx::Result<bool> {
    let mut tx = pool.begin().await?;
    let unlinked = sqlx::query("UPDATE users SET oidc_sub = NULL WHERE id = ? AND oidc_sub IS NOT NULL").bind(user_id).execute(&mut *tx).await?.rows_affected() == 1;
    if unlinked {
        sqlx::query("DELETE FROM sessions WHERE user_id = ? AND absolute_expires_at IS NOT NULL").bind(user_id).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(unlinked)
}

pub async fn user_oidc_linked(pool: &SqlitePool, user_id: i64) -> sqlx::Result<bool> {
    Ok(sqlx::query_scalar::<_, bool>("SELECT oidc_sub IS NOT NULL FROM users WHERE id = ?").bind(user_id).fetch_optional(pool).await?.unwrap_or(false))
}

pub async fn user_id_by_name(pool: &SqlitePool, username: &str) -> sqlx::Result<Option<i64>> {
    sqlx::query_scalar("SELECT id FROM users WHERE username = ?").bind(username).fetch_optional(pool).await
}

// --- app passwords (OPDS, KOReader) ---

#[derive(Debug, Clone, FromRow, Serialize)]
pub struct AppPassword {
    pub id: i64,
    pub name: String,
    pub hint: String,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
}

pub async fn create_app_password(
    pool: &SqlitePool,
    user_id: i64,
    name: &str,
    sha: &str,
    md5: &str,
    md5_alt: &str,
    hint: &str,
    now: i64,
) -> sqlx::Result<i64> {
    let r = sqlx::query(
        "INSERT INTO app_passwords (user_id, name, token_sha256, token_md5, token_md5_alt, hint, created_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
        .bind(user_id)
        .bind(name)
        .bind(sha)
        .bind(md5)
        .bind(md5_alt)
        .bind(hint)
        .bind(now)
        .execute(pool)
        .await?;
    Ok(r.last_insert_rowid())
}

pub async fn list_app_passwords(pool: &SqlitePool, user_id: i64) -> sqlx::Result<Vec<AppPassword>> {
    sqlx::query_as("SELECT id, name, hint, created_at, last_used_at FROM app_passwords WHERE user_id = ? ORDER BY created_at DESC")
        .bind(user_id)
        .fetch_all(pool)
        .await
}

pub async fn delete_app_password(pool: &SqlitePool, user_id: i64, id: i64) -> sqlx::Result<bool> {
    let r = sqlx::query("DELETE FROM app_passwords WHERE id = ? AND user_id = ?").bind(id).bind(user_id).execute(pool).await?;
    Ok(r.rows_affected() == 1)
}

#[derive(Debug, Clone, FromRow)]
pub struct DeviceUser {
    pub user_id: i64,
    pub app_id: i64,
    pub last_used_at: Option<i64>,
}

/// Looks up an enabled user's app password by its SHA-256 (`by_md5 = false`) or MD5 (KOSync key).
pub async fn device_user(pool: &SqlitePool, username: &str, digest: &str, by_md5: bool) -> sqlx::Result<Option<DeviceUser>> {
    macro_rules! by {
        ($cond:literal) => {
            concat!(
                "SELECT u.id AS user_id, a.id AS app_id, a.last_used_at FROM app_passwords a JOIN users u ON u.id = a.user_id
         WHERE u.username = ?1 AND ",
                $cond,
                " AND u.disabled = 0"
            )
        };
    }
    sqlx::query_as(if by_md5 { by!("(a.token_md5 = ?2 OR a.token_md5_alt = ?2)") } else { by!("a.token_sha256 = ?2") })
    .bind(username)
    .bind(digest)
    .fetch_optional(pool)
    .await
}

pub async fn touch_app_password(pool: &SqlitePool, id: i64, now: i64) -> sqlx::Result<()> {
    sqlx::query("UPDATE app_passwords SET last_used_at = ? WHERE id = ?").bind(now).bind(id).execute(pool).await?;
    Ok(())
}

// --- books (scanner side) ---

#[derive(Debug, Clone, FromRow)]
pub struct IndexRow {
    pub id: i64,
    pub path: String,
    pub size: i64,
    pub mtime: i64,
    pub sha256: String,
    pub missing: bool,
}

pub async fn book_index(pool: &SqlitePool) -> sqlx::Result<Vec<IndexRow>> {
    sqlx::query_as("SELECT id, path, size, mtime, sha256, missing FROM books").fetch_all(pool).await
}

#[derive(Debug, Clone, Default)]
pub struct BookWrite {
    pub path: String,
    pub format: String,
    pub size: i64,
    pub mtime: i64,
    pub sha256: String,
    pub kosync_md5: String,
    pub title: String,
    pub sort_title: String,
    pub language: Option<String>,
    pub publisher: Option<String>,
    pub description: Option<String>,
    pub published: Option<String>,
    pub identifier: Option<String>,
    pub series: Option<String>,
    pub series_index: Option<f64>,
    pub subjects: Vec<String>,
    pub spine_count: Option<i64>,
    pub has_cover: bool,
    pub authors: Vec<(String, String)>, // (name, sort name)
}

/// Inserts (`id = None`) or replaces a book's file facts and metadata; returns its id.
pub async fn write_book(pool: &SqlitePool, id: Option<i64>, uuid: &str, b: &BookWrite, now: i64) -> sqlx::Result<i64> {
    let mut tx = pool.begin().await?;
    let subjects = serde_json::to_string(&b.subjects).unwrap_or_else(|_| "[]".into());
    let names: Vec<String> = b.authors.iter().map(|(n, _)| n.clone()).collect();
    let work_key = crate::works::auto_key(&b.title, &names);
    let id = match id {
        Some(id) => {
            sqlx::query(
                "UPDATE books SET path=?, format=?, size=?, mtime=?, sha256=?, kosync_md5=?, title=?, sort_title=?, language=?,
                 publisher=?, description=?, published=?, identifier=?, series=?, series_index=?, subjects=?, spine_count=?,
                 has_cover=?, work_key=?, missing=0, updated_at=? WHERE id=?",
            )
            .bind(&b.path)
            .bind(&b.format)
            .bind(b.size)
            .bind(b.mtime)
            .bind(&b.sha256)
            .bind(&b.kosync_md5)
            .bind(&b.title)
            .bind(&b.sort_title)
            .bind(&b.language)
            .bind(&b.publisher)
            .bind(&b.description)
            .bind(&b.published)
            .bind(&b.identifier)
            .bind(&b.series)
            .bind(b.series_index)
            .bind(&subjects)
            .bind(b.spine_count)
            .bind(b.has_cover)
            .bind(&work_key)
            .bind(now)
            .bind(id)
            .execute(&mut *tx)
            .await?;
            id
        }
        None => sqlx::query(
            "INSERT INTO books (uuid, path, format, size, mtime, sha256, kosync_md5, title, sort_title, language, publisher,
             description, published, identifier, series, series_index, subjects, spine_count, has_cover, work_key, added_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(uuid)
        .bind(&b.path)
        .bind(&b.format)
        .bind(b.size)
        .bind(b.mtime)
        .bind(&b.sha256)
        .bind(&b.kosync_md5)
        .bind(&b.title)
        .bind(&b.sort_title)
        .bind(&b.language)
        .bind(&b.publisher)
        .bind(&b.description)
        .bind(&b.published)
        .bind(&b.identifier)
        .bind(&b.series)
        .bind(b.series_index)
        .bind(&subjects)
        .bind(b.spine_count)
        .bind(b.has_cover)
        .bind(&work_key)
        .bind(now)
        .bind(now)
        .execute(&mut *tx)
        .await?
        .last_insert_rowid(),
    };
    sqlx::query("DELETE FROM book_authors WHERE book_id = ?").bind(id).execute(&mut *tx).await?;
    for (pos, (name, sort)) in b.authors.iter().enumerate() {
        sqlx::query("INSERT INTO authors (name, sort_name) VALUES (?, ?) ON CONFLICT(name) DO NOTHING")
            .bind(name)
            .bind(sort)
            .execute(&mut *tx)
            .await?;
        sqlx::query("INSERT OR IGNORE INTO book_authors (book_id, author_id, pos) SELECT ?, id, ? FROM authors WHERE name = ?")
            .bind(id)
            .bind(pos as i64)
            .bind(name)
            .execute(&mut *tx)
            .await?;
    }
    crate::slugs::assign(&mut tx, id).await?;
    sqlx::query("INSERT OR IGNORE INTO book_hashes (md5, book_id, created_at) VALUES (?, ?, ?)")
        .bind(&b.kosync_md5)
        .bind(id)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    // KOReader progress that arrived before this file was known
    sqlx::query("UPDATE kosync_progress SET book_id = ? WHERE document = ? AND book_id IS NULL")
        .bind(id)
        .bind(&b.kosync_md5)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM authors WHERE id NOT IN (SELECT author_id FROM book_authors)").execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(id)
}

/// A known file moved (same content, new path).
pub async fn move_book(pool: &SqlitePool, id: i64, path: &str, mtime: i64, now: i64) -> sqlx::Result<()> {
    sqlx::query("UPDATE books SET path = ?, mtime = ?, missing = 0, updated_at = ? WHERE id = ?")
        .bind(path)
        .bind(mtime)
        .bind(now)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn set_missing(pool: &SqlitePool, id: i64, now: i64) -> sqlx::Result<()> {
    // free the path so a new file there becomes a new book
    sqlx::query("UPDATE books SET missing = 1, path = 'missing:' || uuid, updated_at = ? WHERE id = ?")
        .bind(now)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn get_meta(pool: &SqlitePool, key: &str) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("SELECT value FROM meta WHERE key = ?").bind(key).fetch_optional(pool).await
}

pub async fn set_meta(pool: &SqlitePool, key: &str, value: &str) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO meta (key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value")
        .bind(key)
        .bind(value)
        .execute(pool)
        .await?;
    Ok(())
}

// --- books (reading side) ---

#[derive(Debug, Clone, FromRow)]
pub struct Book {
    pub id: i64,
    pub uuid: String,
    pub slug: Option<String>,
    pub path: String,
    pub format: String,
    pub size: i64,
    pub title: String,
    pub language: Option<String>,
    pub publisher: Option<String>,
    pub description: Option<String>,
    pub published: Option<String>,
    pub identifier: Option<String>,
    pub series: Option<String>,
    pub series_index: Option<f64>,
    pub subjects: String,
    pub has_cover: bool,
    pub spine_count: Option<i64>,
    pub added_at: i64,
    pub updated_at: i64,
    pub authors_raw: Option<String>,
    pub author_ids_raw: Option<String>,
    pub fraction: Option<f64>,
    pub read_at: Option<i64>,
    /// other versions of the same work (formats, editions, translations)
    pub version_count: i64,
}

impl Book {
    pub fn authors(&self) -> Vec<String> {
        self.authors_raw
            .as_deref()
            .map(|s| s.split('\u{1f}').filter(|a| !a.is_empty()).map(str::to_string).collect())
            .unwrap_or_default()
    }
    /// author ids, in the same order as `authors()`
    pub fn author_ids(&self) -> Vec<i64> {
        self.author_ids_raw.as_deref().map(|s| s.split(',').filter_map(|x| x.parse().ok()).collect()).unwrap_or_default()
    }
    pub fn subjects(&self) -> Vec<String> {
        serde_json::from_str(&self.subjects).unwrap_or_default()
    }
    pub fn file_name(&self) -> String {
        self.path.rsplit('/').next().unwrap_or(&self.path).to_string()
    }
}

macro_rules! book_select {
    () => {
        "SELECT b.id, b.uuid, b.slug, b.path, b.format, b.size, b.title, b.language, b.publisher, b.description,
    b.published, b.identifier, b.series, b.series_index, b.subjects, b.has_cover, b.spine_count, b.added_at, b.updated_at,
    (SELECT group_concat(name, char(31)) FROM (SELECT a.name FROM book_authors ba JOIN authors a ON a.id = ba.author_id
       WHERE ba.book_id = b.id ORDER BY ba.pos)) AS authors_raw,
    (SELECT group_concat(id, ',') FROM (SELECT ba.author_id AS id FROM book_authors ba
       WHERE ba.book_id = b.id ORDER BY ba.pos)) AS author_ids_raw,
    p.fraction AS fraction, p.updated_at AS read_at,
    (SELECT COUNT(*) FROM book_work v WHERE v.book_id != b.id
       AND v.work = (SELECT w.work FROM book_work w WHERE w.book_id = b.id)) AS version_count
    FROM books b LEFT JOIN progress p ON p.book_id = b.id AND p.user_id = ?1"
    };
}
pub(crate) use book_select;
pub(crate) const BOOK_SELECT: &str = book_select!();

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Sort {
    Recent,
    Title,
    Author,
    Series,
    LastRead,
}

impl Sort {
    pub fn parse(s: Option<&str>) -> Sort {
        match s {
            Some("title") => Sort::Title,
            Some("author") => Sort::Author,
            Some("series") => Sort::Series,
            Some("read") => Sort::LastRead,
            _ => Sort::Recent,
        }
    }
    fn order(self) -> &'static str {
        match self {
            Sort::Recent => "b.added_at DESC, b.id DESC",
            Sort::Title => "b.sort_title, b.id",
            Sort::Author => {
                "(SELECT a.sort_name FROM book_authors ba JOIN authors a ON a.id = ba.author_id WHERE ba.book_id = b.id ORDER BY ba.pos LIMIT 1) IS NULL,
                 (SELECT a.sort_name FROM book_authors ba JOIN authors a ON a.id = ba.author_id WHERE ba.book_id = b.id ORDER BY ba.pos LIMIT 1) COLLATE NOCASE,
                 b.series, b.series_index, b.sort_title"
            }
            Sort::Series => "b.series IS NULL, b.series COLLATE NOCASE, b.series_index, b.sort_title",
            Sort::LastRead => "p.updated_at IS NULL, p.updated_at DESC, b.added_at DESC",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Filter {
    pub query: Option<String>,
    /// fixed by the page (an author's or a series' page)
    pub author_id: Option<i64>,
    pub series: Option<String>,
    /// only books with progress that are not finished
    pub reading: bool,
    /// chosen in the filter panel: any of the values within a group, every group must match
    pub authors: Vec<i64>,
    pub series_in: Vec<String>,
    pub formats: Vec<String>,
    pub languages: Vec<String>,
    pub shelves: Vec<String>,
    /// reading state for this user: "reading", "finished", "unread"
    pub statuses: Vec<String>,
}

/// The top-level folder a book is in ("Edebiyat", "Teknik"…); '' for files at the root.
pub const SHELF_EXPR: &str = "CASE WHEN instr(b.path, '/') > 0 THEN substr(b.path, 1, instr(b.path, '/') - 1) ELSE '' END";
/// The primary language subtag, lower case ("tr-TR" → "tr"); '' when unknown.
pub const LANG_EXPR: &str = "lower(CASE WHEN instr(coalesce(b.language, ''), '-') > 0
    THEN substr(b.language, 1, instr(b.language, '-') - 1) ELSE coalesce(b.language, '') END)";

/// The user's reading state of a book (progress joined as `p`).
pub const STATUS_EXPR: &str = "CASE WHEN p.fraction IS NULL OR p.fraction <= 0 THEN 'unread'
    WHEN p.fraction >= 0.99 THEN 'finished' ELSE 'reading' END";

/// A filter group, so facet counts can leave their own group out.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Group {
    Authors,
    Series,
    Formats,
    Languages,
    Shelves,
    Statuses,
}

impl Filter {
    /// The WHERE clause; binds ?1 user, ?2 query, ?3 author_id, ?4 series, ?5..?10 the groups (JSON arrays).
    fn cond(&self) -> String {
        let mut c = format!(
            "b.missing = 0
             AND (?2 IS NULL OR b.title LIKE ?2 OR b.series LIKE ?2 OR EXISTS (SELECT 1 FROM book_authors ba
                  JOIN authors a ON a.id = ba.author_id WHERE ba.book_id = b.id AND a.name LIKE ?2))
             AND (?3 IS NULL OR EXISTS (SELECT 1 FROM book_authors ba WHERE ba.book_id = b.id AND ba.author_id = ?3))
             AND (?4 IS NULL OR b.series = ?4)
             AND (json_array_length(?5) = 0 OR EXISTS (SELECT 1 FROM book_authors ba WHERE ba.book_id = b.id
                  AND ba.author_id IN (SELECT value FROM json_each(?5))))
             AND (json_array_length(?6) = 0 OR b.series IN (SELECT value FROM json_each(?6)))
             AND (json_array_length(?7) = 0 OR b.format IN (SELECT value FROM json_each(?7)))
             AND (json_array_length(?8) = 0 OR {LANG_EXPR} IN (SELECT value FROM json_each(?8)))
             AND (json_array_length(?9) = 0 OR {SHELF_EXPR} IN (SELECT value FROM json_each(?9)))
             AND (json_array_length(?10) = 0 OR {STATUS_EXPR} IN (SELECT value FROM json_each(?10)))"
        );
        if self.reading {
            c.push_str(" AND p.fraction IS NOT NULL AND p.fraction < 0.99");
        }
        c
    }

    fn like(&self) -> Option<String> {
        self.query.as_deref().map(str::trim).filter(|q| !q.is_empty()).map(|q| format!("%{}%", q.replace(['%', '_'], "")))
    }

    /// The same filter without one group's choices (facet counts for that group).
    fn without(&self, g: Group) -> Filter {
        let mut f = self.clone();
        match g {
            Group::Authors => f.authors.clear(),
            Group::Series => f.series_in.clear(),
            Group::Formats => f.formats.clear(),
            Group::Languages => f.languages.clear(),
            Group::Shelves => f.shelves.clear(),
            Group::Statuses => f.statuses.clear(),
        }
        f
    }

    fn bind<'q, O>(
        &self,
        q: sqlx::query::QueryAs<'q, sqlx::Sqlite, O, sqlx::sqlite::SqliteArguments>,
        user_id: i64,
    ) -> sqlx::query::QueryAs<'q, sqlx::Sqlite, O, sqlx::sqlite::SqliteArguments> {
        let json = |v: &Vec<String>| serde_json::to_string(v).unwrap_or_else(|_| "[]".into());
        q.bind(user_id)
            .bind(self.like())
            .bind(self.author_id)
            .bind(self.series.clone())
            .bind(serde_json::to_string(&self.authors).unwrap_or_else(|_| "[]".into()))
            .bind(json(&self.series_in))
            .bind(json(&self.formats))
            .bind(json(&self.languages))
            .bind(json(&self.shelves))
            .bind(json(&self.statuses))
    }
}

pub async fn list_books(
    pool: &SqlitePool,
    user_id: i64,
    f: &Filter,
    sort: Sort,
    offset: i64,
    limit: i64,
) -> sqlx::Result<(i64, Vec<Book>)> {
    let cond = f.cond();
    let from = "FROM books b LEFT JOIN progress p ON p.book_id = b.id AND p.user_id = ?1";
    // The SQL text varies with the filter and the sort order but is put together from the
    // constants in this file only (`Filter::cond`, `Sort::order`); every value is bound.
    let count = AssertSqlSafe(format!("SELECT COUNT(*) {from} WHERE {cond}"));
    let (total,): (i64,) = f.bind(sqlx::query_as(count), user_id).fetch_one(pool).await?;
    let sql = AssertSqlSafe(format!("{BOOK_SELECT} WHERE {cond} ORDER BY {} LIMIT ?11 OFFSET ?12", sort.order()));
    let rows = f.bind(sqlx::query_as(sql), user_id).bind(limit).bind(offset).fetch_all(pool).await?;
    Ok((total, rows))
}

/// One value of a filter group and how many books it would show with the other groups applied.
#[derive(Debug, Clone, FromRow, Serialize)]
pub struct Facet {
    pub value: String,
    pub label: String,
    pub count: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Facets {
    pub shelves: Vec<Facet>,
    pub authors: Vec<Facet>,
    pub series: Vec<Facet>,
    pub formats: Vec<Facet>,
    pub languages: Vec<Facet>,
    pub statuses: Vec<Facet>,
}

pub async fn facets(pool: &SqlitePool, user_id: i64, f: &Filter) -> sqlx::Result<Facets> {
    let from = "FROM books b LEFT JOIN progress p ON p.book_id = b.id AND p.user_id = ?1";
    // `sql` is put together below from the constants in this file only (the expressions named
    // here and `Filter::cond`); every value is bound.
    async fn run(pool: &SqlitePool, user_id: i64, f: &Filter, sql: String) -> sqlx::Result<Vec<Facet>> {
        f.bind(sqlx::query_as(AssertSqlSafe(sql)), user_id).fetch_all(pool).await
    }
    let simple = |g: Group, expr: &'static str| {
        let f = f.without(g);
        let sql = format!(
            "SELECT {expr} AS value, {expr} AS label, COUNT(*) AS count {from} WHERE {} AND {expr} IS NOT NULL
             GROUP BY 1 ORDER BY 1 COLLATE NOCASE",
            f.cond()
        );
        (f, sql)
    };
    let (fs, shelves) = simple(Group::Shelves, SHELF_EXPR);
    let (fse, series) = simple(Group::Series, "b.series");
    let (ff, formats) = simple(Group::Formats, "b.format");
    let (fl, languages) = simple(Group::Languages, LANG_EXPR);
    let (fst, statuses) = simple(Group::Statuses, STATUS_EXPR);
    let fa = f.without(Group::Authors);
    let authors = format!(
        "SELECT CAST(a.id AS TEXT) AS value, a.name AS label, COUNT(*) AS count {from}
         JOIN book_authors ba ON ba.book_id = b.id JOIN authors a ON a.id = ba.author_id
         WHERE {} GROUP BY a.id ORDER BY a.sort_name COLLATE NOCASE",
        fa.cond()
    );
    let mut out = Facets {
        shelves: run(pool, user_id, &fs, shelves).await?,
        authors: run(pool, user_id, &fa, authors).await?,
        series: run(pool, user_id, &fse, series).await?,
        formats: run(pool, user_id, &ff, formats).await?,
        languages: run(pool, user_id, &fl, languages).await?,
        statuses: run(pool, user_id, &fst, statuses).await?,
    };
    // chosen values the other groups now rule out still show (count 0), so they can be seen and unticked
    fn keep(list: &mut Vec<Facet>, chosen: &[String], label: impl Fn(&str) -> String) {
        for v in chosen {
            if !list.iter().any(|f| &f.value == v) {
                list.push(Facet { value: v.clone(), label: label(v), count: 0 });
            }
        }
    }
    let ids = serde_json::to_string(&f.authors).unwrap_or_else(|_| "[]".into());
    let names: Vec<(i64, String)> = sqlx::query_as("SELECT id, name FROM authors WHERE id IN (SELECT value FROM json_each(?))")
        .bind(ids)
        .fetch_all(pool)
        .await?;
    let chosen_authors: Vec<String> = f.authors.iter().map(i64::to_string).collect();
    keep(&mut out.authors, &chosen_authors, |v| {
        names.iter().find(|(id, _)| id.to_string() == v).map(|(_, n)| n.clone()).unwrap_or_else(|| v.to_string())
    });
    keep(&mut out.shelves, &f.shelves, str::to_string);
    keep(&mut out.series, &f.series_in, str::to_string);
    keep(&mut out.formats, &f.formats, str::to_string);
    keep(&mut out.languages, &f.languages, str::to_string);
    keep(&mut out.statuses, &f.statuses, str::to_string);
    Ok(out)
}

pub async fn get_book(pool: &SqlitePool, user_id: i64, id: i64) -> sqlx::Result<Option<Book>> {
    sqlx::query_as(concat!(book_select!(), " WHERE b.id = ?2 AND b.missing = 0"))
        .bind(user_id)
        .bind(id)
        .fetch_optional(pool)
        .await
}

#[derive(Debug, Clone, FromRow, Serialize)]
pub struct AuthorCount {
    pub id: i64,
    pub name: String,
    pub books: i64,
}

pub async fn list_authors(pool: &SqlitePool) -> sqlx::Result<Vec<AuthorCount>> {
    sqlx::query_as(
        "SELECT a.id, a.name, COUNT(*) AS books FROM authors a JOIN book_authors ba ON ba.author_id = a.id
         JOIN books b ON b.id = ba.book_id AND b.missing = 0 GROUP BY a.id ORDER BY a.sort_name COLLATE NOCASE",
    )
    .fetch_all(pool)
    .await
}

pub async fn author_name(pool: &SqlitePool, id: i64) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("SELECT name FROM authors WHERE id = ?").bind(id).fetch_optional(pool).await
}

#[derive(Debug, Clone, FromRow, Serialize)]
pub struct SeriesCount {
    pub name: String,
    pub books: i64,
}

pub async fn list_series(pool: &SqlitePool) -> sqlx::Result<Vec<SeriesCount>> {
    sqlx::query_as(
        "SELECT series AS name, COUNT(*) AS books FROM books WHERE missing = 0 AND series IS NOT NULL
         GROUP BY series ORDER BY series COLLATE NOCASE",
    )
    .fetch_all(pool)
    .await
}

#[derive(Debug, Clone, FromRow, Serialize)]
pub struct LibraryStats {
    pub books: i64,
    pub authors: i64,
    pub series: i64,
    pub bytes: i64,
}

pub async fn stats(pool: &SqlitePool) -> sqlx::Result<LibraryStats> {
    sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM books WHERE missing = 0) AS books,
                (SELECT COUNT(*) FROM authors) AS authors,
                (SELECT COUNT(DISTINCT series) FROM books WHERE missing = 0 AND series IS NOT NULL) AS series,
                (SELECT COALESCE(SUM(size), 0) FROM books WHERE missing = 0) AS bytes",
    )
    .fetch_one(pool)
    .await
}

// --- reading progress ---

#[derive(Debug, Clone, FromRow, Serialize)]
pub struct Progress {
    pub cfi: Option<String>,
    pub fraction: f64,
    pub spine_index: Option<i64>,
    pub source: String,
    pub device: Option<String>,
    pub updated_at: i64,
}

pub async fn get_progress(pool: &SqlitePool, user_id: i64, book_id: i64) -> sqlx::Result<Option<Progress>> {
    sqlx::query_as("SELECT cfi, fraction, spine_index, source, device, updated_at FROM progress WHERE user_id = ? AND book_id = ?")
        .bind(user_id)
        .bind(book_id)
        .fetch_optional(pool)
        .await
}

pub async fn put_progress(pool: &SqlitePool, user_id: i64, book_id: i64, p: &Progress) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO progress (user_id, book_id, cfi, fraction, spine_index, source, device, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(user_id, book_id) DO UPDATE SET cfi = excluded.cfi, fraction = excluded.fraction,
           spine_index = excluded.spine_index, source = excluded.source, device = excluded.device, updated_at = excluded.updated_at",
    )
    .bind(user_id)
    .bind(book_id)
    .bind(&p.cfi)
    .bind(p.fraction)
    .bind(p.spine_index)
    .bind(&p.source)
    .bind(&p.device)
    .bind(p.updated_at)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn delete_progress(pool: &SqlitePool, user_id: i64, book_id: i64) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM progress WHERE user_id = ? AND book_id = ?").bind(user_id).bind(book_id).execute(pool).await?;
    Ok(())
}

// --- KOSync ---

#[derive(Debug, Clone, FromRow)]
pub struct KosyncRow {
    pub book_id: Option<i64>,
    pub progress: String,
    pub percentage: f64,
    pub device: String,
    pub device_id: Option<String>,
    pub updated_at: i64,
}

pub async fn book_by_md5(pool: &SqlitePool, md5: &str) -> sqlx::Result<Option<i64>> {
    sqlx::query_scalar(
        "SELECT h.book_id FROM book_hashes h JOIN books b ON b.id = h.book_id WHERE h.md5 = ? ORDER BY b.missing, h.created_at DESC LIMIT 1",
    )
    .bind(md5)
    .fetch_optional(pool)
    .await
}

/// A book whose file name is `name` — only when exactly one matches.
pub async fn book_by_file_name(pool: &SqlitePool, name: &str) -> sqlx::Result<Option<i64>> {
    let name = name.rsplit('/').next().unwrap_or(name);
    if name.is_empty() {
        return Ok(None);
    }
    let ids: Vec<i64> = sqlx::query_scalar("SELECT id FROM books WHERE missing = 0 AND (path = ?1 OR path LIKE '%/' || ?1) LIMIT 2")
        .bind(name)
        .fetch_all(pool)
        .await?;
    Ok((ids.len() == 1).then(|| ids[0]))
}

pub async fn get_kosync(pool: &SqlitePool, user_id: i64, document: &str) -> sqlx::Result<Option<KosyncRow>> {
    sqlx::query_as("SELECT book_id, progress, percentage, device, device_id, updated_at FROM kosync_progress WHERE user_id = ? AND document = ?")
        .bind(user_id)
        .bind(document)
        .fetch_optional(pool)
        .await
}

pub async fn put_kosync(pool: &SqlitePool, user_id: i64, document: &str, r: &KosyncRow) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO kosync_progress (user_id, document, book_id, progress, percentage, device, device_id, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(user_id, document) DO UPDATE SET book_id = excluded.book_id, progress = excluded.progress,
           percentage = excluded.percentage, device = excluded.device, device_id = excluded.device_id, updated_at = excluded.updated_at",
    )
    .bind(user_id)
    .bind(document)
    .bind(r.book_id)
    .bind(&r.progress)
    .bind(r.percentage)
    .bind(&r.device)
    .bind(&r.device_id)
    .bind(r.updated_at)
    .execute(pool)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn book(path: &str, title: &str, md5: &str, authors: &[&str]) -> BookWrite {
        BookWrite {
            path: path.into(),
            format: "epub".into(),
            size: 10,
            mtime: 1,
            sha256: format!("sha-{path}"),
            kosync_md5: md5.into(),
            title: title.into(),
            sort_title: title.to_lowercase(),
            authors: authors.iter().map(|a| (a.to_string(), a.to_string())).collect(),
            ..Default::default()
        }
    }

    fn oidc_cfg(auto_create: bool) -> OidcConfig {
        OidcConfig {
            issuer: "https://accounts.example.com".into(),
            client_id: "books".into(),
            client_secret_file: "/nonexistent".into(),
            label: "Kutup".into(),
            password_login: true,
            auto_create,
            admin_group: "admins".into(),
            allowed_groups: vec![],
            session_hours: 24,
            ca_file: None,
        }
    }

    fn claims(sub: &str, username: &str, groups: &[&str]) -> Identity {
        Identity { subject: sub.into(), username: username.into(), groups: groups.iter().map(|g| g.to_string()).collect(), ..Default::default() }
    }

    #[tokio::test]
    async fn oidc_sign_in_never_links_by_username() {
        let pool = test_pool().await;
        let cfg = oidc_cfg(true);
        let alice = create_user(&pool, "alice", "hash", true, 1).await.unwrap().unwrap();

        // someone holding the name "alice" (any case) at the provider does not get the local account
        for name in ["alice", "Alice"] {
            assert_eq!(oidc_user(&pool, &claims("sub-evil", name, &["admins"]), &cfg, 2).await.unwrap(), Err(SignInRefusal::UsernameTaken));
        }
        assert!(!user_oidc_linked(&pool, alice).await.unwrap());
        assert_eq!(user_count(&pool).await.unwrap(), 1);

        // a new name creates a user linked by subject; later sign-ins find it by subject even
        // when the provider's username changed (also to a name that is taken here)
        let bob = oidc_user(&pool, &claims("sub-bob", "bob", &[]), &cfg, 3).await.unwrap().unwrap();
        assert_ne!(bob, alice);
        assert_eq!(oidc_user(&pool, &claims("sub-bob", "alice", &[]), &cfg, 4).await.unwrap(), Ok(bob));
        assert_eq!(user_hash(&pool, bob).await.unwrap().as_deref(), Some("!"), "no passphrase signs an OIDC-only user in");
        assert!(!crate::auth::verify_password("!", "!"));

        // names that cannot be usernames here
        for name in ["", "bad name", "a/b"] {
            assert_eq!(oidc_user(&pool, &claims("sub-x", name, &[]), &cfg, 5).await.unwrap(), Err(SignInRefusal::UsernameInvalid), "{name:?}");
        }

        // explicit link of the existing account; then the identity signs in as alice
        assert_eq!(link_oidc(&pool, alice, "sub-bob").await.unwrap(), Err(LinkRefusal::InUse));
        assert_eq!(link_oidc(&pool, 999, "sub-alice").await.unwrap(), Err(LinkRefusal::NoSuchUser));
        assert_eq!(link_oidc(&pool, alice, "sub-alice").await.unwrap(), Ok(()));
        assert_eq!(link_oidc(&pool, alice, "sub-alice").await.unwrap(), Ok(()), "same link again is fine");
        assert_eq!(link_oidc(&pool, alice, "sub-other").await.unwrap(), Err(LinkRefusal::AlreadyLinked));
        assert_eq!(oidc_user(&pool, &claims("sub-alice", "whatever", &[]), &cfg, 6).await.unwrap(), Ok(alice));
        let users = list_users(&pool).await.unwrap();
        let a = users.iter().find(|u| u.id == alice).unwrap();
        assert!(a.kutup_linked && !a.is_admin, "admin group membership is synced at sign-in");

        // unlinked again: back to refused
        assert!(unlink_oidc(&pool, alice).await.unwrap());
        assert!(!unlink_oidc(&pool, alice).await.unwrap());
        assert_eq!(oidc_user(&pool, &claims("sub-alice", "alice", &[]), &cfg, 7).await.unwrap(), Err(SignInRefusal::UsernameTaken));
    }

    #[tokio::test]
    async fn oidc_without_auto_create_and_groups() {
        let pool = test_pool().await;
        let mut cfg = oidc_cfg(false);
        assert_eq!(oidc_user(&pool, &claims("s1", "carol", &[]), &cfg, 1).await.unwrap(), Err(SignInRefusal::NotLinked));
        assert_eq!(user_count(&pool).await.unwrap(), 0);
        let carol = create_user(&pool, "carol", "hash", false, 1).await.unwrap().unwrap();
        assert_eq!(oidc_user(&pool, &claims("s1", "carol", &[]), &cfg, 2).await.unwrap(), Err(SignInRefusal::UsernameTaken));
        link_oidc(&pool, carol, "s1").await.unwrap().unwrap();
        assert_eq!(oidc_user(&pool, &claims("s1", "carol", &["admins"]), &cfg, 3).await.unwrap(), Ok(carol));
        cfg.allowed_groups = vec!["readers".into()];
        assert_eq!(oidc_user(&pool, &claims("s1", "carol", &["admins"]), &cfg, 4).await.unwrap(), Err(SignInRefusal::NotAllowed));
        sqlx::query("UPDATE users SET disabled = 1 WHERE id = ?").bind(carol).execute(&pool).await.unwrap();
        assert_eq!(oidc_user(&pool, &claims("s1", "carol", &["readers"]), &cfg, 5).await.unwrap(), Err(SignInRefusal::Disabled));
    }

    #[tokio::test]
    async fn admin_group_is_synced_or_left_alone() {
        let pool = test_pool().await;
        let is_admin = async |id: i64| sqlx::query_scalar::<_, bool>("SELECT is_admin FROM users WHERE id = ?").bind(id).fetch_one(&pool).await.unwrap();
        let synced = oidc_cfg(true);
        let dan = oidc_user(&pool, &claims("s-dan", "dan", &["admins"]), &synced, 1).await.unwrap().unwrap();
        assert!(is_admin(dan).await, "created as an admin");
        oidc_user(&pool, &claims("s-dan", "dan", &[]), &synced, 2).await.unwrap().unwrap();
        assert!(!is_admin(dan).await, "left the group: no admin at the next sign-in");

        // admin_group = "": this app's own setting stays, whatever the groups say
        let local = OidcConfig { admin_group: String::new(), ..oidc_cfg(true) };
        oidc_user(&pool, &claims("s-dan", "dan", &["admins"]), &local, 3).await.unwrap().unwrap();
        assert!(!is_admin(dan).await);
        sqlx::query("UPDATE users SET is_admin = 1 WHERE id = ?").bind(dan).execute(&pool).await.unwrap();
        oidc_user(&pool, &claims("s-dan", "dan", &[]), &local, 4).await.unwrap().unwrap();
        assert!(is_admin(dan).await);
        let eve = oidc_user(&pool, &claims("s-eve", "eve", &["admins"]), &local, 5).await.unwrap().unwrap();
        assert!(!is_admin(eve).await, "a new user is no admin when roles are local");
    }

    #[tokio::test]
    async fn kutup_sessions_have_a_fixed_end() {
        let pool = test_pool().await;
        let u = create_user(&pool, "alice", "hash", false, 1).await.unwrap().unwrap();
        // a passphrase session slides; a Kutup session ends at its fixed end even when touched
        create_session(&pool, "pw", u, 0, 1000, None).await.unwrap();
        create_session(&pool, "kutup", u, 0, 1000, Some(KutupSession { absolute_expires_at: 500, id_token: "h.c.s" })).await.unwrap();
        let s = session_user(&pool, "kutup", 499).await.unwrap().unwrap();
        assert_eq!(s.absolute_expires_at, Some(500));
        assert_eq!(session_user(&pool, "pw", 499).await.unwrap().unwrap().absolute_expires_at, None);
        touch_session(&pool, "kutup", 400, 5000).await.unwrap();
        touch_session(&pool, "pw", 400, 5000).await.unwrap();
        assert!(session_user(&pool, "kutup", 500).await.unwrap().is_none());
        assert!(session_user(&pool, "pw", 500).await.unwrap().is_some());
        prune_sessions(&pool, 500).await.unwrap();
        let left: Vec<String> = sqlx::query_scalar("SELECT token_hash FROM sessions").fetch_all(&pool).await.unwrap();
        assert_eq!(left, ["pw"]);

        // ending a session hands back the ID token it began with
        create_session(&pool, "kutup2", u, 0, 1000, Some(KutupSession { absolute_expires_at: 900, id_token: "h.c.s" })).await.unwrap();
        assert_eq!(delete_session(&pool, "kutup2").await.unwrap().as_deref(), Some("h.c.s"));
        assert_eq!(delete_session(&pool, "pw").await.unwrap(), None);
        assert_eq!(delete_session(&pool, "gone").await.unwrap(), None);

        // removing the link ends the sessions that began with Kutup, and only those
        link_oidc(&pool, u, "sub-alice").await.unwrap().unwrap();
        create_session(&pool, "pw", u, 0, 1000, None).await.unwrap();
        create_session(&pool, "kutup", u, 0, 1000, Some(KutupSession { absolute_expires_at: 900, id_token: "h.c.s" })).await.unwrap();
        assert!(unlink_oidc(&pool, u).await.unwrap());
        assert!(session_user(&pool, "kutup", 1).await.unwrap().is_none());
        assert!(session_user(&pool, "pw", 1).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn books_authors_progress() {
        let pool = test_pool().await;
        let uid = create_user(&pool, "alice", "h", true, 1).await.unwrap().unwrap();
        assert!(create_user(&pool, "ALICE", "h", false, 1).await.unwrap().is_none());

        // progress for a document we don't know yet is attached when the file shows up
        let early = KosyncRow {
            book_id: None,
            progress: "/body/DocFragment[2].0".into(),
            percentage: 0.2,
            device: "Kobo".into(),
            device_id: Some("d1".into()),
            updated_at: 5,
        };
        put_kosync(&pool, uid, "m1", &early).await.unwrap();

        let a = write_book(&pool, None, "u1", &book("a.epub", "Alpha", "m1", &["Zed", "Amy"]), 10).await.unwrap();
        let b = write_book(&pool, None, "u2", &book("b.epub", "Beta", "m2", &["Amy"]), 20).await.unwrap();
        assert_eq!(get_kosync(&pool, uid, "m1").await.unwrap().unwrap().book_id, Some(a));
        assert_eq!(book_by_md5(&pool, "m2").await.unwrap(), Some(b));

        let (n, rows) = list_books(&pool, uid, &Filter::default(), Sort::Recent, 0, 10).await.unwrap();
        assert_eq!(n, 2);
        assert_eq!(rows[0].title, "Beta");
        assert_eq!(rows[1].authors(), vec!["Zed".to_string(), "Amy".to_string()]);

        let f = Filter { query: Some("zed".into()), ..Default::default() };
        let (n, rows) = list_books(&pool, uid, &f, Sort::Title, 0, 10).await.unwrap();
        assert_eq!((n, rows[0].id), (1, a));

        let authors = list_authors(&pool).await.unwrap();
        let amy = authors.iter().find(|x| x.name == "Amy").unwrap();
        assert_eq!(amy.books, 2);
        let f = Filter { author_id: Some(amy.id), ..Default::default() };
        assert_eq!(list_books(&pool, uid, &f, Sort::Title, 0, 10).await.unwrap().0, 2);

        let p = Progress { cfi: Some("epubcfi(/6/2)".into()), fraction: 0.5, spine_index: None, source: "web".into(), device: None, updated_at: 30 };
        put_progress(&pool, uid, a, &p).await.unwrap();
        let f = Filter { reading: true, ..Default::default() };
        let (n, rows) = list_books(&pool, uid, &f, Sort::LastRead, 0, 10).await.unwrap();
        assert_eq!((n, rows[0].fraction), (1, Some(0.5)));
        let st = |s: &[&str]| Filter { statuses: s.iter().map(|x| x.to_string()).collect(), ..Default::default() };
        assert_eq!(list_books(&pool, uid, &st(&["reading"]), Sort::Title, 0, 10).await.unwrap().0, 1);
        assert_eq!(list_books(&pool, uid, &st(&["unread"]), Sort::Title, 0, 10).await.unwrap().0, 1);
        assert_eq!(list_books(&pool, uid, &st(&["unread", "reading"]), Sort::Title, 0, 10).await.unwrap().0, 2);
        assert_eq!(list_books(&pool, uid, &st(&["finished"]), Sort::Title, 0, 10).await.unwrap().0, 0);

        // re-writing a book with fewer authors drops orphans
        write_book(&pool, Some(a), "u1", &book("a.epub", "Alpha", "m1b", &["Amy"]), 40).await.unwrap();
        assert!(list_authors(&pool).await.unwrap().iter().all(|x| x.name != "Zed"));
        // the old hash still maps to the book
        assert_eq!(book_by_md5(&pool, "m1").await.unwrap(), Some(a));

        set_missing(&pool, b, 50).await.unwrap();
        assert_eq!(stats(&pool).await.unwrap().books, 1);
        assert!(get_book(&pool, uid, b).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn filter_groups_and_facets() {
        let pool = test_pool().await;
        let uid = create_user(&pool, "alice", "h", false, 1).await.unwrap().unwrap();
        let add = |path: &'static str, title: &'static str, authors: &'static [&'static str], lang: &'static str, series: Option<&'static str>| {
            let pool = pool.clone();
            async move {
                let mut b = book(path, title, path, authors);
                b.format = path.rsplit('.').next().unwrap().into();
                b.language = Some(lang.into());
                b.series = series.map(str::to_string);
                write_book(&pool, None, path, &b, 1).await.unwrap()
            }
        };
        add("Edebiyat/Camus/Veba.epub", "Veba", &["Albert Camus"], "tr", None).await;
        add("Edebiyat/Camus/Yabancı.pdf", "Yabancı", &["Albert Camus"], "tr-TR", None).await;
        add("Bilimkurgu/Asimov/Vakıf.epub", "Vakıf", &["Isaac Asimov"], "tr", Some("Vakıf")).await;
        add("Teknik/CS/Algorithms.pdf", "Algorithms", &["Robert Sedgewick", "Kevin Wayne"], "en", None).await;
        let n = |f: Filter| {
            let pool = pool.clone();
            async move { list_books(&pool, uid, &f, Sort::Title, 0, 50).await.unwrap().0 }
        };
        assert_eq!(n(Filter { shelves: vec!["Edebiyat".into()], ..Default::default() }).await, 2);
        assert_eq!(n(Filter { languages: vec!["tr".into()], ..Default::default() }).await, 3, "tr-TR counts as tr");
        assert_eq!(n(Filter { formats: vec!["pdf".into()], languages: vec!["tr".into()], ..Default::default() }).await, 1, "groups: AND");
        assert_eq!(n(Filter { shelves: vec!["Edebiyat".into(), "Teknik".into()], ..Default::default() }).await, 3, "values: OR");
        let camus = list_authors(&pool).await.unwrap().into_iter().find(|a| a.name == "Albert Camus").unwrap().id;
        assert_eq!(n(Filter { authors: vec![camus], formats: vec!["epub".into()], ..Default::default() }).await, 1);
        assert_eq!(n(Filter { series_in: vec!["Vakıf".into()], ..Default::default() }).await, 1);

        // facets: a group's own choice doesn't narrow its own counts, the others do
        let f = Filter { formats: vec!["pdf".into()], ..Default::default() };
        let fc = facets(&pool, uid, &f).await.unwrap();
        let count = |v: &Vec<Facet>, value: &str| v.iter().find(|x| x.value == value).map(|x| x.count);
        assert_eq!(count(&fc.formats, "epub"), Some(2));
        assert_eq!(count(&fc.formats, "pdf"), Some(2));
        assert_eq!(count(&fc.shelves, "Edebiyat"), Some(1));
        assert_eq!(count(&fc.shelves, "Bilimkurgu"), None);
        assert_eq!(count(&fc.languages, "tr"), Some(1));
        assert_eq!(count(&fc.authors, &camus.to_string()).unwrap(), 1);
        assert!(fc.authors.iter().any(|a| a.label == "Kevin Wayne"));
        assert!(fc.series.is_empty(), "no PDF has a series");
        assert_eq!(count(&fc.statuses, "unread"), Some(2));
        // a chosen value the others rule out stays listed, with its name and 0
        let f = Filter { formats: vec!["pdf".into()], authors: vec![camus], shelves: vec!["Bilimkurgu".into()], ..Default::default() };
        let fc = facets(&pool, uid, &f).await.unwrap();
        let c = fc.authors.iter().find(|a| a.value == camus.to_string()).unwrap();
        assert_eq!((c.label.as_str(), c.count), ("Albert Camus", 0));
        assert_eq!(count(&fc.shelves, "Bilimkurgu"), Some(0));
    }

    #[tokio::test]
    async fn app_passwords() {
        let pool = test_pool().await;
        let uid = create_user(&pool, "alice", "h", false, 1).await.unwrap().unwrap();
        let id = create_app_password(&pool, uid, "Kobo", "sha", "md5", "md5b", "ab12", 1).await.unwrap();
        assert_eq!(device_user(&pool, "alice", "sha", false).await.unwrap().unwrap().app_id, id);
        assert_eq!(device_user(&pool, "alice", "md5", true).await.unwrap().unwrap().user_id, uid);
        assert_eq!(device_user(&pool, "alice", "md5b", true).await.unwrap().unwrap().user_id, uid);
        assert!(device_user(&pool, "alice", "md5", false).await.unwrap().is_none());
        assert!(device_user(&pool, "bb", "sha", false).await.unwrap().is_none());
        assert!(delete_app_password(&pool, uid, id).await.unwrap());
        assert!(device_user(&pool, "alice", "sha", false).await.unwrap().is_none());
    }
}

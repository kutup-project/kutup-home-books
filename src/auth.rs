//! Users log in with username + passphrase and get an HttpOnly session cookie.
//!
//! - Passphrases are stored as argon2id hashes in the users table.
//! - The cookie holds a random 256-bit token; the database only stores its SHA-256.
//! - State-changing requests must come from an allowed Origin (CSRF protection on top of SameSite=Strict).
//! - Devices and apps (OPDS readers, KOReader) use generated app passwords instead of the passphrase:
//!   HTTP Basic is checked against the SHA-256, KOSync's `x-auth-key` (md5 of the password) against the MD5.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::sync::LazyLock;

use argon2::Argon2;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::http::{HeaderMap, Method, header};
use rand_core::{OsRng, RngCore};
use sha2::{Digest, Sha256};

use crate::api::AppState;
use crate::db::{self, SessionUser};
use crate::error::ApiError;
use crate::now;

pub const COOKIE: &str = "kutup_books_session";
pub const MIN_PASSWORD_CHARS: usize = 12;
const MAX_PASSWORD_CHARS: usize = 1024;
/// Failed logins allowed per window before answering 429.
const MAX_FAILURES: usize = 10;
const FAILURE_WINDOW_SECS: i64 = 15 * 60;

/// Verified against when the username does not exist, so both cases take the same time.
static DUMMY_HASH: LazyLock<String> =
    LazyLock::new(|| hash_password("dummy passphrase for timing").expect("hash dummy"));

pub fn hash_password(password: &str) -> anyhow::Result<String> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| anyhow::anyhow!("hashing failed: {e}"))
}

pub fn verify_password(password: &str, phc: &str) -> bool {
    PasswordHash::new(phc).is_ok_and(|h| {
        Argon2::default()
            .verify_password(password.as_bytes(), &h)
            .is_ok()
    })
}

/// Runs the (slow) hash off the async runtime.
pub async fn hash_password_async(password: String) -> Result<String, ApiError> {
    tokio::task::spawn_blocking(move || hash_password(&password))
        .await
        .map_err(|e| ApiError::Internal(e.into()))?
        .map_err(ApiError::Internal)
}

/// Verifies off the async runtime; `None` hash means "unknown user" (still costs one verify).
pub async fn verify_password_async(password: String, phc: Option<String>) -> bool {
    tokio::task::spawn_blocking(move || {
        let ok = verify_password(&password, phc.as_deref().unwrap_or(&DUMMY_HASH));
        ok && phc.is_some()
    })
    .await
    .unwrap_or(false)
}

pub fn check_new_password(p: &str) -> Result<(), ApiError> {
    let n = p.chars().count();
    if n < MIN_PASSWORD_CHARS {
        return Err(ApiError::BadRequest(format!(
            "passphrase needs at least {MIN_PASSWORD_CHARS} characters"
        )));
    }
    if n > MAX_PASSWORD_CHARS {
        return Err(ApiError::BadRequest("passphrase is too long".into()));
    }
    Ok(())
}

/// 1-32 chars: letters, digits, '.', '_', '-'.
pub fn check_username(u: &str) -> Result<(), ApiError> {
    let ok = (1..=32).contains(&u.len())
        && u.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if ok {
        Ok(())
    } else {
        Err(ApiError::BadRequest(
            "username: 1-32 characters, letters, digits, '.', '_' or '-'".into(),
        ))
    }
}

pub fn new_token() -> String {
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    hex(&bytes)
}

pub fn hash_token(token: &str) -> String {
    hex(&Sha256::digest(token.as_bytes()))
}

pub fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

pub fn session_cookie(token: &str, max_age_secs: i64, secure: bool) -> String {
    let secure = if secure { "; Secure" } else { "" };
    format!("{COOKIE}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={max_age_secs}{secure}")
}

pub fn read_cookie(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, v)| *k == COOKIE && !v.is_empty())
        .map(|(_, v)| v.to_string())
}

/// Rejects state-changing requests whose Origin is missing or not allowed.
pub fn check_origin(
    method: &Method,
    headers: &HeaderMap,
    allowed: &[String],
) -> Result<(), ApiError> {
    if matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS) {
        return Ok(());
    }
    match headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
        Some(o) if allowed.iter().any(|a| a == o) => Ok(()),
        Some(_) => Err(ApiError::Forbidden("origin not allowed")),
        None => Err(ApiError::Forbidden("missing Origin header")),
    }
}

/// Sliding-window counter of failed logins (process-wide).
#[derive(Default)]
pub struct LoginLimiter {
    failures: VecDeque<i64>,
}

impl LoginLimiter {
    pub fn blocked(&mut self, now: i64) -> bool {
        while self
            .failures
            .front()
            .is_some_and(|t| *t <= now - FAILURE_WINDOW_SECS)
        {
            self.failures.pop_front();
        }
        self.failures.len() >= MAX_FAILURES
    }

    pub fn fail(&mut self, now: i64) {
        self.failures.push_back(now);
    }
}

/// Extractor: a logged-in, enabled user. Also enforces the Origin check.
pub struct CurrentUser {
    pub user: SessionUser,
    pub token_hash: String,
}

impl FromRequestParts<AppState> for CurrentUser {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, st: &AppState) -> Result<Self, Self::Rejection> {
        check_origin(&parts.method, &parts.headers, &st.cfg.allowed_origins)?;
        let token = read_cookie(&parts.headers).ok_or(ApiError::Unauthorized)?;
        let token_hash = hash_token(&token);
        let now = now();
        let user = db::session_user(&st.pool, &token_hash, now)
            .await?
            .ok_or(ApiError::Unauthorized)?;
        // sliding expiry, written at most once per hour
        if now - user.last_seen > 3600 {
            db::touch_session(&st.pool, &token_hash, now, now + st.session_secs()).await?;
        }
        Ok(CurrentUser { user, token_hash })
    }
}

/// Extractor: like [`CurrentUser`] but must be an admin.
pub struct AdminUser(pub CurrentUser);

impl FromRequestParts<AppState> for AdminUser {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, st: &AppState) -> Result<Self, Self::Rejection> {
        let cu = CurrentUser::from_request_parts(parts, st).await?;
        if !cu.user.is_admin {
            return Err(ApiError::Forbidden("admins only"));
        }
        Ok(AdminUser(cu))
    }
}

/// App password: 4 groups of 4 from an unambiguous alphabet (80 bits), e.g. "k7mq-2xpa-…".
pub fn new_app_password() -> String {
    const ALPHABET: &[u8] = b"abcdefghijkmnpqrstuvwxyz23456789";
    let mut bytes = [0u8; 16];
    OsRng.fill_bytes(&mut bytes);
    let chars: Vec<char> = bytes.iter().map(|b| ALPHABET[(*b as usize) % ALPHABET.len()] as char).collect();
    chars.chunks(4).map(|c| c.iter().collect::<String>()).collect::<Vec<_>>().join("-")
}

pub fn md5_hex(s: &str) -> String {
    use md5::{Digest as _, Md5};
    hex(&Md5::digest(s.as_bytes()))
}

/// `Authorization: Basic …` → (user, password).
pub fn basic_credentials(headers: &HeaderMap) -> Option<(String, String)> {
    use base64::Engine as _;
    let v = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, data) = v.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("basic") {
        return None;
    }
    let raw = base64::engine::general_purpose::STANDARD.decode(data.trim()).ok()?;
    let s = String::from_utf8(raw).ok()?;
    let (u, p) = s.split_once(':')?;
    Some((u.to_string(), p.to_string()))
}

/// Normalises a typed app password: lowercase, spaces removed (dashes optional).
pub fn normalize_app_password(p: &str) -> String {
    let compact: String = p.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase();
    if compact.len() == 16 {
        compact.as_bytes().chunks(4).map(|c| String::from_utf8_lossy(c).into_owned()).collect::<Vec<_>>().join("-")
    } else {
        p.trim().to_string()
    }
}

/// A user authenticated with an app password.
pub async fn device_by_password(st: &AppState, user: &str, password: &str) -> Option<db::DeviceUser> {
    let digest = hash_token(&normalize_app_password(password));
    let d = db::device_user(&st.pool, user.trim(), &digest, false).await.ok().flatten()?;
    touch_device(st, &d).await;
    Some(d)
}

/// KOSync: `x-auth-key` is md5(password) as typed on the device. We also accept the md5 of the
/// dash-less form, since typing dashes on an e-reader keyboard is easy to skip.
pub async fn device_by_md5(st: &AppState, user: &str, key: &str) -> Option<db::DeviceUser> {
    let key = key.trim().to_ascii_lowercase();
    let d = db::device_user(&st.pool, user.trim(), &key, true).await.ok().flatten()?;
    touch_device(st, &d).await;
    Some(d)
}

async fn touch_device(st: &AppState, d: &db::DeviceUser) {
    let now = now();
    if d.last_used_at.is_none_or(|t| now - t > 300) {
        let _ = db::touch_app_password(&st.pool, d.app_id, now).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn password_roundtrip() {
        let h = hash_password("correct horse").unwrap();
        assert!(verify_password("correct horse", &h));
        assert!(!verify_password("wrong", &h));
        assert!(!verify_password("x", "not a hash"));
    }

    #[tokio::test]
    async fn unknown_user_never_verifies() {
        assert!(!verify_password_async("dummy passphrase for timing".into(), None).await);
    }

    #[test]
    fn username_and_password_rules() {
        assert!(check_username("alice.a_1-x").is_ok());
        assert!(check_username("").is_err());
        assert!(check_username("bad name").is_err());
        assert!(check_username(&"a".repeat(33)).is_err());
        assert!(check_new_password("short").is_err());
        assert!(check_new_password("long enough pass").is_ok());
    }

    #[test]
    fn tokens() {
        let t = new_token();
        assert_eq!(t.len(), 64);
        assert_ne!(t, new_token());
        assert_eq!(
            hash_token("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn cookie_parsing() {
        let mut h = HeaderMap::new();
        h.insert(
            header::COOKIE,
            HeaderValue::from_static("a=1; kutup_books_session=tok; b=2"),
        );
        assert_eq!(read_cookie(&h).as_deref(), Some("tok"));
        h.insert(
            header::COOKIE,
            HeaderValue::from_static("kutup_books_session="),
        );
        assert_eq!(read_cookie(&h), None);
    }

    #[test]
    fn origin_rules() {
        let allowed = vec!["https://chat.example.com".to_string()];
        let mut h = HeaderMap::new();
        assert!(check_origin(&Method::GET, &h, &allowed).is_ok());
        assert!(check_origin(&Method::POST, &h, &allowed).is_err());
        h.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://evil.example"),
        );
        assert!(check_origin(&Method::POST, &h, &allowed).is_err());
        h.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://chat.example.com"),
        );
        assert!(check_origin(&Method::DELETE, &h, &allowed).is_ok());
    }

    #[test]
    fn app_password_shape() {
        let p = new_app_password();
        assert_eq!(p.len(), 19);
        assert_eq!(p.matches('-').count(), 3);
        assert_eq!(normalize_app_password(&p.replace('-', "").to_uppercase()), p);
        assert_eq!(normalize_app_password(" abcd efgh ijkm npqr "), "abcd-efgh-ijkm-npqr");
        assert_eq!(md5_hex("hello"), "5d41402abc4b2a76b9719d911017c592");
        let mut h = HeaderMap::new();
        h.insert(header::AUTHORIZATION, HeaderValue::from_static("Basic YWxpY2U6cGFzczp3b3Jk"));
        assert_eq!(basic_credentials(&h), Some(("alice".into(), "pass:word".into())));
    }

    #[test]
    fn limiter_window() {
        let mut l = LoginLimiter::default();
        for _ in 0..MAX_FAILURES {
            assert!(!l.blocked(1000));
            l.fail(1000);
        }
        assert!(l.blocked(1000));
        assert!(!l.blocked(1000 + FAILURE_WINDOW_SECS));
    }
}

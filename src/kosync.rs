//! KOReader progress sync, compatible with koreader-sync-server (see docs/protocols.md §1).
//!
//! In KOReader: Progress sync → Custom sync server → `https://<host>/kosync`, then log in with
//! the username and an **app password** (KOReader sends md5(password) as `x-auth-key`).
//!
//! Rule that avoids the "jumps back to the chapter start" bug of other servers: when KOReader
//! wrote the latest position we return exactly what it sent, with that write's timestamp. Only a
//! newer position from the web reader is translated into KOReader terms.

use axum::extract::{FromRequestParts, Path, State};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::api::AppState;
use crate::db::{self, KosyncRow, Progress};
use crate::error::ProtocolError;
use crate::{auth, now};

pub const SERVER_DEVICE: &str = "kutup-home-books";
pub const SERVER_DEVICE_ID: &str = "6b757475702d686f6d652d626f6f6b73"; // hex("kutup-home-books")

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/users/create", post(create_user))
        .route("/users/auth", get(auth_check))
        .route("/syncs/progress", put(put_progress))
        .route("/syncs/progress/{document}", get(get_progress))
        .route("/healthcheck", get(|| async { Json(json!({ "state": "OK" })) }))
}

fn err(status: StatusCode, code: u32, message: &str) -> Response {
    (status, Json(json!({ "code": code, "message": message }))).into_response()
}

fn unauthorized() -> Response {
    err(StatusCode::UNAUTHORIZED, 2001, "Unauthorized")
}

pub struct KosyncUser(pub i64);

impl FromRequestParts<AppState> for KosyncUser {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, st: &AppState) -> Result<Self, Self::Rejection> {
        let h = &parts.headers;
        let user = h.get("x-auth-user").and_then(|v| v.to_str().ok());
        let key = h.get("x-auth-key").and_then(|v| v.to_str().ok());
        let found = match (user, key) {
            (Some(u), Some(k)) => auth::device_by_md5(st, u, k).await,
            _ => match auth::basic_credentials(h) {
                Some((u, p)) => auth::device_by_password(st, &u, &p).await,
                None => None,
            },
        };
        match found {
            Some(d) => Ok(KosyncUser(d.user_id)),
            None => {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                Err(unauthorized())
            }
        }
    }
}

async fn create_user() -> Response {
    err(StatusCode::PAYMENT_REQUIRED, 2005, "Registration is disabled: create an app password in kutup-home-books")
}

async fn auth_check(KosyncUser(_): KosyncUser) -> Json<Value> {
    Json(json!({ "authorized": "OK" }))
}

fn valid_document(d: &str) -> bool {
    !d.is_empty() && d.len() <= 128 && d.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// `/body/DocFragment[20]/body/p[22]/text().0` → spine index 19.
fn spine_index(xpointer: &str) -> Option<i64> {
    let rest = xpointer.strip_prefix("/body/DocFragment[")?;
    let n: i64 = rest.split(']').next()?.parse().ok()?;
    (n >= 1).then_some(n - 1)
}

#[derive(Deserialize)]
struct PutBody {
    document: Option<String>,
    progress: Option<Value>,
    percentage: Option<f64>,
    device: Option<String>,
    device_id: Option<String>,
    metadata: Option<PutMeta>,
}

#[derive(Deserialize)]
struct PutMeta {
    filename: Option<String>,
}

async fn put_progress(KosyncUser(user): KosyncUser, State(st): State<AppState>, body: Option<Json<PutBody>>) -> Result<Response, ProtocolError> {
    let Some(Json(b)) = body else {
        return Ok(err(StatusCode::FORBIDDEN, 2003, "Invalid request"));
    };
    let Some(document) = b.document.map(|d| d.trim().to_ascii_lowercase()) else {
        return Ok(err(StatusCode::FORBIDDEN, 2004, "Field 'document' not provided."));
    };
    if !valid_document(&document) {
        return Ok(err(StatusCode::FORBIDDEN, 2007, "Invalid document id"));
    }
    // progress is a string for EPUB (XPointer) and may arrive as a number for paged formats
    let progress = match b.progress {
        Some(Value::String(s)) => Some(s),
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    };
    let (Some(progress), Some(percentage), Some(device)) = (progress, b.percentage, b.device) else {
        return Ok(err(StatusCode::FORBIDDEN, 2003, "Invalid request"));
    };
    if !percentage.is_finite() || progress.len() > 4096 || device.len() > 200 {
        return Ok(err(StatusCode::FORBIDDEN, 2003, "Invalid request"));
    }
    let percentage = percentage.clamp(0.0, 1.0);
    let mut book_id = db::book_by_md5(&st.pool, &document).await?;
    if book_id.is_none()
        && let Some(name) = b.metadata.and_then(|m| m.filename)
    {
        book_id = db::book_by_file_name(&st.pool, &name).await?;
    }
    let ts = now();
    let row = KosyncRow {
        book_id,
        progress: progress.clone(),
        percentage,
        device: device.clone(),
        device_id: b.device_id.filter(|d| d.len() <= 200),
        updated_at: ts,
    };
    db::put_kosync(&st.pool, user, &document, &row).await?;
    if let Some(book_id) = book_id {
        let p = Progress {
            cfi: None,
            fraction: percentage,
            spine_index: spine_index(&progress),
            source: "kosync".into(),
            device: Some(device),
            updated_at: ts,
        };
        db::put_progress(&st.pool, user, book_id, &p).await?;
    }
    Ok(Json(json!({ "document": document, "timestamp": ts })).into_response())
}

async fn get_progress(KosyncUser(user): KosyncUser, State(st): State<AppState>, Path(document): Path<String>) -> Result<Response, ProtocolError> {
    let document = document.trim().to_ascii_lowercase();
    if !valid_document(&document) {
        return Ok(err(StatusCode::FORBIDDEN, 2007, "Invalid document id"));
    }
    let row = db::get_kosync(&st.pool, user, &document).await?;
    let book_id = match row.as_ref().and_then(|r| r.book_id) {
        Some(id) => Some(id),
        None => db::book_by_md5(&st.pool, &document).await?,
    };
    let ours = match book_id {
        Some(id) => db::get_progress(&st.pool, user, id).await?,
        None => None,
    };
    Ok(Json(answer(&document, row.as_ref(), ours.as_ref())).into_response())
}

/// What to tell KOReader about `document`.
fn answer(document: &str, row: Option<&KosyncRow>, ours: Option<&Progress>) -> Value {
    let raw = |r: &KosyncRow| {
        let mut v = json!({
            "document": document,
            "progress": r.progress,
            "percentage": r.percentage,
            "device": r.device,
            "timestamp": r.updated_at,
        });
        if let Some(id) = &r.device_id {
            v["device_id"] = json!(id);
        }
        v
    };
    let web_newer = ours.filter(|p| p.source == "web" && row.is_none_or(|r| p.updated_at > r.updated_at));
    match (web_newer, row) {
        (Some(p), _) if p.spine_index.is_some() => json!({
            "document": document,
            "progress": format!("/body/DocFragment[{}].0", p.spine_index.unwrap_or(0) + 1),
            "percentage": p.fraction,
            "device": SERVER_DEVICE,
            "device_id": SERVER_DEVICE_ID,
            "timestamp": p.updated_at,
        }),
        (_, Some(r)) => raw(r),
        _ => json!({}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(progress: &str, percentage: f64, at: i64) -> KosyncRow {
        KosyncRow { book_id: Some(1), progress: progress.into(), percentage, device: "Kobo".into(), device_id: Some("dev1".into()), updated_at: at }
    }

    fn web(spine: Option<i64>, frac: f64, at: i64) -> Progress {
        Progress { cfi: Some("epubcfi(/6/4)".into()), fraction: frac, spine_index: spine, source: "web".into(), device: None, updated_at: at }
    }

    #[test]
    fn koreader_write_is_returned_verbatim() {
        let r = row("/body/DocFragment[20]/body/p[22]/text().0", 0.31, 100);
        // our progress row mirrors the KOReader write (source kosync) → raw answer
        let mirrored = Progress { source: "kosync".into(), ..web(Some(19), 0.31, 100) };
        let v = answer("abc", Some(&r), Some(&mirrored));
        assert_eq!(v["progress"], "/body/DocFragment[20]/body/p[22]/text().0");
        assert_eq!(v["device_id"], "dev1");
        assert_eq!(v["timestamp"], 100);
        // an older web position does not override
        assert_eq!(answer("abc", Some(&r), Some(&web(Some(3), 0.1, 50)))["device"], "Kobo");
    }

    #[test]
    fn newer_web_position_is_translated() {
        let r = row("/body/DocFragment[20].0", 0.31, 100);
        let v = answer("abc", Some(&r), Some(&web(Some(24), 0.4, 200)));
        assert_eq!(v["progress"], "/body/DocFragment[25].0");
        assert_eq!(v["percentage"], 0.4);
        assert_eq!(v["device"], SERVER_DEVICE);
        assert_eq!(v["timestamp"], 200);
        // without a spine index we cannot build an XPointer → fall back to KOReader's own
        assert_eq!(answer("abc", Some(&r), Some(&web(None, 0.4, 200)))["device"], "Kobo");
        assert_eq!(answer("abc", None, None), json!({}));
    }

    #[test]
    fn parsing() {
        assert_eq!(spine_index("/body/DocFragment[20]/body/p[22]/text().0"), Some(19));
        assert_eq!(spine_index("/body/DocFragment[1].0"), Some(0));
        assert_eq!(spine_index("12"), None);
        assert!(valid_document("0b229176d4e8db7f6d2b5a4952368d7a"));
        assert!(!valid_document("../x"));
    }
}

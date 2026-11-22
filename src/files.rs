//! Serving book files (with Range support) and cover images.

use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use tower::ServiceExt as _;
use tower_http::services::ServeFile;

use crate::config::Config;
use crate::db::Book;
use crate::error::ApiError;

/// Characters kept as-is in RFC 5987 `filename*` and in URL path segments.
const KEEP: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'.').remove(b'_').remove(b'~');

pub fn encode_segment(s: &str) -> String {
    utf8_percent_encode(s, KEEP).to_string()
}

pub fn mime(format: &str) -> &'static str {
    match format {
        "epub" => "application/epub+zip",
        "pdf" => "application/pdf",
        "cbz" => "application/vnd.comicbook+zip",
        _ => "application/octet-stream",
    }
}

/// The original file, byte for byte (KOReader's document hash depends on that).
pub async fn serve_book(cfg: &Config, book: &Book, req_headers: &HeaderMap) -> Result<Response, ApiError> {
    if book.path.split('/').any(|s| s == "..") || book.path.starts_with("missing:") {
        return Err(ApiError::NotFound);
    }
    let path = cfg.library_dir.join(&book.path);
    let mut req = Request::builder().uri("/");
    for h in [header::RANGE, header::IF_RANGE, header::IF_MODIFIED_SINCE, header::IF_NONE_MATCH] {
        if let Some(v) = req_headers.get(&h) {
            req = req.header(h, v);
        }
    }
    let req = req.body(Body::empty()).map_err(|e| ApiError::Internal(e.into()))?;
    let res = ServeFile::new_with_mime(&path, &mime(&book.format).parse().expect("valid mime"))
        .oneshot(req)
        .await
        .unwrap_or_else(|e| match e {});
    if res.status() == StatusCode::NOT_FOUND {
        return Err(ApiError::NotFound);
    }
    let mut res = res.map(Body::new).into_response();
    let name = book.file_name();
    let ascii: String = name.chars().map(|c| if c.is_ascii_graphic() && c != '"' && c != '\\' || c == ' ' { c } else { '_' }).collect();
    let disp = format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{}", encode_segment(&name));
    if let Ok(v) = HeaderValue::from_str(&disp) {
        res.headers_mut().insert(header::CONTENT_DISPOSITION, v);
    }
    res.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("private, no-cache"));
    Ok(res)
}

/// Cover or thumbnail JPEG from the cache.
pub async fn serve_cover(cfg: &Config, book_id: i64, thumb: bool) -> Result<Response, ApiError> {
    let dir = if thumb { cfg.thumbs_dir() } else { cfg.covers_dir() };
    let bytes = tokio::fs::read(dir.join(format!("{book_id}.jpg"))).await.map_err(|_| ApiError::NotFound)?;
    Ok((
        [
            (header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg")),
            (header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=604800")),
        ],
        bytes,
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoding() {
        assert_eq!(encode_segment("Kırmızı Kitap.epub"), "K%C4%B1rm%C4%B1z%C4%B1%20Kitap.epub");
        assert_eq!(mime("cbz"), "application/vnd.comicbook+zip");
    }
}

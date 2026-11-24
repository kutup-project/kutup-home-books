use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Map, Value, json};
use tracing::error;

/// What a client is told about a refused request.
///
/// `code` is stable and is what the web interface translates (`errors.<code>` in its locale
/// files); `text` is the English wording for API clients and logs; `params` are named values a
/// translation may use (`{{max}}`). A new message needs a new code and an entry in every locale
/// file, and nothing else.
#[derive(Debug)]
pub struct Msg {
    pub code: &'static str,
    pub text: String,
    pub params: Vec<(&'static str, Value)>,
}

#[derive(Debug)]
pub enum ApiError {
    BadRequest(Msg),
    Unauthorized,
    WrongPassword,
    Forbidden(Msg),
    NotFound,
    Conflict(Msg),
    TooManyRequests,
    Unavailable(Msg),
    Internal(anyhow::Error),
}

pub type ApiResult<T> = Result<T, ApiError>;

impl ApiError {
    pub fn bad(code: &'static str, text: impl Into<String>) -> Self {
        ApiError::BadRequest(Msg { code, text: text.into(), params: Vec::new() })
    }
    pub fn forbidden(code: &'static str, text: impl Into<String>) -> Self {
        ApiError::Forbidden(Msg { code, text: text.into(), params: Vec::new() })
    }
    pub fn conflict(code: &'static str, text: impl Into<String>) -> Self {
        ApiError::Conflict(Msg { code, text: text.into(), params: Vec::new() })
    }
    pub fn unavailable(code: &'static str, text: impl Into<String>) -> Self {
        ApiError::Unavailable(Msg { code, text: text.into(), params: Vec::new() })
    }
    /// A named value for the translation; no effect on the variants without a message.
    pub fn param(mut self, name: &'static str, value: impl Into<Value>) -> Self {
        if let ApiError::BadRequest(m) | ApiError::Forbidden(m) | ApiError::Conflict(m) | ApiError::Unavailable(m) = &mut self {
            m.params.push((name, value.into()));
        }
        self
    }

    /// Status and message; logs an internal error.
    fn parts(self) -> (StatusCode, Msg) {
        let fixed = |code: &'static str, text: &str| Msg { code, text: text.into(), params: Vec::new() };
        match self {
            ApiError::BadRequest(m) => (StatusCode::BAD_REQUEST, m),
            ApiError::Unauthorized => (StatusCode::UNAUTHORIZED, fixed("not_logged_in", "not logged in")),
            ApiError::WrongPassword => (StatusCode::UNAUTHORIZED, fixed("wrong_passphrase", "wrong passphrase")),
            ApiError::Forbidden(m) => (StatusCode::FORBIDDEN, m),
            ApiError::NotFound => (StatusCode::NOT_FOUND, fixed("not_found", "not found")),
            ApiError::Conflict(m) => (StatusCode::CONFLICT, m),
            ApiError::TooManyRequests => {
                (StatusCode::TOO_MANY_REQUESTS, fixed("too_many_attempts", "too many attempts, wait a few minutes"))
            }
            ApiError::Unavailable(m) => (StatusCode::SERVICE_UNAVAILABLE, m),
            ApiError::Internal(e) => {
                error!("internal error: {e:#}");
                (StatusCode::INTERNAL_SERVER_ERROR, fixed("internal_error", "internal error"))
            }
        }
    }
}

/// The web API's answer: `{"error": english, "code": code, "params": {...}}`.
impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, msg) = self.parts();
        let mut body = json!({ "error": msg.text, "code": msg.code });
        if !msg.params.is_empty() {
            body["params"] = Value::Object(msg.params.into_iter().map(|(k, v)| (k.to_string(), v)).collect::<Map<_, _>>());
        }
        (status, Json(body)).into_response()
    }
}

/// An [`ApiError`] on the routes of the machine protocols (OPDS, KOSync; docs/protocols.md):
/// their clients get the body they always got, `{"error": english}`, without the web
/// interface's `code` (KOSync's own errors carry a numeric `code` of their own).
#[derive(Debug)]
pub struct ProtocolError(pub ApiError);

impl IntoResponse for ProtocolError {
    fn into_response(self) -> Response {
        let (status, msg) = self.0.parts();
        (status, Json(json!({ "error": msg.text }))).into_response()
    }
}

impl From<ApiError> for ProtocolError {
    fn from(e: ApiError) -> Self {
        ProtocolError(e)
    }
}

impl From<sqlx::Error> for ProtocolError {
    fn from(e: sqlx::Error) -> Self {
        ProtocolError(e.into())
    }
}

impl From<anyhow::Error> for ProtocolError {
    fn from(e: anyhow::Error) -> Self {
        ProtocolError(e.into())
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(e: sqlx::Error) -> Self {
        ApiError::Internal(e.into())
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        ApiError::Internal(e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn body(r: Response) -> Value {
        let b = axum::body::to_bytes(r.into_body(), 1 << 16).await.unwrap();
        serde_json::from_slice(&b).unwrap()
    }

    #[tokio::test]
    async fn body_carries_code_text_and_params() {
        let r = ApiError::bad("password_too_short", "passphrase needs at least 12 characters").param("min", 12).into_response();
        assert_eq!(r.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            body(r).await,
            json!({ "error": "passphrase needs at least 12 characters", "code": "password_too_short", "params": { "min": 12 } })
        );
        assert_eq!(body(ApiError::NotFound.into_response()).await, json!({ "error": "not found", "code": "not_found" }));
    }

    #[tokio::test]
    async fn protocol_routes_keep_their_body() {
        let r = ProtocolError(ApiError::NotFound).into_response();
        assert_eq!(r.status(), StatusCode::NOT_FOUND);
        assert_eq!(body(r).await, json!({ "error": "not found" }));
        let r = ProtocolError(ApiError::Internal(anyhow::anyhow!("disk"))).into_response();
        assert_eq!(r.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(body(r).await, json!({ "error": "internal error" }));
    }

    /// Every code the server can send has an English text in the web interface (the type of
    /// the other locale files then requires it there too).
    #[test]
    fn every_error_code_has_a_text_in_the_web_interface() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut codes = std::collections::BTreeSet::new();
        let mut dirs = vec![root.join("src")];
        while let Some(d) = dirs.pop() {
            for e in std::fs::read_dir(&d).unwrap() {
                let p = e.unwrap().path();
                if p.is_dir() {
                    dirs.push(p);
                } else if p.extension().is_some_and(|x| x == "rs") {
                    let text = std::fs::read_to_string(&p).unwrap();
                    for call in ["ApiError::bad(\"", "ApiError::forbidden(\"", "ApiError::conflict(\"", "ApiError::unavailable(\"", "fixed(\""] {
                        for (i, _) in text.match_indices(call) {
                            let rest = &text[i + call.len()..];
                            let code = &rest[..rest.find('"').unwrap()];
                            if !code.is_empty() && code.bytes().all(|b| b.is_ascii_lowercase() || b == b'_') {
                                codes.insert(code.to_string());
                            }
                        }
                    }
                }
            }
        }
        assert!(codes.len() > 8, "found only {codes:?}");
        let en = std::fs::read_to_string(root.join("web/src/locales/en.ts")).unwrap();
        let start = en.find("  errors: {").expect("errors section in en.ts");
        let section = &en[start..start + en[start..].find("\n  },").unwrap()];
        let missing: Vec<_> = codes.iter().filter(|c| !section.contains(&format!("\n    {c}: "))).collect();
        assert!(missing.is_empty(), "no text in web/src/locales/en.ts for: {missing:?}");
    }
}

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::SqlitePool;
use tower_http::services::{ServeDir, ServeFile};
use tower_http::set_header::SetResponseHeaderLayer;
use tower_http::trace::TraceLayer;

use crate::auth::{self, AdminUser, CurrentUser, LoginLimiter};
use crate::config::Config;
use crate::db::{self, Book, Filter, Sort};
use crate::error::{ApiError, ApiResult};
use crate::scan::Scanner;
use crate::{files, kosync, now, opds};

#[derive(Clone)]
pub struct AppState {
    pub cfg: Arc<Config>,
    pub pool: SqlitePool,
    pub limiter: Arc<Mutex<LoginLimiter>>,
    pub scanner: Arc<Scanner>,
    pub oidc: Option<Arc<crate::oidc_client::Oidc>>,
}

impl AppState {
    pub fn session_secs(&self) -> i64 {
        i64::from(self.cfg.session_days) * 86_400
    }
}

pub fn router(st: AppState) -> Router {
    let api = Router::new()
        .route("/login", post(login))
        .route("/auth-options", get(auth_options))
        .route("/logout", post(logout))
        .route("/me", get(me))
        .route("/me/password", post(change_password))
        .route("/books", get(list_books))
        .route("/books/facets", get(list_facets))
        .route("/books/{id}", get(get_book))
        .route("/books/{id}/cover", get(cover))
        .route("/books/{id}/thumb", get(thumb))
        .route("/books/{id}/file/{name}", get(file))
        .route("/books/{id}/progress", get(get_progress).put(put_progress).delete(delete_progress))
        .route("/books/{id}/metadata", axum::routing::put(put_metadata))
        .route("/books/{id}/versions", axum::routing::post(link_version).delete(detach_version))
        .route("/authors", get(authors))
        .route("/series", get(series))
        .route("/library", get(library))
        .route("/library/scan", post(rescan))
        .route("/app-passwords", get(list_app_passwords).post(create_app_password))
        .route("/app-passwords/{id}", delete(delete_app_password))
        .route("/users", get(list_users).post(create_user))
        .route("/users/{id}", delete(delete_user))
        .fallback(|| async { ApiError::NotFound })
        .layer(SetResponseHeaderLayer::if_not_present(header::CACHE_CONTROL, HeaderValue::from_static("no-store")))
        .layer(DefaultBodyLimit::max(256 * 1024));

    let mut app = Router::new()
        .nest("/api", api)
        .nest("/opds", opds::router())
        .nest("/kosync", kosync::router())
        .route("/auth/kutup/login", get(kutup_login))
        .route("/auth/kutup/callback", get(kutup_callback))
        .route("/healthz", get(|| async { "ok" }));
    if let Some(dir) = &st.cfg.static_dir {
        let files = ServeDir::new(dir).fallback(ServeFile::new(dir.join("index.html")));
        app = app.fallback_service(
            tower::ServiceBuilder::new()
                .layer(SetResponseHeaderLayer::if_not_present(header::CACHE_CONTROL, HeaderValue::from_static("no-cache")))
                .service(files),
        );
    }
    // foliate-js renders books in same-origin blob: iframes that cannot be sandboxed, so book
    // scripts must be blocked by CSP (script-src 'self' only); blob: is needed for its frames/images.
    app.with_state(st)
        .layer(TraceLayer::new_for_http())
        .layer(header_layer(
            header::CONTENT_SECURITY_POLICY,
            "default-src 'self'; img-src 'self' data: blob:; style-src 'self' 'unsafe-inline' blob:; font-src 'self' data: blob:; \
             script-src 'self'; frame-src 'self' blob:; worker-src 'self' blob:; connect-src 'self' blob:; object-src 'none'; \
             base-uri 'none'; form-action 'self'; frame-ancestors 'self'",
        ))
        .layer(header_layer(header::X_CONTENT_TYPE_OPTIONS, "nosniff"))
        .layer(header_layer(header::REFERRER_POLICY, "no-referrer"))
}

fn header_layer(name: header::HeaderName, value: &'static str) -> SetResponseHeaderLayer<HeaderValue> {
    SetResponseHeaderLayer::overriding(name, HeaderValue::from_static(value))
}

pub fn book_json(b: &Book) -> Value {
    json!({
        "id": b.id,
        "uuid": b.uuid,
        "slug": b.slug,
        "title": b.title,
        "authors": b.authors(),
        "author_ids": b.author_ids(),
        "series": b.series,
        "series_index": b.series_index,
        "format": b.format,
        "size": b.size,
        "language": b.language,
        "publisher": b.publisher,
        "published": b.published,
        "identifier": b.identifier,
        "subjects": b.subjects(),
        "description": b.description,
        "has_cover": b.has_cover,
        "spine_count": b.spine_count,
        "file_name": b.file_name(),
        "added_at": b.added_at,
        "updated_at": b.updated_at,
        "progress": b.fraction,
        "read_at": b.read_at,
        "version_count": b.version_count,
    })
}

// --- sign-in ---

#[derive(Deserialize)]
struct LoginBody {
    username: String,
    password: String,
}

async fn auth_options(State(st): State<AppState>) -> Json<Value> {
    Json(json!({
        "password": st.oidc.as_ref().is_none_or(|o| o.cfg.password_login),
        "kutup": st.oidc.as_ref().map(|o| o.cfg.label.clone()),
    }))
}

#[derive(Deserialize)]
struct NextQuery {
    next: Option<String>,
}

/// "Sign in with Kutup": off to the account app.
async fn kutup_login(State(st): State<AppState>, Query(q): Query<NextQuery>) -> Response {
    let Some(o) = &st.oidc else { return ApiError::NotFound.into_response() };
    match o.start(&crate::oidc_client::safe_next(q.next.as_deref())).await {
        Ok(url) => axum::response::Redirect::to(&url).into_response(),
        Err(e) => {
            tracing::warn!("Kutup sign-in unavailable: {e:#}");
            axum::response::Redirect::to("/?login_error=unavailable").into_response()
        }
    }
}

#[derive(Deserialize)]
struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

async fn kutup_callback(State(st): State<AppState>, Query(q): Query<CallbackQuery>) -> ApiResult<Response> {
    let Some(o) = &st.oidc else { return Err(ApiError::NotFound) };
    let fail = |why: &str| Ok(axum::response::Redirect::to(&format!("/?login_error={why}")).into_response());
    if q.error.is_some() {
        return fail("denied");
    }
    let (Some(code), Some(state)) = (q.code, q.state) else { return fail("failed") };
    let (claims, next) = match o.finish(&code, &state).await {
        Ok(x) => x,
        Err(e) => {
            tracing::warn!("Kutup sign-in failed: {e:#}");
            return fail("failed");
        }
    };
    let now = now();
    let user_id = match db::oidc_user(&st.pool, &claims, &o.cfg, now).await? {
        Ok(id) => id,
        Err(why) => {
            tracing::info!(user = %claims.username, "Kutup sign-in refused: {why}");
            return fail("denied");
        }
    };
    let token = auth::new_token();
    db::touch_login(&st.pool, user_id, now).await?;
    db::create_session(&st.pool, &auth::hash_token(&token), user_id, now, now + st.session_secs()).await?;
    let cookie = auth::session_cookie(&token, st.session_secs(), st.cfg.cookie_secure);
    let mut r = axum::response::Redirect::to(&next).into_response();
    r.headers_mut().insert(header::SET_COOKIE, cookie.parse().map_err(|e: header::InvalidHeaderValue| ApiError::Internal(e.into()))?);
    Ok(r)
}

async fn login(State(st): State<AppState>, headers: HeaderMap, Json(b): Json<LoginBody>) -> ApiResult<Response> {
    auth::check_origin(&Method::POST, &headers, &st.cfg.allowed_origins)?;
    if st.oidc.as_ref().is_some_and(|o| !o.cfg.password_login) {
        return Err(ApiError::Forbidden("sign in with Kutup"));
    }
    let now = now();
    if st.limiter.lock().unwrap().blocked(now) {
        return Err(ApiError::TooManyRequests);
    }
    let user = db::user_auth(&st.pool, b.username.trim()).await?;
    let hash = user.as_ref().map(|u| u.password_hash.clone());
    let ok = auth::verify_password_async(b.password, hash).await;
    let user = match user {
        Some(u) if ok && !u.disabled => u,
        _ => {
            st.limiter.lock().unwrap().fail(now);
            tokio::time::sleep(Duration::from_secs(1)).await;
            return Err(ApiError::WrongPassword);
        }
    };
    let token = auth::new_token();
    db::touch_login(&st.pool, user.id, now).await?;
    db::create_session(&st.pool, &auth::hash_token(&token), user.id, now, now + st.session_secs()).await?;
    let cookie = auth::session_cookie(&token, st.session_secs(), st.cfg.cookie_secure);
    Ok((StatusCode::NO_CONTENT, [(header::SET_COOKIE, cookie)]).into_response())
}

async fn logout(u: CurrentUser, State(st): State<AppState>) -> ApiResult<Response> {
    db::delete_session(&st.pool, &u.token_hash).await?;
    let cookie = auth::session_cookie("", 0, st.cfg.cookie_secure);
    Ok((StatusCode::NO_CONTENT, [(header::SET_COOKIE, cookie)]).into_response())
}

async fn me(u: CurrentUser, State(st): State<AppState>) -> Json<Value> {
    let base = st.cfg.base_url();
    Json(json!({
        "user": u.user,
        "version": env!("CARGO_PKG_VERSION"),
        "opds_url": format!("{base}/opds"),
        "kosync_url": format!("{base}/kosync"),
    }))
}

#[derive(Deserialize)]
struct PasswordBody {
    current: String,
    new: String,
}

async fn change_password(u: CurrentUser, State(st): State<AppState>, Json(b): Json<PasswordBody>) -> ApiResult<StatusCode> {
    auth::check_new_password(&b.new)?;
    let hash = db::user_hash(&st.pool, u.user.id).await?;
    if !auth::verify_password_async(b.current, hash).await {
        return Err(ApiError::WrongPassword);
    }
    let new_hash = auth::hash_password_async(b.new).await?;
    db::set_password(&st.pool, u.user.id, &new_hash).await?;
    db::delete_user_sessions(&st.pool, u.user.id, Some(&u.token_hash)).await?;
    Ok(StatusCode::NO_CONTENT)
}

// --- library ---

/// List parameters. The filter groups repeat (`au=3&au=7&fmt=pdf`): any value within a group,
/// every group must match.
#[derive(Default)]
struct ListQuery {
    sort: Option<String>,
    offset: i64,
    limit: Option<i64>,
    filter: Filter,
}

impl ListQuery {
    fn parse(pairs: Vec<(String, String)>) -> ApiResult<Self> {
        let mut q = ListQuery::default();
        let bad = |k: &str| ApiError::BadRequest(format!("bad value for {k}"));
        for (k, v) in pairs {
            let v = v.trim().to_string();
            match k.as_str() {
                "q" => q.filter.query = Some(v),
                "sort" => q.sort = Some(v),
                "offset" => q.offset = v.parse().map_err(|_| bad("offset"))?,
                "limit" => q.limit = Some(v.parse().map_err(|_| bad("limit"))?),
                "reading" => q.filter.reading = v == "true" || v == "1",
                "author" => q.filter.author_id = Some(v.parse().map_err(|_| bad("author"))?),
                "series" => q.filter.series = Some(v),
                "au" => q.filter.authors.push(v.parse().map_err(|_| bad("au"))?),
                "se" => q.filter.series_in.push(v),
                "fmt" => q.filter.formats.push(v.to_lowercase()),
                "lang" => q.filter.languages.push(v.to_lowercase()),
                "shelf" => q.filter.shelves.push(v),
                "st" if ["reading", "finished", "unread"].contains(&v.as_str()) => q.filter.statuses.push(v),
                _ => {}
            }
        }
        if q.filter.authors.len() + q.filter.series_in.len() + q.filter.formats.len() + q.filter.languages.len() + q.filter.shelves.len() + q.filter.statuses.len()
            > 1000
        {
            return Err(ApiError::BadRequest("too many filter values".into()));
        }
        q.offset = q.offset.max(0);
        Ok(q)
    }
}

async fn list_books(u: CurrentUser, State(st): State<AppState>, Query(pairs): Query<Vec<(String, String)>>) -> ApiResult<Json<Value>> {
    let q = ListQuery::parse(pairs)?;
    let limit = q.limit.unwrap_or(60).clamp(1, 500);
    let (total, rows) = db::list_books(&st.pool, u.user.id, &q.filter, Sort::parse(q.sort.as_deref()), q.offset, limit).await?;
    Ok(Json(json!({ "total": total, "items": rows.iter().map(book_json).collect::<Vec<_>>() })))
}

/// Counts per filter value (each group counted with the other groups applied).
async fn list_facets(u: CurrentUser, State(st): State<AppState>, Query(pairs): Query<Vec<(String, String)>>) -> ApiResult<Json<Value>> {
    let q = ListQuery::parse(pairs)?;
    let mut v = json!(db::facets(&st.pool, u.user.id, &q.filter).await?);
    // the categories' names in each interface language (config `category_names`)
    v["category_names"] = json!(st.cfg.category_names);
    Ok(Json(v))
}

async fn find_book(st: &AppState, user_id: i64, id: i64) -> ApiResult<Book> {
    db::get_book(&st.pool, user_id, id).await?.ok_or(ApiError::NotFound)
}

/// A book by its address: current slug, an old slug, or an old numeric id (the page then shows the
/// current slug).
async fn get_book(u: CurrentUser, State(st): State<AppState>, Path(key): Path<String>) -> ApiResult<Json<Value>> {
    let id = crate::slugs::resolve(&st.pool, &key).await?.ok_or(ApiError::NotFound)?;
    let b = find_book(&st, u.user.id, id).await?;
    let p = db::get_progress(&st.pool, u.user.id, id).await?;
    let mut v = book_json(&b);
    v["position"] = json!(p);
    v["download_url"] = json!(format!("/api/books/{}/file/{}", b.id, files::encode_segment(&b.file_name())));
    v["versions"] = json!(crate::works::versions(&st.pool, u.user.id, id).await?.iter().map(book_json).collect::<Vec<_>>());
    v["detached"] = json!(crate::works::is_detached(&st.pool, id).await?);
    Ok(Json(v))
}

#[derive(Deserialize)]
struct LinkBody {
    /// the book whose work this one belongs to
    book_id: i64,
}

/// Admins: this book (with its automatic group) is a version of `book_id`'s work — for another
/// title, translation or language the automatic match cannot see.
async fn link_version(a: AdminUser, State(st): State<AppState>, Path(id): Path<i64>, Json(b): Json<LinkBody>) -> ApiResult<StatusCode> {
    find_book(&st, a.0.user.id, id).await?;
    find_book(&st, a.0.user.id, b.book_id).await?;
    if id == b.book_id {
        return Err(ApiError::BadRequest("a book can't be a version of itself".into()));
    }
    crate::works::link(&st.pool, id, b.book_id).await?;
    tracing::info!(book = id, with = b.book_id, user = %a.0.user.username, "versions linked");
    Ok(StatusCode::NO_CONTENT)
}

/// Admins: keep this book apart from its other versions.
async fn detach_version(a: AdminUser, State(st): State<AppState>, Path(id): Path<i64>) -> ApiResult<StatusCode> {
    find_book(&st, a.0.user.id, id).await?;
    crate::works::detach(&st.pool, id).await?;
    tracing::info!(book = id, user = %a.0.user.username, "version detached");
    Ok(StatusCode::NO_CONTENT)
}

async fn cover(u: CurrentUser, State(st): State<AppState>, Path(id): Path<i64>) -> ApiResult<Response> {
    find_book(&st, u.user.id, id).await?;
    files::serve_cover(&st.cfg, id, false).await
}

async fn thumb(u: CurrentUser, State(st): State<AppState>, Path(id): Path<i64>) -> ApiResult<Response> {
    find_book(&st, u.user.id, id).await?;
    files::serve_cover(&st.cfg, id, true).await
}

async fn file(u: CurrentUser, State(st): State<AppState>, Path((id, _name)): Path<(i64, String)>, headers: HeaderMap) -> ApiResult<Response> {
    let b = find_book(&st, u.user.id, id).await?;
    files::serve_book(&st.cfg, &b, &headers).await
}

async fn get_progress(u: CurrentUser, State(st): State<AppState>, Path(id): Path<i64>) -> ApiResult<Json<Value>> {
    find_book(&st, u.user.id, id).await?;
    Ok(Json(json!(db::get_progress(&st.pool, u.user.id, id).await?)))
}

#[derive(Deserialize)]
struct ProgressBody {
    cfi: Option<String>,
    fraction: f64,
    spine_index: Option<i64>,
    device: Option<String>,
}

async fn put_progress(
    u: CurrentUser,
    State(st): State<AppState>,
    Path(id): Path<i64>,
    Json(b): Json<ProgressBody>,
) -> ApiResult<StatusCode> {
    find_book(&st, u.user.id, id).await?;
    if !b.fraction.is_finite() || !(0.0..=1.0).contains(&b.fraction) {
        return Err(ApiError::BadRequest("fraction must be 0..1".into()));
    }
    if b.cfi.as_ref().is_some_and(|c| c.len() > 4096) || b.device.as_ref().is_some_and(|d| d.len() > 100) {
        return Err(ApiError::BadRequest("value too long".into()));
    }
    let p = db::Progress {
        cfi: b.cfi,
        fraction: b.fraction,
        spine_index: b.spine_index,
        source: "web".into(),
        device: b.device.or(Some("web".into())),
        updated_at: now(),
    };
    db::put_progress(&st.pool, u.user.id, id, &p).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn delete_progress(u: CurrentUser, State(st): State<AppState>, Path(id): Path<i64>) -> ApiResult<StatusCode> {
    db::delete_progress(&st.pool, u.user.id, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn authors(_u: CurrentUser, State(st): State<AppState>) -> ApiResult<Json<Value>> {
    Ok(Json(json!(db::list_authors(&st.pool).await?)))
}

async fn series(_u: CurrentUser, State(st): State<AppState>) -> ApiResult<Json<Value>> {
    Ok(Json(json!(db::list_series(&st.pool).await?)))
}

async fn library(_u: CurrentUser, State(st): State<AppState>) -> ApiResult<Json<Value>> {
    let stats = db::stats(&st.pool).await?;
    let last = st.scanner.last.lock().await.clone();
    Ok(Json(json!({
        "stats": stats,
        "scanning": st.scanner.running.load(Ordering::SeqCst),
        "last_scan": last,
        "scan_interval_secs": st.cfg.scan_interval_secs,
    })))
}

#[derive(Deserialize)]
struct MetadataBody {
    title: String,
    #[serde(default)]
    authors: Vec<String>,
    series: Option<String>,
    series_index: Option<f64>,
    language: Option<String>,
    published: Option<String>,
}

/// Writes the book's details into the file itself (see `meta_write`: the body is the full desired
/// state — empty series/date remove them, an empty language leaves it), then re-reads the file.
async fn put_metadata(a: AdminUser, State(st): State<AppState>, Path(id): Path<i64>, Json(b): Json<MetadataBody>) -> ApiResult<Json<Value>> {
    let book = find_book(&st, a.0.user.id, id).await?;
    if !crate::meta_write::supported(&book.format) {
        return Err(ApiError::BadRequest(format!("metadata can't be written into {} files", book.format)));
    }
    let edit = crate::meta_write::MetaEdit {
        title: b.title.trim().to_string(),
        authors: b.authors.iter().map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect(),
        series: b
            .series
            .map(|x| x.trim().to_string())
            .filter(|x| !x.is_empty())
            .map(|name| crate::meta_write::Series { name, index: b.series_index }),
        language: b.language.map(|x| x.trim().to_string()).filter(|x| !x.is_empty()),
        published: b.published.map(|x| x.trim().to_string()).filter(|x| !x.is_empty()),
    };
    edit.check().map_err(|e| ApiError::BadRequest(e.to_string()))?;
    let path = st.cfg.library_dir.join(&book.path);
    let format = book.format.clone();
    tokio::task::spawn_blocking(move || crate::meta_write::write(&path, &format, &edit))
        .await
        .map_err(|e| ApiError::Internal(e.into()))?
        .map_err(|e| ApiError::BadRequest(format!("could not write the file: {e:#}")))?;
    crate::scan::rescan_book(&st.cfg, &st.pool, id, &book.path).await?;
    tracing::info!(book = id, path = %book.path, user = %a.0.user.username, "metadata written into the file");
    let fresh = find_book(&st, a.0.user.id, id).await?;
    Ok(Json(book_json(&fresh)))
}

async fn rescan(_a: AdminUser, State(st): State<AppState>) -> StatusCode {
    st.scanner.wake.notify_one();
    StatusCode::ACCEPTED
}

// --- app passwords ---

async fn list_app_passwords(u: CurrentUser, State(st): State<AppState>) -> ApiResult<Json<Value>> {
    Ok(Json(json!(db::list_app_passwords(&st.pool, u.user.id).await?)))
}

#[derive(Deserialize)]
struct AppPasswordBody {
    name: String,
}

async fn create_app_password(u: CurrentUser, State(st): State<AppState>, Json(b): Json<AppPasswordBody>) -> ApiResult<Json<Value>> {
    let name = b.name.trim();
    if name.is_empty() || name.chars().count() > 60 {
        return Err(ApiError::BadRequest("name: 1-60 characters".into()));
    }
    let password = auth::new_app_password();
    let id = db::create_app_password(
        &st.pool,
        u.user.id,
        name,
        &auth::hash_token(&password),
        &auth::md5_hex(&password),
        &auth::md5_hex(&password.replace('-', "")),
        &password[password.len() - 4..],
        now(),
    )
    .await?;
    Ok(Json(json!({ "id": id, "name": name, "password": password, "username": u.user.username })))
}

async fn delete_app_password(u: CurrentUser, State(st): State<AppState>, Path(id): Path<i64>) -> ApiResult<StatusCode> {
    if db::delete_app_password(&st.pool, u.user.id, id).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::NotFound)
    }
}

// --- users (admins) ---

async fn list_users(_a: AdminUser, State(st): State<AppState>) -> ApiResult<Json<Value>> {
    Ok(Json(json!(db::list_users(&st.pool).await?)))
}

#[derive(Deserialize)]
struct NewUser {
    username: String,
    password: String,
    #[serde(default)]
    is_admin: bool,
}

async fn create_user(_a: AdminUser, State(st): State<AppState>, Json(b): Json<NewUser>) -> ApiResult<Json<Value>> {
    let username = b.username.trim().to_string();
    auth::check_username(&username)?;
    auth::check_new_password(&b.password)?;
    let hash = auth::hash_password_async(b.password).await?;
    let id = db::create_user(&st.pool, &username, &hash, b.is_admin, now())
        .await?
        .ok_or(ApiError::Conflict("username is taken"))?;
    Ok(Json(json!({ "id": id })))
}

async fn delete_user(a: AdminUser, State(st): State<AppState>, Path(id): Path<i64>) -> ApiResult<StatusCode> {
    if a.0.user.id == id {
        return Err(ApiError::BadRequest("you cannot delete yourself".into()));
    }
    if db::delete_user(&st.pool, id).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::NotFound)
    }
}

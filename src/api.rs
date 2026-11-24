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

use kutup_home_oidc_client::{self as oidc_client, Link, LinkRefusal, Oidc};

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
    pub oidc: Option<Arc<Oidc>>,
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
        .route("/apps", get(my_apps))
        .route("/me/password", post(change_password))
        .route("/me/kutup-link", post(kutup_link_start))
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
        .route("/users/{id}/kutup-link", axum::routing::put(admin_link_user).delete(admin_unlink_user))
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
        "password": st.oidc.as_ref().is_none_or(|o| o.config().password_login),
        "kutup": st.oidc.as_ref().map(|o| o.config().label.clone()),
    }))
}

#[derive(Deserialize)]
struct NextQuery {
    next: Option<String>,
}

/// Redirects, setting or clearing the sign-in state cookie.
fn redirect_with_cookies(to: &str, cookies: &[String]) -> Response {
    let mut r = axum::response::Redirect::to(to).into_response();
    for c in cookies {
        if let Ok(v) = HeaderValue::from_str(c) {
            r.headers_mut().append(header::SET_COOKIE, v);
        }
    }
    r
}

/// Limits of the request bodies and queries, also named in the refusals.
const MAX_FILTER_VALUES: usize = 1000;
const MAX_APP_PASSWORD_NAME: usize = 60;
const MAX_SUBJECT: usize = 255;

/// A refused link between a local user and a Kutup account (`NoSuchUser` is a 404 instead).
fn link_refused(why: LinkRefusal) -> ApiError {
    let text = why.message();
    match why {
        LinkRefusal::AlreadyLinked => ApiError::conflict("link_already_linked", text),
        LinkRefusal::InUse => ApiError::conflict("link_in_use", text),
        LinkRefusal::NotAllowed => ApiError::conflict("link_not_allowed", text),
        LinkRefusal::SessionEnded => ApiError::conflict("link_session_ended", text),
        LinkRefusal::NoSuchUser => ApiError::NotFound,
    }
}

/// A metadata edit the file writers would refuse, with the limit it broke.
fn metadata_refused(why: crate::meta_write::Invalid) -> ApiError {
    use crate::meta_write::{Invalid, MAX_AUTHORS, MAX_NAME_CHARS, MAX_SERIES_INDEX, MAX_TITLE_CHARS};
    let text = why.to_string();
    match why {
        Invalid::Title => ApiError::bad("title_invalid", text).param("max", MAX_TITLE_CHARS),
        Invalid::Authors => ApiError::bad("authors_invalid", text).param("names", MAX_AUTHORS).param("max", MAX_NAME_CHARS),
        Invalid::Series => ApiError::bad("series_invalid", text).param("max", MAX_NAME_CHARS),
        Invalid::SeriesIndex => ApiError::bad("series_index_invalid", text).param("max", MAX_SERIES_INDEX),
        Invalid::Language => ApiError::bad("language_invalid", text),
        Invalid::Published => ApiError::bad("published_invalid", text),
    }
}

/// "Sign in with Kutup": off to the account app.
async fn kutup_login(State(st): State<AppState>, Query(q): Query<NextQuery>) -> Response {
    let Some(o) = &st.oidc else { return ApiError::NotFound.into_response() };
    // no client is named: behind a reverse proxy this app does not know the client's address
    match o.start(oidc_client::safe_next(q.next.as_deref()), None, None).await {
        Ok(s) => redirect_with_cookies(&s.url, &[oidc_client::state_cookie(&s.state, st.cfg.cookie_secure)]),
        Err(e) => {
            tracing::warn!("Kutup sign-in unavailable: {e}");
            axum::response::Redirect::to("/?login_error=unavailable").into_response()
        }
    }
}

/// Where the browser lands after linking from Settings (`?kutup_link=<outcome>`).
const LINK_DONE: &str = "/settings";

/// A signed-in user links their account to their Kutup account: answers with the provider URL
/// to go to. A POST with the session cookie and an allowed Origin (see `CurrentUser`), so it
/// cannot be started from another site; the link itself happens in the callback, if the session
/// that asked is still there.
async fn kutup_link_start(u: CurrentUser, State(st): State<AppState>) -> ApiResult<Response> {
    let Some(o) = &st.oidc else { return Err(ApiError::NotFound) };
    if db::user_oidc_linked(&st.pool, u.user.id).await? {
        return Err(link_refused(LinkRefusal::AlreadyLinked));
    }
    let link = Link { user_id: u.user.id, session: u.token_hash };
    let s = o.start(LINK_DONE, None, Some(link)).await.map_err(|e| {
        tracing::warn!("Kutup sign-in unavailable: {e}");
        ApiError::unavailable("kutup_unreachable", "the Kutup sign-in service is not reachable")
    })?;
    let cookie = oidc_client::state_cookie(&s.state, st.cfg.cookie_secure);
    Ok(([(header::SET_COOKIE, cookie)], Json(json!({ "url": s.url }))).into_response())
}

#[derive(Deserialize)]
struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

/// The provider's redirect back. The state cookie is cleared whatever the outcome.
async fn kutup_callback(State(st): State<AppState>, headers: HeaderMap, Query(q): Query<CallbackQuery>) -> ApiResult<Response> {
    let Some(o) = &st.oidc else { return Err(ApiError::NotFound) };
    let clear = oidc_client::clear_state_cookie(st.cfg.cookie_secure);
    let fail = |why: &str| Ok(redirect_with_cookies(&format!("/?login_error={why}"), std::slice::from_ref(&clear)));
    if q.error.is_some() {
        return fail("denied");
    }
    let (Some(code), Some(state)) = (q.code, q.state) else { return fail("failed") };
    let cookie_state = oidc_client::state_from_cookies(auth::cookie_headers(&headers));
    let done = match o.finish(&code, &state, cookie_state.as_deref()).await {
        Ok(x) => x,
        Err(e) => {
            tracing::warn!("Kutup sign-in failed: {e}");
            return fail("failed");
        }
    };
    let who = &done.identity;
    let now = now();

    if let Some(link) = &done.link {
        // asked for by `kutup_link_start` from a session of that user, which must still be valid
        let linked = match db::session_user(&st.pool, &link.session, now).await? {
            Some(u) if u.id == link.user_id => {
                if who.allowed(o.config()) {
                    db::link_oidc(&st.pool, u.id, &who.subject).await?
                } else {
                    Err(LinkRefusal::NotAllowed)
                }
            }
            _ => Err(LinkRefusal::SessionEnded),
        };
        let outcome = match linked {
            Ok(()) => {
                tracing::info!(user_id = link.user_id, sub = %who.subject, "account linked to a Kutup account by its owner");
                LinkRefusal::LINKED
            }
            Err(why) => {
                tracing::info!(user_id = link.user_id, sub = %who.subject, "Kutup link refused: {}", why.message());
                why.code()
            }
        };
        return Ok(redirect_with_cookies(&format!("{LINK_DONE}?kutup_link={outcome}"), std::slice::from_ref(&clear)));
    }

    let user_id = match db::oidc_user(&st.pool, who, o.config(), now).await? {
        Ok(id) => id,
        Err(why) => {
            // the subject is logged so that an admin can link the account
            tracing::info!(user = %who.username, sub = %who.subject, "Kutup sign-in refused: {}", why.reason());
            return fail(why.code());
        }
    };
    // a session that began here ends at a fixed time, so that changes at the provider take effect
    let kutup = db::KutupSession { absolute_expires_at: now + o.config().session_secs(), id_token: &done.id_token };
    let max_age = st.session_secs().min(o.config().session_secs());
    let token = auth::new_token();
    db::touch_login(&st.pool, user_id, now).await?;
    db::create_session(&st.pool, &auth::hash_token(&token), user_id, now, now + max_age, Some(kutup)).await?;
    let cookie = auth::session_cookie(&token, max_age, st.cfg.cookie_secure);
    Ok(redirect_with_cookies(&done.next, &[clear, cookie]))
}

async fn login(State(st): State<AppState>, headers: HeaderMap, Json(b): Json<LoginBody>) -> ApiResult<Response> {
    auth::check_origin(&Method::POST, &headers, &st.cfg.allowed_origins)?;
    if st.oidc.as_ref().is_some_and(|o| !o.config().password_login) {
        return Err(ApiError::forbidden("password_login_off", "sign in with Kutup"));
    }
    let now = now();
    if st.limiter.lock().unwrap().blocked(&b.username, now) {
        return Err(ApiError::TooManyRequests);
    }
    let user = db::user_auth(&st.pool, b.username.trim()).await?;
    let hash = user.as_ref().map(|u| u.password_hash.clone());
    let ok = auth::verify_password_async(b.password, hash).await;
    let user = match user {
        Some(u) if ok && !u.disabled => u,
        _ => {
            st.limiter.lock().unwrap().fail(&b.username, now);
            tokio::time::sleep(Duration::from_secs(1)).await;
            return Err(ApiError::WrongPassword);
        }
    };
    let token = auth::new_token();
    db::touch_login(&st.pool, user.id, now).await?;
    db::create_session(&st.pool, &auth::hash_token(&token), user.id, now, now + st.session_secs(), None).await?;
    let cookie = auth::session_cookie(&token, st.session_secs(), st.cfg.cookie_secure);
    Ok((StatusCode::NO_CONTENT, [(header::SET_COOKIE, cookie)]).into_response())
}

/// Ends the session. For a session that began with Kutup sign-in the answer names where the
/// browser goes next: the provider's sign-out, with the ID token as proof that the request
/// comes from this app, so that the provider's session ends too and it returns here.
async fn logout(u: CurrentUser, State(st): State<AppState>) -> ApiResult<Response> {
    let id_token = db::delete_session(&st.pool, &u.token_hash).await?;
    let redirect = match (&st.oidc, id_token) {
        (Some(o), Some(t)) => o.end_session_url(&t).await,
        _ => None,
    };
    let cookie = auth::session_cookie("", 0, st.cfg.cookie_secure);
    Ok(([(header::SET_COOKIE, cookie)], Json(json!({ "redirect": redirect }))).into_response())
}

/// The app switcher's list: what the linked account may open, as the sign-in provider says. It
/// does not matter how this session began. No link, no provider or no answer: no menu.
async fn my_apps(u: CurrentUser, State(st): State<AppState>) -> ApiResult<Json<kutup_home_oidc_client::Apps>> {
    let Some(oidc) = &st.oidc else { return Ok(Json(Default::default())) };
    let Some(subject) = db::user_oidc_subject(&st.pool, u.user.id).await? else { return Ok(Json(Default::default())) };
    Ok(Json(oidc.apps(&subject).await.unwrap_or_else(|e| {
        tracing::warn!("app switcher: {e}");
        Default::default()
    })))
}

async fn me(u: CurrentUser, State(st): State<AppState>) -> ApiResult<Json<Value>> {
    let base = st.cfg.base_url();
    // "Sign in with Kutup", when configured: its name and whether this account is linked to it
    let kutup = match &st.oidc {
        Some(o) => json!({ "label": o.config().label, "linked": db::user_oidc_linked(&st.pool, u.user.id).await? }),
        None => Value::Null,
    };
    Ok(Json(json!({
        "user": u.user,
        "version": env!("CARGO_PKG_VERSION"),
        "opds_url": format!("{base}/opds"),
        "kosync_url": format!("{base}/kosync"),
        "kutup": kutup,
    })))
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
        let bad = |k: &str| ApiError::bad("bad_value", format!("bad value for {k}")).param("name", k);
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
            > MAX_FILTER_VALUES
        {
            return Err(ApiError::bad("too_many_filter_values", "too many filter values").param("max", MAX_FILTER_VALUES));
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
        return Err(ApiError::bad("version_of_itself", "a book can't be a version of itself"));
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
        return Err(ApiError::bad("fraction_out_of_range", "fraction must be 0..1"));
    }
    if b.cfi.as_ref().is_some_and(|c| c.len() > 4096) || b.device.as_ref().is_some_and(|d| d.len() > 100) {
        return Err(ApiError::bad("value_too_long", "value too long"));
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
        return Err(ApiError::bad("metadata_format_unsupported", format!("metadata can't be written into {} files", book.format))
            .param("format", book.format.clone()));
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
    edit.check().map_err(metadata_refused)?;
    let path = files::library_path(&st.cfg, &book.path)?;
    let format = book.format.clone();
    tokio::task::spawn_blocking(move || crate::meta_write::write(&path, &format, &edit))
        .await
        .map_err(|e| ApiError::Internal(e.into()))?
        .map_err(|e| ApiError::bad("file_write_failed", format!("could not write the file: {e:#}")).param("reason", format!("{e:#}")))?;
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
    if name.is_empty() || name.chars().count() > MAX_APP_PASSWORD_NAME {
        return Err(ApiError::bad("app_password_name_invalid", format!("name: 1-{MAX_APP_PASSWORD_NAME} characters"))
            .param("max", MAX_APP_PASSWORD_NAME));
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
        .ok_or(ApiError::conflict("username_taken", "username is taken"))?;
    Ok(Json(json!({ "id": id })))
}

async fn delete_user(a: AdminUser, State(st): State<AppState>, Path(id): Path<i64>) -> ApiResult<StatusCode> {
    if a.0.user.id == id {
        return Err(ApiError::bad("cannot_delete_self", "you cannot delete yourself"));
    }
    if db::delete_user(&st.pool, id).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::NotFound)
    }
}

#[derive(Deserialize)]
struct LinkUserBody {
    /// the account's stable subject (`sub`) at the provider
    subject: String,
}

/// Admins: link a local user to a Kutup account by its subject.
async fn admin_link_user(a: AdminUser, State(st): State<AppState>, Path(id): Path<i64>, Json(b): Json<LinkUserBody>) -> ApiResult<StatusCode> {
    if st.oidc.is_none() {
        return Err(ApiError::NotFound);
    }
    let subject = b.subject.trim();
    if subject.is_empty() || subject.len() > MAX_SUBJECT || subject.chars().any(char::is_control) {
        return Err(ApiError::bad("subject_invalid", format!("subject: 1-{MAX_SUBJECT} characters")).param("max", MAX_SUBJECT));
    }
    match db::link_oidc(&st.pool, id, subject).await? {
        Ok(()) => {
            tracing::info!(user_id = id, sub = %subject, admin = %a.0.user.username, "account linked to a Kutup account by an admin");
            Ok(StatusCode::NO_CONTENT)
        }
        Err(LinkRefusal::NoSuchUser) => Err(ApiError::NotFound),
        Err(why) => Err(link_refused(why)),
    }
}

/// Admins: remove a user's link. Their sessions that began with Kutup sign-in end, and their
/// next Kutup sign-in is refused until the account is linked again.
async fn admin_unlink_user(a: AdminUser, State(st): State<AppState>, Path(id): Path<i64>) -> ApiResult<StatusCode> {
    if st.oidc.is_none() {
        return Err(ApiError::NotFound);
    }
    if db::unlink_oidc(&st.pool, id).await? {
        tracing::info!(user_id = id, admin = %a.0.user.username, "Kutup account link removed by an admin");
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::NotFound)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use kutup_home_oidc_client::testing::FakeProvider;
    use tower::ServiceExt as _;

    const ORIGIN: &str = "https://books.example.com";

    struct App {
        router: Router,
        st: AppState,
        provider: FakeProvider,
    }

    async fn app_with(configure: impl FnOnce(&mut oidc_client::OidcConfig)) -> App {
        let cfg = crate::config::parse("allowed_origins = [\"https://books.example.com\"]").unwrap();
        let provider = FakeProvider::start().await;
        let mut oidc_cfg = provider.config("books");
        configure(&mut oidc_cfg);
        let st = AppState {
            cfg: Arc::new(cfg),
            pool: db::test_pool().await,
            limiter: Arc::default(),
            scanner: Arc::default(),
            oidc: Some(Arc::new(Oidc::new(oidc_cfg, ORIGIN).unwrap())),
        };
        App { router: router(st.clone()), st, provider }
    }

    async fn app() -> App {
        app_with(|_| {}).await
    }

    impl App {
        async fn send(&self, method: Method, uri: &str, cookie: Option<&str>, body: Option<Value>) -> Response {
            let mut req = Request::builder().method(method).uri(uri).header(header::ORIGIN, ORIGIN);
            if let Some(c) = cookie {
                req = req.header(header::COOKIE, c);
            }
            let body = match body {
                Some(b) => {
                    req = req.header(header::CONTENT_TYPE, "application/json");
                    Body::from(b.to_string())
                }
                None => Body::empty(),
            };
            self.router.clone().oneshot(req.body(body).unwrap()).await.unwrap()
        }

        async fn get(&self, uri: &str, cookie: Option<&str>) -> Response {
            self.send(Method::GET, uri, cookie, None).await
        }

        /// A local user with a passphrase session; returns (id, `Cookie` header value).
        async fn local_user(&self, name: &str, admin: bool) -> (i64, String) {
            let id = db::create_user(&self.st.pool, name, "hash", admin, 1).await.unwrap().unwrap();
            let token = auth::new_token();
            db::create_session(&self.st.pool, &auth::hash_token(&token), id, now(), now() + 600, None).await.unwrap();
            (id, format!("{}={token}", auth::COOKIE))
        }

        /// The browser follows a redirect to the provider, the user signs in there, and the
        /// browser comes back to the callback with the state cookie it was given.
        async fn through_provider(&self, to_provider: &Response, url: &str) -> Response {
            let state_cookie = cookie_pair(to_provider, oidc_client::STATE_COOKIE).expect("state cookie");
            let back = self.provider.authorize(url);
            self.get(&format!("/auth/kutup/callback?code={}&state={}", back.code, back.state), Some(&state_cookie)).await
        }

        /// A whole Kutup sign-in; the response is the callback's.
        async fn sign_in(&self, next: &str) -> Response {
            let r = self.get(&format!("/auth/kutup/login?next={next}"), None).await;
            assert_eq!(r.status(), StatusCode::SEE_OTHER);
            let url = location(&r).to_string();
            self.through_provider(&r, &url).await
        }
    }

    fn location(r: &Response) -> &str {
        r.headers().get(header::LOCATION).unwrap().to_str().unwrap()
    }

    fn set_cookies(r: &Response) -> Vec<&str> {
        r.headers().get_all(header::SET_COOKIE).iter().map(|v| v.to_str().unwrap()).collect()
    }

    /// `name=value` of a cookie the response sets (not one it clears).
    fn cookie_pair(r: &Response, name: &str) -> Option<String> {
        set_cookies(r).iter().map(|c| c.split(';').next().unwrap()).find(|c| c.starts_with(&format!("{name}=")) && !c.ends_with('=')).map(str::to_string)
    }

    async fn json_body(r: Response) -> Value {
        let bytes = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn app_switcher() {
        let app = app().await;
        assert_eq!(app.get("/api/apps", None).await.status(), StatusCode::UNAUTHORIZED);
        // not linked: no menu, and the provider is not asked
        let (id, session) = app.local_user("carol", false).await;
        app.provider.set_apps("sub-carol", json!([{"id": "books", "name": "This app", "url": ORIGIN, "kind": "oidc", "icon": null}]));
        let empty = json_body(app.get("/api/apps", Some(&session)).await).await;
        assert_eq!((empty, app.provider.apps_requests()), (json!({"current": "", "apps": []}), 0));
        // linked: the list, also for this passphrase session
        db::link_oidc(&app.st.pool, id, "sub-carol").await.unwrap().unwrap();
        let menu = json_body(app.get("/api/apps", Some(&session)).await).await;
        assert_eq!((menu["current"].as_str(), menu["apps"][0]["id"].as_str()), (Some("books"), Some("books")));
        // a provider that cannot answer costs the menu, not the request
        let (other, session) = app.local_user("dave", false).await;
        db::link_oidc(&app.st.pool, other, "sub-dave").await.unwrap().unwrap();
        app.provider.set_apps("sub-dave", Value::Null);
        let r = app.get("/api/apps", Some(&session)).await;
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(json_body(r).await, json!({"current": "", "apps": []}));
    }

    #[tokio::test]
    async fn kutup_sign_in_session_and_sign_out() {
        let app = app().await;
        app.provider.sign_in_as("sub-alice", "alice", &["admins"]);
        let r = app.sign_in("%2Fbooks%2F3").await;
        assert_eq!(location(&r), "/books/3");
        assert!(set_cookies(&r).iter().any(|c| c.starts_with("kutup_oidc_state=;") && c.contains("Max-Age=0")), "state cookie cleared");
        let session = cookie_pair(&r, auth::COOKIE).expect("session cookie");
        // the session cannot outlive [oidc] session_hours (24 h, shorter than session_days)
        assert!(set_cookies(&r).iter().any(|c| c.starts_with(auth::COOKIE) && c.contains("Max-Age=86400;")));
        let (absolute, expires): (Option<i64>, i64) = sqlx::query_as("SELECT absolute_expires_at, expires_at FROM sessions").fetch_one(&app.st.pool).await.unwrap();
        assert!(absolute.is_some_and(|a| a == expires && (a - now() - 86_400).abs() < 5));

        let me = json_body(app.get("/api/me", Some(&session)).await).await;
        assert_eq!(me["user"]["username"], "alice");
        assert_eq!(me["user"]["is_admin"], true, "member of admin_group");
        assert_eq!(me["kutup"], json!({ "label": "Kutup Home", "linked": true }));

        // signing out: off to the provider, with the ID token of this session as the hint
        let r = app.send(Method::POST, "/api/logout", Some(&session), None).await;
        assert_eq!(r.status(), StatusCode::OK);
        assert!(set_cookies(&r).iter().any(|c| c.starts_with(&format!("{}=;", auth::COOKIE)) && c.contains("Max-Age=0")));
        let redirect = json_body(r).await["redirect"].as_str().expect("redirect").to_string();
        let u = url::Url::parse(&redirect).unwrap();
        assert_eq!(&u[..url::Position::AfterPath], format!("{}/oauth2/logout", app.provider.issuer()));
        let q: std::collections::HashMap<_, _> = u.query_pairs().into_owned().collect();
        assert_eq!(q["id_token_hint"].split('.').count(), 3);
        assert_eq!(q["post_logout_redirect_uri"], "https://books.example.com/");
        assert_eq!(q["client_id"], "books");
        assert_eq!(app.get("/api/me", Some(&session)).await.status(), StatusCode::UNAUTHORIZED, "the session is gone");

        // a passphrase session has nowhere else to sign out of
        let (_, session) = app.local_user("bob", false).await;
        let r = app.send(Method::POST, "/api/logout", Some(&session), None).await;
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(json_body(r).await, json!({ "redirect": null }));
    }

    #[tokio::test]
    async fn kutup_sign_in_refusals() {
        let app = app_with(|c| c.allowed_groups = vec!["readers".into()]).await;
        let (alice, _) = app.local_user("alice", false).await;
        // not in an allowed group
        app.provider.sign_in_as("sub-carol", "carol", &["admins"]);
        assert_eq!(location(&app.sign_in("%2F").await), "/?login_error=denied");
        // a local user with that name is never taken over
        app.provider.sign_in_as("sub-evil", "alice", &["readers"]);
        let r = app.sign_in("%2F").await;
        assert_eq!(location(&r), "/?login_error=username_taken");
        assert!(cookie_pair(&r, auth::COOKIE).is_none(), "no session");
        assert!(!db::user_oidc_linked(&app.st.pool, alice).await.unwrap());
        app.provider.sign_in_as("sub-x", "not a name", &["readers"]);
        assert_eq!(location(&app.sign_in("%2F").await), "/?login_error=username_invalid");
        // the provider said no
        assert_eq!(location(&app.get("/auth/kutup/callback?error=access_denied&state=x", None).await), "/?login_error=denied");
        assert_eq!(location(&app.get("/auth/kutup/callback?code=c", None).await), "/?login_error=failed");
        assert_eq!(db::user_count(&app.st.pool).await.unwrap(), 1);

        let closed = app_with(|c| c.auto_create = false).await;
        assert_eq!(location(&closed.sign_in("%2F").await), "/?login_error=not_linked");
    }

    #[tokio::test]
    async fn kutup_sign_in_is_bound_to_the_browser() {
        let app = app().await;
        // hostile `next` values neither panic nor leave the site (tab, newline, backslash, //)
        for next in ["%2F%09%2Fevil.example", "%2F%0A%2Fevil.example", "%2F%5Cevil.example", "%2F%2Fevil.example", "https%3A%2F%2Fevil.example"] {
            let r = app.get(&format!("/auth/kutup/login?next={next}"), None).await;
            assert_eq!(r.status(), StatusCode::SEE_OTHER, "{next}");
            assert!(location(&r).starts_with(&format!("{}/oauth2/authorize?", app.provider.issuer())));
            let url = location(&r).to_string();
            assert_eq!(location(&app.through_provider(&r, &url).await), "/", "{next}");
        }
        let r = app.get("/auth/kutup/login?next=%2Fbooks%2F3", None).await;
        let cookies = set_cookies(&r);
        assert_eq!(cookies.len(), 1);
        let cookie = cookies[0];
        assert!(cookie.starts_with("kutup_oidc_state=") && cookie.contains("HttpOnly") && cookie.contains("SameSite=Lax") && cookie.ends_with("; Secure"), "{cookie}");
        let state = cookie.split(';').next().unwrap().trim_start_matches("kutup_oidc_state=").to_string();
        assert!(location(&r).contains(&format!("state={state}")));
        let back = app.provider.authorize(location(&r));

        // the callback without the cookie, or with another one, fails and clears the cookie
        let users = db::user_count(&app.st.pool).await.unwrap();
        for c in [None, Some("kutup_oidc_state=somethingelse")] {
            let r = app.get(&format!("/auth/kutup/callback?code={}&state={state}", back.code), c).await;
            assert_eq!(location(&r), "/?login_error=failed");
            assert!(set_cookies(&r).iter().any(|c| c.starts_with("kutup_oidc_state=;") && c.contains("Max-Age=0")));
            assert!(!set_cookies(&r).iter().any(|c| c.starts_with(auth::COOKIE)), "no session");
        }
        assert_eq!(db::user_count(&app.st.pool).await.unwrap(), users);
        // the browser that started it still completes, once
        let own = format!("kutup_oidc_state={state}");
        let r = app.get(&format!("/auth/kutup/callback?code={}&state={state}", back.code), Some(&own)).await;
        assert_eq!(location(&r), "/books/3");
        let r = app.get(&format!("/auth/kutup/callback?code={}&state={state}", back.code), Some(&own)).await;
        assert_eq!(location(&r), "/?login_error=failed", "replayed");
    }

    #[tokio::test]
    async fn linking_needs_a_session_and_an_allowed_origin() {
        let app = app().await;
        let (uid, session) = app.local_user("alice", false).await;
        let post = |cookie: Option<String>, origin: Option<&'static str>| {
            let mut req = Request::builder().method(Method::POST).uri("/api/me/kutup-link");
            if let Some(c) = cookie {
                req = req.header(header::COOKIE, c);
            }
            if let Some(o) = origin {
                req = req.header(header::ORIGIN, o);
            }
            app.router.clone().oneshot(req.body(Body::empty()).unwrap())
        };
        assert_eq!(post(None, Some(ORIGIN)).await.unwrap().status(), StatusCode::UNAUTHORIZED);
        assert_eq!(post(Some(session.clone()), Some("https://evil.example")).await.unwrap().status(), StatusCode::FORBIDDEN);
        assert_eq!(post(Some(session.clone()), None).await.unwrap().status(), StatusCode::FORBIDDEN);
        let r = post(Some(session.clone()), Some(ORIGIN)).await.unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        assert!(set_cookies(&r).iter().any(|c| c.starts_with("kutup_oidc_state=")));
        // once linked there is nothing to start
        db::link_oidc(&app.st.pool, uid, "sub-1").await.unwrap().unwrap();
        let r = post(Some(session), Some(ORIGIN)).await.unwrap();
        assert_eq!(r.status(), StatusCode::CONFLICT);
        assert_eq!(json_body(r).await["code"], "link_already_linked");
    }

    #[tokio::test]
    async fn linking_from_settings() {
        let app = app_with(|c| c.allowed_groups = vec!["readers".into()]).await;
        let (alice, alice_session) = app.local_user("alice", false).await;
        let (bob, bob_session) = app.local_user("bob", false).await;
        // POST /api/me/kutup-link, then through the provider and back to the callback
        let link = async |session: &str| {
            let r = app.send(Method::POST, "/api/me/kutup-link", Some(session), None).await;
            assert_eq!(r.status(), StatusCode::OK);
            let state_cookie = cookie_pair(&r, oidc_client::STATE_COOKIE).unwrap();
            let url = json_body(r).await["url"].as_str().unwrap().to_string();
            let back = app.provider.authorize(&url);
            let r = app.get(&format!("/auth/kutup/callback?code={}&state={}", back.code, back.state), Some(&state_cookie)).await;
            assert!(cookie_pair(&r, auth::COOKIE).is_none(), "linking starts no session");
            assert!(set_cookies(&r).iter().any(|c| c.starts_with("kutup_oidc_state=;")));
            location(&r).to_string()
        };

        // an account that may not use the app is not linked
        app.provider.sign_in_as("sub-alice", "whoever", &[]);
        assert_eq!(link(&alice_session).await, "/settings?kutup_link=denied");
        assert!(!db::user_oidc_linked(&app.st.pool, alice).await.unwrap());

        // the name at the provider does not matter: the subject is linked
        app.provider.sign_in_as("sub-alice", "whoever", &["readers"]);
        assert_eq!(link(&alice_session).await, "/settings?kutup_link=linked");
        let me = json_body(app.get("/api/me", Some(&alice_session)).await).await;
        assert_eq!(me["kutup"]["linked"], true);
        let r = app.sign_in("%2F").await;
        assert_eq!(location(&r), "/");
        let me = json_body(app.get("/api/me", cookie_pair(&r, auth::COOKIE).as_deref()).await).await;
        assert_eq!(me["user"]["username"], "alice", "the account signs in as the linked user");

        // the same account cannot be linked to a second user
        assert_eq!(link(&bob_session).await, "/settings?kutup_link=in_use");
        assert!(!db::user_oidc_linked(&app.st.pool, bob).await.unwrap());

        // the session that asked signed out before the callback: nothing is linked
        app.provider.sign_in_as("sub-bob", "bob", &["readers"]);
        let r = app.send(Method::POST, "/api/me/kutup-link", Some(&bob_session), None).await;
        let state_cookie = cookie_pair(&r, oidc_client::STATE_COOKIE).unwrap();
        let url = json_body(r).await["url"].as_str().unwrap().to_string();
        app.send(Method::POST, "/api/logout", Some(&bob_session), None).await;
        let back = app.provider.authorize(&url);
        let r = app.get(&format!("/auth/kutup/callback?code={}&state={}", back.code, back.state), Some(&state_cookie)).await;
        assert_eq!(location(&r), "/settings?kutup_link=failed");
        assert!(!db::user_oidc_linked(&app.st.pool, bob).await.unwrap());
    }

    #[tokio::test]
    async fn admins_link_and_unlink_users() {
        let app = app().await;
        let (_, admin) = app.local_user("root", true).await;
        let (alice, alice_session) = app.local_user("alice", false).await;
        let (bob, _) = app.local_user("bob", false).await;
        let put = async |id: i64, subject: &str, session: &str| app.send(Method::PUT, &format!("/api/users/{id}/kutup-link"), Some(session), Some(json!({ "subject": subject }))).await;
        let delete = async |id: i64, session: &str| app.send(Method::DELETE, &format!("/api/users/{id}/kutup-link"), Some(session), None).await;

        assert_eq!(put(alice, "sub-alice", &alice_session).await.status(), StatusCode::FORBIDDEN, "admins only");
        assert_eq!(delete(alice, &alice_session).await.status(), StatusCode::FORBIDDEN);
        for bad in ["", "  ", "a\nb", &"x".repeat(256)] {
            let r = put(alice, bad, &admin).await;
            assert_eq!(r.status(), StatusCode::BAD_REQUEST, "{bad:?}");
            assert_eq!(json_body(r).await, json!({ "error": "subject: 1-255 characters", "code": "subject_invalid", "params": { "max": 255 } }));
        }
        assert_eq!(put(999, "sub-alice", &admin).await.status(), StatusCode::NOT_FOUND);
        assert_eq!(put(alice, " sub-alice ", &admin).await.status(), StatusCode::NO_CONTENT);
        assert_eq!(put(alice, "sub-alice", &admin).await.status(), StatusCode::NO_CONTENT, "the same link again");
        let r = put(alice, "sub-other", &admin).await;
        assert_eq!((r.status(), json_body(r).await["code"].clone()), (StatusCode::CONFLICT, json!("link_already_linked")));
        let r = put(bob, "sub-alice", &admin).await;
        assert_eq!((r.status(), json_body(r).await["code"].clone()), (StatusCode::CONFLICT, json!("link_in_use")));
        let users = json_body(app.get("/api/users", Some(&admin)).await).await;
        let linked: Vec<_> = users.as_array().unwrap().iter().filter(|u| u["kutup_linked"] == true).map(|u| u["username"].clone()).collect();
        assert_eq!(linked, [json!("alice")]);

        // the linked account signs in as alice; removing the link ends that session, not the passphrase one
        app.provider.sign_in_as("sub-alice", "someone", &[]);
        let kutup_session = cookie_pair(&app.sign_in("%2F").await, auth::COOKIE).unwrap();
        assert_eq!(app.get("/api/me", Some(&kutup_session)).await.status(), StatusCode::OK);
        assert_eq!(delete(alice, &admin).await.status(), StatusCode::NO_CONTENT);
        assert_eq!(delete(alice, &admin).await.status(), StatusCode::NOT_FOUND, "not linked");
        assert_eq!(delete(999, &admin).await.status(), StatusCode::NOT_FOUND);
        assert_eq!(app.get("/api/me", Some(&kutup_session)).await.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(app.get("/api/me", Some(&alice_session)).await.status(), StatusCode::OK);

        // without [oidc] there is nothing to link to
        let mut st = app.st.clone();
        st.oidc = None;
        let plain = App { router: router(st.clone()), st, provider: FakeProvider::start().await };
        assert_eq!(plain.send(Method::PUT, &format!("/api/users/{alice}/kutup-link"), Some(&admin), Some(json!({ "subject": "s" }))).await.status(), StatusCode::NOT_FOUND);
        assert_eq!(plain.send(Method::DELETE, &format!("/api/users/{alice}/kutup-link"), Some(&admin), None).await.status(), StatusCode::NOT_FOUND);
        assert_eq!(plain.send(Method::POST, "/api/me/kutup-link", Some(&admin), None).await.status(), StatusCode::NOT_FOUND);
        assert_eq!(json_body(plain.get("/api/me", Some(&admin)).await).await["kutup"], Value::Null);
    }

    #[tokio::test]
    async fn login_failures_are_counted_per_username() {
        let app = app().await;
        let mut l = app.st.limiter.lock().unwrap();
        for _ in 0..50 {
            l.fail("mallory", 1000);
        }
        assert!(l.blocked("mallory", 1000) && !l.blocked("alice", 1000));
    }
}

//! OPDS 1.2 (Atom) catalog for reader apps: KOReader, Panels, Chunky, KyBook, Readest …
//! HTTP Basic with the username and an app password.

use axum::extract::{FromRequestParts, Path, Query, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use chrono::{DateTime, SecondsFormat};
use serde::Deserialize;

use crate::api::AppState;
use crate::db::{self, Book, Filter, Sort};
use crate::error::{ApiError, ProtocolError};
use crate::{auth, files, now};

const PAGE: i64 = 50;
const NAV: &str = "application/atom+xml;profile=opds-catalog;kind=navigation";
const ACQ: &str = "application/atom+xml;profile=opds-catalog;kind=acquisition";

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/", get(root))
        .route("/new", get(new_books))
        .route("/books", get(all_books))
        .route("/reading", get(reading))
        .route("/authors", get(authors))
        .route("/authors/{id}", get(author_books))
        .route("/series", get(series))
        .route("/series/{name}", get(series_books))
        .route("/search.xml", get(osd))
        .route("/search", get(search))
        .route("/books/{id}/file/{name}", get(file))
        .route("/books/{id}/cover", get(cover))
        .route("/books/{id}/thumb", get(thumb))
}

/// A user authenticated by HTTP Basic + app password.
pub struct OpdsUser(pub i64);

fn challenge() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        [(header::WWW_AUTHENTICATE, HeaderValue::from_static("Basic realm=\"kutup-home-books\", charset=\"UTF-8\""))],
        "app password required",
    )
        .into_response()
}

impl FromRequestParts<AppState> for OpdsUser {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, st: &AppState) -> Result<Self, Self::Rejection> {
        let Some((user, pass)) = auth::basic_credentials(&parts.headers) else {
            return Err(challenge());
        };
        match auth::device_by_password(st, &user, &pass).await {
            Some(d) => Ok(OpdsUser(d.user_id)),
            None => {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                Err(challenge())
            }
        }
    }
}

fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&apos;"),
            c if (c as u32) < 0x20 && !matches!(c, '\n' | '\r' | '\t') => {}
            c => o.push(c),
        }
    }
    o
}

fn rfc3339(t: i64) -> String {
    DateTime::from_timestamp(t, 0).unwrap_or_default().to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// Book descriptions are often HTML; OPDS clients get plain text.
fn plain_text(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => {
                in_tag = false;
                out.push(' ');
            }
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    let decoded = out.replace("&nbsp;", " ").replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"");
    decoded.split_whitespace().collect::<Vec<_>>().join(" ")
}

struct Feed {
    id: String,
    title: String,
    self_href: String,
    kind: &'static str,
    links: Vec<String>,
    entries: Vec<String>,
}

impl Feed {
    fn new(id: &str, title: &str, self_href: &str, kind: &'static str) -> Self {
        Feed { id: id.into(), title: title.into(), self_href: self_href.into(), kind, links: Vec::new(), entries: Vec::new() }
    }

    fn render(self) -> Response {
        let mut x = String::from(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<feed xmlns=\"http://www.w3.org/2005/Atom\" \
             xmlns:dc=\"http://purl.org/dc/terms/\" xmlns:opds=\"http://opds-spec.org/2010/catalog\" \
             xmlns:opensearch=\"http://a9.com/-/spec/opensearch/1.1/\">\n",
        );
        x.push_str(&format!(
            "<id>urn:kutup-home-books:{}</id>\n<title>{}</title>\n<updated>{}</updated>\n<author><name>kutup-home-books</name></author>\n",
            esc(&self.id),
            esc(&self.title),
            rfc3339(now())
        ));
        x.push_str(&format!("<link rel=\"self\" href=\"{}\" type=\"{}\"/>\n", esc(&self.self_href), self.kind));
        x.push_str(&format!("<link rel=\"start\" href=\"/opds\" type=\"{NAV}\"/>\n"));
        x.push_str("<link rel=\"search\" href=\"/opds/search.xml\" type=\"application/opensearchdescription+xml\"/>\n");
        x.push_str(&format!("<link rel=\"search\" href=\"/opds/search?q={{searchTerms}}\" type=\"{ACQ}\"/>\n"));
        for l in &self.links {
            x.push_str(l);
        }
        for e in &self.entries {
            x.push_str(e);
        }
        x.push_str("</feed>\n");
        let ct = format!("{}; charset=utf-8", self.kind);
        ([(header::CONTENT_TYPE, ct)], x).into_response()
    }

    fn nav_entry(&mut self, id: &str, title: &str, href: &str, kind: &str, content: &str) {
        self.entries.push(format!(
            "<entry><title>{}</title><id>urn:kutup-home-books:{}</id><updated>{}</updated><content type=\"text\">{}</content>\
             <link rel=\"subsection\" href=\"{}\" type=\"{kind}\"/></entry>\n",
            esc(title),
            esc(id),
            rfc3339(now()),
            esc(content),
            esc(href)
        ));
    }

    fn book_entry(&mut self, b: &Book) {
        let mut e = format!(
            "<entry><title>{}</title><id>urn:uuid:{}</id><updated>{}</updated>",
            esc(&b.title),
            esc(&b.uuid),
            rfc3339(b.updated_at)
        );
        for a in b.authors() {
            e.push_str(&format!("<author><name>{}</name></author>", esc(&a)));
        }
        if let Some(l) = &b.language {
            e.push_str(&format!("<dc:language>{}</dc:language>", esc(l)));
        }
        if let Some(p) = &b.publisher {
            e.push_str(&format!("<dc:publisher>{}</dc:publisher>", esc(p)));
        }
        if let Some(d) = &b.published {
            e.push_str(&format!("<dc:issued>{}</dc:issued>", esc(d)));
        }
        for s in b.subjects() {
            e.push_str(&format!("<category term=\"{0}\" label=\"{0}\"/>", esc(&s)));
        }
        let mut summary = String::new();
        if let Some(s) = &b.series {
            summary.push_str(&match b.series_index {
                Some(i) => format!("{s} #{i}. "),
                None => format!("{s}. "),
            });
        }
        if let Some(d) = &b.description {
            summary.push_str(&plain_text(d));
        }
        if !summary.is_empty() {
            e.push_str(&format!("<summary type=\"text\">{}</summary>", esc(summary.trim())));
        }
        if b.has_cover {
            e.push_str(&format!(
                "<link rel=\"http://opds-spec.org/image\" href=\"/opds/books/{0}/cover\" type=\"image/jpeg\"/>\
                 <link rel=\"http://opds-spec.org/image/thumbnail\" href=\"/opds/books/{0}/thumb\" type=\"image/jpeg\"/>",
                b.id
            ));
        }
        e.push_str(&format!(
            "<link rel=\"http://opds-spec.org/acquisition\" href=\"/opds/books/{}/file/{}\" type=\"{}\" length=\"{}\" title=\"{}\"/>",
            b.id,
            esc(&files::encode_segment(&b.file_name())),
            files::mime(&b.format),
            b.size,
            esc(&b.format.to_uppercase())
        ));
        e.push_str("</entry>\n");
        self.entries.push(e);
    }

    /// next/previous links; `href` already holds any query string except `page`.
    fn paging(&mut self, href: &str, page: i64, total: i64) {
        let sep = if href.contains('?') { '&' } else { '?' };
        if page > 0 {
            self.links.push(format!("<link rel=\"previous\" href=\"{}\" type=\"{ACQ}\"/>\n", esc(&format!("{href}{sep}page={}", page - 1))));
        }
        if (page + 1) * PAGE < total {
            self.links.push(format!("<link rel=\"next\" href=\"{}\" type=\"{ACQ}\"/>\n", esc(&format!("{href}{sep}page={}", page + 1))));
        }
        self.links.push(format!("<opensearch:totalResults>{total}</opensearch:totalResults><opensearch:itemsPerPage>{PAGE}</opensearch:itemsPerPage>\n"));
    }
}

#[derive(Deserialize)]
struct PageQuery {
    #[serde(default)]
    page: i64,
    q: Option<String>,
}

async fn root(OpdsUser(_): OpdsUser) -> Response {
    let mut f = Feed::new("root", "Kutup Books", "/opds", NAV);
    f.nav_entry("reading", "Continue reading", "/opds/reading", ACQ, "Books you have started");
    f.nav_entry("new", "Recently added", "/opds/new", ACQ, "Newest books first");
    f.nav_entry("books", "All books", "/opds/books", ACQ, "By title");
    f.nav_entry("authors", "Authors", "/opds/authors", NAV, "Books by author");
    f.nav_entry("series", "Series", "/opds/series", NAV, "Books by series");
    f.render()
}

#[allow(clippy::too_many_arguments)]
async fn book_feed(
    st: &AppState,
    user: i64,
    id: &str,
    title: &str,
    href: &str,
    filter: Filter,
    sort: Sort,
    page: i64,
) -> Result<Response, ProtocolError> {
    let page = page.max(0);
    let (total, rows) = db::list_books(&st.pool, user, &filter, sort, page * PAGE, PAGE).await?;
    let sep = if href.contains('?') { '&' } else { '?' };
    let self_href = if page > 0 { format!("{href}{sep}page={page}") } else { href.to_string() };
    let mut f = Feed::new(id, title, &self_href, ACQ);
    f.paging(href, page, total);
    for b in &rows {
        f.book_entry(b);
    }
    Ok(f.render())
}

async fn new_books(OpdsUser(u): OpdsUser, State(st): State<AppState>, Query(q): Query<PageQuery>) -> Result<Response, ProtocolError> {
    book_feed(&st, u, "new", "Recently added", "/opds/new", Filter::default(), Sort::Recent, q.page).await
}

async fn all_books(OpdsUser(u): OpdsUser, State(st): State<AppState>, Query(q): Query<PageQuery>) -> Result<Response, ProtocolError> {
    book_feed(&st, u, "books", "All books", "/opds/books", Filter::default(), Sort::Title, q.page).await
}

async fn reading(OpdsUser(u): OpdsUser, State(st): State<AppState>, Query(q): Query<PageQuery>) -> Result<Response, ProtocolError> {
    let f = Filter { reading: true, ..Default::default() };
    book_feed(&st, u, "reading", "Continue reading", "/opds/reading", f, Sort::LastRead, q.page).await
}

async fn authors(OpdsUser(_): OpdsUser, State(st): State<AppState>) -> Result<Response, ProtocolError> {
    let mut f = Feed::new("authors", "Authors", "/opds/authors", NAV);
    for a in db::list_authors(&st.pool).await? {
        let n = if a.books == 1 { "1 book".to_string() } else { format!("{} books", a.books) };
        f.nav_entry(&format!("author:{}", a.id), &a.name, &format!("/opds/authors/{}", a.id), ACQ, &n);
    }
    Ok(f.render())
}

async fn author_books(
    OpdsUser(u): OpdsUser,
    State(st): State<AppState>,
    Path(id): Path<i64>,
    Query(q): Query<PageQuery>,
) -> Result<Response, ProtocolError> {
    let name = db::author_name(&st.pool, id).await?.ok_or(ApiError::NotFound)?;
    let f = Filter { author_id: Some(id), ..Default::default() };
    book_feed(&st, u, &format!("author:{id}"), &name, &format!("/opds/authors/{id}"), f, Sort::Author, q.page).await
}

async fn series(OpdsUser(_): OpdsUser, State(st): State<AppState>) -> Result<Response, ProtocolError> {
    let mut f = Feed::new("series", "Series", "/opds/series", NAV);
    for s in db::list_series(&st.pool).await? {
        let n = if s.books == 1 { "1 book".to_string() } else { format!("{} books", s.books) };
        let href = format!("/opds/series/{}", files::encode_segment(&s.name));
        f.nav_entry(&format!("series:{}", s.name), &s.name, &href, ACQ, &n);
    }
    Ok(f.render())
}

async fn series_books(
    OpdsUser(u): OpdsUser,
    State(st): State<AppState>,
    Path(name): Path<String>,
    Query(q): Query<PageQuery>,
) -> Result<Response, ProtocolError> {
    let href = format!("/opds/series/{}", files::encode_segment(&name));
    let f = Filter { series: Some(name.clone()), ..Default::default() };
    book_feed(&st, u, &format!("series:{name}"), &name, &href, f, Sort::Series, q.page).await
}

async fn osd(OpdsUser(_): OpdsUser) -> Response {
    let x = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<OpenSearchDescription xmlns=\"http://a9.com/-/spec/opensearch/1.1/\">\
         <ShortName>Kutup Books</ShortName><Description>Search the library</Description>\
         <Url type=\"{ACQ}\" template=\"/opds/search?q={{searchTerms}}\"/>\
         <InputEncoding>UTF-8</InputEncoding><OutputEncoding>UTF-8</OutputEncoding></OpenSearchDescription>\n"
    );
    ([(header::CONTENT_TYPE, "application/opensearchdescription+xml; charset=utf-8")], x).into_response()
}

async fn search(OpdsUser(u): OpdsUser, State(st): State<AppState>, Query(q): Query<PageQuery>) -> Result<Response, ProtocolError> {
    let term = q.q.unwrap_or_default();
    let href = format!("/opds/search?q={}", files::encode_segment(&term));
    let f = Filter { query: Some(term.clone()), ..Default::default() };
    book_feed(&st, u, &format!("search:{term}"), &format!("Search: {term}"), &href, f, Sort::Title, q.page).await
}

async fn file(
    OpdsUser(u): OpdsUser,
    State(st): State<AppState>,
    Path((id, _)): Path<(i64, String)>,
    headers: HeaderMap,
) -> Result<Response, ProtocolError> {
    let b = db::get_book(&st.pool, u, id).await?.ok_or(ApiError::NotFound)?;
    Ok(files::serve_book(&st.cfg, &b, &headers).await?)
}

async fn cover(OpdsUser(_): OpdsUser, State(st): State<AppState>, Path(id): Path<i64>) -> Result<Response, ProtocolError> {
    Ok(files::serve_cover(&st.cfg, id, false).await?)
}

async fn thumb(OpdsUser(_): OpdsUser, State(st): State<AppState>, Path(id): Path<i64>) -> Result<Response, ProtocolError> {
    Ok(files::serve_cover(&st.cfg, id, true).await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_helpers() {
        assert_eq!(esc("a & <b> \"c\"\u{1}"), "a &amp; &lt;b&gt; &quot;c&quot;");
        assert_eq!(plain_text("<p>One &amp; <b>two</b></p><p>three</p>"), "One & two three");
        assert_eq!(rfc3339(0), "1970-01-01T00:00:00Z");
    }
}

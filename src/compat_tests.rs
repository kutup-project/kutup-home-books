//! Upgrading keeps the data: a database written by the build before the move to sqlx 0.9
//! (sqlx 0.8.6, SQLite 3.46 through libsqlite3-sys 0.30.1) opens and reads back.
//!
//! `tests/fixtures/previous-build/books.sqlite3` was written by that revision through its own
//! functions (two EPUBs found by a library scan); `fixture_gen.rs` beside it is the code that
//! did it and says how. Throwaway data.

use sqlx::SqlitePool;

use crate::{auth, db, works};

const DATABASE: &[u8] = include_bytes!("../tests/fixtures/previous-build/books.sqlite3");
/// The day the fixture was written (`_sqlx_migrations.installed_on`).
const INSTALLED_ON: &str = "2026-11-22";
const T: i64 = 1_795_000_000;

/// Copies the fixture to a temporary file, opens it the way the server does (which runs the
/// migrator: a changed checksum or a missing version is an error) and checks that nothing
/// was applied again.
async fn open_fixture(tag: &str) -> (std::path::PathBuf, SqlitePool) {
    let dir = std::env::temp_dir().join(format!("{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("old.sqlite3"), DATABASE).unwrap();
    let pool = db::open(&dir.join("old.sqlite3")).await.expect("the migrations validate");

    let applied: Vec<(i64, bool, Vec<u8>, String)> =
        sqlx::query_as("SELECT version, success, checksum, installed_on FROM _sqlx_migrations ORDER BY version")
            .fetch_all(&pool)
            .await
            .unwrap();
    let ours = sqlx::migrate!();
    assert_eq!(applied.len(), ours.iter().count());
    for (row, m) in applied.iter().zip(ours.iter()) {
        assert_eq!((row.0, row.1, row.2.as_slice()), (m.version, true, &*m.checksum));
        assert!(row.3.starts_with(INSTALLED_ON), "version {} was applied again", row.0);
    }
    let (check,): (String,) = sqlx::query_as("PRAGMA integrity_check").fetch_one(&pool).await.unwrap();
    assert_eq!(check, "ok");
    let (fk,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM pragma_foreign_key_check").fetch_one(&pool).await.unwrap();
    assert_eq!(fk, 0);
    (dir, pool)
}

#[tokio::test]
async fn opens_a_database_written_by_the_previous_build() {
    let (dir, pool) = open_fixture("kutup-home-books-compat").await;

    // users, the password hash, sessions, the app password
    let alice = db::user_auth(&pool, "alice").await.unwrap().unwrap();
    assert!(auth::verify_password("correct horse battery staple", &alice.password_hash));
    let users = db::list_users(&pool).await.unwrap();
    let seen: Vec<_> = users.iter().map(|u| (u.username.as_str(), u.is_admin, u.created_at, u.last_login_at)).collect();
    assert_eq!(seen, [("alice", true, T, Some(T + 5)), ("bob", false, T + 1, None)]);
    let s = db::session_user(&pool, &auth::hash_token("fixture-session-token"), T + 100).await.unwrap().unwrap();
    assert_eq!((s.id, s.username.as_str(), s.is_admin, s.last_seen, s.absolute_expires_at), (alice.id, "alice", true, T + 5, None));
    let kutup = auth::hash_token("fixture-kutup-session-token");
    assert_eq!(db::session_user(&pool, &kutup, T + 100).await.unwrap().unwrap().absolute_expires_at, Some(3_900_000_000));
    assert!(db::session_user(&pool, &kutup, 3_900_000_000).await.unwrap().is_none());

    let app = "fixture-app-password";
    let by_sha = db::device_user(&pool, "alice", &auth::hash_token(app), false).await.unwrap().unwrap();
    let by_md5 = db::device_user(&pool, "alice", &auth::md5_hex(app), true).await.unwrap().unwrap();
    assert_eq!((by_sha.user_id, by_sha.app_id), (alice.id, by_md5.app_id));
    assert!(db::device_user(&pool, "alice", &auth::md5_hex(app), false).await.unwrap().is_none());
    let apps = db::list_app_passwords(&pool, alice.id).await.unwrap();
    assert_eq!((apps.len(), apps[0].name.as_str(), apps[0].hint.as_str(), apps[0].created_at), (1, "KOReader", "…word", T + 7));

    // the scanned books, with every kind of filter the list query is built from
    let all = db::Filter::default();
    let (total, books) = db::list_books(&pool, alice.id, &all, db::Sort::Title, 0, 10).await.unwrap();
    assert_eq!(total, 2);
    let titles: Vec<_> = books.iter().map(|b| (b.title.as_str(), b.path.as_str(), b.format.as_str())).collect();
    assert_eq!(titles, [("The Tombs of Atuan", "tombs.epub", "epub"), ("A Wizard of Earthsea", "Le Guin/wizard.epub", "epub")]);
    let wizard = &books[1];
    assert_eq!((wizard.authors(), wizard.has_cover, wizard.fraction, wizard.read_at), (vec!["Ursula K. Le Guin".to_string()], true, Some(0.42), Some(T + 40)));
    assert_eq!((wizard.uuid.len(), books[0].fraction), (36, None));
    for sort in [db::Sort::Recent, db::Sort::Author, db::Sort::Series, db::Sort::LastRead] {
        assert_eq!(db::list_books(&pool, alice.id, &all, sort, 0, 10).await.unwrap().1.len(), 2);
    }
    let reading = db::Filter { reading: true, ..Default::default() };
    let (total, rows) = db::list_books(&pool, alice.id, &reading, db::Sort::LastRead, 0, 10).await.unwrap();
    assert_eq!((total, rows[0].id), (1, wizard.id));
    let shelf = db::Filter { query: Some("atuan".into()), shelves: vec![String::new()], statuses: vec!["unread".into()], ..Default::default() };
    assert_eq!(db::list_books(&pool, alice.id, &shelf, db::Sort::Title, 0, 10).await.unwrap().1[0].id, books[0].id);
    assert_eq!(db::list_books(&pool, users[1].id, &reading, db::Sort::Title, 0, 10).await.unwrap().0, 0);

    let facets = db::facets(&pool, alice.id, &all).await.unwrap();
    let counts = |f: &[db::Facet]| f.iter().map(|x| (x.value.clone(), x.count)).collect::<Vec<_>>();
    assert_eq!(counts(&facets.shelves), [(String::new(), 1), ("Le Guin".to_string(), 1)]);
    assert_eq!(counts(&facets.formats), [("epub".to_string(), 2)]);
    assert_eq!(counts(&facets.statuses), [("reading".to_string(), 1), ("unread".to_string(), 1)]);
    assert_eq!((facets.authors.len(), facets.authors[0].label.as_str(), facets.authors[0].count), (1, "Ursula K. Le Guin", 2));

    assert_eq!(db::get_book(&pool, alice.id, wizard.id).await.unwrap().unwrap().title, "A Wizard of Earthsea");
    assert!(works::versions(&pool, alice.id, wizard.id).await.unwrap().is_empty());
    let authors = db::list_authors(&pool).await.unwrap();
    assert_eq!((authors.len(), authors[0].name.as_str(), authors[0].books), (1, "Ursula K. Le Guin", 2));
    assert_eq!(db::book_index(&pool).await.unwrap().len(), 2);
    let p = db::get_progress(&pool, alice.id, wizard.id).await.unwrap().unwrap();
    assert_eq!((p.cfi.as_deref(), p.fraction, p.spine_index, p.source.as_str(), p.updated_at), (Some("epubcfi(/6/4!/4/2/1:0)"), 0.42, Some(1), "web", T + 40));

    // and it takes new rows
    let done = db::Progress { fraction: 1.0, updated_at: T + 300, ..p };
    db::put_progress(&pool, alice.id, books[0].id, &done).await.unwrap();
    let finished = db::Filter { statuses: vec!["finished".into()], ..Default::default() };
    assert_eq!(db::list_books(&pool, alice.id, &finished, db::Sort::Title, 0, 10).await.unwrap().1[0].id, books[0].id);
    assert!(db::create_user(&pool, "carol", "h", false, T + 301).await.unwrap().is_some());

    pool.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}

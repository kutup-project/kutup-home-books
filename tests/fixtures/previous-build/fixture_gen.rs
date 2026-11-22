//! Writes the database that `tests/fixtures/previous-build/books.sqlite3` is a copy of.
//! Not part of the build: it was added to a checkout of the revision before the sqlx 0.9
//! upgrade, afcc867c158764f5197c91cb4d14084b5d1141b5 (as `#[cfg(test)] mod fixture_gen;`
//! in main.rs), and run once in a container with
//! `FIXTURE_DB=/path/books.sqlite3 cargo test --locked fixture_gen`.
use crate::{auth, db, epub, scan};

#[tokio::test]
async fn write_fixture() {
    let path = std::path::PathBuf::from(std::env::var("FIXTURE_DB").expect("FIXTURE_DB"));
    let dir = path.parent().unwrap().join("books-fixture-library");
    let _ = std::fs::remove_dir_all(&dir);
    let mut cfg = crate::config::parse(r#"allowed_origins = ["https://b.example"]"#).unwrap();
    cfg.library_dir = dir.join("lib");
    cfg.data_dir = dir.join("data");
    std::fs::create_dir_all(cfg.library_dir.join("Le Guin")).unwrap();
    std::fs::write(cfg.library_dir.join("Le Guin/wizard.epub"), epub::tests::sample_epub("A Wizard of Earthsea", "Ursula K. Le Guin")).unwrap();
    std::fs::write(cfg.library_dir.join("tombs.epub"), epub::tests::sample_epub("The Tombs of Atuan", "Ursula K. Le Guin")).unwrap();

    let pool = db::open(&path).await.unwrap();
    let t = 1_795_000_000;
    let hash = auth::hash_password("correct horse battery staple").unwrap();
    let alice = db::create_user(&pool, "alice", &hash, true, t).await.unwrap().unwrap();
    db::create_user(&pool, "bob", &hash, false, t + 1).await.unwrap().unwrap();
    db::touch_login(&pool, alice, t + 5).await.unwrap();
    db::create_session(&pool, &auth::hash_token("fixture-session-token"), alice, t + 5, 4_000_000_000, None).await.unwrap();
    db::create_session(
        &pool,
        &auth::hash_token("fixture-kutup-session-token"),
        alice,
        t + 6,
        4_000_000_000,
        Some(db::KutupSession { absolute_expires_at: 3_900_000_000, id_token: "fixture.id.token" }),
    )
    .await
    .unwrap();
    let app = "fixture-app-password";
    db::create_app_password(&pool, alice, "KOReader", &auth::hash_token(app), &auth::md5_hex(app), &auth::md5_hex("alt"), "…word", t + 7).await.unwrap();

    let report = scan::scan(&cfg, &pool).await.unwrap();
    assert_eq!((report.added, report.errors.len()), (2, 0));
    let (_, books) = db::list_books(&pool, alice, &db::Filter::default(), db::Sort::Title, 0, 10).await.unwrap();
    let wizard = books.iter().find(|b| b.title == "A Wizard of Earthsea").unwrap().id;
    let p = db::Progress { cfi: Some("epubcfi(/6/4!/4/2/1:0)".into()), fraction: 0.42, spine_index: Some(1), source: "web".into(), device: None, updated_at: t + 40 };
    db::put_progress(&pool, alice, wizard, &p).await.unwrap();
    // one file, no -wal beside it
    sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)").execute(&pool).await.unwrap();
    pool.close().await;
}

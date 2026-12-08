//! kutup-home-books: a self-hosted book library and reader.
//!
//! - library: plain folders (EPUB, PDF, CBZ) scanned into SQLite
//! - /api/*: JSON API for the static web UI in `web/` (library + foliate-js reader)
//! - /opds/*: OPDS 1.2 catalog (HTTP Basic + app password)
//! - /kosync/*: KOReader progress sync (app password)
//!
//! Usage:
//!   kutup-home-books [CONFIG]                               run (default /etc/kutup-home-books/config.toml)
//!   kutup-home-books create-user USERNAME [--admin] [CONFIG]  create a user (prompts for the passphrase)
//!   kutup-home-books reset-password USERNAME [CONFIG]       new passphrase, signed out everywhere
//!   kutup-home-books export-metadata [CONFIG] > books.tsv  metadata inside every EPUB/PDF, as a manifest
//!   kutup-home-books apply-metadata MANIFEST.tsv [--dry-run] [--backup DIR] [CONFIG]
//!       write a (corrected) manifest into the book files — see `meta_cli`
//!   kutup-home-books link-versions PATH OTHER_PATH [CONFIG]   PATH is another version of OTHER_PATH's book
//!       (paths relative to library_dir; another title/language than the automatic match — see `works`)
//!   kutup-home-books link-oidc USERNAME SUBJECT [CONFIG]    link a user to a Kutup account (its `sub`)
//!   kutup-home-books unlink-oidc USERNAME [CONFIG]          remove that link; ends the user's Kutup sessions
//!   kutup-home-books --help | --version

mod api;
mod auth;
#[cfg(test)]
mod compat_tests;
mod config;
mod db;
mod epub;
mod error;
mod files;
mod kosync;
mod epub_write;
mod meta_cli;
mod meta_write;
mod works;
mod xml;
mod pdf_meta;
mod opds;
mod scan;
mod slugs;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, bail};
use sqlx::SqlitePool;
use tokio::net::TcpListener;
use tokio::signal::unix::{SignalKind, signal};
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or_default()
}

const USAGE: &str = "usage: kutup-home-books [CONFIG]
       kutup-home-books create-user USERNAME [--admin] [CONFIG]
       kutup-home-books reset-password USERNAME [CONFIG]
       kutup-home-books export-metadata [CONFIG]
       kutup-home-books apply-metadata MANIFEST.tsv [--dry-run] [--backup DIR] [CONFIG]
       kutup-home-books link-versions PATH OTHER_PATH [CONFIG]
       kutup-home-books link-oidc USERNAME SUBJECT [CONFIG]
       kutup-home-books unlink-oidc USERNAME [CONFIG]
       kutup-home-books --help | --version";

fn config_path(arg: Option<String>) -> PathBuf {
    arg.map(PathBuf::from)
        .or_else(|| std::env::var_os("KUTUP_HOME_BOOKS_CONFIG").map(PathBuf::from))
        .unwrap_or_else(|| "/etc/kutup-home-books/config.toml".into())
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let rt = || tokio::runtime::Builder::new_multi_thread().enable_all().build();
    match args.first().map(String::as_str) {
        Some("-h" | "--help") => {
            println!("{USAGE}");
            Ok(())
        }
        Some("-V" | "--version") => {
            println!("kutup-home-books {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some("link-versions") => {
            let (Some(a), Some(b)) = (args.get(1).cloned(), args.get(2).cloned()) else { bail!("{USAGE}") };
            let path = config_path(args.get(3).cloned());
            rt()?.block_on(link_versions(a, b, path))
        }
        Some("link-oidc") => {
            let (Some(user), Some(sub)) = (args.get(1).cloned(), args.get(2).cloned()) else { bail!("{USAGE}") };
            rt()?.block_on(oidc_link_command(user, Some(sub), config_path(args.get(3).cloned())))
        }
        Some("unlink-oidc") => {
            let Some(user) = args.get(1).cloned() else { bail!("{USAGE}") };
            rt()?.block_on(oidc_link_command(user, None, config_path(args.get(2).cloned())))
        }
        Some("export-metadata") => meta_cli::export(&config_path(args.get(1).cloned())),
        Some("apply-metadata") => {
            let Some(manifest) = args.get(1).cloned() else { bail!("{USAGE}") };
            let mut opts = meta_cli::ApplyOptions::default();
            let mut config = None;
            let mut rest = args.iter().skip(2);
            while let Some(a) = rest.next() {
                match a.as_str() {
                    "--dry-run" => opts.dry_run = true,
                    "--backup" => opts.backup = Some(rest.next().context("--backup needs a folder")?.into()),
                    other if other.starts_with("--") => bail!("{USAGE}"),
                    other => config = Some(other.to_string()),
                }
            }
            meta_cli::apply(manifest.as_ref(), &opts, &config_path(config))
        }
        Some(cmd @ ("create-user" | "reset-password")) => {
            let Some(username) = args.get(1).cloned() else { bail!("{USAGE}") };
            let rest: Vec<&String> = args.iter().skip(2).collect();
            let admin = rest.iter().any(|a| *a == "--admin");
            let path = config_path(rest.iter().find(|a| !a.starts_with("--")).map(|s| s.to_string()));
            let password = prompt_new_password()?;
            rt()?.block_on(user_command(cmd == "create-user", admin, username, password, path))
        }
        _ => rt()?.block_on(serve(config_path(args.first().cloned()))),
    }
}

fn prompt_new_password() -> anyhow::Result<String> {
    let p1 = rpassword::prompt_password("Passphrase: ")?;
    if let Err(e) = auth::check_new_password(&p1) {
        bail!("{e:?}");
    }
    let p2 = rpassword::prompt_password("Again: ")?;
    if p1 != p2 {
        bail!("passphrases do not match");
    }
    Ok(p1)
}

async fn user_command(create: bool, admin: bool, username: String, password: String, path: PathBuf) -> anyhow::Result<()> {
    let cfg = config::load(&path)?;
    if auth::check_username(&username).is_err() {
        bail!("username: 1-32 characters, letters, digits, '.', '_' or '-'");
    }
    let pool = db::open(&cfg.db_path()).await?;
    let hash = auth::hash_password(&password)?;
    if create {
        db::create_user(&pool, &username, &hash, admin, now())
            .await?
            .with_context(|| format!("user {username:?} already exists"))?;
        println!("user {username:?} created{}", if admin { " (admin)" } else { "" });
    } else {
        let user = db::user_auth(&pool, &username).await?.with_context(|| format!("no user {username:?}"))?;
        db::set_password(&pool, user.id, &hash).await?;
        db::delete_user_sessions(&pool, user.id, None).await?;
        println!("passphrase of {username:?} reset; signed out everywhere");
    }
    pool.close().await;
    Ok(())
}

/// `link-oidc` / `unlink-oidc`: an admin (whoever may run this as the service user) links a local
/// user to a Kutup account by its subject, or removes the link.
async fn oidc_link_command(username: String, sub: Option<String>, config: PathBuf) -> anyhow::Result<()> {
    let cfg = config::load(&config)?;
    let pool = db::open(&cfg.db_path()).await?;
    let id = db::user_id_by_name(&pool, &username).await?.with_context(|| format!("no user {username:?}"))?;
    match sub.as_deref().map(str::trim) {
        Some("") => bail!("the subject is empty"),
        Some(sub) => {
            if let Err(why) = db::link_oidc(&pool, id, sub).await? {
                bail!("{}", why.message());
            }
            println!("user {username:?} linked to Kutup account {sub:?}");
        }
        None => {
            if !db::unlink_oidc(&pool, id).await? {
                bail!("user {username:?} is not linked");
            }
            println!("user {username:?} is no longer linked to a Kutup account; its Kutup sessions are ended");
        }
    }
    pool.close().await;
    Ok(())
}

/// `link-versions`: the book at `a` is another version of the book at `b`.
async fn link_versions(a: String, b: String, config: std::path::PathBuf) -> anyhow::Result<()> {
    let cfg = config::load(&config)?;
    let pool = db::open(&cfg.db_path()).await?;
    let id = |p: String| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, i64>("SELECT id FROM books WHERE path = ? AND missing = 0")
                .bind(&p)
                .fetch_optional(&pool)
                .await?
                .with_context(|| format!("no book at {p}"))
        }
    };
    let (ia, ib) = (id(a.clone()).await?, id(b.clone()).await?);
    works::link(&pool, ia, ib).await?;
    let n = works::versions(&pool, 0, ib).await?.len() + 1;
    println!("linked: {a} ↔ {b} ({n} versions)");
    pool.close().await;
    Ok(())
}

/// One consistent copy of the database per day into the library folder (`VACUUM INTO`).
async fn backup_db(cfg: &config::Config, pool: &SqlitePool) -> anyhow::Result<()> {
    if cfg.db_backups_keep == 0 {
        return Ok(());
    }
    let dir = cfg.backup_dir();
    tokio::fs::create_dir_all(&dir).await?;
    let day = chrono::DateTime::from_timestamp(now(), 0).unwrap_or_default().format("%Y-%m-%d").to_string();
    let target = dir.join(format!("kutup-home-books-{day}.db"));
    if tokio::fs::try_exists(&target).await.unwrap_or(false) {
        return Ok(());
    }
    let tmp = dir.join(format!(".kutup-home-books-{day}.db.partial"));
    let _ = tokio::fs::remove_file(&tmp).await;
    sqlx::query("VACUUM INTO ?").bind(tmp.to_string_lossy().to_string()).execute(pool).await?;
    tokio::fs::rename(&tmp, &target).await?;
    let mut old: Vec<PathBuf> = std::fs::read_dir(&dir)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("kutup-home-books-")))
        .collect();
    old.sort();
    let keep = cfg.db_backups_keep as usize;
    if old.len() > keep {
        for p in &old[..old.len() - keep] {
            let _ = tokio::fs::remove_file(p).await;
        }
    }
    info!(file = %target.display(), "database backup written");
    Ok(())
}

async fn serve(path: PathBuf) -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("kutup_home_books=info,tower_http=warn")))
        .init();

    let cfg = Arc::new(config::load(&path)?);
    let pool = db::open(&cfg.db_path()).await.with_context(|| format!("opening database {}", cfg.db_path().display()))?;
    if db::user_count(&pool).await? == 0 {
        warn!("no users yet: create one with `kutup-home-books create-user USERNAME --admin`");
    }

    let scanner = Arc::new(scan::Scanner::default());
    scan::spawn(cfg.clone(), pool.clone(), scanner.clone());

    // hourly: expired sessions; daily database copy
    let (hk_cfg, hk_pool) = (cfg.clone(), pool.clone());
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(3600));
        loop {
            tick.tick().await;
            let _ = db::prune_sessions(&hk_pool, now()).await;
            if let Err(e) = backup_db(&hk_cfg, &hk_pool).await {
                warn!("database backup failed: {e:#}");
            }
        }
    });

    let oidc = match &cfg.oidc {
        Some(o) => Some(Arc::new(kutup_home_oidc_client::Oidc::new(o.clone(), &cfg.base_url()).context("[oidc]")?)),
        None => None,
    };
    let state = api::AppState { cfg: cfg.clone(), pool: pool.clone(), limiter: Arc::default(), scanner, oidc };
    let listener = TcpListener::bind(cfg.listen).await.with_context(|| format!("binding {}", cfg.listen))?;
    info!(listen = %cfg.listen, library = %cfg.library_dir.display(), config = %path.display(), "kutup-home-books running");
    axum::serve(listener, api::router(state)).with_graceful_shutdown(shutdown()).await?;
    pool.close().await;
    info!("stopped");
    Ok(())
}

async fn shutdown() {
    let mut term = signal(SignalKind::terminate()).expect("install SIGTERM handler");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = term.recv() => {}
    }
}

//! Library scanner: walks `library_dir`, keeps the `books` table in step with the files.
//!
//! - unchanged files (same size + mtime) are skipped
//! - a new path whose content (sha256) matches a vanished book is a move: same row, progress kept
//! - vanished files are marked missing (hidden; progress kept)

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Instant, UNIX_EPOCH};

use anyhow::Context;
use serde::Serialize;
use sqlx::SqlitePool;
use tokio::sync::{Mutex, Notify};
use tracing::{info, warn};

use crate::config::Config;
use crate::db::{self, BookWrite};
use crate::{epub, now};

pub const FORMATS: [&str; 3] = ["epub", "pdf", "cbz"];
/// Bump when metadata/cover extraction improves: every book is then read again once.
pub const PARSER_VERSION: &str = "5";

#[derive(Debug, Clone, Default, Serialize)]
pub struct Report {
    pub added: usize,
    pub updated: usize,
    pub moved: usize,
    pub missing: usize,
    pub errors: Vec<String>,
    pub duration_ms: u64,
    pub finished_at: i64,
}

#[derive(Default)]
pub struct Scanner {
    pub running: AtomicBool,
    pub last: Mutex<Option<Report>>,
    pub wake: Notify,
}

pub(crate) struct Found {
    pub rel: String,
    pub abs: PathBuf,
    pub format: String,
    size: i64,
    mtime: i64,
}

pub(crate) fn walk(root: &Path) -> Vec<Found> {
    let mut out = Vec::new();
    let it = walkdir::WalkDir::new(root)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| e.depth() == 0 || !e.file_name().to_string_lossy().starts_with('.'));
    for e in it.flatten() {
        if !e.file_type().is_file() {
            continue;
        }
        let ext = e.path().extension().map(|x| x.to_string_lossy().to_lowercase()).unwrap_or_default();
        if !FORMATS.contains(&ext.as_str()) {
            continue;
        }
        let Ok(md) = e.metadata() else { continue };
        let Ok(rel) = e.path().strip_prefix(root) else { continue };
        let mtime = md.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs() as i64);
        out.push(Found {
            rel: rel.to_string_lossy().replace('\\', "/"),
            abs: e.path().to_path_buf(),
            format: ext,
            size: md.len() as i64,
            mtime,
        });
    }
    out
}

/// Everything we learn from one file (runs on a blocking thread).
fn inspect(f: &Found) -> anyhow::Result<(BookWrite, Option<(Vec<u8>, Vec<u8>)>)> {
    let sha256 = epub::sha256_file(&f.abs).context("reading file")?;
    let kosync_md5 = epub::partial_md5(&f.abs)?;
    let mut b = BookWrite {
        path: f.rel.clone(),
        format: f.format.clone(),
        size: f.size,
        mtime: f.mtime,
        sha256,
        kosync_md5,
        ..Default::default()
    };
    let mut raw_cover = None;
    let fallback_title = epub::title_from_path(&f.abs);
    match f.format.as_str() {
        "epub" => {
            let p = epub::parse(&f.abs).context("parsing EPUB")?;
            let m = p.meta;
            b.title = m.title.unwrap_or(fallback_title);
            b.authors = m
                .authors
                .iter()
                .enumerate()
                .map(|(i, a)| (a.clone(), m.author_sort.get(i).cloned().flatten().unwrap_or_else(|| epub::sort_name(a))))
                .collect();
            b.language = m.language;
            b.publisher = m.publisher;
            b.description = m.description;
            b.published = m.published;
            b.identifier = m.identifier;
            b.series = m.series;
            b.series_index = m.series_index;
            b.subjects = m.subjects;
            b.spine_count = m.spine_count;
            raw_cover = p.cover;
        }
        "cbz" => {
            b.title = fallback_title;
            raw_cover = first_image_in_zip(&f.abs).ok().flatten();
        }
        "pdf" => {
            let m = crate::pdf_meta::read(&f.abs);
            b.title = m.title.unwrap_or(fallback_title);
            b.authors = m.authors.iter().map(|a| (a.clone(), epub::sort_name(a))).collect();
            b.language = m.language;
            b.published = m.published;
            b.series = m.series;
            b.series_index = m.series_index;
            raw_cover = pdf_first_page(&f.abs);
        }
        _ => b.title = fallback_title,
    }
    b.sort_title = epub::sort_title(&b.title);
    let covers = match raw_cover {
        Some(img) => match epub::render_covers(&img) {
            Ok(c) => Some(c),
            Err(e) => {
                warn!(path = %f.rel, "cover not usable: {e:#}");
                None
            }
        },
        None => None,
    };
    b.has_cover = covers.is_some();
    Ok((b, covers))
}

/// The first page rendered as a JPEG (poppler `pdftoppm`), for the cover.
fn pdf_first_page(path: &Path) -> Option<Vec<u8>> {
    let out = std::process::Command::new("timeout")
        .args(["30", "pdftoppm", "-f", "1", "-l", "1", "-singlefile", "-jpeg", "-jpegopt", "quality=85", "-scale-to", "900"])
        .arg(path) // no output root: the image goes to stdout
        .output()
        .ok()?;
    (out.status.success() && out.stdout.len() > 100).then_some(out.stdout)
}

fn first_image_in_zip(path: &Path) -> anyhow::Result<Option<Vec<u8>>> {
    use std::io::Read;
    let mut z = zip::ZipArchive::new(std::io::BufReader::new(std::fs::File::open(path)?))?;
    let mut names: Vec<String> = z
        .file_names()
        .flatten() // a name that cannot be decoded is not a page we can pick
        .filter(|n| {
            let l = n.to_lowercase();
            !l.contains("__macosx") && [".jpg", ".jpeg", ".png", ".webp", ".gif"].iter().any(|x| l.ends_with(x))
        })
        .map(|n| n.into_owned())
        .collect();
    names.sort();
    let Some(first) = names.first() else { return Ok(None) };
    let f = z.by_name(first)?;
    let mut buf = Vec::new();
    f.take(32 * 1024 * 1024).read_to_end(&mut buf)?;
    Ok(Some(buf))
}

pub fn new_uuid() -> String {
    use rand_core::{OsRng, RngCore};
    let mut b = [0u8; 16];
    OsRng.fill_bytes(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

async fn save_covers(cfg: &Config, id: i64, covers: Option<(Vec<u8>, Vec<u8>)>) -> anyhow::Result<()> {
    let (c, t) = (cfg.covers_dir().join(format!("{id}.jpg")), cfg.thumbs_dir().join(format!("{id}.jpg")));
    match covers {
        Some((cover, thumb)) => {
            tokio::fs::write(&c, cover).await?;
            tokio::fs::write(&t, thumb).await?;
        }
        None => {
            let _ = tokio::fs::remove_file(&c).await;
            let _ = tokio::fs::remove_file(&t).await;
        }
    }
    Ok(())
}

/// Reads one book's file again (after its metadata was written) and updates its row and covers.
pub async fn rescan_book(cfg: &Config, pool: &SqlitePool, id: i64, rel: &str) -> anyhow::Result<()> {
    let abs = cfg.library_dir.join(rel);
    let md = tokio::fs::metadata(&abs).await?;
    let ext = abs.extension().map(|x| x.to_string_lossy().to_lowercase()).unwrap_or_default();
    let mtime = md.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs() as i64);
    let f = Found { rel: rel.to_string(), abs, format: ext, size: md.len() as i64, mtime };
    let (book, covers) = tokio::task::spawn_blocking(move || inspect(&f)).await??;
    db::write_book(pool, Some(id), "", &book, now()).await?;
    save_covers(cfg, id, covers).await
}

pub async fn scan(cfg: &Config, pool: &SqlitePool) -> anyhow::Result<Report> {
    let started = Instant::now();
    tokio::fs::create_dir_all(cfg.covers_dir()).await?;
    tokio::fs::create_dir_all(cfg.thumbs_dir()).await?;
    let root = cfg.library_dir.clone();
    if !tokio::fs::try_exists(&root).await.unwrap_or(false) {
        anyhow::bail!("library_dir {} does not exist", root.display());
    }
    let found = tokio::task::spawn_blocking(move || walk(&root)).await?;
    let index = db::book_index(pool).await?;
    let by_path: HashMap<&str, &db::IndexRow> = index.iter().filter(|r| !r.missing).map(|r| (r.path.as_str(), r)).collect();
    let on_disk: HashSet<&str> = found.iter().map(|f| f.rel.as_str()).collect();
    // rows that may be the source of a move: vanished from disk or already missing
    let mut movable: HashMap<String, i64> = index
        .iter()
        .filter(|r| r.missing || !on_disk.contains(r.path.as_str()))
        .map(|r| (r.sha256.clone(), r.id))
        .collect();
    let mut rep = Report::default();
    let mut moved_ids = HashSet::new();
    let reparse = db::get_meta(pool, "parser_version").await?.as_deref() != Some(PARSER_VERSION);

    for f in &found {
        let existing = by_path.get(f.rel.as_str()).copied();
        if !reparse && existing.is_some_and(|r| r.size == f.size && r.mtime == f.mtime) {
            continue;
        }
        let ff = Found { rel: f.rel.clone(), abs: f.abs.clone(), format: f.format.clone(), size: f.size, mtime: f.mtime };
        let inspected = tokio::task::spawn_blocking(move || inspect(&ff)).await?;
        let (book, covers) = match inspected {
            Ok(x) => x,
            Err(e) => {
                warn!(path = %f.rel, "skipped: {e:#}");
                rep.errors.push(format!("{}: {e:#}", f.rel));
                continue;
            }
        };
        let now = now();
        if let Some(r) = existing {
            db::write_book(pool, Some(r.id), "", &book, now).await?;
            save_covers(cfg, r.id, covers).await?;
            rep.updated += 1;
        } else if let Some(id) = movable.remove(&book.sha256) {
            db::move_book(pool, id, &book.path, book.mtime, now).await?;
            moved_ids.insert(id);
            rep.moved += 1;
        } else {
            let id = db::write_book(pool, None, &new_uuid(), &book, now).await?;
            save_covers(cfg, id, covers).await?;
            rep.added += 1;
        }
    }

    for r in index.iter().filter(|r| !r.missing && !on_disk.contains(r.path.as_str()) && !moved_ids.contains(&r.id)) {
        db::set_missing(pool, r.id, now()).await?;
        rep.missing += 1;
    }
    if reparse {
        db::set_meta(pool, "parser_version", PARSER_VERSION).await?;
    }
    rep.duration_ms = started.elapsed().as_millis() as u64;
    rep.finished_at = now();
    Ok(rep)
}

/// Background loop: scans at start, every `scan_interval_secs`, and when woken.
pub fn spawn(cfg: Arc<Config>, pool: SqlitePool, scanner: Arc<Scanner>) {
    tokio::spawn(async move {
        loop {
            scanner.running.store(true, Ordering::SeqCst);
            match scan(&cfg, &pool).await {
                Ok(rep) => {
                    if rep.added + rep.updated + rep.moved + rep.missing > 0 || !rep.errors.is_empty() {
                        info!(
                            added = rep.added,
                            updated = rep.updated,
                            moved = rep.moved,
                            missing = rep.missing,
                            errors = rep.errors.len(),
                            ms = rep.duration_ms,
                            "library scanned"
                        );
                    }
                    *scanner.last.lock().await = Some(rep);
                }
                Err(e) => {
                    warn!("library scan failed: {e:#}");
                    *scanner.last.lock().await =
                        Some(Report { errors: vec![format!("{e:#}")], finished_at: now(), ..Default::default() });
                }
            }
            scanner.running.store(false, Ordering::SeqCst);
            let _ = tokio::time::timeout(std::time::Duration::from_secs(cfg.scan_interval_secs), scanner.wake.notified()).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(dir: &Path) -> Config {
        let mut c = crate::config::parse(r#"allowed_origins = ["https://b.example"]"#).unwrap();
        c.library_dir = dir.join("lib");
        c.data_dir = dir.join("data");
        c
    }

    #[tokio::test]
    async fn add_move_update_missing() {
        let dir = std::env::temp_dir().join(format!("kb-scan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let c = cfg(&dir);
        std::fs::create_dir_all(c.library_dir.join("Le Guin")).unwrap();
        std::fs::create_dir_all(c.library_dir.join(".kutup-home-books")).unwrap();
        let pool = db::test_pool().await;
        let uid = db::create_user(&pool, "alice", "h", true, 1).await.unwrap().unwrap();

        let a = c.library_dir.join("Le Guin/wizard.epub");
        std::fs::write(&a, epub::tests::sample_epub("A Wizard of Earthsea", "Ursula K. Le Guin")).unwrap();
        std::fs::write(c.library_dir.join("notes.txt"), "x").unwrap();
        std::fs::write(c.library_dir.join(".kutup-home-books/hidden.epub"), "x").unwrap();
        std::fs::write(c.library_dir.join("broken.epub"), "not a zip").unwrap();

        let r = scan(&c, &pool).await.unwrap();
        assert_eq!((r.added, r.errors.len()), (1, 1));
        let (_, books) = db::list_books(&pool, uid, &db::Filter::default(), db::Sort::Recent, 0, 10).await.unwrap();
        let id = books[0].id;
        assert_eq!(books[0].title, "A Wizard of Earthsea");
        assert!(books[0].has_cover && c.thumbs_dir().join(format!("{id}.jpg")).exists());

        // nothing changed
        let r = scan(&c, &pool).await.unwrap();
        assert_eq!(r.added + r.updated + r.moved + r.missing, 0);

        // move keeps the row (and so the progress)
        let p = db::Progress { cfi: None, fraction: 0.4, spine_index: None, source: "web".into(), device: None, updated_at: 1 };
        db::put_progress(&pool, uid, id, &p).await.unwrap();
        let b = c.library_dir.join("wizard-moved.epub");
        std::fs::rename(&a, &b).unwrap();
        let r = scan(&c, &pool).await.unwrap();
        assert_eq!((r.moved, r.missing), (1, 0));
        let book = db::get_book(&pool, uid, id).await.unwrap().unwrap();
        assert_eq!((book.path.as_str(), book.fraction), ("wizard-moved.epub", Some(0.4)));

        // delete → missing, and it comes back as the same book
        std::fs::rename(&b, dir.join("away.epub")).unwrap();
        assert_eq!(scan(&c, &pool).await.unwrap().missing, 1);
        assert!(db::get_book(&pool, uid, id).await.unwrap().is_none());
        std::fs::rename(dir.join("away.epub"), &b).unwrap();
        assert_eq!(scan(&c, &pool).await.unwrap().moved, 1);
        assert!(db::get_book(&pool, uid, id).await.unwrap().is_some());

        // changed content in place → update
        std::fs::write(&b, epub::tests::sample_epub("A Wizard of Earthsea (2nd)", "Ursula K. Le Guin")).unwrap();
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
        std::fs::File::options().write(true).open(&b).unwrap().set_modified(later).unwrap();
        assert_eq!(scan(&c, &pool).await.unwrap().updated, 1);
        assert_eq!(db::get_book(&pool, uid, id).await.unwrap().unwrap().title, "A Wizard of Earthsea (2nd)");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn uuid_shape() {
        let u = new_uuid();
        assert_eq!(u.len(), 36);
        assert_eq!(&u[14..15], "4");
    }
}

#[cfg(test)]
mod pdf_tests {
    use super::*;

    /// A one-page PDF made with poppler's own tools is not at hand; build a minimal valid PDF.
    fn tiny_pdf(title: &str) -> Vec<u8> {
        let objs = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /Contents 4 0 R >>".to_string(),
            {
                let content = "0 0 1 rg 20 20 160 260 re f";
                format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len())
            },
            format!("<< /Title ({title}) /Author (Ada Lovelace) >>"),
        ];
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut offs = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offs.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
        }
        let xref = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
        for o in offs {
            out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R /Info 5 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
        out
    }

    #[test]
    fn pdf_cover_and_info() {
        if std::process::Command::new("pdftoppm").arg("-v").output().is_err() {
            return; // poppler not installed here
        }
        let dir = std::env::temp_dir().join(format!("kb-pdf-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.pdf");
        std::fs::write(&p, tiny_pdf("Notes on the Engine")).unwrap();
        let info = crate::pdf_meta::read(&p);
        assert_eq!(info.title.as_deref(), Some("Notes on the Engine"));
        assert_eq!(info.authors, vec!["Ada Lovelace".to_string()]);
        let jpg = pdf_first_page(&p).expect("rendered");
        assert!(jpg.starts_with(&[0xff, 0xd8]));
        std::fs::write(&p, tiny_pdf("Microsoft Word - draft.doc")).unwrap();
        assert!(crate::pdf_meta::read(&p).title.is_none(), "generator junk is ignored");
        std::fs::remove_dir_all(&dir).ok();
    }
}

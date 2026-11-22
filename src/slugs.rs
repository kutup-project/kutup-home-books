//! Readable book addresses: `/books/vakif-ve-imparatorluk` instead of `/books/469`.
//!
//! A slug is the title in lower-case ASCII ("Vakıf ve İmparatorluk" → "vakif-ve-imparatorluk").
//! When another book already has it, the suffix says what differs — the format
//! (`…-pdf`), the year (`robotics-2019`) or the author (`…-duane-knudson`) — and only when
//! nothing does, a number (`…-2`). Only books in the library hold slugs: a book that went missing
//! gives its slug up to the next book that needs it. Every slug a book had stays in `book_slugs`,
//! so old links redirect; old numeric links (`/books/469`) resolve too.

use sqlx::{SqliteConnection, SqlitePool};

const MAX: usize = 80;

/// "Vakıf ve İmparatorluk" → "vakif-ve-imparatorluk" (any script transliterated to ASCII).
pub fn slugify(s: &str) -> String {
    let ascii = deunicode::deunicode(s).to_lowercase();
    let mut out = String::new();
    for c in ascii.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if c == '\'' {
            continue; // "Vakıf'ın" → "vakifin"
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let mut out = out.trim_end_matches('-').to_string();
    if out.len() > MAX {
        // cut at a word boundary
        let cut = out[..MAX].rfind('-').unwrap_or(MAX);
        out.truncate(cut);
    }
    out
}

struct Facts {
    title: String,
    format: String,
    year: Option<String>,
    author: Option<String>,
}

async fn facts(conn: &mut SqliteConnection, id: i64) -> sqlx::Result<Option<Facts>> {
    let row: Option<(String, String, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT b.title, b.format, b.published,
            (SELECT a.name FROM book_authors ba JOIN authors a ON a.id = ba.author_id WHERE ba.book_id = b.id ORDER BY ba.pos LIMIT 1)
         FROM books b WHERE b.id = ?",
    )
    .bind(id)
    .fetch_optional(&mut *conn)
    .await?;
    Ok(row.map(|(title, format, published, author)| Facts {
        title,
        format,
        year: published.filter(|p| p.len() >= 4 && p[..4].chars().all(|c| c.is_ascii_digit())).map(|p| p[..4].to_string()),
        author,
    }))
}

impl Facts {
    fn base(&self) -> String {
        let b = slugify(&self.title);
        if b.is_empty() { "book".into() } else { b }
    }
    /// Suffixes this book could carry, in the order they are tried when nothing points elsewhere.
    fn suffixes(&self) -> Vec<String> {
        let f = slugify(&self.format);
        let a = self.author.as_deref().map(slugify).filter(|a| !a.is_empty());
        let mut s = vec![f.clone()];
        s.extend(self.year.clone());
        s.extend(a.clone());
        if let Some(a) = &a {
            s.push(format!("{a}-{f}"));
            if let Some(y) = &self.year {
                s.push(format!("{a}-{y}"));
                s.push(format!("{a}-{y}-{f}"));
            }
        }
        s
    }
}

/// Is `slug` free for book `id`? Not if another book in the library has it now or had it before
/// (its old links keep working); books that went missing don't count.
async fn free(conn: &mut SqliteConnection, slug: &str, id: i64) -> sqlx::Result<bool> {
    let n: i64 = sqlx::query_scalar(
        "SELECT (SELECT COUNT(*) FROM books WHERE slug = ?1 AND id != ?2 AND missing = 0)
              + (SELECT COUNT(*) FROM book_slugs s JOIN books b ON b.id = s.book_id WHERE s.slug = ?1 AND s.book_id != ?2 AND b.missing = 0)",
    )
    .bind(slug)
    .bind(id)
    .fetch_one(&mut *conn)
    .await?;
    Ok(n == 0)
}

/// Gives book `id` the best free slug for its title (the same one again while nothing changed);
/// returns it.
pub async fn assign(conn: &mut SqliteConnection, id: i64) -> sqlx::Result<String> {
    let Some(me) = facts(conn, id).await? else { return Ok(String::new()) };
    let current: Option<String> = sqlx::query_scalar("SELECT slug FROM books WHERE id = ?").bind(id).fetch_one(&mut *conn).await?;
    let base = me.base();
    let mut candidates = vec![base.clone()];
    // first the suffix that tells this book apart from the one holding the plain title
    let holder: Option<i64> = sqlx::query_scalar("SELECT id FROM books WHERE slug = ? AND id != ? AND missing = 0").bind(&base).bind(id).fetch_optional(&mut *conn).await?;
    if let Some(h) = holder
        && let Some(other) = facts(conn, h).await?
    {
        if other.format != me.format {
            candidates.push(format!("{base}-{}", slugify(&me.format)));
        }
        if let Some(y) = &me.year
            && other.year.as_ref() != Some(y)
        {
            candidates.push(format!("{base}-{y}"));
        }
        if let Some(a) = me.author.as_deref().map(slugify).filter(|a| !a.is_empty())
            && other.author.as_deref().map(slugify).as_ref() != Some(&a)
        {
            candidates.push(format!("{base}-{a}"));
        }
    }
    if holder.is_none() {
        // the plain title was an old slug of another book: any suffix of this one will do
        candidates.extend(me.suffixes().into_iter().map(|s| format!("{base}-{s}")));
    }
    // a suffix both books share would mislead ("-epub" on two EPUBs): then only a number
    let mut chosen = None;
    for c in candidates {
        if free(conn, &c, id).await? {
            chosen = Some(c);
            break;
        }
    }
    let chosen = match chosen {
        Some(c) => c,
        None => {
            let mut n = 2;
            loop {
                let c = format!("{base}-{n}");
                if free(conn, &c, id).await? {
                    break c;
                }
                n += 1;
            }
        }
    };
    if current.as_deref() == Some(chosen.as_str()) {
        return Ok(chosen);
    }
    if let Some(old) = &current {
        sqlx::query("INSERT INTO book_slugs (slug, book_id) VALUES (?, ?) ON CONFLICT(slug) DO UPDATE SET book_id = excluded.book_id")
            .bind(old)
            .bind(id)
            .execute(&mut *conn)
            .await?;
    }
    // a missing book (or its old links) gives the slug up
    sqlx::query("UPDATE books SET slug = NULL WHERE slug = ? AND id != ?").bind(&chosen).bind(id).execute(&mut *conn).await?;
    sqlx::query("DELETE FROM book_slugs WHERE slug = ?").bind(&chosen).execute(&mut *conn).await?;
    sqlx::query("UPDATE books SET slug = ? WHERE id = ?").bind(&chosen).bind(id).execute(&mut *conn).await?;
    Ok(chosen)
}

/// At start-up: every book in the library gets its best slug, oldest first (originals keep the
/// plain title; a slug a missing book held goes to the book that needs it). Unchanged books keep
/// theirs, so this is a no-op once settled.
pub async fn backfill(pool: &SqlitePool) -> sqlx::Result<()> {
    let ids: Vec<i64> = sqlx::query_scalar("SELECT id FROM books WHERE missing = 0 ORDER BY added_at, id").fetch_all(pool).await?;
    if ids.is_empty() {
        return Ok(());
    }
    let mut conn = pool.acquire().await?;
    for id in ids {
        assign(&mut conn, id).await?;
    }
    Ok(())
}

/// A book address (current slug, old slug, or old numeric id) → the book's id.
pub async fn resolve(pool: &SqlitePool, key: &str) -> sqlx::Result<Option<i64>> {
    if let Some(id) = sqlx::query_scalar("SELECT id FROM books WHERE slug = ? AND missing = 0").bind(key).fetch_optional(pool).await? {
        return Ok(Some(id));
    }
    if let Some(id) = sqlx::query_scalar("SELECT book_id FROM book_slugs WHERE slug = ?").bind(key).fetch_optional(pool).await? {
        return Ok(Some(id));
    }
    Ok(key.parse::<i64>().ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{self, BookWrite};

    #[test]
    fn slugify_turkish_and_punctuation() {
        assert_eq!(slugify("Vakıf ve İmparatorluk"), "vakif-ve-imparatorluk");
        assert_eq!(slugify("Vakıf'ın Sınırı"), "vakifin-siniri");
        assert_eq!(slugify("Çöl Gezegeni Dune"), "col-gezegeni-dune");
        assert_eq!(slugify("What's Our Problem?"), "whats-our-problem");
        assert_eq!(slugify("UML @ Classroom"), "uml-classroom");
        assert_eq!(slugify("Introduction to Logic Circuits & Logic Design with Verilog"), "introduction-to-logic-circuits-logic-design-with-verilog");
        assert_eq!(slugify("Matjaž Mihelj"), "matjaz-mihelj");
        assert_eq!(slugify("...Ve Sonra Hiç Kalmadı"), "ve-sonra-hic-kalmadi");
        assert!(slugify(&"uzun ".repeat(40)).len() <= MAX);
    }

    async fn add(pool: &SqlitePool, path: &str, title: &str, author: &str, published: Option<&str>) -> i64 {
        let b = BookWrite {
            path: path.into(),
            format: path.rsplit('.').next().unwrap().into(),
            sha256: path.into(),
            kosync_md5: path.into(),
            title: title.into(),
            sort_title: title.into(),
            published: published.map(str::to_string),
            authors: vec![(author.into(), author.into())],
            ..Default::default()
        };
        db::write_book(pool, None, &format!("u-{path}"), &b, 1).await.unwrap()
    }

    async fn slug(pool: &SqlitePool, id: i64) -> String {
        sqlx::query_scalar("SELECT slug FROM books WHERE id = ?").bind(id).fetch_one(pool).await.unwrap()
    }

    #[tokio::test]
    async fn meaningful_suffixes_redirects_and_old_ids() {
        let pool = db::test_pool().await;
        let epub = add(&pool, "v.epub", "Vakıf ve İmparatorluk", "Isaac Asimov", None).await;
        let pdf = add(&pool, "v.pdf", "Vakıf ve İmparatorluk", "Isaac Asimov", None).await;
        assert_eq!(slug(&pool, epub).await, "vakif-ve-imparatorluk");
        assert_eq!(slug(&pool, pdf).await, "vakif-ve-imparatorluk-pdf", "format tells them apart");

        let r1 = add(&pool, "r1.pdf", "Robotics", "Bruno Siciliano", Some("2009")).await;
        let r2 = add(&pool, "r2.pdf", "Robotics", "Matjaž Mihelj", Some("2019")).await;
        assert_eq!(slug(&pool, r1).await, "robotics");
        assert_eq!(slug(&pool, r2).await, "robotics-2019", "same format: the year");

        let b1 = add(&pool, "b1.pdf", "Fundamentals of Biomechanics", "Duane Knudson", None).await;
        let b2 = add(&pool, "b2.pdf", "Fundamentals of Biomechanics", "Nihat Özkaya", None).await;
        assert_eq!(slug(&pool, b1).await, "fundamentals-of-biomechanics");
        assert_eq!(slug(&pool, b2).await, "fundamentals-of-biomechanics-nihat-ozkaya", "no year: the author");

        let s1 = add(&pool, "s1.epub", "Silmarillion", "J.R.R. Tolkien", None).await;
        let s2 = add(&pool, "s2.epub", "Silmarillion", "J.R.R. Tolkien", None).await;
        assert_eq!(slug(&pool, s1).await, "silmarillion");
        assert_eq!(slug(&pool, s2).await, "silmarillion-2", "nothing differs: a number, not a shared '-epub'");

        // rewriting a book with the same title keeps its slug
        let mut conn = pool.acquire().await.unwrap();
        assert_eq!(assign(&mut conn, pdf).await.unwrap(), "vakif-ve-imparatorluk-pdf");
        // a new title: new slug, the old one redirects
        sqlx::query("UPDATE books SET title = 'Vakıf ve Dünya' WHERE id = ?").bind(pdf).execute(&mut *conn).await.unwrap();
        assert_eq!(assign(&mut conn, pdf).await.unwrap(), "vakif-ve-dunya");
        drop(conn);
        assert_eq!(resolve(&pool, "vakif-ve-imparatorluk-pdf").await.unwrap(), Some(pdf));
        assert_eq!(resolve(&pool, "vakif-ve-dunya").await.unwrap(), Some(pdf));
        assert_eq!(resolve(&pool, &epub.to_string()).await.unwrap(), Some(epub), "old numeric links");
        assert_eq!(resolve(&pool, "nothing-here").await.unwrap(), None);

        // a missing book gives its slug up: the copy that stays gets the plain title
        let old = add(&pool, "old/ds.pdf", "Data Structures and Algorithms in Python", "Michael T. Goodrich", None).await;
        let kept = add(&pool, "new/ds.pdf", "Data Structures and Algorithms in Python", "Michael T. Goodrich", Some("2013")).await;
        assert_eq!(slug(&pool, kept).await, "data-structures-and-algorithms-in-python-2013");
        db::set_missing(&pool, old, 9).await.unwrap();
        backfill(&pool).await.unwrap();
        assert_eq!(slug(&pool, kept).await, "data-structures-and-algorithms-in-python");
        assert_eq!(resolve(&pool, "data-structures-and-algorithms-in-python-2013").await.unwrap(), Some(kept), "old slug redirects");
        // settled: running again changes nothing
        backfill(&pool).await.unwrap();
        assert_eq!(slug(&pool, kept).await, "data-structures-and-algorithms-in-python");
        assert_eq!(slug(&pool, s2).await, "silmarillion-2");
    }
}

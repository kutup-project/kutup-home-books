//! Versions of one work: the same book as EPUB and PDF, another edition, another translation or
//! another language. See migrations/0003_works.sql for the tables.
//!
//! - automatic: books with the same title and authors (case, accents and punctuation ignored)
//!   share `books.work_key` and are versions of each other;
//! - linked by hand (admins): `link(a, b)` makes a's automatic group part of b's work through an
//!   alias, so a format added later with a's title and authors joins as well;
//! - separated by hand (admins): `detach(a)` keeps one book apart from its group; linking it
//!   again undoes that.

use sqlx::SqlitePool;

use crate::db::{Book, book_select};

/// Lower case, accents and punctuation dropped, spaces collapsed ("Venüs'te" = "Venüste").
fn norm(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars().flat_map(char::to_lowercase) {
        if ('\u{300}'..='\u{36f}').contains(&c) || c == '\'' || c == '’' {
            continue; // combining marks (the dot of a lowered İ), apostrophes
        }
        if c.is_alphanumeric() {
            out.push(c);
        } else if !out.ends_with(' ') {
            out.push(' ');
        }
    }
    out.trim().to_string()
}

/// The automatic work key of a book: normalised title + sorted normalised authors.
pub fn auto_key(title: &str, authors: &[String]) -> String {
    let mut a: Vec<String> = authors.iter().map(|x| norm(x)).filter(|x| !x.is_empty()).collect();
    a.sort();
    a.dedup();
    format!("a:{}|{}", norm(title), a.join(";"))
}

/// Fills `work_key` for books stored before keys existed (runs at start-up, cheap when done).
pub async fn backfill(pool: &SqlitePool) -> sqlx::Result<()> {
    let rows: Vec<(i64, String, Option<String>)> = sqlx::query_as(
        "SELECT b.id, b.title, (SELECT group_concat(a.name, char(31)) FROM book_authors ba JOIN authors a ON a.id = ba.author_id
           WHERE ba.book_id = b.id) FROM books b WHERE b.work_key IS NULL",
    )
    .fetch_all(pool)
    .await?;
    for (id, title, authors) in rows {
        let authors: Vec<String> = authors.unwrap_or_default().split('\u{1f}').map(str::to_string).collect();
        sqlx::query("UPDATE books SET work_key = ? WHERE id = ?").bind(auto_key(&title, &authors)).bind(id).execute(pool).await?;
    }
    Ok(())
}

#[cfg(test)]
async fn work_of(pool: &SqlitePool, id: i64) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("SELECT work FROM book_work WHERE book_id = ?").bind(id).fetch_optional(pool).await
}

/// The other versions of book `id` (as `user_id` sees them: progress included).
pub async fn versions(pool: &SqlitePool, user_id: i64, id: i64) -> sqlx::Result<Vec<Book>> {
    sqlx::query_as(concat!(
        book_select!(),
        " WHERE b.missing = 0 AND b.id != ?2
           AND b.id IN (SELECT book_id FROM book_work WHERE work = (SELECT work FROM book_work WHERE book_id = ?2))
         ORDER BY b.language, b.format, b.published, b.id"
    ))
    .bind(user_id)
    .bind(id)
    .fetch_all(pool)
    .await
}

pub async fn is_detached(pool: &SqlitePool, id: i64) -> sqlx::Result<bool> {
    Ok(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM work_detached WHERE book_id = ?").bind(id).fetch_one(pool).await? > 0)
}

/// Makes book `a` (and its automatic group) a version of book `b`'s work.
pub async fn link(pool: &SqlitePool, a: i64, b: i64) -> sqlx::Result<bool> {
    if a == b {
        return Ok(false);
    }
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM work_detached WHERE book_id = ?").bind(a).execute(&mut *tx).await?;
    let key_a: Option<String> = sqlx::query_scalar("SELECT work_key FROM books WHERE id = ? AND missing = 0")
        .bind(a)
        .fetch_optional(&mut *tx)
        .await?
        .flatten();
    let target: Option<String> = sqlx::query_scalar("SELECT work FROM book_work WHERE book_id = ?").bind(b).fetch_optional(&mut *tx).await?;
    let (Some(key_a), Some(target)) = (key_a, target) else { return Ok(false) };
    if key_a != target {
        // whatever pointed at a's old work now points at the target, so the alias table stays one level deep
        let old: Option<String> = sqlx::query_scalar("SELECT work FROM work_aliases WHERE alias = ?").bind(&key_a).fetch_optional(&mut *tx).await?;
        sqlx::query("UPDATE work_aliases SET work = ? WHERE work = ? OR work = ?")
            .bind(&target)
            .bind(&key_a)
            .bind(old.as_deref().unwrap_or(&key_a))
            .execute(&mut *tx)
            .await?;
        sqlx::query("INSERT INTO work_aliases (alias, work) VALUES (?, ?) ON CONFLICT(alias) DO UPDATE SET work = excluded.work")
            .bind(&key_a)
            .bind(&target)
            .execute(&mut *tx)
            .await?;
        // a target that is itself an automatic key must not keep an alias of its own
        sqlx::query("DELETE FROM work_aliases WHERE alias = work").execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(true)
}

/// Keeps book `id` apart from the other versions.
pub async fn detach(pool: &SqlitePool, id: i64) -> sqlx::Result<()> {
    sqlx::query("INSERT OR IGNORE INTO work_detached (book_id) VALUES (?)").bind(id).execute(pool).await?;
    Ok(())
}

#[cfg(test)]
pub async fn same_work(pool: &SqlitePool, a: i64, b: i64) -> sqlx::Result<bool> {
    Ok(matches!((work_of(pool, a).await?, work_of(pool, b).await?), (Some(x), Some(y)) if x == y))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{self, BookWrite};

    #[test]
    fn keys_ignore_case_accents_and_punctuation() {
        let a = |t: &str, au: &[&str]| auto_key(t, &au.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(a("Melezler Venüs'te", &["Isaac Asimov"]), a("MELEZLER VENÜSTE", &["isaac  asimov"]));
        assert_eq!(a("İkna", &["Jane Austen"]), a("ikna", &["Jane Austen"]));
        assert_eq!(a("What's Our Problem?", &["Tim Urban"]), a("Whats Our Problem", &["Tim Urban"]));
        assert_eq!(a("T", &["B", "A"]), a("T", &["A", "B"]));
        assert_ne!(a("Robotics", &["Peter Corke"]), a("Robotics", &["Matjaž Mihelj"]));
    }

    async fn add(pool: &SqlitePool, path: &str, title: &str, author: &str) -> i64 {
        let b = BookWrite {
            path: path.into(),
            format: path.rsplit('.').next().unwrap().into(),
            sha256: path.into(),
            kosync_md5: path.into(),
            title: title.into(),
            sort_title: title.into(),
            authors: vec![(author.into(), author.into())],
            ..Default::default()
        };
        db::write_book(pool, None, &format!("u-{path}"), &b, 1).await.unwrap()
    }

    #[tokio::test]
    async fn automatic_linked_and_detached_versions() {
        let pool = db::test_pool().await;
        let epub = add(&pool, "a.epub", "Zamandan Kaçış", "Isaac Asimov").await;
        let pdf = add(&pool, "a.pdf", "Zamandan Kaçış", "Isaac Asimov").await;
        let other = add(&pool, "b.epub", "Uğursuz Gezegen Galactica", "Isaac Asimov").await;
        let unrelated = add(&pool, "c.epub", "Vakıf", "Isaac Asimov").await;
        let ids = |v: Vec<Book>| v.into_iter().map(|b| b.id).collect::<Vec<_>>();

        assert_eq!(ids(versions(&pool, 1, epub).await.unwrap()), vec![pdf], "same title + author: automatic");
        assert!(versions(&pool, 1, other).await.unwrap().is_empty());
        let one = db::get_book(&pool, 1, epub).await.unwrap().unwrap();
        assert_eq!(one.version_count, 1);

        // another translation, linked by hand: the whole group joins
        assert!(link(&pool, other, epub).await.unwrap());
        let mut v = ids(versions(&pool, 1, other).await.unwrap());
        v.sort();
        assert_eq!(v, vec![epub, pdf]);
        // a format added later with the linked title joins too
        let later = add(&pool, "b.pdf", "Uğursuz Gezegen Galactica", "Isaac Asimov").await;
        assert!(same_work(&pool, later, epub).await.unwrap());
        assert!(!same_work(&pool, unrelated, epub).await.unwrap());

        // separated by hand, then linked back
        detach(&pool, pdf).await.unwrap();
        assert!(is_detached(&pool, pdf).await.unwrap());
        assert!(versions(&pool, 1, pdf).await.unwrap().is_empty());
        assert!(!ids(versions(&pool, 1, epub).await.unwrap()).contains(&pdf));
        link(&pool, pdf, epub).await.unwrap();
        assert!(!is_detached(&pool, pdf).await.unwrap());
        assert!(same_work(&pool, pdf, other).await.unwrap());

        // chains stay one level deep: linking the target group elsewhere moves everyone
        link(&pool, epub, unrelated).await.unwrap();
        for b in [epub, pdf, other, later] {
            assert!(same_work(&pool, b, unrelated).await.unwrap(), "{b}");
        }
        let deep: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM work_aliases a JOIN work_aliases b ON b.alias = a.work")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(deep, 0);
    }
}

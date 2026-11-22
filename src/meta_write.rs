//! Writes corrected metadata into the book files themselves, so every reader (KOReader, Kobo,
//! Apple Books, Calibre, this app) sees the same title, authors and series.
//!
//! An edit is the **full desired state** of the fields it covers (what the book page's dialog
//! shows): title; authors (empty = none); series (none = remove); published (none = remove);
//! language (none = leave as is — EPUB requires one).
//!
//! The format writers live in `epub_write` (OPF rewrite, other entries raw-copied) and
//! `pdf_meta` (incremental update of the info dictionary and XMP packet). Both write to a temp
//! file next to the book, which then replaces it with an atomic rename.

use std::fs::{self, File};
use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow, bail};

#[derive(Debug, Clone, PartialEq)]
pub struct Series {
    pub name: String,
    pub index: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct MetaEdit {
    pub title: String,
    pub authors: Vec<String>,
    pub series: Option<Series>,
    /// None = leave the file's language as is
    pub language: Option<String>,
    /// "YYYY", "YYYY-MM" or "YYYY-MM-DD"; None = remove
    pub published: Option<String>,
}

impl MetaEdit {
    pub fn check(&self) -> anyhow::Result<()> {
        if self.title.trim().is_empty() || self.title.chars().count() > 300 {
            bail!("title: 1-300 characters");
        }
        if self.authors.len() > 50 || self.authors.iter().any(|a| a.trim().is_empty() || a.chars().count() > 200) {
            bail!("authors: up to 50 names of 1-200 characters");
        }
        if let Some(s) = &self.series {
            if s.name.trim().is_empty() || s.name.chars().count() > 200 {
                bail!("series: 1-200 characters");
            }
            if s.index.is_some_and(|i| !(0.0..=100_000.0).contains(&i)) {
                bail!("series number: 0-100000");
            }
        }
        if let Some(l) = &self.language
            && (l.is_empty() || l.len() > 35 || !l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
        {
            bail!("language: a code like tr or en-GB");
        }
        if let Some(d) = &self.published
            && !valid_date(d)
        {
            bail!("published: YYYY, YYYY-MM or YYYY-MM-DD");
        }
        Ok(())
    }
}

fn valid_date(d: &str) -> bool {
    let num = |s: &str, n: usize| s.len() == n && s.chars().all(|c| c.is_ascii_digit());
    match d.split('-').collect::<Vec<_>>().as_slice() {
        [y] => num(y, 4),
        [y, m] => num(y, 4) && num(m, 2),
        [y, m, d] => num(y, 4) && num(m, 2) && num(d, 2),
        _ => false,
    }
}

/// "3" for whole numbers, "2.5" otherwise (as Calibre writes series numbers).
pub fn format_index(i: f64) -> String {
    if i.fract() == 0.0 { format!("{}", i as i64) } else { format!("{i}") }
}

/// The metadata the file holds now, in the same shape as an edit (title empty when it has none).
pub fn read(path: &Path, format: &str) -> anyhow::Result<MetaEdit> {
    match format {
        "epub" => {
            let m = crate::epub::parse(path)?.meta;
            Ok(MetaEdit {
                title: m.title.unwrap_or_default(),
                authors: m.authors,
                series: m.series.map(|name| Series { name, index: m.series_index }),
                language: m.language,
                published: m.published,
            })
        }
        "pdf" => {
            let m = crate::pdf_meta::read(path);
            Ok(MetaEdit {
                title: m.title.unwrap_or_default(),
                authors: m.authors,
                series: m.series.map(|name| Series { name, index: m.series_index }),
                language: m.language,
                published: m.published,
            })
        }
        other => Err(anyhow!("{other}: not supported")),
    }
}

pub fn supported(format: &str) -> bool {
    matches!(format, "epub" | "pdf")
}

/// Writes `edit` into the book at `path` (`format`: epub or pdf).
pub fn write(path: &Path, format: &str, edit: &MetaEdit) -> anyhow::Result<()> {
    edit.check()?;
    let tmp = temp_path(path);
    let result = match format {
        "epub" => crate::epub_write::write(path, &tmp, edit),
        "pdf" => crate::pdf_meta::write(path, &tmp, edit),
        other => Err(anyhow!("writing metadata into {other} files is not supported")),
    };
    if let Err(e) = result {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    // keep the original mode, owner and group (the owner change only works as root)
    if let Ok(md) = fs::metadata(path) {
        use std::os::unix::fs::MetadataExt;
        let _ = fs::set_permissions(&tmp, md.permissions());
        let _ = std::os::unix::fs::chown(&tmp, Some(md.uid()), Some(md.gid()));
    }
    File::open(&tmp)?.sync_all()?;
    fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))?;
    Ok(())
}

fn temp_path(path: &Path) -> PathBuf {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    path.with_file_name(format!(".{name}.kutup-meta.tmp"))
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn edit(title: &str, authors: &[&str]) -> MetaEdit {
        MetaEdit { title: title.into(), authors: authors.iter().map(|a| a.to_string()).collect(), ..Default::default() }
    }

    pub fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("kb-mw-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn checks() {
        assert!(edit("", &[]).check().is_err());
        assert!(MetaEdit { published: Some("19x2".into()), ..edit("A", &[]) }.check().is_err());
        assert!(MetaEdit { published: Some("2017-1-2".into()), ..edit("A", &[]) }.check().is_err());
        assert!(MetaEdit { series: Some(Series { name: " ".into(), index: None }), ..edit("A", &[]) }.check().is_err());
        let ok = MetaEdit {
            language: Some("tr".into()),
            published: Some("2017-03".into()),
            series: Some(Series { name: "Vakıf".into(), index: Some(2.0) }),
            ..edit("A", &["B"])
        };
        assert!(ok.check().is_ok());
        assert!(write(Path::new("/nonexistent.cbz"), "cbz", &edit("A", &[])).is_err());
        assert_eq!(format_index(3.0), "3");
        assert_eq!(format_index(2.5), "2.5");
    }
}

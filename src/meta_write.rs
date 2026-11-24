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

use anyhow::{Context, anyhow};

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

pub const MAX_TITLE_CHARS: usize = 300;
pub const MAX_AUTHORS: usize = 50;
pub const MAX_NAME_CHARS: usize = 200;
pub const MAX_SERIES_INDEX: f64 = 100_000.0;

/// Why an edit was refused; the web API turns each into its own error code.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Invalid {
    Title,
    Authors,
    Series,
    SeriesIndex,
    Language,
    Published,
}

impl std::fmt::Display for Invalid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Invalid::Title => write!(f, "title: 1-{MAX_TITLE_CHARS} characters"),
            Invalid::Authors => write!(f, "authors: up to {MAX_AUTHORS} names of 1-{MAX_NAME_CHARS} characters"),
            Invalid::Series => write!(f, "series: 1-{MAX_NAME_CHARS} characters"),
            Invalid::SeriesIndex => write!(f, "series number: 0-{MAX_SERIES_INDEX}"),
            Invalid::Language => write!(f, "language: a code like tr or en-GB"),
            Invalid::Published => write!(f, "published: YYYY, YYYY-MM or YYYY-MM-DD"),
        }
    }
}

impl std::error::Error for Invalid {}

impl MetaEdit {
    pub fn check(&self) -> Result<(), Invalid> {
        if self.title.trim().is_empty() || self.title.chars().count() > MAX_TITLE_CHARS {
            return Err(Invalid::Title);
        }
        if self.authors.len() > MAX_AUTHORS || self.authors.iter().any(|a| a.trim().is_empty() || a.chars().count() > MAX_NAME_CHARS) {
            return Err(Invalid::Authors);
        }
        if let Some(s) = &self.series {
            if s.name.trim().is_empty() || s.name.chars().count() > MAX_NAME_CHARS {
                return Err(Invalid::Series);
            }
            if s.index.is_some_and(|i| !(0.0..=MAX_SERIES_INDEX).contains(&i)) {
                return Err(Invalid::SeriesIndex);
            }
        }
        if let Some(l) = &self.language
            && (l.is_empty() || l.len() > 35 || !l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
        {
            return Err(Invalid::Language);
        }
        if let Some(d) = &self.published
            && !valid_date(d)
        {
            return Err(Invalid::Published);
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

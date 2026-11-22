//! Bulk metadata fixes from the command line: export → correct → apply.
//!
//! ```text
//! kutup-home-books export-metadata > books.tsv          # what every EPUB/PDF says now
//! (correct the lines that are wrong; delete the others)
//! kutup-home-books apply-metadata books.tsv --dry-run   # now / new for each changed book
//! kutup-home-books apply-metadata books.tsv --backup /srv/books/.kutup-home-books/meta-backup-YYYYMMDD
//! ```
//!
//! The manifest: one book per line, tab separated, `#` lines are comments.
//!
//! `path  title  authors  series  series_index  language  published`
//!
//! - `path` is relative to `library_dir`; authors are separated by `; `;
//! - each line is the **full desired state** of those fields (see `meta_write`): an empty series
//!   or date removes it, an empty language leaves the file's language;
//! - books whose file already says exactly this are skipped, so applying twice changes nothing;
//! - `--backup DIR` copies each file (same relative path) before it is changed — restoring is
//!   copying it back.

use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow, bail};

use crate::config;
use crate::meta_write::{self, MetaEdit, Series, format_index};

pub const HEADER: &str = "# path\ttitle\tauthors\tseries\tseries_index\tlanguage\tpublished";

#[derive(Default)]
pub struct ApplyOptions {
    pub dry_run: bool,
    pub backup: Option<PathBuf>,
}

/// One manifest line for `edit` (tabs and newlines in values become spaces).
pub fn format_line(rel: &str, e: &MetaEdit) -> String {
    let clean = |s: &str| s.replace(['\t', '\n', '\r'], " ").trim().to_string();
    let authors: Vec<String> = e.authors.iter().map(|a| clean(a)).collect();
    let (series, index) = match &e.series {
        Some(s) => (clean(&s.name), s.index.map(format_index).unwrap_or_default()),
        None => (String::new(), String::new()),
    };
    [
        rel.to_string(),
        clean(&e.title),
        authors.join("; "),
        series,
        index,
        e.language.as_deref().map(clean).unwrap_or_default(),
        e.published.as_deref().map(clean).unwrap_or_default(),
    ]
    .join("\t")
}

/// A manifest line → (path, edit).
pub fn parse_line(line: &str) -> anyhow::Result<(String, MetaEdit)> {
    let cols: Vec<&str> = line.split('\t').map(str::trim).collect();
    if cols.len() != 7 {
        bail!("expected 7 tab-separated columns, found {}", cols.len());
    }
    let opt = |s: &str| (!s.is_empty()).then(|| s.to_string());
    let index = match cols[4] {
        "" => None,
        i => Some(i.parse::<f64>().map_err(|_| anyhow!("series_index {i:?} is not a number"))?),
    };
    if index.is_some() && cols[3].is_empty() {
        bail!("series_index without a series");
    }
    let edit = MetaEdit {
        title: cols[1].to_string(),
        authors: cols[2].split(';').map(str::trim).filter(|a| !a.is_empty()).map(str::to_string).collect(),
        series: opt(cols[3]).map(|name| Series { name, index }),
        language: opt(cols[5]),
        published: opt(cols[6]),
    };
    Ok((cols[0].to_string(), edit))
}

/// The state a file would have after `edit` (language None keeps the file's).
fn effective(edit: &MetaEdit, now: &MetaEdit) -> MetaEdit {
    MetaEdit { language: edit.language.clone().or_else(|| now.language.clone()), ..edit.clone() }
}

fn describe(e: &MetaEdit) -> String {
    let mut s = format!("{} — {}", e.title, e.authors.join("; "));
    if let Some(series) = &e.series {
        s.push_str(&format!(" [{}{}]", series.name, series.index.map(|i| format!(" #{}", format_index(i))).unwrap_or_default()));
    }
    s.push_str(&format!(" ({}, {})", e.language.as_deref().unwrap_or("-"), e.published.as_deref().unwrap_or("-")));
    s
}

/// Prints a manifest of what every EPUB/PDF in the library holds now. Dates are cut to
/// YYYY-MM-DD (the form an edit takes) so the export can be applied back unchanged.
pub fn export(config: &Path) -> anyhow::Result<()> {
    let cfg = config::load(config)?;
    let mut books = crate::scan::walk(&cfg.library_dir);
    books.sort_by(|a, b| a.rel.cmp(&b.rel));
    println!("{HEADER}");
    for f in books.iter().filter(|f| meta_write::supported(&f.format)) {
        match meta_write::read(&f.abs, &f.format) {
            Ok(mut m) => {
                m.published = m.published.map(|d| d.chars().take(10).collect());
                println!("{}", format_line(&f.rel, &m));
            }
            Err(e) => eprintln!("{}: unreadable: {e:#}", f.rel),
        }
    }
    Ok(())
}

pub fn apply(manifest: &Path, opts: &ApplyOptions, config: &Path) -> anyhow::Result<()> {
    let cfg = config::load(config)?;
    let text = std::fs::read_to_string(manifest).with_context(|| format!("reading {}", manifest.display()))?;
    let (mut changed, mut same, mut failed) = (0, 0, 0);
    for (n, line) in text.lines().enumerate() {
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let result = apply_line(&cfg.library_dir, line, opts);
        match result {
            Ok(true) => changed += 1,
            Ok(false) => same += 1,
            Err(e) => {
                failed += 1;
                eprintln!("line {}: {e:#}", n + 1);
            }
        }
    }
    let verb = if opts.dry_run { "would change" } else { "changed" };
    println!("{verb} {changed} file(s), {same} already correct, {failed} failed");
    if failed > 0 {
        bail!("{failed} line(s) failed");
    }
    Ok(())
}

/// Ok(true) = changed (or would be), Ok(false) = already so.
fn apply_line(library: &Path, line: &str, opts: &ApplyOptions) -> anyhow::Result<bool> {
    let (rel, edit) = parse_line(line)?;
    if rel.is_empty() || rel.starts_with('/') || rel.split('/').any(|s| s == ".." || s.starts_with('.')) {
        bail!("{rel}: not a library path");
    }
    let path = library.join(&rel);
    if !path.is_file() {
        bail!("{rel}: no such file");
    }
    let format = path.extension().map(|x| x.to_string_lossy().to_lowercase()).unwrap_or_default();
    if !meta_write::supported(&format) {
        bail!("{rel}: {format} not supported");
    }
    edit.check().with_context(|| rel.clone())?;
    let mut now = meta_write::read(&path, &format).with_context(|| rel.clone())?;
    now.published = now.published.map(|d| d.chars().take(10).collect());
    if effective(&edit, &now) == now {
        return Ok(false);
    }
    if opts.dry_run {
        println!("{rel}\n    now: {}\n    new: {}", describe(&now), describe(&effective(&edit, &now)));
        return Ok(true);
    }
    if let Some(dir) = &opts.backup {
        let dest = dir.join(&rel);
        if !dest.exists() {
            // the first backup is the original; later runs never overwrite it
            std::fs::create_dir_all(dest.parent().unwrap_or(dir))?;
            std::fs::copy(&path, &dest).with_context(|| format!("backing up {rel}"))?;
        }
    }
    meta_write::write(&path, &format, &edit).with_context(|| rel.clone())?;
    println!("{rel}: {}", describe(&effective(&edit, &now)));
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meta_write::tests::{edit, tmpdir};

    #[test]
    fn manifest_lines_roundtrip() {
        let e = MetaEdit {
            series: Some(Series { name: "Vakıf".into(), index: Some(2.0) }),
            language: Some("tr".into()),
            published: Some("1952".into()),
            ..edit("Vakıf ve\tİmparatorluk", &["Isaac Asimov", "B"])
        };
        let line = format_line("a/b.pdf", &e);
        assert_eq!(line, "a/b.pdf\tVakıf ve İmparatorluk\tIsaac Asimov; B\tVakıf\t2\ttr\t1952");
        let (rel, back) = parse_line(&line).unwrap();
        assert_eq!(rel, "a/b.pdf");
        assert_eq!(back, MetaEdit { title: "Vakıf ve İmparatorluk".into(), ..e });
        assert!(parse_line("a\tb").is_err());
        assert!(parse_line("a\tT\t\t\t2\t\t").is_err(), "index without series");
        assert!(parse_line("a\tT\t\tS\tx\t\t").is_err());
    }

    #[test]
    fn apply_skips_correct_files_and_backs_up_once() {
        let d = tmpdir("cli");
        let lib = d.join("lib");
        std::fs::create_dir_all(lib.join("A")).unwrap();
        let p = lib.join("A/b.epub");
        std::fs::write(&p, crate::epub::tests::sample_epub("Wrong", "Wrong Person")).unwrap();
        let original = std::fs::read(&p).unwrap();
        let line = "A/b.epub\tRight\tJane Austen\t\t\t\t";
        let opts = ApplyOptions { dry_run: false, backup: Some(d.join("bak")) };
        assert!(apply_line(&lib, line, &ApplyOptions { dry_run: true, backup: None }).unwrap());
        assert_eq!(std::fs::read(&p).unwrap(), original, "dry run changes nothing");
        assert!(apply_line(&lib, line, &opts).unwrap());
        assert!(!apply_line(&lib, line, &opts).unwrap(), "second run: already correct");
        assert_eq!(std::fs::read(d.join("bak/A/b.epub")).unwrap(), original, "backup is the original");
        let m = meta_write::read(&p, "epub").unwrap();
        assert_eq!((m.title.as_str(), m.authors.clone()), ("Right", vec!["Jane Austen".to_string()]));
        assert!(apply_line(&lib, "../x.epub\tT\t\t\t\t\t", &opts).is_err());
        assert!(apply_line(&lib, ".kutup-home-books/x.epub\tT\t\t\t\t\t", &opts).is_err());
        std::fs::remove_dir_all(&d).ok();
    }
}

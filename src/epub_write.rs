//! EPUB metadata writer: rewrites the package document (OPF) and copies every other zip entry
//! raw (still compressed, byte for byte), `mimetype` first and stored.
//!
//! In `<metadata>` it replaces: `dc:title`; the author `dc:creator`s (role `aut` or none) and
//! their `refines` metas; series (`calibre:series` / `calibre:series_index` metas and EPUB 3
//! `belongs-to-collection` of type series, with their refines); `dc:date`; and `dc:language`
//! when the edit sets one. Other creators (translator, illustrator…), identifiers, subjects,
//! cover metas and everything outside `<metadata>` stay as they were.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::Path;

use anyhow::{Context, bail};
use quick_xml::escape::escape;
use quick_xml::events::{BytesStart, Event};
use quick_xml::Writer;

use crate::epub::MAX_XML;
use crate::meta_write::{MetaEdit, format_index};
use crate::xml::{attr_value, char_data};

pub fn write(src: &Path, dst: &Path, edit: &MetaEdit) -> anyhow::Result<()> {
    let mut zin = zip::ZipArchive::new(BufReader::new(File::open(src)?)).context("not a zip file")?;
    let container = String::from_utf8_lossy(&read_exact_entry(&mut zin, "META-INF/container.xml")?).into_owned();
    let opf_path = rootfile(&container).context("no rootfile in container.xml")?;
    let opf = String::from_utf8(read_exact_entry(&mut zin, &opf_path)?).context("OPF is not UTF-8")?;
    let new_opf = rewrite_opf(&opf, edit)?;

    let mut zout = zip::ZipWriter::new(BufWriter::new(File::create(dst)?));
    let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    zout.start_file("mimetype", stored)?;
    zout.write_all(b"application/epub+zip")?;
    let deflated = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for i in 0..zin.len() {
        // an entry whose name cannot be decoded is neither of the two we replace: copied raw
        let name = zin.name_for_index(i).and_then(Result::ok).map(|n| n.into_owned()).unwrap_or_default();
        if name == "mimetype" {
            continue;
        }
        if name == opf_path {
            zout.start_file(name, deflated)?;
            zout.write_all(new_opf.as_bytes())?;
        } else {
            zout.raw_copy_file(zin.by_index_raw(i)?)?;
        }
    }
    zout.finish()?.flush()?;
    Ok(())
}

/// The entry called exactly `name` (the rewritten archive keeps every other entry as it is, so
/// no case-insensitive fallback here), with the same size cap as the reader.
fn read_exact_entry<R: Read + std::io::Seek>(zip: &mut zip::ZipArchive<R>, name: &str) -> anyhow::Result<Vec<u8>> {
    let f = zip.by_name(name).with_context(|| format!("{name} missing"))?;
    let mut buf = Vec::new();
    f.take(MAX_XML + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > MAX_XML {
        bail!("{name} is too large");
    }
    Ok(buf)
}

fn local(name: &str) -> String {
    name.rsplit(':').next().unwrap_or_default().to_ascii_lowercase()
}

fn prefix(name: &str) -> Option<String> {
    name.split_once(':').map(|(p, _)| p.to_string())
}

fn attr(e: &BytesStart, key: &str) -> Option<String> {
    e.attributes()
        .flatten()
        .find(|a| local(a.key.as_ref()) == key)
        .and_then(|a| attr_value(&a))
}

fn rootfile(container: &str) -> Option<String> {
    let mut r = crate::xml::reader(container);
    loop {
        match r.read_event().ok()? {
            Event::Start(e) | Event::Empty(e) if local(e.name().as_ref()) == "rootfile" => return attr(&e, "full-path"),
            Event::Eof => return None,
            _ => {}
        }
    }
}

/// Facts about the OPF, from a first pass.
#[derive(Default)]
struct OpfScan {
    epub3: bool,
    dc_prefix: Option<String>,
    opf_prefix: Option<String>,
    /// ids of the elements we replace (their `refines` metas go too)
    replaced_ids: HashSet<String>,
}

fn scan_opf(xml: &str, edit: &MetaEdit) -> anyhow::Result<OpfScan> {
    let mut s = OpfScan::default();
    let mut r = crate::xml::reader(xml);
    let mut in_meta = false;
    // "#id" refines: id → [(property, text)]
    let mut refines: HashMap<String, Vec<(String, String)>> = HashMap::new();
    let mut pending: Option<(String, String, String)> = None; // (id, property, text so far) of an open refines meta
    let mut creators: Vec<(Option<String>, Option<String>)> = Vec::new(); // (id, opf:role)
    let mut collections: Vec<String> = Vec::new(); // ids of belongs-to-collection metas
    loop {
        match r.read_event()? {
            Event::Start(e) | Event::Empty(e) => match local(e.name().as_ref()).as_str() {
                "package" => s.epub3 = attr(&e, "version").is_some_and(|v| v.starts_with('3')),
                "metadata" => {
                    in_meta = true;
                    for a in e.attributes().flatten() {
                        let k = a.key.as_ref();
                        if let Some(p) = k.strip_prefix("xmlns:") {
                            match attr_value(&a).unwrap_or_default().as_str() {
                                "http://purl.org/dc/elements/1.1/" => s.dc_prefix = Some(p.to_string()),
                                "http://www.idpf.org/2007/opf" => s.opf_prefix = Some(p.to_string()),
                                _ => {}
                            }
                        }
                    }
                }
                "title" if in_meta => {
                    s.dc_prefix = s.dc_prefix.clone().or_else(|| prefix(e.name().as_ref()));
                    s.replaced_ids.extend(attr(&e, "id"));
                }
                "creator" if in_meta => {
                    let role_attr = e.attributes().flatten().find(|a| local(a.key.as_ref()) == "role");
                    if s.opf_prefix.is_none() {
                        s.opf_prefix = role_attr.as_ref().and_then(|a| prefix(a.key.as_ref()));
                    }
                    creators.push((attr(&e, "id"), role_attr.and_then(|a| attr_value(&a))));
                }
                "date" if in_meta => s.replaced_ids.extend(attr(&e, "id")),
                "language" if in_meta && edit.language.is_some() => s.replaced_ids.extend(attr(&e, "id")),
                "meta" if in_meta => {
                    if let (Some(rf), Some(p)) = (attr(&e, "refines"), attr(&e, "property")) {
                        pending = Some((rf.trim_start_matches('#').to_string(), p, String::new()));
                    } else if attr(&e, "property").as_deref() == Some("belongs-to-collection") {
                        collections.extend(attr(&e, "id"));
                    }
                }
                _ => {}
            },
            Event::End(e) => {
                if local(e.name().as_ref()) == "metadata" {
                    in_meta = false;
                }
                if let Some((id, p, text)) = pending.take() {
                    refines.entry(id).or_default().push((p, text.trim().to_string()));
                }
            }
            Event::Eof => break,
            ev => {
                if let (Some(p), Some(t)) = (pending.as_mut(), char_data(&ev)) {
                    p.2.push_str(&t);
                }
            }
        }
    }
    let refined = |id: &str, prop: &str| -> Vec<String> {
        refines.get(id).map(|v| v.iter().filter(|(p, _)| p == prop).map(|(_, t)| t.clone()).collect()).unwrap_or_default()
    };
    for (id, role) in creators {
        let mut roles: Vec<String> = role.into_iter().collect();
        if let Some(id) = &id {
            roles.extend(refined(id, "role"));
        }
        if (roles.is_empty() || roles.iter().any(|r| r == "aut"))
            && let Some(id) = id
        {
            s.replaced_ids.insert(id);
        }
    }
    for id in collections {
        let kind = refined(&id, "collection-type");
        if kind.is_empty() || kind.iter().any(|k| k == "series") {
            s.replaced_ids.insert(id);
        }
    }
    Ok(s)
}

/// Is this `<metadata>` child one we replace?
fn replaced(e: &BytesStart, s: &OpfScan, edit: &MetaEdit) -> bool {
    match local(e.name().as_ref()).as_str() {
        "title" | "date" => true,
        "language" => edit.language.is_some(),
        "creator" => {
            let role = e
                .attributes()
                .flatten()
                .find(|a| local(a.key.as_ref()) == "role")
                .and_then(|a| attr_value(&a));
            match (attr(e, "id"), role) {
                (Some(id), _) => s.replaced_ids.contains(&id),
                (None, Some(r)) => r == "aut",
                (None, None) => true,
            }
        }
        "meta" => {
            let refines = attr(e, "refines").map(|r| r.trim_start_matches('#').to_string());
            refines.is_some_and(|r| s.replaced_ids.contains(&r))
                || attr(e, "id").is_some_and(|id| s.replaced_ids.contains(&id))
                || matches!(
                    attr(e, "name").as_deref(),
                    Some("calibre:title_sort" | "calibre:author_link_map" | "calibre:series" | "calibre:series_index")
                )
        }
        _ => false,
    }
}

pub(crate) fn rewrite_opf(xml: &str, edit: &MetaEdit) -> anyhow::Result<String> {
    let scan = scan_opf(xml, edit)?;
    let dc = scan.dc_prefix.clone().unwrap_or_else(|| "dc".into());
    let mut r = crate::xml::reader(xml);
    r.config_mut().trim_text(false);
    let mut w = Writer::new(Vec::new());
    let mut in_meta = false;
    let mut skip_depth = 0usize;
    loop {
        let ev = r.read_event()?;
        if skip_depth > 0 {
            match &ev {
                Event::Start(_) => skip_depth += 1,
                Event::End(_) => skip_depth -= 1,
                Event::Eof => break,
                _ => {}
            }
            continue;
        }
        match &ev {
            Event::Start(e) if in_meta && replaced(e, &scan, edit) => {
                skip_depth = 1;
                continue;
            }
            Event::Empty(e) if in_meta && replaced(e, &scan, edit) => continue,
            Event::Start(e) if local(e.name().as_ref()) == "metadata" => {
                in_meta = true;
                w.write_event(ev.clone())?;
                w.get_mut().write_all(new_metadata(edit, &dc, &scan).as_bytes())?;
                continue;
            }
            Event::End(e) if local(e.name().as_ref()) == "metadata" => in_meta = false,
            Event::Eof => break,
            _ => {}
        }
        w.write_event(ev)?;
    }
    String::from_utf8(w.into_inner()).context("rewritten OPF is not UTF-8")
}

fn new_metadata(edit: &MetaEdit, dc: &str, scan: &OpfScan) -> String {
    let mut s = format!("\n    <{dc}:title id=\"kutup-title\">{}</{dc}:title>", escape(edit.title.trim()));
    for (i, a) in edit.authors.iter().enumerate() {
        let a = escape(a.trim());
        if scan.epub3 {
            s.push_str(&format!("\n    <{dc}:creator id=\"kutup-creator{i}\">{a}</{dc}:creator>"));
            s.push_str(&format!(
                "\n    <meta refines=\"#kutup-creator{i}\" property=\"role\" scheme=\"marc:relators\">aut</meta>"
            ));
        } else if let Some(opf) = &scan.opf_prefix {
            s.push_str(&format!("\n    <{dc}:creator {opf}:role=\"aut\">{a}</{dc}:creator>"));
        } else {
            s.push_str(&format!("\n    <{dc}:creator>{a}</{dc}:creator>"));
        }
    }
    if let Some(l) = &edit.language {
        s.push_str(&format!("\n    <{dc}:language>{}</{dc}:language>", escape(l)));
    }
    if let Some(d) = &edit.published {
        s.push_str(&format!("\n    <{dc}:date>{}</{dc}:date>", escape(d)));
    }
    if let Some(series) = &edit.series {
        let name = escape(series.name.trim());
        // Calibre's metas: read by Calibre, KOReader and Kobo's sideloaded-book import
        s.push_str(&format!("\n    <meta name=\"calibre:series\" content=\"{name}\"/>"));
        if let Some(i) = series.index {
            s.push_str(&format!("\n    <meta name=\"calibre:series_index\" content=\"{}\"/>", format_index(i)));
        }
        if scan.epub3 {
            s.push_str(&format!("\n    <meta property=\"belongs-to-collection\" id=\"kutup-series\">{name}</meta>"));
            s.push_str("\n    <meta refines=\"#kutup-series\" property=\"collection-type\">series</meta>");
            if let Some(i) = series.index {
                s.push_str(&format!(
                    "\n    <meta refines=\"#kutup-series\" property=\"group-position\">{}</meta>",
                    format_index(i)
                ));
            }
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::epub;
    use crate::meta_write::tests::{edit, tmpdir};
    use crate::meta_write::{Series, write as write_meta};
    use std::fs;

    #[test]
    fn epub3_roundtrip_keeps_everything_else() {
        let d = tmpdir("e3");
        let p = d.join("b.epub");
        fs::write(&p, epub::tests::sample_epub("157732_Print.indd", "Wrong Person")).unwrap();
        let before = epub::parse(&p).unwrap();
        let read_entry = |name: &str| {
            let mut z = zip::ZipArchive::new(File::open(&p).unwrap()).unwrap();
            let mut s = Vec::new();
            z.by_name(name).unwrap().read_to_end(&mut s).unwrap();
            s
        };
        let chapter_before = read_entry("OEBPS/Text/ch 1.xhtml");
        let e = MetaEdit {
            language: Some("tr".into()),
            published: Some("1965".into()),
            series: Some(Series { name: "Dune".into(), index: Some(1.0) }),
            ..edit("Çöl Gezegeni", &["Frank Herbert", "İkinci Yazar"])
        };
        write_meta(&p, "epub", &e).unwrap();
        let after = epub::parse(&p).unwrap();
        assert_eq!(after.meta.title.as_deref(), Some("Çöl Gezegeni"));
        assert_eq!(after.meta.authors, vec!["Frank Herbert".to_string(), "İkinci Yazar".to_string()]);
        assert_eq!(after.meta.series.as_deref(), Some("Dune"));
        assert_eq!(after.meta.series_index, Some(1.0));
        assert_eq!(after.meta.published.as_deref(), Some("1965"));
        assert_eq!(after.meta.language.as_deref(), Some("tr"));
        assert_eq!(after.meta.subjects, before.meta.subjects, "subjects untouched");
        assert!(after.cover.is_some(), "cover still found");
        assert_eq!(read_entry("OEBPS/Text/ch 1.xhtml"), chapter_before, "other entries byte-identical");
        let mut z = zip::ZipArchive::new(File::open(&p).unwrap()).unwrap();
        assert_eq!(z.name_for_index(0).and_then(Result::ok).as_deref(), Some("mimetype"));
        assert_eq!(z.by_index(0).unwrap().compression(), zip::CompressionMethod::Stored);
        let opf = String::from_utf8(read_entry("OEBPS/content.opf")).unwrap();
        assert!(opf.contains("An Illustrator"), "non-author creators kept: {opf}");
        assert!(!opf.contains("Wrong Person") && !opf.contains("157732") && !opf.contains("Earthsea"));
        assert!(!opf.contains("refines=\"#c1\""), "refines of the replaced creator are gone");
        assert_eq!(opf.matches("<dc:language>").count(), 1);
        assert_eq!(opf.matches("calibre:series\"").count(), 1);
        assert!(opf.contains("property=\"group-position\">1<"));
        assert!(!d.join(".b.epub.kutup-meta.tmp").exists());

        // removing the series and the date
        write_meta(&p, "epub", &edit("Çöl Gezegeni", &["Frank Herbert"])).unwrap();
        let again = epub::parse(&p).unwrap();
        assert_eq!(again.meta.series, None);
        assert_eq!(again.meta.published, None);
        assert_eq!(again.meta.language.as_deref(), Some("tr"), "language kept when not set");
        fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn epub2_uses_opf_role_and_keeps_other_collections() {
        let opf = r#"<?xml version="1.0"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="id">
 <metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
  <dc:title>Old</dc:title>
  <dc:creator opf:role="aut" opf:file-as="X, Y">Y X</dc:creator>
  <dc:creator opf:role="trl">Çevirmen</dc:creator>
  <dc:date opf:event="publication">2001</dc:date>
  <meta name="calibre:title_sort" content="Old"/>
  <meta name="calibre:series" content="Emma"/>
  <meta name="calibre:series_index" content="22.0"/>
  <meta name="cover" content="img"/>
 </metadata>
</package>"#;
        let out = rewrite_opf(opf, &edit("Yeni & Başlık", &["Ayn Rand"])).unwrap();
        assert!(out.contains("<dc:title id=\"kutup-title\">Yeni &amp; Başlık</dc:title>"));
        assert!(out.contains("<dc:creator opf:role=\"aut\">Ayn Rand</dc:creator>"));
        assert!(out.contains("Çevirmen"), "translator kept");
        assert!(!out.contains("Y X") && !out.contains("calibre:title_sort") && !out.contains("22.0"));
        assert!(!out.contains("2001") && !out.contains("belongs-to-collection"));
        assert!(out.contains("name=\"cover\""), "cover meta kept");

        let opf3 = r##"<package xmlns="http://www.idpf.org/2007/opf" version="3.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
<dc:title>T</dc:title>
<meta property="belongs-to-collection" id="s">Old Series</meta><meta refines="#s" property="group-position">4</meta>
<meta property="belongs-to-collection" id="set">Box Set</meta><meta refines="#set" property="collection-type">set</meta>
</metadata></package>"##;
        let e = MetaEdit { series: Some(Series { name: "New".into(), index: Some(2.5) }), ..edit("T", &[]) };
        let out = rewrite_opf(opf3, &e).unwrap();
        assert!(!out.contains("Old Series") && !out.contains(">4<"));
        assert!(out.contains("Box Set") && out.contains("collection-type\">set<"), "non-series collections kept");
        assert!(out.contains("content=\"2.5\"") && out.contains("group-position\">2.5<"));
    }
}

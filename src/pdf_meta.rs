//! PDF metadata: reading (poppler's `pdfinfo`, which copes with damaged files) and writing
//! (an incremental update with lopdf — the original bytes are kept, the new objects appended).
//!
//! Two places hold metadata in a PDF, and both are kept in step:
//! - the document information dictionary: `Title`, `Author` (authors joined with "; ");
//! - the XMP packet (`/Metadata` of the catalog): `dc:title`, `dc:creator`, `dc:language`,
//!   `dc:date`, and the series the way Calibre writes it (`calibre:series` with `rdf:value` and
//!   `calibreSI:series_index`). A PDF without one gets a new packet.
//!
//! When reading, XMP wins over the info dictionary (it can hold several authors, a language and
//! a series; the info dictionary cannot). `CreationDate` is when the file was made, not when the
//! book was published, so it is not used as the publication date.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

use anyhow::{Context, anyhow, bail};
use lopdf::{Dictionary, IncrementalDocument, Object, Stream, StringFormat};
use quick_xml::events::{BytesStart, Event};
use quick_xml::name::{Namespace, ResolveResult};
use quick_xml::escape::escape;
use quick_xml::Writer;

use crate::meta_write::{MetaEdit, format_index};

const DC: &str = "http://purl.org/dc/elements/1.1/";
const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const CALIBRE: &str = "http://calibre-ebook.com/xmp-namespace";
const CALIBRE_SI: &str = "http://calibre-ebook.com/xmp-namespace-series-index";

#[derive(Debug, Default, PartialEq)]
pub struct PdfMeta {
    pub title: Option<String>,
    pub authors: Vec<String>,
    pub language: Option<String>,
    pub published: Option<String>,
    pub series: Option<String>,
    pub series_index: Option<f64>,
}

// --- reading ---

/// Metadata of the PDF at `path` (empty when poppler can't read it).
pub fn read(path: &Path) -> PdfMeta {
    let run = |extra: &[&str]| {
        std::process::Command::new("timeout")
            .args(["20", "pdfinfo", "-enc", "UTF-8"])
            .args(extra)
            .arg(path)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default()
    };
    let info = run(&[]);
    let xmp = run(&["-meta"]);
    combine(&info, &xmp)
}

/// Info-dictionary text (`pdfinfo` output) + XMP packet → metadata, XMP first.
pub fn combine(info: &str, xmp: &str) -> PdfMeta {
    let field = |name: &str| {
        info.lines()
            .find_map(|l| l.strip_prefix(name).map(|v| v.trim().to_string()))
            .filter(|v| !v.is_empty())
    };
    let x = if xmp.trim().is_empty() { PdfMeta::default() } else { parse_xmp(xmp) };
    let authors: Vec<String> = if x.authors.iter().any(|a| useful(a)) {
        x.authors.into_iter().filter(|a| useful(a)).collect()
    } else {
        field("Author:")
            .map(|a| a.split(';').map(|s| s.trim().to_string()).filter(|s| useful(s)).collect())
            .unwrap_or_default()
    };
    PdfMeta {
        title: x.title.filter(|t| useful(t)).or_else(|| field("Title:").filter(|t| useful(t))),
        authors,
        language: x.language,
        published: x.published,
        series: x.series,
        series_index: x.series_index,
    }
}

/// Generator junk often lands in Title/Author ("Microsoft Word - x.doc", "untitled", "admin").
fn useful(v: &str) -> bool {
    let l = v.trim().to_lowercase();
    l.chars().count() >= 3
        && !["untitled", "unknown", "admin", "user", "owner"].contains(&l.as_str())
        && !l.starts_with("microsoft word")
        && ![".doc", ".docx", ".pdf", ".indd", ".dvi", ".tex"].iter().any(|x| l.ends_with(x))
}

fn is(ns: &ResolveResult, uri: &str) -> bool {
    matches!(ns, ResolveResult::Bound(Namespace(n)) if *n == uri)
}

/// The fields we use from an XMP packet.
pub fn parse_xmp(xml: &str) -> PdfMeta {
    let mut m = PdfMeta::default();
    let mut r = crate::xml::ns_reader(xml);
    // the property we are inside (dc:title…), and whether the current text is its value
    let mut prop: Option<String> = None;
    let mut in_value = false;
    let mut li_default = false;
    let mut title_is_default = false;
    let mut value = String::new();
    while let Ok((ns, ev)) = r.read_resolved_event() {
        match ev {
            Event::Start(e) => {
                value.clear();
                let local = e.local_name().as_ref().to_string();
                if is(&ns, DC) && ["title", "creator", "language", "date"].contains(&local.as_str()) {
                    prop = Some(local);
                } else if is(&ns, CALIBRE) && local == "series" {
                    prop = Some("series".into());
                } else if is(&ns, CALIBRE_SI) && local == "series_index" {
                    prop = Some("series_index".into());
                    in_value = true;
                } else if is(&ns, RDF) && (local == "li" || local == "value") {
                    in_value = prop.is_some();
                    li_default = e
                        .attributes()
                        .flatten()
                        .any(|a| a.key.as_ref() == "xml:lang" && a.value.as_ref() == "x-default");
                }
            }
            Event::End(e) => {
                // the value ends here: text, CDATA and references (`&amp;`) collected since its start
                let v = std::mem::take(&mut value).trim().to_string();
                if in_value && !v.is_empty() {
                    match prop.as_deref() {
                        Some("title") if m.title.is_none() || (li_default && !title_is_default) => {
                            m.title = Some(v);
                            title_is_default = li_default;
                        }
                        Some("creator") if !m.authors.contains(&v) => m.authors.push(v),
                        Some("language") if m.language.is_none() => m.language = Some(v),
                        Some("date") if m.published.is_none() => m.published = Some(v),
                        Some("series") if m.series.is_none() => m.series = Some(v),
                        Some("series_index") => m.series_index = v.parse().ok(),
                        _ => {}
                    }
                }
                let local = e.local_name();
                if is(&ns, RDF) && (local.as_ref() == "li" || local.as_ref() == "value") {
                    in_value = false;
                } else if (is(&ns, DC) && prop.as_deref().is_some_and(|p| p == local.as_ref()))
                    || (is(&ns, CALIBRE) && local.as_ref() == "series")
                {
                    prop = None;
                    in_value = false;
                } else if is(&ns, CALIBRE_SI) {
                    prop = Some("series".into());
                    in_value = false;
                }
            }
            Event::Eof => break,
            ev if in_value => value.extend(crate::xml::char_data(&ev)),
            _ => {}
        }
    }
    m
}

// --- writing ---

/// A PDF text string: plain bytes when ASCII, else UTF-16BE with a byte order mark (PDF 32000 §7.9.2.2).
fn pdf_text(s: &str) -> Object {
    if s.is_ascii() {
        Object::String(s.as_bytes().to_vec(), StringFormat::Literal)
    } else {
        let mut b = vec![0xfe, 0xff];
        for u in s.encode_utf16() {
            b.extend_from_slice(&u.to_be_bytes());
        }
        Object::String(b, StringFormat::Hexadecimal)
    }
}

pub fn write(src: &Path, dst: &Path, edit: &MetaEdit) -> anyhow::Result<()> {
    let mut inc = IncrementalDocument::load(src).map_err(|e| anyhow!("reading PDF: {e}"))?;
    let prev = inc.get_prev_documents();
    if prev.is_encrypted() {
        bail!("encrypted PDF: metadata not changed");
    }
    let root_id = prev.trailer.get(b"Root").and_then(Object::as_reference).map_err(|e| anyhow!("no catalog: {e}"))?;

    // info dictionary (indirect, inline in the trailer, or missing)
    let (info_ref, mut info) = match prev.trailer.get(b"Info") {
        Ok(Object::Reference(id)) => (Some(*id), prev.get_object(*id).and_then(Object::as_dict).cloned().unwrap_or_default()),
        Ok(Object::Dictionary(d)) => (None, d.clone()),
        _ => (None, Dictionary::new()),
    };
    info.set("Title", pdf_text(edit.title.trim()));
    if edit.authors.is_empty() {
        info.remove(b"Author");
    } else {
        info.set("Author", pdf_text(&edit.authors.join("; ")));
    }

    // XMP packet: rewrite the existing one, or start one
    let old_xmp = prev
        .get_object(root_id)
        .and_then(Object::as_dict)
        .ok()
        .and_then(|c| c.get(b"Metadata").ok())
        .and_then(|o| o.as_reference().ok())
        .and_then(|id| {
            let stream = prev.get_object(id).ok()?.as_stream().ok()?;
            let content = stream.decompressed_content().unwrap_or_else(|_| stream.content.clone());
            Some((id, String::from_utf8(content).ok()?))
        });
    let (xmp_id, xmp) = match &old_xmp {
        Some((id, text)) => match rewrite_xmp(text, edit) {
            Ok(x) => (Some(*id), x),
            Err(_) => (None, rewrite_xmp(EMPTY_XMP, edit)?), // unreadable packet: replace it
        },
        None => (None, rewrite_xmp(EMPTY_XMP, edit)?),
    };

    let doc = &mut inc.new_document;
    let info_id = info_ref.unwrap_or_else(|| doc.new_object_id());
    doc.set_object(info_id, Object::Dictionary(info));
    doc.trailer.set("Info", Object::Reference(info_id));

    let mut xmp_dict = Dictionary::new();
    xmp_dict.set("Type", Object::Name(b"Metadata".to_vec()));
    xmp_dict.set("Subtype", Object::Name(b"XML".to_vec()));
    let new_xmp_id = xmp_id.unwrap_or_else(|| doc.new_object_id());
    doc.set_object(new_xmp_id, Object::Stream(Stream::new(xmp_dict, xmp.into_bytes())));
    if xmp_id.is_none() {
        inc.opt_clone_object_to_new_document(root_id).map_err(|e| anyhow!("catalog: {e}"))?;
        let catalog = inc.new_document.get_object_mut(root_id).and_then(Object::as_dict_mut).map_err(|e| anyhow!("catalog: {e}"))?;
        catalog.set("Metadata", Object::Reference(new_xmp_id));
    }

    let mut out = BufWriter::new(File::create(dst)?);
    inc.save_to(&mut out).map_err(|e| anyhow!("writing PDF: {e}"))?;
    out.flush()?;
    drop(out);
    // what we wrote must read back (poppler, as the scanner reads it)
    let back = read(dst);
    if back.title.as_deref() != Some(edit.title.trim()) {
        bail!("the updated PDF does not read back (title {:?}); file left unchanged", back.title);
    }
    Ok(())
}

const EMPTY_XMP: &str = "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description rdf:about=\"\"/></rdf:RDF></x:xmpmeta>\n<?xpacket end=\"w\"?>";

/// The XMP properties for `edit`, with the prefixes declared by [`declare`].
fn xmp_block(edit: &MetaEdit) -> String {
    let mut s = format!(
        "<dc:title><rdf:Alt><rdf:li xml:lang=\"x-default\">{}</rdf:li></rdf:Alt></dc:title>",
        escape(edit.title.trim())
    );
    if !edit.authors.is_empty() {
        let lis: String = edit.authors.iter().map(|a| format!("<rdf:li>{}</rdf:li>", escape(a.trim()))).collect();
        s.push_str(&format!("<dc:creator><rdf:Seq>{lis}</rdf:Seq></dc:creator>"));
    }
    if let Some(l) = &edit.language {
        s.push_str(&format!("<dc:language><rdf:Bag><rdf:li>{}</rdf:li></rdf:Bag></dc:language>", escape(l)));
    }
    if let Some(d) = &edit.published {
        s.push_str(&format!("<dc:date><rdf:Seq><rdf:li>{}</rdf:li></rdf:Seq></dc:date>", escape(d)));
    }
    if let Some(series) = &edit.series {
        s.push_str(&format!("<calibre:series rdf:parseType=\"Resource\"><rdf:value>{}</rdf:value>", escape(series.name.trim())));
        if let Some(i) = series.index {
            s.push_str(&format!("<calibreSI:series_index>{}</calibreSI:series_index>", format_index(i)));
        }
        s.push_str("</calibre:series>");
    }
    s
}

/// Declares the prefixes `xmp_block` uses on the element that will hold it.
fn declare(e: &BytesStart) -> BytesStart<'static> {
    let mut start = e.clone().into_owned();
    let has = |k: &str| e.attributes().flatten().any(|a| a.key.as_ref() == k);
    for (k, v) in [
        ("xmlns:rdf", RDF),
        ("xmlns:dc", DC),
        ("xmlns:calibre", CALIBRE),
        ("xmlns:calibreSI", CALIBRE_SI),
    ] {
        if !has(k) {
            start.push_attribute((k, v));
        }
    }
    start
}

/// Is this property one `edit` replaces? (namespace-aware, any prefix)
fn replaced_prop(ns: &ResolveResult, local: &str, edit: &MetaEdit) -> bool {
    (is(ns, DC) && (matches!(local, "title" | "creator" | "date") || (local == "language" && edit.language.is_some())))
        || (is(ns, CALIBRE) && local == "series")
}

/// Replaces our properties in an XMP packet, keeping every other one (xmp:CreateDate, pdf:Producer,
/// xmpMM ids…). The new values go into the first `rdf:Description`.
pub fn rewrite_xmp(xml: &str, edit: &MetaEdit) -> anyhow::Result<String> {
    let mut r = crate::xml::ns_reader(xml);
    let mut w = Writer::new(Vec::new());
    let mut skip_depth = 0usize;
    let mut desc_depth: Option<usize> = None; // depth of the rdf:Description we are in
    let mut depth = 0usize;
    let mut inserted = false;
    loop {
        let (ns, ev) = r.read_resolved_event().context("XMP is not well-formed")?;
        if skip_depth > 0 {
            match &ev {
                Event::Start(_) => skip_depth += 1,
                Event::End(_) => skip_depth -= 1,
                Event::Eof => bail!("XMP ends inside an element"),
                _ => {}
            }
            continue;
        }
        let is_desc = |e: &BytesStart| is(&ns, RDF) && e.local_name().as_ref() == "Description";
        match &ev {
            Event::Start(e) => {
                // a direct child of rdf:Description is a property
                if desc_depth == Some(depth) && replaced_prop(&ns, e.local_name().as_ref(), edit) {
                    skip_depth = 1;
                    continue;
                }
                depth += 1;
                if is_desc(e) {
                    desc_depth = Some(depth);
                    if !inserted {
                        w.write_event(Event::Start(declare(e)))?;
                        w.get_mut().write_all(xmp_block(edit).as_bytes())?;
                        inserted = true;
                        continue;
                    }
                }
            }
            Event::Empty(e) => {
                if desc_depth == Some(depth) && replaced_prop(&ns, e.local_name().as_ref(), edit) {
                    continue;
                }
                if is_desc(e) && !inserted {
                    let start = declare(e);
                    let end = start.to_end().into_owned();
                    w.write_event(Event::Start(start))?;
                    w.get_mut().write_all(xmp_block(edit).as_bytes())?;
                    w.write_event(Event::End(end))?;
                    inserted = true;
                    continue;
                }
            }
            Event::End(_) => {
                if desc_depth == Some(depth) {
                    desc_depth = None;
                }
                depth = depth.saturating_sub(1);
            }
            Event::Eof => break,
            _ => {}
        }
        w.write_event(ev)?;
    }
    if !inserted {
        bail!("XMP packet has no rdf:Description");
    }
    String::from_utf8(w.into_inner()).context("rewritten XMP is not UTF-8")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meta_write::tests::{edit, tmpdir};
    use crate::meta_write::{Series, write as write_meta};
    use std::fs;

    pub fn tiny_pdf(title: &str, xmp: Option<&str>) -> Vec<u8> {
        let content = "0 0 1 rg 20 20 160 260 re f";
        let mut objs = vec![
            if xmp.is_some() { "<< /Type /Catalog /Pages 2 0 R /Metadata 6 0 R >>".to_string() } else { "<< /Type /Catalog /Pages 2 0 R >>".to_string() },
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /Contents 4 0 R >>".to_string(),
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
            format!("<< /Title ({title}) /Producer (test) /CreationDate (D:20200101000000Z) >>"),
        ];
        if let Some(x) = xmp {
            objs.push(format!("<< /Type /Metadata /Subtype /XML /Length {} >>\nstream\n{x}\nendstream", x.len()));
        }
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

    const OLD_XMP: &str = "<?xpacket begin='' id='W5M0MpCehiHzreSzNTczkc9d'?><x:xmpmeta xmlns:x='adobe:ns:meta/'><rdf:RDF xmlns:rdf='http://www.w3.org/1999/02/22-rdf-syntax-ns#'><rdf:Description rdf:about='' xmlns:d='http://purl.org/dc/elements/1.1/' xmlns:xmp='http://ns.adobe.com/xap/1.0/' xmp:CreateDate='2020-01-01'><d:title><rdf:Alt><rdf:li xml:lang='x-default'>157732_Print.indd</rdf:li></rdf:Alt></d:title><d:creator><rdf:Seq><rdf:li>Wrong</rdf:li></rdf:Seq></d:creator><d:format>application/pdf</d:format></rdf:Description></rdf:RDF></x:xmpmeta><?xpacket end='w'?>";

    fn have_poppler() -> bool {
        std::process::Command::new("pdfinfo").arg("-v").output().is_ok()
    }

    #[test]
    fn xmp_rewrite_is_namespace_aware_and_keeps_the_rest() {
        let e = MetaEdit {
            published: Some("1952".into()),
            series: Some(Series { name: "Vakıf".into(), index: Some(2.0) }),
            ..edit("Vakıf ve İmparatorluk", &["Isaac Asimov"])
        };
        let out = rewrite_xmp(OLD_XMP, &e).unwrap();
        assert!(!out.contains("157732") && !out.contains("Wrong"), "{out}");
        assert!(out.contains("xmp:CreateDate='2020-01-01'") && out.contains("<d:format>"), "other properties kept: {out}");
        let m = parse_xmp(&out);
        assert_eq!(m.title.as_deref(), Some("Vakıf ve İmparatorluk"));
        assert_eq!(m.authors, vec!["Isaac Asimov".to_string()]);
        assert_eq!(m.published.as_deref(), Some("1952"));
        assert_eq!(m.series.as_deref(), Some("Vakıf"));
        assert_eq!(m.series_index, Some(2.0));
        // and again: no duplicates, series removed
        let out2 = rewrite_xmp(&out, &edit("Vakıf ve İmparatorluk", &["Isaac Asimov", "B"])).unwrap();
        let m2 = parse_xmp(&out2);
        assert_eq!(m2.authors.len(), 2);
        assert_eq!((m2.series, m2.published), (None, None));
        assert_eq!(out2.matches("x-default").count(), 1);
    }

    #[test]
    fn xmp_values_with_references() {
        let xmp = OLD_XMP.replace("157732_Print.indd", "Tom &amp; Jerry &#8212; <![CDATA[<2>]]>");
        assert_eq!(parse_xmp(&xmp).title.as_deref(), Some("Tom & Jerry \u{2014} <2>"));
    }

    /// XMP comes out of untrusted PDFs: hostile packets end in an error or an empty result.
    #[test]
    fn hostile_xmp_fails_cleanly() {
        // a flood of namespace declarations (unbounded in older quick-xml)
        let decls: String = (0..50_000).map(|i| format!(" xmlns:p{i}='urn:x:{i}'")).collect();
        let flood = OLD_XMP.replace("<x:xmpmeta ", &format!("<x:xmpmeta{decls} "));
        assert_eq!(parse_xmp(&flood), PdfMeta::default());
        assert!(rewrite_xmp(&flood, &edit("T", &["A"])).is_err());
        for bad in ["<x:xmpmeta xmlns:x='adobe:ns:meta/'><rdf:RDF>", "<a><b></a>", "<a xmlns:rdf=>", "\u{0}<<<>>>", ""] {
            let _ = parse_xmp(bad);
            assert!(rewrite_xmp(bad, &edit("T", &["A"])).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn reads_info_when_xmp_is_missing_and_skips_junk() {
        let info = "Title:           Microsoft Word - kitap.doc\nAuthor:          Ayn Rand; Leonard Peikoff\n";
        let m = combine(info, "");
        assert_eq!(m.title, None);
        assert_eq!(m.authors, vec!["Ayn Rand".to_string(), "Leonard Peikoff".to_string()]);
        let m = combine("Title:           Real Title\n", OLD_XMP);
        assert_eq!(m.title.as_deref(), Some("Real Title"), "XMP title is junk (.indd): info title used");
        assert_eq!(m.authors, vec!["Wrong".to_string()], "XMP authors win");
    }

    #[test]
    fn pdf_incremental_update() {
        let d = tmpdir("pdf");
        for (name, xmp) in [("with-xmp.pdf", Some(OLD_XMP)), ("plain.pdf", None)] {
            let p = d.join(name);
            let original = tiny_pdf("157732_Print.indd", xmp);
            fs::write(&p, &original).unwrap();
            let e = MetaEdit {
                language: Some("tr".into()),
                published: Some("1952".into()),
                series: Some(Series { name: "Vakıf".into(), index: Some(2.0) }),
                ..edit("Vakıf ve İmparatorluk", &["Isaac Asimov"])
            };
            let res = write_meta(&p, "pdf", &e);
            if !have_poppler() {
                assert!(res.is_err(), "without poppler the read-back check refuses");
                continue;
            }
            res.unwrap();
            let after = fs::read(&p).unwrap();
            assert!(after.starts_with(&original), "original bytes untouched");
            let doc = lopdf::Document::load(&p).unwrap();
            let info = doc.get_object(doc.trailer.get(b"Info").unwrap().as_reference().unwrap()).unwrap().as_dict().unwrap();
            assert_eq!(info.get(b"Producer").unwrap().as_str().unwrap(), b"test", "other info kept");
            assert!(info.get(b"CreationDate").is_ok(), "creation date untouched");
            let m = read(&p);
            assert_eq!(m.title.as_deref(), Some("Vakıf ve İmparatorluk"), "{name}");
            assert_eq!(m.authors, vec!["Isaac Asimov".to_string()]);
            assert_eq!((m.language.as_deref(), m.published.as_deref()), (Some("tr"), Some("1952")));
            assert_eq!((m.series.as_deref(), m.series_index), (Some("Vakıf"), Some(2.0)));
            // a second edit stacks another update on top
            write_meta(&p, "pdf", &edit("Vakıf ve İmparatorluk", &[])).unwrap();
            let m = read(&p);
            assert!(m.authors.is_empty() && m.series.is_none() && m.published.is_none());
            assert_eq!(m.language.as_deref(), Some("tr"));
        }
        fs::remove_dir_all(&d).ok();
    }
}

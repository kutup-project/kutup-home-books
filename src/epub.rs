//! Reading metadata and the cover out of an EPUB (zip + OPF), plus the file hashes.
//!
//! Cover detection order (see docs/protocols.md §6): EPUB3 `properties="cover-image"`,
//! EPUB2 `<meta name="cover">`, item id `cover-image`, guide `type=cover` (XHTML → first image),
//! first spine item if it is an image, any image item named like "cover".

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use anyhow::{Context, bail};
use md5::{Digest as _, Md5};
use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};
use sha2::Sha256;

/// Largest OPF / container / cover-page we parse.
const MAX_XML: u64 = 8 * 1024 * 1024;
/// Largest cover image we decode.
const MAX_IMAGE: u64 = 32 * 1024 * 1024;

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Meta {
    pub title: Option<String>,
    pub authors: Vec<String>,
    /// "Shelley, Mary" from `opf:file-as` / `refines … file-as`, parallel to `authors`
    pub author_sort: Vec<Option<String>>,
    pub language: Option<String>,
    pub publisher: Option<String>,
    pub description: Option<String>,
    pub published: Option<String>,
    pub identifier: Option<String>,
    pub series: Option<String>,
    pub series_index: Option<f64>,
    pub subjects: Vec<String>,
    pub spine_count: Option<i64>,
    pub fixed_layout: bool,
}

pub struct Parsed {
    pub meta: Meta,
    pub cover: Option<Vec<u8>>,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// KOReader's `util.partialMD5`: 1 KiB samples at 0, 1K, 4K, 16K … 1G (lowercase hex).
pub fn partial_md5(path: &Path) -> std::io::Result<String> {
    let mut f = File::open(path)?;
    let mut ctx = Md5::new();
    let mut buf = [0u8; 1024];
    for i in -1i32..=10 {
        let off = if i < 0 { 0 } else { 1024u64 << (2 * i) };
        f.seek(SeekFrom::Start(off))?;
        let mut n = 0;
        while n < buf.len() {
            let r = f.read(&mut buf[n..])?;
            if r == 0 {
                break;
            }
            n += r;
        }
        if n == 0 {
            break;
        }
        ctx.update(&buf[..n]);
    }
    Ok(hex(&ctx.finalize()))
}

pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut f = File::open(path)?;
    let mut h = Sha256::new();
    std::io::copy(&mut f, &mut h)?;
    Ok(hex(&h.finalize()))
}

/// One XML element, flattened: its own and its parent's local name, attributes and direct text.
#[derive(Debug, Default)]
struct El {
    name: String,
    parent: String,
    attrs: HashMap<String, String>,
    text: String,
}

impl El {
    fn attr(&self, k: &str) -> Option<&str> {
        self.attrs.get(k).map(String::as_str)
    }
}

fn local(qname: &[u8]) -> String {
    let s = String::from_utf8_lossy(qname);
    s.rsplit(':').next().unwrap_or_default().to_ascii_lowercase()
}

fn element(e: &BytesStart, parent: &str) -> El {
    let mut attrs = HashMap::new();
    for a in e.attributes().flatten() {
        let k = local(a.key.as_ref());
        let v = a
            .unescape_value()
            .map(|c| c.into_owned())
            .unwrap_or_else(|_| String::from_utf8_lossy(&a.value).into_owned());
        attrs.entry(k).or_insert(v);
    }
    El { name: local(e.name().as_ref()), parent: parent.to_string(), attrs, text: String::new() }
}

/// Flat list of all elements in document order (no entity expansion, no DTDs).
fn flatten(xml: &str) -> anyhow::Result<Vec<El>> {
    let mut r = Reader::from_str(xml);
    r.config_mut().trim_text(false);
    let mut out: Vec<El> = Vec::new();
    let mut stack: Vec<usize> = Vec::new();
    loop {
        match r.read_event()? {
            Event::Start(e) => {
                let parent = stack.last().map(|&i| out[i].name.clone()).unwrap_or_default();
                out.push(element(&e, &parent));
                stack.push(out.len() - 1);
            }
            Event::Empty(e) => {
                let parent = stack.last().map(|&i| out[i].name.clone()).unwrap_or_default();
                out.push(element(&e, &parent));
            }
            Event::End(_) => {
                stack.pop();
            }
            Event::Text(t) => {
                if let Some(&i) = stack.last() {
                    let s = t.unescape().map(|c| c.into_owned()).unwrap_or_default();
                    out[i].text.push_str(&s);
                }
            }
            Event::CData(t) => {
                if let Some(&i) = stack.last() {
                    out[i].text.push_str(&String::from_utf8_lossy(&t));
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(out)
}

fn read_entry<R: Read + Seek>(zip: &mut zip::ZipArchive<R>, name: &str, max: u64) -> anyhow::Result<Vec<u8>> {
    let idx = zip
        .index_for_name(name)
        .or_else(|| {
            let lower = name.to_lowercase();
            (0..zip.len()).find(|&i| zip.name_for_index(i).is_some_and(|n| n.to_lowercase() == lower))
        })
        .with_context(|| format!("{name} not in archive"))?;
    let f = zip.by_index(idx)?;
    if f.size() > max {
        bail!("{name} is too large");
    }
    let mut buf = Vec::with_capacity(f.size() as usize);
    f.take(max + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > max {
        bail!("{name} is too large");
    }
    Ok(buf)
}

fn read_text<R: Read + Seek>(zip: &mut zip::ZipArchive<R>, name: &str) -> anyhow::Result<String> {
    let b = read_entry(zip, name, MAX_XML)?;
    let s = String::from_utf8_lossy(&b).into_owned();
    Ok(s.trim_start_matches('\u{feff}').to_string())
}

/// Resolves `href` (percent-encoded, maybe with `../`) against the directory of `base`.
fn resolve(base: &str, href: &str) -> String {
    let href = href.split('#').next().unwrap_or_default();
    let decoded = percent_encoding::percent_decode_str(href).decode_utf8_lossy().into_owned();
    let mut parts: Vec<&str> = match base.rfind('/') {
        Some(i) => base[..i].split('/').filter(|s| !s.is_empty()).collect(),
        None => Vec::new(),
    };
    for seg in decoded.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    parts.join("/")
}

fn clean(s: &str) -> Option<String> {
    let t = s.split_whitespace().collect::<Vec<_>>().join(" ");
    (!t.is_empty()).then_some(t)
}

fn is_raster(media_type: &str, href: &str) -> bool {
    let m = media_type.to_ascii_lowercase();
    if m.starts_with("image/") && !m.contains("svg") {
        return true;
    }
    let h = href.to_ascii_lowercase();
    m.is_empty() && [".jpg", ".jpeg", ".png", ".gif", ".webp"].iter().any(|e| h.ends_with(e))
}

pub fn parse(path: &Path) -> anyhow::Result<Parsed> {
    let file = File::open(path)?;
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(file)).context("not a zip file")?;

    let container = read_text(&mut zip, "META-INF/container.xml")?;
    let opf_path = flatten(&container)?
        .into_iter()
        .find(|e| e.name == "rootfile" && e.attr("full-path").is_some())
        .and_then(|e| e.attrs.get("full-path").cloned())
        .context("no rootfile in container.xml")?;
    let opf = flatten(&read_text(&mut zip, &opf_path)?)?;

    let mut meta = Meta::default();
    // EPUB3 "refines": id -> [(property, value)]
    let mut refines: HashMap<String, Vec<(String, String)>> = HashMap::new();
    for e in opf.iter().filter(|e| e.name == "meta") {
        if let (Some(r), Some(p)) = (e.attr("refines"), e.attr("property")) {
            refines
                .entry(r.trim_start_matches('#').to_string())
                .or_default()
                .push((p.to_string(), e.text.trim().to_string()));
        }
    }
    let refined_all = |id: Option<&str>, prop: &str| -> Vec<String> {
        id.and_then(|id| refines.get(id))
            .map(|v| v.iter().filter(|(p, _)| p == prop).map(|(_, v)| v.clone()).collect())
            .unwrap_or_default()
    };
    let refined = |id: Option<&str>, prop: &str| -> Option<String> { refined_all(id, prop).into_iter().next() };

    let mut cover_meta_id = None;
    for e in opf.iter().filter(|e| e.parent == "metadata" || e.parent == "dc-metadata") {
        let text = || clean(&e.text);
        match e.name.as_str() {
            "title" if meta.title.is_none() => meta.title = text(),
            "creator" => {
                // a creator may have several roles (Standard Ebooks: ann, aut, dto …)
                let mut roles = refined_all(e.attr("id"), "role");
                if let Some(r) = e.attr("role") {
                    roles.push(r.to_string());
                }
                if (roles.is_empty() || roles.iter().any(|r| r.trim() == "aut"))
                    && let Some(n) = text()
                    && !meta.authors.contains(&n)
                {
                    let file_as = e.attr("file-as").map(str::to_string).or_else(|| refined(e.attr("id"), "file-as"));
                    meta.authors.push(n);
                    meta.author_sort.push(file_as.and_then(|f| clean(&f)));
                }
            }
            "language" if meta.language.is_none() => meta.language = text(),
            "publisher" if meta.publisher.is_none() => meta.publisher = text(),
            "description" if meta.description.is_none() => meta.description = e.text.trim().to_string().into(),
            "date" if meta.published.is_none() => meta.published = text(),
            "identifier" => {
                let t = text();
                let isbn = t.as_deref().is_some_and(|v| v.to_ascii_lowercase().contains("isbn"))
                    || e.attr("scheme").is_some_and(|s| s.eq_ignore_ascii_case("isbn"));
                if meta.identifier.is_none() || isbn {
                    meta.identifier = t;
                }
            }
            "subject" => {
                if let Some(s) = text()
                    && !meta.subjects.contains(&s)
                {
                    meta.subjects.push(s);
                }
            }
            "meta" => {
                let name = e.attr("name").unwrap_or_default();
                let content = e.attr("content").unwrap_or_default();
                match name {
                    "cover" => cover_meta_id = Some(content.to_string()),
                    "calibre:series" => meta.series = clean(content),
                    "calibre:series_index" => meta.series_index = content.trim().parse().ok(),
                    _ => {}
                }
                match e.attr("property") {
                    Some("belongs-to-collection") if meta.series.is_none() => {
                        let id = e.attr("id");
                        let kind = refined(id, "collection-type");
                        if kind.as_deref().is_none_or(|k| k == "series") {
                            meta.series = text();
                            meta.series_index = refined(id, "group-position").and_then(|p| p.trim().parse().ok());
                        }
                    }
                    Some("rendition:layout") => meta.fixed_layout = e.text.trim() == "pre-paginated",
                    _ => {}
                }
            }
            _ => {}
        }
    }
    if meta.description.as_deref().is_some_and(str::is_empty) {
        meta.description = None;
    }

    // manifest: id -> (href resolved against the OPF, media type, properties)
    let items: Vec<(String, String, String, String)> = opf
        .iter()
        .filter(|e| e.name == "item" && e.parent == "manifest")
        .filter_map(|e| {
            Some((
                e.attr("id").unwrap_or_default().to_string(),
                resolve(&opf_path, e.attr("href")?),
                e.attr("media-type").unwrap_or_default().to_string(),
                e.attr("properties").unwrap_or_default().to_string(),
            ))
        })
        .collect();
    let spine: Vec<&str> = opf
        .iter()
        .filter(|e| e.name == "itemref" && e.parent == "spine")
        .filter_map(|e| e.attr("idref"))
        .collect();
    meta.spine_count = Some(spine.len() as i64);
    let by_id = |id: &str| items.iter().find(|i| i.0 == id);

    let mut candidates: Vec<String> = Vec::new();
    if let Some(i) = items.iter().find(|i| i.3.split_whitespace().any(|p| p == "cover-image")) {
        candidates.push(i.1.clone());
    }
    if let Some(i) = cover_meta_id.as_deref().and_then(by_id)
        && is_raster(&i.2, &i.1)
    {
        candidates.push(i.1.clone());
    }
    if let Some(i) = by_id("cover-image") {
        candidates.push(i.1.clone());
    }
    if let Some(g) = opf
        .iter()
        .find(|e| e.name == "reference" && e.attr("type").is_some_and(|t| t.split_whitespace().any(|t| t == "cover")))
        .and_then(|e| e.attr("href"))
    {
        let page = resolve(&opf_path, g);
        if [".jpg", ".jpeg", ".png", ".gif", ".webp"].iter().any(|x| page.to_lowercase().ends_with(x)) {
            candidates.push(page);
        } else if let Ok(xhtml) = read_text(&mut zip, &page)
            && let Ok(els) = flatten(&xhtml)
            && let Some(src) = els.iter().find_map(|e| match e.name.as_str() {
                "img" => e.attr("src"),
                "image" => e.attr("href"),
                _ => None,
            })
        {
            candidates.push(resolve(&page, src));
        }
    }
    if let Some(i) = spine.first().and_then(|id| by_id(id))
        && is_raster(&i.2, &i.1)
    {
        candidates.push(i.1.clone());
    }
    if let Some(i) = items.iter().find(|i| is_raster(&i.2, &i.1) && i.1.to_lowercase().contains("cover")) {
        candidates.push(i.1.clone());
    }

    let mut cover = None;
    for c in candidates {
        if let Ok(b) = read_entry(&mut zip, &c, MAX_IMAGE)
            && image::guess_format(&b).is_ok()
        {
            cover = Some(b);
            break;
        }
    }
    Ok(Parsed { meta, cover })
}

/// Cover (max 600×900) and thumbnail (max 240×360) as JPEG.
pub fn render_covers(img: &[u8]) -> anyhow::Result<(Vec<u8>, Vec<u8>)> {
    let decoded = image::load_from_memory(img).context("decoding cover")?;
    let enc = |w: u32, h: u32| -> anyhow::Result<Vec<u8>> {
        let small = if decoded.width() > w || decoded.height() > h { decoded.thumbnail(w, h) } else { decoded.clone() };
        let rgb = small.to_rgb8();
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85).encode_image(&rgb)?;
        Ok(out)
    };
    Ok((enc(600, 900)?, enc(240, 360)?))
}

/// Title from a file name: "Author - Title.epub" → "Author - Title" with '_' as spaces.
pub fn title_from_path(path: &Path) -> String {
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    clean(&stem.replace('_', " ")).unwrap_or(stem)
}

/// "The Name of the Wind" → "name of the wind" (sorting key; English and a few common articles).
pub fn sort_title(title: &str) -> String {
    let t = title.trim().to_lowercase();
    for a in ["the ", "a ", "an "] {
        if let Some(rest) = t.strip_prefix(a) {
            return rest.to_string();
        }
    }
    t
}

/// "Ursula K. Le Guin" → "Le Guin, Ursula K." (best effort; names with a comma stay as they are).
pub fn sort_name(name: &str) -> String {
    if name.contains(',') {
        return name.to_string();
    }
    let parts: Vec<&str> = name.split_whitespace().collect();
    match parts.len() {
        0 | 1 => name.to_string(),
        n => {
            let particles = ["le", "la", "de", "van", "von", "der", "da", "di", "du"];
            let mut first_last = n - 1;
            while first_last > 1 && particles.contains(&parts[first_last - 1].to_lowercase().as_str()) {
                first_last -= 1;
            }
            format!("{}, {}", parts[first_last..].join(" "), parts[..first_last].join(" "))
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::io::Write;

    /// Builds a small EPUB3 in memory (used by other modules' tests too).
    pub fn sample_epub(title: &str, author: &str) -> Vec<u8> {
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut z = zip::ZipWriter::new(&mut buf);
            let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
            z.start_file("mimetype", stored).unwrap();
            z.write_all(b"application/epub+zip").unwrap();
            z.start_file("META-INF/container.xml", stored).unwrap();
            z.write_all(br#"<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#).unwrap();
            z.start_file("OEBPS/content.opf", stored).unwrap();
            let opf = format!(
                r##"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
 <metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
  <dc:identifier id="uid">urn:isbn:9780000000001</dc:identifier>
  <dc:title>{title}</dc:title>
  <dc:creator id="c1">{author}</dc:creator>
  <meta refines="#c1" property="role" scheme="marc:relators">ann</meta>
  <meta refines="#c1" property="role" scheme="marc:relators">aut</meta>
  <meta refines="#c1" property="file-as">Sorted, Name</meta>
  <dc:creator opf:role="ill">An Illustrator</dc:creator>
  <dc:language>tr</dc:language>
  <dc:subject>Fantasy</dc:subject>
  <dc:description>&lt;p&gt;A &amp;amp; B&lt;/p&gt;</dc:description>
  <meta name="calibre:series" content="Earthsea"/>
  <meta name="calibre:series_index" content="2"/>
 </metadata>
 <manifest>
  <item id="ch1" href="Text/ch%201.xhtml" media-type="application/xhtml+xml"/>
  <item id="img" href="Images/cover.png" media-type="image/png" properties="cover-image"/>
 </manifest>
 <spine><itemref idref="ch1"/></spine>
</package>"##
            );
            z.write_all(opf.as_bytes()).unwrap();
            z.start_file("OEBPS/Text/ch 1.xhtml", stored).unwrap();
            z.write_all(b"<html xmlns=\"http://www.w3.org/1999/xhtml\"><body><p>Hello</p></body></html>").unwrap();
            z.start_file("OEBPS/Images/cover.png", stored).unwrap();
            let img = image::RgbImage::from_pixel(30, 40, image::Rgb([200, 30, 30]));
            let mut png = Vec::new();
            image::DynamicImage::ImageRgb8(img)
                .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
                .unwrap();
            z.write_all(&png).unwrap();
            z.finish().unwrap();
        }
        buf.into_inner()
    }

    #[test]
    fn parses_metadata_and_cover() {
        let dir = std::env::temp_dir().join(format!("kb-epub-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("b.epub");
        std::fs::write(&p, sample_epub("Kırmızı Kitap", "Ursula K. Le Guin")).unwrap();
        let parsed = parse(&p).unwrap();
        let m = parsed.meta;
        assert_eq!(m.title.as_deref(), Some("Kırmızı Kitap"));
        assert_eq!(m.authors, vec!["Ursula K. Le Guin".to_string()]);
        assert_eq!(m.author_sort, vec![Some("Sorted, Name".to_string())]);
        assert_eq!(m.language.as_deref(), Some("tr"));
        assert_eq!(m.series.as_deref(), Some("Earthsea"));
        assert_eq!(m.series_index, Some(2.0));
        assert_eq!(m.identifier.as_deref(), Some("urn:isbn:9780000000001"));
        assert_eq!(m.subjects, vec!["Fantasy".to_string()]);
        assert_eq!(m.description.as_deref(), Some("<p>A &amp; B</p>"));
        assert_eq!(m.spine_count, Some(1));
        let cover = parsed.cover.expect("cover");
        let (c, t) = render_covers(&cover).unwrap();
        assert!(c.starts_with(&[0xff, 0xd8]) && t.starts_with(&[0xff, 0xd8]));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn partial_md5_matches_koreader() {
        // small file: only the sample at offset 0 is read → plain md5 of the file
        let dir = std::env::temp_dir().join(format!("kb-md5-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("x.bin");
        std::fs::write(&p, b"hello").unwrap();
        assert_eq!(partial_md5(&p).unwrap(), "5d41402abc4b2a76b9719d911017c592");
        // 5000 bytes: samples at 0 (1024 B), 1024 (1024 B), 4096 (904 B)
        let data: Vec<u8> = (0..5000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&p, &data).unwrap();
        let mut h = Md5::new();
        h.update(&data[0..1024]);
        h.update(&data[1024..2048]);
        h.update(&data[4096..5000]);
        assert_eq!(partial_md5(&p).unwrap(), hex(&h.finalize()));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn helpers() {
        assert_eq!(resolve("OEBPS/content.opf", "Text/ch%201.xhtml#x"), "OEBPS/Text/ch 1.xhtml");
        assert_eq!(resolve("OEBPS/Text/c.xhtml", "../Images/a.jpg"), "OEBPS/Images/a.jpg");
        assert_eq!(resolve("content.opf", "a.jpg"), "a.jpg");
        assert_eq!(sort_name("Ursula K. Le Guin"), "Le Guin, Ursula K.");
        assert_eq!(sort_name("Orhan Pamuk"), "Pamuk, Orhan");
        assert_eq!(sort_name("Tolkien, J.R.R."), "Tolkien, J.R.R.");
        assert_eq!(sort_title("The Hobbit"), "hobbit");
        assert_eq!(title_from_path(Path::new("/x/Some_Book  Name.pdf")), "Some Book Name");
    }
}

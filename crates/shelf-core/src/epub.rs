//! Reading EPUB files: the package metadata, the manifest and the reading-order documents.

use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use anyhow::{Context, Result, anyhow};
use quick_xml::events::attributes::Attribute;
use quick_xml::{Reader, XmlVersion};
use quick_xml::events::{BytesStart, Event};
use zip::ZipArchive;

use crate::metadata::Metadata;

/// An open EPUB container.
pub struct Epub {
    zip: ZipArchive<File>,
    metadata: Metadata,
    /// Archive paths of the spine documents, in reading order.
    spine: Vec<String>,
    items: Vec<Item>,
    cover: Option<String>,
}

/// One file the package lists.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// Path inside the archive.
    pub path: String,
    pub media_type: String,
}

impl Epub {
    pub fn open(path: &Path) -> Result<Epub> {
        let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
        let mut zip = ZipArchive::new(file).context("not a zip archive")?;
        let container = read_entry(&mut zip, "META-INF/container.xml")?;
        let opf_path = rootfile(&container).ok_or_else(|| anyhow!("container.xml names no package"))?;
        let opf = read_entry(&mut zip, &opf_path)?;
        let package = parse_opf(&opf)?;
        let base = opf_path.rsplit_once('/').map(|(dir, _)| format!("{dir}/")).unwrap_or_default();
        let spine = package
            .spine
            .iter()
            .filter_map(|idref| package.manifest.get(idref))
            .map(|item| resolve(&base, &item.href))
            .collect();
        let cover = package.cover_id.as_ref().and_then(|id| package.manifest.get(id)).map(|item| resolve(&base, &item.href));
        let mut items: Vec<Item> = package
            .manifest
            .values()
            .map(|item| Item { path: resolve(&base, &item.href), media_type: item.media_type.clone() })
            .collect();
        items.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(Epub { zip, metadata: package.metadata, spine, items, cover })
    }

    pub fn metadata(&self) -> &Metadata {
        &self.metadata
    }

    /// The XHTML source of each spine document, in reading order.
    pub fn spine_documents(&mut self) -> Result<Vec<String>> {
        let paths = self.spine.clone();
        paths.iter().map(|p| read_entry(&mut self.zip, p)).collect()
    }

    /// Archive paths of the spine documents, in reading order.
    pub fn spine(&self) -> &[String] {
        &self.spine
    }

    /// Every file in the manifest, sorted by path.
    pub fn items(&self) -> &[Item] {
        &self.items
    }

    /// Archive path of the cover image, when the package names one.
    pub fn cover(&self) -> Option<&str> {
        self.cover.as_deref()
    }

    /// The bytes of the archive file at `path`.
    pub fn read(&mut self, path: &str) -> Result<Vec<u8>> {
        let mut entry = self.zip.by_name(path).with_context(|| format!("missing {path}"))?;
        let mut out = Vec::new();
        entry.read_to_end(&mut out).with_context(|| format!("reading {path}"))?;
        Ok(out)
    }
}

/// The archive path an `href` in the document at `doc` points to, without any `#fragment`.
pub fn resolve_href(doc: &str, href: &str) -> String {
    let base = doc.rsplit_once('/').map(|(dir, _)| format!("{dir}/")).unwrap_or_default();
    resolve(&base, href)
}

fn read_entry(zip: &mut ZipArchive<File>, name: &str) -> Result<String> {
    let mut entry = zip.by_name(name).with_context(|| format!("missing {name}"))?;
    let mut out = String::new();
    entry.read_to_string(&mut out).with_context(|| format!("reading {name}"))?;
    Ok(out)
}

/// Join an href relative to the package directory, decoding `%20` style escapes and `..`.
fn resolve(base: &str, href: &str) -> String {
    let href = href.split('#').next().unwrap_or(href);
    let mut parts: Vec<&str> = base.split('/').filter(|p| !p.is_empty()).collect();
    for seg in href.split('/') {
        match seg {
            "." | "" => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    percent_decode(&parts.join("/"))
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len()
            && let Some(b) = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(b);
                i += 3;
                continue;
            }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn attr(e: &BytesStart, name: &str) -> Option<String> {
    e.attributes()
        .flatten()
        .find(|a| a.key.local_name().as_ref() == name)
        .map(|a| attr_value(&a))
}

/// An attribute's value with entities resolved, or the raw value when it holds a bad one.
fn attr_value(a: &Attribute) -> String {
    a.normalized_value(XmlVersion::Implicit1_0).map_or_else(|_| a.value.to_string(), |v| v.into_owned())
}

fn rootfile(container: &str) -> Option<String> {
    let mut reader = Reader::from_str(container);
    loop {
        match reader.read_event() {
            Ok(Event::Start(e) | Event::Empty(e)) if e.local_name().as_ref() == "rootfile" => {
                return attr(&e, "full-path");
            }
            Ok(Event::Eof) | Err(_) => return None,
            _ => {}
        }
    }
}

struct Package {
    metadata: Metadata,
    manifest: HashMap<String, ManifestEntry>,
    spine: Vec<String>,
    cover_id: Option<String>,
}

struct ManifestEntry {
    href: String,
    media_type: String,
}

/// One `<dc:*>` or `<meta>` element under `<metadata>`, with its text.
struct MetaElement {
    name: String,
    attrs: HashMap<String, String>,
    text: String,
}

#[derive(Default)]
struct OpfParser {
    manifest: HashMap<String, ManifestEntry>,
    /// The item marked `properties="cover-image"` (EPUB 3).
    cover_item: Option<String>,
    spine: Vec<String>,
    elements: Vec<MetaElement>,
    in_metadata: bool,
    open: Option<MetaElement>,
}

impl OpfParser {
    fn start(&mut self, e: &BytesStart, empty: bool) {
        let name = e.local_name().as_ref().to_string();
        match name.as_str() {
            "metadata" => self.in_metadata = !empty,
            "item" => {
                if let (Some(id), Some(href)) = (attr(e, "id"), attr(e, "href")) {
                    if attr(e, "properties").is_some_and(|p| p.split_whitespace().any(|p| p == "cover-image")) {
                        self.cover_item = Some(id.clone());
                    }
                    let media_type = attr(e, "media-type").unwrap_or_default();
                    self.manifest.insert(id, ManifestEntry { href, media_type });
                }
            }
            "itemref" => self.spine.extend(attr(e, "idref")),
            _ if self.in_metadata => {
                let attrs = e
                    .attributes()
                    .flatten()
                    .map(|a| {
                        let value = attr_value(&a);
                        (a.key.local_name().as_ref().to_string(), value)
                    })
                    .collect();
                let el = MetaElement { name, attrs, text: String::new() };
                if empty {
                    self.elements.push(el);
                } else {
                    self.open = Some(el);
                }
            }
            _ => {}
        }
    }

    fn text(&mut self, t: &str) {
        if let Some(el) = self.open.as_mut() {
            el.text.push_str(t);
        }
    }

    fn end(&mut self, local_name: &str) {
        if local_name == "metadata" {
            self.in_metadata = false;
        } else if let Some(el) = self.open.take() {
            self.elements.push(el);
        }
    }
}

fn parse_opf(opf: &str) -> Result<Package> {
    let mut reader = Reader::from_str(opf);
    let mut p = OpfParser::default();
    loop {
        match reader.read_event().context("malformed package document")? {
            Event::Start(e) => p.start(&e, false),
            Event::Empty(e) => p.start(&e, true),
            Event::Text(t) => p.text(&t.xml10_content()),
            Event::GeneralRef(r) => p.text(&general_ref(&r)),
            Event::CData(t) => p.text(&t),
            Event::End(e) => p.end(e.local_name().as_ref()),
            Event::Eof => break,
            _ => {}
        }
    }
    // EPUB 2 names the cover with `<meta name="cover" content="item id">`.
    let cover_id = p.cover_item.or_else(|| {
        p.elements
            .iter()
            .find(|el| el.name == "meta" && el.attrs.get("name").map(String::as_str) == Some("cover"))
            .and_then(|el| el.attrs.get("content").cloned())
    });
    Ok(Package { metadata: metadata_from(&p.elements), manifest: p.manifest, spine: p.spine, cover_id })
}

fn general_ref(r: &quick_xml::events::BytesRef) -> String {
    match &**r {
        "amp" => "&".into(),
        "lt" => "<".into(),
        "gt" => ">".into(),
        "quot" => "\"".into(),
        "apos" => "'".into(),
        n if n.starts_with("#x") => u32::from_str_radix(&n[2..], 16).ok().and_then(char::from_u32).map(String::from).unwrap_or_default(),
        n if n.starts_with('#') => n[1..].parse().ok().and_then(char::from_u32).map(String::from).unwrap_or_default(),
        _ => String::new(),
    }
}

fn metadata_from(elements: &[MetaElement]) -> Metadata {
    let mut m = Metadata::default();
    let text = |el: &MetaElement| el.text.trim().to_string();
    // EPUB 3 refines an element through `<meta refines="#id" property="...">`.
    let refines = |id: &str, prop: &str| {
        elements.iter().find(|el| {
            el.name == "meta"
                && el.attrs.get("refines").map(|r| r.trim_start_matches('#')) == Some(id)
                && el.attrs.get("property").map(String::as_str) == Some(prop)
        })
    };
    for el in elements {
        match el.name.as_str() {
            "title" if m.title.is_empty() => m.title = text(el),
            "creator" => {
                let role = el.attrs.get("role").cloned().or_else(|| {
                    el.attrs.get("id").and_then(|id| refines(id, "role")).map(text)
                });
                if role.as_deref().is_none_or(|r| r == "aut") && !text(el).is_empty() {
                    m.authors.push(text(el));
                }
            }
            "subject" if !text(el).is_empty() => m.tags.push(text(el)),
            "publisher" if m.publisher.is_empty() => m.publisher = text(el),
            "language" if m.language.is_empty() => m.language = text(el),
            "description" if m.description.is_empty() => m.description = text(el),
            "date" if m.pubdate.is_empty() => m.pubdate = text(el),
            "identifier" if m.isbn.is_empty() => {
                let scheme = el.attrs.get("scheme").map(|s| s.to_lowercase());
                let value = text(el);
                let bare = value.trim_start_matches("urn:isbn:").replace('-', "");
                if scheme.as_deref() == Some("isbn") || value.starts_with("urn:isbn:") || looks_like_isbn(&bare) {
                    m.isbn = bare;
                }
            }
            "meta" => {
                let name = el.attrs.get("name").map(String::as_str);
                let content = el.attrs.get("content").cloned().unwrap_or_default();
                match name {
                    Some("calibre:series") => m.series = Some(content),
                    Some("calibre:series_index") => m.series_index = content.parse().unwrap_or(1.0),
                    _ => {}
                }
                if el.attrs.get("property").map(String::as_str) == Some("belongs-to-collection") {
                    m.series = Some(text(el));
                    if let Some(pos) = el.attrs.get("id").and_then(|id| refines(id, "group-position")) {
                        m.series_index = text(pos).parse().unwrap_or(1.0);
                    }
                }
            }
            _ => {}
        }
    }
    m
}

fn looks_like_isbn(s: &str) -> bool {
    (s.len() == 10 || s.len() == 13) && s.chars().all(|c| c.is_ascii_digit() || c == 'X')
}

/// Building EPUB files in tests, here and in plugin crates (feature `test-support`).
#[cfg(any(test, feature = "test-support"))]
pub mod test_support {
    use std::fs::File;
    use std::io::Write;
    use std::path::Path;
    use zip::write::SimpleFileOptions;

    /// Write a minimal EPUB with the given OPF metadata block and one chapter.
    pub fn write_epub(path: &Path, metadata: &str, chapter: &str) {
        write_epub_with(path, metadata, &[("text/ch 1.xhtml", chapter)], &[], None);
    }

    /// Write an EPUB with several chapters (paths under `OEBPS/`), images and an optional cover
    /// image (one of `images`, by path).
    pub fn write_epub_with(path: &Path, metadata: &str, chapters: &[(&str, &str)], images: &[(&str, &[u8])], cover: Option<&str>) {
        let mut zip = zip::ZipWriter::new(File::create(path).unwrap());
        let opts = SimpleFileOptions::default();
        zip.start_file("mimetype", opts.compression_method(zip::CompressionMethod::Stored)).unwrap();
        zip.write_all(b"application/epub+zip").unwrap();
        zip.start_file("META-INF/container.xml", opts).unwrap();
        zip.write_all(br#"<?xml version="1.0"?><container xmlns="urn:oasis:names:tc:opendocument:xmlns:container" version="1.0"><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#).unwrap();
        let mut manifest = String::new();
        let mut spine = String::new();
        for (i, (name, _)) in chapters.iter().enumerate() {
            let href = name.replace(' ', "%20");
            manifest.push_str(&format!(r#"<item id="c{i}" href="{href}" media-type="application/xhtml+xml"/>"#));
            spine.push_str(&format!(r#"<itemref idref="c{i}"/>"#));
        }
        for (i, (name, _)) in images.iter().enumerate() {
            let media = if name.ends_with(".png") { "image/png" } else if name.ends_with(".gif") { "image/gif" } else { "image/jpeg" };
            let props = if cover == Some(*name) { r#" properties="cover-image""# } else { "" };
            manifest.push_str(&format!(r#"<item id="i{i}" href="{name}" media-type="{media}"{props}/>"#));
        }
        zip.start_file("OEBPS/content.opf", opts).unwrap();
        let opf = format!(
            r#"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" version="3.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/">{metadata}</metadata><manifest>{manifest}</manifest><spine>{spine}</spine></package>"#
        );
        zip.write_all(opf.as_bytes()).unwrap();
        for (name, body) in chapters {
            zip.start_file(format!("OEBPS/{name}"), opts).unwrap();
            zip.write_all(body.as_bytes()).unwrap();
        }
        for (name, bytes) in images {
            zip.start_file(format!("OEBPS/{name}"), opts).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::write_epub;
    use super::*;

    #[test]
    fn reads_epub3_metadata_and_spine() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("b.epub");
        write_epub(
            &path,
            r##"<dc:title>Tom &amp; Jerry</dc:title>
               <dc:creator id="a1">Ann Lee</dc:creator><meta refines="#a1" property="role">aut</meta>
               <dc:creator id="e1">Ed Itor</dc:creator><meta refines="#e1" property="role">edt</meta>
               <dc:subject>Fiction</dc:subject><dc:language>en</dc:language>
               <dc:identifier>urn:isbn:978-0-306-40615-7</dc:identifier>
               <meta property="belongs-to-collection" id="s">Cartoons</meta>
               <meta refines="#s" property="group-position">2</meta>
               <meta name="cover" content="img"/>"##,
            "<html><body><p>Hello</p></body></html>",
        );
        let mut epub = Epub::open(&path).unwrap();
        let m = epub.metadata().clone();
        assert_eq!(m.title, "Tom & Jerry");
        assert_eq!(m.authors, vec!["Ann Lee"]);
        assert_eq!(m.tags, vec!["Fiction"]);
        assert_eq!(m.isbn, "9780306406157");
        assert_eq!((m.series.as_deref(), m.series_index), (Some("Cartoons"), 2.0));
        assert_eq!(epub.spine_documents().unwrap(), vec!["<html><body><p>Hello</p></body></html>"]);
    }

    #[test]
    fn reads_calibre_style_series_meta() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("b.epub");
        write_epub(
            &path,
            r#"<dc:title>T</dc:title><meta name="calibre:series" content="S"/><meta name="calibre:series_index" content="3"/>"#,
            "",
        );
        let m = Epub::open(&path).unwrap().metadata().clone();
        assert_eq!((m.series.as_deref(), m.series_index), (Some("S"), 3.0));
    }

    #[test]
    fn lists_manifest_items_and_cover() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("b.epub");
        super::test_support::write_epub_with(&path, "<dc:title>T</dc:title>", &[("a.xhtml", "<html/>")], &[("img/c.png", b"PNG")], Some("img/c.png"));
        let mut e = Epub::open(&path).unwrap();
        assert_eq!(e.cover(), Some("OEBPS/img/c.png"));
        assert_eq!(e.spine(), ["OEBPS/a.xhtml"]);
        assert_eq!(e.items().iter().map(|i| i.media_type.as_str()).collect::<Vec<_>>(), ["application/xhtml+xml", "image/png"]);
        assert_eq!(e.read("OEBPS/img/c.png").unwrap(), b"PNG");
        assert_eq!(resolve_href("OEBPS/text/a.xhtml", "../img/c.png#x"), "OEBPS/img/c.png");
    }

    #[test]
    fn resolves_relative_hrefs() {
        assert_eq!(resolve("OEBPS/", "../a%20b.xhtml#x"), "a b.xhtml");
    }
}

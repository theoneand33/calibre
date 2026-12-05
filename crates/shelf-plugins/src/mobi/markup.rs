//! Turning an EPUB's spine into the single HTML document a MOBI book holds: only the tags
//! Kindles render, images as record references and internal links as byte offsets.

use std::collections::HashMap;

use anyhow::Result;
use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};
use shelf_core::epub::{Epub, resolve_href};

use crate::text::{decode_entities, xml_escape};

/// The HTML text and the images it references, in record order.
pub struct Markup {
    pub html: Vec<u8>,
    /// Archive paths; `recindex` N refers to `images[N - 1]`.
    pub images: Vec<String>,
}

/// Tags the MOBI renderer understands, kept by name without attributes.
const KEPT: &[&str] = &[
    "p", "div", "h1", "h2", "h3", "h4", "h5", "h6", "b", "strong", "i", "em", "u", "sub", "sup", "small", "big",
    "blockquote", "ul", "ol", "li", "dl", "dt", "dd", "table", "tr", "td", "th", "pre", "code", "cite", "s", "strike",
];
/// Elements dropped with everything inside them.
const DROPPED: &[&str] = &["head", "script", "style", "svg", "math", "title"];
const IMAGE_TYPES: &[&str] = &["image/jpeg", "image/png", "image/gif"];
/// `filepos` values are written as fixed-width placeholders and filled in at the end.
const FILEPOS_WIDTH: usize = 10;

pub fn build(epub: &mut Epub) -> Result<Markup> {
    let image_paths: Vec<String> =
        epub.items().iter().filter(|i| IMAGE_TYPES.contains(&i.media_type.as_str())).map(|i| i.path.clone()).collect();
    let mut b = Builder { images: Vec::new(), image_paths, out: Vec::new(), anchors: HashMap::new(), links: Vec::new() };
    if let Some(cover) = epub.cover() {
        b.image_index(cover);
    }
    b.out.extend_from_slice(b"<html><head><guide>");
    b.link_placeholder(b"<reference type=\"toc\" title=\"Table of Contents\" filepos=", "#toc".into());
    b.out.extend_from_slice(b" /><reference type=\"text\" title=\"Start\" filepos=");
    let first = epub.spine().first().cloned().unwrap_or_default();
    b.placeholder(first);
    b.out.extend_from_slice(b" /></guide></head><body>");

    let mut contents = Vec::new();
    for path in epub.spine().to_vec() {
        let source = String::from_utf8_lossy(&epub.read(&path)?).into_owned();
        let title = b.document(&path, &source);
        contents.push((path, title));
        b.out.extend_from_slice(b"<mbp:pagebreak />");
    }

    b.anchors.insert("#toc".into(), b.out.len());
    b.out.extend_from_slice(b"<div><h2>Contents</h2>");
    for (i, (path, title)) in contents.into_iter().enumerate() {
        let title = title.unwrap_or_else(|| format!("Part {}", i + 1));
        b.link_placeholder(b"<p><a filepos=", path);
        b.out.extend_from_slice(format!(">{}</a></p>", xml_escape(&title)).as_bytes());
    }
    b.out.extend_from_slice(b"</div></body></html>");
    b.resolve_links();
    Ok(Markup { html: b.out, images: b.images })
}

struct Builder {
    images: Vec<String>,
    image_paths: Vec<String>,
    out: Vec<u8>,
    /// Byte offset of each link target: a document path, or `path#id`.
    anchors: HashMap<String, usize>,
    /// Placeholder offsets and the target each should point to.
    links: Vec<(usize, String)>,
}

impl Builder {
    /// Translate one spine document, returning its first heading's text.
    fn document(&mut self, path: &str, source: &str) -> Option<String> {
        self.anchors.insert(path.to_string(), self.out.len());
        let mut reader = Reader::from_str(source);
        reader.config_mut().check_end_names = false;
        let mut dropped = 0usize;
        let mut heading: Option<String> = None;
        let mut in_heading = false;
        // Whether each open `<a>` was written, so its end tag matches.
        let mut open_links: Vec<bool> = Vec::new();
        // A parse error ends the chapter: a broken tail is better than a missing chapter.
        while let Ok(event) = reader.read_event() {
            match event {
                Event::Start(e) => {
                    let name = e.local_name().as_ref().to_ascii_lowercase();
                    if dropped > 0 || DROPPED.contains(&name.as_str()) {
                        dropped += 1;
                        continue;
                    }
                    self.anchor(path, &e);
                    if name.starts_with('h') && name.len() == 2 && heading.is_none() {
                        in_heading = true;
                        heading = Some(String::new());
                    }
                    if name == "a" {
                        open_links.push(self.link(path, &e));
                    } else {
                        self.element(path, &name, &e, false);
                    }
                }
                Event::Empty(e) => {
                    let name = e.local_name().as_ref().to_ascii_lowercase();
                    if dropped > 0 || DROPPED.contains(&name.as_str()) {
                        continue;
                    }
                    self.anchor(path, &e);
                    self.element(path, &name, &e, true);
                }
                Event::End(e) => {
                    let name = e.local_name().as_ref().to_ascii_lowercase();
                    if dropped > 0 {
                        dropped -= 1;
                        continue;
                    }
                    if name.starts_with('h') && name.len() == 2 {
                        in_heading = false;
                    }
                    if name == "a" {
                        if open_links.pop() == Some(true) {
                            self.out.extend_from_slice(b"</a>");
                        }
                    } else if KEPT.contains(&name.as_str()) {
                        self.out.extend_from_slice(format!("</{name}>").as_bytes());
                    }
                }
                Event::Text(t) if dropped == 0 => {
                    self.out.extend_from_slice(t.as_bytes());
                    if in_heading && let Some(h) = heading.as_mut() {
                        h.push_str(&t.xml10_content());
                    }
                }
                Event::GeneralRef(r) if dropped == 0 => {
                    self.out.extend_from_slice(format!("&{};", &*r).as_bytes());
                    if in_heading && let Some(h) = heading.as_mut() {
                        h.push_str(&decode_entities(&format!("&{};", &*r)));
                    }
                }
                Event::CData(t) if dropped == 0 => self.out.extend_from_slice(xml_escape(&t).as_bytes()),
                Event::Eof => break,
                _ => {}
            }
        }
        heading.map(|h| h.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|h| !h.is_empty())
    }

    fn element(&mut self, path: &str, name: &str, e: &BytesStart, empty: bool) {
        match name {
            "br" => self.out.extend_from_slice(b"<br />"),
            "hr" => self.out.extend_from_slice(b"<hr />"),
            "img" | "image" => {
                let src = attr(e, "src").or_else(|| attr(e, "href"));
                if let Some(index) = src.map(|s| resolve_href(path, &s)).and_then(|p| self.image_index(&p)) {
                    self.out.extend_from_slice(format!("<img recindex=\"{index:05}\" />").as_bytes());
                }
            }
            n if KEPT.contains(&n) => {
                let tag = if empty { format!("<{n}></{n}>") } else { format!("<{n}>") };
                self.out.extend_from_slice(tag.as_bytes());
            }
            _ => {}
        }
    }

    /// Write an `<a>` start tag, returning whether one was written.
    fn link(&mut self, path: &str, e: &BytesStart) -> bool {
        let Some(href) = attr(e, "href") else { return false };
        if href.contains("://") || href.starts_with("mailto:") {
            self.out.extend_from_slice(format!("<a href=\"{}\">", xml_escape(&href)).as_bytes());
            return true;
        }
        let target = match href.split_once('#') {
            Some(("", id)) => format!("{path}#{id}"),
            Some((file, id)) => format!("{}#{id}", resolve_href(path, file)),
            None => resolve_href(path, &href),
        };
        self.link_placeholder(b"<a filepos=", target);
        self.out.push(b'>');
        true
    }

    /// Record where an element carrying an id starts, so links can point at it.
    fn anchor(&mut self, path: &str, e: &BytesStart) {
        for key in ["id", "name"] {
            if let Some(id) = attr(e, key) {
                self.anchors.entry(format!("{path}#{id}")).or_insert(self.out.len());
            }
        }
    }

    fn link_placeholder(&mut self, prefix: &[u8], target: String) {
        self.out.extend_from_slice(prefix);
        self.placeholder(target);
    }

    fn placeholder(&mut self, target: String) {
        self.links.push((self.out.len(), target));
        self.out.extend_from_slice(&[b'0'; FILEPOS_WIDTH]);
    }

    fn resolve_links(&mut self) {
        for (at, target) in &self.links {
            // A fragment that names nothing still lands on its document.
            let doc = target.split('#').next().unwrap_or_default();
            let pos = self.anchors.get(target).or_else(|| self.anchors.get(doc)).copied().unwrap_or(0);
            self.out[*at..*at + FILEPOS_WIDTH].copy_from_slice(format!("{pos:0FILEPOS_WIDTH$}").as_bytes());
        }
    }

    /// The 1-based record number for the image at `path`, adding it on first use.
    fn image_index(&mut self, path: &str) -> Option<usize> {
        if let Some(i) = self.images.iter().position(|p| p == path) {
            return Some(i + 1);
        }
        self.image_paths.iter().any(|p| p == path).then(|| {
            self.images.push(path.to_string());
            self.images.len()
        })
    }
}

fn attr(e: &BytesStart, name: &str) -> Option<String> {
    e.attributes().flatten().find(|a| a.key.local_name().as_ref() == name).map(|a| a.value.to_string())
}

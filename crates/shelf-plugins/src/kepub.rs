//! Converts EPUB books to Kobo's KEPUB: the same book with each sentence wrapped in a
//! `koboSpan`, which Kobo readers use for page counts, reading stats and highlights.

use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;

use anyhow::{Context, Result};
use quick_xml::events::Event;
use quick_xml::{Reader, Writer};
use shelf_core::Book;
use shelf_core::epub::Epub;
use shelf_core::plugin::{Converter, Manifest, Plugin, Settings};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

pub struct KepubOutput;

static MANIFEST: Manifest = Manifest {
    id: "kepub-output",
    name: "KEPUB output",
    description: "Converts EPUB books to Kobo's KEPUB, for page counts and reading stats on Kobo readers.",
    settings: &[],
};

impl Plugin for KepubOutput {
    fn manifest(&self) -> &'static Manifest {
        &MANIFEST
    }
    fn converter(&self) -> Option<&dyn Converter> {
        Some(self)
    }
}

impl Converter for KepubOutput {
    fn inputs(&self) -> &'static [&'static str] {
        &["epub"]
    }

    fn output(&self) -> &'static str {
        "kepub"
    }

    fn convert(&self, input: &Path, output: &Path, _: &Book, _: &Settings) -> Result<()> {
        let spine = Epub::open(input)?.spine().to_vec();
        let mut src = ZipArchive::new(File::open(input)?)?;
        let mut out = ZipWriter::new(File::create(output)?);
        // The mimetype entry comes first and uncompressed, as EPUB requires.
        out.start_file("mimetype", SimpleFileOptions::default().compression_method(CompressionMethod::Stored))?;
        out.write_all(b"application/epub+zip")?;
        for i in 0..src.len() {
            let mut entry = src.by_index(i)?;
            let name = entry.name()?.to_string();
            if name == "mimetype" {
                continue;
            }
            if spine.contains(&name) {
                let mut xhtml = String::new();
                entry.read_to_string(&mut xhtml).with_context(|| format!("reading {name}"))?;
                out.start_file(name.as_str(), SimpleFileOptions::default())?;
                out.write_all(add_spans(&xhtml).as_bytes())?;
            } else {
                out.raw_copy_file(entry)?;
            }
        }
        out.finish()?;
        Ok(())
    }
}

/// Elements whose text is not reading text.
const SKIPPED: &[&str] = &["head", "script", "style", "svg", "math", "pre", "code"];
/// Elements that start a new paragraph number.
const PARAGRAPHS: &[&str] = &["p", "h1", "h2", "h3", "h4", "h5", "h6", "li", "dt", "dd", "td", "th", "blockquote", "figcaption", "div"];

/// Wrap each sentence of the body text in a numbered `koboSpan`, and the body's content in the
/// two divs Kobo's renderer lays columns out with.
fn add_spans(xhtml: &str) -> String {
    if xhtml.contains("koboSpan") {
        return xhtml.to_string();
    }
    // A chapter that isn't well-formed XML stays as it was: Kobo still shows it, without stats.
    span_xml(xhtml).unwrap_or_else(|_| xhtml.to_string())
}

fn span_xml(xhtml: &str) -> Result<String> {
    let mut reader = Reader::from_str(xhtml);
    let mut w = Writer::new(Vec::new());
    let mut text = String::new();
    let mut in_body = false;
    let mut skipped = 0usize;
    let (mut para, mut seg) = (0usize, 0usize);
    loop {
        let event = reader.read_event()?;
        let is_text = matches!(event, Event::Text(_) | Event::GeneralRef(_));
        if !is_text && !text.is_empty() {
            let raw = std::mem::take(&mut text);
            if in_body && skipped == 0 && !raw.trim().is_empty() {
                if para == 0 {
                    para = 1;
                }
                wrap_sentences(&raw, para, &mut seg, w.get_mut());
            } else {
                w.get_mut().extend_from_slice(raw.as_bytes());
            }
        }
        match event {
            Event::Text(t) => text.push_str(&t),
            Event::GeneralRef(r) => text.push_str(&format!("&{};", &*r)),
            Event::Start(e) => {
                let name = e.local_name().as_ref().to_ascii_lowercase();
                if SKIPPED.contains(&name.as_str()) {
                    skipped += 1;
                }
                if in_body && skipped == 0 && PARAGRAPHS.contains(&name.as_str()) {
                    para += 1;
                    seg = 0;
                }
                w.write_event(Event::Start(e))?;
                if name == "body" {
                    in_body = true;
                    w.get_mut().extend_from_slice(br#"<div id="book-columns"><div id="book-inner">"#);
                }
            }
            Event::End(e) => {
                let name = e.local_name().as_ref().to_ascii_lowercase();
                if SKIPPED.contains(&name.as_str()) {
                    skipped = skipped.saturating_sub(1);
                }
                if name == "body" {
                    in_body = false;
                    w.get_mut().extend_from_slice(b"</div></div>");
                }
                w.write_event(Event::End(e))?;
            }
            Event::Empty(e) => {
                let image = in_body && skipped == 0 && e.local_name().as_ref().eq_ignore_ascii_case("img");
                if image {
                    seg += 1;
                    w.get_mut().extend_from_slice(format!(r#"<span class="koboSpan" id="kobo.{}.{seg}">"#, para.max(1)).as_bytes());
                }
                w.write_event(Event::Empty(e))?;
                if image {
                    w.get_mut().extend_from_slice(b"</span>");
                }
            }
            Event::Eof => break,
            other => w.write_event(other)?,
        }
    }
    Ok(String::from_utf8(w.into_inner())?)
}

/// Write `raw` (escaped XML text) with each sentence in its own span. Whitespace between
/// sentences stays outside the spans.
fn wrap_sentences(raw: &str, para: usize, seg: &mut usize, out: &mut Vec<u8>) {
    let mut rest = raw;
    while !rest.is_empty() {
        let lead = rest.len() - rest.trim_start().len();
        out.extend_from_slice(&rest.as_bytes()[..lead]);
        rest = &rest[lead..];
        if rest.is_empty() {
            break;
        }
        let end = sentence_end(rest);
        *seg += 1;
        out.extend_from_slice(format!(r#"<span class="koboSpan" id="kobo.{para}.{seg}">{}</span>"#, &rest[..end]).as_bytes());
        rest = &rest[end..];
    }
}

/// Byte length of the first sentence: through a `.`, `!`, `?` or `…` (and any closing quotes)
/// that whitespace follows, or the whole text.
fn sentence_end(s: &str) -> usize {
    let mut chars = s.char_indices().peekable();
    while let Some((_, c)) = chars.next() {
        if matches!(c, '.' | '!' | '?' | '…') {
            while let Some(&(_, q)) = chars.peek() {
                if matches!(q, '"' | '\'' | '”' | '’' | ')' | '.' | '!' | '?') {
                    chars.next();
                } else {
                    break;
                }
            }
            match chars.peek() {
                Some(&(at, w)) if w.is_whitespace() => return at,
                None => return s.len(),
                _ => {}
            }
        }
    }
    s.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use shelf_core::Library;
    use shelf_core::epub::test_support::write_epub_with;

    #[test]
    fn sentences_get_numbered_spans_inside_kobo_columns() {
        let html = r#"<?xml version="1.0"?><html><head><title>T. x</title></head><body><h1>Start</h1><p>One. Two &amp; three!  Four</p><p><img src="a.png"/></p><pre>Code. Here</pre></body></html>"#;
        assert_eq!(
            add_spans(html),
            r#"<?xml version="1.0"?><html><head><title>T. x</title></head><body><div id="book-columns"><div id="book-inner"><h1><span class="koboSpan" id="kobo.1.1">Start</span></h1><p><span class="koboSpan" id="kobo.2.1">One.</span> <span class="koboSpan" id="kobo.2.2">Two &amp; three!</span>  <span class="koboSpan" id="kobo.2.3">Four</span></p><p><span class="koboSpan" id="kobo.3.1"><img src="a.png"/></span></p><pre>Code. Here</pre></div></div></body></html>"#
        );
        assert_eq!(add_spans("<p>broken"), "<p>broken", "malformed chapters pass through");
    }

    #[test]
    fn converts_through_the_registry_keeping_other_files() {
        let dir = tempfile::tempdir().unwrap();
        let epub = dir.path().join("Book.epub");
        write_epub_with(&epub, "<dc:title>Book</dc:title>", &[("a.xhtml", "<html><body><p>Hi.</p></body></html>")], &[("c.jpg", b"JPG")], Some("c.jpg"));
        let mut lib = Library::open(&dir.path().join("lib")).unwrap();
        let plugins = crate::builtin();
        let id = plugins.import(&mut lib, &epub).unwrap();
        plugins.set_enabled(&lib, "kepub-output", true).unwrap();
        plugins.convert(&mut lib, id, "kepub").unwrap();
        let path = lib.format_path(id, "kepub").unwrap();
        let mut zip = ZipArchive::new(File::open(&path).unwrap()).unwrap();
        assert_eq!(zip.by_index(0).unwrap().name().unwrap(), "mimetype");
        let mut chapter = String::new();
        zip.by_name("OEBPS/a.xhtml").unwrap().read_to_string(&mut chapter).unwrap();
        assert!(chapter.contains(r#"<span class="koboSpan" id="kobo.1.1">Hi.</span>"#));
        assert_eq!(Epub::open(&path).unwrap().read("OEBPS/c.jpg").unwrap(), b"JPG");
    }
}

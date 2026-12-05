//! Converts EPUB books to MOBI, which every Kindle reads over USB.
//!
//! This writes the classic MOBI format (one HTML document with Kindle-specific tags), not the
//! newer KF8/AZW3 layout, so CSS styling beyond basic tags is dropped.

mod container;
mod markup;
mod palmdoc;

use std::path::Path;

use anyhow::Result;
use shelf_core::Book;
use shelf_core::epub::Epub;
use shelf_core::plugin::{Converter, Manifest, Plugin, Settings};

pub struct MobiOutput;

static MANIFEST: Manifest = Manifest {
    id: "mobi-output",
    name: "MOBI output",
    description: "Converts EPUB books to MOBI for Kindles. Sending to a Kindle uses it when a book has no Kindle format.",
    settings: &[],
};

impl Plugin for MobiOutput {
    fn manifest(&self) -> &'static Manifest {
        &MANIFEST
    }
    fn converter(&self) -> Option<&dyn Converter> {
        Some(self)
    }
}

impl Converter for MobiOutput {
    fn inputs(&self) -> &'static [&'static str] {
        &["epub"]
    }

    fn output(&self) -> &'static str {
        "mobi"
    }

    fn convert(&self, input: &Path, output: &Path, book: &Book, _: &Settings) -> Result<()> {
        let mut epub = Epub::open(input)?;
        let markup = markup::build(&mut epub)?;
        let images = markup.images.iter().map(|p| epub.read(p)).collect::<Result<Vec<_>>>()?;
        // The cover, when there is one, was given the first image record.
        let cover = epub.cover().filter(|c| markup.images.first().map(String::as_str) == Some(*c)).map(|_| 0);
        std::fs::write(output, container::write(&markup.html, &images, cover, &book.meta))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::palmdoc::decompress;
    use shelf_core::Library;
    use shelf_core::epub::test_support::write_epub_with;

    fn be32(b: &[u8], at: usize) -> u32 {
        u32::from_be_bytes(b[at..at + 4].try_into().unwrap())
    }
    fn be16(b: &[u8], at: usize) -> u16 {
        u16::from_be_bytes(b[at..at + 2].try_into().unwrap())
    }

    /// The records of a Palm database.
    fn records(file: &[u8]) -> Vec<&[u8]> {
        let n = be16(file, 76) as usize;
        let offsets: Vec<usize> = (0..n).map(|i| be32(file, 78 + 8 * i) as usize).chain([file.len()]).collect();
        offsets.windows(2).map(|w| &file[w[0]..w[1]]).collect()
    }

    fn exth(r0: &[u8], code: u32) -> Vec<String> {
        let start = 16 + be32(r0, 20) as usize;
        assert_eq!(&r0[start..start + 4], b"EXTH");
        let mut at = start + 12;
        let mut out = Vec::new();
        for _ in 0..be32(r0, start + 8) {
            let (c, len) = (be32(r0, at), be32(r0, at + 4) as usize);
            if c == code {
                out.push(String::from_utf8_lossy(&r0[at + 8..at + len]).into_owned());
            }
            at += len;
        }
        out
    }

    #[test]
    fn writes_a_mobi_with_text_links_images_and_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let epub = dir.path().join("Book.epub");
        let long = "Ünïcode prose that repeats. ".repeat(400);
        let one = format!(r#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>x</title><style>p{{}}</style></head><body><h1 class="c">Opening &amp; Close</h1><p>See <a href="two.xhtml#end">the end</a>.</p><p>{long}</p><img src="img/pic.png" alt="p"/></body></html>"#);
        let two = r#"<html><body><h1>Second</h1><p id="end">Final words.</p><svg><text>skip</text></svg></body></html>"#;
        write_epub_with(
            &epub,
            "<dc:title>The Book</dc:title><dc:creator>Ann Lee</dc:creator><dc:language>en</dc:language>",
            &[("one.xhtml", &one), ("two.xhtml", two)],
            &[("img/cover.jpg", b"JPEGDATA"), ("img/pic.png", b"PNGDATA")],
            Some("img/cover.jpg"),
        );
        let mut lib = Library::open(&dir.path().join("lib")).unwrap();
        let plugins = crate::builtin();
        let id = plugins.import(&mut lib, &epub).unwrap();
        plugins.set_enabled(&lib, "mobi-output", true).unwrap();
        plugins.convert(&mut lib, id, "mobi").unwrap();
        let file = std::fs::read(lib.format_path(id, "mobi").unwrap()).unwrap();

        assert_eq!(&file[60..68], b"BOOKMOBI");
        let recs = records(&file);
        let r0 = recs[0];
        assert_eq!(&r0[16..20], b"MOBI");
        let text_len = be32(r0, 4) as usize;
        let text_count = be16(r0, 8) as usize;
        assert!(text_count >= 3, "long text spans several records");
        let mut text = Vec::new();
        for rec in &recs[1..=text_count] {
            // Strip the trailing multibyte entry: its bytes, then their count.
            let overlap = (*rec.last().unwrap() & 3) as usize;
            text.extend(decompress(&rec[..rec.len() - 1 - overlap]));
        }
        assert_eq!(text.len(), text_len);
        let html = String::from_utf8(text).unwrap();
        assert!(html.contains("<h1>Opening &amp; Close</h1>"), "{}", &html[..300]);
        assert!(html.contains("Final words.") && !html.contains("skip") && !html.contains("p{}"));
        assert!(html.contains(r#"<img recindex="00002" />"#), "cover is image 1, the picture image 2");

        let link = html.find("<a filepos=").unwrap() + 11;
        let target: usize = html[link..link + 10].parse().unwrap();
        assert!(html[target..].starts_with("<p>Final words."), "link lands on the anchored paragraph");
        let toc = html.find(r#"type="toc" title="Table of Contents" filepos="#).unwrap() + 45;
        let toc_at: usize = html[toc..toc + 10].parse().unwrap();
        assert!(html[toc_at..].starts_with("<div><h2>Contents</h2><p><a filepos="));
        assert!(html[toc_at..].contains(">Opening &amp; Close</a>") && html[toc_at..].contains(">Second</a>"));

        let first_image = be32(r0, 16 + 0x5c) as usize;
        assert_eq!((recs[first_image], recs[first_image + 1]), (&b"JPEGDATA"[..], &b"PNGDATA"[..]));
        assert_eq!(exth(r0, 503), ["The Book"]);
        assert_eq!(exth(r0, 100), ["Ann Lee"]);
        assert_eq!(exth(r0, 524), ["en"]);
        assert_eq!(recs.last().unwrap(), b"\xe9\x8e\x0d\x0a");
        let title_at = be32(r0, 16 + 0x44) as usize;
        assert_eq!(&r0[title_at..title_at + 8], b"The Book");
    }
}

//! Opens EPUB and TXT books for reading in the app.

use std::path::Path;

use anyhow::Result;
use shelf_core::document::{Block, Chapter, Document};
use shelf_core::epub::Epub;
use shelf_core::plugin::{BookReader, Manifest, Plugin};

use crate::text::html_to_blocks;

pub struct Reader;

static MANIFEST: Manifest = Manifest {
    id: "reader",
    name: "Book reader",
    description: "Read EPUB and TXT books in the app, with your place saved as you go.",
    settings: &[],
};

impl Plugin for Reader {
    fn manifest(&self) -> &'static Manifest {
        &MANIFEST
    }
    fn book_reader(&self) -> Option<&dyn BookReader> {
        Some(self)
    }
}

impl BookReader for Reader {
    fn extensions(&self) -> &'static [&'static str] {
        &["epub", "txt"]
    }

    fn open(&self, path: &Path) -> Result<Document> {
        let is_txt = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("txt"));
        Ok(if is_txt { from_text(&std::fs::read_to_string(path)?) } else { from_epub(path)? })
    }
}

fn from_epub(path: &Path) -> Result<Document> {
    let mut epub = Epub::open(path)?;
    let chapters = epub
        .spine_documents()?
        .iter()
        .map(|html| html_to_blocks(html))
        .filter(|blocks| !blocks.is_empty())
        .enumerate()
        .map(|(i, blocks)| {
            let title = blocks
                .iter()
                .find_map(|b| if let Block::Heading(t) = b { Some(t.clone()) } else { None })
                .unwrap_or_else(|| format!("Part {}", i + 1));
            Chapter { title, blocks }
        })
        .collect();
    Ok(Document { chapters })
}

/// Paragraphs are separated by blank lines; single line breaks are kept.
fn from_text(text: &str) -> Document {
    let normalized = text.replace("\r\n", "\n");
    let blocks: Vec<Block> = normalized
        .split("\n\n")
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(|p| Block::Paragraph(p.to_string()))
        .collect();
    Document { chapters: vec![Chapter { title: "Text".into(), blocks }] }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shelf_core::Library;
    use shelf_core::epub::test_support::write_epub_with;

    #[test]
    fn opens_epub_chapters_and_text_through_the_registry() {
        let dir = tempfile::tempdir().unwrap();
        let epub = dir.path().join("Book.epub");
        write_epub_with(
            &epub,
            "<dc:title>Book</dc:title>",
            &[("a.xhtml", "<html><body><h1>Start</h1><p>One</p></body></html>"), ("b.xhtml", "<html><body/></html>"), ("c.xhtml", "<p>Two</p>")],
            &[],
            None,
        );
        let mut lib = Library::open(&dir.path().join("lib")).unwrap();
        let plugins = crate::builtin();
        let id = plugins.import(&mut lib, &epub).unwrap();
        assert!(plugins.open_document(&lib, id).is_err(), "reader is disabled");
        plugins.set_enabled(&lib, "reader", true).unwrap();
        let doc = plugins.open_document(&lib, id).unwrap();
        assert_eq!(doc.chapters.iter().map(|c| c.title.as_str()).collect::<Vec<_>>(), ["Start", "Part 2"]);
        assert_eq!(doc.chapters[1].blocks, [Block::Paragraph("Two".into())]);

        let txt = dir.path().join("t.txt");
        std::fs::write(&txt, "First\r\nline\r\n\r\n\r\nSecond").unwrap();
        let doc = Reader.open(&txt).unwrap();
        assert_eq!(doc.chapters[0].blocks, [Block::Paragraph("First\nline".into()), Block::Paragraph("Second".into())]);
    }
}

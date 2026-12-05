//! Converts EPUB books to plain text.

use std::path::Path;

use anyhow::Result;
use shelf_core::Book;
use shelf_core::epub::Epub;
use shelf_core::plugin::{Converter, Manifest, Plugin, Settings};

use crate::text::html_to_text;

pub struct TxtExport;

static MANIFEST: Manifest = Manifest {
    id: "txt-export",
    name: "TXT output",
    description: "Converts EPUB books to plain text, for readers that only take .txt.",
    settings: &[],
};

impl Plugin for TxtExport {
    fn manifest(&self) -> &'static Manifest {
        &MANIFEST
    }
    fn converter(&self) -> Option<&dyn Converter> {
        Some(self)
    }
}

impl Converter for TxtExport {
    fn inputs(&self) -> &'static [&'static str] {
        &["epub"]
    }

    fn output(&self) -> &'static str {
        "txt"
    }

    fn convert(&self, input: &Path, output: &Path, book: &Book, _: &Settings) -> Result<()> {
        let mut epub = Epub::open(input)?;
        let mut text = book.meta.title.clone();
        if !book.meta.authors.is_empty() {
            text.push_str(&format!("\n{}", book.meta.authors.join(" & ")));
        }
        for chapter in epub.spine_documents()?.iter().map(|d| html_to_text(d)).filter(|c| !c.is_empty()) {
            text.push_str("\n\n\n");
            text.push_str(&chapter);
        }
        text.push('\n');
        Ok(std::fs::write(output, text)?)
    }
}

#[cfg(test)]
mod tests {
    use shelf_core::Library;
    use shelf_core::epub::test_support::write_epub;

    #[test]
    fn adds_txt_format_from_epub_spine() {
        let dir = tempfile::tempdir().unwrap();
        let epub = dir.path().join("Book - Ann.epub");
        write_epub(&epub, "<dc:title>Book</dc:title><dc:creator>Ann</dc:creator>", "<html><body><h1>One</h1><p>Hi &amp; bye</p></body></html>");
        let mut lib = Library::open(&dir.path().join("lib")).unwrap();
        let plugins = crate::builtin();
        let id = plugins.import(&mut lib, &epub).unwrap();
        plugins.set_enabled(&lib, "txt-export", true).unwrap();
        plugins.convert(&mut lib, id, "txt").unwrap();
        let txt = std::fs::read_to_string(lib.format_path(id, "txt").unwrap()).unwrap();
        assert_eq!(txt, "Book\nAnn\n\n\nOne\n\nHi & bye\n");
    }
}

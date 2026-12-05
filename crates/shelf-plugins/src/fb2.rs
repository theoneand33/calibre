//! FictionBook 2 metadata reader: reads the `<description>` block of `.fb2` files.

use std::path::Path;

use anyhow::{Context, Result};
use quick_xml::Reader;
use quick_xml::events::Event;
use shelf_core::Metadata;
use shelf_core::plugin::{Manifest, MetadataReader, Plugin};

pub struct Fb2Metadata;

static MANIFEST: Manifest = Manifest {
    id: "fb2-metadata",
    name: "FB2 metadata",
    description: "Reads title, authors, genres and series from FictionBook (.fb2) files when they are added.",
    settings: &[],
};

impl Plugin for Fb2Metadata {
    fn manifest(&self) -> &'static Manifest {
        &MANIFEST
    }
    fn metadata_reader(&self) -> Option<&dyn MetadataReader> {
        Some(self)
    }
}

impl MetadataReader for Fb2Metadata {
    fn extensions(&self) -> &'static [&'static str] {
        &["fb2"]
    }

    fn read(&self, path: &Path) -> Result<Metadata> {
        let xml = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        parse(&xml)
    }
}

fn parse(xml: &str) -> Result<Metadata> {
    let mut reader = Reader::from_str(xml);
    let mut m = Metadata::default();
    // Element names from <description> down to the current one.
    let mut stack: Vec<String> = Vec::new();
    let mut author: Vec<String> = Vec::new();
    let mut text = String::new();
    loop {
        match reader.read_event().context("malformed FB2")? {
            Event::Start(e) => {
                let name = e.local_name().as_ref().to_string();
                if name == "body" {
                    break; // metadata lives before the text
                }
                if name == "author" {
                    author.clear();
                }
                stack.push(name);
                text.clear();
            }
            Event::Empty(e) => {
                let in_title_info = stack.iter().any(|s| s == "title-info");
                if in_title_info && e.local_name().as_ref() == "sequence" {
                    for a in e.attributes().flatten() {
                        let v = a.value.to_string();
                        match a.key.local_name().as_ref() {
                            "name" => m.series = Some(v),
                            "number" => m.series_index = v.parse().unwrap_or(1.0),
                            _ => {}
                        }
                    }
                }
            }
            Event::Text(t) => text.push_str(&t.xml10_content()),
            Event::GeneralRef(r) => text.push_str(match &*r {
                "amp" => "&",
                "lt" => "<",
                "gt" => ">",
                "quot" => "\"",
                "apos" => "'",
                _ => "",
            }),
            Event::End(_) => {
                let Some(name) = stack.pop() else { continue };
                let value = text.trim().to_string();
                let in_title_info = stack.iter().any(|s| s == "title-info");
                let in_publish_info = stack.iter().any(|s| s == "publish-info");
                match name.as_str() {
                    "first-name" | "middle-name" | "last-name" if stack.last().is_some_and(|p| p == "author") => {
                        if !value.is_empty() {
                            author.push(value);
                        }
                    }
                    "author" if in_title_info && !author.is_empty() => m.authors.push(author.join(" ")),
                    "book-title" if in_title_info => m.title = value,
                    "genre" if in_title_info && !value.is_empty() => m.tags.push(value),
                    "lang" if in_title_info => m.language = value,
                    "date" if in_title_info => m.pubdate = value,
                    "p" if stack.iter().any(|s| s == "annotation") => {
                        if !m.description.is_empty() {
                            m.description.push_str("\n\n");
                        }
                        m.description.push_str(&value);
                    }
                    "publisher" if in_publish_info => m.publisher = value,
                    "isbn" if in_publish_info => m.isbn = value.replace('-', ""),
                    _ => {}
                }
                text.clear();
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(m)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_title_info_and_publish_info() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
        <FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0"><description>
          <title-info><genre>sf</genre><author><first-name>Arkady</first-name><last-name>Strugatsky</last-name></author>
            <author><first-name>Boris</first-name><last-name>Strugatsky</last-name></author>
            <book-title>Roadside &amp; Picnic</book-title><annotation><p>One.</p><p>Two.</p></annotation>
            <date>1972</date><lang>ru</lang><sequence name="Noon" number="4"/></title-info>
          <document-info><author><nickname>scanner</nickname></author></document-info>
          <publish-info><publisher>Macmillan</publisher><isbn>978-0-02-615170-6</isbn></publish-info>
        </description><body><section><p>Text</p></section></body></FictionBook>"#;
        let m = parse(xml).unwrap();
        assert_eq!(m.title, "Roadside & Picnic");
        assert_eq!(m.authors, vec!["Arkady Strugatsky", "Boris Strugatsky"]);
        assert_eq!(m.tags, vec!["sf"]);
        assert_eq!(m.description, "One.\n\nTwo.");
        assert_eq!((m.language.as_str(), m.pubdate.as_str()), ("ru", "1972"));
        assert_eq!((m.series.as_deref(), m.series_index), (Some("Noon"), 4.0));
        assert_eq!((m.publisher.as_str(), m.isbn.as_str()), ("Macmillan", "9780026151706"));
    }
}

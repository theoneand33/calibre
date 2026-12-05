//! Fills in missing metadata from Open Library's search API.

use anyhow::{Context, Result};
use serde_json::Value;
use shelf_core::plugin::{BookAction, Manifest, Plugin, SettingSpec, Settings};
use shelf_core::{BookId, Library, Metadata};

use crate::url::encode;

pub struct OpenLibrary;

static MANIFEST: Manifest = Manifest {
    id: "open-library",
    name: "Open Library metadata",
    description: "Fills in missing publisher, date, ISBN, language and subjects from openlibrary.org. Fields you already have are kept.",
    settings: &[SettingSpec { key: "base_url", label: "Server", default: "https://openlibrary.org" }],
};

impl Plugin for OpenLibrary {
    fn manifest(&self) -> &'static Manifest {
        &MANIFEST
    }
    fn book_action(&self) -> Option<&dyn BookAction> {
        Some(self)
    }
}

impl BookAction for OpenLibrary {
    fn label(&self) -> &'static str {
        "Fetch metadata"
    }

    fn run(&self, lib: &mut Library, books: &[BookId], settings: &Settings) -> Result<String> {
        let base = settings.get("base_url").trim_end_matches('/');
        let mut updated = 0;
        for &id in books {
            let mut meta = lib.book(id)?.meta;
            let url = search_url(base, &meta);
            let body = ureq::get(&url)
                .header("User-Agent", "shelf/0.1")
                .call()
                .and_then(|mut r| r.body_mut().read_to_string())
                .with_context(|| format!("fetching {url}"))?;
            if let Some(found) = parse_first(&body)? {
                let before = meta.clone();
                meta.fill_from(found);
                if meta != before {
                    lib.update(id, &meta)?;
                    updated += 1;
                }
            }
        }
        Ok(format!("Updated {updated} of {} book(s)", books.len()))
    }
}

fn search_url(base: &str, m: &Metadata) -> String {
    if !m.isbn.is_empty() {
        return format!("{base}/search.json?limit=1&isbn={}", encode(&m.isbn));
    }
    let mut url = format!("{base}/search.json?limit=1&title={}", encode(&m.title));
    if let Some(author) = m.authors.first() {
        url.push_str(&format!("&author={}", encode(author)));
    }
    url
}

/// Metadata from the first result of a `search.json` response, if any.
fn parse_first(body: &str) -> Result<Option<Metadata>> {
    let json: Value = serde_json::from_str(body).context("Open Library sent invalid JSON")?;
    let Some(doc) = json["docs"].as_array().and_then(|d| d.first()) else { return Ok(None) };
    let s = |key: &str| doc[key].as_str().unwrap_or_default().to_string();
    let first = |key: &str| doc[key].get(0).and_then(Value::as_str).unwrap_or_default().to_string();
    let list = |key: &str, max: usize| -> Vec<String> {
        doc[key].as_array().into_iter().flatten().filter_map(Value::as_str).take(max).map(String::from).collect()
    };
    Ok(Some(Metadata {
        title: s("title"),
        authors: list("author_name", 10),
        tags: list("subject", 5),
        publisher: first("publisher"),
        language: first("language"),
        isbn: first("isbn"),
        pubdate: doc["first_publish_year"].as_i64().map(|y| y.to_string()).unwrap_or_default(),
        ..Metadata::default()
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const RESPONSE: &str = r#"{"numFound":1,"docs":[{"title":"Dune","author_name":["Frank Herbert"],
        "first_publish_year":1965,"publisher":["Chilton Books","Ace"],"language":["eng"],
        "isbn":["9780441013593"],"subject":["Science fiction","Deserts","Arrakis","Spice","Ecology","Extra"]}]}"#;

    #[test]
    fn parses_first_result() {
        let m = parse_first(RESPONSE).unwrap().unwrap();
        assert_eq!(m.publisher, "Chilton Books");
        assert_eq!(m.pubdate, "1965");
        assert_eq!(m.tags.len(), 5);
        assert!(parse_first(r#"{"docs":[]}"#).unwrap().is_none());
    }

    #[test]
    fn fills_only_missing_fields_over_http() {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let addr = server.server_addr().to_ip().unwrap();
        let handle = std::thread::spawn(move || {
            let mut req = server.recv().unwrap();
            let url = req.url().to_string();
            let mut sink = String::new();
            req.as_reader().read_to_string(&mut sink).unwrap();
            req.respond(tiny_http::Response::from_string(RESPONSE)).unwrap();
            url
        });

        let dir = tempfile::tempdir().unwrap();
        let mut lib = Library::open(dir.path()).unwrap();
        std::fs::write(dir.path().join("d.txt"), "x").unwrap();
        let meta = Metadata { title: "Dune".into(), authors: vec!["F. Herbert".into()], ..Metadata::default() };
        let id = lib.add(&dir.path().join("d.txt"), &meta).unwrap();
        let plugins = crate::builtin();
        plugins.set_enabled(&lib, "open-library", true).unwrap();
        plugins.set_setting(&lib, "open-library", "base_url", &format!("http://{addr}")).unwrap();

        assert_eq!(plugins.run_action(&mut lib, "open-library", &[id]).unwrap(), "Updated 1 of 1 book(s)");
        assert_eq!(handle.join().unwrap(), "/search.json?limit=1&title=Dune&author=F.%20Herbert");
        let m = lib.book(id).unwrap().meta;
        assert_eq!(m.authors, vec!["F. Herbert"], "existing authors are kept");
        assert_eq!((m.publisher.as_str(), m.isbn.as_str()), ("Chilton Books", "9780441013593"));
    }
}

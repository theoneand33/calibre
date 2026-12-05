//! Serves the library over HTTP: a browsable page, a JSON API, an OPDS catalog for reading apps
//! and file downloads.
//!
//! Routes: `/` (HTML, `?q=` searches), `/api/books` (JSON, `?q=`), `/opds` (OPDS 1.2 Atom feed)
//! and `/books/<id>/<ext>` (the file).

use std::path::Path;
use std::sync::Arc;
use std::thread::JoinHandle;

use anyhow::{Result, anyhow};
use shelf_core::plugin::{Manifest, Plugin, RunningService, Service, SettingSpec, Settings};
use shelf_core::{Book, Library, Query};
use tiny_http::{Header, Request, Response, Server};

use crate::text::xml_escape;
use crate::url::{encode, query_param};

pub struct ContentServer;

static MANIFEST: Manifest = Manifest {
    id: "content-server",
    name: "Content server",
    description: "Shares the library over HTTP with browsers and OPDS reading apps. Listens on this computer only unless you change the address.",
    settings: &[SettingSpec { key: "listen", label: "Listen address", default: "127.0.0.1:8080" }],
};

impl Plugin for ContentServer {
    fn manifest(&self) -> &'static Manifest {
        &MANIFEST
    }
    fn service(&self) -> Option<&dyn Service> {
        Some(self)
    }
}

impl Service for ContentServer {
    fn start(&self, root: &Path, settings: &Settings) -> Result<Box<dyn RunningService>> {
        let listen = settings.get("listen");
        let server = Arc::new(Server::http(listen).map_err(|e| anyhow!("cannot listen on {listen}: {e}"))?);
        let address = server.server_addr().to_ip().map_or_else(|| listen.to_string(), |a| a.to_string());
        let lib = Library::open(root)?;
        let worker = Arc::clone(&server);
        let thread = std::thread::spawn(move || {
            for req in worker.incoming_requests() {
                handle(&lib, req);
            }
        });
        Ok(Box::new(Running { server, thread, address }))
    }
}

struct Running {
    server: Arc<Server>,
    thread: JoinHandle<()>,
    address: String,
}

impl RunningService for Running {
    fn address(&self) -> String {
        format!("http://{}", self.address)
    }

    fn stop(self: Box<Self>) {
        self.server.unblock();
        let _ = self.thread.join();
    }
}

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("valid header")
}

fn handle(lib: &Library, req: Request) {
    let url = req.url().to_string();
    let (path, query) = url.split_once('?').unwrap_or((&url, ""));
    let search = Query::parse(&query_param(query, "q").unwrap_or_default());
    let books = || -> Result<Vec<Book>> { Ok(lib.books()?.into_iter().filter(|b| search.matches(b)).collect()) };
    let segments: Vec<&str> = path.trim_matches('/').split('/').collect();
    let result = match segments.as_slice() {
        [""] => books().map(|b| html(&b, &query_param(query, "q").unwrap_or_default())),
        ["api", "books"] => books().map(|b| {
            let body = serde_json::to_string(&b).unwrap_or_else(|_| "[]".into());
            Response::from_string(body).with_header(header("Content-Type", "application/json")).boxed()
        }),
        ["opds"] => books().map(|b| {
            Response::from_string(opds(&b))
                .with_header(header("Content-Type", "application/atom+xml;profile=opds-catalog;kind=acquisition"))
                .boxed()
        }),
        ["books", id, ext] => download(lib, id, ext),
        _ => Ok(Response::from_string("Not found").with_status_code(404).boxed()),
    };
    let response = result.unwrap_or_else(|e| Response::from_string(e.to_string()).with_status_code(404).boxed());
    let _ = req.respond(response);
}

fn download(lib: &Library, id: &str, ext: &str) -> Result<tiny_http::ResponseBox> {
    let id: i64 = id.parse()?;
    let path = lib.format_path(id, ext)?;
    let file = std::fs::File::open(&path)?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    Ok(Response::from_file(file)
        .with_header(header("Content-Type", mime(ext)))
        .with_header(header("Content-Disposition", &format!("attachment; filename*=UTF-8''{}", encode(&name))))
        .boxed())
}

fn mime(ext: &str) -> &'static str {
    match ext.to_lowercase().as_str() {
        "epub" => "application/epub+zip",
        "pdf" => "application/pdf",
        "mobi" | "azw3" => "application/x-mobipocket-ebook",
        "fb2" => "application/x-fictionbook+xml",
        "txt" => "text/plain; charset=utf-8",
        "cbz" => "application/vnd.comicbook+zip",
        _ => "application/octet-stream",
    }
}

fn html(books: &[Book], q: &str) -> tiny_http::ResponseBox {
    let mut rows = String::new();
    for b in books {
        let links: Vec<String> = b
            .formats
            .iter()
            .map(|f| format!(r#"<a href="/books/{}/{}">{}</a>"#, b.id, f.ext, f.ext.to_uppercase()))
            .collect();
        rows.push_str(&format!(
            "<li><strong>{}</strong><span>{}</span><nav>{}</nav></li>",
            xml_escape(&b.meta.title),
            xml_escape(&b.meta.authors.join(", ")),
            links.join(" ")
        ));
    }
    let page = format!(
        r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>Shelf</title><style>
:root{{--bg:#f6f5f2;--fg:#1d1f23;--muted:#6b6f76;--line:#e2e0db;--accent:#2f6f62}}
@media (prefers-color-scheme:dark){{:root{{--bg:#16181c;--fg:#e8e6e1;--muted:#9a9ea6;--line:#2a2d33;--accent:#7cc4b2}}}}
body{{margin:0;background:var(--bg);color:var(--fg);font:15px/1.5 system-ui,sans-serif}}
main{{max-width:760px;margin:0 auto;padding:24px 16px}}h1{{font-size:20px;margin:0 0 16px}}
input{{width:100%;box-sizing:border-box;padding:10px 12px;border:1px solid var(--line);border-radius:8px;background:transparent;color:inherit;font:inherit}}
ul{{list-style:none;padding:0;margin:16px 0 0}}li{{display:flex;flex-wrap:wrap;gap:4px 12px;padding:12px 0;border-bottom:1px solid var(--line)}}
li strong{{flex:1 1 60%}}li span{{color:var(--muted);flex:1 1 30%}}a{{color:var(--accent)}}</style></head>
<body><main><h1>Shelf · {} books</h1><form><input name="q" value="{}" placeholder="Search title, author, tag:fiction"></form><ul>{}</ul></main></body></html>"#,
        books.len(),
        xml_escape(q),
        rows
    );
    Response::from_string(page).with_header(header("Content-Type", "text/html; charset=utf-8")).boxed()
}

fn opds(books: &[Book]) -> String {
    let mut entries = String::new();
    for b in books {
        let authors: String =
            b.meta.authors.iter().map(|a| format!("<author><name>{}</name></author>", xml_escape(a))).collect();
        let links: String = b
            .formats
            .iter()
            .map(|f| {
                format!(
                    r#"<link rel="http://opds-spec.org/acquisition" href="/books/{}/{}" type="{}"/>"#,
                    b.id,
                    f.ext,
                    mime(&f.ext)
                )
            })
            .collect();
        entries.push_str(&format!(
            "<entry><title>{}</title><id>urn:shelf:book:{}</id><updated>1970-01-01T00:00:00Z</updated>{authors}<summary>{}</summary>{links}</entry>",
            xml_escape(&b.meta.title),
            b.id,
            xml_escape(&b.meta.description)
        ));
    }
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><feed xmlns="http://www.w3.org/2005/Atom"><id>urn:shelf:catalog</id><title>Shelf</title><updated>1970-01-01T00:00:00Z</updated><link rel="self" href="/opds" type="application/atom+xml;profile=opds-catalog;kind=acquisition"/>{entries}</feed>"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use shelf_core::Metadata;
    use std::io::{Read, Write};
    use std::net::TcpStream;

    fn get(addr: &str, path: &str) -> String {
        let mut s = TcpStream::connect(addr.trim_start_matches("http://")).unwrap();
        write!(s, "GET {path} HTTP/1.0\r\nHost: x\r\n\r\n").unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        out
    }

    #[test]
    fn serves_html_json_opds_and_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("lib");
        let mut lib = Library::open(&root).unwrap();
        std::fs::write(dir.path().join("b.txt"), "the text").unwrap();
        let meta = Metadata { title: "Tom & Jerry".into(), authors: vec!["Ann".into()], ..Metadata::default() };
        let id = lib.add(&dir.path().join("b.txt"), &meta).unwrap();
        lib.add(&dir.path().join("b.txt"), &Metadata { title: "Other".into(), ..Metadata::default() }).unwrap();

        let plugins = crate::builtin();
        assert!(plugins.start_service(&lib, "content-server").is_err(), "disabled");
        plugins.set_enabled(&lib, "content-server", true).unwrap();
        plugins.set_setting(&lib, "content-server", "listen", "127.0.0.1:0").unwrap();
        let running = plugins.start_service(&lib, "content-server").unwrap();
        let addr = running.address();

        let page = get(&addr, "/?q=tom");
        assert!(page.contains("Tom &amp; Jerry") && !page.contains("Other"), "{page}");
        let json = get(&addr, "/api/books?q=author%3Aann");
        assert!(json.contains(r#""title":"Tom & Jerry""#) && json.contains(r#""ext":"txt""#), "{json}");
        let feed = get(&addr, "/opds");
        assert!(feed.contains(&format!(r#"href="/books/{id}/txt""#)), "{feed}");
        assert!(get(&addr, &format!("/books/{id}/txt")).ends_with("the text"));
        assert_eq!(get(&addr, "/books/999/epub").split_whitespace().nth(1), Some("404"));
        running.stop();
    }
}

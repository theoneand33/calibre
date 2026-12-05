//! E-reader drivers. Each device is a folder of books on some storage (a mounted drive or an
//! MTP connection) plus whatever extras its maker added, such as Kobo's database.

pub mod kindle;
pub mod kobo;
pub mod mtp;

use std::collections::HashMap;
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde_json::{Value, json};
use shelf_core::device::{DeviceBook, DeviceInfo};
use shelf_core::metadata::Metadata;
use shelf_core::{Book, BookId, Reading};

/// Extensions of the book files listed on devices.
const BOOK_EXTENSIONS: &[&str] = &["epub", "mobi", "azw3", "azw", "pdf", "txt", "fb2", "cbz", "cbr", "djvu", "rtf"];
/// Where Shelf records which library book each file came from, relative to the storage root.
const MANIFEST: &str = ".shelf/books.json";

/// Storage a device's files live on. Paths are relative to its root, `/`-separated.
pub trait DeviceFs: Send {
    /// The entries of `dir` ("" is the root); a missing folder has none.
    fn list(&mut self, dir: &str) -> Result<Vec<Entry>>;
    /// The file's bytes, or `None` when it doesn't exist.
    fn read(&mut self, path: &str) -> Result<Option<Vec<u8>>>;
    /// Create or replace a file, creating its folders.
    fn write(&mut self, path: &str, data: &[u8]) -> Result<()>;
    fn remove(&mut self, path: &str) -> Result<()>;
}

pub struct Entry {
    pub name: String,
    pub dir: bool,
    pub size: u64,
}

/// A mounted drive.
pub struct LocalFs {
    pub root: PathBuf,
}

impl LocalFs {
    fn path(&self, rel: &str) -> PathBuf {
        rel.split('/').filter(|s| !s.is_empty()).fold(self.root.clone(), |p, s| p.join(s))
    }
}

impl DeviceFs for LocalFs {
    fn list(&mut self, dir: &str) -> Result<Vec<Entry>> {
        let Ok(read) = std::fs::read_dir(self.path(dir)) else { return Ok(Vec::new()) };
        let mut out = Vec::new();
        for entry in read.flatten() {
            let meta = entry.metadata()?;
            out.push(Entry { name: entry.file_name().to_string_lossy().into_owned(), dir: meta.is_dir(), size: meta.len() });
        }
        Ok(out)
    }

    fn read(&mut self, path: &str) -> Result<Option<Vec<u8>>> {
        match std::fs::read(self.path(path)) {
            Ok(b) => Ok(Some(b)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn write(&mut self, path: &str, data: &[u8]) -> Result<()> {
        let p = self.path(path);
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&p, data).with_context(|| format!("writing {}", p.display()))
    }

    fn remove(&mut self, path: &str) -> Result<()> {
        let p = self.path(path);
        std::fs::remove_file(&p).with_context(|| format!("deleting {}", p.display()))
    }
}

/// A folder of books on some storage: listing, sending, removing and KOReader progress.
pub struct FolderDevice<F> {
    pub fs: F,
    pub info: DeviceInfo,
    /// Where sent books go, relative to the storage root.
    pub books_dir: String,
    pub formats: Vec<String>,
}

struct Sent {
    book_id: BookId,
    title: String,
    authors: Vec<String>,
}

impl<F: DeviceFs> FolderDevice<F> {
    pub fn books(&mut self) -> Result<Vec<DeviceBook>> {
        let manifest = self.manifest()?;
        let mut files = Vec::new();
        self.walk(&self.books_dir.clone(), &mut files)?;
        Ok(files
            .into_iter()
            .map(|(path, size)| {
                let (title, authors, book_id) = match manifest.get(&path) {
                    Some(s) => (s.title.clone(), s.authors.clone(), Some(s.book_id)),
                    None => {
                        let file = path.rsplit('/').next().unwrap_or(&path).replace(".kepub.", ".");
                        let m = Metadata::from_file_name(std::path::Path::new(&file));
                        (m.title, m.authors, None)
                    }
                };
                DeviceBook { path, title, authors, size, book_id }
            })
            .collect())
    }

    pub fn send(&mut self, book: &Book, file: &std::path::Path, ext: &str) -> Result<String> {
        let path = join(&self.books_dir, &book_file_name(book, &device_extension(ext)));
        let data = std::fs::read(file).with_context(|| format!("reading {}", file.display()))?;
        self.fs.write(&path, &data)?;
        let mut manifest = self.manifest()?;
        manifest.insert(path.clone(), Sent { book_id: book.id, title: book.meta.title.clone(), authors: book.meta.authors.clone() });
        self.save_manifest(&manifest)?;
        Ok(path)
    }

    pub fn remove(&mut self, path: &str) -> Result<()> {
        self.fs.remove(path)?;
        let mut manifest = self.manifest()?;
        if manifest.remove(path).is_some() {
            self.save_manifest(&manifest)?;
        }
        Ok(())
    }

    /// Progress KOReader saved next to each book.
    pub fn reading(&mut self) -> Result<Vec<(String, Reading)>> {
        let mut out = Vec::new();
        for book in self.books()? {
            let (stem, ext) = book.path.rsplit_once('.').unwrap_or((&book.path, ""));
            if let Some(lua) = self.fs.read(&format!("{stem}.sdr/metadata.{ext}.lua"))? {
                out.extend(koreader_progress(&String::from_utf8_lossy(&lua)).map(|r| (book.path.clone(), r)));
            }
        }
        Ok(out)
    }

    fn walk(&mut self, dir: &str, out: &mut Vec<(String, u64)>) -> Result<()> {
        for entry in self.fs.list(dir)? {
            if entry.name.starts_with('.') || entry.name.ends_with(".sdr") {
                continue;
            }
            let path = join(dir, &entry.name);
            if entry.dir {
                self.walk(&path, out)?;
            } else if let Some((_, ext)) = entry.name.rsplit_once('.')
                && BOOK_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str())
            {
                out.push((path, entry.size));
            }
        }
        out.sort();
        Ok(())
    }

    fn manifest(&mut self) -> Result<HashMap<String, Sent>> {
        let Some(bytes) = self.fs.read(MANIFEST)? else { return Ok(HashMap::new()) };
        let value: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        let mut out = HashMap::new();
        for entry in value.as_array().into_iter().flatten() {
            let (Some(path), Some(book_id)) = (entry["path"].as_str(), entry["book_id"].as_i64()) else { continue };
            let authors = entry["authors"].as_array().into_iter().flatten().filter_map(|a| a.as_str().map(String::from)).collect();
            let title = entry["title"].as_str().unwrap_or_default().to_string();
            out.insert(path.to_string(), Sent { book_id, title, authors });
        }
        Ok(out)
    }

    fn save_manifest(&mut self, manifest: &HashMap<String, Sent>) -> Result<()> {
        let mut entries: Vec<_> = manifest.iter().collect();
        entries.sort_by_key(|(path, _)| path.as_str());
        let value: Vec<Value> = entries
            .into_iter()
            .map(|(path, s)| json!({"path": path, "book_id": s.book_id, "title": s.title, "authors": s.authors}))
            .collect();
        self.fs.write(MANIFEST, serde_json::to_string_pretty(&value)?.as_bytes())
    }
}

/// `Title - Author.ext`, with characters common file systems reject replaced.
pub fn book_file_name(book: &Book, ext: &str) -> String {
    let author = book.meta.authors.first().map_or("Unknown", String::as_str);
    format!("{} - {author}.{ext}", book.meta.title)
        .chars()
        .map(|c| if "/\\:*?\"<>|".contains(c) || c.is_control() { '_' } else { c })
        .collect()
}

/// The file extension a library format has on devices: Kobo only treats a KEPUB as one when
/// it ends in `.kepub.epub`.
fn device_extension(ext: &str) -> String {
    if ext == "kepub" { "kepub.epub".into() } else { ext.into() }
}

fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() { name.to_string() } else { format!("{}/{name}", dir.trim_end_matches('/')) }
}

/// Progress from a KOReader `metadata.*.lua` sidecar.
fn koreader_progress(lua: &str) -> Option<Reading> {
    let field = |key: &str| -> Option<&str> {
        let at = lua.find(&format!("[\"{key}\"]"))?;
        let rest = lua[at..].split_once('=')?.1.trim_start();
        let end = rest.find([',', '\n']).unwrap_or(rest.len());
        Some(rest[..end].trim().trim_matches('"'))
    };
    let percent = field("percent_finished")?.parse::<f64>().ok()? * 100.0;
    let finished = field("status") == Some("complete");
    let last_read = field("modified").filter(|d| d.len() == 10).map(|d| format!("{d}T00:00:00Z")).unwrap_or_default();
    Some(Reading { percent, finished, last_read, position: String::new() })
}

/// Comma-separated format list from a setting.
fn format_list(setting: &str) -> Vec<String> {
    setting.split(',').map(|f| f.trim().to_ascii_lowercase()).filter(|f| !f.is_empty()).collect()
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn book(id: BookId, title: &str, author: &str) -> Book {
        Book {
            id,
            meta: Metadata { title: title.into(), authors: vec![author.into()], ..Metadata::default() },
            added: 0,
            formats: vec![],
            reading: None,
        }
    }

    pub fn folder_device(root: &std::path::Path, books_dir: &str) -> FolderDevice<LocalFs> {
        FolderDevice {
            fs: LocalFs { root: root.to_path_buf() },
            info: DeviceInfo { id: "t".into(), name: "T".into(), driver: "t", detail: String::new() },
            books_dir: books_dir.into(),
            formats: vec!["epub".into()],
        }
    }

    #[test]
    fn sent_books_keep_their_library_id_and_others_are_named_from_files() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("in.kepub");
        std::fs::write(&src, "x").unwrap();
        let mut dev = folder_device(&dir.path().join("dev"), "Books");
        let path = dev.send(&book(7, "A: B", "Ann"), &src, "kepub").unwrap();
        assert_eq!(path, "Books/A_ B - Ann.kepub.epub");
        std::fs::create_dir_all(dir.path().join("dev/Books/sub/old.sdr")).unwrap();
        std::fs::write(dir.path().join("dev/Books/sub/Other - Bo.pdf"), "y").unwrap();
        std::fs::write(dir.path().join("dev/Books/notes.jpg"), "z").unwrap();

        let books = dev.books().unwrap();
        assert_eq!(books.len(), 2);
        assert_eq!((books[0].title.as_str(), books[0].book_id, books[0].size), ("A: B", Some(7), 1));
        assert_eq!((books[1].path.as_str(), books[1].title.as_str(), books[1].book_id), ("Books/sub/Other - Bo.pdf", "Other", None));

        dev.remove(&path).unwrap();
        assert_eq!(dev.books().unwrap().len(), 1);
        assert!(dev.manifest().unwrap().is_empty());
    }

    #[test]
    fn reads_koreader_sidecars() {
        let dir = tempfile::tempdir().unwrap();
        let mut dev = folder_device(dir.path(), "");
        std::fs::write(dir.path().join("B - A.epub"), "x").unwrap();
        std::fs::create_dir_all(dir.path().join("B - A.sdr")).unwrap();
        std::fs::write(
            dir.path().join("B - A.sdr/metadata.epub.lua"),
            "return {\n    [\"percent_finished\"] = 0.25,\n    [\"summary\"] = {\n        [\"modified\"] = \"2026-03-04\",\n        [\"status\"] = \"complete\",\n    },\n}\n",
        )
        .unwrap();
        let r = dev.reading().unwrap();
        assert_eq!(r, [("B - A.epub".to_string(), Reading { percent: 25.0, finished: true, last_read: "2026-03-04T00:00:00Z".into(), position: String::new() })]);
    }
}

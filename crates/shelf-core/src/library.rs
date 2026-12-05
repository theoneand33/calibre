//! The library: a folder holding book files and a SQLite database describing them.
//!
//! Layout: `<root>/library.db` and `<root>/books/<id>/<file name>.<ext>`. A book's folder is
//! named by its id alone, so editing metadata never moves files.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use crate::metadata::{Metadata, author_sort, title_sort};

pub type BookId = i64;

/// One file of a book in a given format.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Format {
    /// Lowercase extension without the dot, such as `epub`.
    pub ext: String,
    /// File name inside the book's folder.
    pub file: String,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Book {
    pub id: BookId,
    #[serde(flatten)]
    pub meta: Metadata,
    /// Seconds since the Unix epoch when the book was added.
    pub added: i64,
    pub formats: Vec<Format>,
    /// How far the book has been read, once anything reported it.
    pub reading: Option<Reading>,
}

/// Reading progress, from the built-in reader or synced from a device.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Reading {
    /// 0 to 100.
    pub percent: f64,
    pub finished: bool,
    /// When it was last read, as `YYYY-MM-DDTHH:MM:SSZ`; later strings are later times.
    pub last_read: String,
    /// Where the built-in reader stopped; empty when progress came from elsewhere.
    pub position: String,
}

impl Book {
    pub fn has_format(&self, ext: &str) -> bool {
        self.formats.iter().any(|f| f.ext.eq_ignore_ascii_case(ext))
    }
}

pub struct Library {
    root: PathBuf,
    conn: Connection,
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS books (
    id INTEGER PRIMARY KEY,
    title TEXT NOT NULL,
    sort TEXT NOT NULL,
    series TEXT,
    series_index REAL NOT NULL DEFAULT 1,
    publisher TEXT NOT NULL DEFAULT '',
    language TEXT NOT NULL DEFAULT '',
    isbn TEXT NOT NULL DEFAULT '',
    description TEXT NOT NULL DEFAULT '',
    pubdate TEXT NOT NULL DEFAULT '',
    added INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS book_authors (
    book_id INTEGER NOT NULL REFERENCES books(id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    name TEXT NOT NULL,
    sort TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS book_tags (
    book_id INTEGER NOT NULL REFERENCES books(id) ON DELETE CASCADE,
    name TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS formats (
    book_id INTEGER NOT NULL REFERENCES books(id) ON DELETE CASCADE,
    ext TEXT NOT NULL,
    file TEXT NOT NULL,
    size INTEGER NOT NULL,
    PRIMARY KEY (book_id, ext)
);
CREATE TABLE IF NOT EXISTS reading (
    book_id INTEGER PRIMARY KEY REFERENCES books(id) ON DELETE CASCADE,
    percent REAL NOT NULL,
    finished INTEGER NOT NULL,
    last_read TEXT NOT NULL,
    position TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS prefs (key TEXT PRIMARY KEY, value TEXT NOT NULL);
";

impl Library {
    /// Open the library at `root`, creating it when the folder holds none.
    pub fn open(root: &Path) -> Result<Library> {
        fs::create_dir_all(root.join("books")).with_context(|| format!("creating {}", root.display()))?;
        let conn = Connection::open(root.join("library.db"))?;
        conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA journal_mode = WAL;")?;
        conn.execute_batch(SCHEMA)?;
        Ok(Library { root: root.to_path_buf(), conn })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Copy `file` into the library as a new book described by `meta`.
    pub fn add(&mut self, file: &Path, meta: &Metadata) -> Result<BookId> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO books (title, sort, added) VALUES (?1, ?2, ?3)",
            params![meta.title, title_sort(&meta.title), now()],
        )?;
        let id = tx.last_insert_rowid();
        write_metadata(&tx, id, meta)?;
        tx.commit()?;
        if let Err(e) = self.add_format(id, file) {
            self.remove(id)?;
            return Err(e);
        }
        Ok(id)
    }

    /// Copy `file` into book `id`, replacing any file of the same format.
    pub fn add_format(&mut self, id: BookId, file: &Path) -> Result<()> {
        let book = self.book(id)?;
        let ext = file
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .ok_or_else(|| anyhow!("{} has no extension", file.display()))?;
        let name = format!("{}.{ext}", safe_file_name(&book.meta.title, id));
        let dir = self.book_dir(id);
        fs::create_dir_all(&dir)?;
        if let Some(old) = book.formats.iter().find(|f| f.ext == ext) {
            let _ = fs::remove_file(dir.join(&old.file));
        }
        let size = fs::copy(file, dir.join(&name)).with_context(|| format!("copying {}", file.display()))?;
        self.conn.execute(
            "INSERT OR REPLACE INTO formats (book_id, ext, file, size) VALUES (?1, ?2, ?3, ?4)",
            params![id, ext, name, size as i64],
        )?;
        Ok(())
    }

    pub fn update(&mut self, id: BookId, meta: &Metadata) -> Result<()> {
        let tx = self.conn.transaction()?;
        write_metadata(&tx, id, meta)?;
        tx.commit()?;
        Ok(())
    }

    /// Delete book `id` and its files.
    pub fn remove(&mut self, id: BookId) -> Result<()> {
        let n = self.conn.execute("DELETE FROM books WHERE id = ?1", [id])?;
        if n == 0 {
            bail!("no book with id {id}");
        }
        let dir = self.book_dir(id);
        if dir.exists() {
            fs::remove_dir_all(&dir).with_context(|| format!("deleting {}", dir.display()))?;
        }
        Ok(())
    }

    pub fn book(&self, id: BookId) -> Result<Book> {
        self.load(Some(id))?.pop().ok_or_else(|| anyhow!("no book with id {id}"))
    }

    /// Every book, in the order they were added.
    pub fn books(&self) -> Result<Vec<Book>> {
        self.load(None)
    }

    /// Absolute path of book `id`'s file in format `ext`.
    pub fn format_path(&self, id: BookId, ext: &str) -> Result<PathBuf> {
        let book = self.book(id)?;
        let f = book
            .formats
            .iter()
            .find(|f| f.ext.eq_ignore_ascii_case(ext))
            .ok_or_else(|| anyhow!("book {id} has no {ext} file"))?;
        Ok(self.book_dir(id).join(&f.file))
    }

    pub fn set_reading(&self, id: BookId, r: &Reading) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO reading (book_id, percent, finished, last_read, position) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, r.percent.clamp(0.0, 100.0), r.finished, r.last_read, r.position],
        )?;
        Ok(())
    }

    pub fn pref(&self, key: &str) -> Result<Option<String>> {
        Ok(self.conn.query_row("SELECT value FROM prefs WHERE key = ?1", [key], |r| r.get(0)).optional()?)
    }

    pub fn set_pref(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute("INSERT OR REPLACE INTO prefs (key, value) VALUES (?1, ?2)", [key, value])?;
        Ok(())
    }

    fn book_dir(&self, id: BookId) -> PathBuf {
        self.root.join("books").join(id.to_string())
    }

    fn load(&self, only: Option<BookId>) -> Result<Vec<Book>> {
        let filter = if only.is_some() { "WHERE book_id = ?1" } else { "WHERE ?1 IS NULL" };
        let mut authors: HashMap<BookId, Vec<String>> = HashMap::new();
        let mut stmt = self
            .conn
            .prepare(&format!("SELECT book_id, name FROM book_authors {filter} ORDER BY book_id, position"))?;
        for row in stmt.query_map([only], |r| Ok((r.get(0)?, r.get(1)?)))? {
            let (id, name) = row?;
            authors.entry(id).or_default().push(name);
        }
        let mut tags: HashMap<BookId, Vec<String>> = HashMap::new();
        let mut stmt = self.conn.prepare(&format!("SELECT book_id, name FROM book_tags {filter} ORDER BY rowid"))?;
        for row in stmt.query_map([only], |r| Ok((r.get(0)?, r.get(1)?)))? {
            let (id, name) = row?;
            tags.entry(id).or_default().push(name);
        }
        let mut formats: HashMap<BookId, Vec<Format>> = HashMap::new();
        let mut stmt =
            self.conn.prepare(&format!("SELECT book_id, ext, file, size FROM formats {filter} ORDER BY ext"))?;
        for row in stmt.query_map([only], |r| {
            Ok((r.get(0)?, Format { ext: r.get(1)?, file: r.get(2)?, size: r.get::<_, i64>(3)? as u64 }))
        })? {
            let (id, f) = row?;
            formats.entry(id).or_default().push(f);
        }
        let mut reading: HashMap<BookId, Reading> = HashMap::new();
        let mut stmt = self
            .conn
            .prepare(&format!("SELECT book_id, percent, finished, last_read, position FROM reading {filter}"))?;
        for row in stmt.query_map([only], |r| {
            Ok((r.get(0)?, Reading { percent: r.get(1)?, finished: r.get(2)?, last_read: r.get(3)?, position: r.get(4)? }))
        })? {
            let (id, r) = row?;
            reading.insert(id, r);
        }
        let filter = if only.is_some() { "WHERE id = ?1" } else { "WHERE ?1 IS NULL" };
        let mut stmt = self.conn.prepare(&format!(
            "SELECT id, title, series, series_index, publisher, language, isbn, description, pubdate, added
             FROM books {filter} ORDER BY id"
        ))?;
        let rows = stmt.query_map([only], |r| {
            let id: BookId = r.get(0)?;
            Ok(Book {
                id,
                meta: Metadata {
                    title: r.get(1)?,
                    authors: authors.remove(&id).unwrap_or_default(),
                    tags: tags.remove(&id).unwrap_or_default(),
                    series: r.get(2)?,
                    series_index: r.get(3)?,
                    publisher: r.get(4)?,
                    language: r.get(5)?,
                    isbn: r.get(6)?,
                    description: r.get(7)?,
                    pubdate: r.get(8)?,
                },
                added: r.get(9)?,
                formats: formats.remove(&id).unwrap_or_default(),
                reading: reading.remove(&id),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

fn write_metadata(tx: &rusqlite::Transaction, id: BookId, m: &Metadata) -> Result<()> {
    let title = if m.title.trim().is_empty() { "Unknown" } else { m.title.trim() };
    let n = tx.execute(
        "UPDATE books SET title=?2, sort=?3, series=?4, series_index=?5, publisher=?6, language=?7,
         isbn=?8, description=?9, pubdate=?10 WHERE id=?1",
        params![
            id,
            title,
            title_sort(title),
            m.series.as_deref().filter(|s| !s.trim().is_empty()),
            m.series_index,
            m.publisher,
            m.language,
            m.isbn,
            m.description,
            m.pubdate
        ],
    )?;
    if n == 0 {
        bail!("no book with id {id}");
    }
    tx.execute("DELETE FROM book_authors WHERE book_id = ?1", [id])?;
    for (pos, name) in m.authors.iter().enumerate() {
        tx.execute(
            "INSERT INTO book_authors (book_id, position, name, sort) VALUES (?1, ?2, ?3, ?4)",
            params![id, pos as i64, name, author_sort(name)],
        )?;
    }
    tx.execute("DELETE FROM book_tags WHERE book_id = ?1", [id])?;
    let mut seen = std::collections::HashSet::new();
    for tag in m.tags.iter().filter(|t| seen.insert(t.to_lowercase())) {
        tx.execute("INSERT INTO book_tags (book_id, name) VALUES (?1, ?2)", params![id, tag])?;
    }
    Ok(())
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// A file name every common file system accepts, from a title.
fn safe_file_name(title: &str, id: BookId) -> String {
    let cleaned: String = title
        .chars()
        .map(|c| if c.is_alphanumeric() || " -_.,()'".contains(c) { c } else { '_' })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.').chars().take(80).collect::<String>();
    if cleaned.is_empty() { format!("book-{id}") } else { cleaned }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(dir: &Path) -> PathBuf {
        let p = dir.join("in.txt");
        fs::write(&p, "hello").unwrap();
        p
    }

    #[test]
    fn add_update_remove_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let mut lib = Library::open(&dir.path().join("lib")).unwrap();
        let meta = Metadata {
            title: "A/B: C?".into(),
            authors: vec!["Ann Lee".into(), "Bo Ek".into()],
            tags: vec!["x".into(), "X".into(), "y".into()],
            ..Metadata::default()
        };
        let id = lib.add(&sample(dir.path()), &meta).unwrap();
        let book = lib.book(id).unwrap();
        assert_eq!(book.meta.authors, vec!["Ann Lee", "Bo Ek"]);
        assert_eq!(book.meta.tags, vec!["x", "y"], "tags are unique ignoring case");
        assert_eq!(book.formats, vec![Format { ext: "txt".into(), file: "A_B_ C_.txt".into(), size: 5 }]);
        let path = lib.format_path(id, "TXT").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "hello");

        let mut edited = book.meta.clone();
        edited.series = Some("S".into());
        edited.series_index = 2.0;
        lib.update(id, &edited).unwrap();
        assert_eq!(lib.book(id).unwrap().meta.series.as_deref(), Some("S"));

        let r = Reading { percent: 40.0, finished: false, last_read: "2026-01-02T03:04:05Z".into(), position: "1:2".into() };
        lib.set_reading(id, &r).unwrap();
        assert_eq!(lib.book(id).unwrap().reading, Some(r));

        lib.remove(id).unwrap();
        assert!(lib.books().unwrap().is_empty());
        assert!(!path.exists());
        assert!(lib.remove(id).is_err());
    }

    #[test]
    fn data_survives_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("lib");
        {
            let mut lib = Library::open(&root).unwrap();
            lib.add(&sample(dir.path()), &Metadata { title: "Kept".into(), ..Metadata::default() }).unwrap();
            lib.set_pref("k", "v").unwrap();
        }
        let lib = Library::open(&root).unwrap();
        assert_eq!(lib.books().unwrap()[0].meta.title, "Kept");
        assert_eq!(lib.pref("k").unwrap().as_deref(), Some("v"));
    }

    #[test]
    fn failed_copy_leaves_no_book() {
        let dir = tempfile::tempdir().unwrap();
        let mut lib = Library::open(dir.path()).unwrap();
        assert!(lib.add(&dir.path().join("missing.epub"), &Metadata::default()).is_err());
        assert!(lib.books().unwrap().is_empty());
    }
}

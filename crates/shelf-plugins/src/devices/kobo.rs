//! Kobo e-readers, connected as a USB drive. Besides copying books this reads reading
//! progress from the reader's database and writes collections into it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::Result;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use shelf_core::device::{Device, DeviceBook, DeviceInfo};
use shelf_core::plugin::{DeviceDriver, Manifest, Plugin, SettingSpec, Settings};
use shelf_core::{Book, Reading};

use super::{FolderDevice, LocalFs, format_list};

pub struct Kobo;

static MANIFEST: Manifest = Manifest {
    id: "kobo",
    name: "Kobo",
    description: "Finds Kobo readers plugged in over USB: send and remove books, bring back reading progress and put books into collections named after their tags.",
    settings: &[
        SettingSpec { key: "folder", label: "Books folder (blank: top level)", default: "" },
        SettingSpec { key: "formats", label: "Formats to send, best first", default: "kepub,epub,pdf,cbz,txt" },
        SettingSpec { key: "collections", label: "Make collections from tags (yes/no)", default: "yes" },
    ],
};

/// Where Kobo readers mount their storage internally; database content ids use it.
const ONBOARD: &str = "file:///mnt/onboard/";

impl Plugin for Kobo {
    fn manifest(&self) -> &'static Manifest {
        &MANIFEST
    }
    fn device_driver(&self) -> Option<&dyn DeviceDriver> {
        Some(self)
    }
}

impl DeviceDriver for Kobo {
    fn detect(&self, mounts: &[PathBuf], settings: &Settings) -> Vec<Box<dyn Device>> {
        mounts
            .iter()
            .filter(|m| m.join(".kobo").is_dir())
            .map(|m| Box::new(KoboDevice::new(m, settings)) as Box<dyn Device>)
            .collect()
    }
}

pub struct KoboDevice {
    folder: FolderDevice<LocalFs>,
    db: PathBuf,
    collections: bool,
}

impl KoboDevice {
    fn new(mount: &Path, settings: &Settings) -> KoboDevice {
        // `.kobo/version` reads `serial,kernel,firmware,...`.
        let version = std::fs::read_to_string(mount.join(".kobo/version")).unwrap_or_default();
        let fields: Vec<&str> = version.trim().split(',').collect();
        let detail = match (fields.first(), fields.get(2)) {
            (Some(serial), Some(firmware)) if !serial.is_empty() => format!("firmware {firmware}, serial {serial}"),
            _ => String::new(),
        };
        KoboDevice {
            folder: FolderDevice {
                fs: LocalFs { root: mount.to_path_buf() },
                info: DeviceInfo { id: mount.display().to_string(), name: "Kobo".into(), driver: MANIFEST.id, detail },
                books_dir: settings.get("folder").trim().trim_matches('/').to_string(),
                formats: format_list(settings.get("formats")),
            },
            db: mount.join(".kobo/KoboReader.sqlite"),
            collections: settings.get("collections").trim().eq_ignore_ascii_case("yes"),
        }
    }

    /// Progress from the reader's own database, for books it has imported.
    fn database_reading(&self) -> Result<Vec<(String, Reading)>> {
        if !self.db.exists() {
            return Ok(Vec::new());
        }
        let conn = Connection::open_with_flags(&self.db, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let mut stmt = conn.prepare(
            "SELECT ContentID, ___PercentRead, ReadStatus, DateLastRead FROM content
             WHERE ContentType = 6 AND ContentID LIKE 'file:///mnt/onboard/%' AND DateLastRead IS NOT NULL",
        )?;
        let rows = stmt.query_map([], |r| {
            let id: String = r.get(0)?;
            let percent: Option<f64> = r.get(1)?;
            let status: Option<i64> = r.get(2)?;
            let date: String = r.get(3)?;
            Ok((id, percent.unwrap_or(0.0), status == Some(2), date))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, percent, finished, date) = row?;
            let Some(path) = id.strip_prefix(ONBOARD) else { continue };
            // Stored as `2026-01-02T03:04:05Z`, sometimes with fractions of a second.
            let last_read = date.get(..19).map(|d| format!("{d}Z")).unwrap_or_default();
            out.push((path.to_string(), Reading { percent, finished, last_read, position: String::new() }));
        }
        Ok(out)
    }
}

impl Device for KoboDevice {
    fn info(&self) -> &DeviceInfo {
        &self.folder.info
    }
    fn formats(&self) -> &[String] {
        &self.folder.formats
    }
    fn books(&mut self) -> Result<Vec<DeviceBook>> {
        self.folder.books()
    }
    fn send(&mut self, book: &Book, file: &Path, ext: &str) -> Result<String> {
        self.folder.send(book, file, ext)
    }
    fn remove(&mut self, path: &str) -> Result<()> {
        self.folder.remove(path)
    }

    /// The database and KOReader sidecars both record progress; the later reading wins.
    fn reading(&mut self) -> Result<Vec<(String, Reading)>> {
        let mut latest: HashMap<String, Reading> = HashMap::new();
        for (path, r) in self.database_reading()?.into_iter().chain(self.folder.reading()?) {
            if latest.get(&path).is_none_or(|old| r.last_read > old.last_read) {
                latest.insert(path, r);
            }
        }
        let mut out: Vec<_> = latest.into_iter().collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(out)
    }

    /// Kobo lists a book in a collection once its database knows the book, which happens when
    /// the reader imports it after being unplugged; books it hasn't imported yet are skipped
    /// and picked up by the next sync.
    fn set_collections(&mut self, books: &[(String, Vec<String>)]) -> Result<usize> {
        if !self.collections || !self.db.exists() {
            return Ok(0);
        }
        let mut conn = Connection::open(&self.db)?;
        let tx = conn.transaction()?;
        let now = shelf_core::time::now_utc();
        let typed = tx.prepare("SELECT 1 FROM pragma_table_info('Shelf') WHERE name = 'Type'")?.exists([])?;
        let mut placed = 0;
        for (path, tags) in books {
            let content_id = format!("{ONBOARD}{path}");
            let known = tx.query_row("SELECT 1 FROM content WHERE ContentID = ?1", [&content_id], |_| Ok(())).optional()?;
            if known.is_none() {
                continue;
            }
            for tag in tags {
                let shelf: Option<String> =
                    tx.query_row("SELECT _IsDeleted FROM Shelf WHERE Name = ?1", [tag], |r| r.get(0)).optional()?;
                match shelf {
                    None if typed => tx.execute(
                        "INSERT INTO Shelf (CreationDate, InternalName, LastModified, Name, _IsDeleted, _IsVisible, _IsSynced, Id, Type)
                         VALUES (?1, ?2, ?1, ?2, 'false', 'true', 'false', ?2, 'UserTag')",
                        params![now, tag],
                    )?,
                    None => tx.execute(
                        "INSERT INTO Shelf (CreationDate, InternalName, LastModified, Name, _IsDeleted, _IsVisible, _IsSynced)
                         VALUES (?1, ?2, ?1, ?2, 'false', 'true', 'false')",
                        params![now, tag],
                    )?,
                    Some(d) if d == "true" => tx.execute("UPDATE Shelf SET _IsDeleted = 'false' WHERE Name = ?1", [tag])?,
                    Some(_) => 0,
                };
                let link: Option<String> = tx
                    .query_row("SELECT _IsDeleted FROM ShelfContent WHERE ShelfName = ?1 AND ContentId = ?2", [tag, &content_id], |r| r.get(0))
                    .optional()?;
                match link {
                    None => tx.execute(
                        "INSERT INTO ShelfContent (ShelfName, ContentId, DateModified, _IsDeleted, _IsSynced) VALUES (?1, ?2, ?3, 'false', 'false')",
                        params![tag, content_id, now],
                    )?,
                    Some(d) if d == "true" => tx.execute(
                        "UPDATE ShelfContent SET _IsDeleted = 'false', DateModified = ?3 WHERE ShelfName = ?1 AND ContentId = ?2",
                        params![tag, content_id, now],
                    )?,
                    Some(_) => 0,
                };
                placed += 1;
            }
        }
        tx.commit()?;
        Ok(placed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shelf_core::Library;

    /// The parts of a Kobo database this driver touches.
    fn fake_kobo(mount: &Path) {
        std::fs::create_dir_all(mount.join(".kobo")).unwrap();
        std::fs::write(mount.join(".kobo/version"), "N4181A0000001,4.1.15,4.38.21908,4.1.15,4.1.15,00000000-0000-0000-0000-000000000387\n").unwrap();
        let conn = Connection::open(mount.join(".kobo/KoboReader.sqlite")).unwrap();
        conn.execute_batch(
            "CREATE TABLE content (ContentID TEXT PRIMARY KEY, ContentType TEXT, ___PercentRead INTEGER, ReadStatus INTEGER, DateLastRead TEXT);
             CREATE TABLE Shelf (CreationDate TEXT, Id TEXT, InternalName TEXT, LastModified TEXT, Name TEXT, Type TEXT, _IsDeleted BOOL, _IsVisible BOOL, _IsSynced BOOL);
             CREATE TABLE ShelfContent (ShelfName TEXT, ContentId TEXT, DateModified TEXT, _IsDeleted BOOL, _IsSynced BOOL);",
        )
        .unwrap();
    }

    #[test]
    fn detects_sends_syncs_progress_and_writes_collections() {
        let dir = tempfile::tempdir().unwrap();
        let mount = dir.path().join("KOBOeReader");
        fake_kobo(&mount);
        let epub = dir.path().join("Dune - Frank Herbert.epub");
        shelf_core::epub::test_support::write_epub(&epub, "<dc:title>Dune</dc:title><dc:creator>Frank Herbert</dc:creator>", "<p>Spice.</p>");
        let mut lib = Library::open(&dir.path().join("lib")).unwrap();
        let plugins = crate::builtin();
        let id = plugins.import(&mut lib, &epub).unwrap();
        let mut meta = lib.book(id).unwrap().meta;
        meta.tags = vec!["Sci-Fi".into(), "Classics".into()];
        lib.update(id, &meta).unwrap();
        let mounts = vec![dir.path().join("elsewhere"), mount.clone()];

        assert!(plugins.devices(&lib, &mounts).is_empty(), "driver is disabled");
        plugins.set_enabled(&lib, "kobo", true).unwrap();
        plugins.set_enabled(&lib, "kepub-output", true).unwrap();
        let mut devices = plugins.devices(&lib, &mounts);
        assert_eq!(devices.len(), 1);
        let dev = devices[0].as_mut();
        assert_eq!(dev.info().detail, "firmware 4.38.21908, serial N4181A0000001");

        assert_eq!(plugins.send_to_device(&mut lib, dev, &[id]).unwrap(), "Sent 1 book(s) to Kobo");
        assert!(mount.join("Dune - Frank Herbert.kepub.epub").is_file(), "converted to KEPUB on the way");

        // The reader imports the book and the user reads some of it.
        let conn = Connection::open(mount.join(".kobo/KoboReader.sqlite")).unwrap();
        conn.execute(
            "INSERT INTO content VALUES ('file:///mnt/onboard/Dune - Frank Herbert.kepub.epub', '6', 42, 1, '2026-06-01T10:00:00.000')",
            [],
        )
        .unwrap();
        assert_eq!(
            plugins.sync_device(&mut lib, dev).unwrap(),
            "Synced Kobo: progress updated for 1 book(s), 2 collection entries"
        );
        let r = lib.book(id).unwrap().reading.unwrap();
        assert_eq!((r.percent, r.finished, r.last_read.as_str()), (42.0, false, "2026-06-01T10:00:00Z"));
        let shelves: Vec<String> =
            conn.prepare("SELECT ShelfName FROM ShelfContent ORDER BY ShelfName").unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
        assert_eq!(shelves, ["Classics", "Sci-Fi"]);
        plugins.sync_device(&mut lib, dev).unwrap();
        let count: i64 = conn.query_row("SELECT COUNT(*) FROM Shelf", [], |r| r.get(0)).unwrap();
        assert_eq!(count, 2, "syncing again adds no duplicates");
    }
}

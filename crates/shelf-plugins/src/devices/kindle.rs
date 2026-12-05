//! Kindles that connect as a USB drive (models before 2024; newer ones use MTP, which the
//! `mtp` driver handles).

use std::path::{Path, PathBuf};

use anyhow::Result;
use shelf_core::device::{Device, DeviceBook, DeviceInfo};
use shelf_core::plugin::{DeviceDriver, Manifest, Plugin, SettingSpec, Settings};
use shelf_core::{Book, Reading};

use super::{FolderDevice, LocalFs, format_list};

pub struct Kindle;

static MANIFEST: Manifest = Manifest {
    id: "kindle",
    name: "Kindle",
    description: "Finds Kindles plugged in over USB: send and remove books, and bring back KOReader progress. Enable MOBI output to send EPUB books.",
    settings: &[SettingSpec { key: "formats", label: "Formats to send, best first", default: "azw3,mobi,azw,pdf,txt" }],
};

impl Plugin for Kindle {
    fn manifest(&self) -> &'static Manifest {
        &MANIFEST
    }
    fn device_driver(&self) -> Option<&dyn DeviceDriver> {
        Some(self)
    }
}

impl DeviceDriver for Kindle {
    fn detect(&self, mounts: &[PathBuf], settings: &Settings) -> Vec<Box<dyn Device>> {
        mounts
            .iter()
            .filter(|m| m.join("documents").is_dir() && m.join("system").is_dir())
            .map(|m| Box::new(kindle_device(m, settings)) as Box<dyn Device>)
            .collect()
    }
}

fn kindle_device(mount: &Path, settings: &Settings) -> KindleDevice {
    let detail = std::fs::read_to_string(mount.join("system/version.txt")).unwrap_or_default().trim().to_string();
    KindleDevice(FolderDevice {
        fs: LocalFs { root: mount.to_path_buf() },
        info: DeviceInfo { id: mount.display().to_string(), name: "Kindle".into(), driver: MANIFEST.id, detail },
        books_dir: "documents".into(),
        formats: format_list(settings.get("formats")),
    })
}

pub struct KindleDevice(FolderDevice<LocalFs>);

impl Device for KindleDevice {
    fn info(&self) -> &DeviceInfo {
        &self.0.info
    }
    fn formats(&self) -> &[String] {
        &self.0.formats
    }
    fn books(&mut self) -> Result<Vec<DeviceBook>> {
        self.0.books()
    }
    fn send(&mut self, book: &Book, file: &Path, ext: &str) -> Result<String> {
        self.0.send(book, file, ext)
    }
    fn remove(&mut self, path: &str) -> Result<()> {
        self.0.remove(path)
    }
    fn reading(&mut self) -> Result<Vec<(String, Reading)>> {
        self.0.reading()
    }
    /// Kindle firmware keeps collections in a private, signed store with no supported way
    /// to write it over USB.
    fn set_collections(&mut self, _: &[(String, Vec<String>)]) -> Result<usize> {
        Ok(0)
    }
}

#[cfg(test)]
mod tests {
    use shelf_core::Library;

    #[test]
    fn sends_epub_as_mobi_into_documents() {
        let dir = tempfile::tempdir().unwrap();
        let mount = dir.path().join("Kindle");
        std::fs::create_dir_all(mount.join("documents")).unwrap();
        std::fs::create_dir_all(mount.join("system")).unwrap();
        let epub = dir.path().join("Emma - Jane Austen.epub");
        shelf_core::epub::test_support::write_epub(&epub, "<dc:title>Emma</dc:title><dc:creator>Jane Austen</dc:creator>", "<p>Hi.</p>");
        let mut lib = Library::open(&dir.path().join("lib")).unwrap();
        let plugins = crate::builtin();
        let id = plugins.import(&mut lib, &epub).unwrap();
        plugins.set_enabled(&lib, "kindle", true).unwrap();
        let mut devices = plugins.devices(&lib, std::slice::from_ref(&mount));
        let dev = devices[0].as_mut();
        let err = plugins.send_to_device(&mut lib, dev, &[id]).unwrap_err();
        assert_eq!(err.to_string(), "Emma: no format Kindle reads");
        plugins.set_enabled(&lib, "mobi-output", true).unwrap();
        plugins.send_to_device(&mut lib, dev, &[id]).unwrap();
        assert!(mount.join("documents/Emma - Jane Austen.mobi").is_file());
        assert_eq!(dev.books().unwrap()[0].book_id, Some(id));
    }
}

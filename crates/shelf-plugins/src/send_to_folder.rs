//! Copies books to a folder, such as a mounted e-reader or a synced directory.

use std::path::Path;

use anyhow::{Result, bail};
use shelf_core::plugin::{BookAction, Manifest, Plugin, SettingSpec, Settings};
use shelf_core::{BookId, Library};

use crate::devices::book_file_name;

pub struct SendToFolder;

static MANIFEST: Manifest = Manifest {
    id: "send-to-folder",
    name: "Send to folder",
    description: "Copies books to a folder: a mounted e-reader, a USB stick or a synced directory.",
    settings: &[
        SettingSpec { key: "folder", label: "Destination folder", default: "" },
        SettingSpec { key: "formats", label: "Preferred formats, in order", default: "epub,azw3,mobi,pdf,txt" },
    ],
};

impl Plugin for SendToFolder {
    fn manifest(&self) -> &'static Manifest {
        &MANIFEST
    }
    fn book_action(&self) -> Option<&dyn BookAction> {
        Some(self)
    }
}

impl BookAction for SendToFolder {
    fn label(&self) -> &'static str {
        "Send to folder"
    }

    fn run(&self, lib: &mut Library, books: &[BookId], settings: &Settings) -> Result<String> {
        let folder = settings.get("folder").trim();
        if folder.is_empty() {
            bail!("set the destination folder first (setting \"folder\")");
        }
        let folder = Path::new(folder);
        if !folder.is_dir() {
            bail!("{} is not a folder", folder.display());
        }
        let preferred: Vec<&str> = settings.get("formats").split(',').map(str::trim).collect();
        let mut sent = 0;
        for &id in books {
            let book = lib.book(id)?;
            let Some(ext) = preferred.iter().find(|e| book.has_format(e)).copied() else { continue };
            std::fs::copy(lib.format_path(id, ext)?, folder.join(book_file_name(&book, ext)))?;
            sent += 1;
        }
        Ok(format!("Sent {sent} of {} book(s) to {}", books.len(), folder.display()))
    }
}



#[cfg(test)]
mod tests {
    use super::*;
    use shelf_core::Metadata;

    #[test]
    fn copies_preferred_format_and_requires_a_folder() {
        let dir = tempfile::tempdir().unwrap();
        let mut lib = Library::open(&dir.path().join("lib")).unwrap();
        for ext in ["txt", "pdf"] {
            std::fs::write(dir.path().join(format!("b.{ext}")), ext).unwrap();
        }
        let meta = Metadata { title: "A: B".into(), authors: vec!["Ann".into()], ..Metadata::default() };
        let id = lib.add(&dir.path().join("b.txt"), &meta).unwrap();
        lib.add_format(id, &dir.path().join("b.pdf")).unwrap();

        let plugins = crate::builtin();
        plugins.set_enabled(&lib, "send-to-folder", true).unwrap();
        assert!(plugins.run_action(&mut lib, "send-to-folder", &[id]).is_err(), "no folder set");

        let out = dir.path().join("reader");
        std::fs::create_dir(&out).unwrap();
        plugins.set_setting(&lib, "send-to-folder", "folder", out.to_str().unwrap()).unwrap();
        plugins.run_action(&mut lib, "send-to-folder", &[id]).unwrap();
        assert_eq!(std::fs::read_to_string(out.join("A_ B - Ann.pdf")).unwrap(), "pdf");
    }
}

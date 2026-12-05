//! The plugins that ship with Shelf. Each is installed but starts disabled; enable one per
//! library from the CLI (`shelf plugins enable <id>`) or the GUI's Plugins page.

mod content_server;
mod devices;
mod email;
mod fb2;
mod kepub;
mod mobi;
mod open_library;
mod reader;
mod send_to_folder;
mod text;
mod txt_export;
mod url;

use shelf_core::Plugins;

/// Every pre-installed plugin.
pub fn builtin() -> Plugins {
    Plugins::new(vec![
        Box::new(fb2::Fb2Metadata),
        Box::new(txt_export::TxtExport),
        Box::new(mobi::MobiOutput),
        Box::new(kepub::KepubOutput),
        Box::new(reader::Reader),
        Box::new(send_to_folder::SendToFolder),
        Box::new(devices::kobo::Kobo),
        Box::new(devices::kindle::Kindle),
        Box::new(devices::mtp::Mtp),
        Box::new(email::Email),
        Box::new(open_library::OpenLibrary),
        Box::new(content_server::ContentServer),
    ])
}

#[cfg(test)]
mod tests {
    use shelf_core::Library;

    #[test]
    fn builtins_have_unique_ids_and_start_disabled() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::open(dir.path()).unwrap();
        let plugins = super::builtin();
        let mut ids: Vec<_> = plugins.all().map(|p| p.manifest().id).collect();
        let n = ids.len();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), n);
        assert_eq!(plugins.enabled(&lib).count(), 0);
    }
}

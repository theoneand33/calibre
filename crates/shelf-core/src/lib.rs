//! Shelf's core: the library store, book metadata, search and the plugin interface.
//! Everything here runs headless; the CLI and the GUI are thin layers over it.

pub mod device;
pub mod document;
pub mod epub;
pub mod library;
pub mod metadata;
pub mod plugin;
pub mod search;
pub mod time;

pub use library::{Book, BookId, Format, Library, Reading};
pub use metadata::Metadata;
pub use plugin::Plugins;
pub use search::{Query, Sort};

/// The library folder to use when none is given: `$SHELF_LIBRARY`, else `~/Shelf`.
pub fn default_library_root() -> std::path::PathBuf {
    if let Some(dir) = std::env::var_os("SHELF_LIBRARY") {
        return dir.into();
    }
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).unwrap_or_else(|| ".".into());
    std::path::PathBuf::from(home).join("Shelf")
}

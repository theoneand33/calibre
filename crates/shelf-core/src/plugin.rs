//! Plugins: optional features compiled in and switched on per library.
//!
//! A plugin offers one or more capabilities. Every plugin starts disabled; enabling one and its
//! settings are stored in the library's prefs, so the CLI, the GUI and a headless server share
//! them.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};

use crate::device::Device;
use crate::document::Document;
use crate::epub::Epub;
use crate::library::{Book, BookId, Library, Reading};
use crate::metadata::Metadata;

/// What a plugin is, shown in plugin lists.
pub struct Manifest {
    /// Stable identifier used on the command line and in prefs, such as `content-server`.
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub settings: &'static [SettingSpec],
}

pub struct SettingSpec {
    pub key: &'static str,
    pub label: &'static str,
    pub default: &'static str,
}

/// A plugin's settings, falling back to each setting's default.
#[derive(Clone, Debug, Default)]
pub struct Settings {
    values: HashMap<&'static str, String>,
}

impl Settings {
    /// The value of `key`; a key the manifest does not declare reads as empty.
    pub fn get(&self, key: &str) -> &str {
        self.values.get(key).map_or("", String::as_str)
    }
}

pub trait Plugin: Send + Sync {
    fn manifest(&self) -> &'static Manifest;
    /// Reads metadata from files of some formats.
    fn metadata_reader(&self) -> Option<&dyn MetadataReader> {
        None
    }
    /// Does something to selected books.
    fn book_action(&self) -> Option<&dyn BookAction> {
        None
    }
    /// Runs in the background until stopped.
    fn service(&self) -> Option<&dyn Service> {
        None
    }
    /// Makes one format from others.
    fn converter(&self) -> Option<&dyn Converter> {
        None
    }
    /// Finds connected devices of some kind.
    fn device_driver(&self) -> Option<&dyn DeviceDriver> {
        None
    }
    /// Opens books for reading in the app.
    fn book_reader(&self) -> Option<&dyn BookReader> {
        None
    }
}

pub trait Converter: Send + Sync {
    /// Formats it reads, best first.
    fn inputs(&self) -> &'static [&'static str];
    /// The format it writes.
    fn output(&self) -> &'static str;
    /// Write `output` from `input`, a file of `book`.
    fn convert(&self, input: &Path, output: &Path, book: &Book, settings: &Settings) -> Result<()>;
}

pub trait DeviceDriver: Send + Sync {
    /// The devices of this kind connected now. `mounts` are folders where drives appear.
    fn detect(&self, mounts: &[PathBuf], settings: &Settings) -> Vec<Box<dyn Device>>;
}

pub trait BookReader: Send + Sync {
    fn extensions(&self) -> &'static [&'static str];
    fn open(&self, path: &Path) -> Result<Document>;
}

pub trait MetadataReader: Send + Sync {
    /// Lowercase extensions without the dot.
    fn extensions(&self) -> &'static [&'static str];
    fn read(&self, path: &Path) -> Result<Metadata>;
}

pub trait BookAction: Send + Sync {
    /// The verb shown on buttons, such as "Convert to TXT".
    fn label(&self) -> &'static str;
    /// Act on `books`, returning a one-line summary for the user.
    fn run(&self, library: &mut Library, books: &[BookId], settings: &Settings) -> Result<String>;
}

pub trait Service: Send + Sync {
    /// Start serving the library at `root`. The service opens its own connection.
    fn start(&self, root: &Path, settings: &Settings) -> Result<Box<dyn RunningService>>;
}

pub trait RunningService: Send {
    /// Where the service can be reached, for display.
    fn address(&self) -> String;
    fn stop(self: Box<Self>);
}

/// Every installed plugin. Enabled state lives in a [`Library`], passed to each query.
pub struct Plugins {
    all: Vec<Box<dyn Plugin>>,
}

impl Plugins {
    pub fn new(all: Vec<Box<dyn Plugin>>) -> Plugins {
        Plugins { all }
    }

    pub fn all(&self) -> impl Iterator<Item = &dyn Plugin> {
        self.all.iter().map(|p| p.as_ref())
    }

    pub fn get(&self, id: &str) -> Result<&dyn Plugin> {
        match self.all().find(|p| p.manifest().id == id) {
            Some(p) => Ok(p),
            None => bail!("no plugin named {id:?}"),
        }
    }

    pub fn enabled<'a>(&'a self, lib: &'a Library) -> impl Iterator<Item = &'a dyn Plugin> + 'a {
        self.all().filter(move |p| is_enabled(lib, p.manifest().id))
    }

    pub fn is_enabled(&self, lib: &Library, id: &str) -> Result<bool> {
        self.get(id)?;
        Ok(is_enabled(lib, id))
    }

    pub fn set_enabled(&self, lib: &Library, id: &str, on: bool) -> Result<()> {
        self.get(id)?;
        lib.set_pref(&format!("plugin.{id}.enabled"), if on { "1" } else { "0" })
    }

    pub fn settings(&self, lib: &Library, id: &str) -> Result<Settings> {
        let manifest = self.get(id)?.manifest();
        let mut values = HashMap::new();
        for spec in manifest.settings {
            let stored = lib.pref(&setting_key(id, spec.key))?;
            values.insert(spec.key, stored.unwrap_or_else(|| spec.default.to_string()));
        }
        Ok(Settings { values })
    }

    pub fn set_setting(&self, lib: &Library, id: &str, key: &str, value: &str) -> Result<()> {
        let manifest = self.get(id)?.manifest();
        if !manifest.settings.iter().any(|s| s.key == key) {
            let known: Vec<_> = manifest.settings.iter().map(|s| s.key).collect();
            bail!("plugin {id} has no setting {key:?} (settings: {})", known.join(", "));
        }
        lib.set_pref(&setting_key(id, key), value)
    }

    /// Run enabled plugin `id`'s book action on `books`.
    pub fn run_action(&self, lib: &mut Library, id: &str, books: &[BookId]) -> Result<String> {
        let plugin = self.get(id)?;
        let Some(action) = plugin.book_action() else { bail!("plugin {id} has no book action") };
        if !is_enabled(lib, id) {
            bail!("plugin {id} is disabled; enable it first");
        }
        let settings = self.settings(lib, id)?;
        action.run(lib, books, &settings)
    }

    /// Start enabled plugin `id`'s service.
    pub fn start_service(&self, lib: &Library, id: &str) -> Result<Box<dyn RunningService>> {
        let plugin = self.get(id)?;
        let Some(service) = plugin.service() else { bail!("plugin {id} has no service") };
        if !is_enabled(lib, id) {
            bail!("plugin {id} is disabled; enable it first");
        }
        service.start(lib.root(), &self.settings(lib, id)?)
    }

    /// Formats enabled converters could add to `book`, which it doesn't have yet.
    pub fn conversions(&self, lib: &Library, book: &Book) -> Vec<&'static str> {
        let mut out: Vec<&'static str> = self
            .enabled(lib)
            .filter_map(|p| p.converter())
            .filter(|c| !book.has_format(c.output()) && c.inputs().iter().any(|i| book.has_format(i)))
            .map(|c| c.output())
            .collect();
        out.dedup();
        out
    }

    /// Add format `to` to book `id` with an enabled converter.
    pub fn convert(&self, lib: &mut Library, id: BookId, to: &str) -> Result<()> {
        let book = lib.book(id)?;
        let (plugin, converter, input) = self
            .enabled(lib)
            .filter_map(|p| Some((p, p.converter()?)))
            .filter(|(_, c)| c.output() == to)
            .find_map(|(p, c)| c.inputs().iter().find(|i| book.has_format(i)).map(|i| (p, c, *i)))
            .ok_or_else(|| anyhow!("no enabled converter makes {} from the formats of {:?}", to.to_uppercase(), book.meta.title))?;
        let settings = self.settings(lib, plugin.manifest().id)?;
        let dir = tempfile_dir(lib)?;
        let output = dir.join(format!("{id}.{to}"));
        let result = converter
            .convert(&lib.format_path(id, input)?, &output, &book, &settings)
            .with_context(|| format!("converting {:?} to {}", book.meta.title, to.to_uppercase()))
            .and_then(|()| lib.add_format(id, &output));
        let _ = std::fs::remove_dir_all(&dir);
        result
    }

    /// Every device enabled drivers find.
    pub fn devices(&self, lib: &Library, mounts: &[PathBuf]) -> Vec<Box<dyn Device>> {
        let mut out = Vec::new();
        for p in self.enabled(lib) {
            if let (Some(driver), Ok(settings)) = (p.device_driver(), self.settings(lib, p.manifest().id)) {
                out.extend(driver.detect(mounts, &settings));
            }
        }
        out
    }

    /// Copy `books` to `device` in the first format on its list that each book has or an
    /// enabled converter can make; converted formats are kept in the library.
    pub fn send_to_device(&self, lib: &mut Library, device: &mut dyn Device, books: &[BookId]) -> Result<String> {
        let wanted = device.formats().to_vec();
        let mut sent = 0;
        let mut failed = Vec::new();
        for &id in books {
            let book = lib.book(id)?;
            // The device's first choice that the book has or a converter can make.
            let possible = self.conversions(lib, &book);
            let Some(ext) = wanted.iter().find(|w| book.has_format(w) || possible.contains(&w.as_str())).cloned() else {
                failed.push(format!("{}: no format {} reads", book.meta.title, device.info().name));
                continue;
            };
            if !book.has_format(&ext)
                && let Err(e) = self.convert(lib, id, &ext)
            {
                failed.push(format!("{e:#}"));
                continue;
            }
            let book = lib.book(id)?;
            match device.send(&book, &lib.format_path(id, &ext)?, &ext) {
                Ok(_) => sent += 1,
                Err(e) => failed.push(format!("{}: {e:#}", book.meta.title)),
            }
        }
        summary(format!("Sent {sent} book(s) to {}", device.info().name), sent, &failed)
    }

    /// Bring reading progress from `device` into the library, where the device's is newer,
    /// and put books on the device into collections named after their tags.
    pub fn sync_device(&self, lib: &mut Library, device: &mut dyn Device) -> Result<String> {
        let on_device: HashMap<String, BookId> =
            device.books()?.into_iter().filter_map(|b| Some((b.path, b.book_id?))).collect();
        let mut updated = 0;
        for (path, r) in device.reading()? {
            let Some(&id) = on_device.get(&path) else { continue };
            let Ok(book) = lib.book(id) else { continue };
            if book.reading.as_ref().is_none_or(|old| r.last_read > old.last_read) {
                // The device's position means nothing to the built-in reader.
                lib.set_reading(id, &Reading { position: String::new(), ..r })?;
                updated += 1;
            }
        }
        let mut tagged = Vec::new();
        for (path, &id) in &on_device {
            if let Ok(book) = lib.book(id)
                && !book.meta.tags.is_empty()
            {
                tagged.push((path.clone(), book.meta.tags));
            }
        }
        tagged.sort();
        let placed = device.set_collections(&tagged)?;
        let mut msg = format!("Synced {}: progress updated for {updated} book(s)", device.info().name);
        if placed > 0 {
            msg.push_str(&format!(", {placed} collection entries"));
        }
        Ok(msg)
    }

    /// An enabled reader for one of `book`'s formats, with that format.
    pub fn reader_for<'a>(&'a self, lib: &'a Library, book: &Book) -> Option<(&'a dyn BookReader, String)> {
        self.enabled(lib).filter_map(|p| p.book_reader()).find_map(move |r| {
            r.extensions().iter().find(|e| book.has_format(e)).map(|e| (r, e.to_string()))
        })
    }

    /// Open book `id` with an enabled reader.
    pub fn open_document(&self, lib: &Library, id: BookId) -> Result<Document> {
        let book = lib.book(id)?;
        let (reader, ext) = self
            .reader_for(lib, &book)
            .ok_or_else(|| anyhow!("no enabled reader opens the formats of {:?}", book.meta.title))?;
        reader.open(&lib.format_path(id, &ext)?)
    }

    /// Metadata for a file about to be added: from an enabled plugin reader or the built-in
    /// EPUB reader, with gaps filled from the file name.
    pub fn read_metadata(&self, lib: &Library, path: &Path) -> Metadata {
        let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        let from_plugin = self
            .enabled(lib)
            .filter_map(|p| p.metadata_reader())
            .find(|r| r.extensions().contains(&ext.as_str()))
            .and_then(|r| r.read(path).ok());
        let mut meta = from_plugin
            .or_else(|| (ext == "epub").then(|| Epub::open(path).ok().map(|e| e.metadata().clone())).flatten())
            .unwrap_or_default();
        meta.fill_from(Metadata::from_file_name(path));
        meta
    }

    /// Add `path` to the library with metadata from [`Plugins::read_metadata`].
    pub fn import(&self, lib: &mut Library, path: &Path) -> Result<BookId> {
        let meta = self.read_metadata(lib, path);
        lib.add(path, &meta)
    }
}

/// A fresh scratch folder inside the library, so outputs land on the library's disk.
fn tempfile_dir(lib: &Library) -> Result<PathBuf> {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = lib.root().join(".tmp").join(format!("{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// `ok` when nothing failed; with failures listed, or an error when nothing succeeded.
fn summary(ok: String, done: usize, failed: &[String]) -> Result<String> {
    match (done, failed.is_empty()) {
        (_, true) => Ok(ok),
        (0, false) => bail!("{}", failed.join("; ")),
        _ => Ok(format!("{ok}; failed: {}", failed.join("; "))),
    }
}

fn is_enabled(lib: &Library, id: &str) -> bool {
    lib.pref(&format!("plugin.{id}.enabled")).ok().flatten().as_deref() == Some("1")
}

fn setting_key(id: &str, key: &str) -> String {
    format!("plugin.{id}.setting.{key}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::DeviceInfo;
    use std::fs;

    struct Upper;
    static UPPER: Manifest = Manifest {
        id: "upper",
        name: "Upper",
        description: "Uppercases titles",
        settings: &[SettingSpec { key: "suffix", label: "Suffix", default: "!" }],
    };
    impl Plugin for Upper {
        fn manifest(&self) -> &'static Manifest {
            &UPPER
        }
        fn book_action(&self) -> Option<&dyn BookAction> {
            Some(self)
        }
        fn metadata_reader(&self) -> Option<&dyn MetadataReader> {
            Some(self)
        }
    }
    impl BookAction for Upper {
        fn label(&self) -> &'static str {
            "Uppercase"
        }
        fn run(&self, lib: &mut Library, books: &[BookId], s: &Settings) -> Result<String> {
            for &id in books {
                let mut m = lib.book(id)?.meta;
                m.title = format!("{}{}", m.title.to_uppercase(), s.get("suffix"));
                lib.update(id, &m)?;
            }
            Ok(format!("{} done", books.len()))
        }
    }
    impl MetadataReader for Upper {
        fn extensions(&self) -> &'static [&'static str] {
            &["txt"]
        }
        fn read(&self, _: &Path) -> Result<Metadata> {
            Ok(Metadata { title: "From plugin".into(), ..Metadata::default() })
        }
    }

    #[test]
    fn plugins_start_disabled_and_gate_their_capabilities() {
        let dir = tempfile::tempdir().unwrap();
        let mut lib = Library::open(dir.path()).unwrap();
        let plugins = Plugins::new(vec![Box::new(Upper)]);
        let file = dir.path().join("my book - Ann.txt");
        fs::write(&file, "x").unwrap();

        assert!(!plugins.is_enabled(&lib, "upper").unwrap());
        let id = plugins.import(&mut lib, &file).unwrap();
        assert_eq!(lib.book(id).unwrap().meta.title, "my book", "disabled reader is skipped");
        assert!(plugins.run_action(&mut lib, "upper", &[id]).is_err());

        plugins.set_enabled(&lib, "upper", true).unwrap();
        plugins.set_setting(&lib, "upper", "suffix", "?").unwrap();
        assert!(plugins.set_setting(&lib, "upper", "nope", "x").is_err());
        assert_eq!(plugins.run_action(&mut lib, "upper", &[id]).unwrap(), "1 done");
        assert_eq!(lib.book(id).unwrap().meta.title, "MY BOOK?");

        let meta = plugins.read_metadata(&lib, &file);
        assert_eq!((meta.title.as_str(), meta.authors.clone()), ("From plugin", vec!["Ann".to_string()]));
        assert!(plugins.get("missing").is_err());
    }

    /// Converts TXT to "up" by uppercasing.
    struct ToUp;
    static TO_UP: Manifest = Manifest { id: "to-up", name: "To UP", description: "", settings: &[] };
    impl Plugin for ToUp {
        fn manifest(&self) -> &'static Manifest {
            &TO_UP
        }
        fn converter(&self) -> Option<&dyn Converter> {
            Some(self)
        }
    }
    impl Converter for ToUp {
        fn inputs(&self) -> &'static [&'static str] {
            &["txt"]
        }
        fn output(&self) -> &'static str {
            "up"
        }
        fn convert(&self, input: &Path, output: &Path, _: &Book, _: &Settings) -> Result<()> {
            Ok(fs::write(output, fs::read_to_string(input)?.to_uppercase())?)
        }
    }

    /// A device that reads only "up" files, keeping them in memory.
    struct Shelf {
        info: DeviceInfo,
        formats: Vec<String>,
        files: Vec<(String, BookId, String)>,
        collections: Vec<(String, Vec<String>)>,
    }
    impl Device for Shelf {
        fn info(&self) -> &DeviceInfo {
            &self.info
        }
        fn formats(&self) -> &[String] {
            &self.formats
        }
        fn books(&mut self) -> Result<Vec<crate::device::DeviceBook>> {
            Ok(self
                .files
                .iter()
                .map(|(path, id, _)| crate::device::DeviceBook {
                    path: path.clone(),
                    title: String::new(),
                    authors: vec![],
                    size: 0,
                    book_id: Some(*id),
                })
                .collect())
        }
        fn send(&mut self, book: &Book, file: &Path, ext: &str) -> Result<String> {
            let path = format!("{}.{ext}", book.id);
            self.files.push((path.clone(), book.id, fs::read_to_string(file)?));
            Ok(path)
        }
        fn remove(&mut self, _: &str) -> Result<()> {
            Ok(())
        }
        fn reading(&mut self) -> Result<Vec<(String, Reading)>> {
            Ok(self
                .files
                .iter()
                .map(|(p, _, _)| (p.clone(), Reading { percent: 50.0, last_read: "2026-05-01T00:00:00Z".into(), ..Reading::default() }))
                .collect())
        }
        fn set_collections(&mut self, books: &[(String, Vec<String>)]) -> Result<usize> {
            self.collections = books.to_vec();
            Ok(books.iter().map(|(_, c)| c.len()).sum())
        }
    }

    #[test]
    fn sending_converts_when_needed_and_sync_brings_progress_back() {
        let dir = tempfile::tempdir().unwrap();
        let mut lib = Library::open(dir.path()).unwrap();
        let plugins = Plugins::new(vec![Box::new(ToUp)]);
        let file = dir.path().join("Book - Ann.txt");
        fs::write(&file, "quiet").unwrap();
        let id = plugins.import(&mut lib, &file).unwrap();
        let mut device = Shelf {
            info: DeviceInfo { id: "x".into(), name: "Test reader".into(), driver: "test", detail: String::new() },
            formats: vec!["up".into()],
            files: vec![],
            collections: vec![],
        };

        assert!(plugins.send_to_device(&mut lib, &mut device, &[id]).is_err(), "converter is disabled");
        plugins.set_enabled(&lib, "to-up", true).unwrap();
        assert_eq!(plugins.conversions(&lib, &lib.book(id).unwrap()), ["up"]);
        assert_eq!(plugins.send_to_device(&mut lib, &mut device, &[id]).unwrap(), "Sent 1 book(s) to Test reader");
        assert_eq!(device.files[0].2, "QUIET");
        assert!(lib.book(id).unwrap().has_format("up"), "the converted format is kept");
        assert!(!dir.path().join(".tmp").read_dir().unwrap().any(|_| true), "scratch files are removed");

        let mut meta = lib.book(id).unwrap().meta;
        meta.tags = vec!["Fiction".into()];
        lib.update(id, &meta).unwrap();
        lib.set_reading(id, &Reading { percent: 10.0, last_read: "2026-01-01T00:00:00Z".into(), position: "0:3".into(), ..Reading::default() }).unwrap();
        let msg = plugins.sync_device(&mut lib, &mut device).unwrap();
        assert_eq!(msg, "Synced Test reader: progress updated for 1 book(s), 1 collection entries");
        let r = lib.book(id).unwrap().reading.unwrap();
        assert_eq!((r.percent, r.position.as_str()), (50.0, ""));
        assert_eq!(device.collections, [(format!("{id}.up"), vec!["Fiction".to_string()])]);
        assert_eq!(plugins.sync_device(&mut lib, &mut device).unwrap(), "Synced Test reader: progress updated for 0 book(s), 1 collection entries", "older progress is ignored");
    }
}

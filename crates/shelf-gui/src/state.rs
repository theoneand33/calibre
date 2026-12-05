//! The app's state and everything that changes it. Views read this; handlers call its methods.

use std::collections::HashMap;
use std::path::PathBuf;

use rune::TextEdit;
use shelf_core::device::{Device, DeviceBook};
use shelf_core::document::{self, Document};
use shelf_core::metadata::{split_names, split_tags};
use shelf_core::plugin::RunningService;
use shelf_core::{Book, BookId, Library, Plugins, Query, Reading, Sort};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Library,
    Plugins,
    /// The device in `State::open_device`.
    Device,
    /// The book in `State::reader`.
    Reader,
}

/// A book open in the reader.
pub struct ReaderState {
    pub book_id: BookId,
    pub title: String,
    pub doc: Document,
    pub pages: Vec<document::Page>,
    pub page: usize,
    pub font: f32,
    /// The chapter list is open beside the text.
    pub contents: bool,
}

/// Reader font sizes, in points.
pub const FONT_SIZES: [f32; 5] = [14.0, 16.0, 18.0, 21.0, 24.0];
/// Seconds between looks for newly connected devices.
const SCAN_EVERY: f64 = 2.0;

/// The metadata form shown while editing a book.
pub struct EditForm {
    pub id: BookId,
    pub title: TextEdit,
    pub authors: TextEdit,
    pub tags: TextEdit,
    pub series: TextEdit,
    pub series_index: TextEdit,
    pub publisher: TextEdit,
}

pub struct Status {
    pub text: String,
    pub error: bool,
}

pub struct State {
    pub lib: Library,
    pub plugins: Plugins,
    pub page: Page,
    /// Every book, refreshed from the library after each change.
    pub books: Vec<Book>,
    /// Indices into `books` that match the search, in display order.
    pub shown: Vec<usize>,
    pub search: TextEdit,
    pub sort: Sort,
    pub selected: Option<BookId>,
    pub edit: Option<EditForm>,
    /// The selected book's Remove button was pressed once and now asks to confirm.
    pub confirm_remove: bool,
    pub status: Option<Status>,
    /// Plugin setting fields, by plugin id and setting key.
    pub setting_edits: HashMap<(&'static str, &'static str), TextEdit>,
    pub running: HashMap<&'static str, Box<dyn RunningService>>,
    /// Overrides the system appearance (headless scenes).
    pub force_dark: Option<bool>,
    /// Folders to search for devices besides the system's removable drives.
    pub extra_mounts: Vec<PathBuf>,
    pub devices: Vec<Box<dyn Device>>,
    /// When devices were last looked for, in seconds since start.
    pub last_scan: Option<f64>,
    /// The device shown on the device page, by id, with its books as last listed.
    pub open_device: Option<String>,
    pub device_books: Vec<DeviceBook>,
    pub reader: Option<ReaderState>,
}

impl State {
    pub fn new(lib: Library, plugins: Plugins, extra_mounts: Vec<PathBuf>) -> State {
        let mut s = State {
            lib,
            plugins,
            page: Page::Library,
            books: Vec::new(),
            shown: Vec::new(),
            search: TextEdit::new(""),
            sort: Sort::Title,
            selected: None,
            edit: None,
            confirm_remove: false,
            status: None,
            setting_edits: HashMap::new(),
            running: HashMap::new(),
            force_dark: None,
            extra_mounts,
            devices: Vec::new(),
            last_scan: None,
            open_device: None,
            device_books: Vec::new(),
            reader: None,
        };
        s.reload_settings();
        s.refresh();
        s.scan_devices();
        s
    }

    /// Look for devices every few seconds; returns whether the list changed.
    pub fn poll_devices(&mut self, now: f64) -> bool {
        if self.last_scan.is_some_and(|t| now - t < SCAN_EVERY) {
            return false;
        }
        self.last_scan = Some(now);
        self.scan_devices()
    }

    /// Refresh the device list, keeping devices still connected (and their open connections).
    pub fn scan_devices(&mut self) -> bool {
        let mut mounts = shelf_core::device::mount_points();
        mounts.extend(self.extra_mounts.iter().cloned());
        let found = self.plugins.devices(&self.lib, &mounts);
        let before: Vec<String> = self.devices.iter().map(|d| d.info().id.clone()).collect();
        let now: Vec<String> = found.iter().map(|d| d.info().id.clone()).collect();
        if before == now {
            return false;
        }
        let mut kept: Vec<Box<dyn Device>> = std::mem::take(&mut self.devices);
        kept.retain(|d| now.contains(&d.info().id));
        for d in found {
            if !kept.iter().any(|k| k.info().id == d.info().id) {
                // Devices already there at startup are not news.
                if self.last_scan.is_some() {
                    self.ok(format!("{} connected", d.info().name));
                }
                kept.push(d);
            }
        }
        kept.sort_by(|a, b| a.info().id.cmp(&b.info().id));
        self.devices = kept;
        if self.open_device.as_ref().is_some_and(|id| !now.contains(id)) {
            self.open_device = None;
            self.device_books.clear();
            if self.page == Page::Device {
                self.page = Page::Library;
                self.ok("Device disconnected".into());
            }
        }
        true
    }

    fn device_mut(&mut self, id: &str) -> Option<&mut Box<dyn Device>> {
        self.devices.iter_mut().find(|d| d.info().id == id)
    }

    pub fn show_device(&mut self, id: &str) {
        self.open_device = Some(id.to_string());
        self.page = Page::Device;
        self.list_device_books();
    }

    fn list_device_books(&mut self) {
        let Some(id) = self.open_device.clone() else { return };
        let Some(dev) = self.device_mut(&id) else { return };
        match dev.books() {
            Ok(books) => self.device_books = books,
            Err(e) => self.fail(e),
        }
    }

    pub fn send_selected(&mut self, device: &str) {
        let Some(book) = self.selected else { return };
        let Some(idx) = self.devices.iter().position(|d| d.info().id == device) else { return };
        let result = self.plugins.send_to_device(&mut self.lib, self.devices[idx].as_mut(), &[book]);
        self.report(result);
        self.refresh();
        self.list_device_books();
    }

    pub fn sync_device(&mut self, device: &str) {
        let Some(idx) = self.devices.iter().position(|d| d.info().id == device) else { return };
        let result = self.plugins.sync_device(&mut self.lib, self.devices[idx].as_mut());
        self.report(result);
        self.refresh();
    }

    pub fn remove_from_device(&mut self, path: &str) {
        let Some(id) = self.open_device.clone() else { return };
        let Some(dev) = self.device_mut(&id) else { return };
        let result = dev.remove(path).map(|()| format!("Removed {path}"));
        self.report(result);
        self.list_device_books();
    }

    pub fn convert_selected(&mut self, format: &str) {
        let Some(id) = self.selected else { return };
        let result = self.plugins.convert(&mut self.lib, id, format).map(|()| format!("Added {}", format.to_uppercase()));
        self.report(result);
        self.refresh();
    }

    /// Open the selected book in the reader where it was left.
    pub fn open_reader(&mut self) {
        let Some(book) = self.selected_book().cloned() else { return };
        match self.plugins.open_document(&self.lib, book.id) {
            Ok(doc) => {
                let font = FONT_SIZES[1];
                let pages = doc.pages(page_chars(font));
                let page = book.reading.as_ref().map_or(0, |r| Document::find_page(&pages, &r.position, r.percent, &doc));
                self.reader = Some(ReaderState { book_id: book.id, title: book.meta.title.clone(), doc, pages, page, font, contents: false });
                self.page = Page::Reader;
            }
            Err(e) => self.fail(e),
        }
    }

    /// Move `by` pages, saving the new place.
    pub fn turn(&mut self, by: isize) {
        let Some(r) = self.reader.as_mut() else { return };
        let last = r.pages.len().saturating_sub(1);
        let next = (r.page as isize + by).clamp(0, last as isize) as usize;
        if next == r.page {
            return;
        }
        r.page = next;
        self.save_place();
    }

    pub fn go_to_chapter(&mut self, chapter: usize) {
        let Some(r) = self.reader.as_mut() else { return };
        r.contents = false;
        if let Some(i) = r.pages.iter().position(|p| p.chapter == chapter) {
            r.page = i;
            self.save_place();
        }
    }

    /// Step through `FONT_SIZES`, keeping the place.
    pub fn change_font(&mut self, by: isize) {
        let Some(r) = self.reader.as_mut() else { return };
        let at = FONT_SIZES.iter().position(|&f| f == r.font).unwrap_or(1) as isize;
        let font = FONT_SIZES[(at + by).clamp(0, FONT_SIZES.len() as isize - 1) as usize];
        let position = Document::position(&r.pages[r.page]);
        r.font = font;
        r.pages = r.doc.pages(page_chars(font));
        r.page = Document::find_page(&r.pages, &position, 0.0, &r.doc);
    }

    pub fn close_reader(&mut self) {
        self.reader = None;
        self.page = Page::Library;
        self.refresh();
    }

    fn save_place(&mut self) {
        let Some(r) = &self.reader else { return };
        let page = r.pages[r.page];
        let percent = r.doc.percent(&page);
        let reading = Reading {
            percent,
            finished: r.page + 1 == r.pages.len(),
            last_read: shelf_core::time::now_utc(),
            position: Document::position(&page),
        };
        if let Err(e) = self.lib.set_reading(r.book_id, &reading) {
            self.fail(e);
        }
    }

    fn report(&mut self, result: anyhow::Result<String>) {
        match result {
            Ok(msg) => self.ok(msg),
            Err(e) => self.fail(e),
        }
    }

    pub fn selected_book(&self) -> Option<&Book> {
        self.selected.and_then(|id| self.books.iter().find(|b| b.id == id))
    }

    /// Reload books from the library and re-apply search and sort.
    pub fn refresh(&mut self) {
        match self.lib.books() {
            Ok(books) => self.books = books,
            Err(e) => self.fail(e),
        }
        self.apply_filter();
        if self.selected.is_some() && self.selected_book().is_none() {
            self.selected = None;
        }
    }

    pub fn apply_filter(&mut self) {
        let q = Query::parse(&self.search.text);
        self.sort.apply(&mut self.books);
        self.shown = (0..self.books.len()).filter(|&i| q.matches(&self.books[i])).collect();
    }

    pub fn set_search(&mut self, text: &str) {
        self.search.replace_text(text);
        self.page = Page::Library;
        self.apply_filter();
    }

    pub fn set_sort(&mut self, sort: Sort) {
        self.sort = sort;
        self.apply_filter();
    }

    pub fn select(&mut self, id: BookId) {
        if self.selected != Some(id) {
            self.edit = None;
            self.confirm_remove = false;
        }
        self.selected = Some(id);
    }

    pub fn import(&mut self, paths: &[PathBuf]) {
        let mut added = 0;
        let mut failed = Vec::new();
        let mut last = None;
        for path in paths {
            match self.plugins.import(&mut self.lib, path) {
                Ok(id) => {
                    added += 1;
                    last = Some(id);
                }
                Err(e) => failed.push(format!("{}: {e:#}", path.display())),
            }
        }
        self.refresh();
        if let Some(id) = last {
            self.select(id);
        }
        if failed.is_empty() {
            self.ok(format!("Added {added} book(s)"));
        } else {
            self.status = Some(Status { text: format!("Added {added}; failed {}", failed.join("; ")), error: true });
        }
    }

    pub fn start_edit(&mut self) {
        let Some(b) = self.selected_book() else { return };
        let m = &b.meta;
        self.edit = Some(EditForm {
            id: b.id,
            title: TextEdit::new(m.title.clone()),
            authors: TextEdit::new(m.authors.join(" & ")),
            tags: TextEdit::new(m.tags.join(", ")),
            series: TextEdit::new(m.series.clone().unwrap_or_default()),
            series_index: TextEdit::new(format_index(m.series_index)),
            publisher: TextEdit::new(m.publisher.clone()),
        });
    }

    pub fn save_edit(&mut self) {
        let Some(form) = self.edit.take() else { return };
        let Some(book) = self.books.iter().find(|b| b.id == form.id) else { return };
        let mut m = book.meta.clone();
        m.title = form.title.text.trim().to_string();
        m.authors = split_names(&form.authors.text);
        m.tags = split_tags(&form.tags.text);
        m.series = Some(form.series.text.trim().to_string()).filter(|s| !s.is_empty());
        m.series_index = form.series_index.text.trim().parse().unwrap_or(1.0);
        m.publisher = form.publisher.text.trim().to_string();
        match self.lib.update(form.id, &m) {
            Ok(()) => self.ok("Saved".into()),
            Err(e) => self.fail(e),
        }
        self.refresh();
    }

    pub fn remove_selected(&mut self) {
        let Some(id) = self.selected else { return };
        if !self.confirm_remove {
            self.confirm_remove = true;
            return;
        }
        self.confirm_remove = false;
        match self.lib.remove(id) {
            Ok(()) => self.ok("Removed 1 book".into()),
            Err(e) => self.fail(e),
        }
        self.refresh();
    }

    pub fn run_action(&mut self, plugin: &str) {
        let Some(id) = self.selected else { return };
        match self.plugins.run_action(&mut self.lib, plugin, &[id]) {
            Ok(msg) => self.ok(msg),
            Err(e) => self.fail(e),
        }
        self.refresh();
    }

    pub fn toggle_plugin(&mut self, id: &'static str) {
        let on = !self.plugins.is_enabled(&self.lib, id).unwrap_or(false);
        if !on && let Some(running) = self.running.remove(id) {
            running.stop();
        }
        match self.plugins.set_enabled(&self.lib, id, on) {
            Ok(()) => self.ok(format!("{} {}", self.plugin_name(id), if on { "enabled" } else { "disabled" })),
            Err(e) => self.fail(e),
        }
    }

    pub fn save_settings(&mut self, id: &'static str) {
        let values: Vec<_> = self
            .setting_edits
            .iter()
            .filter(|((pid, _), _)| *pid == id)
            .map(|((_, key), edit)| (*key, edit.text.clone()))
            .collect();
        for (key, value) in values {
            if let Err(e) = self.plugins.set_setting(&self.lib, id, key, &value) {
                return self.fail(e);
            }
        }
        self.ok(format!("{} settings saved", self.plugin_name(id)));
    }

    pub fn toggle_service(&mut self, id: &'static str) {
        if let Some(running) = self.running.remove(id) {
            running.stop();
            return self.ok(format!("{} stopped", self.plugin_name(id)));
        }
        match self.plugins.start_service(&self.lib, id) {
            Ok(running) => {
                self.ok(format!("{} running at {}", self.plugin_name(id), running.address()));
                self.running.insert(id, running);
            }
            Err(e) => self.fail(e),
        }
    }

    fn reload_settings(&mut self) {
        for p in self.plugins.all() {
            let m = p.manifest();
            let Ok(values) = self.plugins.settings(&self.lib, m.id) else { continue };
            for spec in m.settings {
                self.setting_edits.insert((m.id, spec.key), TextEdit::new(values.get(spec.key)));
            }
        }
    }

    fn plugin_name(&self, id: &str) -> &'static str {
        self.plugins.get(id).map_or("Plugin", |p| p.manifest().name)
    }

    fn ok(&mut self, text: String) {
        self.status = Some(Status { text, error: false });
    }

    fn fail(&mut self, e: anyhow::Error) {
        self.status = Some(Status { text: format!("{e:#}"), error: true });
    }
}

/// Characters per reader page at a font size: about a screen's worth at a 680-point column.
fn page_chars(font: f32) -> usize {
    (1500.0 * (16.0 / font).powi(2)) as usize
}

pub fn format_index(i: f64) -> String {
    if i.fract() == 0.0 { format!("{}", i as i64) } else { format!("{i}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state_with_books(dir: &std::path::Path, titles: &[&str]) -> State {
        let lib = Library::open(&dir.join("lib")).unwrap();
        let mut s = State::new(lib, shelf_plugins::builtin(), vec![dir.join("mnt")]);
        let paths: Vec<_> = titles
            .iter()
            .map(|t| {
                let p = dir.join(format!("{t}.txt"));
                std::fs::write(&p, t).unwrap();
                p
            })
            .collect();
        s.import(&paths);
        s
    }

    #[test]
    fn import_search_edit_and_two_step_remove() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = state_with_books(dir.path(), &["Beta - Bo Ek", "Alpha - Ann Lee"]);
        assert_eq!(s.status.as_ref().unwrap().text, "Added 2 book(s)");
        let titles = |s: &State| s.shown.iter().map(|&i| s.books[i].meta.title.clone()).collect::<Vec<_>>();
        assert_eq!(titles(&s), ["Alpha", "Beta"]);
        assert_eq!(s.selected_book().unwrap().meta.title, "Alpha", "last import is selected");

        s.set_search("author:ek");
        assert_eq!(titles(&s), ["Beta"]);
        s.set_search("");

        s.start_edit();
        s.edit.as_mut().unwrap().tags.replace_text("x, y");
        s.edit.as_mut().unwrap().series_index.replace_text("2.5");
        s.save_edit();
        let b = s.selected_book().unwrap();
        assert_eq!((b.meta.tags.clone(), b.meta.series_index), (vec!["x".to_string(), "y".to_string()], 2.5));

        s.remove_selected();
        assert_eq!(s.books.len(), 2, "first press only asks to confirm");
        s.remove_selected();
        assert_eq!(titles(&s), ["Beta"]);
        assert!(s.selected.is_none());
    }

    #[test]
    fn plugins_toggle_save_settings_and_run_services() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = state_with_books(dir.path(), &["One"]);
        s.run_action("txt-export");
        assert!(s.status.as_ref().unwrap().error, "disabled plugins refuse to run");

        s.toggle_plugin("content-server");
        s.setting_edits.get_mut(&("content-server", "listen")).unwrap().replace_text("127.0.0.1:0");
        s.save_settings("content-server");
        s.toggle_service("content-server");
        assert!(s.running.contains_key("content-server"), "{}", s.status.as_ref().unwrap().text);
        s.toggle_plugin("content-server");
        assert!(s.running.is_empty(), "disabling stops the service");
    }

    #[test]
    fn reader_pages_save_progress_and_reopen_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = state_with_books(dir.path(), &[]);
        let long: String = (0..300).map(|i| format!("Paragraph {i} with some words in it.\n\n")).collect();
        let path = dir.path().join("Long - Ann.txt");
        std::fs::write(&path, &long).unwrap();
        s.import(&[path]);
        s.open_reader();
        assert!(s.status.as_ref().unwrap().error, "reader plugin is disabled");
        s.toggle_plugin("reader");
        s.open_reader();
        assert_eq!(s.page, Page::Reader);
        let pages = s.reader.as_ref().unwrap().pages.len();
        assert!(pages > 1, "{pages} pages");
        s.turn(1);
        s.change_font(2);
        s.close_reader();
        let r = s.selected_book().unwrap().reading.clone().unwrap();
        assert!(r.percent > 0.0 && !r.finished && !r.position.is_empty(), "{r:?}");
        s.open_reader();
        let reader = s.reader.as_ref().unwrap();
        assert_eq!(reader.page, 1, "reopens on the page last turned to");
        s.go_to_chapter(0);
        assert_eq!(s.reader.as_ref().unwrap().page, 0);
        s.turn(10_000);
        s.close_reader();
        assert!(s.selected_book().unwrap().reading.as_ref().unwrap().finished);
    }

    #[test]
    fn devices_appear_when_mounted_and_take_books() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = state_with_books(dir.path(), &["Ada - Bo"]);
        let kobo = dir.path().join("mnt");
        std::fs::create_dir_all(kobo.join(".kobo")).unwrap();
        assert!(!s.poll_devices(0.0), "kobo driver is disabled");
        s.toggle_plugin("kobo");
        assert!(!s.poll_devices(1.0), "too soon to look again");
        assert!(s.poll_devices(2.5));
        assert_eq!(s.status.as_ref().unwrap().text, "Kobo connected");
        let id = s.devices[0].info().id.clone();
        s.show_device(&id);
        assert!(s.device_books.is_empty());
        s.send_selected(&id);
        assert_eq!(s.status.as_ref().unwrap().text, "Sent 1 book(s) to Kobo");
        assert_eq!(s.device_books[0].title, "Ada");
        let path = s.device_books[0].path.clone();
        s.remove_from_device(&path);
        assert!(s.device_books.is_empty());
        std::fs::remove_dir_all(&kobo).unwrap();
        assert!(s.poll_devices(5.0));
        assert_eq!((s.page, s.status.as_ref().unwrap().text.as_str()), (Page::Library, "Device disconnected"));
    }
}

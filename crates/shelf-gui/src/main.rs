//! Shelf's desktop app, built with Rune. The library folder is `$SHELF_LIBRARY`, else `~/Shelf`.
//! `$SHELF_MOUNTS` adds folders (separated like `$PATH`) to search for e-readers.
//!
//! Headless: `shelf-gui --snap out.png [--scene selected|editing|plugins|device|reader|light|light-plugins]`.

#![forbid(unsafe_code)]

mod state;
mod theme;
mod views;

use rune::{Key, KeyEvent, Tx};
use shelf_core::Library;
use state::{Page, State};

fn init() -> State {
    let root = shelf_core::default_library_root();
    let lib = Library::open(&root).unwrap_or_else(|e| {
        eprintln!("error: cannot open library at {}: {e:#}", root.display());
        std::process::exit(1);
    });
    let mounts = std::env::var_os("SHELF_MOUNTS").map(|m| std::env::split_paths(&m).collect()).unwrap_or_default();
    State::new(lib, shelf_plugins::builtin(), mounts)
}

/// Look for newly connected devices between frames.
fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    tx.wake_after(std::time::Duration::from_secs(2));
    s.poll_devices(now)
}

/// Page turns in the reader: arrows, Page Up/Down, Space; Escape closes the book.
fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if s.page != Page::Reader || tx.text_focused() {
        return false;
    }
    match &ev.key {
        Key::Right | Key::PageDown => s.turn(1),
        Key::Text(t) if t == " " => s.turn(1),
        Key::Left | Key::PageUp => s.turn(-1),
        Key::Escape => s.close_reader(),
        _ => return false,
    }
    true
}

fn main() {
    rune::run(rune::AppSpec::<State> {
        min_size: Some((760.0, 480.0)),
        scenes: &[
            ("library", |_| {}),
            ("selected", |s| {
                if let Some(&i) = s.shown.first() {
                    let id = s.books[i].id;
                    s.select(id);
                }
            }),
            ("editing", |s| {
                if let Some(&i) = s.shown.first() {
                    let id = s.books[i].id;
                    s.select(id);
                    s.start_edit();
                }
            }),
            ("plugins", |s| s.page = Page::Plugins),
            ("device", |s| {
                if let Some(&i) = s.shown.first() {
                    let id = s.books[i].id;
                    s.select(id);
                }
                if let Some(id) = s.devices.first().map(|d| d.info().id.clone()) {
                    s.show_device(&id);
                }
            }),
            ("reader", |s| {
                if let Some(id) = s.books.iter().find(|b| b.has_format("epub")).map(|b| b.id) {
                    s.select(id);
                    s.open_reader();
                }
            }),
            ("light", |s| {
                s.force_dark = Some(false);
                if let Some(&i) = s.shown.first() {
                    let id = s.books[i].id;
                    s.select(id);
                }
            }),
            ("light-plugins", |s| {
                s.force_dark = Some(false);
                s.page = Page::Plugins;
            }),
        ],
        poll: Some(poll),
        on_key: Some(on_key),
        ..rune::AppSpec::new("Shelf", (1180.0, 760.0), init, views::root)
    });
}

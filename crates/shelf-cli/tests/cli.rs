//! End-to-end: the `shelf` binary against a temporary library.

use std::path::Path;
use std::process::Command;

use shelf_core::epub::test_support::write_epub;

fn shelf(lib: &Path, args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_shelf")).arg("--library").arg(lib).args(args).output().unwrap();
    let text = String::from_utf8_lossy(if out.status.success() { &out.stdout } else { &out.stderr }).into_owned();
    (out.status.success(), text)
}

#[test]
fn add_search_edit_plugins_remove() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("lib");
    let epub = dir.path().join("x.epub");
    write_epub(&epub, "<dc:title>The Dispossessed</dc:title><dc:creator>Ursula K. Le Guin</dc:creator><dc:subject>SF</dc:subject>", "<p>Walls</p>");
    let txt = dir.path().join("Notes - Bo Ek.txt");
    std::fs::write(&txt, "n").unwrap();

    let (ok, out) = shelf(&lib, &["add", epub.to_str().unwrap(), txt.to_str().unwrap()]);
    assert!(ok, "{out}");
    assert_eq!(out, "1\tThe Dispossessed\n2\tNotes\n");

    let (_, out) = shelf(&lib, &["list", "author:guin"]);
    assert_eq!(out, "1\tThe Dispossessed\tUrsula K. Le Guin\tepub\n");
    let (_, out) = shelf(&lib, &["list", "--sort", "author"]);
    assert!(out.starts_with("2\tNotes"), "Ek before Guin: {out}");

    assert!(shelf(&lib, &["set", "2", "--tags", "a, b", "--series", "S"]).0);
    let (_, out) = shelf(&lib, &["show", "2"]);
    assert!(out.contains("Tags       a, b") && out.contains("Series     S #1"), "{out}");

    let (_, out) = shelf(&lib, &["plugins", "list"]);
    assert!(out.contains("txt-export       disabled"), "{out}");
    let (ok, err) = shelf(&lib, &["convert", "txt", "1"]);
    assert!(!ok && err.contains("no enabled converter makes TXT"), "{err}");
    assert!(shelf(&lib, &["plugins", "enable", "txt-export"]).0);
    let (ok, out) = shelf(&lib, &["convert", "txt", "1"]);
    assert!(ok, "{out}");
    assert_eq!(shelf(&lib, &["list", "format:txt", "SF"]).1, "1\tThe Dispossessed\tUrsula K. Le Guin\tepub,txt\n");

    let (_, json) = shelf(&lib, &["list", "--json"]);
    assert!(json.contains("\"title\": \"Notes\""), "{json}");
    assert!(shelf(&lib, &["remove", "1", "2"]).0);
    assert_eq!(shelf(&lib, &["list"]).1, "");
    let (ok, err) = shelf(&lib, &["show", "1"]);
    assert!(!ok && err.contains("no book with id 1"));
}

#[test]
fn finds_a_mounted_kobo_and_sends_and_lists_books() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("lib");
    let kobo = dir.path().join("KOBOeReader");
    std::fs::create_dir_all(kobo.join(".kobo")).unwrap();
    let epub = dir.path().join("x.epub");
    write_epub(&epub, "<dc:title>Kindred</dc:title><dc:creator>Octavia E. Butler</dc:creator>", "<p>Home.</p>");
    assert!(shelf(&lib, &["add", epub.to_str().unwrap()]).0);
    let mount = kobo.to_str().unwrap();

    let (_, out) = shelf(&lib, &["devices", "--mount", mount]);
    assert!(out.starts_with("No devices found"), "{out}");
    assert!(shelf(&lib, &["plugins", "enable", "kobo"]).0);
    let (_, out) = shelf(&lib, &["devices", "--mount", mount]);
    assert!(out.contains(&format!("Kobo\tkobo\t{mount}")), "{out}");

    let (ok, out) = shelf(&lib, &["device", "send", mount, "1", "--mount", mount]);
    assert!(ok, "{out}");
    assert_eq!(out, "Sent 1 book(s) to Kobo\n", "the EPUB goes as is while KEPUB output is off");
    let (_, out) = shelf(&lib, &["device", "books", mount, "--mount", mount]);
    assert_eq!(out, "Kindred - Octavia E. Butler.epub\tKindred\tOctavia E. Butler\tbook 1\n");
    let (_, out) = shelf(&lib, &["device", "sync", mount, "--mount", mount]);
    assert_eq!(out, "Synced Kobo: progress updated for 0 book(s)\n");
    assert!(shelf(&lib, &["device", "remove", mount, "Kindred - Octavia E. Butler.epub", "--mount", mount]).0);
    assert_eq!(shelf(&lib, &["device", "books", "1", "--mount", mount]).1, "");
}

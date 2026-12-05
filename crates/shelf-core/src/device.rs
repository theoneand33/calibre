//! E-readers and other devices that hold books: what a device driver plugin finds and what
//! Shelf can do with it.

use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::library::{Book, BookId, Reading};

/// A connected device, as shown in device lists.
#[derive(Clone, Debug, PartialEq)]
pub struct DeviceInfo {
    /// Stable while the device stays connected: its mount path or USB address.
    pub id: String,
    pub name: String,
    /// The id of the plugin that found it.
    pub driver: &'static str,
    /// Model, firmware or anything else worth showing.
    pub detail: String,
}

/// A book file on a device.
#[derive(Clone, Debug, PartialEq)]
pub struct DeviceBook {
    /// Path relative to the device's root, with `/` separators.
    pub path: String,
    pub title: String,
    pub authors: Vec<String>,
    pub size: u64,
    /// The library book it was sent from, when Shelf sent it.
    pub book_id: Option<BookId>,
}

pub trait Device: Send {
    fn info(&self) -> &DeviceInfo;
    /// Formats the device reads, best first, as library format extensions.
    fn formats(&self) -> &[String];
    fn books(&mut self) -> Result<Vec<DeviceBook>>;
    /// Copy `file` (format `ext`) of `book` to the device, returning its path there.
    fn send(&mut self, book: &Book, file: &Path, ext: &str) -> Result<String>;
    fn remove(&mut self, path: &str) -> Result<()>;
    /// Reading progress the device recorded, by book path.
    fn reading(&mut self) -> Result<Vec<(String, Reading)>>;
    /// Put each book (by path) into the named collections, returning how many book and
    /// collection pairs were applied. Devices without collections apply none.
    fn set_collections(&mut self, books: &[(String, Vec<String>)]) -> Result<usize>;
}

/// Folders where removable drives appear on this system. Drivers look inside each for the
/// files that mark their devices, so extra entries cost nothing.
pub fn mount_points() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if cfg!(target_os = "linux") {
        let mounts = std::fs::read_to_string("/proc/self/mounts").unwrap_or_default();
        for line in mounts.lines() {
            let mut fields = line.split_whitespace();
            let (Some(_), Some(dir), Some(fs)) = (fields.next(), fields.next(), fields.next()) else { continue };
            // The mounts file escapes spaces and other characters as octal.
            let dir = unescape_octal(dir);
            let removable_fs = matches!(fs, "vfat" | "exfat" | "msdos" | "fuseblk" | "ntfs" | "ntfs3" | "hfsplus");
            let removable_dir = ["/media/", "/run/media/", "/mnt/"].iter().any(|p| dir.starts_with(p));
            if removable_fs || removable_dir {
                out.push(PathBuf::from(dir));
            }
        }
    } else if cfg!(target_os = "macos") {
        out.extend(std::fs::read_dir("/Volumes").into_iter().flatten().flatten().map(|e| e.path()));
    } else if cfg!(windows) {
        out.extend((b'D'..=b'Z').map(|l| PathBuf::from(format!("{}:\\", l as char))).filter(|p| p.exists()));
    }
    out
}

fn unescape_octal(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && let Some(b) = s.get(i + 1..i + 4).and_then(|o| u8::from_str_radix(o, 8).ok()) {
            out.push(b);
            i += 4;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    #[test]
    fn mount_paths_unescape() {
        assert_eq!(super::unescape_octal(r"/run/media/a/KOBO\040eReader"), "/run/media/a/KOBO eReader");
    }
}

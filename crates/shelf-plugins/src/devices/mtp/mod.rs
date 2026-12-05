//! Devices that connect over MTP: Android phones and tablets, and Kindles from 2024 on.
//! Shelf speaks MTP itself, so no system MTP support is needed.

mod ptp;
mod usb;

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow};
use nusb::MaybeFuture;
use shelf_core::device::{Device, DeviceBook, DeviceInfo};
use shelf_core::plugin::{DeviceDriver, Manifest, Plugin, SettingSpec, Settings};
use shelf_core::{Book, Reading};

use self::ptp::{ROOT, Session, Transport};
use super::{DeviceFs, Entry, FolderDevice, format_list};

pub struct Mtp;

static MANIFEST: Manifest = Manifest {
    id: "mtp",
    name: "MTP devices",
    description: "Finds phones, tablets and newer Kindles connected over USB in MTP (file transfer) mode: send and remove books, and bring back KOReader progress.",
    settings: &[
        SettingSpec { key: "folder", label: "Folder for books", default: "Books" },
        SettingSpec { key: "formats", label: "Formats to send, best first", default: "epub,pdf,mobi,txt" },
    ],
};

/// Amazon's USB vendor id; its readers keep books in `documents` and read Kindle formats.
const AMAZON: u16 = 0x1949;

impl Plugin for Mtp {
    fn manifest(&self) -> &'static Manifest {
        &MANIFEST
    }
    fn device_driver(&self) -> Option<&dyn DeviceDriver> {
        Some(self)
    }
}

impl DeviceDriver for Mtp {
    fn detect(&self, _: &[PathBuf], settings: &Settings) -> Vec<Box<dyn Device>> {
        let Ok(devices) = nusb::list_devices().wait() else { return Vec::new() };
        devices
            .filter(|d| d.interfaces().any(|i| usb::is_mtp(i.class(), i.subclass(), i.protocol(), i.interface_string())))
            .map(|d| {
                let kindle = d.vendor_id() == AMAZON;
                let name = d.product_string().map(str::to_string).unwrap_or_else(|| if kindle { "Kindle".into() } else { "MTP device".into() });
                let info = DeviceInfo {
                    id: format!("usb:{}:{}", d.busnum(), d.device_address()),
                    name,
                    driver: MANIFEST.id,
                    detail: d.manufacturer_string().unwrap_or("MTP").to_string(),
                };
                let (books_dir, formats) = if kindle {
                    ("documents".to_string(), format_list("azw3,mobi,azw,pdf,txt"))
                } else {
                    (settings.get("folder").trim().trim_matches('/').to_string(), format_list(settings.get("formats")))
                };
                let connect = move || usb::UsbTransport::open(&d);
                Box::new(MtpDevice(FolderDevice { fs: MtpFs::new(connect), info, books_dir, formats })) as Box<dyn Device>
            })
            .collect()
    }
}

/// An MTP device's first storage as a file system. Connects on first use, so detecting a
/// device never claims it.
pub struct MtpFs<T, C> {
    connect: C,
    session: Option<(Session<T>, u32)>,
    /// Handles of paths already looked up, with whether each is a folder.
    handles: HashMap<String, (u32, bool)>,
}

impl<T: Transport, C: FnMut() -> Result<T> + Send> MtpFs<T, C> {
    pub fn new(connect: C) -> MtpFs<T, C> {
        MtpFs { connect, session: None, handles: HashMap::new() }
    }

    fn session(&mut self) -> Result<(&mut Session<T>, u32)> {
        if self.session.is_none() {
            let mut session = Session::open((self.connect)()?)?;
            let storage = *session.storage_ids()?.first().ok_or_else(|| anyhow!("device has no storage; unlock it and allow file transfer"))?;
            self.session = Some((session, storage));
        }
        let (session, storage) = self.session.as_mut().unwrap();
        Ok((session, *storage))
    }

    /// The handle of `path`, or `None` when nothing is there.
    fn resolve(&mut self, path: &str) -> Result<Option<(u32, bool)>> {
        if path.is_empty() {
            return Ok(Some((ROOT, true)));
        }
        if let Some(&h) = self.handles.get(path) {
            return Ok(Some(h));
        }
        let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
        let Some((parent_handle, true)) = self.resolve(parent)? else { return Ok(None) };
        let (session, storage) = self.session()?;
        let mut found = None;
        for handle in session.children(storage, parent_handle)? {
            let info = session.info(handle)?;
            if info.name == name {
                found = Some((handle, info.is_folder()));
                break;
            }
        }
        if let Some(h) = found {
            self.handles.insert(path.to_string(), h);
        }
        Ok(found)
    }

    fn ensure_folder(&mut self, path: &str) -> Result<u32> {
        if let Some((h, _)) = self.resolve(path)? {
            return Ok(h);
        }
        let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
        let parent_handle = self.ensure_folder(parent)?;
        let (session, storage) = self.session()?;
        let h = session.create(storage, parent_handle, name, None)?;
        self.handles.insert(path.to_string(), (h, true));
        Ok(h)
    }
}

impl<T: Transport, C: FnMut() -> Result<T> + Send> DeviceFs for MtpFs<T, C> {
    fn list(&mut self, dir: &str) -> Result<Vec<Entry>> {
        let Some((handle, true)) = self.resolve(dir)? else { return Ok(Vec::new()) };
        let (session, storage) = self.session()?;
        let mut out = Vec::new();
        let mut found = Vec::new();
        for h in session.children(storage, handle)? {
            let info = session.info(h)?;
            let dir_flag = info.is_folder();
            found.push((info.name.clone(), (h, dir_flag)));
            out.push(Entry { name: info.name, dir: dir_flag, size: info.size });
        }
        for (name, h) in found {
            self.handles.insert(if dir.is_empty() { name } else { format!("{dir}/{name}") }, h);
        }
        Ok(out)
    }

    fn read(&mut self, path: &str) -> Result<Option<Vec<u8>>> {
        let Some((handle, false)) = self.resolve(path)? else { return Ok(None) };
        Ok(Some(self.session()?.0.read(handle)?))
    }

    fn write(&mut self, path: &str, data: &[u8]) -> Result<()> {
        // MTP has no overwrite: replace by deleting first.
        if self.read_handle(path)?.is_some() {
            self.remove(path)?;
        }
        let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
        let parent_handle = self.ensure_folder(parent)?;
        let (session, storage) = self.session()?;
        let h = session.create(storage, parent_handle, name, Some(data))?;
        self.handles.insert(path.to_string(), (h, false));
        Ok(())
    }

    fn remove(&mut self, path: &str) -> Result<()> {
        let (handle, _) = self.resolve(path)?.ok_or_else(|| anyhow!("{path} is not on the device"))?;
        self.session()?.0.delete(handle)?;
        self.handles.remove(path);
        Ok(())
    }
}

impl<T: Transport, C: FnMut() -> Result<T> + Send> MtpFs<T, C> {
    fn read_handle(&mut self, path: &str) -> Result<Option<u32>> {
        Ok(self.resolve(path)?.filter(|(_, dir)| !dir).map(|(h, _)| h))
    }
}

pub struct MtpDevice<F>(FolderDevice<F>);

impl<F: DeviceFs> Device for MtpDevice<F> {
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
    /// MTP devices keep collections, if at all, in app-private storage.
    fn set_collections(&mut self, _: &[(String, Vec<String>)]) -> Result<usize> {
        Ok(0)
    }
}

#[cfg(test)]
mod tests {
    use super::ptp::*;
    use super::*;
    use std::sync::{Arc, Mutex};

    /// An in-memory MTP responder: one storage of objects, answering the operations Shelf uses.
    #[derive(Default)]
    struct FakeDevice {
        objects: HashMap<u32, (ObjectInfo, Vec<u8>)>,
        next: u32,
        outbox: Vec<Vec<u8>>,
        /// A command waiting for its data phase.
        awaiting: Option<(u16, u32, Vec<u32>)>,
        pending_info: Option<u32>,
        open: bool,
    }

    const STORAGE: u32 = 0x10001;

    impl FakeDevice {
        fn handle(&mut self, bytes: &[u8]) {
            let c = parse(bytes).unwrap();
            if c.kind == DATA {
                let (code, tx, args) = self.awaiting.take().expect("data without a command");
                return self.respond_with_data(code, tx, &args, &c.payload);
            }
            let args = params(&c.payload);
            match c.code {
                SEND_OBJECT_INFO | SEND_OBJECT => self.awaiting = Some((c.code, c.transaction, args)),
                OPEN_SESSION if self.open => self.reply(c.transaction, SESSION_ALREADY_OPEN, &[]),
                OPEN_SESSION => {
                    self.open = true;
                    self.reply(c.transaction, OK, &[]);
                }
                _ if !self.open => self.reply(c.transaction, 0x2003, &[]),
                GET_STORAGE_IDS => {
                    let mut d = Vec::new();
                    put_array(&mut d, &[STORAGE]);
                    self.data(c.code, c.transaction, d);
                }
                GET_OBJECT_HANDLES => {
                    let mut kids: Vec<u32> = self.objects.iter().filter(|(_, (i, _))| i.parent == args[2]).map(|(h, _)| *h).collect();
                    kids.sort();
                    let mut d = Vec::new();
                    put_array(&mut d, &kids);
                    self.data(c.code, c.transaction, d);
                }
                GET_OBJECT_INFO => match self.objects.get(&args[0]) {
                    Some((info, _)) => {
                        let d = info.encode();
                        self.data(c.code, c.transaction, d)
                    }
                    None => self.reply(c.transaction, 0x2009, &[]),
                },
                GET_OBJECT => {
                    let d = self.objects[&args[0]].1.clone();
                    self.data(c.code, c.transaction, d);
                }
                DELETE_OBJECT => {
                    self.objects.remove(&args[0]);
                    self.reply(c.transaction, OK, &[]);
                }
                _ => self.reply(c.transaction, 0x2005, &[]),
            }
        }

        fn respond_with_data(&mut self, code: u16, tx: u32, args: &[u32], payload: &[u8]) {
            if code == SEND_OBJECT_INFO {
                let mut info = ObjectInfo::decode(payload).unwrap();
                info.parent = args[1];
                self.next += 1;
                let h = self.next;
                let folder = info.is_folder();
                self.objects.insert(h, (info, Vec::new()));
                if !folder {
                    self.pending_info = Some(h);
                }
                self.reply(tx, OK, &[STORAGE, args[1], h]);
            } else {
                let h = self.pending_info.take().expect("SendObject without SendObjectInfo");
                let entry = self.objects.get_mut(&h).unwrap();
                entry.0.size = payload.len() as u64;
                entry.1 = payload.to_vec();
                self.reply(tx, OK, &[]);
            }
        }

        fn data(&mut self, code: u16, tx: u32, payload: Vec<u8>) {
            self.outbox.push(container(DATA, code, tx, &payload));
            self.reply(tx, OK, &[]);
        }

        fn reply(&mut self, tx: u32, code: u16, args: &[u32]) {
            let p: Vec<u8> = args.iter().flat_map(|a| a.to_le_bytes()).collect();
            self.outbox.push(container(RESPONSE, code, tx, &p));
        }

        fn add(&mut self, parent: u32, name: &str, data: Option<&[u8]>) -> u32 {
            self.next += 1;
            let format = if data.is_some() { FORMAT_UNDEFINED } else { FORMAT_FOLDER };
            let size = data.map_or(0, |d| d.len() as u64);
            self.objects.insert(self.next, (ObjectInfo { storage: STORAGE, format, size, parent, name: name.into() }, data.unwrap_or_default().to_vec()));
            self.next
        }
    }

    #[derive(Clone)]
    struct FakeLink(Arc<Mutex<FakeDevice>>);

    impl Transport for FakeLink {
        fn send(&mut self, container: &[u8]) -> Result<()> {
            self.0.lock().unwrap().handle(container);
            Ok(())
        }
        fn receive(&mut self) -> Result<Vec<u8>> {
            let mut d = self.0.lock().unwrap();
            assert!(!d.outbox.is_empty(), "device has nothing to say");
            Ok(d.outbox.remove(0))
        }
    }

    #[test]
    fn lists_sends_reads_and_removes_over_mtp() {
        let fake = Arc::new(Mutex::new(FakeDevice::default()));
        {
            let mut d = fake.lock().unwrap();
            let books = d.add(ROOT, "Books", None);
            d.add(books, "Old - Writer.epub", Some(b"old"));
            d.add(ROOT, "DCIM", None);
        }
        let link = FakeLink(fake.clone());
        let fs = MtpFs::new(move || Ok(link.clone()));
        let info = DeviceInfo { id: "usb:1:2".into(), name: "Phone".into(), driver: "mtp", detail: String::new() };
        let mut dev = MtpDevice(FolderDevice { fs, info, books_dir: "Books".into(), formats: vec!["epub".into()] });

        let listed = dev.books().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!((listed[0].path.as_str(), listed[0].title.as_str(), listed[0].size), ("Books/Old - Writer.epub", "Old", 3));

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("x.epub");
        std::fs::write(&file, b"new book").unwrap();
        let book = crate::devices::tests::book(5, "New", "Ann");
        assert_eq!(dev.send(&book, &file, "epub").unwrap(), "Books/New - Ann.epub");
        assert_eq!(dev.send(&book, &file, "epub").unwrap(), "Books/New - Ann.epub", "sending again replaces the file");
        let listed = dev.books().unwrap();
        assert_eq!(listed.iter().map(|b| (b.path.as_str(), b.book_id)).collect::<Vec<_>>(), [("Books/New - Ann.epub", Some(5)), ("Books/Old - Writer.epub", None)]);
        {
            let d = fake.lock().unwrap();
            let named = |n: &str| d.objects.values().filter(|(i, _)| i.name == n).count();
            assert_eq!(named("New - Ann.epub"), 1);
            assert_eq!(named(".shelf"), 1, "the manifest folder was created");
        }

        dev.remove("Books/Old - Writer.epub").unwrap();
        assert_eq!(dev.books().unwrap().len(), 1);
        // A second connection finds the session still open and carries on.
        let link = FakeLink(fake.clone());
        let mut again = MtpFs::new(move || Ok(link.clone()));
        assert_eq!(again.read("Books/New - Ann.epub").unwrap().unwrap(), b"new book");
        assert!(again.read("Books/missing.epub").unwrap().is_none());
    }
}

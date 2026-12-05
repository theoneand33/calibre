//! The Picture Transfer Protocol layer MTP builds on: containers, operations and the
//! datasets Shelf needs to list, read, write and delete files.

use anyhow::{Result, bail};

/// Moves whole PTP containers to and from a device.
pub trait Transport: Send {
    fn send(&mut self, container: &[u8]) -> Result<()>;
    /// The next container from the device.
    fn receive(&mut self) -> Result<Vec<u8>>;
}

pub const COMMAND: u16 = 1;
pub const DATA: u16 = 2;
pub const RESPONSE: u16 = 3;

pub const OPEN_SESSION: u16 = 0x1002;
pub const GET_STORAGE_IDS: u16 = 0x1004;
pub const GET_OBJECT_HANDLES: u16 = 0x1007;
pub const GET_OBJECT_INFO: u16 = 0x1008;
pub const GET_OBJECT: u16 = 0x1009;
pub const DELETE_OBJECT: u16 = 0x100B;
pub const SEND_OBJECT_INFO: u16 = 0x100C;
pub const SEND_OBJECT: u16 = 0x100D;

pub const OK: u16 = 0x2001;
pub const SESSION_ALREADY_OPEN: u16 = 0x201E;

pub const FORMAT_UNDEFINED: u16 = 0x3000;
pub const FORMAT_FOLDER: u16 = 0x3001;
/// Handle meaning "the top of the storage".
pub const ROOT: u32 = 0xFFFF_FFFF;

/// Encode a container: length, type, code, transaction id, then the payload.
pub fn container(kind: u16, code: u16, transaction: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + payload.len());
    out.extend_from_slice(&(12 + payload.len() as u32).to_le_bytes());
    out.extend_from_slice(&kind.to_le_bytes());
    out.extend_from_slice(&code.to_le_bytes());
    out.extend_from_slice(&transaction.to_le_bytes());
    out.extend_from_slice(payload);
    out
}

/// A decoded container header and its payload.
pub struct Container {
    pub kind: u16,
    pub code: u16,
    pub transaction: u32,
    pub payload: Vec<u8>,
}

pub fn parse(bytes: &[u8]) -> Result<Container> {
    if bytes.len() < 12 {
        bail!("short MTP container ({} bytes)", bytes.len());
    }
    let len = (u32::from_le_bytes(bytes[0..4].try_into()?) as usize).min(bytes.len());
    Ok(Container {
        kind: u16::from_le_bytes(bytes[4..6].try_into()?),
        code: u16::from_le_bytes(bytes[6..8].try_into()?),
        transaction: u32::from_le_bytes(bytes[8..12].try_into()?),
        payload: bytes[12..len].to_vec(),
    })
}

pub fn params(payload: &[u8]) -> Vec<u32> {
    payload.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)).collect()
}

/// An open session with one device.
pub struct Session<T> {
    transport: T,
    transaction: u32,
}

impl<T: Transport> Session<T> {
    pub fn open(transport: T) -> Result<Session<T>> {
        let mut s = Session { transport, transaction: 0 };
        // A session left open by an earlier, interrupted run is fine to reuse.
        match s.call(OPEN_SESSION, &[1], None) {
            Ok(_) => Ok(s),
            Err(e) if e.downcast_ref::<ResponseError>().is_some_and(|r| r.0 == SESSION_ALREADY_OPEN) => Ok(s),
            Err(e) => Err(e),
        }
    }

    /// Run one operation: the command, an optional data phase out, then any data phase in
    /// and the response. Returns the data received and the response parameters.
    pub fn call(&mut self, code: u16, args: &[u32], data: Option<&[u8]>) -> Result<(Vec<u8>, Vec<u32>)> {
        self.transaction += 1;
        let tx = self.transaction;
        let args: Vec<u8> = args.iter().flat_map(|a| a.to_le_bytes()).collect();
        self.transport.send(&container(COMMAND, code, tx, &args))?;
        if let Some(data) = data {
            self.transport.send(&container(DATA, code, tx, data))?;
        }
        let mut received = Vec::new();
        loop {
            let c = parse(&self.transport.receive()?)?;
            if c.transaction != tx {
                continue;
            }
            match c.kind {
                DATA => received = c.payload,
                RESPONSE if c.code == OK => return Ok((received, params(&c.payload))),
                RESPONSE => return Err(ResponseError(c.code).into()),
                // Events don't answer the operation.
                _ => continue,
            }
        }
    }

    pub fn storage_ids(&mut self) -> Result<Vec<u32>> {
        let (data, _) = self.call(GET_STORAGE_IDS, &[], None)?;
        Ok(array(&data))
    }

    pub fn children(&mut self, storage: u32, parent: u32) -> Result<Vec<u32>> {
        let (data, _) = self.call(GET_OBJECT_HANDLES, &[storage, 0, parent], None)?;
        Ok(array(&data))
    }

    pub fn info(&mut self, handle: u32) -> Result<ObjectInfo> {
        let (data, _) = self.call(GET_OBJECT_INFO, &[handle], None)?;
        ObjectInfo::decode(&data)
    }

    pub fn read(&mut self, handle: u32) -> Result<Vec<u8>> {
        Ok(self.call(GET_OBJECT, &[handle], None)?.0)
    }

    pub fn delete(&mut self, handle: u32) -> Result<()> {
        self.call(DELETE_OBJECT, &[handle, 0], None).map(|_| ())
    }

    /// Create a file (with `data`) or, when `data` is `None`, a folder. Returns its handle.
    pub fn create(&mut self, storage: u32, parent: u32, name: &str, data: Option<&[u8]>) -> Result<u32> {
        let info = ObjectInfo {
            storage,
            format: if data.is_some() { FORMAT_UNDEFINED } else { FORMAT_FOLDER },
            size: data.map_or(0, |d| d.len() as u64),
            parent,
            name: name.to_string(),
        };
        let (_, resp) = self.call(SEND_OBJECT_INFO, &[storage, parent], Some(&info.encode()))?;
        let Some(&handle) = resp.get(2) else { bail!("device gave no handle for {name}") };
        if let Some(data) = data {
            self.call(SEND_OBJECT, &[], Some(data))?;
        }
        Ok(handle)
    }
}

#[derive(Debug)]
pub struct ResponseError(pub u16);

impl std::fmt::Display for ResponseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let what = match self.0 {
            0x2002 => "general error",
            0x2003 => "session not open",
            0x2005 => "operation not supported",
            0x2009 => "invalid object",
            0x200C => "storage full",
            0x200D => "object is write-protected",
            0x200E => "storage is read-only",
            0x2019 => "device busy",
            _ => "error",
        };
        write!(f, "device answered {what} (0x{:04X})", self.0)
    }
}

impl std::error::Error for ResponseError {}

/// The fields of PTP's ObjectInfo dataset that Shelf uses.
#[derive(Clone, Debug, PartialEq)]
pub struct ObjectInfo {
    pub storage: u32,
    pub format: u16,
    pub size: u64,
    pub parent: u32,
    pub name: String,
}

impl ObjectInfo {
    pub fn is_folder(&self) -> bool {
        self.format == FORMAT_FOLDER
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&self.storage.to_le_bytes());
        out.extend_from_slice(&self.format.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // protection
        out.extend_from_slice(&(self.size.min(u32::MAX as u64) as u32).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // thumbnail format
        out.extend_from_slice(&[0; 4 * 6]); // thumbnail size and image dimensions
        out.extend_from_slice(&self.parent.to_le_bytes());
        out.extend_from_slice(&(if self.is_folder() { 1u16 } else { 0 }).to_le_bytes()); // association type
        out.extend_from_slice(&[0; 8]); // association description, sequence number
        put_string(&mut out, &self.name);
        for _ in 0..3 {
            put_string(&mut out, ""); // capture date, modification date, keywords
        }
        out
    }

    pub fn decode(data: &[u8]) -> Result<ObjectInfo> {
        if data.len() < 53 {
            bail!("short ObjectInfo ({} bytes)", data.len());
        }
        let u32_at = |at: usize| u32::from_le_bytes(data[at..at + 4].try_into().unwrap());
        Ok(ObjectInfo {
            storage: u32_at(0),
            format: u16::from_le_bytes([data[4], data[5]]),
            size: u32_at(8) as u64,
            parent: u32_at(38),
            name: get_string(&data[52..]).0,
        })
    }
}

/// A PTP array of u32: a count, then the values.
pub fn array(data: &[u8]) -> Vec<u32> {
    let mut values = params(data);
    if values.is_empty() {
        return values;
    }
    let n = values.remove(0) as usize;
    values.truncate(n);
    values
}

#[cfg(test)]
pub fn put_array(out: &mut Vec<u8>, values: &[u32]) {
    out.extend_from_slice(&(values.len() as u32).to_le_bytes());
    for v in values {
        out.extend_from_slice(&v.to_le_bytes());
    }
}

/// A PTP string: a character count including the terminator, then UTF-16LE; empty is one 0.
pub fn put_string(out: &mut Vec<u8>, s: &str) {
    if s.is_empty() {
        out.push(0);
        return;
    }
    let units: Vec<u16> = s.encode_utf16().take(254).chain([0]).collect();
    out.push(units.len() as u8);
    for u in units {
        out.extend_from_slice(&u.to_le_bytes());
    }
}

/// Decode a PTP string, returning it and the bytes it took.
pub fn get_string(data: &[u8]) -> (String, usize) {
    let Some(&n) = data.first() else { return (String::new(), 0) };
    let units: Vec<u16> =
        data[1..].as_chunks::<2>().0.iter().take(n as usize).map(|c| u16::from_le_bytes(*c)).take_while(|&u| u != 0).collect();
    (String::from_utf16_lossy(&units), 1 + 2 * n as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn object_info_and_strings_round_trip() {
        let info = ObjectInfo { storage: 0x10001, format: FORMAT_UNDEFINED, size: 1234, parent: 7, name: "Ünï - book.epub".into() };
        assert_eq!(ObjectInfo::decode(&info.encode()).unwrap(), info);
        let mut s = Vec::new();
        put_string(&mut s, "");
        assert_eq!(s, [0]);
        assert_eq!(get_string(&s), (String::new(), 1));
    }
}

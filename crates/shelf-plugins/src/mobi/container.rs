//! The MOBI file: a Palm database whose first record holds the headers and metadata, followed
//! by compressed text records, image records and a few fixed trailer records.

use std::time::{SystemTime, UNIX_EPOCH};

use shelf_core::Metadata;

use super::palmdoc;

const RECORD_SIZE: usize = 4096;
const PALMDOC_COMPRESSION: u16 = 2;
const MOBI_HEADER_LEN: u32 = 0xE8;
const PALMDOC_HEADER_LEN: u32 = 16;
const NULL: u32 = 0xFFFF_FFFF;
const FLIS: &[u8] = b"FLIS\0\0\0\x08\0\x41\0\0\0\0\0\0\xff\xff\xff\xff\0\x01\0\x03\0\0\0\x03\0\0\0\x01\xff\xff\xff\xff";
const EOF: &[u8] = b"\xe9\x8e\x0d\x0a";

/// Assemble a book from its HTML, image bytes (in `recindex` order) and metadata.
pub fn write(html: &[u8], images: &[Vec<u8>], cover: Option<usize>, meta: &Metadata) -> Vec<u8> {
    let mut records: Vec<Vec<u8>> = vec![Vec::new()];
    let mut text_size = 0;
    for chunk in text_chunks(html) {
        let mut record = palmdoc::compress(chunk.data);
        // Trailing entry: the bytes completing a character split across records, then their count.
        record.extend_from_slice(chunk.overlap);
        record.push(chunk.overlap.len() as u8);
        text_size += record.len();
        records.push(record);
    }
    let text_records = records.len() - 1;
    if text_size % 4 != 0 {
        records.push(vec![0; 4 - text_size % 4]);
    }
    let first_non_text = records.len();
    let first_image = records.len();
    records.extend(images.iter().cloned());
    let last_content = records.len() - 1;
    let flis = records.len();
    records.push(FLIS.to_vec());
    let fcis = records.len();
    records.push(fcis_record(html.len()));
    records.push(EOF.to_vec());

    let title = if meta.title.trim().is_empty() { "Unknown" } else { meta.title.trim() };
    let exth = exth(meta, title, cover);
    let mut r0 = Vec::new();
    // PalmDOC header.
    put16(&mut r0, PALMDOC_COMPRESSION);
    put16(&mut r0, 0);
    put32(&mut r0, html.len() as u32);
    put16(&mut r0, text_records as u16);
    put16(&mut r0, RECORD_SIZE as u16);
    put32(&mut r0, 0);
    // MOBI header.
    r0.extend_from_slice(b"MOBI");
    for v in [MOBI_HEADER_LEN, 2 /* book */, 65001 /* UTF-8 */, unique_id(title), 6] {
        put32(&mut r0, v);
    }
    r0.extend_from_slice(&[0xFF; 8]);
    put32(&mut r0, NULL); // secondary index
    r0.extend_from_slice(&[0xFF; 28]);
    put32(&mut r0, first_non_text as u32);
    put32(&mut r0, PALMDOC_HEADER_LEN + MOBI_HEADER_LEN + exth.len() as u32); // title offset
    put32(&mut r0, title.len() as u32);
    put32(&mut r0, 0); // language: the EXTH record says it
    r0.extend_from_slice(&[0; 8]);
    put32(&mut r0, 6); // minimum reader version
    put32(&mut r0, if images.is_empty() { records.len() as u32 } else { first_image as u32 });
    r0.extend_from_slice(&[0; 16]);
    put32(&mut r0, 0b101_0000); // EXTH present
    r0.extend_from_slice(&[0; 32]);
    for v in [NULL, NULL, 0, 0] {
        put32(&mut r0, v); // no DRM
    }
    r0.extend_from_slice(&[0; 12]);
    put16(&mut r0, 1);
    put16(&mut r0, last_content as u16);
    put32(&mut r0, 1);
    for v in [fcis as u32, 1, flis as u32, 1] {
        put32(&mut r0, v);
    }
    r0.extend_from_slice(&[0; 8]);
    for v in [NULL, 0, NULL, NULL] {
        put32(&mut r0, v);
    }
    put32(&mut r0, 1); // extra data flags: multibyte trailing entries
    put32(&mut r0, NULL); // primary index
    debug_assert_eq!(r0.len() as u32, PALMDOC_HEADER_LEN + MOBI_HEADER_LEN);
    r0.extend_from_slice(&exth);
    r0.extend_from_slice(title.as_bytes());
    // Room Amazon's tools expect to find for later additions.
    r0.extend_from_slice(&[0; 8192]);
    while r0.len() % 4 != 0 {
        r0.push(0);
    }
    records[0] = r0;
    palm_database(title, &records)
}

struct Chunk<'a> {
    data: &'a [u8],
    overlap: &'a [u8],
}

/// Fixed-size slices of the text, each with the bytes that finish a character it cuts.
fn text_chunks(text: &[u8]) -> Vec<Chunk<'_>> {
    let mut out = Vec::new();
    let mut start = 0;
    while start < text.len() {
        let end = (start + RECORD_SIZE).min(text.len());
        let mut next_char = end;
        while next_char < text.len() && (text[next_char] & 0xC0) == 0x80 {
            next_char += 1;
        }
        out.push(Chunk { data: &text[start..end], overlap: &text[end..next_char] });
        start = end;
    }
    out
}

fn exth(meta: &Metadata, title: &str, cover: Option<usize>) -> Vec<u8> {
    let mut entries: Vec<(u32, Vec<u8>)> = Vec::new();
    let mut text = |code: u32, value: &str| {
        if !value.trim().is_empty() {
            entries.push((code, value.trim().as_bytes().to_vec()));
        }
    };
    for author in &meta.authors {
        text(100, author);
    }
    text(101, &meta.publisher);
    text(103, &meta.description);
    text(104, &meta.isbn);
    for tag in &meta.tags {
        text(105, tag);
    }
    text(106, &meta.pubdate);
    text(503, title);
    text(524, &meta.language);
    // Listed with books rather than personal documents.
    text(501, "EBOK");
    if let Some(cover) = cover {
        for code in [201, 202] {
            entries.push((code, (cover as u32).to_be_bytes().to_vec()));
        }
        entries.push((203, 0u32.to_be_bytes().to_vec()));
    }
    let mut body = Vec::new();
    for (code, value) in &entries {
        put32(&mut body, *code);
        put32(&mut body, value.len() as u32 + 8);
        body.extend_from_slice(value);
    }
    let mut out = b"EXTH".to_vec();
    put32(&mut out, body.len() as u32 + 12);
    put32(&mut out, entries.len() as u32);
    out.extend_from_slice(&body);
    // Always at least one byte of padding, as Kindles expect.
    let pad = 4 - out.len() % 4;
    out.extend(std::iter::repeat_n(0, pad));
    out
}

fn fcis_record(text_len: usize) -> Vec<u8> {
    let mut out = b"FCIS\x00\x00\x00\x14\x00\x00\x00\x10\x00\x00\x00\x01\x00\x00\x00\x00".to_vec();
    put32(&mut out, text_len as u32);
    out.extend_from_slice(b"\x00\x00\x00\x00\x00\x00\x00\x20\x00\x00\x00\x08\x00\x01\x00\x01\x00\x00\x00\x00");
    out
}

fn palm_database(title: &str, records: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut name: Vec<u8> =
        title.chars().map(|c| if c.is_ascii_alphanumeric() { c as u8 } else { b'_' }).take(31).collect();
    name.resize(32, 0);
    out.extend_from_slice(&name);
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as u32).unwrap_or(0);
    put16(&mut out, 0); // attributes
    put16(&mut out, 0); // version
    for v in [now, now, 0, 0, 0, 0] {
        put32(&mut out, v);
    }
    out.extend_from_slice(b"BOOKMOBI");
    put32(&mut out, 2 * records.len() as u32 - 1);
    put32(&mut out, 0);
    put16(&mut out, records.len() as u16);
    let mut offset = out.len() + 8 * records.len() + 2;
    for (i, record) in records.iter().enumerate() {
        put32(&mut out, offset as u32);
        put32(&mut out, 2 * i as u32); // attributes byte 0, then a 3-byte unique id
        offset += record.len();
    }
    out.extend_from_slice(&[0, 0]);
    for record in records {
        out.extend_from_slice(record);
    }
    out
}

/// Stable per title, so re-sending a book replaces it on the device instead of duplicating it.
fn unique_id(title: &str) -> u32 {
    title.bytes().fold(2_166_136_261u32, |h, b| (h ^ b as u32).wrapping_mul(16_777_619))
}

fn put16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_be_bytes());
}

fn put32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_be_bytes());
}

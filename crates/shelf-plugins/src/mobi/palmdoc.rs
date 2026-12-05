//! PalmDoc compression: LZ77 with a 2047-byte window, plus a trick that packs a space and the
//! next ASCII character into one byte. MOBI compresses each 4096-byte text record with it.

const WINDOW: usize = 2047;
const MIN_MATCH: usize = 3;
const MAX_MATCH: usize = 10;

/// Compress one record.
pub fn compress(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    // Positions of each 3-byte prefix seen so far, newest last.
    let mut seen: std::collections::HashMap<[u8; 3], Vec<usize>> = std::collections::HashMap::new();
    let remember = |seen: &mut std::collections::HashMap<[u8; 3], Vec<usize>>, at: usize| {
        if at + MIN_MATCH <= data.len() {
            seen.entry([data[at], data[at + 1], data[at + 2]]).or_default().push(at);
        }
    };
    let mut i = 0;
    while i < data.len() {
        if let Some((distance, len)) = longest_match(data, i, &seen) {
            let code = 0x8000 | ((distance as u16) << 3) | (len - MIN_MATCH) as u16;
            out.extend_from_slice(&code.to_be_bytes());
            for at in i..i + len {
                remember(&mut seen, at);
            }
            i += len;
            continue;
        }
        let b = data[i];
        remember(&mut seen, i);
        i += 1;
        if b == b' ' && i < data.len() && (0x40..0x80).contains(&data[i]) {
            out.push(data[i] ^ 0x80);
            remember(&mut seen, i);
            i += 1;
        } else if is_plain(b) {
            out.push(b);
        } else {
            // A run of up to 8 bytes the decoder copies verbatim.
            let start = i - 1;
            let mut end = i;
            while end < data.len() && end - start < 8 && !is_plain(data[end]) {
                end += 1;
            }
            out.push((end - start) as u8);
            out.extend_from_slice(&data[start..end]);
            for at in i..end {
                remember(&mut seen, at);
            }
            i = end;
        }
    }
    out
}

/// Bytes the decoder passes through as themselves.
fn is_plain(b: u8) -> bool {
    b == 0 || (0x09..0x80).contains(&b)
}

/// The nearest longest earlier copy of the bytes at `i`, as (distance, length). The copy must
/// end before `i`, as the reference encoder requires.
fn longest_match(data: &[u8], i: usize, seen: &std::collections::HashMap<[u8; 3], Vec<usize>>) -> Option<(usize, usize)> {
    let key = data.get(i..i + MIN_MATCH)?;
    let candidates = seen.get(&[key[0], key[1], key[2]])?;
    let mut best: Option<(usize, usize)> = None;
    for &m in candidates.iter().rev() {
        let distance = i - m;
        if distance > WINDOW {
            break;
        }
        let limit = MAX_MATCH.min(distance).min(data.len() - i);
        let len = (0..limit).take_while(|&k| data[m + k] == data[i + k]).count();
        if len >= MIN_MATCH && best.is_none_or(|(_, l)| len > l) {
            best = Some((distance, len));
            if len == MAX_MATCH {
                break;
            }
        }
    }
    best
}

/// Decompress one record.
#[cfg(test)]
pub fn decompress(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < data.len() {
        let b = data[i];
        i += 1;
        match b {
            0x01..=0x08 => {
                out.extend_from_slice(&data[i..i + b as usize]);
                i += b as usize;
            }
            0x80..=0xBF => {
                let pair = u16::from_be_bytes([b, data[i]]);
                i += 1;
                let distance = ((pair & 0x3FFF) >> 3) as usize;
                let len = (pair & 7) as usize + MIN_MATCH;
                let start = out.len() - distance;
                for k in 0..len {
                    out.push(out[start + k]);
                }
            }
            0xC0..=0xFF => {
                out.push(b' ');
                out.push(b ^ 0x80);
            }
            _ => out.push(b),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_shrinks_repetitive_text() {
        let text = "<p>The cat sat on the mat. The cat sat on the mat again.</p> ünïcödé \u{1}\u{8} end".repeat(40);
        let packed = compress(text.as_bytes());
        assert_eq!(decompress(&packed), text.as_bytes());
        assert!(packed.len() < text.len() / 3, "{} of {}", packed.len(), text.len());
        assert_eq!(decompress(&compress(b"")), b"");
        assert_eq!(compress(b"a b"), [b'a', b'b' ^ 0x80], "space plus ASCII packs into one byte");
    }
}

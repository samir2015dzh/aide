//! Go's `pem.Decode` (encoding/pem), with the base64 Go decodes a block's
//! body with (`base64.StdEncoding`: padded, CR and LF skipped, the bits
//! after the last byte not checked): which block of a file Go finds, and
//! when it finds none.

use std::collections::BTreeMap;

/// `pem.Block`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub typ: String,
    pub headers: BTreeMap<String, String>,
    pub bytes: Vec<u8>,
}

/// `getLine`: the line without its end (and the spaces and tabs ending it),
/// the rest, and how many bytes the line took.
fn get_line(data: &[u8]) -> (&[u8], &[u8], usize) {
    let (mut i, j) = match data.iter().position(|&b| b == b'\n') {
        None => (data.len(), data.len()),
        Some(i) => {
            let mut e = i;
            if i > 0 && data[i - 1] == b'\r' {
                e -= 1;
            }
            (e, i + 1)
        }
    };
    while i > 0 && matches!(data[i - 1], b' ' | b'\t') {
        i -= 1;
    }
    (&data[..i], &data[j..], j)
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn rfind(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).rposition(|w| w == needle)
}

fn trim_space(b: &[u8]) -> &[u8] {
    // bytes.TrimSpace: ASCII space and Unicode white space; the headers Go
    // reads are ASCII, and so is what this trims.
    let is_space = |c: &u8| matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c);
    let start = b.iter().position(|c| !is_space(c)).unwrap_or(b.len());
    let end = b.iter().rposition(|c| !is_space(c)).map_or(start, |e| e + 1);
    &b[start..end.max(start)]
}

const PEM_START: &[u8] = b"\n-----BEGIN ";
const PEM_END: &[u8] = b"\n-----END ";
const PEM_END_OF_LINE: &[u8] = b"-----";

/// `pem.Decode`: the first PEM block in data, and the rest after it; None
/// where Go finds none.
pub fn decode(data: &[u8]) -> Option<(Block, &[u8])> {
    let mut rest = data;
    let mut end_trailer_index: isize = 0;
    loop {
        if end_trailer_index < 0 || end_trailer_index as usize > rest.len() {
            return None;
        }
        rest = &rest[end_trailer_index as usize..];
        let mut end_index = find(rest, PEM_END)? as isize;
        end_trailer_index = end_index + PEM_END.len() as isize;
        let begin_index = match rfind(&rest[..end_index as usize], &PEM_START[1..]) {
            Some(b) if b == 0 || rest[b - 1] == b'\n' => b,
            _ => continue,
        };
        let skip = begin_index + PEM_START.len() - 1;
        rest = &rest[skip..];
        end_index -= skip as isize;
        end_trailer_index -= skip as isize;

        let (type_line, r, consumed) = get_line(rest);
        rest = r;
        end_index -= consumed as isize;
        end_trailer_index -= consumed as isize;
        let Some(type_line) = type_line.strip_suffix(PEM_END_OF_LINE) else { continue };

        let mut headers = BTreeMap::new();
        loop {
            if rest.is_empty() {
                return None;
            }
            let (line, next, consumed) = get_line(rest);
            let Some(colon) = line.iter().position(|&b| b == b':') else { break };
            let key = trim_space(&line[..colon]);
            let val = trim_space(&line[colon + 1..]);
            headers.insert(String::from_utf8_lossy(key).into_owned(), String::from_utf8_lossy(val).into_owned());
            rest = next;
            end_index -= consumed as isize;
            end_trailer_index -= consumed as isize;
        }

        if !headers.is_empty() && end_index < 0 {
            continue;
        }
        // Go slices rest[endTrailerIndex:] here; it is never negative once
        // the headers did not move past the end line.
        if end_trailer_index < 0 || end_trailer_index as usize > rest.len() {
            continue;
        }
        let end_trailer = &rest[end_trailer_index as usize..];
        let end_trailer_len = type_line.len() + PEM_END_OF_LINE.len();
        if end_trailer.len() < end_trailer_len {
            continue;
        }
        let rest_of_end_line = &end_trailer[end_trailer_len..];
        let end_trailer = &end_trailer[..end_trailer_len];
        if !end_trailer.starts_with(type_line) || !end_trailer.ends_with(PEM_END_OF_LINE) {
            continue;
        }
        if !get_line(rest_of_end_line).0.is_empty() {
            continue;
        }

        let mut bytes = Vec::new();
        if end_index > 0 {
            let b64: Vec<u8> =
                rest[..end_index as usize].iter().copied().filter(|&b| b != b' ' && b != b'\t').collect();
            match std_decode(&b64) {
                Some(b) => bytes = b,
                None => continue,
            }
        }
        let after = (end_index + PEM_END.len() as isize - 1) as usize;
        let (_, rest, _) = get_line(&rest[after..]);
        return Some((Block { typ: String::from_utf8_lossy(type_line).into_owned(), headers, bytes }, rest));
    }
}

fn decode_map(c: u8) -> Option<u8> {
    match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// `base64.StdEncoding.Decode`, as `decodeQuantum` reads: None where Go
/// errs.
fn std_decode(src: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(src.len() / 4 * 3);
    let mut si = 0;
    let skip_newlines = |mut si: usize| {
        while si < src.len() && (src[si] == b'\n' || src[si] == b'\r') {
            si += 1;
        }
        si
    };
    loop {
        let mut dbuf = [0u8; 4];
        let mut dlen = 4;
        let mut j = 0;
        let mut done = false;
        while j < 4 {
            if si == src.len() {
                if j == 0 {
                    return Some(out);
                }
                return None;
            }
            let c = src[si];
            si += 1;
            if let Some(v) = decode_map(c) {
                dbuf[j] = v;
                j += 1;
                continue;
            }
            if c == b'\n' || c == b'\r' {
                continue;
            }
            if c != b'=' {
                return None;
            }
            match j {
                0 | 1 => return None,
                2 => {
                    si = skip_newlines(si);
                    if si == src.len() || src[si] != b'=' {
                        return None;
                    }
                    si += 1;
                }
                _ => {}
            }
            si = skip_newlines(si);
            if si < src.len() {
                return None;
            }
            dlen = j;
            done = true;
            break;
        }
        let val = (dbuf[0] as u32) << 18 | (dbuf[1] as u32) << 12 | (dbuf[2] as u32) << 6 | dbuf[3] as u32;
        let b = [(val >> 16) as u8, (val >> 8) as u8, val as u8];
        out.extend_from_slice(&b[..dlen - 1]);
        if done {
            return Some(out);
        }
    }
}

/// `pem.EncodeToMemory` of a block without headers.
pub fn encode(typ: &str, bytes: &[u8]) -> Vec<u8> {
    use data_encoding::BASE64;
    let b64 = BASE64.encode(bytes);
    let mut out = format!("-----BEGIN {typ}-----\n");
    for line in b64.as_bytes().chunks(64) {
        out.push_str(std::str::from_utf8(line).unwrap());
        out.push('\n');
    }
    out.push_str(&format!("-----END {typ}-----\n"));
    out.into_bytes()
}

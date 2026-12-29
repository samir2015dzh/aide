//! The protobuf wire format as Go's `protowire` reads it: tags, varints,
//! length-delimited fields and the values it skips (groups included), and
//! the package's `parseWireFields` and `bytesField` on top.

pub(crate) const VARINT: u8 = 0;
pub(crate) const FIXED64: u8 = 1;
pub(crate) const BYTES: u8 = 2;
const START_GROUP: u8 = 3;
const END_GROUP: u8 = 4;
pub(crate) const FIXED32: u8 = 5;

/// protowire's DefaultRecursionLimit.
const RECURSION_LIMIT: usize = 10_000;

/// `protowire.ConsumeVarint`: the value and its length.
pub(crate) fn consume_varint(b: &[u8]) -> Option<(u64, usize)> {
    let mut v: u64 = 0;
    for i in 0..10 {
        let y = u64::from(*b.get(i)?);
        if i == 9 {
            // The tenth byte holds the top bit alone.
            return (y < 2).then_some((v + (y << 63), 10));
        }
        v += (y & 0x7f) << (7 * i);
        if y < 0x80 {
            return Some((v, i + 1));
        }
    }
    None
}

/// `protowire.ConsumeTag`: field number, wire type and length.
pub(crate) fn consume_tag(b: &[u8]) -> Option<(u32, u8, usize)> {
    let (v, n) = consume_varint(b)?;
    if v >> 3 > i32::MAX as u64 || v >> 3 < 1 {
        return None;
    }
    Some(((v >> 3) as u32, (v & 7) as u8, n))
}

/// `protowire.ConsumeBytes`: the field's bytes and the length consumed.
pub(crate) fn consume_bytes(b: &[u8]) -> Option<(&[u8], usize)> {
    let (m, n) = consume_varint(b)?;
    if m > (b.len() - n) as u64 {
        return None;
    }
    let m = m as usize;
    Some((&b[n..n + m], n + m))
}

/// `protowire.ConsumeFieldValue`: the length of field num's value of type
/// typ at b's start.
pub(crate) fn consume_field_value(num: u32, typ: u8, b: &[u8]) -> Option<usize> {
    let scalar = |typ: u8, b: &[u8]| -> Option<usize> {
        match typ {
            VARINT => consume_varint(b).map(|(_, n)| n),
            FIXED32 => (b.len() >= 4).then_some(4),
            FIXED64 => (b.len() >= 8).then_some(8),
            BYTES => consume_bytes(b).map(|(_, n)| n),
            _ => None,
        }
    };
    if typ != START_GROUP {
        return scalar(typ, b);
    }
    // A group: the fields up to its end, groups in it too.
    let mut open = vec![num];
    let mut i = 0;
    while let Some(&want) = open.last() {
        let (n2, t2, l) = consume_tag(&b[i..])?;
        i += l;
        match t2 {
            END_GROUP => {
                if n2 != want {
                    return None;
                }
                open.pop();
            }
            START_GROUP => {
                if open.len() > RECURSION_LIMIT {
                    return None;
                }
                open.push(n2);
            }
            t => i += scalar(t, &b[i..])?,
        }
    }
    Some(i)
}

/// `wireFields`: a message's varints and length-delimited fields by
/// number, in order; others skipped.
#[derive(Default)]
pub(crate) struct WireFields<'a> {
    varints: Vec<(u32, u64)>,
    bytes: Vec<(u32, &'a [u8])>,
}

/// `parseWireFields`: None when b doesn't parse.
pub(crate) fn parse(mut b: &[u8]) -> Option<WireFields<'_>> {
    let mut wf = WireFields::default();
    while !b.is_empty() {
        let (num, typ, l) = consume_tag(b)?;
        b = &b[l..];
        match typ {
            VARINT => {
                let (v, l) = consume_varint(b)?;
                wf.varints.push((num, v));
                b = &b[l..];
            }
            BYTES => {
                let (v, l) = consume_bytes(b)?;
                wf.bytes.push((num, v));
                b = &b[l..];
            }
            _ => b = &b[consume_field_value(num, typ, b)?..],
        }
    }
    Some(wf)
}

impl<'a> WireFields<'a> {
    pub(crate) fn varints(&self, n: u32) -> impl Iterator<Item = u64> + '_ {
        self.varints.iter().filter(move |(k, _)| *k == n).map(|(_, v)| *v)
    }

    pub(crate) fn bytes(&self, n: u32) -> impl Iterator<Item = &'a [u8]> + '_ {
        self.bytes.iter().filter(move |(k, _)| *k == n).map(|(_, v)| *v)
    }

    pub(crate) fn first_varint(&self, n: u32) -> Option<u64> {
        self.varints(n).next()
    }

    /// `firstVarint`'s value, 0 when there is none.
    pub(crate) fn varint(&self, n: u32) -> u64 {
        self.first_varint(n).unwrap_or(0)
    }

    pub(crate) fn first_bytes(&self, n: u32) -> Option<&'a [u8]> {
        self.bytes(n).next()
    }

    /// `firstString`: "" when there is none or it isn't UTF-8.
    pub(crate) fn first_string(&self, n: u32) -> String {
        self.first_bytes(n).and_then(|b| std::str::from_utf8(b).ok()).unwrap_or("").to_string()
    }
}

/// `bytesField`: the first length-delimited field number n in a message;
/// None when there is none, or the message can't be parsed up to it.
pub(crate) fn bytes_field(mut b: &[u8], n: u32) -> Option<&[u8]> {
    while !b.is_empty() {
        let (num, typ, l) = consume_tag(b)?;
        b = &b[l..];
        if num == n && typ == BYTES {
            return consume_bytes(b).map(|(v, _)| v);
        }
        b = &b[consume_field_value(num, typ, b)?..];
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_as_protowire_does() {
        assert_eq!(consume_varint(&[0x96, 0x01]), Some((150, 2)));
        assert_eq!(consume_varint(&[0x80]), None);
        let max = [0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01];
        assert_eq!(consume_varint(&max), Some((u64::MAX, 10)));
        let over = [0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x02];
        assert_eq!(consume_varint(&over), None);
        // Field number 0 is no tag; type 7 is reserved.
        assert_eq!(consume_tag(&[0x00]), None);
        assert_eq!(consume_tag(&[0xff, 0x01]), Some((31, 7, 2)));
        assert_eq!(bytes_field(&[0xff, 0x01], 5), None);
        // A group skipped, a nested one in it, then field 2's bytes.
        let b = [0x0b, 0x1b, 0x1c, 0x08, 0x01, 0x0c, 0x12, 0x02, b'h', b'i'];
        assert_eq!(bytes_field(&b, 2), Some(&b"hi"[..]));
        // A group ended by another field's end.
        assert_eq!(bytes_field(&[0x0b, 0x14, 0x12, 0x00], 2), None);
        let wf = parse(&[0x08, 0x05, 0x08, 0x06, 0x12, 0x01, b'x', 0x1d, 1, 2, 3, 4]).unwrap();
        assert_eq!(wf.varints(1).collect::<Vec<_>>(), vec![5, 6]);
        assert_eq!(wf.first_string(2), "x");
        assert!(parse(&[0x1d, 1, 2]).is_none());
    }
}

//! Go's `netip.ParseAddr`, with its error texts: what net/url takes in
//! brackets, and what `net.ParseIP` takes (an address without a zone).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use crate::goquote::quote;

/// An address `ParseAddr` gave: IPv4, or IPv6 with its zone ("" none).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Addr {
    V4(Ipv4Addr),
    V6(Ipv6Addr, String),
}

impl Addr {
    /// `Is4`.
    pub fn is4(&self) -> bool {
        matches!(self, Addr::V4(_))
    }

    /// The address without its zone.
    pub fn ip(&self) -> IpAddr {
        match self {
            Addr::V4(a) => IpAddr::V4(*a),
            Addr::V6(a, _) => IpAddr::V6(*a),
        }
    }

    /// `Zone`.
    pub fn zone(&self) -> &str {
        match self {
            Addr::V4(_) => "",
            Addr::V6(_, z) => z,
        }
    }
}

/// `parseAddrError`.
fn err(input: &str, msg: &str, at: &str) -> String {
    if at.is_empty() {
        format!("ParseAddr({}): {msg}", quote(input))
    } else {
        format!("ParseAddr({}): {msg} (at {})", quote(input), quote(at))
    }
}

/// `ParseAddr`.
pub fn parse_addr(s: &str) -> Result<Addr, String> {
    for c in s.bytes() {
        match c {
            b'.' => return parse_v4(s).map(Addr::V4),
            b':' => return parse_v6(s),
            b'%' => return Err(err(s, "missing IPv6 address", "")),
            _ => {}
        }
    }
    Err(err(s, "unable to parse IP", ""))
}

/// `net.ParseIP`: an address without a zone, or none.
pub fn parse_ip(s: &str) -> Option<IpAddr> {
    parse_addr(s).ok().filter(|a| a.zone().is_empty()).map(|a| a.ip())
}

/// `parseIPv4Fields`: in[off..end] into fields.
fn v4_fields(input: &str, off: usize, end: usize, fields: &mut [u8]) -> Result<(), String> {
    let s = &input.as_bytes()[off..end];
    let (mut val, mut pos, mut dig) = (0u32, 0usize, 0);
    for (i, &c) in s.iter().enumerate() {
        if c.is_ascii_digit() {
            if dig == 1 && val == 0 {
                return Err(err(input, "IPv4 field has octet with leading zero", ""));
            }
            val = val * 10 + (c - b'0') as u32;
            dig += 1;
            if val > 255 {
                return Err(err(input, "IPv4 field has value >255", ""));
            }
        } else if c == b'.' {
            if i == 0 || i == s.len() - 1 || s[i - 1] == b'.' {
                return Err(err(input, "IPv4 field must have at least one digit", &input[off + i..end]));
            }
            if pos == 3 {
                return Err(err(input, "IPv4 address too long", ""));
            }
            fields[pos] = val as u8;
            pos += 1;
            val = 0;
            dig = 0;
        } else {
            return Err(err(input, "unexpected character", &input[off + i..end]));
        }
    }
    if pos < 3 {
        return Err(err(input, "IPv4 address too short", ""));
    }
    fields[3] = val as u8;
    Ok(())
}

fn parse_v4(s: &str) -> Result<Ipv4Addr, String> {
    let mut f = [0u8; 4];
    v4_fields(s, 0, s.len(), &mut f)?;
    Ok(Ipv4Addr::from(f))
}

fn parse_v6(input: &str) -> Result<Addr, String> {
    let (mut s, zone) = match input.find('%') {
        Some(i) => {
            let zone = &input[i + 1..];
            if zone.is_empty() {
                return Err(err(input, "zone must be a non-empty string", ""));
            }
            (&input[..i], zone)
        }
        None => (input, ""),
    };
    let mut ip = [0u8; 16];
    let mut ellipsis: isize = -1;
    if s.len() >= 2 && s.starts_with("::") {
        ellipsis = 0;
        s = &s[2..];
        if s.is_empty() {
            return Ok(Addr::V6(Ipv6Addr::UNSPECIFIED, zone.into()));
        }
    }
    let mut i = 0usize;
    while i < 16 {
        let b = s.as_bytes();
        let mut off = 0;
        let mut acc: u32 = 0;
        while off < b.len() {
            let c = b[off];
            let d = match c {
                b'0'..=b'9' => c - b'0',
                b'a'..=b'f' => c - b'a' + 10,
                b'A'..=b'F' => c - b'A' + 10,
                _ => break,
            };
            acc = (acc << 4) + d as u32;
            if off > 3 {
                return Err(err(input, "each group must have 4 or less digits", s));
            }
            if acc > 0xffff {
                return Err(err(input, "IPv6 field has value >=2^16", s));
            }
            off += 1;
        }
        if off == 0 {
            return Err(err(input, "each colon-separated field must have at least one digit", s));
        }
        if off < b.len() && b[off] == b'.' {
            if ellipsis < 0 && i != 12 {
                return Err(err(input, "embedded IPv4 address must replace the final 2 fields of the address", s));
            }
            if i + 4 > 16 {
                return Err(err(input, "too many hex fields to fit an embedded IPv4 at the end of the address", s));
            }
            let mut end = input.len();
            if !zone.is_empty() {
                end -= zone.len() + 1;
            }
            v4_fields(input, end - s.len(), end, &mut ip[i..i + 4])?;
            s = "";
            i += 4;
            break;
        }
        ip[i] = (acc >> 8) as u8;
        ip[i + 1] = acc as u8;
        i += 2;
        s = &s[off..];
        if s.is_empty() {
            break;
        }
        if !s.starts_with(':') {
            return Err(err(input, "unexpected character, want colon", s));
        } else if s.len() == 1 {
            return Err(err(input, "colon must be followed by more characters", s));
        }
        s = &s[1..];
        if s.starts_with(':') {
            if ellipsis >= 0 {
                return Err(err(input, "multiple :: in address", s));
            }
            ellipsis = i as isize;
            s = &s[1..];
            if s.is_empty() {
                break;
            }
        }
    }
    if !s.is_empty() {
        return Err(err(input, "trailing garbage after address", s));
    }
    if i < 16 {
        if ellipsis < 0 {
            return Err(err(input, "address string too short", ""));
        }
        let e = ellipsis as usize;
        let n = 16 - i;
        for j in (e..i).rev() {
            ip[j + n] = ip[j];
        }
        ip[e..e + n].fill(0);
    } else if ellipsis >= 0 {
        return Err(err(input, "the :: must expand to at least one field of zeros", ""));
    }
    Ok(Addr::V6(Ipv6Addr::from(ip), zone.into()))
}

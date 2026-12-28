//! A JSON value as Go's encoding/json holds it in an `any`: numbers are
//! float64, objects are maps (written with their keys sorted), and written
//! back by json.Marshal or json.MarshalIndent with their HTML escapes. The
//! gateway decodes a CLI document so, adds to it, and writes it again, as
//! the Go gateway does (withSummary, withHint).

use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Val {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<Val>),
    Obj(BTreeMap<String, Val>),
    /// A json.RawMessage: its text, compacted as Go compacts it (escapes
    /// and all), its keys in their order.
    Raw(String),
}

impl Val {
    /// `json.Unmarshal` into an `any`; None where Go fails. Numbers are
    /// read as float64 are, correctly rounded; a key given twice keeps its
    /// last value; invalid UTF-8 in a string reads as U+FFFD.
    pub(crate) fn parse(text: &[u8]) -> Option<Val> {
        let mut p = Parser { b: text, i: 0 };
        p.ws();
        let v = p.value(0)?;
        p.ws();
        (p.i == p.b.len()).then_some(v)
    }

    pub(crate) fn get(&self, k: &str) -> Option<&Val> {
        match self {
            Val::Obj(o) => o.get(k),
            _ => None,
        }
    }

    pub(crate) fn get_mut(&mut self, k: &str) -> Option<&mut Val> {
        match self {
            Val::Obj(o) => o.get_mut(k),
            _ => None,
        }
    }

    /// A string's text; "" for anything else (Go's `v, _ := x.(string)`).
    pub(crate) fn str(&self) -> &str {
        match self {
            Val::Str(s) => s,
            _ => "",
        }
    }

    pub(crate) fn as_obj_mut(&mut self) -> Option<&mut BTreeMap<String, Val>> {
        match self {
            Val::Obj(o) => Some(o),
            _ => None,
        }
    }

    /// `json.MarshalIndent(v, "", "  ")`.
    pub(crate) fn indented(&self) -> String {
        let mut out = String::new();
        self.write(&mut out, true, 0, true);
        out
    }

    /// `json.Marshal(v)`.
    pub(crate) fn compact(&self) -> String {
        let mut out = String::new();
        self.write(&mut out, false, 0, true);
        out
    }

    /// An Encoder's text with SetEscapeHTML(false), its newline trimmed.
    pub(crate) fn compact_plain(&self) -> String {
        let mut out = String::new();
        self.write(&mut out, false, 0, false);
        out
    }

    fn write(&self, out: &mut String, indent: bool, depth: usize, html: bool) {
        let newline = |out: &mut String, d: usize| {
            if indent {
                out.push('\n');
                for _ in 0..d {
                    out.push_str("  ");
                }
            }
        };
        match self {
            Val::Null => out.push_str("null"),
            Val::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Val::Num(f) => out.push_str(&aide_cli::json::go_float(*f)),
            Val::Str(s) => write_str(out, s, html),
            Val::Raw(r) if indent => reindent(out, r, depth),
            Val::Raw(r) => out.push_str(r),
            Val::Arr(a) => {
                out.push('[');
                if !a.is_empty() {
                    for (i, v) in a.iter().enumerate() {
                        if i > 0 {
                            out.push(',');
                        }
                        newline(out, depth + 1);
                        v.write(out, indent, depth + 1, html);
                    }
                    newline(out, depth);
                }
                out.push(']');
            }
            Val::Obj(o) => {
                out.push('{');
                if !o.is_empty() {
                    for (i, (k, v)) in o.iter().enumerate() {
                        if i > 0 {
                            out.push(',');
                        }
                        newline(out, depth + 1);
                        write_str(out, k, html);
                        out.push(':');
                        if indent {
                            out.push(' ');
                        }
                        v.write(out, indent, depth + 1, html);
                    }
                    newline(out, depth);
                }
                out.push('}');
            }
        }
    }
}

/// The text of each item of a top-level array.
pub(crate) fn array_items(text: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut p = Parser { b: text, i: 0 };
    p.ws();
    if p.eat(b"[").is_none() {
        return out;
    }
    p.ws();
    if p.eat(b"]").is_some() {
        return out;
    }
    loop {
        p.ws();
        let start = p.i;
        if p.value(1).is_none() {
            return out;
        }
        out.push(&text[start..p.i]);
        p.ws();
        if p.eat(b",").is_none() {
            return out;
        }
    }
}

/// The text of a top-level object's member, as it stands (Go's
/// `map[string]json.RawMessage`: the last of a key given twice).
pub(crate) fn raw_member<'a>(text: &'a [u8], key: &str) -> Option<&'a [u8]> {
    let mut p = Parser { b: text, i: 0 };
    p.ws();
    p.eat(b"{")?;
    let mut found = None;
    p.ws();
    if p.eat(b"}").is_some() {
        return None;
    }
    loop {
        p.ws();
        let k = p.string()?;
        p.ws();
        p.eat(b":")?;
        p.ws();
        let start = p.i;
        p.value(1)?;
        if k == key {
            found = Some(&text[start..p.i]);
        }
        p.ws();
        if p.eat(b",").is_none() {
            p.eat(b"}")?;
            break;
        }
    }
    p.ws();
    if p.i != text.len() {
        return None;
    }
    found
}

/// A string field of a struct json.Unmarshal fills from text: keys match
/// it without regard to case, the last one wins, and a value not a string
/// leaves it as it was; "" for text that is not JSON.
pub(crate) fn field_str(text: &[u8], field: &str) -> String {
    if Val::parse(text).is_none() {
        return String::new();
    }
    let mut p = Parser { b: text, i: 0 };
    p.ws();
    if p.eat(b"{").is_none() {
        return String::new();
    }
    let mut out = String::new();
    loop {
        p.ws();
        if p.eat(b"}").is_some() {
            return out;
        }
        let Some(k) = p.string() else { return out };
        p.ws();
        p.eat(b":");
        p.ws();
        let v = p.value(1);
        if k.eq_ignore_ascii_case(field)
            && let Some(Val::Str(s)) = v
        {
            out = s;
        }
        p.ws();
        p.eat(b",");
    }
}

/// The members of a JSON object, in order, keys and values; none when
/// text is not one.
pub(crate) fn object_members(text: &[u8]) -> Option<Vec<(String, Val)>> {
    Val::parse(text)?;
    let mut p = Parser { b: text, i: 0 };
    p.ws();
    p.eat(b"{")?;
    let mut out = Vec::new();
    loop {
        p.ws();
        if p.eat(b"}").is_some() {
            return Some(out);
        }
        let k = p.string()?;
        p.ws();
        p.eat(b":")?;
        p.ws();
        out.push((k, p.value(1)?));
        p.ws();
        p.eat(b",");
    }
}

/// `json.Compact` with HTML escaping, as json.Marshal writes a RawMessage:
/// None for text that is not JSON.
pub(crate) fn compact(raw: &[u8]) -> Option<String> {
    Val::parse(raw)?;
    let mut out = Vec::with_capacity(raw.len());
    let mut in_str = false;
    let mut i = 0;
    while i < raw.len() {
        let c = raw[i];
        if in_str {
            match c {
                b'\\' => {
                    out.extend_from_slice(&raw[i..i + 2]);
                    i += 2;
                    continue;
                }
                b'"' => in_str = false,
                b'<' | b'>' | b'&' => {
                    out.extend_from_slice(format!("\\u00{c:02x}").as_bytes());
                    i += 1;
                    continue;
                }
                0xe2 if raw.get(i + 1) == Some(&0x80) && matches!(raw.get(i + 2), Some(0xa8 | 0xa9)) => {
                    out.extend_from_slice(if raw[i + 2] == 0xa8 { b"\\u2028" } else { b"\\u2029" });
                    i += 3;
                    continue;
                }
                _ => {}
            }
            out.push(c);
        } else if c == b'"' {
            in_str = true;
            out.push(c);
        } else if !matches!(c, b' ' | b'\t' | b'\n' | b'\r') {
            out.push(c);
        }
        i += 1;
    }
    String::from_utf8(out).ok()
}

/// `json.Indent` of compact text at a depth, two spaces a level.
fn reindent(out: &mut String, r: &str, depth: usize) {
    let b = r.as_bytes();
    let mut o: Vec<u8> = Vec::with_capacity(b.len() * 2);
    let nl = |o: &mut Vec<u8>, d: usize| {
        o.push(b'\n');
        for _ in 0..d {
            o.extend_from_slice(b"  ");
        }
    };
    let (mut d, mut in_str, mut i) = (depth, false, 0);
    while i < b.len() {
        let c = b[i];
        if in_str {
            o.push(c);
            if c == b'\\' && i + 1 < b.len() {
                o.push(b[i + 1]);
                i += 2;
                continue;
            }
            in_str = c != b'"';
            i += 1;
            continue;
        }
        match c {
            b'"' => {
                in_str = true;
                o.push(c);
            }
            b'{' | b'[' => {
                o.push(c);
                let close = if c == b'{' { b'}' } else { b']' };
                if b.get(i + 1) == Some(&close) {
                    o.push(close);
                    i += 2;
                    continue;
                }
                d += 1;
                nl(&mut o, d);
            }
            b'}' | b']' => {
                d = d.saturating_sub(1);
                nl(&mut o, d);
                o.push(c);
            }
            b',' => {
                o.push(c);
                nl(&mut o, d);
            }
            b':' => o.extend_from_slice(b": "),
            _ => o.push(c),
        }
        i += 1;
    }
    out.push_str(&String::from_utf8_lossy(&o));
}

struct Parser<'a> {
    b: &'a [u8],
    i: usize,
}

impl Parser<'_> {
    fn ws(&mut self) {
        while self.i < self.b.len() && matches!(self.b[self.i], b' ' | b'\t' | b'\n' | b'\r') {
            self.i += 1;
        }
    }

    fn eat(&mut self, lit: &[u8]) -> Option<()> {
        self.b[self.i..].starts_with(lit).then(|| self.i += lit.len())
    }

    fn value(&mut self, depth: usize) -> Option<Val> {
        if depth > 10000 {
            return None; // Go's limit
        }
        match *self.b.get(self.i)? {
            b'n' => self.eat(b"null").map(|_| Val::Null),
            b't' => self.eat(b"true").map(|_| Val::Bool(true)),
            b'f' => self.eat(b"false").map(|_| Val::Bool(false)),
            b'"' => self.string().map(Val::Str),
            b'[' => {
                self.i += 1;
                let mut a = Vec::new();
                self.ws();
                if self.eat(b"]").is_some() {
                    return Some(Val::Arr(a));
                }
                loop {
                    self.ws();
                    a.push(self.value(depth + 1)?);
                    self.ws();
                    if self.eat(b",").is_none() {
                        self.eat(b"]")?;
                        return Some(Val::Arr(a));
                    }
                }
            }
            b'{' => {
                self.i += 1;
                let mut o = BTreeMap::new();
                self.ws();
                if self.eat(b"}").is_some() {
                    return Some(Val::Obj(o));
                }
                loop {
                    self.ws();
                    if self.b.get(self.i) != Some(&b'"') {
                        return None;
                    }
                    let k = self.string()?;
                    self.ws();
                    self.eat(b":")?;
                    self.ws();
                    let v = self.value(depth + 1)?;
                    o.insert(k, v);
                    self.ws();
                    if self.eat(b",").is_none() {
                        self.eat(b"}")?;
                        return Some(Val::Obj(o));
                    }
                }
            }
            b'-' | b'0'..=b'9' => self.number(),
            _ => None,
        }
    }

    fn number(&mut self) -> Option<Val> {
        let start = self.i;
        let digits = |p: &mut Self| {
            let s = p.i;
            while p.i < p.b.len() && p.b[p.i].is_ascii_digit() {
                p.i += 1;
            }
            p.i > s
        };
        self.eat(b"-");
        if self.eat(b"0").is_none() && !digits(self) {
            return None;
        }
        if self.eat(b".").is_some() && !digits(self) {
            return None;
        }
        if matches!(self.b.get(self.i), Some(b'e' | b'E')) {
            self.i += 1;
            if matches!(self.b.get(self.i), Some(b'+' | b'-')) {
                self.i += 1;
            }
            if !digits(self) {
                return None;
            }
        }
        let text = std::str::from_utf8(&self.b[start..self.i]).ok()?;
        // Go fails on a number out of float64's range.
        text.parse::<f64>().ok().filter(|f| f.is_finite()).map(Val::Num)
    }

    fn hex4(&mut self) -> Option<u32> {
        let h = std::str::from_utf8(self.b.get(self.i..self.i + 4)?).ok()?;
        let n = u32::from_str_radix(h, 16).ok()?;
        self.i += 4;
        Some(n)
    }

    fn string(&mut self) -> Option<String> {
        self.i += 1;
        let mut out: Vec<u8> = Vec::new();
        loop {
            let c = *self.b.get(self.i)?;
            match c {
                b'"' => {
                    self.i += 1;
                    return Some(String::from_utf8_lossy(&out).into_owned());
                }
                b'\\' => {
                    self.i += 1;
                    let e = *self.b.get(self.i)?;
                    self.i += 1;
                    let ch = match e {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'b' => '\x08',
                        b'f' => '\x0c',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => {
                            let mut r = self.hex4()?;
                            if (0xd800..0xdc00).contains(&r) {
                                // A pair, or U+FFFD as Go reads a lone half.
                                let save = self.i;
                                if self.eat(b"\\u").is_some()
                                    && let Some(lo) = self.hex4()
                                    && (0xdc00..0xe000).contains(&lo)
                                {
                                    r = 0x10000 + ((r - 0xd800) << 10) + (lo - 0xdc00);
                                } else {
                                    self.i = save;
                                    r = 0xfffd;
                                }
                            } else if (0xdc00..0xe000).contains(&r) {
                                r = 0xfffd;
                            }
                            char::from_u32(r).unwrap_or('\u{fffd}')
                        }
                        _ => return None,
                    };
                    let mut buf = [0u8; 4];
                    out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                }
                c if c < 0x20 => return None,
                c => {
                    out.push(c);
                    self.i += 1;
                }
            }
        }
    }
}

/// A string as encoding/json writes it, HTML escapes and all.
pub(crate) fn write_string(out: &mut String, s: &str) {
    write_str(out, s, true)
}

/// A string as encoding/json writes it, with or without HTML escapes.
pub(crate) fn write_str(out: &mut String, s: &str, html: bool) {
    out.push('"');
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '<' if html => out.push_str("\\u003c"),
            '>' if html => out.push_str("\\u003e"),
            '&' if html => out.push_str("\\u0026"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u00{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Builds an object.
macro_rules! val_obj {
    ($($k:expr => $v:expr),* $(,)?) => {
        $crate::goval::Val::Obj(std::collections::BTreeMap::from([$(($k.to_string(), $crate::goval::Val::from($v))),*]))
    };
}
pub(crate) use val_obj;

impl From<bool> for Val {
    fn from(b: bool) -> Val {
        Val::Bool(b)
    }
}

impl From<&str> for Val {
    fn from(s: &str) -> Val {
        Val::Str(s.into())
    }
}

impl From<String> for Val {
    fn from(s: String) -> Val {
        Val::Str(s)
    }
}

impl From<i64> for Val {
    fn from(n: i64) -> Val {
        Val::Num(n as f64)
    }
}

impl From<()> for Val {
    fn from(_: ()) -> Val {
        Val::Null
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_as_go() {
        let v = Val::parse(br#"{"z":1,"a":{"y":[1.5,9007199254740993,"<&>"],"b":null},"e":[],"o":{}}"#).unwrap();
        assert_eq!(
            v.indented(),
            "{\n  \"a\": {\n    \"b\": null,\n    \"y\": [\n      1.5,\n      9007199254740992,\n      \"\\u003c\\u0026\\u003e\"\n    ]\n  },\n  \"e\": [],\n  \"o\": {},\n  \"z\": 1\n}"
        );
        assert_eq!(val_obj! {"ok" => false, "n" => 7i64, "e" => ()}.compact(), r#"{"e":null,"n":7,"ok":false}"#);
        let raw = br#"{"z": 1, "a": {"e": [], "n": 1.50, "s": "<\u0041>\u2028"}, "l": [1, {}]}"#;
        let c = compact(raw).unwrap();
        assert_eq!(c, r#"{"z":1,"a":{"e":[],"n":1.50,"s":"\u003c\u0041\u003e\u2028"},"l":[1,{}]}"#);
        let v = val_obj! {"ok" => true, "auth" => Val::Raw(c)};
        assert_eq!(
            v.indented(),
            "{\n  \"auth\": {\n    \"z\": 1,\n    \"a\": {\n      \"e\": [],\n      \"n\": 1.50,\n      \"s\": \"\\u003c\\u0041\\u003e\\u2028\"\n    },\n    \"l\": [\n      1,\n      {}\n    ]\n  },\n  \"ok\": true\n}"
        );
        assert_eq!(raw_member(br#"{"a":1,"auth":{"x": [1]},"auth":"y"}"#, "auth"), Some(&br#""y""#[..]));
        assert_eq!(raw_member(br#"{"a":1}"#, "auth"), None);
        assert_eq!(field_str(br#"{"Name":"a","x":{"name":"b"},"NAME":5}"#, "name"), "a");
        assert_eq!(field_str(br#"{"name":"a","NaMe":"c"}"#, "name"), "c");
        assert_eq!(field_str(br#"{"name":"a"} x"#, "name"), "");
        let v = Val::parse(br#" {"s":"a\u00e9\ud83d\ude00\ud800x","s":"last","t":"\u2028"} "#).unwrap();
        assert_eq!(v.compact(), r#"{"s":"last","t":"\u2028"}"#);
        assert_eq!(Val::parse(br#""\ud83d\ude00\ud800x""#).unwrap(), Val::Str("\u{1f600}\u{fffd}x".into()));
        for bad in [&b"01"[..], b"1.", b"[1,]", b"{\"a\"}", b"1e999", b"\"\x01\"", b"nul", b"[1] x"] {
            assert_eq!(Val::parse(bad), None, "{}", String::from_utf8_lossy(bad));
        }
    }
}

//! How Go's `encoding/json` (v1's API on v2, as Go 1.27 builds it) reads
//! the tools' arguments: its syntax errors, checked before anything is
//! decoded; strings with bad UTF-8 or lone surrogates read as U+FFFD;
//! and the texts of its type errors, the first of which wins.

use aide_base::unicode::is_print;

/// A JSON value as Go's decoder sees it: numbers as written, objects with
/// their members in order (a repeated name is kept twice).
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Val {
    Null,
    Bool(bool),
    Num(String),
    Str(String),
    Arr(Vec<Val>),
    Obj(Vec<(String, Val)>),
}

/// Go's is 10000. A value is walked and freed by recursion, and a stack holds
/// that many levels on Linux only: past it the whole program would end.
const MAX_DEPTH: usize = 1000;
const END: &str = "unexpected end of JSON input";

/// `strconv.QuoteRune` of the character at b (`'\xff'` for a byte that
/// starts no UTF-8).
fn quote_char(b: &[u8]) -> String {
    let n = match b[0] {
        0x00..=0x7f => 1,
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        _ => 4,
    };
    match std::str::from_utf8(&b[..n.min(b.len())]).ok().and_then(|s| s.chars().next()) {
        Some(c) => quote_rune(c),
        None => format!("'\\x{:02x}'", b[0]),
    }
}

/// jsonwire's `NewInvalidEscapeSequenceError` text for the escape what.
fn escape_error(what: &[u8]) -> String {
    let text = String::from_utf8_lossy(what);
    let what = if text.chars().count() == 1 {
        quote_char(what)
    } else if text.chars().any(|c| c == '`' || c == '\u{fffd}' || c.is_whitespace() || !is_print(c)) {
        quote_bytes(what)
    } else {
        format!("`{text}`")
    };
    format!("invalid escape sequence {what} in string")
}

/// `strconv.Quote` of bytes (`\xff` for each that starts no UTF-8).
fn quote_bytes(b: &[u8]) -> String {
    let mut out = String::from("\"");
    for chunk in b.utf8_chunks() {
        for c in chunk.valid().chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\'' => out.push('\''),
                c => {
                    let q = quote_rune(c);
                    out.push_str(&q[1..q.len() - 1]);
                }
            }
        }
        for x in chunk.invalid() {
            out.push_str(&format!("\\x{x:02x}"));
        }
    }
    out.push('"');
    out
}

/// `strconv.QuoteRune`.
pub(crate) fn quote_rune(c: char) -> String {
    let body = match c {
        '\'' => "\\'".to_string(),
        '\\' => "\\\\".to_string(),
        c if is_print(c) => c.to_string(),
        '\x07' => "\\a".into(),
        '\x08' => "\\b".into(),
        '\x0c' => "\\f".into(),
        '\n' => "\\n".into(),
        '\r' => "\\r".into(),
        '\t' => "\\t".into(),
        '\x0b' => "\\v".into(),
        c if (c as u32) < 0x20 || c == '\x7f' => format!("\\x{:02x}", c as u32),
        c if (c as u32) < 0x10000 => format!("\\u{:04x}", c as u32),
        c => format!("\\U{:08x}", c as u32),
    };
    format!("'{body}'")
}

struct P<'a> {
    b: &'a [u8],
    i: usize,
}

enum Frame {
    Arr(Vec<Val>),
    Obj(Vec<(String, Val)>, String),
}

impl P<'_> {
    fn ws(&mut self) {
        while self.i < self.b.len() && matches!(self.b[self.i], b' ' | b'\t' | b'\n' | b'\r') {
            self.i += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }

    fn invalid(&self, what: &str) -> String {
        format!("invalid character {} {what}", quote_char(&self.b[self.i..]))
    }

    fn literal(&mut self, lit: &str) -> Result<(), String> {
        for (k, &want) in lit.as_bytes().iter().enumerate() {
            match self.peek() {
                None => return Err(END.into()),
                Some(c) if c == want => self.i += 1,
                Some(_) if k == 0 => return Err(self.invalid("looking for beginning of value")),
                Some(_) => return Err(self.invalid(&format!("in literal {lit} (expecting '{}')", want as char))),
            }
        }
        Ok(())
    }

    fn digits(&mut self) -> Result<(), String> {
        match self.peek() {
            None => return Err(END.into()),
            Some(c) if c.is_ascii_digit() => {}
            Some(_) => return Err(self.invalid("in numeric literal")),
        }
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.i += 1;
        }
        Ok(())
    }

    fn number(&mut self) -> Result<Val, String> {
        let start = self.i;
        if self.peek() == Some(b'-') {
            self.i += 1;
        }
        match self.peek() {
            None => return Err(END.into()),
            Some(b'0') => self.i += 1,
            Some(b'1'..=b'9') => self.digits()?,
            Some(_) => return Err(self.invalid("in numeric literal")),
        }
        if self.peek() == Some(b'.') {
            self.i += 1;
            self.digits()?;
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.i += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.i += 1;
            }
            self.digits()?;
        }
        Ok(Val::Num(String::from_utf8_lossy(&self.b[start..self.i]).into_owned()))
    }

    /// The four hex digits of a `\u` escape (self.i just past the `u`).
    fn hex4(&mut self) -> Result<u32, String> {
        let start = self.i - 2; // the backslash
        let rest = &self.b[start..];
        if rest.len() < 6 {
            // A prefix of an escape at the input's end, or not one at all.
            return Err(if rest[2..].iter().all(u8::is_ascii_hexdigit) { END.into() } else { escape_error(rest) });
        }
        let Some(v) = std::str::from_utf8(&rest[2..6]).ok().filter(|h| h.bytes().all(|c| c.is_ascii_hexdigit())) else {
            return Err(escape_error(&rest[..6]));
        };
        self.i += 4;
        Ok(u32::from_str_radix(v, 16).unwrap_or_default())
    }

    fn string(&mut self) -> Result<String, String> {
        self.i += 1; // the opening quote
        let mut out: Vec<u8> = Vec::new();
        loop {
            let Some(c) = self.peek() else { return Err(END.into()) };
            match c {
                b'"' => {
                    self.i += 1;
                    return Ok(String::from_utf8_lossy(&out).into_owned());
                }
                b'\\' => {
                    self.i += 1;
                    let Some(e) = self.peek() else { return Err(END.into()) };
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
                            let hi = self.hex4()?;
                            if (0xd800..0xdc00).contains(&hi)
                                && self.b[self.i..].starts_with(b"\\u")
                                && let Some(lo) = self.peek_low_surrogate()?
                            {
                                char::from_u32(0x10000 + ((hi - 0xd800) << 10) + (lo - 0xdc00)).unwrap_or('\u{fffd}')
                            } else {
                                char::from_u32(hi).unwrap_or('\u{fffd}')
                            }
                        }
                        _ => return Err(escape_error(&self.b[self.i - 2..self.i])),
                    };
                    let mut buf = [0u8; 4];
                    out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                }
                c if c < 0x20 => return Err(self.invalid("in string")),
                c => {
                    out.push(c);
                    self.i += 1;
                }
            }
        }
    }

    /// A `\uDC00`-`\uDFFF` right after a high surrogate, taken; None (and
    /// nothing taken) if what follows is another escape.
    fn peek_low_surrogate(&mut self) -> Result<Option<u32>, String> {
        let save = self.i;
        self.i += 2;
        let lo = self.hex4()?;
        if (0xdc00..0xe000).contains(&lo) {
            return Ok(Some(lo));
        }
        self.i = save;
        Ok(None)
    }

    fn parse(&mut self) -> Result<Val, String> {
        let mut stack: Vec<Frame> = Vec::new();
        loop {
            // A value starts here.
            self.ws();
            let mut val = match self.peek() {
                None => return Err(END.into()),
                Some(b'{') | Some(b'[') if stack.len() >= MAX_DEPTH => return Err("exceeded max depth".into()),
                Some(b'{') => {
                    self.i += 1;
                    self.ws();
                    match self.peek() {
                        None => return Err(END.into()),
                        Some(b'}') => {
                            self.i += 1;
                            Val::Obj(Vec::new())
                        }
                        Some(b'"') => {
                            let k = self.key()?;
                            stack.push(Frame::Obj(Vec::new(), k));
                            continue;
                        }
                        Some(_) => return Err(self.invalid("looking for beginning of object key string")),
                    }
                }
                Some(b'[') => {
                    self.i += 1;
                    self.ws();
                    match self.peek() {
                        None => return Err(END.into()),
                        Some(b']') => {
                            self.i += 1;
                            Val::Arr(Vec::new())
                        }
                        Some(_) => {
                            stack.push(Frame::Arr(Vec::new()));
                            continue;
                        }
                    }
                }
                Some(b'"') => Val::Str(self.string()?),
                Some(b't') => {
                    self.literal("true")?;
                    Val::Bool(true)
                }
                Some(b'f') => {
                    self.literal("false")?;
                    Val::Bool(false)
                }
                Some(b'n') => {
                    self.literal("null")?;
                    Val::Null
                }
                Some(b'-' | b'0'..=b'9') => self.number()?,
                Some(_) => return Err(self.invalid("looking for beginning of value")),
            };
            // A value ended: hand it to what holds it.
            loop {
                self.ws();
                match stack.last_mut() {
                    None => {
                        if self.peek().is_some() {
                            return Err(self.invalid("after top-level value"));
                        }
                        return Ok(val);
                    }
                    Some(Frame::Arr(items)) => {
                        items.push(val);
                        match self.peek() {
                            None => return Err(END.into()),
                            Some(b',') => {
                                self.i += 1;
                                break;
                            }
                            Some(b']') => {
                                self.i += 1;
                                let Some(Frame::Arr(items)) = stack.pop() else { unreachable!() };
                                val = Val::Arr(items);
                            }
                            Some(_) => return Err(self.invalid("after array element")),
                        }
                    }
                    Some(Frame::Obj(members, key)) => {
                        members.push((std::mem::take(key), val));
                        match self.peek() {
                            None => return Err(END.into()),
                            Some(b',') => {
                                self.i += 1;
                                self.ws();
                                match self.peek() {
                                    None => return Err(END.into()),
                                    Some(b'"') => {}
                                    Some(_) => return Err(self.invalid("looking for beginning of object key string")),
                                }
                                let k = self.key()?;
                                let Some(Frame::Obj(_, key)) = stack.last_mut() else { unreachable!() };
                                *key = k;
                                break;
                            }
                            Some(b'}') => {
                                self.i += 1;
                                let Some(Frame::Obj(members, _)) = stack.pop() else { unreachable!() };
                                val = Val::Obj(members);
                            }
                            Some(_) => return Err(self.invalid("after object key:value pair")),
                        }
                    }
                }
            }
        }
    }

    /// An object's member name and the colon after it.
    fn key(&mut self) -> Result<String, String> {
        let k = self.string()?;
        self.ws();
        match self.peek() {
            None => Err(END.into()),
            Some(b':') => {
                self.i += 1;
                Ok(k)
            }
            Some(_) => Err(self.invalid("after object key")),
        }
    }
}

/// Reads b as Go's json.Unmarshal checks it first.
pub(crate) fn parse(b: &[u8]) -> Result<Val, String> {
    P { b, i: 0 }.parse()
}

/// What Go's type errors call v.
pub(crate) fn kind(v: &Val) -> &'static str {
    match v {
        Val::Null => "null",
        Val::Bool(_) => "bool",
        Val::Num(_) => "number",
        Val::Str(_) => "string",
        Val::Arr(_) => "array",
        Val::Obj(_) => "object",
    }
}

/// Where a type error happened: at the top, an element of a top-level
/// slice, or a field of such an element.
#[derive(Clone, Copy)]
pub(crate) enum At<'a> {
    Top,
    Elem(usize),
    Field(usize, &'a str),
}

pub(crate) fn type_error(what: &str, at: At<'_>, ty: &str) -> String {
    match at {
        At::Top => format!("json: cannot unmarshal {what} into Go value of type {ty}"),
        At::Elem(i) => format!("json: cannot unmarshal {what} into .{i} of type {ty}"),
        At::Field(i, f) => format!("json: cannot unmarshal {what} into Go struct field .{i}.{f} of type {ty}"),
    }
}

/// Go's string from v (null: unchanged, None).
pub(crate) fn string(v: &Val, at: At<'_>) -> Result<Option<String>, String> {
    match v {
        Val::Null => Ok(None),
        Val::Str(s) => Ok(Some(s.clone())),
        v => Err(type_error(kind(v), at, "string")),
    }
}

/// Go's int from v (null: unchanged, None).
pub(crate) fn int(v: &Val, at: At<'_>) -> Result<Option<i64>, String> {
    match v {
        Val::Null => Ok(None),
        Val::Num(n) => n.parse::<i64>().map(Some).map_err(|_| type_error(&format!("number {n}"), at, "int")),
        v => Err(type_error(kind(v), at, "int")),
    }
}

/// Go's bool from v (null: unchanged, None).
pub(crate) fn boolean(v: &Val, at: At<'_>) -> Result<Option<bool>, String> {
    match v {
        Val::Null => Ok(None),
        Val::Bool(b) => Ok(Some(*b)),
        v => Err(type_error(kind(v), at, "bool")),
    }
}

/// `map[string]json.RawMessage` from v: its members, the last of a
/// repeated name winning (`get`); null reads as none.
pub(crate) fn raw_map(v: &Val) -> Result<&[(String, Val)], String> {
    match v {
        Val::Null => Ok(&[]),
        Val::Obj(m) => Ok(m),
        v => Err(type_error(kind(v), At::Top, "map[string]jsontext.Value")),
    }
}

/// The value of name in a map (the last one given).
pub(crate) fn get<'a>(m: &'a [(String, Val)], name: &str) -> Option<&'a Val> {
    m.iter().rev().find(|(k, _)| k == name).map(|(_, v)| v)
}

/// The first of keys present in m and not null (the `pick` and `get`
/// helpers of Go's UnmarshalJSONs).
pub(crate) fn pick<'a>(m: &'a [(String, Val)], keys: &[&'a str]) -> Option<(&'a str, &'a Val)> {
    keys.iter().find_map(|&k| get(m, k).filter(|v| **v != Val::Null).map(|v| (k, v)))
}

/// Whether a JSON member name selects a Go struct field by Go's rule:
/// exactly, or else case-insensitively (with Unicode's simple folds).
pub(crate) fn field_name_matches(key: &str, field: &str) -> bool {
    key.chars().count() == field.chars().count() && key.chars().zip(field.chars()).all(|(a, b)| fold(a) == fold(b))
}

fn fold(c: char) -> char {
    match c {
        '\u{17f}' => 's',
        '\u{212a}' => 'k',
        c => aide_base::unicode::to_lower(c),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn syntax_errors_read_as_go_writes_them() {
        for (s, want) in [
            ("x", "invalid character 'x' looking for beginning of value"),
            ("", END),
            ("[1,", END),
            ("{\"a\" 1}", "invalid character '1' after object key"),
            ("{\"a\":1 x", "invalid character 'x' after object key:value pair"),
            ("\"a\n\"", "invalid character '\\n' in string"),
            ("tx", "invalid character 'x' in literal true (expecting 'r')"),
            ("nulx", "invalid character 'x' in literal null (expecting 'l')"),
            ("-x", "invalid character 'x' in numeric literal"),
            ("1e+", END),
            ("[1 2]", "invalid character '2' after array element"),
            ("{1:2}", "invalid character '1' looking for beginning of object key string"),
            ("{\"a\":1,}", "invalid character '}' looking for beginning of object key string"),
            ("[1,]", "invalid character ']' looking for beginning of value"),
            ("\"\\x\"", "invalid escape sequence `\\x` in string"),
            ("\"\\u12\"", "invalid escape sequence `\\u12\"` in string"),
            ("\"\\u00\"}]}", "invalid escape sequence `\\u00\"}` in string"),
            ("\"\\u0g12345\"", "invalid escape sequence `\\u0g12` in string"),
            ("\"\\u\u{4e2d}\u{6587}\u{5b57}\"", "invalid escape sequence \"\\\\u\u{4e2d}\\xe6\" in string"),
            ("\"\\ud800\\u12x4\"", "invalid escape sequence `\\u12x4` in string"),
            ("\"\\uABCD\\u\"", "invalid escape sequence `\\u\"` in string"),
            ("\"\\u12", END),
            ("01", "invalid character '1' after top-level value"),
            ("\u{feff}1", "invalid character '\\ufeff' looking for beginning of value"),
            ("[\u{4e2d}]", "invalid character '中' looking for beginning of value"),
        ] {
            assert_eq!(parse(s.as_bytes()), Err(want.to_string()), "{s:?}");
        }
        assert_eq!(parse(b"[\xff]"), Err("invalid character '\\xff' looking for beginning of value".into()));
        let deep = |n| format!("{}{}", "[".repeat(n), "]".repeat(n));
        assert!(parse(deep(1000).as_bytes()).is_ok());
        assert_eq!(parse(deep(1001).as_bytes()), Err("exceeded max depth".into()));
    }

    #[test]
    fn strings_read_as_go_reads_them() {
        assert_eq!(
            parse(b"\"a\\ud800b\xffc\\udc00\\ud83d\\ude00\""),
            Ok(Val::Str("a\u{fffd}b\u{fffd}c\u{fffd}\u{1f600}".into()))
        );
        assert_eq!(
            parse(br#"{"a":1,"a":2}"#).map(|v| get(raw_map(&v).unwrap(), "a").cloned()),
            Ok(Some(Val::Num("2".into())))
        );
        assert!(field_name_matches("PATH", "path") && field_name_matches("pAth", "path"));
        assert!(field_name_matches("querie\u{17f}", "queries") && !field_name_matches("paths", "path"));
    }
}

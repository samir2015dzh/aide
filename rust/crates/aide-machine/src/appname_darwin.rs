//! `appname_darwin.go`: the name the person sees for the app a process
//! belongs to (in Finder, the Dock, Activity Monitor): its bundle's
//! display name in the user's language ("千问办公", not the executable's
//! "QwenWorkCN"). Read from files: nothing is started. Go reads property
//! lists with howett.net/plist; here [`plist`] reads what is needed of
//! them (binary, XML or text; UTF-8 or UTF-16).

use std::collections::HashMap;

/// `appName`: the name the person sees for the app process pid belongs
/// to, or "" when pid is not in an app.
#[cfg(target_os = "macos")]
pub(crate) fn app_name(pid: i32) -> String {
    app_name_for(&executable(pid), &user_languages())
}

/// app_name for the process whose executable is exe, the user preferring
/// langs.
pub(crate) fn app_name_for(exe: &str, langs: &[String]) -> String {
    let app = app_bundle(exe);
    if app.is_empty() {
        return String::new();
    }
    let res = format!("{app}/Contents/Resources");
    // Apple's own apps keep every language in one table.
    let table = read_plist(&format!("{res}/InfoPlist.loctable"));
    for l in lprojs(langs) {
        let name = table.as_ref().and_then(|t| t.get(&l)).map(bundle_name).unwrap_or_default();
        if !name.is_empty() {
            return name;
        }
        let name =
            read_plist(&format!("{res}/{l}.lproj/InfoPlist.strings")).as_ref().map(bundle_name).unwrap_or_default();
        if !name.is_empty() {
            return name;
        }
    }
    let name = read_plist(&format!("{app}/Contents/Info.plist")).as_ref().map(bundle_name).unwrap_or_default();
    if !name.is_empty() {
        return name;
    }
    let base = app.rsplit('/').next().unwrap_or(&app);
    base.strip_suffix(".app").unwrap_or(base).to_string()
}

/// `executable`: pid's executable path, from kern.procargs2: the argument
/// count, then the path.
#[cfg(target_os = "macos")]
fn executable(pid: i32) -> String {
    let Some(b) = crate::health_darwin::sysctl_raw(&[libc::CTL_KERN, libc::KERN_PROCARGS2, pid]) else {
        return String::new();
    };
    if b.len() < 4 {
        return String::new();
    }
    let rest = &b[4..];
    let end = rest.iter().position(|&c| c == 0).unwrap_or(rest.len());
    String::from_utf8_lossy(&rest[..end]).into_owned()
}

/// `appBundle`: the outermost .app holding path (a helper app's host), or
/// "".
pub(crate) fn app_bundle(path: &str) -> String {
    match path.find(".app/") {
        Some(i) => path[..i + ".app".len()].to_string(),
        None => String::new(),
    }
}

/// `userLanguages`: the user's preferred languages ("zh-Hans-CN", "en").
#[cfg(target_os = "macos")]
fn user_languages() -> Vec<String> {
    let home = std::env::var("HOME").unwrap_or_default();
    languages_in(&format!("{home}/Library/Preferences/.GlobalPreferences.plist"))
}

/// The AppleLanguages of a preferences file.
pub(crate) fn languages_in(file: &str) -> Vec<String> {
    let Some(prefs) = read_plist(file) else {
        return Vec::new();
    };
    match prefs.get("AppleLanguages") {
        Some(plist::Value::Array(v)) => v.iter().filter_map(plist::Value::as_str).map(str::to_string).collect(),
        _ => Vec::new(),
    }
}

/// `lprojs`: the .lproj names a bundle may use for langs, best first:
/// "zh-Hans-CN" gives zh-Hans-CN, zh_Hans_CN, zh-Hans, zh_Hans, zh_CN, zh.
pub(crate) fn lprojs(langs: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut add = |l: &str| {
        for v in [l.to_string(), l.replace('-', "_")] {
            if !out.contains(&v) {
                out.push(v);
            }
        }
    };
    for lang in langs {
        let parts: Vec<&str> = lang.split('-').collect();
        for n in (1..=parts.len()).rev() {
            add(&parts[..n].join("-"));
            if n == 2 && parts[0] == "zh" {
                // Older bundles name Chinese by region.
                match parts[1] {
                    "Hans" => add("zh-CN"),
                    "Hant" => add("zh-TW"),
                    _ => {}
                }
            }
        }
    }
    out
}

/// `bundleInfo.name`: CFBundleDisplayName, else CFBundleName; without the
/// direction marks some names carry ("\u{200e}WhatsApp").
fn bundle_name(v: &plist::Value) -> String {
    let get = |k: &str| v.get(k).and_then(plist::Value::as_str).unwrap_or("").to_string();
    let mut name = get("CFBundleDisplayName");
    if name.is_empty() {
        name = get("CFBundleName");
    }
    name.trim_matches(['\u{200e}', '\u{200f}']).trim().to_string()
}

/// `readPlist`: a property list file decoded (binary, XML or text; UTF-8
/// or UTF-16); None when it can't be read.
fn read_plist(file: &str) -> Option<plist::Value> {
    let b = std::fs::read(file).ok()?;
    plist::parse(&from_utf16(&b))
}

/// `fromUTF16`: UTF-16 text with a byte order mark as UTF-8.
pub(crate) fn from_utf16(b: &[u8]) -> Vec<u8> {
    let le = match b {
        [0xff, 0xfe, ..] => true,
        [0xfe, 0xff, ..] => false,
        _ => return b.to_vec(),
    };
    let u: Vec<u16> = b[2..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| if le { u16::from_le_bytes(c) } else { u16::from_be_bytes(c) })
        .collect();
    String::from_utf16_lossy(&u).into_bytes()
}

/// What of a property list is read: strings, arrays and dictionaries;
/// anything else is Other.
pub(crate) mod plist {
    use super::HashMap;

    #[derive(Clone, Debug, PartialEq)]
    pub(crate) enum Value {
        String(String),
        Array(Vec<Value>),
        Dict(HashMap<String, Value>),
        Other,
    }

    impl Value {
        pub(crate) fn as_str(&self) -> Option<&str> {
            match self {
                Value::String(s) => Some(s),
                _ => None,
            }
        }

        pub(crate) fn get(&self, k: &str) -> Option<&Value> {
            match self {
                Value::Dict(d) => d.get(k),
                _ => None,
            }
        }
    }

    /// A property list in any of its formats; None when it is none.
    pub(crate) fn parse(b: &[u8]) -> Option<Value> {
        if b.starts_with(b"bplist00") {
            return binary(b);
        }
        let s = std::str::from_utf8(b).ok()?;
        let t = s.trim_start_matches('\u{feff}').trim_start();
        if t.starts_with("<?xml") || t.starts_with("<plist") || t.starts_with("<!DOCTYPE") {
            return xml(t);
        }
        text(t)
    }

    // ---- binary (bplist00) ----

    fn be(b: &[u8]) -> u64 {
        b.iter().fold(0, |n, &c| (n << 8) | u64::from(c))
    }

    fn binary(b: &[u8]) -> Option<Value> {
        if b.len() < 40 {
            return None;
        }
        let t = &b[b.len() - 32..];
        let (off_size, ref_size) = (usize::from(t[6]), usize::from(t[7]));
        let (count, top, table) = (be(&t[8..16]) as usize, be(&t[16..24]) as usize, be(&t[24..32]) as usize);
        if off_size == 0 || ref_size == 0 || off_size > 8 || ref_size > 8 {
            return None;
        }
        let offsets: Vec<usize> = (0..count)
            .map(|i| b.get(table + i * off_size..table + (i + 1) * off_size).map(|s| be(s) as usize))
            .collect::<Option<_>>()?;
        let r = Bin { b, offsets, ref_size };
        r.object(top, 0)
    }

    struct Bin<'a> {
        b: &'a [u8],
        offsets: Vec<usize>,
        ref_size: usize,
    }

    impl Bin<'_> {
        /// An object's length: the marker's low nibble, or the int after it.
        fn len(&self, at: usize) -> Option<(usize, usize)> {
            let low = usize::from(self.b.get(at)? & 0x0f);
            if low != 0x0f {
                return Some((low, at + 1));
            }
            let m = *self.b.get(at + 1)?;
            if m & 0xf0 != 0x10 {
                return None;
            }
            let n = 1usize << (m & 0x0f);
            Some((be(self.b.get(at + 2..at + 2 + n)?) as usize, at + 2 + n))
        }

        fn refs(&self, at: usize, n: usize) -> Option<Vec<usize>> {
            (0..n)
                .map(|i| self.b.get(at + i * self.ref_size..at + (i + 1) * self.ref_size).map(|s| be(s) as usize))
                .collect()
        }

        fn object(&self, i: usize, depth: usize) -> Option<Value> {
            if depth > 64 {
                return None;
            }
            let at = *self.offsets.get(i)?;
            let m = *self.b.get(at)?;
            Some(match m >> 4 {
                0x5 => {
                    let (n, s) = self.len(at)?;
                    Value::String(String::from_utf8_lossy(self.b.get(s..s + n)?).into_owned())
                }
                0x6 => {
                    let (n, s) = self.len(at)?;
                    let u: Vec<u16> =
                        self.b.get(s..s + 2 * n)?.as_chunks::<2>().0.iter().map(|&c| u16::from_be_bytes(c)).collect();
                    Value::String(String::from_utf16_lossy(&u))
                }
                0xa => {
                    let (n, s) = self.len(at)?;
                    let refs = self.refs(s, n)?;
                    Value::Array(refs.into_iter().map(|r| self.object(r, depth + 1).unwrap_or(Value::Other)).collect())
                }
                0xd => {
                    let (n, s) = self.len(at)?;
                    let keys = self.refs(s, n)?;
                    let vals = self.refs(s + n * self.ref_size, n)?;
                    let mut d = HashMap::new();
                    for (k, v) in keys.into_iter().zip(vals) {
                        if let Some(Value::String(k)) = self.object(k, depth + 1) {
                            d.insert(k, self.object(v, depth + 1).unwrap_or(Value::Other));
                        }
                    }
                    Value::Dict(d)
                }
                _ => Value::Other,
            })
        }
    }

    // ---- XML ----

    /// XML's entities and character references.
    fn unescape(s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        let mut rest = s;
        while let Some(i) = rest.find('&') {
            out.push_str(&rest[..i]);
            rest = &rest[i..];
            let Some(j) = rest.find(';') else { break };
            let ent = &rest[1..j];
            let c = match ent {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ => ent
                    .strip_prefix("#x")
                    .and_then(|h| u32::from_str_radix(h, 16).ok())
                    .or_else(|| ent.strip_prefix('#').and_then(|d| d.parse().ok()))
                    .and_then(char::from_u32),
            };
            match c {
                Some(c) => {
                    out.push(c);
                    rest = &rest[j + 1..];
                }
                None => {
                    out.push('&');
                    rest = &rest[1..];
                }
            }
        }
        out.push_str(rest);
        out
    }

    /// XML's tags in order: (name, closing, self-closing), and the text
    /// before each.
    struct Tags<'a> {
        s: &'a str,
    }

    impl<'a> Tags<'a> {
        /// The next element's tag, with the text before it.
        fn next(&mut self) -> Option<(&'a str, &'a str, bool, bool)> {
            loop {
                let i = self.s.find('<')?;
                let text = &self.s[..i];
                let rest = &self.s[i..];
                if let Some(r) = rest.strip_prefix("<!--") {
                    self.s = &r[r.find("-->")? + 3..];
                    continue;
                }
                if rest.starts_with("<?") || rest.starts_with("<!") {
                    self.s = &rest[rest.find('>')? + 1..];
                    continue;
                }
                let j = rest.find('>')?;
                let inner = &rest[1..j];
                self.s = &rest[j + 1..];
                let closing = inner.starts_with('/');
                let empty = inner.ends_with('/');
                let name = inner.trim_start_matches('/').trim_end_matches('/');
                let name = name.split_whitespace().next().unwrap_or("");
                return Some((text, name, closing, empty));
            }
        }

        /// A value whose opening tag was just read.
        fn value(&mut self, name: &str, empty: bool, depth: usize) -> Option<Value> {
            if depth > 64 {
                return None;
            }
            if empty {
                return Some(if name == "string" { Value::String(String::new()) } else { Value::Other });
            }
            match name {
                "dict" => {
                    let mut d = HashMap::new();
                    let mut key: Option<String> = None;
                    loop {
                        let (_, n, closing, empty) = self.next()?;
                        if closing {
                            return (n == "dict").then_some(Value::Dict(d));
                        }
                        if n == "key" {
                            key = Some(if empty { String::new() } else { self.text("key")? });
                            continue;
                        }
                        let v = self.value(n, empty, depth + 1)?;
                        if let Some(k) = key.take() {
                            d.insert(k, v);
                        }
                    }
                }
                "array" => {
                    let mut a = Vec::new();
                    loop {
                        let (_, n, closing, empty) = self.next()?;
                        if closing {
                            return (n == "array").then_some(Value::Array(a));
                        }
                        a.push(self.value(n, empty, depth + 1)?);
                    }
                }
                "string" => Some(Value::String(self.text("string")?)),
                other => {
                    self.text(other)?;
                    Some(Value::Other)
                }
            }
        }

        /// The text up to the element's closing tag.
        fn text(&mut self, name: &str) -> Option<String> {
            let (text, n, closing, _) = self.next()?;
            (closing && n == name).then(|| unescape(text))
        }
    }

    fn xml(s: &str) -> Option<Value> {
        let mut t = Tags { s };
        loop {
            let (_, name, closing, empty) = t.next()?;
            if closing {
                return None;
            }
            if name != "plist" {
                return t.value(name, empty, 0);
            }
        }
    }

    // ---- text (OpenStep, and .strings files without braces) ----

    struct Text<'a> {
        s: &'a [u8],
        i: usize,
    }

    impl Text<'_> {
        fn skip(&mut self) {
            loop {
                while self.i < self.s.len() && self.s[self.i].is_ascii_whitespace() {
                    self.i += 1;
                }
                let rest = &self.s[self.i..];
                if rest.starts_with(b"//") {
                    while self.i < self.s.len() && self.s[self.i] != b'\n' {
                        self.i += 1;
                    }
                } else if rest.starts_with(b"/*") {
                    match rest[2..].windows(2).position(|w| w == b"*/") {
                        Some(j) => self.i += j + 4,
                        None => self.i = self.s.len(),
                    }
                } else {
                    return;
                }
            }
        }

        fn peek(&mut self) -> Option<u8> {
            self.skip();
            self.s.get(self.i).copied()
        }

        fn string(&mut self) -> Option<String> {
            match self.peek()? {
                q @ (b'"' | b'\'') => {
                    self.i += 1;
                    let mut out: Vec<u8> = Vec::new();
                    loop {
                        let c = *self.s.get(self.i)?;
                        self.i += 1;
                        if c == q {
                            return String::from_utf8(out).ok();
                        }
                        if c != b'\\' {
                            out.push(c);
                            continue;
                        }
                        let e = *self.s.get(self.i)?;
                        self.i += 1;
                        let ch = match e {
                            b'n' => '\n',
                            b't' => '\t',
                            b'r' => '\r',
                            b'a' => '\u{7}',
                            b'b' => '\u{8}',
                            b'f' => '\u{c}',
                            b'v' => '\u{b}',
                            b'U' | b'u' => {
                                let h = std::str::from_utf8(self.s.get(self.i..self.i + 4)?).ok()?;
                                self.i += 4;
                                char::from_u32(u32::from_str_radix(h, 16).ok()?)?
                            }
                            c => c as char,
                        };
                        let mut buf = [0u8; 4];
                        out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                    }
                }
                _ => {
                    let start = self.i;
                    while self.i < self.s.len()
                        && (self.s[self.i].is_ascii_alphanumeric() || b"_$+/:.-".contains(&self.s[self.i]))
                    {
                        self.i += 1;
                    }
                    (self.i > start).then(|| String::from_utf8_lossy(&self.s[start..self.i]).into_owned())
                }
            }
        }

        fn value(&mut self, depth: usize) -> Option<Value> {
            if depth > 64 {
                return None;
            }
            match self.peek()? {
                b'{' => {
                    self.i += 1;
                    let d = self.entries(Some(b'}'), depth)?;
                    Some(Value::Dict(d))
                }
                b'(' => {
                    self.i += 1;
                    let mut a = Vec::new();
                    loop {
                        if self.peek()? == b')' {
                            self.i += 1;
                            return Some(Value::Array(a));
                        }
                        a.push(self.value(depth + 1)?);
                        match self.peek()? {
                            b',' => self.i += 1,
                            b')' => {}
                            _ => return None,
                        }
                    }
                }
                b'<' => {
                    let j = self.s[self.i..].iter().position(|&c| c == b'>')?;
                    self.i += j + 1;
                    Some(Value::Other)
                }
                _ => self.string().map(Value::String),
            }
        }

        /// key = value; … up to end (None: the end of the text).
        fn entries(&mut self, end: Option<u8>, depth: usize) -> Option<HashMap<String, Value>> {
            let mut d = HashMap::new();
            loop {
                match (self.peek(), end) {
                    (None, None) => return Some(d),
                    (Some(c), Some(e)) if c == e => {
                        self.i += 1;
                        return Some(d);
                    }
                    (None, Some(_)) => return None,
                    _ => {}
                }
                let k = self.string()?;
                if self.peek()? != b'=' {
                    return None;
                }
                self.i += 1;
                let v = self.value(depth + 1)?;
                if self.peek()? != b';' {
                    return None;
                }
                self.i += 1;
                d.insert(k, v);
            }
        }
    }

    fn text(s: &str) -> Option<Value> {
        let mut t = Text { s: s.as_bytes(), i: 0 };
        let first = t.peek();
        if first.is_some_and(|c| c == b'{' || c == b'(') {
            let v = t.value(0)?;
            return (t.peek().is_none()).then_some(v);
        }
        // A .strings file: a dictionary without its braces.
        t.entries(None, 0).map(Value::Dict)
    }
}

#[cfg(test)]
mod tests;

//! JSON as the Go CLI writes it (encoding/json without HTML escaping, then
//! json.Indent with two spaces): keys in the order given, numbers as Go
//! formats them, strings escaped as Go escapes them.

/// A JSON value whose objects keep their keys' order.
#[derive(Clone, Debug, PartialEq, Default)]
pub enum Json {
    #[default]
    Null,
    Bool(bool),
    Int(i64),
    Uint(u64),
    Float(f64),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

/// An object, in order.
#[macro_export]
macro_rules! obj {
    ($($k:expr => $v:expr),* $(,)?) => {
        $crate::json::Json::Obj(vec![$(($k.to_string(), $crate::json::Json::from($v))),*])
    };
}

impl From<bool> for Json {
    fn from(b: bool) -> Json {
        Json::Bool(b)
    }
}

macro_rules! ints {
    ($($t:ty => $v:ident),*) => {$(
        impl From<$t> for Json {
            fn from(n: $t) -> Json {
                Json::$v(n as _)
            }
        }
    )*};
}
ints!(i32 => Int, i64 => Int, u32 => Uint, u64 => Uint, usize => Uint);

impl From<f64> for Json {
    fn from(f: f64) -> Json {
        Json::Float(f)
    }
}

impl From<&str> for Json {
    fn from(s: &str) -> Json {
        Json::Str(s.into())
    }
}

impl From<String> for Json {
    fn from(s: String) -> Json {
        Json::Str(s)
    }
}

impl From<&String> for Json {
    fn from(s: &String) -> Json {
        Json::Str(s.clone())
    }
}

impl<T: Into<Json>> From<Option<T>> for Json {
    fn from(o: Option<T>) -> Json {
        o.map(Into::into).unwrap_or(Json::Null)
    }
}

impl<T: Into<Json>> From<Vec<T>> for Json {
    fn from(v: Vec<T>) -> Json {
        Json::Arr(v.into_iter().map(Into::into).collect())
    }
}

impl<T: Clone + Into<Json>> From<&[T]> for Json {
    fn from(v: &[T]) -> Json {
        Json::Arr(v.iter().cloned().map(Into::into).collect())
    }
}

impl Json {
    /// Appends key: value to an object.
    pub fn push(&mut self, k: &str, v: impl Into<Json>) {
        if let Json::Obj(o) = self {
            o.push((k.to_string(), v.into()));
        }
    }

    /// The value of key in an object.
    pub fn get(&self, k: &str) -> Option<&Json> {
        match self {
            Json::Obj(o) => o.iter().find(|(x, _)| x == k).map(|(_, v)| v),
            _ => None,
        }
    }

    /// An array's values, none for anything else.
    pub fn items(&self) -> &[Json] {
        match self {
            Json::Arr(a) => a,
            _ => &[],
        }
    }

    /// The strings of the array at key.
    pub(crate) fn strs(&self, k: &str) -> Vec<&str> {
        let strs = self.get(k).map(Json::items).unwrap_or_default();
        strs.iter().filter_map(|v| if let Json::Str(s) = v { Some(s.as_str()) } else { None }).collect()
    }

    /// Compact, as encoding/json writes it.
    pub fn compact(&self) -> String {
        let mut out = String::new();
        self.write(&mut out, None, 0);
        out
    }

    /// Indented with two spaces, as json.Indent writes it.
    pub fn indented(&self) -> String {
        let mut out = String::new();
        self.write(&mut out, Some("  "), 0);
        out
    }

    fn write(&self, out: &mut String, indent: Option<&str>, depth: usize) {
        let newline = |out: &mut String, depth: usize| {
            if let Some(i) = indent {
                out.push('\n');
                for _ in 0..depth {
                    out.push_str(i);
                }
            }
        };
        match self {
            Json::Null => out.push_str("null"),
            Json::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Json::Int(n) => out.push_str(&n.to_string()),
            Json::Uint(n) => out.push_str(&n.to_string()),
            Json::Float(f) => out.push_str(&go_float(*f)),
            Json::Str(s) => write_string(out, s),
            Json::Arr(a) => {
                out.push('[');
                if !a.is_empty() {
                    for (i, v) in a.iter().enumerate() {
                        if i > 0 {
                            out.push(',');
                        }
                        newline(out, depth + 1);
                        v.write(out, indent, depth + 1);
                    }
                    newline(out, depth);
                }
                out.push(']');
            }
            Json::Obj(o) => {
                out.push('{');
                if !o.is_empty() {
                    for (i, (k, v)) in o.iter().enumerate() {
                        if i > 0 {
                            out.push(',');
                        }
                        newline(out, depth + 1);
                        write_string(out, k);
                        out.push(':');
                        if indent.is_some() {
                            out.push(' ');
                        }
                        v.write(out, indent, depth + 1);
                    }
                    newline(out, depth);
                }
                out.push('}');
            }
        }
    }
}

/// A float64 as encoding/json writes it.
pub fn go_float(f: f64) -> String {
    if !f.is_finite() {
        return "null".into(); // Go fails; a document never holds one
    }
    let abs = f.abs();
    if abs != 0.0 && !(1e-6..1e21).contains(&abs) {
        let s = format!("{f:e}");
        let (m, e) = s.split_once('e').unwrap();
        let e: i32 = e.parse().unwrap();
        // Go writes e+21, e-7 (it trims "e-07" to "e-7").
        return if e < 0 { format!("{m}e-{}", -e) } else { format!("{m}e+{e:02}") };
    }
    let s = format!("{f}");
    if s == "-0" { "-0".into() } else { s }
}

fn write_string(out: &mut String, s: &str) {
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
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u00{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn as_go_writes_it() {
        let v = obj! {"ok" => true, "n" => 3u32, "f" => 0.5, "e" => obj!{}, "a" => Vec::<Json>::new(), "s" => "<a&b>\n\u{1}\u{2028}", "l" => vec![1i64, 2]};
        assert_eq!(
            v.indented(),
            "{\n  \"ok\": true,\n  \"n\": 3,\n  \"f\": 0.5,\n  \"e\": {},\n  \"a\": [],\n  \"s\": \"<a&b>\\n\\u0001\\u2028\",\n  \"l\": [\n    1,\n    2\n  ]\n}"
        );
        assert_eq!(go_float(1e21), "1e+21");
        assert_eq!(go_float(1e-7), "1e-7");
        assert_eq!(go_float(0.000001), "0.000001");
        assert_eq!(go_float(12.0), "12");
        assert_eq!(go_float(0.1 + 0.2), "0.30000000000000004");
    }
}

//! What the catalogs write as Go's encoding/json writes it, so files and
//! snapshots come out byte for byte the same: strings escaped as Go escapes
//! them, numbers in Go's shortest form, times as RFC 3339 (`time.Time`'s
//! JSON), and `null` read as Go reads it (the zero value).

use serde::{Deserialize, Deserializer};

/// A JSON string as `json.Marshal` writes it (HTML characters escaped).
pub(crate) fn string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '<' | '>' | '&' | '\u{2028}' | '\u{2029}' => out.push_str(&format!("\\u{:04x}", c as u32)),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A float64 as `json.Marshal` writes it.
pub(crate) fn float(f: f64) -> String {
    let abs = f.abs();
    if abs != 0.0 && !(1e-6..1e21).contains(&abs) {
        let s = format!("{f:e}");
        // Go writes the exponent's sign: 1e+21, 1e-07 cleaned up to 1e-7.
        return match s.split_once('e') {
            Some((m, e)) if !e.starts_with('-') => format!("{m}e+{e}"),
            _ => s,
        };
    }
    format!("{f}")
}

/// `time.Time`'s JSON: RFC 3339 with as many fractional digits as it has;
/// None is Go's zero time.
pub(crate) fn time(t: Option<jiff::Timestamp>) -> String {
    match t {
        None => "\"0001-01-01T00:00:00Z\"".into(),
        Some(t) => format!("\"{t}\""),
    }
}

/// Reads a `time.Time` (None: Go's zero time, or null).
pub(crate) fn de_time<'de, D: Deserializer<'de>>(d: D) -> Result<Option<jiff::Timestamp>, D::Error> {
    let Some(s) = Option::<String>::deserialize(d)? else { return Ok(None) };
    let t: jiff::Timestamp = s.parse().map_err(serde::de::Error::custom)?;
    if t == zero() { Ok(None) } else { Ok(Some(t)) }
}

/// Go's zero time, 0001-01-01T00:00:00Z.
pub(crate) fn zero() -> jiff::Timestamp {
    "0001-01-01T00:00:00Z".parse().expect("zero time")
}

/// A value where `null` leaves Go's zero value.
pub(crate) fn nd<'de, D: Deserializer<'de>, T: Deserialize<'de> + Default>(d: D) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    #[test]
    fn as_go_writes() {
        for (f, want) in [
            (10.0, "10"),
            (0.15, "0.15"),
            (1.25, "1.25"),
            (0.000001, "0.000001"),
            (1e-7, "1e-7"),
            (1e21, "1e+21"),
            (0.0, "0"),
            (991808.0, "991808"),
        ] {
            assert_eq!(super::float(f), want);
        }
        assert_eq!(super::string("a<b>&\"\\\n\u{1}"), r#""a\u003cb\u003e\u0026\"\\\n\u0001""#);
        let t: jiff::Timestamp = "2026-11-26T08:03:42Z".parse().unwrap();
        assert_eq!(super::time(Some(t)), "\"2026-11-26T08:03:42Z\"");
        let t: jiff::Timestamp = "2026-11-26T08:03:42.120Z".parse().unwrap();
        assert_eq!(super::time(Some(t)), "\"2026-11-26T08:03:42.12Z\"");
    }
}

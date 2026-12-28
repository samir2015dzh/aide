//! What Go's encoding/json writes, for the JSON the store keeps in a
//! column: the same text, so a row reads the same to either gateway.

use serde::Serialize;

/// `json.Marshal`: serde_json's text with Go's HTML escapes (<, >, &) and
/// its escapes of U+2028 and U+2029.
pub(crate) fn marshal<T: Serialize + ?Sized>(v: &T) -> String {
    let s = serde_json::to_string(v).unwrap_or_else(|_| "null".into());
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn escapes_as_go() {
        let v = vec!["https://a.example/cb?x=1&y=<2>\u{2028}".to_string()];
        assert_eq!(super::marshal(&v), r#"["https://a.example/cb?x=1\u0026y=\u003c2\u003e\u2028"]"#);
    }
}

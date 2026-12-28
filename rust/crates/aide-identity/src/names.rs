//! `names.go`: names under an agent (docs/agent-names.md §4). The bots or
//! chats sharing one agent, and the conversations of one computer, are told
//! apart by a name in their addresses (inbox.v1.Address.session).
//!
//! What a rune is (a letter or digit, its lower case, printable or not) is
//! Go's own Unicode, from aide-base's tables, which the Go tests make; NFKC
//! is the `unicode-normalization` crate's, with the runes Go's Unicode has
//! not assigned kept inert, as Go's x/text keeps them.

use unicode_normalization::UnicodeNormalization;

use crate::Error;
use aide_base::unicode::{is_alnum, is_assigned, to_lower};

/// How many letters and digits a name has at most (`MaxNameLen`).
pub const MAX_NAME_LEN: usize = 40;

/// `norm.NFKC.String`: a rune Go's Unicode does not assign has no
/// decomposition and composes with nothing, so the text either side of it
/// is normalized on its own.
fn nfkc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut from = 0;
    for (i, c) in s.char_indices() {
        if !is_assigned(c) {
            out.extend(s[from..i].nfkc());
            out.push(c);
            from = i + c.len_utf8();
        }
    }
    out.extend(s[from..].nfkc());
    out
}

/// `NormalizeName` makes the one form of a name: Unicode NFKC, lowercase,
/// letters and digits of any script kept and everything else a single "-".
/// "Tech Demos", "tech_demos" and "tech-demos" are all "tech-demos".
pub fn normalize_name(s: &str) -> Result<String, Error> {
    let mut b = String::new();
    let mut dash = false;
    for r in nfkc(s).chars() {
        if is_alnum(r) {
            if dash && !b.is_empty() {
                b.push('-');
            }
            b.push(to_lower(r));
            dash = false;
            continue;
        }
        dash = true;
    }
    if b.is_empty() {
        return Err(Error::new("a name has a letter or a digit"));
    }
    if b.chars().count() > MAX_NAME_LEN {
        return Err(Error::new("a name is at most 40 letters and digits"));
    }
    Ok(b)
}

/// Go's `%q` of a string (`strconv.Quote`).
pub(crate) use aide_base::goquote::quote as go_quote;

#[cfg(test)]
mod tests {
    use super::*;

    // The ways a bot may write its own name are one name (names_test.go).
    #[test]
    fn normalize_name_cases() {
        for (input, want) in [
            ("Tech Demos", "tech-demos"),
            ("tech_demos", "tech-demos"),
            (" tech--demos! ", "tech-demos"),
            ("周报 助手", "周报-助手"),
            ("Ｔｅｃｈ", "tech"),
            ("0199a3b2-7c1d-4e5f-8a9b-0c1d2e3f4a5b", "0199a3b2-7c1d-4e5f-8a9b-0c1d2e3f4a5b"),
        ] {
            assert_eq!(normalize_name(input).unwrap(), want, "{input:?}");
        }
        for bad in ["", "  ", "--", "a1234567890123456789012345678901234567890"] {
            assert!(normalize_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn tables_are_go_unicode() {
        assert_eq!(aide_base::unicode::VERSION, "17.0.0");
        assert!(is_alnum('a') && is_alnum('٣') && !is_alnum('-') && !is_alnum('\u{301}'));
        assert_eq!(to_lower('İ'), 'i');
        assert_eq!(to_lower('Σ'), 'σ');
    }
}

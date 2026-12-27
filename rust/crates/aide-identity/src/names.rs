//! `names.go`: names under an agent (docs/agent-names.md §4). The bots or
//! chats sharing one agent, and the conversations of one computer, are told
//! apart by a name in their addresses (inbox.v1.Address.session).
//!
//! What a rune is (a letter or digit, its lower case, printable or not) is
//! Go's own Unicode, from `unicode_tables.rs`, which the Go tests make; NFKC
//! is the `unicode-normalization` crate's, with the runes Go's Unicode has
//! not assigned kept inert, as Go's x/text keeps them.

use unicode_normalization::UnicodeNormalization;

use crate::Error;
use crate::unicode_tables::{ALNUM, ASSIGNED, CLASSES, LOWER, PRINT};

/// How many letters and digits a name has at most (`MaxNameLen`).
pub const MAX_NAME_LEN: usize = 40;

fn class(c: char) -> u8 {
    let i = CLASSES.partition_point(|&(start, _)| start <= c as u32);
    CLASSES[i - 1].1
}

/// `unicode.IsLetter(r) || unicode.IsDigit(r)`.
pub(crate) fn is_alnum(c: char) -> bool {
    class(c) & ALNUM != 0
}

/// `strconv.IsPrint`.
pub(crate) fn is_print(c: char) -> bool {
    class(c) & PRINT != 0
}

fn is_assigned(c: char) -> bool {
    class(c) & ASSIGNED != 0
}

/// `unicode.ToLower`: the simple lower case.
fn to_lower(c: char) -> char {
    match LOWER.binary_search_by_key(&(c as u32), |&(r, _)| r) {
        Ok(i) => char::from_u32(LOWER[i].1).unwrap_or(c),
        Err(_) => c,
    }
}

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

/// Go's `%q` of a string (`strconv.Quote`): quoted, what Go prints as is
/// kept, the rest escaped as Go escapes it.
pub(crate) fn go_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if is_print(c) => out.push(c),
            '\x07' => out.push_str("\\a"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x0b' => out.push_str("\\v"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => out.push_str(&format!("\\x{:02x}", c as u32)),
            c if (c as u32) < 0x10000 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push_str(&format!("\\U{:08x}", c as u32)),
        }
    }
    out.push('"');
    out
}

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
        assert_eq!(crate::unicode_tables::UNICODE_VERSION, "17.0.0");
        assert!(is_alnum('a') && is_alnum('٣') && !is_alnum('-') && !is_alnum('\u{301}'));
        assert_eq!(to_lower('İ'), 'i');
        assert_eq!(to_lower('Σ'), 'σ');
    }
}

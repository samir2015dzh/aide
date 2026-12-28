//! Go's Unicode (`unicode`, `strconv.IsPrint`), from `unicode_tables.rs`,
//! which pkg/identity's Go tests make from the Go that builds Aide.

use crate::unicode_tables::{ALNUM, ASSIGNED, CLASSES, LOWER, PRINT};

/// Go's `unicode.Version`.
pub const VERSION: &str = crate::unicode_tables::UNICODE_VERSION;

/// The canonical names `\p{…}` takes, sorted.
pub const CLASS_NAMES: &[&str] = crate::unicode_tables::CLASS_NAMES;

fn class(c: char) -> u8 {
    let i = CLASSES.partition_point(|&(start, _)| start <= c as u32);
    CLASSES[i - 1].1
}

/// `unicode.IsLetter(r) || unicode.IsDigit(r)`.
pub fn is_alnum(c: char) -> bool {
    class(c) & ALNUM != 0
}

/// `strconv.IsPrint`.
pub fn is_print(c: char) -> bool {
    class(c) & PRINT != 0
}

/// Assigned in Go's Unicode (not Cn).
pub fn is_assigned(c: char) -> bool {
    class(c) & ASSIGNED != 0
}

/// `unicode.ToLower`: the simple lower case.
pub fn to_lower(c: char) -> char {
    match LOWER.binary_search_by_key(&(c as u32), |&(r, _)| r) {
        Ok(i) => char::from_u32(LOWER[i].1).unwrap_or(c),
        Err(_) => c,
    }
}

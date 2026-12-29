//! Versions compared as golang.org/x/mod/semver does, which decides what a
//! newer release is: a version that is none comes before every one that is,
//! and what follows a `+` does not count.

use std::cmp::Ordering;

struct Parsed<'a> {
    numbers: [&'a str; 3],
    prerelease: &'a str,
}

/// `IsValid("v" + v)`.
pub(crate) fn valid(v: &str) -> bool {
    parse(v).is_some()
}

/// `Compare("v" + a, "v" + b)`.
pub(crate) fn compare(a: &str, b: &str) -> Ordering {
    match (parse(a), parse(b)) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Less,
        (Some(_), None) => Ordering::Greater,
        (Some(a), Some(b)) => {
            for (x, y) in a.numbers.iter().zip(b.numbers) {
                match number(x, y) {
                    Ordering::Equal => {}
                    o => return o,
                }
            }
            prerelease(a.prerelease, b.prerelease)
        }
    }
}

/// Numbers of any length, without leading zeros.
fn number(a: &str, b: &str) -> Ordering {
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

fn prerelease(a: &str, b: &str) -> Ordering {
    match (a.is_empty(), b.is_empty()) {
        (true, true) => return Ordering::Equal,
        (true, false) => return Ordering::Greater,
        (false, true) => return Ordering::Less,
        _ => {}
    }
    let (mut xs, mut ys) = (a.split('.'), b.split('.'));
    loop {
        let (x, y) = match (xs.next(), ys.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) => (x, y),
        };
        let o = match (digits(x), digits(y)) {
            (true, true) => number(x, y),
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            (false, false) => x.cmp(y),
        };
        if o != Ordering::Equal {
            return o;
        }
    }
}

fn digits(s: &str) -> bool {
    s.bytes().all(|c| c.is_ascii_digit())
}

fn parse(v: &str) -> Option<Parsed<'_>> {
    let (major, mut rest) = int(v)?;
    let mut numbers = [major, "0", "0"];
    for n in &mut numbers[1..] {
        if rest.is_empty() {
            return Some(Parsed { numbers, prerelease: "" }); // v1, v1.2
        }
        (*n, rest) = int(rest.strip_prefix('.')?)?;
    }
    let mut pre = "";
    if let Some(r) = rest.strip_prefix('-') {
        let end = r.find('+').unwrap_or(r.len());
        (pre, rest) = r.split_at(end);
        if !pre.split('.').all(|i| ident(i) && !(digits(i) && i.len() > 1 && i.starts_with('0'))) {
            return None;
        }
    }
    if let Some(b) = rest.strip_prefix('+') {
        if !b.split('.').all(ident) {
            return None;
        }
        rest = "";
    }
    rest.is_empty().then_some(Parsed { numbers, prerelease: pre })
}

fn ident(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
}

fn int(v: &str) -> Option<(&str, &str)> {
    let end = v.bytes().position(|c| !c.is_ascii_digit()).unwrap_or(v.len());
    let (n, rest) = v.split_at(end);
    (!n.is_empty() && (n == "0" || !n.starts_with('0'))).then_some((n, rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// x/mod/semver's own table, in order; the lines with several are equal.
    #[test]
    fn as_go() {
        let bad = [
            "bad",
            "1-alpha.beta.gamma",
            "1-pre",
            "1+meta",
            "1-pre+meta",
            "1.2-pre",
            "1.2+meta",
            "1.2-pre+meta",
            "",
            "01.2.3",
            "1.02.3",
            "1.2.3.4",
            "1.2.3-",
            "1.2.3-01",
            "1.2.3+",
            "1.2.3-a..b",
            " 1.2.3",
            "v1.2.3",
        ];
        let good: &[&[&str]] = &[
            &["1.0.0-alpha"],
            &["1.0.0-alpha.1"],
            &["1.0.0-alpha.beta"],
            &["1.0.0-beta"],
            &["1.0.0-beta.2"],
            &["1.0.0-beta.11"],
            &["1.0.0-rc.1"],
            &["1", "1.0", "1.0.0"],
            &["1.2", "1.2.0"],
            &["1.2.3-456"],
            &["1.2.3-456.789"],
            &["1.2.3-456-789"],
            &["1.2.3-456a"],
            &["1.2.3-pre", "1.2.3-pre+meta"],
            &["1.2.3-pre.1"],
            &["1.2.3-zzz"],
            &["1.2.3", "1.2.3+meta", "1.2.3+meta-pre", "1.2.3+meta-pre.sha.256a"],
            &["1.10.0"],
            &["99999999999999999999.0.0"],
        ];
        for b in bad {
            assert!(!valid(b), "{b:?}");
            assert_eq!(compare(b, "0.0.0-0"), Ordering::Less, "{b:?}");
            assert_eq!(compare(b, "bad"), Ordering::Equal, "{b:?}");
        }
        for (i, xs) in good.iter().enumerate() {
            for (j, ys) in good.iter().enumerate() {
                for x in *xs {
                    assert!(valid(x), "{x:?}");
                    for y in *ys {
                        assert_eq!(compare(x, y), i.cmp(&j), "{x} against {y}");
                    }
                }
            }
        }
    }
}

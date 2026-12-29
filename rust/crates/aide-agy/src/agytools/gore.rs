//! Go's regular expressions in Rust's `regex`: both are RE2's leftmost-
//! first engines, but Go's `\w`, `\s`, `\d` and `\b` are ASCII where
//! Rust's are Unicode, and a `[` inside a class is a literal in Go and a
//! nested class in Rust. This rewrites a Go pattern so Rust reads it as
//! Go does.

use regex::Regex;

const WORD: &str = "0-9A-Za-z_";
const SPACE: &str = r"\t\n\f\r ";
const DIGIT: &str = "0-9";

fn perl(c: char) -> Option<(&'static str, bool)> {
    match c {
        'w' => Some((WORD, false)),
        'W' => Some((WORD, true)),
        's' => Some((SPACE, false)),
        'S' => Some((SPACE, true)),
        'd' => Some((DIGIT, false)),
        'D' => Some((DIGIT, true)),
        _ => None,
    }
}

/// The Rust spelling of Go pattern pat.
pub(crate) fn translate(pat: &str) -> String {
    let mut out = String::with_capacity(pat.len() + 16);
    let mut in_class = false;
    let mut class_start = false; // just after '[' or "[^"
    let mut it = pat.chars().peekable();
    while let Some(c) = it.next() {
        let at_start = std::mem::take(&mut class_start);
        match c {
            '\\' => {
                let Some(n) = it.next() else {
                    out.push('\\');
                    break;
                };
                match (perl(n), in_class) {
                    (Some((set, false)), false) => out.push_str(&format!("[{set}]")),
                    (Some((set, true)), false) => out.push_str(&format!("[^{set}]")),
                    (Some((set, false)), true) => out.push_str(set),
                    (Some((set, true)), true) => out.push_str(&format!("[^{set}]")),
                    (None, false) if n == 'b' || n == 'B' => out.push_str(&format!("(?-u:\\{n})")),
                    (None, _) => {
                        out.push('\\');
                        out.push(n);
                    }
                }
            }
            '[' if !in_class => {
                in_class = true;
                out.push('[');
                if it.peek() == Some(&'^') {
                    it.next();
                    out.push('^');
                }
                class_start = true;
            }
            '[' if it.peek() == Some(&':') => {
                // A POSIX class, [:alpha:]: the same in both.
                out.push('[');
                for d in it.by_ref() {
                    out.push(d);
                    if d == ']' {
                        break;
                    }
                }
            }
            '[' | '&' | '~' if in_class => {
                out.push('\\');
                out.push(c);
            }
            ']' if in_class && !at_start => {
                in_class = false;
                out.push(']');
            }
            c => out.push(c),
        }
    }
    out
}

/// `regexp.MustCompile` for the packages' own patterns.
pub(crate) fn must(pat: &str) -> Regex {
    Regex::new(&translate(pat)).unwrap_or_else(|e| panic!("regexp {pat}: {e}"))
}

/// `regexp.Compile` of a pattern given at run time.
pub(crate) fn compile(pat: &str) -> Result<Regex, String> {
    Regex::new(&translate(pat)).map_err(|e| format!("error parsing regexp: {}", one_line(&e.to_string())))
}

fn one_line(s: &str) -> String {
    s.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn perl_classes_are_ascii() {
        let w = must(r"^\w+$");
        assert!(w.is_match("abc_1") && !w.is_match("ä"));
        assert!(!must(r"^\s$").is_match("\u{a0}") && must(r"^\S$").is_match("\u{a0}"));
        assert!(!must(r"^\d$").is_match("٣"));
        assert!(must(r"[\w$]").is_match("$") && must(r"^[^\s]$").is_match("x"));
        assert!(must(r"\berr\b").is_match("x err y") && must(r"\berr\b").is_match("äerr"));
        assert!(!must(r"\berr\b").is_match("_err"));
        assert!(must(r"^[[]$").is_match("[") && must(r"^[]a]$").is_match("]"));
        assert!(must(r"^[a&&b]+$").is_match("a&b"));
        assert!(must(r"^[[:alpha:]]+$").is_match("abc"));
    }
}

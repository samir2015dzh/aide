//! Go's `regexp/syntax` parser with `regexp.Compile`'s flags (Perl), only so
//! far as it takes or refuses a pattern: the same patterns, and the same
//! errors word for word (`error parsing regexp: <code>: `<expr>``). An
//! information boundary's patterns are Go's RE2 syntax: the apps that read
//! them are Go, and a policy one side keeps the other must take.
//!
//! What it does not build: the tree beyond the repetitions in it (what
//! `repeatIsValid` walks), the character classes' runes, the flags. The
//! limits it leaves out (`expression too large`, `expression nests too
//! deeply`) are past what a pattern of at most 1000 bytes reaches; invalid
//! UTF-8 is not a &str.

use crate::unicode_tables::CLASS_NAMES;

const INVALID_CHAR_RANGE: &str = "invalid character class range";
const INVALID_ESCAPE: &str = "invalid escape sequence";
const INVALID_NAMED_CAPTURE: &str = "invalid named capture";
const INVALID_PERL_OP: &str = "invalid or unsupported Perl syntax";
const INVALID_REPEAT_OP: &str = "invalid nested repetition operator";
const INVALID_REPEAT_SIZE: &str = "invalid repeat count";
const MISSING_BRACKET: &str = "missing closing ]";
const MISSING_PAREN: &str = "missing closing )";
const MISSING_REPEAT_ARGUMENT: &str = "missing argument to repetition operator";
const TRAILING_BACKSLASH: &str = "trailing backslash at end of expression";
const UNEXPECTED_PAREN: &str = "unexpected )";

/// `syntax.Error`'s text.
fn err(code: &str, expr: &str) -> String {
    format!("error parsing regexp: {code}: `{expr}`")
}

/// What is left of `s` once `rest` (a suffix of it) is taken off.
fn upto<'a>(s: &'a str, rest: &str) -> &'a str {
    &s[..s.len() - rest.len()]
}

/// A regexp node, as far as `repeatIsValid` reads it: an `OpRepeat`'s
/// bounds, and what it holds.
struct Node {
    repeat: Option<(i32, i32)>,
    subs: Vec<Node>,
}

impl Node {
    fn leaf() -> Node {
        Node { repeat: None, subs: Vec::new() }
    }
}

/// The parse stack: expressions, and the pseudo-operators `(` and `|`.
enum Item {
    LeftParen,
    VerticalBar,
    Re(Node),
}

#[derive(PartialEq)]
enum RepeatOp {
    /// `*`, `+`, `?`.
    Simple,
    /// `{n,m}`.
    Counted,
}

/// `nextRune`: the first rune of s and the rest; for "" the replacement
/// character and "", as `utf8.DecodeRuneInString` gives.
fn next_rune(s: &str) -> (u32, &str) {
    match s.chars().next() {
        Some(c) => (c as u32, &s[c.len_utf8()..]),
        None => (0xFFFD, s),
    }
}

fn is_alnum(c: u32) -> bool {
    matches!(c, 0x30..=0x39 | 0x41..=0x5a | 0x61..=0x7a)
}

fn unhex(c: u32) -> i64 {
    match c {
        0x30..=0x39 => (c - 0x30) as i64,
        0x61..=0x66 => (c - 0x61 + 10) as i64,
        0x41..=0x46 => (c - 0x41 + 10) as i64,
        _ => -1,
    }
}

/// `repeatIsValid`: the repetition and those within it make at most n
/// copies of the innermost thing.
fn repeat_is_valid(re: &Node, mut n: i32) -> bool {
    if let Some((min, max)) = re.repeat {
        let mut m = max;
        if m == 0 {
            return true;
        }
        if m < 0 {
            m = min;
        }
        if m > n {
            return false;
        }
        if m > 0 {
            n /= m;
        }
    }
    re.subs.iter().all(|s| repeat_is_valid(s, n))
}

/// `canonicalName`: a leading uppercase letter, then lowercase, without
/// underscores, spaces and hyphens.
fn canonical_name(name: &str) -> String {
    let mut b = Vec::with_capacity(name.len());
    let mut first = true;
    for &c in name.as_bytes() {
        let c = match c {
            b'_' | b'-' | b' ' => continue,
            c if first => {
                first = false;
                c.to_ascii_uppercase()
            }
            c => c.to_ascii_lowercase(),
        };
        b.push(c);
    }
    String::from_utf8(b).expect("only ASCII bytes are changed")
}

const PERL_GROUPS: [&str; 6] = ["\\d", "\\D", "\\s", "\\S", "\\w", "\\W"];
const POSIX_GROUPS: [&str; 28] = [
    "[:alnum:]",
    "[:^alnum:]",
    "[:alpha:]",
    "[:^alpha:]",
    "[:ascii:]",
    "[:^ascii:]",
    "[:blank:]",
    "[:^blank:]",
    "[:cntrl:]",
    "[:^cntrl:]",
    "[:digit:]",
    "[:^digit:]",
    "[:graph:]",
    "[:^graph:]",
    "[:lower:]",
    "[:^lower:]",
    "[:print:]",
    "[:^print:]",
    "[:punct:]",
    "[:^punct:]",
    "[:space:]",
    "[:^space:]",
    "[:upper:]",
    "[:^upper:]",
    "[:word:]",
    "[:^word:]",
    "[:xdigit:]",
    "[:^xdigit:]",
];

struct Parser<'a> {
    stack: Vec<Item>,
    whole: &'a str,
}

type Res<T> = Result<T, String>;

impl<'a> Parser<'a> {
    fn push(&mut self, re: Node) {
        self.stack.push(Item::Re(re));
    }

    /// Where the expressions above the topmost pseudo-operator start.
    fn above_pseudo(&self) -> usize {
        let mut i = self.stack.len();
        while i > 0 && matches!(self.stack[i - 1], Item::Re(_)) {
            i -= 1;
        }
        i
    }

    fn collapse(&mut self, from: usize) -> Option<Node> {
        let mut subs: Vec<Node> = self
            .stack
            .drain(from..)
            .map(|it| match it {
                Item::Re(n) => n,
                _ => unreachable!("only expressions above the pseudo-operator"),
            })
            .collect();
        match subs.len() {
            0 => None,
            1 => subs.pop(),
            _ => Some(Node { repeat: None, subs }),
        }
    }

    /// `concat`.
    fn concat(&mut self) {
        let i = self.above_pseudo();
        let re = self.collapse(i).unwrap_or_else(Node::leaf); // empty: OpEmptyMatch
        self.push(re);
    }

    /// `alternate`.
    fn alternate(&mut self) {
        let i = self.above_pseudo();
        let re = self.collapse(i).unwrap_or_else(Node::leaf); // empty: OpNoMatch
        self.push(re);
    }

    /// `swapVerticalBar`: an expression above a `|` goes below it. (Go
    /// merges two character classes there instead; either way one `|` is
    /// left on top.)
    fn swap_vertical_bar(&mut self) -> bool {
        let n = self.stack.len();
        if n >= 2 && matches!(self.stack[n - 2], Item::VerticalBar) {
            self.stack.swap(n - 2, n - 1);
            return true;
        }
        false
    }

    fn parse_vertical_bar(&mut self) {
        self.concat();
        if !self.swap_vertical_bar() {
            self.stack.push(Item::VerticalBar);
        }
    }

    fn parse_right_paren(&mut self) -> Res<()> {
        self.concat();
        if self.swap_vertical_bar() {
            self.stack.pop();
        }
        self.alternate();
        if self.stack.len() < 2 {
            return Err(err(UNEXPECTED_PAREN, self.whole));
        }
        let re1 = self.stack.pop();
        let re2 = self.stack.pop();
        let (Some(Item::Re(re1)), Some(Item::LeftParen)) = (re1, re2) else {
            return Err(err(UNEXPECTED_PAREN, self.whole));
        };
        self.push(Node { repeat: None, subs: vec![re1] });
        Ok(())
    }

    /// `repeat`: the top of the stack repeated; what follows the operator.
    fn repeat(
        &mut self,
        op: RepeatOp,
        min: i32,
        max: i32,
        before: &'a str,
        mut after: &'a str,
        last_repeat: &'a str,
    ) -> Res<&'a str> {
        if let Some(rest) = after.strip_prefix('?') {
            after = rest;
        }
        if !last_repeat.is_empty() {
            // In Perl it is not allowed to stack repetition operators.
            return Err(err(INVALID_REPEAT_OP, upto(last_repeat, after)));
        }
        let sub = match self.stack.pop() {
            Some(Item::Re(n)) => n,
            other => {
                if let Some(o) = other {
                    self.stack.push(o);
                }
                return Err(err(MISSING_REPEAT_ARGUMENT, upto(before, after)));
            }
        };
        let re = Node { repeat: (op == RepeatOp::Counted).then_some((min, max)), subs: vec![sub] };
        let invalid = op == RepeatOp::Counted && (min >= 2 || max >= 2) && !repeat_is_valid(&re, 1000);
        self.push(re);
        if invalid {
            return Err(err(INVALID_REPEAT_SIZE, upto(before, after)));
        }
        Ok(after)
    }

    /// `parsePerlFlags`: `(?i)`, `(?:`, `(?i:`, `(?P<name>`, `(?<name>`.
    fn parse_perl_flags(&mut self, s: &'a str) -> Res<&'a str> {
        let b = s.as_bytes();
        let starts_with_p = b.len() > 4 && b[2] == b'P' && b[3] == b'<';
        let starts_with_name = b.len() > 3 && b[2] == b'<';
        if starts_with_p || starts_with_name {
            let expr_start = if starts_with_name { 3 } else { 4 };
            let Some(end) = s.find('>') else {
                return Err(err(INVALID_NAMED_CAPTURE, s));
            };
            let capture = &s[..end + 1];
            let name = &s[expr_start..end];
            if name.is_empty() || !name.chars().all(|c| c == '_' || is_alnum(c as u32)) {
                return Err(err(INVALID_NAMED_CAPTURE, capture));
            }
            self.stack.push(Item::LeftParen);
            return Ok(&s[end + 1..]);
        }
        let mut t = &s[2..];
        let mut negated = false;
        let mut saw_flag = false;
        while !t.is_empty() {
            let (c, rest) = next_rune(t);
            t = rest;
            match char::from_u32(c) {
                Some('i' | 'm' | 's' | 'U') => saw_flag = true,
                Some('-') => {
                    if negated {
                        break;
                    }
                    negated = true;
                    saw_flag = false;
                }
                Some(c @ (':' | ')')) => {
                    if negated && !saw_flag {
                        break;
                    }
                    if c == ':' {
                        self.stack.push(Item::LeftParen);
                    }
                    return Ok(t);
                }
                _ => break,
            }
        }
        Err(err(INVALID_PERL_OP, upto(s, t)))
    }

    /// `parseUnicodeClass`: `\pL`, `\p{Greek}`, `\P{^Han}`…; None for none.
    fn parse_unicode_class(&self, s: &'a str) -> Res<Option<&'a str>> {
        let b = s.as_bytes();
        if b.len() < 2 || b[0] != b'\\' || (b[1] != b'p' && b[1] != b'P') {
            return Ok(None);
        }
        let (c, t) = next_rune(&s[2..]);
        let (seq, mut name, rest) = if c != '{' as u32 {
            let seq = upto(s, t);
            (seq, &seq[2..], t)
        } else {
            let Some(end) = s.find('}') else {
                return Err(err(INVALID_CHAR_RANGE, s));
            };
            (&s[..end + 1], &s[3..end], &s[end + 1..])
        };
        if let Some(n) = name.strip_prefix('^') {
            name = n;
        }
        if CLASS_NAMES.binary_search(&canonical_name(name).as_str()).is_err() {
            return Err(err(INVALID_CHAR_RANGE, seq));
        }
        Ok(Some(rest))
    }

    /// `parsePerlClassEscape`: `\d` and the like.
    fn parse_perl_class_escape(s: &'a str) -> Option<&'a str> {
        let head = s.get(..2)?;
        PERL_GROUPS.contains(&head).then(|| &s[2..])
    }

    /// `parseNamedClass`: `[:alnum:]` and the like.
    fn parse_named_class(s: &'a str) -> Res<Option<&'a str>> {
        if !s.starts_with("[:") {
            return Ok(None);
        }
        let Some(i) = s[2..].find(":]") else { return Ok(None) };
        let i = i + 2;
        let name = &s[..i + 2];
        if !POSIX_GROUPS.contains(&name) {
            return Err(err(INVALID_CHAR_RANGE, name));
        }
        Ok(Some(&s[i + 2..]))
    }

    /// `parseEscape`: a single-character escape; its rune and the rest.
    fn parse_escape(s: &'a str) -> Res<(u32, &'a str)> {
        let t = &s[1..];
        if t.is_empty() {
            return Err(err(TRAILING_BACKSLASH, ""));
        }
        let (c, mut t) = next_rune(t);
        let invalid = |t: &str| Err(err(INVALID_ESCAPE, upto(s, t)));
        let octal = |t: &str| t.as_bytes().first().is_some_and(|b| (b'0'..=b'7').contains(b));
        match c {
            // Octal escapes; a single non-zero digit is a backreference, not
            // supported.
            0x30..=0x37 => {
                if c != 0x30 && !octal(t) {
                    return invalid(t);
                }
                let mut r = c - 0x30;
                for _ in 1..3 {
                    if !octal(t) {
                        break;
                    }
                    r = r * 8 + (t.as_bytes()[0] - b'0') as u32;
                    t = &t[1..];
                }
                Ok((r, t))
            }
            // Hexadecimal escapes.
            0x78 => {
                if t.is_empty() {
                    return invalid(t);
                }
                let (c, rest) = next_rune(t);
                t = rest;
                if c == '{' as u32 {
                    let mut nhex = 0;
                    let mut r: i64 = 0;
                    loop {
                        if t.is_empty() {
                            return invalid(t);
                        }
                        let (c, rest) = next_rune(t);
                        t = rest;
                        if c == '}' as u32 {
                            break;
                        }
                        let v = unhex(c);
                        if v < 0 {
                            return invalid(t);
                        }
                        r = r * 16 + v;
                        if r > 0x10FFFF {
                            return invalid(t);
                        }
                        nhex += 1;
                    }
                    if nhex == 0 {
                        return invalid(t);
                    }
                    return Ok((r as u32, t));
                }
                let x = unhex(c);
                let (c, rest) = next_rune(t);
                t = rest;
                let y = unhex(c);
                if x < 0 || y < 0 {
                    return invalid(t);
                }
                Ok(((x * 16 + y) as u32, t))
            }
            // C escapes (no \b: that is a word boundary).
            0x61 => Ok((7, t)),
            0x66 => Ok((12, t)),
            0x6e => Ok((10, t)),
            0x72 => Ok((13, t)),
            0x74 => Ok((9, t)),
            0x76 => Ok((11, t)),
            // Escaped non-word characters are always themselves.
            c if c < 0x80 && !is_alnum(c) => Ok((c, t)),
            _ => invalid(t),
        }
    }

    /// `parseClassChar`.
    fn parse_class_char(s: &'a str, whole_class: &str) -> Res<(u32, &'a str)> {
        if s.is_empty() {
            return Err(err(MISSING_BRACKET, whole_class));
        }
        if s.starts_with('\\') {
            return Self::parse_escape(s);
        }
        Ok(next_rune(s))
    }

    /// `parseClass`: `[…]`.
    fn parse_class(&mut self, s: &'a str) -> Res<&'a str> {
        let mut t = &s[1..];
        if let Some(rest) = t.strip_prefix('^') {
            t = rest;
        }
        let mut first = true;
        while t.is_empty() || !t.starts_with(']') || first {
            first = false;
            if t.len() > 2
                && t.starts_with("[:")
                && let Some(rest) = Self::parse_named_class(t)?
            {
                t = rest;
                continue;
            }
            if let Some(rest) = self.parse_unicode_class(t)? {
                t = rest;
                continue;
            }
            if let Some(rest) = Self::parse_perl_class_escape(t) {
                t = rest;
                continue;
            }
            let rng = t;
            let (lo, rest) = Self::parse_class_char(t, s)?;
            t = rest;
            let b = t.as_bytes();
            if b.len() >= 2 && b[0] == b'-' && b[1] != b']' {
                let (hi, rest) = Self::parse_class_char(&t[1..], s)?;
                t = rest;
                if hi < lo {
                    return Err(err(INVALID_CHAR_RANGE, upto(rng, t)));
                }
            }
        }
        self.push(Node::leaf());
        Ok(&t[1..])
    }

    /// `parseRepeat`: `{min}`, `{min,}`, `{min,max}`; None if s is not of
    /// that form; min -1 if a number is too big.
    fn parse_repeat(s: &str) -> Option<(i32, i32, &str)> {
        let s = s.strip_prefix('{')?;
        let (mut min, s) = parse_int(s)?;
        let max;
        let s = match s.as_bytes().first()? {
            b',' => {
                let s = &s[1..];
                if s.as_bytes().first()? == &b'}' {
                    max = -1;
                    s
                } else {
                    let (m, s) = parse_int(s)?;
                    max = m;
                    if max < 0 {
                        min = -1;
                    }
                    s
                }
            }
            _ => {
                max = min;
                s
            }
        };
        let rest = s.strip_prefix('}')?;
        Some((min, max, rest))
    }

    fn parse(&mut self) -> Res<()> {
        let mut t = self.whole;
        let mut last_repeat: &'a str = "";
        while !t.is_empty() {
            let mut repeat: &'a str = "";
            let b = t.as_bytes();
            match b[0] {
                b'(' => {
                    if b.len() >= 2 && b[1] == b'?' {
                        t = self.parse_perl_flags(t)?;
                    } else {
                        self.stack.push(Item::LeftParen);
                        t = &t[1..];
                    }
                }
                b'|' => {
                    self.parse_vertical_bar();
                    t = &t[1..];
                }
                b')' => {
                    self.parse_right_paren()?;
                    t = &t[1..];
                }
                b'^' | b'$' | b'.' => {
                    self.push(Node::leaf());
                    t = &t[1..];
                }
                b'[' => t = self.parse_class(t)?,
                b'*' | b'+' | b'?' => {
                    let before = t;
                    t = self.repeat(RepeatOp::Simple, 0, 0, before, &t[1..], last_repeat)?;
                    repeat = before;
                }
                b'{' => {
                    let before = t;
                    match Self::parse_repeat(t) {
                        // Not a repetition: { is a literal.
                        None => {
                            self.push(Node::leaf());
                            t = &t[1..];
                        }
                        Some((min, max, after)) => {
                            if !(0..=1000).contains(&min) || max > 1000 || (max >= 0 && min > max) {
                                return Err(err(INVALID_REPEAT_SIZE, upto(before, after)));
                            }
                            t = self.repeat(RepeatOp::Counted, min, max, before, after, last_repeat)?;
                            repeat = before;
                        }
                    }
                }
                b'\\' => t = self.parse_backslash(t)?,
                _ => {
                    t = next_rune(t).1;
                    self.push(Node::leaf());
                }
            }
            last_repeat = repeat;
        }
        self.concat();
        if self.swap_vertical_bar() {
            self.stack.pop();
        }
        self.alternate();
        if self.stack.len() != 1 {
            return Err(err(MISSING_PAREN, self.whole));
        }
        Ok(())
    }

    fn parse_backslash(&mut self, t: &'a str) -> Res<&'a str> {
        let b = t.as_bytes();
        if b.len() >= 2 {
            match b[1] {
                b'A' | b'b' | b'B' | b'z' => {
                    self.push(Node::leaf());
                    return Ok(&t[2..]);
                }
                // Any byte: not supported.
                b'C' => return Err(err(INVALID_ESCAPE, &t[..2])),
                // \Q … \E: the … is always literals.
                b'Q' => {
                    let (lit, rest) = t[2..].split_once("\\E").unwrap_or((&t[2..], ""));
                    for _ in lit.chars() {
                        self.push(Node::leaf());
                    }
                    return Ok(rest);
                }
                _ => {}
            }
        }
        if b.len() >= 2
            && (b[1] == b'p' || b[1] == b'P')
            && let Some(rest) = self.parse_unicode_class(t)?
        {
            self.push(Node::leaf());
            return Ok(rest);
        }
        if let Some(rest) = Self::parse_perl_class_escape(t) {
            self.push(Node::leaf());
            return Ok(rest);
        }
        let (_, rest) = Self::parse_escape(t)?;
        self.push(Node::leaf());
        Ok(rest)
    }
}

/// `parseInt`: a decimal integer without leading zeros; -1 if too big.
fn parse_int(s: &str) -> Option<(i32, &str)> {
    let b = s.as_bytes();
    if b.is_empty() || !b[0].is_ascii_digit() {
        return None;
    }
    if b.len() >= 2 && b[0] == b'0' && b[1].is_ascii_digit() {
        return None;
    }
    let digits = b.iter().take_while(|c| c.is_ascii_digit()).count();
    let mut n: i64 = 0;
    for &d in &b[..digits] {
        if n >= 100_000_000 {
            n = -1;
            break;
        }
        n = n * 10 + (d - b'0') as i64;
    }
    Some((n as i32, &s[digits..]))
}

/// What `regexp.Compile(pattern)` says of pattern: Ok, or its error's text.
pub fn check_go_regexp(pattern: &str) -> Result<(), String> {
    Parser { stack: Vec::new(), whole: pattern }.parse()
}

#[cfg(test)]
mod tests {
    use super::check_go_regexp;

    #[test]
    fn a_few() {
        assert_eq!(check_go_regexp("a(b|c)*d"), Ok(()));
        assert_eq!(check_go_regexp("a("), Err("error parsing regexp: missing closing ): `a(`".into()));
        assert_eq!(
            check_go_regexp("a{2}{3}"),
            Err("error parsing regexp: invalid nested repetition operator: `{2}{3}`".into())
        );
        assert_eq!(check_go_regexp(r"\p{Greek}\pL[[:alpha:]]"), Ok(()));
    }
}

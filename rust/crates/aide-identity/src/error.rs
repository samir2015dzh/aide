use std::fmt;

/// An error whose text is the Go code's, word for word: the relay hands it
/// to peers (an admission refused says why).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    msg: String,
    bad_signature: bool,
}

impl Error {
    pub(crate) fn new(msg: impl Into<String>) -> Self {
        Error { msg: msg.into(), bad_signature: false }
    }

    pub(crate) fn bad_signature(detail: Option<&str>) -> Self {
        let msg = match detail {
            Some(d) => format!("bad signature: {d}"),
            None => "bad signature".to_string(),
        };
        Error { msg, bad_signature: true }
    }

    /// `prefix: err`, as Go's `fmt.Errorf("prefix: %w", err)`.
    pub(crate) fn wrap(self, prefix: &str) -> Self {
        Error { msg: format!("{prefix}: {}", self.msg), bad_signature: self.bad_signature }
    }

    /// Whether it is (or wraps) a signature that does not verify.
    pub fn is_bad_signature(&self) -> bool {
        self.bad_signature
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.msg)
    }
}

impl std::error::Error for Error {}

impl From<buffa::DecodeError> for Error {
    fn from(e: buffa::DecodeError) -> Self {
        Error::new(format!("proto: {e}"))
    }
}

/// Go's `%q` of a string: quoted, with Go's escapes.
pub(crate) fn go_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x07' => out.push_str("\\a"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '\x0b' => out.push_str("\\v"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

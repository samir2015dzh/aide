//! A Go `error` from a provider: its text as Go words it, the failure it
//! carries when it knows why (`FailureError`), and a process's exit code
//! (`exec.ExitError`'s).

use std::fmt;

use crate::Failure;

#[derive(Clone, Debug, PartialEq)]
pub struct Error {
    text: String,
    failure: Option<Box<Failure>>,
    exit_code: Option<i64>,
    timed_out: bool,
}

impl Error {
    pub fn new(text: impl Into<String>) -> Error {
        Error { text: text.into(), failure: None, exit_code: None, timed_out: false }
    }

    /// `FailureError`: an error of a classified failure; its text is the
    /// failure's message.
    pub fn from_failure(f: Failure) -> Error {
        Error { text: f.message.clone(), failure: Some(Box::new(f)), exit_code: None, timed_out: false }
    }

    /// An exit error (`exec.ExitError`): its text, and the code.
    pub fn exit(text: impl Into<String>, code: i64) -> Error {
        Error { text: text.into(), failure: None, exit_code: Some(code), timed_out: false }
    }

    /// `context.DeadlineExceeded`, or an error caused by it.
    pub fn deadline() -> Error {
        Error { text: "context deadline exceeded".into(), failure: None, exit_code: None, timed_out: true }
    }

    /// `fmt.Errorf("<prefix>: %w", e)`: the failure and exit code it
    /// carries are kept.
    pub fn wrap(mut self, prefix: impl fmt::Display) -> Error {
        self.text = format!("{prefix}: {}", self.text);
        self
    }

    /// `fmt.Errorf("%w: <suffix>", e)`.
    pub fn with_suffix(mut self, suffix: impl fmt::Display) -> Error {
        self.text = format!("{}: {suffix}", self.text);
        self
    }

    /// `errors.As(err, &*FailureError)`.
    pub fn failure(&self) -> Option<&Failure> {
        self.failure.as_deref()
    }

    /// `ExitCode()` of the exec.ExitError it is or wraps.
    pub fn exit_code(&self) -> Option<i64> {
        self.exit_code
    }

    /// `errors.Is(err, context.DeadlineExceeded)`.
    pub fn is_deadline(&self) -> bool {
        self.timed_out
    }

    pub fn text(&self) -> &str {
        &self.text
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Error {
        Error::new(aide_proc::gosys::error_text(&e))
    }
}

impl From<String> for Error {
    fn from(s: String) -> Error {
        Error::new(s)
    }
}

impl From<&str> for Error {
    fn from(s: &str) -> Error {
        Error::new(s)
    }
}

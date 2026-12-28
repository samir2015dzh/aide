//! `internal/service`: aided as a per-user background service: a launchd
//! LaunchAgent on macOS, a systemd user unit on Linux, a Task Scheduler
//! logon task on Windows.
//!
//! The service's names: an installation from before the rename keeps its
//! service under the names it had (`aide_base::legacy`): `install` updates
//! that one rather than add a second, and the rest manage it.

pub mod text;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::*;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;

/// `newLabel`, `newUnit`, `newTask`.
pub const NEW_LABEL: &str = "com.aide.daemon";
pub const NEW_UNIT: &str = "aided.service";
pub const NEW_TASK: &str = "Aide";

/// `ErrNoSystemd`'s text: this system has no systemd user manager to run
/// the service (a container, WSL without systemd).
pub const NO_SYSTEMD: &str = "this system has no systemd for this user (a container, or WSL). Keep Aide running with\n  nohup aided run >/dev/null 2>&1 &\nor make `aided run` the container's command";

/// What kind of failure an `Error` is, for what Go asks with errors.Is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// `ErrNoSystemd`, or an error wrapping it.
    NoSystemd,
    /// `errors.ErrUnsupported`.
    Unsupported,
    Other,
}

/// A service operation's error, with Go's words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    pub kind: Kind,
    msg: String,
}

impl Error {
    pub(crate) fn new(msg: impl Into<String>) -> Error {
        Error { kind: Kind::Other, msg: msg.into() }
    }
    pub fn no_systemd() -> Error {
        Error { kind: Kind::NoSystemd, msg: NO_SYSTEMD.into() }
    }
    pub fn is_no_systemd(&self) -> bool {
        self.kind == Kind::NoSystemd
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.msg)
    }
}

impl std::error::Error for Error {}

/// Go's runtime.GOOS for this system.
#[cfg(unix)]
pub(crate) fn goos() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        os => os,
    }
}

//! Starting a coding agent's process (Go's `internal/spawn`). On macOS
//! aided starts them with posix_spawn(2): a fork from a large daemon gets
//! slower as the daemon grows, which caps how fast thousands of agents can
//! be started; and, since the kernel copies the parent's whole descriptor
//! table on every spawn, through a [`Helper`], a small process with almost
//! no descriptors that spawns on the daemon's behalf.
//!
//! [`start`], [`pipe`] and the helper work on every Unix (Linux spawns
//! with glibc's posix_spawn, a vfork-style clone), so that their tests run
//! where CI runs; [`SUPPORTED`] says where aided uses them, as Go's
//! `Supported` does: on macOS only. On Windows there is no spawn here (Go
//! has stubs that fail); [`WaitStatus`] and [`exit_err`] are everywhere.

use std::fmt;
use std::io;

#[cfg(unix)]
mod helper;
#[cfg(unix)]
mod posix;

#[cfg(unix)]
pub use helper::{Exited, Helper, serve};
#[cfg(unix)]
pub use posix::{pipe, start};

/// Whether aided starts its agents with [`start`] (or a [`Helper`]) on
/// this platform; elsewhere it uses the standard library's spawning.
pub const SUPPORTED: bool = cfg!(target_os = "macos");

/// OPEN_MAX on macOS: libc's file actions reject descriptors at or above
/// it.
pub const OPEN_MAX: i32 = 10240;

/// Why a spawn failed.
#[derive(Debug)]
pub enum Error {
    /// The spawn helper has exited (`ErrHelperGone`): spawn in-process
    /// instead. With what writing to it said, when that is how it showed.
    HelperGone(Option<String>),
    /// A child's descriptor is at or above OPEN_MAX (`ErrFDRange`): use
    /// the standard library's spawning.
    FdRange,
    /// No spawn on this platform.
    Unsupported,
    /// Anything else, worded as Go words it.
    Io(io::Error),
}

impl Error {
    pub fn is_helper_gone(&self) -> bool {
        matches!(self, Error::HelperGone(_))
    }
}

pub(crate) const HELPER_GONE: &str = "spawn helper exited";

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::HelperGone(None) => f.write_str(HELPER_GONE),
            Error::HelperGone(Some(why)) => write!(f, "spawn helper: {HELPER_GONE}: {why}"),
            Error::FdRange => f.write_str("spawn: descriptor above OPEN_MAX"),
            Error::Unsupported => f.write_str("spawn: unsupported platform"),
            Error::Io(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for Error {}

impl From<Error> for io::Error {
    fn from(e: Error) -> io::Error {
        match e {
            Error::Io(e) => e,
            Error::Unsupported => io::Error::new(io::ErrorKind::Unsupported, e.to_string()),
            e => io::Error::other(e.to_string()),
        }
    }
}

/// A child's wait status, as Go's `syscall.WaitStatus` holds it: on Unix
/// what wait(2) gave, on Windows the exit code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WaitStatus(pub u32);

/// An exit observed without a wait status (the child outlived its
/// helper).
pub const UNKNOWN_STATUS: WaitStatus = WaitStatus(0xffff_ffff);

#[cfg(unix)]
impl WaitStatus {
    const MASK: u32 = 0x7f;
    const STOPPED: u32 = 0x7f;

    pub fn exited(self) -> bool {
        self.0 & Self::MASK == 0
    }

    pub fn signaled(self) -> bool {
        let m = self.0 & Self::MASK;
        m != Self::STOPPED && m != 0
    }

    /// The exit status; -1 when the child did not exit.
    pub fn exit_status(self) -> i64 {
        if !self.exited() {
            return -1;
        }
        if cfg!(target_os = "linux") { i64::from((self.0 >> 8) & 0xff) } else { i64::from(self.0 >> 8) }
    }

    /// The signal that ended the child; -1 when none did.
    pub fn signal(self) -> i32 {
        if cfg!(target_os = "linux") {
            if !self.signaled() {
                return -1;
            }
            return (self.0 & Self::MASK) as i32;
        }
        let sig = self.0 & Self::MASK;
        if sig == Self::STOPPED || sig == 0 { -1 } else { sig as i32 }
    }
}

#[cfg(unix)]
impl From<std::process::ExitStatus> for WaitStatus {
    fn from(s: std::process::ExitStatus) -> WaitStatus {
        use std::os::unix::process::ExitStatusExt;
        WaitStatus(s.into_raw() as u32)
    }
}

#[cfg(windows)]
impl WaitStatus {
    pub fn exited(self) -> bool {
        true
    }

    pub fn signaled(self) -> bool {
        false
    }

    /// The exit code (Go's int of a uint32).
    pub fn exit_status(self) -> i64 {
        i64::from(self.0)
    }

    pub fn signal(self) -> i32 {
        -1
    }
}

#[cfg(windows)]
impl From<std::process::ExitStatus> for WaitStatus {
    fn from(s: std::process::ExitStatus) -> WaitStatus {
        WaitStatus(s.code().unwrap_or(-1) as u32)
    }
}

/// How a child ended, when that was no success; worded as os/exec words
/// it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExitError {
    /// Its exit was seen without a wait status.
    Unknown,
    /// A signal ended it.
    Signal(i32),
    /// It exited with this status.
    Status(i64),
}

impl ExitError {
    /// The exit status, as os/exec's `ExitCode` gives it; None for a
    /// signal or an unknown exit.
    pub fn exit_code(&self) -> Option<i64> {
        match self {
            ExitError::Status(n) => Some(*n),
            _ => None,
        }
    }
}

impl fmt::Display for ExitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExitError::Unknown => f.write_str("exit status unknown (spawn helper exited)"),
            ExitError::Signal(s) => write!(f, "signal: {}", crate::gosys::signal_text(*s)),
            ExitError::Status(n) => write!(f, "exit status {n}"),
        }
    }
}

impl std::error::Error for ExitError {}

/// Turns a wait status into Ok (success) or an error worded like
/// os/exec's (Go's `ExitErr`).
pub fn exit_err(ws: WaitStatus) -> Result<(), ExitError> {
    if ws == UNKNOWN_STATUS {
        return Err(ExitError::Unknown);
    }
    if ws.signaled() {
        return Err(ExitError::Signal(ws.signal()));
    }
    if ws.exited() && ws.exit_status() == 0 {
        return Ok(());
    }
    Err(ExitError::Status(ws.exit_status()))
}

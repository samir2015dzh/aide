//! What Go's `syscall` says of an errno (`Errno.Error`) and of a signal
//! (`Signal.String`), so that errors read as the Go daemon's do.

use std::io;

#[cfg(any(target_os = "linux", target_os = "macos"))]
use crate::gosys_tables::{ERRORS, SIGNALS};
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
const ERRORS: &[(i32, &str)] = &[];
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
const SIGNALS: &[(i32, &str)] = &[];

fn lookup(table: &'static [(i32, &'static str)], n: i32) -> Option<&'static str> {
    table.iter().find(|(k, _)| *k == n).map(|(_, v)| *v)
}

/// `syscall.Errno(n).Error()`: the table's text, else "errno n". On
/// Windows, what the system says (Go asks FormatMessage, as Rust does).
pub fn errno_text(n: i32) -> String {
    if cfg!(windows) {
        let s = io::Error::from_raw_os_error(n).to_string();
        return match s.rfind(" (os error ") {
            Some(i) => s[..i].to_string(),
            None => s,
        };
    }
    match lookup(ERRORS, n) {
        Some(s) => s.to_string(),
        None => format!("errno {n}"),
    }
}

/// `syscall.Signal(n).String()`: the table's name, else "signal n".
pub fn signal_text(n: i32) -> String {
    match lookup(SIGNALS, n) {
        Some(s) => s.to_string(),
        None => format!("signal {n}"),
    }
}

/// What the system said in e, as Go's `syscall.Errno` says it; e's own
/// text when it is no system error.
pub fn error_text(e: &io::Error) -> String {
    match e.raw_os_error() {
        Some(n) => errno_text(n),
        None => e.to_string(),
    }
}

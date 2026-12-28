//! How Aide's processes on one computer reach each other (Go:
//! internal/localipc, internal/peercred): endpoints only this user can open
//! (Unix sockets; on Windows, named pipes: docs/windows.md §4.2), and which
//! process is at the other end. The machine's control socket and its
//! endpoint for this user's agents, the owner app's local API and the CLI's
//! link are such endpoints; `tests/golocal.rs` serves and dials them against
//! Go's.

#[cfg(unix)]
pub mod peercred;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub use unix::{Conn, Listener, dial, listen, peer};
#[cfg(windows)]
pub use windows::{Conn, Listener, dial, listen, peer};

/// The local process at the other end of a connection, as far as the OS
/// tells: a hint for the person (which program asked), not proof of
/// anything. The zero value when it cannot tell.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Process {
    pub pid: i32,
    pub executable: String,
}

//! How aided starts programs, as Go's `internal/spawn`, `internal/shellenv`
//! and `pkg/rlimit` do it: `spawn` starts a coding agent's process with
//! posix_spawn(2), in-process or through a small helper process, and words
//! its exit as os/exec does; `shellenv` finds the PATH and environment a
//! new terminal of the user's would have (the login shell's on Unix, the
//! registry's PATH on Windows); `rlimit` raises the open-file limit.
//! `gosys` says what Go's `syscall` says of an errno or a signal.
//! `tests/answers.rs` checks them against what Go answered.

pub mod gosys;
pub mod rlimit;
pub mod shellenv;
pub mod spawn;
#[rustfmt::skip] // Go's tables, as Go has them
mod gosys_tables;

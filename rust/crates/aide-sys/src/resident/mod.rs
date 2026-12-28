//! `internal/resident`: what aided costs the computer it stays on while it
//! waits (docs/resident.md): Windows' power saving while nothing runs and
//! nobody looks, and new sessions held back while the system is short of
//! memory.
//!
//! Go's third part, a soft limit on its garbage-collected heap
//! (SetMemoryLimit, GOMEMLIMIT), has nothing to stand for in Rust, which
//! has no collector to pace.

mod memory;
mod power;
#[cfg_attr(windows, path = "sys_windows.rs")]
#[cfg_attr(not(windows), path = "sys_other.rs")]
mod sys;

pub use memory::{Memory, Pressure, memory_low};
pub use power::{Done, PowerSys, Saver, State, current, set_app, viewing, wake};
pub use sys::{save_always, set_group_pids};

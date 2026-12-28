//! `internal/memguard`: each coding agent aided starts, with every program
//! it runs, inside a memory limit of its own on Linux (工单 #249): one
//! agent that runs away is stopped alone, and the machine, aided and the
//! other sessions keep running. Each agent gets a cgroup v2 group under
//! aided's delegated one; the kernel stops the whole group at its limit,
//! and the agent's process ends with an error that says so (`STOPPED`),
//! which the session reports as FAILURE_KIND_MEMORY_LIMIT. docs/aided.md
//! "Memory guard" has the limits and why.
//!
//! Elsewhere, and where aided's cgroup is not delegated to it, there is no
//! guard: `new` returns None.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::{Group, Sys, new, setup, setup_with};

/// `Stopped`: starts the error an agent's process ends with when the guard
/// stopped it; the provider knows the failure by it.
pub const STOPPED: &str = "the memory guard stopped the agent";

/// `stopped`: the error, with the limit.
pub fn stopped(max: i64) -> String {
    format!(
        "{STOPPED}: it and the programs it ran went over {} MB, the limit for each agent on this machine",
        max >> 20
    )
}

/// One agent's cgroup: none off Linux.
#[cfg(not(target_os = "linux"))]
pub struct Group(());

#[cfg(not(target_os = "linux"))]
impl Group {
    pub fn add(&self, _pid: u32) -> Result<(), String> {
        Ok(())
    }
    pub fn end(&self) -> Result<(), String> {
        Ok(())
    }
}

/// `Setup` has nothing to set up off Linux: cgroups are Linux's.
#[cfg(not(target_os = "linux"))]
pub fn setup(_log: std::sync::Arc<dyn crate::log::Log>) {}

/// `New` is None off Linux: no guard.
#[cfg(not(target_os = "linux"))]
pub fn new() -> Option<Group> {
    None
}

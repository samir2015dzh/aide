//! aided as a per-user background service (a launchd
//! LaunchAgent, a systemd user unit, a Task Scheduler logon task), what it
//! costs the computer it stays on while it waits (memory pressure, Windows'
//! power saving), keeping that computer awake while agents work, and each
//! agent's memory limit on Linux (a cgroup v2 group of its own).
//! `tests/service_texts.rs` checks the service's texts.

pub mod awake;
pub mod log;
pub mod memguard;
pub mod resident;
pub mod service;

mod goexec;

#[cfg(test)]
pub(crate) mod testutil;

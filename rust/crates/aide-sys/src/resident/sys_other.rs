//! power_other.go and memory_other.go: power saving is Windows'; elsewhere
//! the saver only says it does nothing.

use super::Memory;

pub(super) const SUPPORTED: bool = false;

pub(super) fn throttle_self(_on: bool) -> Result<(), String> {
    Ok(())
}
pub(super) fn throttle(_pid: i32, _on: bool, _tree: bool) -> Result<(), String> {
    Ok(())
}
pub(super) fn priority() -> String {
    "normal".into()
}
/// `SetGroupPids`: nothing to throttle a tree of.
pub fn set_group_pids(_f: Box<dyn Fn(i32) -> Vec<i32> + Send + Sync>) {}
/// `SaveAlways`: nothing to save.
pub fn save_always() -> Result<(), String> {
    Ok(())
}
pub(super) fn trim_working_set(_pid: i32) -> Result<(u64, u64), String> {
    Ok((0, 0))
}
pub(super) fn descendants(_pid: i32) -> Vec<i32> {
    Vec::new()
}

/// `readMemory`: Linux's /proc/meminfo.
pub(super) fn read_memory() -> Option<Memory> {
    super::memory::read_meminfo("/proc/meminfo")
}

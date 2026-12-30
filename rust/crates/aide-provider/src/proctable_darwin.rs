//! MacOS's process table, from sysctl: this user's
//! processes (kern.proc.all, each a kinfo_proc) and a process's arguments
//! (kern.procargs2).

use crate::tree::ProcInfo;

/// Where kinfo_proc (sys/sysctl.h, 64-bit) keeps what is read of it, as
/// x/sys/unix lays it out: p_starttime's seconds and microseconds,
/// p_pid, e_ucred's cr_uid, e_ppid; and its size.
mod kinfo {
    pub const SIZE: usize = 648;
    pub const START_SEC: usize = 0;
    pub const START_USEC: usize = 8;
    pub const PID: usize = 40;
    pub const UID: usize = 296 + 120 + 4;
    pub const PPID: usize = 296 + 264;
}

/// `unix.SysctlRaw`: the value of the sysctl named by mib; None when it
/// cannot be read.
pub(crate) fn sysctl_raw(mib: &[libc::c_int]) -> Option<Vec<u8>> {
    for _ in 0..8 {
        let mut n: libc::size_t = 0;
        // SAFETY: a size query: no buffer is written.
        if unsafe {
            libc::sysctl(
                mib.as_ptr().cast_mut(),
                mib.len() as u32,
                std::ptr::null_mut(),
                &mut n,
                std::ptr::null_mut(),
                0,
            )
        } != 0
        {
            return None;
        }
        // Room for processes started meanwhile.
        let mut buf = vec![0u8; n + n / 8];
        let mut got = buf.len();
        // SAFETY: buf is got bytes long.
        if unsafe {
            libc::sysctl(
                mib.as_ptr().cast_mut(),
                mib.len() as u32,
                buf.as_mut_ptr().cast(),
                &mut got,
                std::ptr::null_mut(),
                0,
            )
        } != 0
        {
            if std::io::Error::last_os_error().raw_os_error() == Some(libc::ENOMEM) {
                continue; // grew past the room left
            }
            return None;
        }
        buf.truncate(got);
        return Some(buf);
    }
    None
}

fn i32_at(b: &[u8], at: usize) -> i32 {
    i32::from_ne_bytes(b[at..at + 4].try_into().expect("4 bytes"))
}

fn i64_at(b: &[u8], at: usize) -> i64 {
    i64::from_ne_bytes(b[at..at + 8].try_into().expect("8 bytes"))
}

/// `procArgs`: pid's arguments (empty when they cannot be read). The
/// kernel gives argc, the executable's path, padding, then the arguments.
pub(crate) fn proc_args(pid: i32) -> Vec<String> {
    let Some(b) = sysctl_raw(&[libc::CTL_KERN, libc::KERN_PROCARGS2, pid]) else { return Vec::new() };
    if b.len() < 4 {
        return Vec::new();
    }
    let argc = i32_at(&b, 0).max(0) as usize;
    let rest = &b[4..];
    let rest = rest.iter().position(|&c| c == 0).map_or(&[][..], |i| &rest[i + 1..]); // the executable's path
    let mut rest = &rest[rest.iter().position(|&c| c != 0).unwrap_or(rest.len())..];
    let mut args = Vec::new();
    while args.len() < argc && !rest.is_empty() {
        let (arg, next) = match rest.iter().position(|&c| c == 0) {
            Some(i) => (&rest[..i], &rest[i + 1..]),
            None => (rest, &[][..]),
        };
        args.push(String::from_utf8_lossy(arg).into_owned());
        rest = next;
    }
    args
}

/// `listProcs`: this user's processes.
pub(crate) fn list_procs() -> Vec<ProcInfo> {
    procs(&[libc::CTL_KERN, libc::KERN_PROC, libc::KERN_PROC_ALL])
}

/// pid, when it is a process of this user.
pub(crate) fn proc_info(pid: i32) -> Option<ProcInfo> {
    procs(&[libc::CTL_KERN, libc::KERN_PROC, libc::KERN_PROC_PID, pid]).pop()
}

fn procs(mib: &[libc::c_int]) -> Vec<ProcInfo> {
    let Some(b) = sysctl_raw(mib) else { return Vec::new() };
    // SAFETY: getuid(2) cannot fail.
    let uid = unsafe { libc::getuid() };
    b.as_chunks::<{ kinfo::SIZE }>()
        .0
        .iter()
        .filter(|k| i32_at(&k[..], kinfo::UID) as u32 == uid)
        .map(|k| ProcInfo {
            pid: i32_at(k, kinfo::PID),
            ppid: i32_at(k, kinfo::PPID),
            start: i64_at(k, kinfo::START_SEC) * 1_000_000 + i64::from(i32_at(k, kinfo::START_USEC)),
        })
        .collect()
}

/// `startTime`: when p started (its start is in microseconds).
pub(crate) fn start_time(p: &ProcInfo) -> Option<std::time::SystemTime> {
    let us = u64::try_from(p.start).ok()?;
    Some(std::time::UNIX_EPOCH + std::time::Duration::from_micros(us))
}

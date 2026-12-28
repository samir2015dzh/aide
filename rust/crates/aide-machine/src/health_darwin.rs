//! `health_darwin.go`: this user's processes on macOS, from sysctl
//! (kern.proc.uid), against the per-user limit (kern.maxprocperuid, or a
//! lower RLIMIT_NPROC), and the process that leaves the most of them
//! unreaped, named as the person sees its app.

use std::collections::HashMap;

use crate::health::ProcCount;

/// `szomb`: a process that ended and was not reaped (sys/proc.h).
const SZOMB: i8 = 5;

/// Where kinfo_proc (sys/sysctl.h, 64-bit) keeps what is read of it, as
/// x/sys/unix lays it out: p_stat, p_pid, p_comm, e_ppid; and its size.
mod kinfo {
    pub const SIZE: usize = 648;
    pub const STAT: usize = 36;
    pub const PID: usize = 40;
    pub const COMM: usize = 243;
    pub const COMM_LEN: usize = 17;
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
        let mut buf = vec![0u8; n + n / 8]; // room for processes started meanwhile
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
                continue;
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

/// `userProcesses` on macOS.
pub(crate) fn user_processes() -> std::io::Result<ProcCount> {
    // SAFETY: getuid(2) cannot fail.
    let uid = unsafe { libc::getuid() };
    let procs = sysctl_raw(&[libc::CTL_KERN, libc::KERN_PROC, libc::KERN_PROC_UID, uid as libc::c_int])
        .ok_or_else(std::io::Error::last_os_error)?;
    let procs: Vec<&[u8]> = procs.as_chunks::<{ kinfo::SIZE }>().0.iter().map(|k| &k[..]).collect();
    let mut pc = ProcCount { used: procs.len() as u64, ..Default::default() };
    if let Some(v) = sysctl_raw(&[libc::CTL_KERN, libc::KERN_MAXPROCPERUID])
        && v.len() >= 4
    {
        pc.limit = u64::from(u32::from_ne_bytes(v[..4].try_into().expect("4 bytes")));
    }
    let mut rl = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: getrlimit writes the struct it is given.
    if unsafe { libc::getrlimit(libc::RLIMIT_NPROC, &mut rl) } == 0
        && rl.rlim_cur > 0
        && (pc.limit == 0 || rl.rlim_cur < pc.limit)
    {
        pc.limit = rl.rlim_cur;
    }
    let mut names: HashMap<i32, String> = HashMap::new();
    let mut zombies: HashMap<i32, u32> = HashMap::new();
    for p in &procs {
        let comm = &p[kinfo::COMM..kinfo::COMM + kinfo::COMM_LEN];
        let comm = &comm[..comm.iter().position(|&c| c == 0).unwrap_or(comm.len())];
        names.insert(i32_at(p, kinfo::PID), String::from_utf8_lossy(comm).into_owned());
        if p[kinfo::STAT] as i8 == SZOMB {
            *zombies.entry(i32_at(p, kinfo::PPID)).or_default() += 1;
        }
    }
    let mut culprit = 0;
    for (ppid, c) in zombies {
        if c > pc.culprit_count {
            culprit = ppid;
            pc.culprit = names.get(&ppid).cloned().unwrap_or_default();
            pc.culprit_count = c;
        }
    }
    if pc.culprit_count > 0 {
        let name = crate::appname_darwin::app_name(culprit);
        if !name.is_empty() {
            pc.culprit = name;
        }
    }
    Ok(pc)
}

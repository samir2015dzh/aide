//! The open-file limit, raised (Go's `pkg/rlimit`): launchd starts agents
//! with a soft limit of 256, and every coding-agent session needs several
//! pipes.

/// Lifts the soft RLIMIT_NOFILE as far as the hard limit (and the kernel)
/// allow, and returns the resulting soft limit; 0 where it cannot be read.
#[cfg(unix)]
pub fn raise_nofile() -> u64 {
    let mut l = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: l is a valid rlimit for getrlimit to fill.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut l) } != 0 {
        return 0;
    }
    let (cur, max): (u64, u64) = (l.rlim_cur, l.rlim_max);
    for want in [max, 1 << 20, 245760, 65536, 10240] {
        if want <= cur || want > max {
            continue;
        }
        let n = libc::rlimit { rlim_cur: want, rlim_max: l.rlim_max };
        // SAFETY: n is a valid rlimit.
        if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &n) } == 0 {
            return want;
        }
    }
    cur
}

/// Does nothing: Windows has no open-file limit to raise. It returns 0.
#[cfg(not(unix))]
pub fn raise_nofile() -> u64 {
    0
}

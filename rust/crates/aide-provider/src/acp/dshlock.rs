//! `lock_linux.go` and `lock_other.go` (Go's dshnative): whether a DSH
//! process holds a session's write lock.

use std::path::Path;

/// `lockProbe`: on Linux that lock is a flock(2) on the session's
/// session.lock: the probe looks for it among the locks /proc/locks lists,
/// by the file's inode (only: on some filesystems /proc/locks names another
/// device than stat does), and never opens the file. Elsewhere it can't
/// tell (macOS has no /proc/locks, and trying to take the lock could make
/// DSH fail to open the session).
/// A probe: whether a lock file is held, and whether that can be told.
pub(crate) type Probe = Box<dyn Fn(&Path) -> (bool, bool)>;

#[cfg(target_os = "linux")]
pub(crate) fn lock_probe() -> Probe {
    use std::collections::HashSet;
    use std::os::unix::fs::MetadataExt;
    let Ok(b) = std::fs::read_to_string("/proc/locks") else {
        return Box::new(|_| (false, false));
    };
    let mut inodes = HashSet::new();
    for line in b.split('\n') {
        // "1: FLOCK  ADVISORY  WRITE 4242 fd:01:1234567 0 EOF"; a waiter's
        // line has "->" after the number, and holds nothing.
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 6 || f[1] != "FLOCK" {
            continue;
        }
        if let Some(i) = f[5].rfind(':')
            && let Ok(ino) = f[5][i + 1..].parse::<u64>()
        {
            inodes.insert(ino);
        }
    }
    Box::new(move |dir: &Path| match std::fs::metadata(super::dshnative::lock_path(dir)) {
        Ok(m) => (inodes.contains(&m.ino()), true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (false, true), // never opened for writing
        Err(_) => (false, false),
    })
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn lock_probe() -> Probe {
    Box::new(|_| (false, false))
}

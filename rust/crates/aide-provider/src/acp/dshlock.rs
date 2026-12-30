//! `lock_linux.go`, `lock_windows.go` and `lock_other.go` (Go's dshnative):
//! whether a DSH process holds a session's write lock.

use std::path::Path;

/// A probe: whether a lock file is held, and whether that can be told.
pub(crate) type Probe = Box<dyn Fn(&Path) -> (bool, bool)>;

/// `lockProbe`: on Linux that lock is a flock(2) on the session's
/// session.lock: the probe looks for it among the locks /proc/locks lists,
/// by the file's inode (only: on some filesystems /proc/locks names another
/// device than stat does), and never opens the file.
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

/// `lockProbe`: on Windows that lock is a named semaphore,
/// Local\dsh-session-lock-<sha256 of the lock path in lower case>, that
/// exists only while a process holds a handle to it: the probe asks whether
/// it exists and closes what it opened at once, without waiting on it, so
/// its count never changes. Local\ names are per logon session: aided sees
/// the semaphores of DSH processes in its own.
#[cfg(windows)]
pub(crate) fn lock_probe() -> Probe {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, GetLastError};
    use windows_sys::Win32::System::Threading::{OpenSemaphoreW, SYNCHRONIZATION_SYNCHRONIZE};
    Box::new(|dir: &Path| {
        let Ok(path) = std::path::absolute(super::dshnative::lock_path(dir)) else { return (false, false) };
        let name: Vec<u16> = semaphore(&path.to_string_lossy()).encode_utf16().chain([0]).collect();
        // SAFETY: name ends in NUL, and the handle is closed once.
        unsafe {
            let h = OpenSemaphoreW(SYNCHRONIZATION_SYNCHRONIZE, 0, name.as_ptr());
            if !h.is_null() {
                CloseHandle(h);
                return (true, true);
            }
            match GetLastError() {
                ERROR_FILE_NOT_FOUND => (false, true),
                ERROR_ACCESS_DENIED => (true, true), // it exists
                _ => (false, false),
            }
        }
    })
}

/// DSH's name for the lock at path.
#[cfg(windows)]
fn semaphore(path: &str) -> String {
    use sha2::{Digest, Sha256};
    let sum = Sha256::digest(path.to_lowercase());
    let hex: String = sum.iter().map(|b| format!("{b:02x}")).collect();
    format!(r"Local\dsh-session-lock-{hex}")
}

/// `lockProbe`: elsewhere it can't be told: macOS has no /proc/locks, and
/// trying to take the lock could make DSH fail to open the session.
#[cfg(not(any(target_os = "linux", windows)))]
pub(crate) fn lock_probe() -> Probe {
    Box::new(|_| (false, false))
}

#[cfg(all(test, windows))]
mod tests {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{CreateSemaphoreW, WaitForSingleObject};

    /// TestLockProbeWindows: a session is held while its semaphore exists,
    /// and the probe leaves the semaphore's count as it is.
    #[test]
    fn lock_probe_windows() {
        let dir = tempfile::tempdir().unwrap();
        let (held, free) = (dir.path().join("Held"), dir.path().join("free"));
        let lock = super::super::dshnative::lock_path(&held);
        let name: Vec<u16> = super::semaphore(&lock.to_string_lossy()).encode_utf16().chain([0]).collect();
        // SAFETY: name ends in NUL, and the handle is closed once.
        unsafe {
            let h = CreateSemaphoreW(std::ptr::null(), 1, 1, name.as_ptr());
            assert!(!h.is_null());
            assert_eq!(WaitForSingleObject(h, 0), WAIT_OBJECT_0);
            let probe = super::lock_probe();
            assert_eq!((probe(&held), probe(&free)), ((true, true), (false, true)));
            assert_eq!(WaitForSingleObject(h, 0), WAIT_TIMEOUT, "the semaphore's count changed");
            CloseHandle(h);
            assert_eq!(probe(&held), (false, true));
        }
    }
}

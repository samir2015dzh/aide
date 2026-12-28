//! `internal/flock`: an exclusive, process-lifetime lock on a data
//! directory, so two daemons never share one; and a lock on a file that
//! waits for its holder. flock(2) on Unix, LockFileEx on Windows, as Go's.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

/// A lock held until `release`, or until it is dropped.
#[derive(Debug)]
pub struct Lock {
    f: Option<File>,
}

fn make_dir(dir: &Path) -> io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(dir)
}

fn open(path: &Path) -> io::Result<File> {
    let mut o = OpenOptions::new();
    o.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(path)
}

/// `Acquire`: locks dir/lock without blocking, and writes this process's
/// id in it.
pub fn acquire(dir: impl AsRef<Path>) -> io::Result<Lock> {
    let dir = dir.as_ref();
    make_dir(dir)?;
    let mut f = open(&dir.join("lock"))?;
    if !sys::try_lock(&f) {
        return Err(io::Error::other(format!("another aided is already using {}", dir.display())));
    }
    // As Go, what fails here leaves the lock held.
    let _ = f.set_len(0);
    let _ = writeln!(f, "{}", std::process::id());
    Ok(Lock { f: Some(f) })
}

/// `Wait`: locks the file at path, made if need be, waiting for whoever
/// holds it: for a read, change and write of a file beside it by processes
/// that may run at once (工单 #239 I-03).
pub fn wait(path: impl AsRef<Path>) -> io::Result<Lock> {
    let path = path.as_ref();
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        make_dir(dir)?;
    }
    let f = open(path)?;
    sys::lock(&f)?;
    Ok(Lock { f: Some(f) })
}

impl Lock {
    /// `Release`.
    pub fn release(mut self) {
        self.unlock();
    }

    fn unlock(&mut self) {
        if let Some(f) = self.f.take() {
            sys::unlock(&f);
        }
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        self.unlock();
    }
}

#[cfg(unix)]
mod sys {
    use std::fs::File;
    use std::io;
    use std::os::fd::AsRawFd;

    fn flock(f: &File, how: libc::c_int) -> io::Result<()> {
        loop {
            // SAFETY: the descriptor is f's, open while f is.
            if unsafe { libc::flock(f.as_raw_fd(), how) } == 0 {
                return Ok(());
            }
            let e = io::Error::last_os_error();
            // Go's syscall.Flock is retried on EINTR by the runtime too.
            if e.kind() != io::ErrorKind::Interrupted {
                return Err(e);
            }
        }
    }

    pub(super) fn try_lock(f: &File) -> bool {
        flock(f, libc::LOCK_EX | libc::LOCK_NB).is_ok()
    }

    pub(super) fn lock(f: &File) -> io::Result<()> {
        flock(f, libc::LOCK_EX)
    }

    pub(super) fn unlock(f: &File) {
        let _ = flock(f, libc::LOCK_UN);
    }
}

#[cfg(windows)]
mod sys {
    use std::fs::File;
    use std::io;
    use std::os::windows::io::AsRawHandle;
    use std::time::Duration;

    use windows_sys::Win32::Storage::FileSystem::{
        LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, LockFileEx, UnlockFileEx,
    };
    use windows_sys::Win32::System::IO::OVERLAPPED;

    fn lock_ex(f: &File, flags: u32) -> io::Result<()> {
        // SAFETY: the handle is f's, open while f is; the OVERLAPPED is
        // zeroed (offset 0) and outlives the call, which is synchronous.
        let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
        if unsafe { LockFileEx(f.as_raw_handle() as _, flags, 0, 1, 0, &mut ov) } != 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    /// A daemon that just stopped may hold it a moment longer: Windows
    /// releases a dead process's locks as it lets go of its handles.
    pub(super) fn try_lock(f: &File) -> bool {
        for tries in (0..=30).rev() {
            if lock_ex(f, LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY).is_ok() {
                return true;
            }
            if tries > 0 {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        false
    }

    pub(super) fn lock(f: &File) -> io::Result<()> {
        lock_ex(f, LOCKFILE_EXCLUSIVE_LOCK)
    }

    pub(super) fn unlock(f: &File) {
        // SAFETY: as in lock_ex.
        let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
        unsafe { UnlockFileEx(f.as_raw_handle() as _, 0, 1, 0, &mut ov) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    fn temp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("aide-base-flock-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    // One data directory, one daemon: a second lock fails until the first
    // is released.
    #[test]
    fn acquire_as_go() {
        let dir = temp("acquire");
        let l = acquire(&dir).unwrap();
        let e = acquire(&dir).expect_err("locked twice");
        assert_eq!(e.to_string(), format!("another aided is already using {}", dir.display()));
        l.release();
        // Read once released: on Windows a locked byte cannot be read, by
        // anyone (the lock is LockFileEx's, mandatory, as Go's).
        assert_eq!(std::fs::read_to_string(dir.join("lock")).unwrap(), format!("{}\n", std::process::id()));
        acquire(&dir).unwrap().release();
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Wait waits for the lock's holder (工单 #239 I-03).
    #[test]
    fn wait_as_go() {
        let dir = temp("wait");
        let path = dir.join("sub").join("x.lock");
        let l = wait(&path).unwrap();
        let (tx, rx) = mpsc::channel();
        let p = path.clone();
        std::thread::spawn(move || tx.send(wait(&p).unwrap()).unwrap());
        assert!(rx.recv_timeout(Duration::from_millis(100)).is_err(), "locked twice");
        l.release();
        rx.recv().unwrap().release();
        let _ = std::fs::remove_dir_all(&dir);
    }

    // A dropped lock is let go, as a process's at its end.
    #[test]
    fn drop_releases() {
        let dir = temp("drop");
        drop(acquire(&dir).unwrap());
        acquire(&dir).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}

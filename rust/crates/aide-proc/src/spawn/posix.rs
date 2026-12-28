//! posix_spawn(2) through libc, and the pipes a child's stdio uses.

use std::ffi::CString;
use std::io;
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};

use super::Error;
use crate::gosys::errno_text;

/// An errno as Go's `syscall.Errno` error.
fn errno_error(n: i32) -> io::Error {
    io::Error::new(io::Error::from_raw_os_error(n).kind(), errno_text(n))
}

/// `op: errno`, as Go's `fmt.Errorf("op: %w", err)` words it.
fn op_error(op: &str, n: i32) -> Error {
    Error::Io(io::Error::new(io::Error::from_raw_os_error(n).kind(), format!("{op}: {}", errno_text(n))))
}

fn set_cloexec(fd: RawFd) {
    // SAFETY: fcntl on a descriptor this process owns.
    unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
}

pub(crate) fn set_nonblock(fd: RawFd, on: bool) {
    // SAFETY: fcntl on a descriptor this process owns.
    unsafe {
        let fl = libc::fcntl(fd, libc::F_GETFL);
        if fl >= 0 {
            let fl = if on { fl | libc::O_NONBLOCK } else { fl & !libc::O_NONBLOCK };
            libc::fcntl(fd, libc::F_SETFL, fl);
        }
    }
}

/// A pipe for a child's stdio: the parent's end and the child's, both
/// close-on-exec, the parent's non-blocking (for a poller: a blocking read
/// would pin a thread per agent). On macOS the parent's end is moved at or
/// above OPEN_MAX when the rlimit allows, so that thousands of long-lived
/// children leave the low descriptors that file actions accept free.
pub fn pipe(parent_reads: bool) -> io::Result<(OwnedFd, OwnedFd)> {
    let mut p = [0 as RawFd; 2];
    #[cfg(any(target_os = "linux", target_os = "android"))]
    // SAFETY: p has room for the two descriptors.
    let r = unsafe { libc::pipe2(p.as_mut_ptr(), libc::O_CLOEXEC) };
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    // SAFETY: p has room for the two descriptors.
    let r = unsafe { libc::pipe(p.as_mut_ptr()) };
    if r != 0 {
        let e = io::Error::last_os_error();
        let n = e.raw_os_error().unwrap_or(0);
        return Err(io::Error::new(e.kind(), format!("pipe: {}", errno_text(n))));
    }
    if cfg!(not(any(target_os = "linux", target_os = "android"))) {
        set_cloexec(p[0]);
        set_cloexec(p[1]);
    }
    // The parent writes the child's stdin.
    let (pi, ci) = if parent_reads { (0, 1) } else { (1, 0) };
    #[allow(unused_mut)]
    let mut pfd = p[pi];
    #[cfg(target_os = "macos")]
    {
        // SAFETY: fcntl on a descriptor this process owns.
        let hi = unsafe { libc::fcntl(pfd, libc::F_DUPFD_CLOEXEC, super::OPEN_MAX) };
        if hi >= 0 {
            // SAFETY: pfd is ours, and hi takes its place.
            unsafe { libc::close(pfd) };
            pfd = hi;
        }
    }
    set_nonblock(pfd, true);
    // SAFETY: both descriptors were just made, and are owned once each.
    Ok(unsafe { (OwnedFd::from_raw_fd(pfd), OwnedFd::from_raw_fd(p[ci])) })
}

fn cstr(s: &str) -> Result<CString, Error> {
    CString::new(s).map_err(|_| Error::Io(errno_error(libc::EINVAL)))
}

fn cstrv(ss: &[String]) -> Result<Vec<CString>, Error> {
    ss.iter().map(|s| cstr(s)).collect()
}

struct FileActions(libc::posix_spawn_file_actions_t);

impl Drop for FileActions {
    fn drop(&mut self) {
        // SAFETY: initialized by posix_spawn_file_actions_init.
        unsafe { libc::posix_spawn_file_actions_destroy(&mut self.0) };
    }
}

struct Attr(libc::posix_spawnattr_t);

impl Drop for Attr {
    fn drop(&mut self) {
        // SAFETY: initialized by posix_spawnattr_init.
        unsafe { libc::posix_spawnattr_destroy(&mut self.0) };
    }
}

/// Spawns path with argv (argv[0] included) and env in a new process
/// group, in dir when it is not empty, with stdio set to the descriptors
/// given and every other descriptor closed; returns the child's pid. The
/// caller waits for it.
pub fn start(
    path: &str,
    argv: &[String],
    env: &[String],
    dir: &str,
    stdin: BorrowedFd<'_>,
    stdout: BorrowedFd<'_>,
    stderr: BorrowedFd<'_>,
) -> Result<i32, Error> {
    let cpath = cstr(path)?;
    let cargv = cstrv(argv)?;
    let cenv = cstrv(env)?;
    let fds = [stdin.as_raw_fd(), stdout.as_raw_fd(), stderr.as_raw_fd()];
    if cfg!(target_os = "macos") && fds.iter().any(|&fd| fd >= super::OPEN_MAX) {
        return Err(Error::FdRange);
    }
    let mut argvp: Vec<*mut libc::c_char> = cargv.iter().map(|s| s.as_ptr() as *mut _).collect();
    argvp.push(std::ptr::null_mut());
    let mut envp: Vec<*mut libc::c_char> = cenv.iter().map(|s| s.as_ptr() as *mut _).collect();
    envp.push(std::ptr::null_mut());

    // SAFETY: the file actions and attributes are initialized before use
    // and destroyed once (their guards); every pointer handed to libc
    // points at memory that lives until posix_spawn returns.
    unsafe {
        let mut fa = FileActions(std::mem::zeroed());
        let r = libc::posix_spawn_file_actions_init(&mut fa.0);
        if r != 0 {
            std::mem::forget(fa);
            return Err(op_error("file_actions_init", r));
        }
        for (i, &fd) in fds.iter().enumerate() {
            let r = libc::posix_spawn_file_actions_adddup2(&mut fa.0, fd, i as libc::c_int);
            if r != 0 {
                return Err(op_error("adddup2", r));
            }
        }
        if !dir.is_empty() {
            let cdir = cstr(dir)?;
            let r = libc::posix_spawn_file_actions_addchdir_np(&mut fa.0, cdir.as_ptr());
            if r != 0 {
                return Err(op_error("addchdir", r));
            }
        }
        // macOS closes what the file actions did not set up
        // (POSIX_SPAWN_CLOEXEC_DEFAULT); glibc is told to.
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        {
            let r = libc::posix_spawn_file_actions_addclosefrom_np(&mut fa.0, 3);
            if r != 0 {
                return Err(op_error("addclosefrom", r));
            }
        }
        let mut attr = Attr(std::mem::zeroed());
        let r = libc::posix_spawnattr_init(&mut attr.0);
        if r != 0 {
            std::mem::forget(attr);
            return Err(op_error("attr_init", r));
        }
        let mut all: libc::sigset_t = std::mem::zeroed();
        libc::sigfillset(&mut all);
        let mut none: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut none);
        libc::posix_spawnattr_setsigdefault(&mut attr.0, &all);
        libc::posix_spawnattr_setsigmask(&mut attr.0, &none);
        libc::posix_spawnattr_setpgroup(&mut attr.0, 0);
        #[allow(unused_mut)]
        let mut flags = libc::POSIX_SPAWN_SETPGROUP | libc::POSIX_SPAWN_SETSIGDEF | libc::POSIX_SPAWN_SETSIGMASK;
        #[cfg(target_os = "macos")]
        {
            flags |= libc::POSIX_SPAWN_CLOEXEC_DEFAULT;
        }
        let r = libc::posix_spawnattr_setflags(&mut attr.0, flags as libc::c_short);
        if r != 0 {
            return Err(op_error("setflags", r));
        }
        let mut pid: libc::pid_t = 0;
        let r = libc::posix_spawn(&mut pid, cpath.as_ptr(), &fa.0, &attr.0, argvp.as_ptr(), envp.as_ptr());
        if r != 0 {
            let e = io::Error::from_raw_os_error(r);
            return Err(Error::Io(io::Error::new(e.kind(), format!("posix_spawn {path}: {}", errno_text(r)))));
        }
        Ok(pid)
    }
}

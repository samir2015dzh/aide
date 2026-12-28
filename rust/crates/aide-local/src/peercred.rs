//! Who is at the other end of a Unix socket (Go: internal/peercred): its
//! user, to take only this user's connections, and its process, as a hint
//! for the person. Linux asks SO_PEERCRED; macOS LOCAL_PEERCRED and
//! LOCAL_PEERPID. Elsewhere nobody is known, so no connection is taken
//! (Go's peercred builds only for these two).

use std::io;
use std::os::fd::AsRawFd;

use crate::Process;

/// The user id of the process at the other end of c.
pub fn peer_uid(c: &impl AsRawFd) -> io::Result<u32> {
    imp::peer_uid(c.as_raw_fd())
}

/// The process at the other end of c, as far as the OS tells; the zero
/// value if it cannot.
pub fn peer_process(c: &impl AsRawFd) -> Process {
    match imp::peer_pid(c.as_raw_fd()) {
        Ok(pid) if pid > 0 => Process { pid, executable: imp::executable(pid) },
        _ => Process::default(),
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use std::io;
    use std::os::fd::RawFd;

    fn ucred(fd: RawFd) -> io::Result<libc::ucred> {
        let mut cred = libc::ucred { pid: 0, uid: 0, gid: 0 };
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        // SAFETY: cred is a ucred and len its size, as SO_PEERCRED fills.
        let r = unsafe { libc::getsockopt(fd, libc::SOL_SOCKET, libc::SO_PEERCRED, (&raw mut cred).cast(), &mut len) };
        if r != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(cred)
    }

    pub fn peer_uid(fd: RawFd) -> io::Result<u32> {
        Ok(ucred(fd)?.uid)
    }

    pub fn peer_pid(fd: RawFd) -> io::Result<i32> {
        Ok(ucred(fd)?.pid)
    }

    pub fn executable(pid: i32) -> String {
        std::fs::read_link(format!("/proc/{pid}/exe")).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::io;
    use std::os::fd::RawFd;

    pub fn peer_uid(fd: RawFd) -> io::Result<u32> {
        // SAFETY: xucred is plain data; zero is a valid value.
        let mut cred: libc::xucred = unsafe { std::mem::zeroed() };
        let mut len = std::mem::size_of::<libc::xucred>() as libc::socklen_t;
        // SAFETY: cred is an xucred and len its size, as LOCAL_PEERCRED fills.
        let r =
            unsafe { libc::getsockopt(fd, libc::SOL_LOCAL, libc::LOCAL_PEERCRED, (&raw mut cred).cast(), &mut len) };
        if r != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(cred.cr_uid)
    }

    pub fn peer_pid(fd: RawFd) -> io::Result<i32> {
        let mut pid: libc::c_int = 0;
        let mut len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
        // SAFETY: pid is an int and len its size, as LOCAL_PEERPID fills.
        let r = unsafe { libc::getsockopt(fd, libc::SOL_LOCAL, libc::LOCAL_PEERPID, (&raw mut pid).cast(), &mut len) };
        if r != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(pid)
    }

    /// The path the process was started from: kern.procargs2 begins with
    /// argc (int32) and then that path, NUL-terminated.
    pub fn executable(pid: i32) -> String {
        let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
        let mut size: libc::size_t = 0;
        // SAFETY: a size query: no buffer, size receives the length.
        let r = unsafe { libc::sysctl(mib.as_mut_ptr(), 3, std::ptr::null_mut(), &mut size, std::ptr::null_mut(), 0) };
        if r != 0 || size == 0 {
            return String::new();
        }
        let mut b = vec![0u8; size];
        // SAFETY: b holds size bytes, as size says.
        let r = unsafe { libc::sysctl(mib.as_mut_ptr(), 3, b.as_mut_ptr().cast(), &mut size, std::ptr::null_mut(), 0) };
        if r != 0 || size < 5 {
            return String::new();
        }
        let b = &b[4..size];
        let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
        String::from_utf8_lossy(&b[..end]).into_owned()
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod imp {
    use std::io;
    use std::os::fd::RawFd;

    pub fn peer_uid(_: RawFd) -> io::Result<u32> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "peer credentials are not known here"))
    }

    pub fn peer_pid(_: RawFd) -> io::Result<i32> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "peer credentials are not known here"))
    }

    pub fn executable(_: i32) -> String {
        String::new()
    }
}

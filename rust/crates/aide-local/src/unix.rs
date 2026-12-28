//! Endpoints on Unix: a socket only this user can open (Go:
//! localipc_unix.go).

use std::io;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use aide_base::gofile;

use crate::{Process, peercred};

/// A connection to or from an endpoint.
pub type Conn = tokio::net::UnixStream;

/// An endpoint being served. Its socket goes when it is dropped, as Go's
/// listener unlinks it on Close: "nobody listens there" is then the
/// socket's absence.
pub struct Listener {
    inner: tokio::net::UnixListener,
    path: PathBuf,
}

impl Listener {
    /// The next connection from this user; those of other users are
    /// dropped.
    pub async fn accept(&self) -> io::Result<Conn> {
        loop {
            let (c, _) = self.inner.accept().await?;
            match peercred::peer_uid(&c) {
                // SAFETY: getuid cannot fail.
                Ok(uid) if uid == unsafe { libc::getuid() } => return Ok(c),
                _ => drop(c),
            }
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// What a socket call failed with, as Go's net.OpError says it.
fn op_error(op: &str, syscall: &str, path: &Path, e: io::Error) -> io::Error {
    // A path too long for a socket address: Go's EINVAL, std's InvalidInput.
    let e = if e.kind() == io::ErrorKind::InvalidInput && e.raw_os_error().is_none() {
        io::Error::from_raw_os_error(libc::EINVAL)
    } else {
        e
    };
    io::Error::new(e.kind(), format!("{op} unix {}: {syscall}: {}", path.to_string_lossy(), gofile::errno_text(&e)))
}

/// `os.TempDir`, cleaned.
fn temp_dir() -> String {
    match std::env::var("TMPDIR") {
        Ok(d) if !d.is_empty() => aide_base::gourl::clean_path(&d),
        _ => "/tmp".into(),
    }
}

/// Serves the socket at path: 0600, in a folder owned by this user (made
/// 0700 when missing, never a symlink or world-writable), replacing a stale
/// socket, and dropping connections from other users. Within a Tokio
/// runtime.
pub fn listen(path: impl AsRef<Path>) -> io::Result<Listener> {
    let path = path.as_ref();
    let dir = gofile::dir(path);
    gofile::mkdir_all(&dir, 0o700)?;
    let ds = dir.to_string_lossy();
    let fi = std::fs::symlink_metadata(&dir).map_err(|e| gofile::path_error("lstat", &dir, e))?;
    if fi.file_type().is_symlink() || !fi.is_dir() {
        return Err(io::Error::other(format!("socket directory {ds} is not a real directory")));
    }
    // SAFETY: getuid cannot fail.
    let uid = unsafe { libc::getuid() };
    if fi.uid() != uid {
        return Err(io::Error::other(format!("socket directory {ds} is not owned by uid {uid}")));
    }
    let perm = fi.mode() & 0o777;
    if perm & 0o002 != 0 {
        return Err(io::Error::other(format!("socket directory {ds} is world-writable")));
    }
    let parent = gofile::dir(&dir);
    if perm & 0o077 != 0 && (parent.to_string_lossy() == temp_dir() || parent == Path::new("/tmp")) {
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| gofile::path_error("chmod", &dir, e))?;
    }
    if let Ok(existing) = std::fs::symlink_metadata(path) {
        if !existing.file_type().is_socket() {
            return Err(io::Error::other(format!("refusing to remove non-socket {}", path.to_string_lossy())));
        }
        std::fs::remove_file(path).map_err(|e| gofile::path_error("remove", path, e))?;
    }
    let ln = std::os::unix::net::UnixListener::bind(path).map_err(|e| op_error("listen", "bind", path, e))?;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    // From here on the socket is the listener's, and goes with it.
    let ln = Listener { inner: into_tokio(ln, path)?, path: path.to_path_buf() };
    Ok(ln)
}

fn into_tokio(ln: std::os::unix::net::UnixListener, path: &Path) -> io::Result<tokio::net::UnixListener> {
    let r = ln.set_nonblocking(true).and_then(|()| tokio::net::UnixListener::from_std(ln));
    if r.is_err() {
        let _ = std::fs::remove_file(path);
    }
    r
}

/// Connects to the socket at path: one of ours, or another program's
/// (Claude Code's inbox).
pub async fn dial(path: impl AsRef<Path>) -> io::Result<Conn> {
    let path = path.as_ref();
    tokio::net::UnixStream::connect(path).await.map_err(|e| op_error("dial", "connect", path, e))
}

/// The process at the other end of c.
pub fn peer(c: &Conn) -> Process {
    peercred::peer_process(c)
}

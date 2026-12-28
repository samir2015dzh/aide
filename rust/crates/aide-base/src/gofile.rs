//! The file operations of Go's `os` that key files and local sockets use
//! (ReadFile, WriteFile, MkdirAll, Rename, filepath.Dir), with Go's errors:
//! `op path: what the system said`, as Go writes it (lower case on Unix:
//! Go's error strings are the C library's, so the first letter is all that
//! differs). The errors keep their kind (NotFound and the like).

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

/// What the system said, as Go's `syscall.Errno` says it.
pub fn errno_text(e: &io::Error) -> String {
    let s = e.to_string();
    let s = match (e.raw_os_error(), s.rfind(" (os error ")) {
        (Some(_), Some(i)) => s[..i].to_string(),
        _ => s,
    };
    if cfg!(unix) {
        let mut c = s.chars();
        match c.next() {
            Some(f) => f.to_lowercase().chain(c).collect(),
            None => s,
        }
    } else {
        s
    }
}

/// `os.PathError`.
pub fn path_error(op: &str, path: &Path, e: io::Error) -> io::Error {
    io::Error::new(e.kind(), format!("{op} {}: {}", path.to_string_lossy(), errno_text(&e)))
}

/// `os.ReadFile`.
pub fn read_file(path: &Path) -> io::Result<Vec<u8>> {
    let mut o = std::fs::OpenOptions::new();
    o.read(true);
    // Go opens with FILE_FLAG_BACKUP_SEMANTICS on Windows, so a directory
    // opens and its read fails ("Incorrect function."), not its open.
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        o.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS);
    }
    let mut f = o.open(path).map_err(|e| path_error("open", path, e))?;
    let mut data = Vec::new();
    f.read_to_end(&mut data).map_err(|e| path_error("read", path, e))?;
    Ok(data)
}

/// `os.WriteFile` with perm (applied, under the umask, when it makes the
/// file).
pub fn write_file(path: &Path, data: &[u8], perm: u32) -> io::Result<()> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(perm);
    }
    #[cfg(not(unix))]
    let _ = perm;
    let mut f = o.open(path).map_err(|e| path_error("open", path, e))?;
    f.write_all(data).map_err(|e| path_error("write", path, e))
}

fn is_sep(c: char) -> bool {
    c == '/' || cfg!(windows) && c == '\\'
}

/// `filepath.Dir`.
pub fn dir(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if cfg!(windows) {
        return match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
            _ => PathBuf::from("."),
        };
    }
    let i = s.rfind(is_sep).map_or(0, |i| i + 1);
    PathBuf::from(crate::gourl::clean_path(&s[..i]))
}

/// `os.MkdirAll`.
pub fn mkdir_all(path: &Path, perm: u32) -> io::Result<()> {
    if let Ok(m) = std::fs::metadata(path) {
        if m.is_dir() {
            return Ok(());
        }
        return Err(path_error("mkdir", path, not_a_directory()));
    }
    let s = path.to_string_lossy();
    let b: Vec<char> = s.chars().collect();
    let mut i = b.len() as isize - 1;
    while i >= 0 && is_sep(b[i as usize]) {
        i -= 1;
    }
    while i >= 0 && !is_sep(b[i as usize]) {
        i -= 1;
    }
    let i = i.max(0) as usize;
    let parent: String = b[..i].iter().collect();
    if !parent.is_empty() {
        mkdir_all(Path::new(&parent), perm)?;
    }
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut d = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        d.mode(perm);
    }
    #[cfg(not(unix))]
    let _ = perm;
    match d.create(path) {
        Ok(()) => Ok(()),
        Err(e) => match std::fs::symlink_metadata(path) {
            Ok(m) if m.is_dir() => Ok(()),
            _ => Err(path_error("mkdir", path, e)),
        },
    }
}

fn not_a_directory() -> io::Error {
    #[cfg(unix)]
    {
        io::Error::from_raw_os_error(libc_enotdir())
    }
    // Go's syscall.ENOTDIR on Windows is ERROR_PATH_NOT_FOUND ("The system
    // cannot find the path specified.").
    #[cfg(windows)]
    {
        io::Error::from_raw_os_error(windows_sys::Win32::Foundation::ERROR_PATH_NOT_FOUND as i32)
    }
    #[cfg(not(any(unix, windows)))]
    {
        io::Error::new(io::ErrorKind::NotADirectory, "not a directory")
    }
}

#[cfg(unix)]
const fn libc_enotdir() -> i32 {
    20 // ENOTDIR, the same on Linux, macOS and the BSDs
}

#[cfg(unix)]
const fn libc_eexist() -> i32 {
    17 // EEXIST, the same on Linux, macOS and the BSDs
}

/// `os.Rename` (Unix: a directory at new is not replaced by a file).
pub fn rename(old: &Path, new: &Path) -> io::Result<()> {
    let link = |e: io::Error| {
        io::Error::new(
            e.kind(),
            format!("rename {} {}: {}", old.to_string_lossy(), new.to_string_lossy(), errno_text(&e)),
        )
    };
    #[cfg(unix)]
    if let Ok(fi) = std::fs::symlink_metadata(new)
        && fi.is_dir()
    {
        use std::os::unix::fs::MetadataExt;
        match std::fs::symlink_metadata(old) {
            Err(e) => return Err(link(e)),
            Ok(ofi) => {
                if new == old || (fi.dev(), fi.ino()) != (ofi.dev(), ofi.ino()) {
                    return Err(link(io::Error::from_raw_os_error(libc_eexist())));
                }
            }
        }
    }
    std::fs::rename(old, new).map_err(link)
}

//! `resolve_windows.go`: reading a link while resolving a path on Windows:
//! symlinks, NTFS directory junctions and mount points, other reparse
//! points by the path Windows opens for them, and 8.3 short names
//! (PROGRA~1) by the name the disk has; canonical folders the same way.

use std::fs::Metadata;
use std::os::windows::fs::MetadataExt;

/// FILE_ATTRIBUTE_REPARSE_POINT.
const REPARSE_POINT: u32 = 0x400;

/// `stripWindowsDevicePrefix`: a path without its \??\ or \\?\ prefix,
/// UNC ones as \\host\share.
pub(crate) fn strip_device_prefix(p: &str) -> String {
    for unc in [r"\??\UNC\", r"\\?\UNC\"] {
        if let Some(rest) = p.strip_prefix(unc) {
            return format!(r"\\{rest}");
        }
    }
    let p = p.strip_prefix(r"\??\").unwrap_or(p);
    p.strip_prefix(r"\\?\").unwrap_or(p).to_string()
}

/// `realPathWindows`: the path Windows opens for path (std's canonicalize
/// is GetFinalPathNameByHandle on a handle opened with
/// FILE_FLAG_BACKUP_SEMANTICS, as Go's is), without its device prefix.
fn real_path(path: &str) -> std::io::Result<String> {
    Ok(strip_device_prefix(&std::fs::canonicalize(path)?.to_string_lossy()))
}

fn eq_fold(a: &str, b: &str) -> bool {
    a.chars().flat_map(char::to_lowercase).eq(b.chars().flat_map(char::to_lowercase))
}

/// The real path when it is another than path's own.
fn other_real(path: &str) -> Option<String> {
    let real = real_path(path).ok()?;
    let clean = aide_base::paths::clean;
    (!eq_fold(&clean(&real), &clean(path))).then_some(real)
}

/// `readLinkOrReparse`: where the link at path points (is_link), or that
/// it is none; ok false when it could not be read. A symlink or junction
/// is read as one; another reparse point is what Windows opens for it,
/// failing closed when even that fails.
pub(crate) fn read_link(path: &str, fi: &Metadata) -> (String, bool, bool) {
    if fi.file_attributes() & REPARSE_POINT != 0 {
        if let Ok(t) = std::fs::read_link(path) {
            return (strip_device_prefix(&t.to_string_lossy()), true, true);
        }
        if fi.file_type().is_symlink() {
            return (String::new(), true, false);
        }
        return match real_path(path) {
            Err(_) => (String::new(), true, false),
            Ok(_) => match other_real(path) {
                Some(real) => (real, true, true),
                None => (String::new(), false, true),
            },
        };
    }
    // 8.3 short names (PROGRA~1, GIT~1) as the disk names them.
    let base = path.rsplit(['\\', '/']).next().unwrap_or(path);
    if base.contains('~')
        && let Some(real) = other_real(path)
    {
        return (real, true, true);
    }
    (String::new(), false, true)
}

/// `canonicalExistingDir`.
pub(crate) fn canonical_existing_dir(p: &str) -> String {
    match real_path(p) {
        Ok(real) if !real.is_empty() => aide_base::paths::clean(&real),
        _ => aide_base::paths::clean(p),
    }
}

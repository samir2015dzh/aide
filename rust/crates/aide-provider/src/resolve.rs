//! `resolve_other.go`: reading a link while resolving a path (presets'
//! resolve_path). Windows' reparse points and canonical drive paths
//! (resolve_windows.go) are in resolve_windows.rs.

#[cfg(not(windows))]
use std::fs::Metadata;

/// `readLinkOrReparse`: where the link at path points (is_link), or that
/// it is none; ok false when it could not be read.
#[cfg(not(windows))]
pub(crate) fn read_link(path: &str, fi: &Metadata) -> (String, bool, bool) {
    if !fi.file_type().is_symlink() {
        return (String::new(), false, true);
    }
    match std::fs::read_link(path) {
        Ok(t) => (t.to_string_lossy().into_owned(), true, true),
        Err(_) => (String::new(), true, false),
    }
}

/// `canonicalExistingDir`.
#[cfg(not(windows))]
pub(crate) fn canonical_existing_dir(p: &str) -> String {
    aide_base::paths::clean(p)
}

#[cfg(windows)]
pub(crate) use crate::resolve_windows::{canonical_existing_dir, read_link};

//! `roots.go`: workspace roots (docs/machine-ops.md §5): the folders the
//! owner's devices may browse (ListFolders), make projects of (AddProject)
//! and agents may run commands in (machine exec --workdir). None set,
//! anywhere is: as before there were roots, so a machine nobody configured
//! behaves as it did. Projects added before the roots stay usable; `aided
//! roots` names those outside them. Sessions of GitHub repositories
//! (--repo) work in the machine's own data folder, which no root needs to
//! cover.

use std::path::{MAIN_SEPARATOR, Path};

use aide_identity::pb::SetWorkspaceRoots;
use connectrpc::{ConnectError, ErrorCode, ErrorDetail};

use crate::machine::Machine;
use crate::{Error, Result, cerr, go_text};

/// `kRoots`: the roots (identityv1.SetWorkspaceRoots), as real paths.
pub(crate) const K_ROOTS: &str = "workspace_roots";

/// `OutsideRootsReason`: the ErrorInfo reason of a refusal for a folder
/// outside the roots, by which clients tell it from a grant's.
pub const OUTSIDE_ROOTS_REASON: &str = "OUTSIDE_WORKSPACE_ROOTS";

const ERROR_INFO: &str = "google.rpc.ErrorInfo";

impl Machine {
    /// `WorkspaceRoots`: the machine's roots; none: anywhere.
    pub fn workspace_roots(&self) -> Vec<String> {
        let mut r = SetWorkspaceRoots::default();
        if let Err(e) = self.st.get_proto(K_ROOTS, &mut r) {
            self.warn("workspace roots unreadable; allowing no folder", &[("err", go_text(&e))]);
            return vec![String::new()]; // a root that holds nothing: refuse rather than open up
        }
        r.roots
    }

    /// `setWorkspaceRoots`: keeps roots, each as the real path of a folder,
    /// and says which projects are outside them.
    pub(crate) fn set_workspace_roots(&self, roots: &[String]) -> Result<String> {
        let mut real: Vec<String> = Vec::new();
        for r in roots {
            let p = real_dir(&expand_home(r.trim()))
                .map_err(|e| cerr(ErrorCode::InvalidArgument, format!("root {}: {e}", aide_base::goquote::quote(r))))?;
            if !real.contains(&p) {
                real.push(p);
            }
        }
        self.st.set_proto(K_ROOTS, &SetWorkspaceRoots { roots: real.clone(), ..Default::default() })?;
        if real.is_empty() {
            return Ok("workspace roots cleared: any folder, as before roots".into());
        }
        let mut msg = format!("workspace roots: {}", real.join(", "));
        let out = self.projects_outside_roots();
        if !out.is_empty() {
            msg += &format!(
                "; projects outside them stay usable: {} (aided project remove <name> to stop using one)",
                out.join(", ")
            );
        }
        Ok(msg)
    }

    /// `ProjectsOutsideRoots`: the projects outside the roots ("id
    /// (path)"), added before them: they stay usable.
    pub fn projects_outside_roots(&self) -> Vec<String> {
        let roots = self.workspace_roots();
        let projects = self.st.projects().unwrap_or_default();
        let clones = self.cfg.data_dir.join("repos").to_string_lossy().into_owned();
        projects
            .iter()
            .filter(|p| !(in_root(&clones, &p.path) || check_roots(&roots, &p.path).is_ok()))
            .map(|p| format!("{} ({})", p.id, p.path))
            .collect()
    }
}

/// `checkRoots`: refuses path unless it is in one of roots (none:
/// anywhere). path is a full, clean path, as the caller then uses it: what
/// it is in is told by its real path, links (and on Windows junctions)
/// followed, so neither ".." nor a link leads out.
pub(crate) fn check_roots(roots: &[String], path: &str) -> Result<()> {
    if roots.is_empty() {
        return Ok(());
    }
    if let Ok(real) = real_dir(path)
        && roots.iter().any(|r| !r.is_empty() && in_root(r, &real))
    {
        return Ok(());
    }
    let shown: Vec<&str> = roots.iter().filter(|r| !r.is_empty()).map(String::as_str).collect();
    Err(ConnectError::new(
        ErrorCode::PermissionDenied,
        format!("{path} is outside this machine's workspace roots ({})", shown.join(", ")),
    )
    .with_detail(error_info(OUTSIDE_ROOTS_REASON, "aide")))
}

/// A google.rpc.ErrorInfo detail: reason (field 1) and domain (field 2).
fn error_info(reason: &str, domain: &str) -> ErrorDetail {
    use base64::Engine as _;
    let mut b = Vec::new();
    for (field, s) in [(1u8, reason), (2u8, domain)] {
        b.push(field << 3 | 2);
        let mut n = s.len();
        while n >= 0x80 {
            b.push((n as u8) | 0x80);
            n >>= 7;
        }
        b.push(n as u8);
        b.extend_from_slice(s.as_bytes());
    }
    ErrorDetail {
        type_url: ERROR_INFO.into(),
        value: Some(base64::engine::general_purpose::STANDARD_NO_PAD.encode(b)),
        debug: None,
    }
}

/// `IsOutsideRoots`: tells a refusal of check_roots.
pub fn is_outside_roots(e: &Error) -> bool {
    use base64::Engine as _;
    e.details.iter().any(|d| {
        let name = d.type_url.rsplit('/').next().unwrap_or(&d.type_url);
        if name != ERROR_INFO {
            return false;
        }
        let Some(v) = d.value.as_deref() else { return false };
        let b = base64::engine::general_purpose::STANDARD_NO_PAD
            .decode(v)
            .or_else(|_| base64::engine::general_purpose::STANDARD.decode(v))
            .unwrap_or_default();
        error_info_reason(&b).as_deref() == Some(OUTSIDE_ROOTS_REASON)
    })
}

/// ErrorInfo.reason, field 1, from its wire bytes.
fn error_info_reason(b: &[u8]) -> Option<String> {
    let mut i = 0;
    let varint = |i: &mut usize| -> Option<u64> {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let c = *b.get(*i)?;
            *i += 1;
            v |= u64::from(c & 0x7f) << shift;
            if c & 0x80 == 0 {
                return Some(v);
            }
        }
        None
    };
    while i < b.len() {
        let key = varint(&mut i)?;
        match key & 7 {
            0 => {
                varint(&mut i)?;
            }
            2 => {
                let n = varint(&mut i)? as usize;
                let s = b.get(i..i + n)?;
                i += n;
                if key >> 3 == 1 {
                    return String::from_utf8(s.to_vec()).ok();
                }
            }
            1 => i += 8,
            5 => i += 4,
            _ => return None,
        }
    }
    None
}

/// `inRoot`: path is root or under it, both real paths. Windows compares
/// names as NTFS does, case aside (the drive letter too).
pub(crate) fn in_root(root: &str, path: &str) -> bool {
    let eq = |a: &str, b: &str| {
        if cfg!(windows) { a.eq_ignore_ascii_case(b) || a.to_lowercase() == b.to_lowercase() } else { a == b }
    };
    if eq(root, path) {
        return true;
    }
    let mut prefix = root.to_string();
    if !prefix.ends_with(MAIN_SEPARATOR) {
        prefix.push(MAIN_SEPARATOR);
    }
    path.len() > prefix.len() && path.is_char_boundary(prefix.len()) && eq(&path[..prefix.len()], &prefix)
}

/// `expandHome`: writes "~" and "~/…" (on Windows also "~\…") in full.
pub(crate) fn expand_home(p: &str) -> String {
    let Some(home) = home_dir() else { return p.to_string() };
    if p == "~" || p.starts_with("~/") || p.starts_with(&format!("~{MAIN_SEPARATOR}")) {
        return go_join(&home, &p[1..]);
    }
    p.to_string()
}

/// `os.UserHomeDir`.
pub(crate) fn home_dir() -> Option<String> {
    let v = if cfg!(windows) { std::env::var("USERPROFILE") } else { std::env::var("HOME") };
    v.ok().filter(|h| !h.is_empty())
}

/// `filepath.Join(a, b)`: joined, then cleaned.
pub(crate) fn go_join(a: &str, b: &str) -> String {
    aide_base::paths::join(&[a, b])
}

/// `realDir`: the real path of the folder at path, a full path.
pub(crate) fn real_dir(path: &str) -> std::result::Result<String, String> {
    if !Path::new(path).is_absolute() {
        return Err(format!("{} is not a full path (or ~/…)", aide_base::goquote::quote(path)));
    }
    let real = real_path(&aide_base::paths::clean(path)).map_err(|e| e.to_string())?;
    match std::fs::metadata(&real) {
        Ok(m) if m.is_dir() => Ok(real),
        _ => Err(format!("{path} is not a folder")),
    }
}

/// `realPath`: path with every link in it followed (`filepath.EvalSymlinks`).
#[cfg(not(windows))]
fn real_path(path: &str) -> std::io::Result<String> {
    std::fs::canonicalize(path)
        .map(|p| p.to_string_lossy().into_owned())
        .map_err(|e| std::io::Error::new(e.kind(), format!("lstat {path}: {}", aide_base::gofile::errno_text(&e))))
}

/// `realPath`: the path Windows opens for path: links and junctions
/// followed, short names long, each name as the disk has it.
#[cfg(windows)]
fn real_path(path: &str) -> std::io::Result<String> {
    // std's canonicalize is GetFinalPathNameByHandle on a handle opened
    // with FILE_FLAG_BACKUP_SEMANTICS, as Go's realPath does.
    let real = std::fs::canonicalize(path)?.to_string_lossy().into_owned();
    if let Some(rest) = real.strip_prefix(r"\\?\UNC\") {
        return Ok(format!(r"\\{rest}"));
    }
    Ok(real.strip_prefix(r"\\?\").map(str::to_string).unwrap_or(real))
}

#[cfg(test)]
mod tests;

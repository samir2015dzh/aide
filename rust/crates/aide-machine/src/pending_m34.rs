//! Stand-ins for what M3.4 (workspace) ports of `workspace.go`: checking a
//! project's folder (`ValidateDir`, `ValidateRepo`), with git run plainly
//! (M3.4 brings Go's git helper: its environment, semaphore and timeouts).

use std::path::{Path, PathBuf};

/// `filepath.Abs` then `filepath.EvalSymlinks`.
fn abs_real(path: &str) -> Result<PathBuf, String> {
    let p = Path::new(path);
    let abs =
        if p.is_absolute() { p.to_path_buf() } else { std::env::current_dir().map_err(|e| e.to_string())?.join(p) };
    std::fs::canonicalize(&abs)
        .map_err(|e| format!("path does not exist: lstat {}: {}", abs.display(), aide_base::gofile::errno_text(&e)))
}

/// `ValidateDir`: the real path of the folder at path.
pub(crate) fn validate_dir(path: &str) -> Result<String, String> {
    let abs = abs_real(path)?;
    if !abs.is_dir() {
        return Err(format!("{path} is not a directory"));
    }
    Ok(abs.to_string_lossy().into_owned())
}

/// `ValidateRepo`: path is the top level of a git repository.
pub(crate) fn validate_repo(path: &str) -> Result<String, String> {
    let abs = abs_real(path)?;
    let out = std::process::Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .current_dir(&abs)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output();
    let top = match out {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).trim().to_string(),
        _ => return Err(format!("{path} is not a git repository")),
    };
    let top = std::fs::canonicalize(&top).map(|t| t.to_string_lossy().into_owned()).unwrap_or(top);
    let abs = abs.to_string_lossy().into_owned();
    if top != abs {
        return Err(format!("{path} is inside repository {top}; register the repository root"));
    }
    Ok(abs)
}

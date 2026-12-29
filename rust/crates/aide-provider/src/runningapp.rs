//! `runningapp.go` and `runningapp_unix.go`: whether a coding agent's
//! desktop app runs now. Windows' (runningapp_windows.go) is in
//! runningapp_windows.rs.

#[cfg(not(windows))]
use std::time::SystemTime;

/// `isAppItself`: args (a process's, its program first) are the desktop
/// app (Electron) named one of names, its file name without .exe, running
/// as itself: not one of its helper processes (--type=…), nor its program
/// run as Node on a script, as Aide runs the CLI an app carries.
pub(crate) fn is_app_itself(args: &[String], names: &[&str]) -> bool {
    let Some(first) = args.first() else { return false };
    let mut base = base_name(first);
    if let Some(e) = ext(base)
        && e.eq_ignore_ascii_case(".exe")
    {
        base = &base[..base.len() - e.len()];
    }
    if !names.iter().any(|n| eq_fold(n, base)) {
        return false;
    }
    !args[1..].iter().any(|a| a.starts_with("--type=") || matches!(ext(base_name(a)), Some(".js" | ".mjs" | ".cjs")))
}

fn base_name(p: &str) -> &str {
    let sep: &[char] = if cfg!(windows) { &['/', '\\'] } else { &['/'] };
    let p = p.trim_end_matches(sep);
    p.rsplit(sep).next().unwrap_or(p)
}

/// filepath.Ext: from the last dot of the last element.
fn ext(base: &str) -> Option<&str> {
    base.rfind('.').map(|i| &base[i..])
}

/// strings.EqualFold.
fn eq_fold(a: &str, b: &str) -> bool {
    a.chars().flat_map(char::to_lowercase).eq(b.chars().flat_map(char::to_lowercase))
}

/// `RunningApp`: when the desktop app named one of names (its program's
/// file name, without .exe) that runs now for this user started; None when
/// it doesn't run. known is false where that can't be told: only a Mac's
/// and Windows' apps go by a name known for sure, so elsewhere one not
/// found may run under another.
#[cfg(not(windows))]
pub fn running_app(names: &[&str]) -> (Option<SystemTime>, bool) {
    let mut started: Option<SystemTime> = None;
    for p in crate::tree::list_procs() {
        if !is_app_itself(&crate::tree::proc_args(p.pid), names) {
            continue;
        }
        if let Some(at) = p.start_time()
            && started.is_none_or(|s| at < s)
        {
            started = Some(at);
        }
    }
    (started, started.is_some() || cfg!(target_os = "macos"))
}

#[cfg(windows)]
pub use crate::runningapp_windows::running_app;

#[cfg(test)]
mod tests;

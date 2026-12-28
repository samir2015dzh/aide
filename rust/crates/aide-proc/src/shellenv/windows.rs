//! The registry's PATH.

use std::io;
use std::time::Duration;

use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA};
use windows_sys::Win32::System::Environment::ExpandEnvironmentStringsW;
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_EXPAND_SZ, REG_SZ, RegCloseKey,
    RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    FindWindowW, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
};

use super::{LIST_SEP, split_list};
use aide_base::paths::{clean, join};

/// How long the PATH read from the registry is kept: a CLI installed after
/// aided started (its installer puts its folder on the user's PATH) is
/// found without restarting aided.
pub(super) const REFRESH_AFTER: Option<Duration> = Some(Duration::from_secs(30));

/// What names the temp folder in a child's environment.
pub(super) const TEMP_VARS: &[&str] = &["TEMP", "TMP"];

/// Go's `strings.EqualFold`, near enough for variable names and paths.
fn eq_fold(a: &str, b: &str) -> bool {
    a.chars().flat_map(char::to_lowercase).eq(b.chars().flat_map(char::to_lowercase))
}

pub(super) fn same_name(a: &str, b: &str) -> bool {
    eq_fold(a, b)
}

/// Where the PATH comes from, for diagnostics.
pub fn source() -> String {
    "the registry's Environment".into()
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// A Windows error as Go's `syscall.Errno` says it.
fn win_error(code: u32) -> io::Error {
    let e = io::Error::from_raw_os_error(code as i32);
    io::Error::new(e.kind(), crate::gosys::errno_text(code as i32))
}

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: a key RegOpenKeyExW opened.
        unsafe { RegCloseKey(self.0) };
    }
}

fn open(root: HKEY, path: &str, access: u32) -> io::Result<Key> {
    let p = wide(path);
    let mut k: HKEY = std::ptr::null_mut();
    // SAFETY: p is NUL-terminated and k receives the key.
    let r = unsafe { RegOpenKeyExW(root, p.as_ptr(), 0, access, &mut k) };
    if r != 0 {
        return Err(win_error(r));
    }
    Ok(Key(k))
}

/// The key's string value name and its type (Go's `GetStringValue`); a
/// NotFound error when there is none.
fn string_value(k: &Key, name: &str) -> io::Result<(String, u32)> {
    let n = wide(name);
    let mut buf: Vec<u16> = vec![0; 256];
    loop {
        let mut typ = 0u32;
        let mut len = (buf.len() * 2) as u32;
        // SAFETY: buf has len bytes of room.
        let r =
            unsafe { RegQueryValueExW(k.0, n.as_ptr(), std::ptr::null(), &mut typ, buf.as_mut_ptr().cast(), &mut len) };
        if r == ERROR_MORE_DATA {
            buf.resize((len as usize).div_ceil(2) + 1, 0);
            continue;
        }
        if r != 0 {
            return Err(win_error(r));
        }
        if typ != REG_SZ && typ != REG_EXPAND_SZ {
            return Err(io::Error::other("unexpected key value type"));
        }
        let mut s = &buf[..(len as usize) / 2];
        while let [rest @ .., 0] = s {
            s = rest;
        }
        return Ok((String::from_utf16_lossy(s), typ));
    }
}

/// Go's `registry.ExpandString`.
fn expand(v: &str) -> io::Result<String> {
    let src = wide(v);
    let mut buf: Vec<u16> = vec![0; 100];
    loop {
        // SAFETY: src is NUL-terminated and buf has its length of room.
        let n = unsafe { ExpandEnvironmentStringsW(src.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
        if n == 0 {
            return Err(io::Error::last_os_error());
        }
        if n as usize <= buf.len() {
            return Ok(String::from_utf16_lossy(&buf[..n as usize - 1]));
        }
        buf.resize(n as usize, 0);
    }
}

fn registry_path(root: HKEY, path: &str) -> io::Result<String> {
    let k = open(root, path, KEY_QUERY_VALUE)?;
    match string_value(&k, "Path") {
        Err(e) if e.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) || e.kind() == io::ErrorKind::NotFound => {
            Ok(String::new()) // no PATH of the user's own
        }
        Err(e) => Err(e),
        Ok((v, typ)) if typ == REG_EXPAND_SZ => expand(&v),
        Ok((v, _)) => Ok(v),
    }
}

/// Builds the PATH a new terminal would get: the machine's, then the
/// user's (as Windows builds it), then this process's, then the usual
/// install folders. No program is started; this process's environment is
/// a new terminal's already, so there is no login environment.
pub(super) fn resolve() -> (String, Vec<String>, String, bool) {
    let mut parts = Vec::new();
    let mut problem = String::new();
    for (root, path) in [
        (HKEY_LOCAL_MACHINE, r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment"),
        (HKEY_CURRENT_USER, "Environment"),
    ] {
        match registry_path(root, path) {
            Ok(p) => parts.extend(split_list(&p)),
            Err(e) => {
                if problem.is_empty() {
                    problem = format!("reading the PATH from the registry: {e}");
                }
            }
        }
    }
    let var = |n: &str| std::env::var(n).unwrap_or_default();
    parts.extend(split_list(&var("PATH")));
    let (home, local, roaming) = (var("USERPROFILE"), var("LOCALAPPDATA"), var("APPDATA"));
    // The folders the usual installers put a user's tools in, where their
    // own PATH entry may be missing: Claude Code's, winget's, npm's, bun's,
    // Volta's, pnpm's, mise's shims and Scoop's shims.
    for (d, sub) in [
        (home.clone(), r".local\bin"),
        (local.clone(), r"Microsoft\WindowsApps"),
        (local.clone(), r"Microsoft\WinGet\Links"),
        (roaming, "npm"),
        (var("BUN_INSTALL"), "bin"),
        (home.clone(), r".bun\bin"),
        (local.clone(), r"Volta\bin"),
        (local.clone(), "pnpm"),
        (local, r"mise\shims"),
        (var("SCOOP"), "shims"),
        (home, r"scoop\shims"),
    ] {
        if !d.is_empty() {
            parts.push(join(&[&d, sub]));
        }
    }
    let mut seen = std::collections::HashSet::new();
    let out: Vec<String> =
        parts.into_iter().filter(|p| !p.is_empty() && seen.insert(clean(p).to_lowercase())).collect();
    (out.join(LIST_SEP), Vec::new(), problem, false)
}

/// Puts dir at the end of the user's PATH, or takes it off, as the
/// registry holds it (its %VARIABLES% unexpanded), and tells Explorer that
/// the environment changed, so the terminals it starts see it at once.
/// Explorer only, a second at most each: a broadcast waits on every window
/// in turn, seconds where one doesn't answer, and the installer has little
/// time.
pub fn on_user_path(dir: &str, on: bool) -> io::Result<()> {
    let k = open(HKEY_CURRENT_USER, "Environment", KEY_QUERY_VALUE | KEY_SET_VALUE)?;
    let v = match string_value(&k, "Path") {
        Ok((v, _)) => v,
        Err(e) if e.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) => String::new(),
        Err(e) => return Err(e),
    };
    let mut parts: Vec<&str> = v.split(';').filter(|p| !p.is_empty() && !eq_fold(&clean(p), &clean(dir))).collect();
    if on {
        parts.push(dir);
    }
    let next = parts.join(";");
    if next == v {
        return Ok(());
    }
    let data = wide(&next);
    let name = wide("Path");
    // SAFETY: data is NUL-terminated UTF-16 of the length given in bytes.
    let r =
        unsafe { RegSetValueExW(k.0, name.as_ptr(), 0, REG_EXPAND_SZ, data.as_ptr().cast(), (data.len() * 2) as u32) };
    if r != 0 {
        return Err(win_error(r));
    }
    let env = wide("Environment");
    for class in ["Progman", "Shell_TrayWnd"] {
        let name = wide(class);
        // SAFETY: NUL-terminated strings; the result is written to result.
        unsafe {
            let w = FindWindowW(name.as_ptr(), std::ptr::null());
            if !w.is_null() {
                let mut result = 0usize;
                SendMessageTimeoutW(w, WM_SETTINGCHANGE, 0, env.as_ptr() as isize, SMTO_ABORTIFHUNG, 1000, &mut result);
            }
        }
    }
    Ok(())
}

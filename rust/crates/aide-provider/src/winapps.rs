//! How Windows
//! itself records an installed app, for finding it wherever it was
//! installed rather than in guessed folders (2026-11-20: DSH Desktop
//! installed and in use, and not found in the two folders looked in): the
//! programs running now, App Paths, the uninstall entries, the keys
//! electron-builder's installers register, and the Store packages. Off
//! Windows Windows knows of none.

/// `WindowsApp`: how Windows itself records an installed app.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WindowsApp {
    /// Names begin the DisplayName of its entry in Windows' list of
    /// installed programs (the uninstall entries), compared without case.
    pub names: Vec<String>,
    /// Its program's file names, for App Paths and for the programs
    /// running now.
    pub exes: Vec<String>,
    /// The keys electron-builder's installers register it under (HKCU or
    /// HKLM Software\<guid>, with its InstallLocation; the UUID v5 of its
    /// appId), read before the uninstall entries' names.
    pub guids: Vec<String>,
}

/// `uninstallEntry`: an entry of Windows' list of installed programs.
#[derive(Clone, Debug, Default)]
pub(crate) struct UninstallEntry {
    pub(crate) name: String,
    pub(crate) location: String,
    pub(crate) icon: String,
    pub(crate) uninstall: String,
}

fn is_sep(c: char) -> bool {
    c == '/' || (cfg!(windows) && c == '\\')
}

/// `filepath.Dir`.
fn dir(p: &str) -> String {
    let i = p.rfind(is_sep).map_or(0, |i| i + 1);
    let d = aide_base::paths::clean(&p[..i]);
    if d.is_empty() { ".".into() } else { d }
}

/// `filepath.Ext`.
fn ext(p: &str) -> &str {
    let b = p.rfind(is_sep).map_or(p, |i| &p[i + 1..]);
    b.rfind('.').map_or("", |i| &b[i..])
}

/// strings.EqualFold.
fn eq_fold(a: &str, b: &str) -> bool {
    a.chars().flat_map(char::to_lowercase).eq(b.chars().flat_map(char::to_lowercase))
}

/// `hasPrefixFold`.
fn has_prefix_fold(s: &str, prefix: &str) -> bool {
    s.len() >= prefix.len() && s.is_char_boundary(prefix.len()) && eq_fold(&s[..prefix.len()], prefix)
}

/// `WindowsAppDirs`: the folders the app is installed in, as Windows says:
/// where its program runs from now, its App Paths entry, and its
/// uninstall entry's InstallLocation, DisplayIcon and UninstallString.
/// Each once, in that order; none off Windows.
pub fn windows_app_dirs(app: &WindowsApp) -> Vec<String> {
    let mut dirs: Vec<String> = Vec::new();
    let mut add = |d: &str| {
        if d.is_empty() || d == "." {
            return;
        }
        let d = aide_base::paths::clean(d);
        if !dirs.iter().any(|x| eq_fold(x, &d)) {
            dirs.push(d);
        }
    };
    for exe in &app.exes {
        for p in running_executables(exe) {
            add(&dir(&p));
        }
    }
    for exe in &app.exes {
        let p = app_path(exe);
        if !p.is_empty() {
            add(&dir(&p));
        }
    }
    for g in &app.guids {
        add(&registered_location(g));
    }
    for e in uninstall_entries() {
        if !app.names.iter().any(|n| !n.is_empty() && has_prefix_fold(&e.name, n)) {
            continue;
        }
        add(&e.location);
        add(&dir(&command_path(&e.icon)));
        add(&dir(&command_path(&e.uninstall)));
    }
    dirs
}

/// `commandPath`: the program a DisplayIcon or UninstallString names: a
/// quoted path, or a path up to its first argument (",0" for an icon's
/// index, " --uninstall", " /S").
pub(crate) fn command_path(s: &str) -> String {
    let mut s = s.trim();
    if let Some(rest) = s.strip_prefix('"') {
        if let Some(i) = rest.find('"') {
            return rest[..i].to_string();
        }
        return s.trim_matches('"').to_string();
    }
    if let Some(i) = s.rfind(',')
        && !s[i..].contains(['\\', '/'])
    {
        s = &s[..i];
    }
    if let Some(i) = s.as_bytes().windows(4).position(|w| w.eq_ignore_ascii_case(b".exe")) {
        return s[..i + 4].to_string();
    }
    s.to_string()
}

/// `WindowsProgram`: where Windows says the program named command
/// (without its .exe) is, when it is not on PATH: the program of that name
/// running now, its App Paths entry, or command.exe in the folder (or its
/// bin) of an installed program whose DisplayName contains command or
/// begins with one of names. The same for every agent, the owner's own
/// included, so that none needs its folders guessed; "" off Windows and
/// when Windows knows of none.
pub fn windows_program(command: &str, names: &[&str]) -> String {
    if command.is_empty() || command.contains(['/', '\\']) {
        return String::new();
    }
    let mut exe = command.to_string();
    if !ext(&exe).eq_ignore_ascii_case(".exe") {
        exe.push_str(".exe");
    }
    for p in running_executables(&exe) {
        let q = crate::look_path("", "", &[p]);
        if !q.is_empty() {
            return q;
        }
    }
    let p = app_path(&exe);
    if !p.is_empty() {
        let q = crate::look_path("", "", &[p]);
        if !q.is_empty() {
            return q;
        }
    }
    let base = exe[..exe.len() - ext(&exe).len()].to_lowercase();
    for e in uninstall_entries() {
        let named = (base.chars().count() >= 4 && e.name.to_lowercase().contains(&base))
            || names.iter().any(|n| !n.is_empty() && has_prefix_fold(&e.name, n));
        if !named {
            continue;
        }
        for d in [e.location.clone(), dir(&command_path(&e.icon)), dir(&command_path(&e.uninstall))] {
            if d.is_empty() || d == "." {
                continue;
            }
            for p in [aide_base::paths::join(&[&d, &exe]), aide_base::paths::join(&[&d, "bin", &exe])] {
                let q = crate::look_path("", "", &[p]);
                if !q.is_empty() {
                    return q;
                }
            }
        }
    }
    String::new()
}

/// `StorePackageNamed`: one of packages (full names,
/// Name_Version_Arch_ResourceId_PublisherId) is an app's main package (no
/// resource id) named one of names, without case.
pub fn store_package_named(packages: &[String], names: &[&str]) -> bool {
    packages.iter().any(|p| {
        let f: Vec<&str> = p.split('_').collect();
        f.len() == 5 && f[3].is_empty() && names.iter().any(|n| eq_fold(f[0], n))
    })
}

#[cfg(not(windows))]
mod sys {
    use super::UninstallEntry;

    /// `RunningExecutables`: none off Windows, where nothing asks.
    pub fn running_executables(_name: &str) -> Vec<String> {
        Vec::new()
    }

    pub(crate) fn app_path(_exe: &str) -> String {
        String::new()
    }

    pub(crate) fn uninstall_entries() -> Vec<UninstallEntry> {
        Vec::new()
    }

    /// `WindowsStorePackages`: none off Windows.
    pub fn windows_store_packages() -> Vec<String> {
        Vec::new()
    }

    pub(crate) fn registered_location(_guid: &str) -> String {
        String::new()
    }
}

#[cfg(windows)]
mod sys {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Environment::ExpandEnvironmentStringsW;
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_ENUMERATE_SUB_KEYS, KEY_QUERY_VALUE, REG_EXPAND_SZ, REG_SZ,
        RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };

    use super::{UninstallEntry, command_path, eq_fold};

    /// MAX_LONG_PATH.
    const MAX_LONG_PATH: usize = 32768;

    pub(crate) fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub(crate) fn from_wide(w: &[u16]) -> String {
        let n = w.iter().position(|&c| c == 0).unwrap_or(w.len());
        String::from_utf16_lossy(&w[..n])
    }

    /// `RunningExecutables`: the full paths of the programs named name (its
    /// file name, without case) running now, as far as this user may ask
    /// (another user's and protected processes are left out).
    pub fn running_executables(name: &str) -> Vec<String> {
        let mut paths = Vec::new();
        for (pid, exe) in processes() {
            if !eq_fold(&exe, name) {
                continue;
            }
            let p = image_path(pid);
            if !p.is_empty() {
                paths.push(p);
            }
        }
        paths
    }

    /// The processes running now: each one's pid and program file name.
    pub(crate) fn processes() -> Vec<(u32, String)> {
        let mut out = Vec::new();
        // SAFETY: a snapshot handle owned here, closed at the end; e is sized
        // as Process32FirstW asks.
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap == INVALID_HANDLE_VALUE || snap.is_null() {
                return out;
            }
            let mut e: PROCESSENTRY32W = std::mem::zeroed();
            e.dwSize = size_of::<PROCESSENTRY32W>() as u32;
            let mut ok = Process32FirstW(snap, &mut e);
            while ok != 0 {
                out.push((e.th32ProcessID, from_wide(&e.szExeFile)));
                ok = Process32NextW(snap, &mut e);
            }
            CloseHandle(snap);
        }
        out
    }

    fn image_path(pid: u32) -> String {
        // SAFETY: a process handle owned here; buf is n wide characters.
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return String::new();
            }
            let mut buf = vec![0u16; MAX_LONG_PATH];
            let mut n = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut n);
            CloseHandle(h);
            if ok == 0 {
                return String::new();
            }
            String::from_utf16_lossy(&buf[..n as usize])
        }
    }

    /// `regKey`: a registry key: a root and a path under it.
    type RegKey = (HKEY, &'static str);

    /// The registry keys read: this user's, then the machine's (64- and
    /// 32-bit).
    const APP_PATHS_KEYS: [RegKey; 2] = [
        (HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\App Paths"),
        (HKEY_LOCAL_MACHINE, r"Software\Microsoft\Windows\CurrentVersion\App Paths"),
    ];
    const UNINSTALL_KEYS: [RegKey; 3] = [
        (HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\Uninstall"),
        (HKEY_LOCAL_MACHINE, r"Software\Microsoft\Windows\CurrentVersion\Uninstall"),
        (HKEY_LOCAL_MACHINE, r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall"),
    ];
    /// `appxPackagesKey`: the Store (MSIX) packages registered for this
    /// user, readable without PowerShell or access to WindowsApps.
    const APPX_PACKAGES_KEY: RegKey = (
        HKEY_CURRENT_USER,
        r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\Repository\Packages",
    );
    /// `registryRoots`: where electron-builder registers an app: this
    /// user's, then the machine's.
    const REGISTRY_ROOTS: [RegKey; 2] = [(HKEY_CURRENT_USER, "Software"), (HKEY_LOCAL_MACHINE, "Software")];

    /// An open registry key, closed when dropped.
    struct Key(HKEY);

    impl Drop for Key {
        fn drop(&mut self) {
            // SAFETY: a key opened by open, closed once.
            unsafe { RegCloseKey(self.0) };
        }
    }

    fn open(root: HKEY, path: &str, access: u32) -> Option<Key> {
        let p = wide(path);
        let mut k: HKEY = std::ptr::null_mut();
        // SAFETY: p is NUL-terminated; k receives the key.
        (unsafe { RegOpenKeyExW(root, p.as_ptr(), 0, access, &mut k) } == ERROR_SUCCESS).then(|| Key(k))
    }

    impl Key {
        /// `GetStringValue`: a REG_SZ or REG_EXPAND_SZ value as it is
        /// stored (unexpanded); None for none, or another type.
        fn string(&self, name: &str) -> Option<String> {
            let n = wide(name);
            let mut ty = 0u32;
            let mut size = 0u32;
            // SAFETY: a size query (no buffer); then buf is size bytes.
            unsafe {
                if RegQueryValueExW(self.0, n.as_ptr(), std::ptr::null(), &mut ty, std::ptr::null_mut(), &mut size)
                    != ERROR_SUCCESS
                {
                    return None;
                }
                if ty != REG_SZ && ty != REG_EXPAND_SZ {
                    return None;
                }
                let mut buf = vec![0u16; (size as usize).div_ceil(2) + 1];
                let mut size = (buf.len() * 2) as u32;
                if RegQueryValueExW(self.0, n.as_ptr(), std::ptr::null(), &mut ty, buf.as_mut_ptr().cast(), &mut size)
                    != ERROR_SUCCESS
                {
                    return None;
                }
                buf.truncate(size as usize / 2);
                Some(from_wide(&buf))
            }
        }

        /// `ReadSubKeyNames(-1)`.
        fn sub_keys(&self) -> Vec<String> {
            let mut names = Vec::new();
            let mut buf = vec![0u16; 256];
            for i in 0u32.. {
                let mut n = buf.len() as u32;
                // SAFETY: buf holds n wide characters.
                let r = unsafe {
                    RegEnumKeyExW(
                        self.0,
                        i,
                        buf.as_mut_ptr(),
                        &mut n,
                        std::ptr::null(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    )
                };
                if r != ERROR_SUCCESS {
                    break; // ERROR_NO_MORE_ITEMS, or one that can't be read
                }
                names.push(String::from_utf16_lossy(&buf[..n as usize]));
            }
            names
        }
    }

    /// `expand`: fills in %VARIABLES% (values stored as REG_EXPAND_SZ come
    /// back unexpanded).
    fn expand(s: &str) -> String {
        if !s.contains('%') {
            return s.to_string();
        }
        let w = wide(s);
        let mut buf = vec![0u16; 1024];
        loop {
            // SAFETY: w is NUL-terminated; buf holds buf.len() characters.
            let n = unsafe { ExpandEnvironmentStringsW(w.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) } as usize;
            if n == 0 {
                return s.to_string();
            }
            if n <= buf.len() {
                return from_wide(&buf[..n]);
            }
            buf.resize(n, 0);
        }
    }

    /// `appPath`: exe's App Paths entry: the program Windows starts for it.
    pub(crate) fn app_path(exe: &str) -> String {
        for (root, path) in APP_PATHS_KEYS {
            let Some(k) = open(root, &format!(r"{path}\{exe}"), KEY_QUERY_VALUE) else { continue };
            if let Some(v) = k.string("")
                && !v.is_empty()
            {
                return command_path(&expand(&v));
            }
        }
        String::new()
    }

    pub(crate) fn uninstall_entries() -> Vec<UninstallEntry> {
        let mut entries = Vec::new();
        for (root, path) in UNINSTALL_KEYS {
            let Some(k) = open(root, path, KEY_ENUMERATE_SUB_KEYS) else { continue };
            let names = k.sub_keys();
            drop(k);
            for n in names {
                let Some(sub) = open(root, &format!(r"{path}\{n}"), KEY_QUERY_VALUE) else { continue };
                let get = |v: &str| expand(&sub.string(v).unwrap_or_default());
                entries.push(UninstallEntry {
                    name: get("DisplayName"),
                    location: get("InstallLocation"),
                    icon: get("DisplayIcon"),
                    uninstall: get("UninstallString"),
                });
            }
        }
        entries
    }

    /// `WindowsStorePackages`: the full names of the Store (MSIX) packages
    /// registered for this user: name_version_architecture_resourceid_publisher.
    pub fn windows_store_packages() -> Vec<String> {
        let (root, path) = APPX_PACKAGES_KEY;
        open(root, path, KEY_ENUMERATE_SUB_KEYS).map(|k| k.sub_keys()).unwrap_or_default()
    }

    /// `registeredLocation`: the InstallLocation electron-builder's
    /// installer registered the app with guid under (Software\<guid>), ""
    /// for none.
    pub(crate) fn registered_location(guid: &str) -> String {
        registered_under(&REGISTRY_ROOTS, guid)
    }

    fn registered_under(roots: &[(HKEY, &str)], guid: &str) -> String {
        for &(root, path) in roots {
            let Some(k) = open(root, &format!(r"{path}\{guid}"), KEY_QUERY_VALUE) else { continue };
            let v = k.string("InstallLocation").unwrap_or_default();
            let v = expand(&v);
            let v = v.trim().trim_matches('"');
            if !v.is_empty() {
                return v.to_string();
            }
        }
        String::new()
    }

    #[cfg(test)]
    mod tests {
        use windows_sys::Win32::System::Registry::{KEY_ALL_ACCESS, RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW};

        use super::*;

        /// An app electron-builder's installer registered (Software\<guid>,
        /// its InstallLocation) is found there, in a folder of the user's
        /// choosing.
        #[test]
        fn a_registered_app_is_found() {
            let base = format!(r"Software\AideTest-{}", std::process::id());
            let guid = "00000000-1111-5222-8333-444444444444";
            let path = wide(&format!(r"{base}\{guid}"));
            let location = wide(r#""D:\DSH""#);
            let mut k: HKEY = std::ptr::null_mut();
            // SAFETY: NUL-terminated names; k receives the key, closed by Key.
            unsafe {
                let made = RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    path.as_ptr(),
                    0,
                    std::ptr::null(),
                    0,
                    KEY_ALL_ACCESS,
                    std::ptr::null(),
                    &mut k,
                    std::ptr::null_mut(),
                );
                assert_eq!(made, ERROR_SUCCESS);
                let k = Key(k);
                let bytes = (location.len() * 2) as u32;
                let name = wide("InstallLocation");
                assert_eq!(
                    RegSetValueExW(k.0, name.as_ptr(), 0, REG_SZ, location.as_ptr().cast(), bytes),
                    ERROR_SUCCESS
                );
            }
            let roots = [(HKEY_CURRENT_USER, base.as_str())];
            let got =
                [registered_under(&roots, "ffffffff-0000-5000-8000-000000000000"), registered_under(&roots, guid)];
            // SAFETY: a NUL-terminated path of this test's own.
            unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, wide(&base).as_ptr()) };
            assert_eq!(got, ["", r"D:\DSH"]);
        }
    }
}

pub(crate) use sys::{app_path, registered_location, uninstall_entries};
#[cfg(windows)]
pub(crate) use sys::{processes, wide};
pub use sys::{running_executables, windows_store_packages};

#[cfg(test)]
mod tests;

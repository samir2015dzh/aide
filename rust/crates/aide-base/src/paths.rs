//! `internal/paths`: where Aide keeps its things on this computer
//! (docs/windows.md §4.1). apps/desktop/src/main/paths.ts mirrors
//! `data_dir` and `local_api`.
//!
//! Paths are strings, as Go's are, joined and cleaned as Go's
//! `filepath.Join` joins and cleans them, so that what is written here
//! names the same file Go's code names.

use std::path::{Path, PathBuf};

use crate::{brandenv, legacy};

/// `DataDir`: aided's data directory: $AIDE_DATA_DIR, else this system's
/// place for it.
pub fn data_dir() -> String {
    let v = brandenv::get("DATA_DIR");
    if !v.is_empty() {
        return v;
    }
    kept(&sys::data_dir(), DATA_IDENTITY)
}

/// `CLIHome`: where the agents' CLI keeps its key and state: $AIDE_HOME,
/// else this system's place for it.
pub fn cli_home() -> String {
    let v = brandenv::get("HOME");
    if !v.is_empty() {
        return v;
    }
    kept(&sys::cli_home(), CLI_IDENTITY)
}

/// What in a data directory, and in a CLI home, says it holds an identity
/// (the owner's device, the machine, the CLI's key): a directory with none
/// of these is not in use, whatever else it holds. Mirrored in
/// apps/desktop/src/main/legacy.ts.
const DATA_IDENTITY: &[&[&str]] = &[
    &["owner", "current"],               // the owner's device, in profiles
    &["owner", "owner.db"],              // the owner's device, from before profiles
    &["machine", "keys", "machine.key"], // the machine
];
const CLI_IDENTITY: &[&[&str]] = &[&["client.key"]];

/// `kept`: dir, or the directory an installation from before the rename
/// made in its place (its old name, `legacy`) while dir holds no identity
/// and that one does: its worktrees, sessions and services point into it
/// by absolute path, so it is used where it is, not moved. Whether dir
/// exists does not decide: something can make it (a service's definition,
/// the CLI's home inside it) before anything is kept there. An old
/// directory without an identity is still used while dir does not exist,
/// as before.
fn kept(dir: &str, identity: &[&[&str]]) -> String {
    let old = legacy_dir(dir);
    if old == dir || holds(dir, identity) {
        return dir.into();
    }
    if holds(&old, identity) || (!exists(dir) && exists(&old)) {
        return old;
    }
    dir.into()
}

/// `holds`: whether dir has any of the files that say it is in use.
fn holds(dir: &str, identity: &[&[&str]]) -> bool {
    identity.iter().any(|f| {
        let mut parts = vec![dir];
        parts.extend_from_slice(f);
        exists(&join(&parts))
    })
}

fn exists(p: &str) -> bool {
    // os.Stat follows links, as metadata does.
    std::fs::metadata(p).is_ok()
}

/// `Local`: where the machine machine_id takes the connections of its own
/// user's agents on this computer, so that they need not go through the
/// relay to reach it (docs/technical-design.md §4.3): "" when AIDE_LOCAL
/// is off. It depends on nothing but the machine and the user, so an agent
/// finds it knowing neither the machine's data directory nor its own
/// home; $AIDE_LOCAL_DIR puts it elsewhere.
pub fn local(machine_id: &str) -> String {
    if brandenv::get("LOCAL") == "off" || machine_id.is_empty() {
        return String::new();
    }
    let mut dir = brandenv::get("LOCAL_DIR");
    if dir.is_empty() {
        dir = sys::local_dir();
    }
    join(&[&dir, &format!("{machine_id}{}", sys::LOCAL_EXT)])
}

/// `legacyDir`: dir with its brand's name, in the name of its last Aide
/// element, as it was before the rename.
fn legacy_dir(dir: &str) -> String {
    let slashed = to_slash(dir);
    let mut parts: Vec<&str> = slashed.split('/').collect();
    for i in (0..parts.len()).rev() {
        let old = match parts[i] {
            "aide" => legacy::DATA_DIR,
            "Aide" => legacy::DATA_DIR_TITLE,
            _ => continue,
        };
        parts[i] = old;
        return from_slash(&parts.join("/"));
    }
    dir.into()
}

/// `FolderKey`: a folder's path written one way, so that two ways of
/// writing one folder compare equal (工单 #297: one folder is one
/// project). It does not touch the disk and reads the path the same on
/// every system: a Windows path (a drive letter, or a backslash in it)
/// takes backslashes, no repeated or trailing ones ("D:\" keeps its own)
/// and no case ("D:\Acme", "d:/Acme/" and "D:\acme" are one); any other
/// is path.Clean'd.
pub fn folder_key(p: &str) -> String {
    if p.is_empty() {
        return String::new();
    }
    if !windows_path(p) {
        return crate::gourl::clean_path(p);
    }
    let s = p.replace('\\', "/");
    let unc = s.starts_with("//");
    let mut s = crate::gourl::clean_path(&s);
    if unc {
        s.insert(0, '/');
    }
    if s.len() == 2 && s.as_bytes()[1] == b':' {
        s.push('/');
    }
    // strings.ToLower: Go's simple lower case, rune by rune.
    s.replace('/', "\\").chars().map(crate::unicode::to_lower).collect()
}

/// `SameFolder`: a and b are one folder (`folder_key`).
pub fn same_folder(a: &str, b: &str) -> bool {
    folder_key(a) == folder_key(b)
}

fn windows_path(p: &str) -> bool {
    if p.contains('\\') {
        return true;
    }
    let b = p.as_bytes();
    let c = b[0] | 0x20;
    b.len() >= 2 && b[1] == b':' && c.is_ascii_lowercase()
}

pub use sys::{control, link, link_lock, local_api, tools};

/// Go's `filepath.Separator`.
const SEP: char = std::path::MAIN_SEPARATOR;

fn to_slash(p: &str) -> String {
    if SEP == '/' { p.into() } else { p.replace(SEP, "/") }
}

fn from_slash(p: &str) -> String {
    if SEP == '/' { p.into() } else { p.replace('/', &SEP.to_string()) }
}

/// Go's `filepath.Join`: the elements that are not empty, joined and
/// cleaned; "" if all are.
#[cfg(not(windows))]
pub fn join(elems: &[&str]) -> String {
    let parts: Vec<&str> = elems.iter().copied().filter(|e| !e.is_empty()).collect();
    if parts.is_empty() {
        return String::new();
    }
    clean(&parts.join(&SEP.to_string()))
}

/// Go's `filepath.Join` on Windows (`crate::winpath`): a drive's relative
/// path stays relative (`C:` and `run` make `C:run`).
#[cfg(windows)]
pub fn join(elems: &[&str]) -> String {
    crate::winpath::join(elems)
}

/// Go's `filepath.Abs`: p made absolute with the working directory, and
/// cleaned.
#[cfg(not(windows))]
fn abs(p: &str) -> String {
    if Path::new(p).is_absolute() {
        return clean(p);
    }
    let wd = std::env::current_dir().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
    join(&[&wd, p])
}

/// Go's `filepath.Abs` on Windows: GetFullPathNameW's answer (what
/// `syscall.FullPath` asks), for every path, rooted ones and a drive's
/// relative ones too, cleaned; "" where Windows gives none (Go's error,
/// which its callers here ignore).
#[cfg(windows)]
fn abs(p: &str) -> String {
    use windows_sys::Win32::Storage::FileSystem::GetFullPathNameW;
    let p = if p.is_empty() { "." } else { p };
    if p.contains('\0') {
        return String::new();
    }
    let wide: Vec<u16> = p.encode_utf16().chain(std::iter::once(0)).collect();
    let mut buf = vec![0u16; 260];
    loop {
        // SAFETY: wide is NUL-terminated; buf holds buf.len() units.
        let n = unsafe { GetFullPathNameW(wide.as_ptr(), buf.len() as u32, buf.as_mut_ptr(), std::ptr::null_mut()) }
            as usize;
        if n == 0 {
            return String::new();
        }
        if n <= buf.len() {
            return clean(&String::from_utf16_lossy(&buf[..n]));
        }
        buf.resize(n, 0);
    }
}

/// The first 8 bytes of SHA-256 of s, in hex (`fmt.Sprintf("%x", h[:8])`).
fn short_hash(s: &str) -> String {
    use sha2::Digest;
    let h = sha2::Sha256::digest(s.as_bytes());
    h[..8].iter().map(|b| format!("{b:02x}")).collect()
}

/// `filepath.EvalSymlinks`: the path of what is at path, its links followed;
/// on Windows as programs write it, `C:\…`, where std answers `\\?\C:\…`,
/// which git and the agents don't take and no stored path is.
pub fn real(path: impl AsRef<Path>) -> std::io::Result<PathBuf> {
    #[allow(clippy::disallowed_methods)] // the one place
    let real = std::fs::canonicalize(path)?;
    if cfg!(windows) { Ok(crate::winpath::strip_device_prefix(&real.to_string_lossy()).into()) } else { Ok(real) }
}

/// Go's `filepath.Clean`.
#[cfg(not(windows))]
pub fn clean(p: &str) -> String {
    crate::gourl::clean_path(p)
}

/// Go's `filepath.Clean` on Windows (`crate::winpath`).
#[cfg(windows)]
pub fn clean(p: &str) -> String {
    crate::winpath::clean(p)
}

#[cfg(unix)]
mod sys {
    use super::{abs, join, short_hash};

    /// os.UserHomeDir: $HOME ("" when unset, where Go errs).
    fn home() -> String {
        std::env::var("HOME").unwrap_or_default()
    }

    /// os.TempDir: $TMPDIR, else /tmp.
    fn temp_dir() -> String {
        match std::env::var("TMPDIR") {
            Ok(v) if !v.is_empty() => v,
            _ => "/tmp".into(),
        }
    }

    fn uid() -> u32 {
        // SAFETY: getuid has no preconditions and cannot fail.
        unsafe { libc::getuid() }
    }

    pub(super) fn data_dir() -> String {
        let home = home();
        if cfg!(target_os = "macos") {
            return join(&[&home, "Library", "Application Support", "Aide"]);
        }
        match std::env::var("XDG_DATA_HOME") {
            Ok(x) if !x.is_empty() => join(&[&x, "aide"]),
            _ => join(&[&home, ".local", "share", "aide"]),
        }
    }

    pub(super) fn cli_home() -> String {
        match std::env::var("XDG_CONFIG_HOME") {
            Ok(x) if !x.is_empty() => join(&[&x, "aide"]),
            _ => join(&[&home(), ".config", "aide"]),
        }
    }

    // Endpoints are Unix sockets, whose paths have a short limit: a long
    // data directory's go to the temp folder.

    /// `LocalAPI`: where the owner role serves LocalService.
    pub fn local_api(data_dir: &str) -> String {
        let p = join(&[data_dir, "run", "aided.sock"]);
        if p.len() > 100 {
            return join(&[&temp_dir(), &format!("aide-{}", uid()), "aided.sock"]);
        }
        p
    }

    /// `Control`: where a machine with this data directory takes its own
    /// user's commands; a long path's is named after the directory, so two
    /// machines of one user never share it.
    pub fn control(data_dir: &str) -> String {
        let p = join(&[data_dir, "control.sock"]);
        if p.len() > 100 {
            return short_socket(&format!("control-{}.sock", short_hash(&abs(data_dir))));
        }
        p
    }

    /// `Tools`: where the sessions of the machine machine_id reach their
    /// tools.
    pub fn tools(data_dir: &str, machine_id: &str) -> String {
        let p = join(&[data_dir, "tools.sock"]);
        if p.len() > 100 {
            let h = short_hash(&format!("{}\x00{machine_id}", abs(data_dir)));
            return short_socket(&format!("tools-{h}.sock"));
        }
        p
    }

    /// `Link`: where the CLI with this home keeps its relay connection
    /// between commands (the CLI's link, docs/cli.md); a long path's is
    /// named after the home, so two agents of one user never share it.
    pub fn link(cli_home: &str) -> String {
        let p = join(&[cli_home, "link", "link.sock"]);
        if p.len() > 100 {
            return short_socket(&format!("link-{}.sock", short_hash(&abs(cli_home))));
        }
        p
    }

    /// `shortSocket`: a fallback Unix socket inside local_dir(), else in
    /// /tmp/aide-<uid> where TMPDIR itself would pass sun_path's limit.
    fn short_socket(name: &str) -> String {
        let p = join(&[&local_dir(), name]);
        if p.len() > 100 {
            return join(&["/tmp", &format!("aide-{}", uid()), name]);
        }
        p
    }

    /// `LinkLock`: the folder whose lock says the link of this home runs.
    pub fn link_lock(cli_home: &str) -> String {
        join(&[cli_home, "link"])
    }

    /// `localDir`: this user's own folder in the temp directory (the same
    /// for what launchd or systemd starts and for a shell), as local_api's
    /// is.
    pub(super) fn local_dir() -> String {
        join(&[&temp_dir(), &format!("aide-{}", uid())])
    }

    pub(super) const LOCAL_EXT: &str = ".sock";
}

#[cfg(windows)]
mod sys {
    use super::{abs, join, short_hash};

    // Everything is in Local AppData, never Roaming: a domain profile
    // copies Roaming to the user's other PCs, and device keys must stay on
    // one.

    pub(super) fn data_dir() -> String {
        join(&[&local_app_data(), "Aide"])
    }

    pub(super) fn cli_home() -> String {
        join(&[&local_app_data(), "Aide", "cli"])
    }

    /// %LOCALAPPDATA% (os.UserCacheDir reads the same, "" when unset).
    fn local_app_data() -> String {
        std::env::var("LOCALAPPDATA").unwrap_or_default()
    }

    // Endpoints are named pipes; each of these files holds one's name
    // (package localipc).

    /// `LocalAPI`: where the owner role serves LocalService.
    pub fn local_api(data_dir: &str) -> String {
        join(&[data_dir, "run", "aided.pipe"])
    }

    /// `Control`: where a machine with this data directory takes its own
    /// user's commands.
    pub fn control(data_dir: &str) -> String {
        join(&[data_dir, "run", "control.pipe"])
    }

    /// `Tools`: where the sessions of the machine machine_id reach their
    /// tools.
    pub fn tools(data_dir: &str, _machine_id: &str) -> String {
        join(&[data_dir, "run", "tools.pipe"])
    }

    /// `Link`: where the CLI with this home keeps its relay connection
    /// between commands (the CLI's link, docs/cli.md).
    pub fn link(cli_home: &str) -> String {
        join(&[cli_home, "link", "link.pipe"])
    }

    /// `LinkLock`: the folder whose lock says the link of this home runs.
    /// Not in the home: Windows deletes no file a process has open, and the
    /// link holds its lock while it runs, so a home with it could not be
    /// removed (the link ends once its home is gone).
    pub fn link_lock(cli_home: &str) -> String {
        let lower: String = abs(cli_home).chars().map(crate::unicode::to_lower).collect();
        join(&[&local_dir(), &format!("link-{}", short_hash(&lower))])
    }

    pub(super) fn local_dir() -> String {
        join(&[&local_app_data(), "Aide", "run"])
    }

    pub(super) const LOCAL_EXT: &str = ".pipe";
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder of the test's own, removed when it is dropped.
    struct Temp(String);

    impl std::ops::Deref for Temp {
        type Target = String;
        fn deref(&self) -> &String {
            &self.0
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn temp() -> Temp {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        let d = std::env::temp_dir().join(format!(
            "aide-base-paths-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&d).unwrap();
        Temp(d.to_string_lossy().into_owned())
    }

    fn write(f: &str) {
        std::fs::create_dir_all(std::path::Path::new(f).parent().unwrap()).unwrap();
        std::fs::write(f, "x").unwrap();
    }

    // Two machines of one user never share a control or tools endpoint,
    // however long their data directories.
    #[test]
    fn machine_endpoints_are_per_data_dir() {
        let t = temp();
        let long = join(&[&t, &"x".repeat(120)]);
        let (a, b) = (join(&[&long, "a"]), join(&[&long, "b"]));
        assert_ne!(control(&a), control(&b));
        assert_ne!(tools(&a, "m_a0123456789abcdef"), tools(&b, "m_b0123456789abcdef"));
    }

    // TestKept: the data directory of an installation from before the
    // rename is kept while it holds an identity and the new one holds none,
    // however the new one came to be (2026-11-20: the service's definition
    // made it before the first start); a new computer uses the new one.
    #[test]
    fn kept_as_go() {
        let t = legacy::DATA_DIR_TITLE;
        let l = legacy::DATA_DIR;
        // Old identity, new made by the service's definition.
        let r = temp();
        write(&join(&[&r, t, "owner", "current"]));
        write(&join(&[&r, "Aide", "service", "aided.xml"]));
        assert_eq!(kept(&join(&[&r, "Aide"]), DATA_IDENTITY), join(&[&r, t]));
        // New computer.
        let r = temp();
        assert_eq!(kept(&join(&[&r, "Aide"]), DATA_IDENTITY), join(&[&r, "Aide"]));
        write(&join(&[&r, "Aide", "service", "aided.xml"]));
        assert_eq!(kept(&join(&[&r, "Aide"]), DATA_IDENTITY), join(&[&r, "Aide"]));
        // New identity wins.
        let r = temp();
        write(&join(&[&r, l, "owner", "current"]));
        write(&join(&[&r, "aide", "machine", "keys", "machine.key"]));
        assert_eq!(kept(&join(&[&r, "aide"]), DATA_IDENTITY), join(&[&r, "aide"]));
        // Machine, or owner from before profiles.
        for f in [join(&["machine", "keys", "machine.key"]), join(&["owner", "owner.db"])] {
            let r = temp();
            write(&join(&[&r, l, &f]));
            write(&join(&[&r, "aide", "logs", "setup.log"]));
            assert_eq!(kept(&join(&[&r, "aide"]), DATA_IDENTITY), join(&[&r, l]), "{f}");
        }
        // Old without identity only while no new.
        let r = temp();
        write(&join(&[&r, t, "logs", "aided.log"]));
        assert_eq!(kept(&join(&[&r, "Aide"]), DATA_IDENTITY), join(&[&r, t]));
        std::fs::create_dir(join(&[&r, "Aide"])).unwrap();
        assert_eq!(kept(&join(&[&r, "Aide"]), DATA_IDENTITY), join(&[&r, "Aide"]));
        // CLI home.
        let r = temp();
        write(&join(&[&r, l, "client.key"]));
        std::fs::create_dir_all(join(&[&r, "aide"])).unwrap();
        assert_eq!(kept(&join(&[&r, "aide"]), CLI_IDENTITY), join(&[&r, l]));
    }

    // Sockets have a short path limit: a long data directory's control
    // socket moves to the temp folder; the CLI's link is next to the home's
    // lock, and under the limit whatever the home, one per home.
    #[cfg(unix)]
    #[test]
    fn sockets_as_go() {
        let long = format!("/tmp/{}", "x".repeat(120));
        let (a, b) = (control(&format!("{long}/a")), control(&format!("{long}/b")));
        assert!(a != b && a.len() <= 100, "{a}, {b}");
        assert_eq!(control("/home/dev/.local/share/aide/machine"), "/home/dev/.local/share/aide/machine/control.sock");
        let (a, b) = (link(&format!("{long}/a")), link(&format!("{long}/b")));
        assert!(a != b && a.len() <= 100 && !a.starts_with(&long), "{a}, {b}");
        assert_eq!(link("/home/dev/.config/aide"), "/home/dev/.config/aide/link/link.sock");
        let (a, b) = (tools(&format!("{long}/a"), "m_1"), tools(&format!("{long}/b"), ""));
        assert!(a != b && a.len() <= 100 && b.len() <= 100, "{a}, {b}");
    }

    // 工单 #297: one folder written several ways is one folder; two folders
    // stay two.
    #[test]
    fn folder_key_as_go() {
        let same: &[&[&str]] = &[
            &[r"D:\Acme", "d:/Acme/", r"D:\acme", r"D:\\Acme\\", "D:/Acme/./"],
            &[r"D:\", "d:/", "D:", r"d:\\"],
            &[r"\\server\share\app", r"\\server/share/app/", r"\\SERVER\share\App"],
            &["/home/me/app", "/home/me/app/", "/home//me/./app"],
        ];
        for g in same {
            for p in &g[1..] {
                assert!(same_folder(g[0], p), "{} and {p}: {} vs {}", g[0], folder_key(g[0]), folder_key(p));
            }
        }
        for (a, b) in [
            (r"D:\Acme", r"E:\Acme"),
            (r"D:\Acme", r"D:\Acme2"),
            (r"D:\a\b", r"D:\a"),
            (r"\\server\share", r"\server\share"),
            ("/home/me/App", "/home/me/app"), // not a Windows path: case kept
            ("/home/me/app", "/home/me"),
        ] {
            assert!(!same_folder(a, b), "{a} and {b} are one: {}", folder_key(a));
        }
        assert_eq!(
            (folder_key(r"D:\"), folder_key("d:/Acme/"), folder_key("")),
            (r"d:\".into(), r"d:\acme".into(), String::new())
        );
    }
}

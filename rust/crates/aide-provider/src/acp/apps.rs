//! Desktop apps' own copies of an agent's CLI (`command`, `appScript` in
//! acp.go) and the version of the app a CLI runs from (`appversion.go`).
//!
//! The version of the desktop app an agent's CLI runs from (工单 #225):
//! DeepSeek Harness's ACP bridge names a fixed version in initialize's
//! agentInfo (0.0.1), whatever DSH's own is; DSH's is its app's: the
//! version in the app's own package.json, as its installer records it.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::{LazyLock, Mutex};
use std::time::SystemTime;

use regex::Regex;
use serde::Deserialize;

use super::{App, Provider, from_slash, home_dir, lock};
use crate::look_path;

/// Where an Electron app runs its CLI as Node.
const RUN_AS_NODE: &str = "ELECTRON_RUN_AS_NODE=1";

impl Provider {
    /// The folders desktop apps install in: ~/Applications, /Applications,
    /// and on Windows the user's Programs and the machine's Program Files.
    fn app_dirs(&self) -> Vec<String> {
        if !self.app_dirs.is_empty() {
            return self.app_dirs.clone();
        }
        let mut dirs = vec![aide_base::paths::join(&[&home_dir(), "Applications"]), "/Applications".to_string()];
        if let Ok(local) = std::env::var("LOCALAPPDATA")
            && !local.is_empty()
        {
            dirs.push(aide_base::paths::join(&[&local, "Programs"])); // the user's Windows installs
        }
        if let Ok(pf) = std::env::var("ProgramFiles")
            && !pf.is_empty()
        {
            dirs.push(pf); // the machine's Windows ones
        }
        dirs
    }

    /// `command`'s desktop apps: the first app of the agent's whose
    /// executable and CLI script are there, run as Node on the script;
    /// then one where Windows itself says it is installed, with any of
    /// its program names.
    pub(super) fn app_command(&self) -> Option<(String, Vec<String>, Vec<String>)> {
        let dirs = self.app_dirs();
        for a in &self.agent.apps {
            for dir in &dirs {
                if let Some(c) = app_in(dir, a) {
                    return Some(c);
                }
            }
        }
        for a in &self.agent.apps {
            if a.windows.exes.is_empty() || !self.binary.is_empty() {
                continue;
            }
            for app in self.windows_app_dirs(&a.windows) {
                let script = app_script(&app, &a.script);
                if script.is_empty() {
                    continue;
                }
                for name in &a.windows.exes {
                    let exe = look_path("", "", &[aide_base::paths::join(&[&app, name])]);
                    if !exe.is_empty() {
                        return Some((exe, vec![script], vec![RUN_AS_NODE.to_string()]));
                    }
                }
            }
        }
        None
    }

    /// `windowsAppDirs`: where Windows says app is installed (tests say
    /// their own).
    fn windows_app_dirs(&self, app: &crate::WindowsApp) -> Vec<String> {
        match &self.windows_dirs {
            Some(dirs) => dirs.clone(),
            None => crate::windows_app_dirs(app),
        }
    }

    /// `windowsAppWithoutCLI`: an app of the agent's that Windows says is
    /// installed, though its CLI is not found in it ("DeepSeek Harness
    /// (D:\DSH)"): the guide then says the app is there and what is
    /// missing, not that nothing was found. "" for none.
    pub(super) fn windows_app_without_cli(&self) -> String {
        if !self.binary.is_empty() {
            return String::new();
        }
        for a in &self.agent.apps {
            if a.windows.exes.is_empty() {
                continue;
            }
            for dir in self.windows_app_dirs(&a.windows) {
                for name in &a.windows.exes {
                    if !look_path("", "", &[aide_base::paths::join(&[&dir, name])]).is_empty() {
                        return format!("{} ({dir})", a.bundle);
                    }
                }
            }
        }
        String::new()
    }
}

/// a installed in dir, as a command: its executable, its script, and the
/// environment that runs it as Node.
fn app_in(dir: &str, a: &App) -> Option<(String, Vec<String>, Vec<String>)> {
    let app = aide_base::paths::join(&[dir, &a.bundle]);
    let exe = aide_base::paths::join(&[&app, &from_slash(&a.exec)]);
    let script = app_script(&app, &a.script);
    if script.is_empty() || look_path("", "", std::slice::from_ref(&exe)).is_empty() {
        return None;
    }
    Some((exe, vec![script], vec![RUN_AS_NODE.to_string()]))
}

/// `appScript`: where the app in folder app keeps its CLI's script, script
/// being where one of its builds keeps it: the same path inside the app's
/// code however the build packs it (resources/app.asar, its .unpacked
/// folder, or resources/app unpacked); else, for a script in node_modules,
/// the same package path in a folder at most four down the app's
/// resources. "" when none is there.
pub(crate) fn app_script(app: &str, script: &str) -> String {
    for s in packings(script) {
        let p = aide_base::paths::join(&[app, &s]);
        if script_there(&p) {
            return p;
        }
    }
    let slash = script.replace('\\', "/");
    let Some(i) = slash.rfind("node_modules/") else { return String::new() };
    let tail = from_slash(&slash[i..]);
    let first = (slash.clone() + "/").split('/').next().unwrap_or("").to_string();
    let resources = aide_base::paths::join(&[app, &from_slash(&first)]);
    let mut level = vec![resources];
    for _ in 0..=4 {
        if level.is_empty() {
            break;
        }
        let mut next = Vec::new();
        for d in &level {
            let p = aide_base::paths::join(&[d, &tail]);
            if file_there(&p) {
                return p;
            }
            let mut entries: Vec<_> = std::fs::read_dir(d).into_iter().flatten().flatten().collect();
            entries.sort_by_key(|e| e.file_name()); // os.ReadDir's order
            for e in entries {
                if e.file_type().is_ok_and(|t| t.is_dir()) && e.file_name() != "node_modules" {
                    next.push(aide_base::paths::join(&[d, &e.file_name().to_string_lossy()]));
                }
            }
        }
        level = next;
    }
    String::new()
}

/// `packings`: script as each way of packing an Electron app's code puts
/// it: inside app.asar, in app.asar.unpacked, or in app; script itself when
/// it names none.
fn packings(script: &str) -> Vec<String> {
    let slash = script.replace('\\', "/");
    let parts: Vec<&str> = slash.split('/').collect();
    for (i, part) in parts.iter().enumerate() {
        if matches!(*part, "app.asar" | "app.asar.unpacked" | "app") {
            let mut out: Vec<String> = Vec::new();
            for r#as in [*part, "app.asar", "app.asar.unpacked", "app"] {
                let mut q = parts.clone();
                q[i] = r#as;
                let p = from_slash(&q.join("/"));
                if !out.contains(&p) {
                    out.push(p);
                }
            }
            return out;
        }
    }
    vec![script.to_string()]
}

fn file_there(p: &str) -> bool {
    std::fs::metadata(p).is_ok_and(|m| !m.is_dir())
}

/// `scriptThere`: the script is on disk, or inside an .asar archive, which
/// only the app's own Node reads; running it then says when the path
/// inside is wrong.
fn script_there(script: &str) -> bool {
    if std::fs::metadata(script).is_ok() {
        return true;
    }
    let mut dir = Path::new(script).parent();
    while let Some(d) = dir {
        if d.file_name().is_some_and(|n| n.to_string_lossy().ends_with(".asar")) {
            return std::fs::metadata(d).is_ok_and(|m| !m.is_dir());
        }
        dir = d.parent();
    }
    false
}

// ---- appversion.go ----

/// `appVersion`: the version of the Electron app whose resources hold
/// script: the version its own package.json names, unpacked (resources/app)
/// or inside resources/app.asar, as Electron looks for its code. "" when
/// script is in no app's resources, or the app names none.
pub(crate) fn app_version(script: &str) -> String {
    let res = resources_dir(script);
    if res.is_empty() {
        return String::new();
    }
    let v = package_version(read_small(&aide_base::paths::join(&[&res, "app", "package.json"])).as_deref());
    if !v.is_empty() {
        return v;
    }
    asar_version(&aide_base::paths::join(&[&res, "app.asar"]))
}

/// `resourcesDir`: the Electron app's resources folder (Windows'
/// resources, a Mac's Contents/Resources) that holds script in its app,
/// app.asar or app.asar.unpacked; "" for none.
fn resources_dir(script: &str) -> String {
    let mut dir = Path::new(script).parent();
    while let Some(d) = dir {
        let Some(parent) = d.parent() else { break };
        if d.file_name().is_some_and(|n| matches!(n.to_str(), Some("app" | "app.asar" | "app.asar.unpacked")))
            && parent.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("resources"))
        {
            return parent.to_string_lossy().into_owned();
        }
        dir = Some(parent);
    }
    String::new()
}

/// `packageMax`: bounds a package.json read: an app's is a few kilobytes.
const PACKAGE_MAX: u64 = 1 << 20;

/// `asarHeaderMax`: bounds an app.asar's header (its file list): a large
/// app's is a few megabytes.
const ASAR_HEADER_MAX: u64 = 64 << 20;

/// `releaseRE`: a version as a package.json names one (semver).
static RELEASE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\d+\.\d+\.\d+([-+][0-9A-Za-z.+-]*)?$").expect("releaseRE"));

/// `packageVersion`: the version b, a package.json, names; "" when it is
/// not one, or names none.
fn package_version(b: Option<&[u8]>) -> String {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Pkg {
        #[serde(deserialize_with = "super::nul")]
        version: String,
    }
    let Some(pkg) = b.and_then(|b| serde_json::from_slice::<Pkg>(b).ok()) else { return String::new() };
    let v = pkg.version.trim();
    if RELEASE.is_match(v) { v.to_string() } else { String::new() }
}

/// `readSmall`: a file of at most PACKAGE_MAX bytes.
fn read_small(path: &str) -> Option<Vec<u8>> {
    let f = std::fs::File::open(path).ok()?;
    let mut b = Vec::new();
    f.take(PACKAGE_MAX + 1).read_to_end(&mut b).ok()?;
    (b.len() as u64 <= PACKAGE_MAX).then_some(b)
}

/// `asarVersions`: what an archive's package.json said while the archive
/// is the same file: its header is read once per app version, not at every
/// check.
static ASAR_VERSIONS: LazyLock<Mutex<HashMap<String, AsarSeen>>> = LazyLock::new(Default::default);

/// An archive's size and modification time, and the version it named.
type AsarSeen = (u64, Option<SystemTime>, String);

/// `asarVersion`: the version the package.json at the root of an app.asar
/// archive names; "" when there is none.
fn asar_version(archive: &str) -> String {
    let Ok(st) = std::fs::metadata(archive) else { return String::new() };
    if st.is_dir() {
        return String::new();
    }
    let (size, modified) = (st.len(), st.modified().ok());
    let mut m = lock(&ASAR_VERSIONS);
    if let Some((s, t, v)) = m.get(archive)
        && *s == size
        && *t == modified
    {
        return v.clone();
    }
    let Ok(b) = asar_file(archive, "package.json") else {
        return String::new(); // not kept: the next check reads it again
    };
    let v = package_version(Some(&b));
    m.insert(archive.to_string(), (size, modified, v.clone()));
    v
}

/// `asarFile`: the file name at the root of an asar archive (Electron's
/// format: a pickled uint32, the header's size; the header, a pickled JSON
/// string listing each file's size and offset; then the files' bytes,
/// offsets counted from the header's end). A file kept out of the archive
/// ("unpacked") is in the folder beside it, archive + ".unpacked".
pub(crate) fn asar_file(archive: &str, name: &str) -> Result<Vec<u8>, String> {
    let mut f = std::fs::File::open(archive).map_err(|e| e.to_string())?;
    let file_size = f.metadata().map_err(|e| e.to_string())?.len();
    let mut head = [0u8; 16];
    f.read_exact(&mut head).map_err(|e| e.to_string())?;
    let le = |i: usize| u64::from(u32::from_le_bytes(head[i..i + 4].try_into().expect("4 bytes")));
    let (header_size, inner_size, json_size) = (le(4), le(8), le(12));
    if le(0) != 4
        || json_size > ASAR_HEADER_MAX
        || json_size + 8 > header_size
        || inner_size + 4 > header_size
        || json_size + 4 > inner_size
        || 16 + json_size > file_size
        || 8 + header_size > file_size
    {
        return Err("not an asar archive".into());
    }
    let mut js = vec![0u8; json_size as usize];
    f.seek(SeekFrom::Start(16)).and_then(|_| f.read_exact(&mut js)).map_err(|e| e.to_string())?;
    #[derive(Deserialize)]
    struct Header {
        #[serde(default)]
        files: HashMap<String, Entry>,
    }
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Entry {
        #[serde(deserialize_with = "super::nul")]
        size: i64,
        #[serde(deserialize_with = "super::nul")]
        offset: String,
        #[serde(deserialize_with = "super::nul")]
        unpacked: bool,
        files: Option<serde_json::Value>,
    }
    let header: Header = serde_json::from_slice(&js).map_err(|e| e.to_string())?;
    let e = match header.files.get(name) {
        Some(e) if e.files.is_none() => e,
        _ => return Err(format!("no {name} in the archive")),
    };
    if e.size < 0 || e.size as u64 > PACKAGE_MAX {
        return Err(format!("{name} is {} bytes", e.size));
    }
    if e.unpacked {
        return read_small(&aide_base::paths::join(&[&format!("{archive}.unpacked"), name]))
            .ok_or_else(|| format!("no {name} beside the archive"));
    }
    let off = e.offset.parse::<i64>().ok().filter(|o| *o >= 0).map(|o| o as u64);
    let Some(off) = off.filter(|o| 8 + header_size + o + e.size as u64 <= file_size) else {
        return Err(format!("{name}'s offset {}", super::go_quote(&e.offset)));
    };
    let mut b = vec![0u8; e.size as usize];
    f.seek(SeekFrom::Start(8 + header_size + off)).and_then(|_| f.read_exact(&mut b)).map_err(|e| e.to_string())?;
    Ok(b)
}

#[cfg(all(test, unix))] // its agents are shell scripts, reached by links
mod tests;

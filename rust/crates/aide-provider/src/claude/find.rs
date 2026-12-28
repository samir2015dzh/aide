//! Finding Claude Code (claude.go's binary and the desktop app's copies of
//! it): on the PATH, where its installers put it, or the newest copy the
//! Claude desktop app keeps for itself (macOS; Windows by the rule its
//! folders follow).

use std::path::{Path, PathBuf};

use crate::proc::executable;
use crate::{look_path, search_path};

/// The folders the desktop app and its CLI are looked for in: the user's
/// home, and on Windows %APPDATA% and %LOCALAPPDATA% ("" elsewhere).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UserDirs {
    pub home: String,
    pub app_data: String,
    pub local_app_data: String,
}

impl UserDirs {
    /// This user's (Go's os.UserHomeDir and os.Getenv).
    pub fn from_env() -> UserDirs {
        let var = |k: &str| std::env::var(k).unwrap_or_default();
        let home = if cfg!(windows) { var("USERPROFILE") } else { var("HOME") };
        UserDirs { home, app_data: var("APPDATA"), local_app_data: var("LOCALAPPDATA") }
    }
}

fn join(base: &str, parts: &[&str]) -> String {
    let mut p = PathBuf::from(base);
    for x in parts {
        p.push(x);
    }
    p.to_string_lossy().into_owned()
}

/// `binary`: the CLI found on the PATH (without the app's aliases), where
/// its installers put it, or the desktop app's copy.
pub(super) fn binary(path_env: &str, d: &UserDirs) -> String {
    let home = &d.home;
    let extra = vec![
        join(home, &[".local", "bin", "claude"]),
        join(home, &[".claude", "local", "claude"]),
        "/opt/homebrew/bin/claude".to_string(),
        "/usr/local/bin/claude".to_string(),
        desktop_cli(home),
        windows_desktop_cli(&d.app_data, &d.local_app_data),
        running_cli(&running_executables("claude.exe")),
    ];
    look_path("claude", &without_app_aliases(&search_path(path_env)), &extra)
}

fn list_sep() -> char {
    if cfg!(windows) { ';' } else { ':' }
}

fn base(p: &str) -> String {
    Path::new(p).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

/// `withoutAppAliases`: path without Windows' app execution aliases
/// (%LOCALAPPDATA%\Microsoft\WindowsApps): the Claude desktop app puts a
/// Claude.exe there that starts the app, not Claude Code.
pub(super) fn without_app_aliases(path: &str) -> String {
    if path.is_empty() {
        return String::new();
    }
    let keep: Vec<&str> = path
        .split(list_sep())
        .filter(|d| {
            let p = Path::new(d.trim_matches('"'));
            let parent = p.parent().map(|q| q.to_string_lossy().into_owned()).unwrap_or_default();
            !base(&p.to_string_lossy()).eq_ignore_ascii_case("WindowsApps")
                || !base(&parent).eq_ignore_ascii_case("Microsoft")
        })
        .collect();
    keep.join(&list_sep().to_string())
}

/// `runningCLI`: the first of the claude.exe programs running now that is
/// Claude Code, not the Claude desktop app.
pub(super) fn running_cli(running: &[String]) -> String {
    for p in running {
        if is_desktop_app(p) {
            continue;
        }
        if executable(p) {
            return p.clone();
        }
    }
    String::new()
}

/// `provider.RunningExecutables`: the programs of that name running now.
/// Windows only, and M6's: none here.
pub(super) fn running_executables(_name: &str) -> Vec<String> {
    Vec::new()
}

/// `provider.WindowsStorePackages`: the Store packages registered for this
/// user. Windows only, and M6's: none here.
pub(super) fn windows_store_packages() -> Vec<String> {
    Vec::new()
}

/// `provider.StorePackageNamed`: one of packages (full names,
/// Name_Version_Arch_ResourceId_PublisherId) is an app's main package
/// (no resource id) named one of names, without case.
pub(super) fn store_package_named(packages: &[String], names: &[&str]) -> bool {
    packages.iter().any(|p| {
        let f: Vec<&str> = p.split('_').collect();
        f.len() == 5 && f[3].is_empty() && names.iter().any(|n| f[0].eq_ignore_ascii_case(n))
    })
}

/// The entries of dir, sorted by name (Go's Glob of `dir/*`).
fn children(dir: &str) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<String> = rd.flatten().map(|e| e.path().to_string_lossy().into_owned()).collect();
    out.sort();
    out
}

/// The folders in dir, sorted by name (os.ReadDir's IsDir: a link is no
/// folder).
fn subdirs(dir: &str) -> Vec<(String, String)> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<(String, String)> = rd
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path().to_string_lossy().into_owned()))
        .collect();
    out.sort();
    out
}

/// `versionKey`: a version's numbers, each not a number 0.
pub(super) fn version_key(v: &str) -> Vec<i64> {
    v.split('.').map(|s| s.parse::<i64>().unwrap_or(0)).collect()
}

fn newest_first(dirs: &mut [String]) {
    dirs.sort_by_key(|a| std::cmp::Reverse(version_key(&base(a))));
}

/// `desktopCLI`: the newest Claude Code the Claude desktop app keeps for
/// itself (macOS):
/// Claude/claude-code/<version>/<build>/claude.app/Contents/MacOS/claude.
pub(super) fn desktop_cli(home: &str) -> String {
    if home.is_empty() {
        return String::new();
    }
    let mut dirs = children(&join(home, &["Library", "Application Support", "Claude", "claude-code"]));
    newest_first(&mut dirs);
    for d in dirs {
        let bins: Vec<String> =
            children(&d).iter().map(|b| join(b, &["claude.app", "Contents", "MacOS", "claude"])).collect();
        let p = look_path("claude", "", &bins);
        if !p.is_empty() {
            return p;
        }
    }
    String::new()
}

/// `windowsDesktopCLI`: the newest Claude Code the Claude desktop app
/// keeps for itself on Windows: claude-code\<version>\claude.exe, some
/// versions with a <build> folder between, in a claude-code folder at most
/// two folders down one of windows_roots. "" when none has one (or not
/// Windows: the variables are unset there).
pub(super) fn windows_desktop_cli(app_data: &str, local_app_data: &str) -> String {
    let mut dirs = Vec::new();
    for root in windows_roots(app_data, local_app_data) {
        for code in code_dirs(&root) {
            dirs.extend(children(&code));
        }
    }
    newest_first(&mut dirs);
    for d in dirs {
        let mut bins = vec![join(&d, &["claude.exe"])];
        bins.extend(children(&d).iter().map(|b| join(b, &["claude.exe"])));
        let p = look_path("claude", "", &bins);
        if !p.is_empty() {
            return p;
        }
    }
    String::new()
}

/// `windowsRoots`: the folders the Claude desktop app may keep its data in
/// on Windows: those whose name begins with Claude (any case) in
/// %APPDATA%, in %LOCALAPPDATA%, and, for the MSIX package whose folders
/// are redirected, in %LOCALAPPDATA%\Packages\Claude_*\LocalCache\{Roaming,Local}.
pub(super) fn windows_roots(app_data: &str, local_app_data: &str) -> Vec<String> {
    let mut parents = Vec::new();
    if !app_data.is_empty() {
        parents.push(app_data.to_string());
    }
    if !local_app_data.is_empty() {
        parents.push(local_app_data.to_string());
        let pkgs = join(local_app_data, &["Packages"]);
        let mut found = named_like(&pkgs, "claude_");
        found.extend(named_like(&pkgs, "anthropicpbc.claude_"));
        for pkg in found {
            parents.push(join(&pkg, &["LocalCache", "Roaming"]));
            parents.push(join(&pkg, &["LocalCache", "Local"]));
        }
    }
    parents.iter().flat_map(|p| named_like(p, "claude")).collect()
}

/// `namedLike`: the folders in dir whose name begins with prefix, without
/// case.
pub(super) fn named_like(dir: &str, prefix: &str) -> Vec<String> {
    subdirs(dir).into_iter().filter(|(n, _)| n.to_lowercase().starts_with(prefix)).map(|(_, p)| p).collect()
}

/// `codeDirs`: the folders named claude-code (any case; not
/// claude-code-vm and the like) in root or at most two folders below it.
fn code_dirs(root: &str) -> Vec<String> {
    folders_named(root, "claude-code")
}

/// `foldersNamed`: the folders named name (any case) in root or at most
/// two folders below it.
pub(super) fn folders_named(root: &str, name: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut level = vec![root.to_string()];
    for _ in 0..=2 {
        if level.is_empty() {
            break;
        }
        let mut next = Vec::new();
        for d in &level {
            for (n, p) in subdirs(d) {
                if n.eq_ignore_ascii_case(name) {
                    out.push(p);
                } else {
                    next.push(p);
                }
            }
        }
        level = next;
    }
    out
}

/// `windowsApp`: the Claude desktop app is installed on Windows though it
/// has not fetched Claude Code yet, as its program says, not its data
/// (which its uninstall leaves behind): the installer's claude.exe in
/// %LOCALAPPDATA%\AnthropicClaude, its MSIX package's folder in
/// %LOCALAPPDATA%\Packages or its package registered, or the app running.
pub(super) fn windows_app(app_data: &str, local_app_data: &str, running: &[String], packages: &[String]) -> bool {
    let _ = app_data;
    if running.iter().any(|p| is_desktop_app(p)) || store_package_named(packages, &["Claude", "AnthropicPBC.Claude"]) {
        return true;
    }
    if local_app_data.is_empty() {
        return false;
    }
    if std::fs::metadata(join(local_app_data, &["AnthropicClaude", "claude.exe"])).is_ok_and(|m| m.is_file()) {
        return true;
    }
    let pkgs = join(local_app_data, &["Packages"]);
    !named_like(&pkgs, "claude_").is_empty() || !named_like(&pkgs, "anthropicpbc.claude_").is_empty()
}

/// `isDesktopApp`: the program at p is the Claude desktop app itself, not
/// Claude Code: an Electron app (resources\app.asar beside it), its
/// installer's folder (AnthropicClaude), or run from WindowsApps (its MSIX
/// package, or the alias of it).
pub(super) fn is_desktop_app(p: &str) -> bool {
    let lower = p.replace('\\', "/").to_lowercase();
    if lower.contains("/windowsapps/") || lower.contains("/anthropicclaude/") {
        return true;
    }
    let dir = Path::new(p).parent().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
    std::fs::metadata(join(&dir, &["resources", "app.asar"])).is_ok()
}

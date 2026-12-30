//! Putting a release's programs in place of the ones there, and putting
//! those back.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use aide_base::{flock, legacy};

use crate::release::{fetch, sha256};
use crate::state::write_synced;
use crate::{Release, Updates};

/// `Programs`: the programs an update replaces, where they are (Windows:
/// with aidedw, the windowless aided its service runs).
#[cfg(not(windows))]
pub const PROGRAMS: &[&str] = &["aided", "aide"];
#[cfg(windows)]
pub const PROGRAMS: &[&str] = &["aided.exe", "aidedw.exe", "aide.exe"];

/// name's base and its extension (.exe or none).
fn split(name: &str) -> (&str, &str) {
    let base = name.strip_suffix(".exe").unwrap_or(name);
    (base, &name[base.len()..])
}

/// `legacyOf`: the name name had before the rename, "" for none: what the
/// services, logon tasks and agents' hooks of an installation from before it
/// run. Where one is in the programs' folder, it is kept up to date as a link
/// to the program (on Windows a copy of it); none is made where there was
/// none.
pub(crate) fn legacy_of(name: &str) -> String {
    let (base, ext) = split(name);
    let old = match base {
        "aided" => legacy::DAEMON,
        "aidedw" => legacy::DAEMON_WINDOWLESS,
        "aide" => legacy::CLI,
        _ => return String::new(),
    };
    format!("{old}{ext}")
}

fn exists(path: &Path) -> bool {
    path.metadata().is_ok()
}

/// `present`: whether the program name is in dir, under its name or the one
/// it had: a program from before the rename is updated to its new name.
fn present(dir: &Path, name: &str) -> bool {
    let old = legacy_of(name);
    exists(&dir.join(name)) || (!old.is_empty() && exists(&dir.join(old)))
}

/// `placeLegacy`: makes each of names' old names that is in dir the program
/// again: a link to it, or on Windows a copy, the running one renamed aside
/// first.
pub(crate) fn place_legacy(dir: &Path, names: &[&str]) -> io::Result<()> {
    for name in names {
        let old = legacy_of(name);
        let path = dir.join(&old);
        if old.is_empty() || path.symlink_metadata().is_err() {
            continue;
        }
        #[cfg(unix)]
        {
            if std::fs::read_link(&path).is_ok_and(|t| t == Path::new(name)) {
                continue;
            }
            let tmp = sibling(dir, &old, "link");
            let _ = std::fs::remove_file(&tmp);
            std::os::unix::fs::symlink(name, &tmp)?;
            std::fs::rename(&tmp, &path)?;
        }
        #[cfg(not(unix))]
        {
            let body = std::fs::read(dir.join(name))?;
            let prev = previous_path(dir, &old);
            for o in numbered(&prev) {
                let _ = std::fs::remove_file(o);
            }
            std::fs::rename(&path, now_numbered(&prev))?;
            write_synced(&path, &body, 0o755)?; // (工单 #239, found with I-05)
        }
    }
    Ok(())
}

/// `herLeftovers`: what versions with Her placed beside aided: her, Her's
/// kernel, and the folders beside her (her console, her computer use, her
/// PDF worker), with what an update kept of each as its previous. Aide no
/// longer has Her: an update removes them (docs/machine-updates.md).
const HER_LEFTOVERS: &[&str] = &["her", "her.exe", "her-console", "her-computer", "her-pdf"];

/// `removeHerLeftovers`: removes them from dir. One that runs (an old her
/// on Windows) stays until the next update.
fn remove_her_leftovers(dir: &Path) {
    for name in HER_LEFTOVERS {
        for p in [dir.join(name), previous_path(dir, name), new_path(dir, name)] {
            if std::fs::remove_file(&p).is_err() {
                let _ = std::fs::remove_dir_all(&p);
            }
        }
    }
}

/// `asset`: a program's file in a release: aided-linux-arm64,
/// aided-windows-amd64.exe.
pub(crate) fn asset(name: &str) -> String {
    let (base, ext) = split(name);
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        os => os,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        a => a,
    };
    format!("{base}-{os}-{arch}{ext}")
}

/// `newPath` and `previousPath`: where a program's next and last versions
/// wait beside it, keeping its extension (Windows runs .exe files only).
pub(crate) fn new_path(dir: &Path, name: &str) -> PathBuf {
    sibling(dir, name, "new")
}

pub(crate) fn previous_path(dir: &Path, name: &str) -> PathBuf {
    sibling(dir, name, "previous")
}

fn sibling(dir: &Path, name: &str, what: &str) -> PathBuf {
    let (base, ext) = split(name);
    dir.join(format!(".{base}.{what}{ext}"))
}

/// The files at path with a number after it (Windows, where a program that
/// runs is moved aside and stays).
fn numbered(path: &Path) -> Vec<PathBuf> {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else { return Vec::new() };
    let start = format!("{}.", name.to_string_lossy());
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut all: Vec<PathBuf> =
        entries.flatten().filter(|e| e.file_name().to_string_lossy().starts_with(&start)).map(|e| e.path()).collect();
    all.sort();
    all
}

fn now_numbered(path: &Path) -> PathBuf {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
    PathBuf::from(format!("{}.{nanos}", path.display()))
}

/// One program's replacement, to undo.
struct Step {
    name: &'static str,
    /// Where the old one went.
    aside: Option<PathBuf>,
    /// The alias removed: what it linked to.
    alias: Option<PathBuf>,
    /// The new one is in place.
    placed: bool,
}

impl Updates {
    /// `Dir`: the folder of the running program, which an update writes.
    pub fn dir(&self) -> Result<PathBuf, String> {
        let exe = self.build.executable.clone().map_err(|e| e.to_string())?;
        let exe =
            aide_base::paths::real(&exe).map_err(|e| aide_base::gofile::path_error("lstat", &exe, e).to_string())?;
        if exe.to_string_lossy().contains(".app/Contents/") {
            return Err("this aided is part of the Aide app, which updates itself".into());
        }
        // The Windows app copies its programs into the folder install.ps1
        // uses, and updates them itself (docs/windows.md §6.2).
        if let Some(local) = &self.build.local_app_data
            && exists(&local.join("AideApp").join("Update.exe"))
        {
            return Err("this aided is the Aide app's, which updates it".into());
        }
        Ok(exe.parent().map(Path::to_path_buf).unwrap_or_default())
    }

    /// `Install`: puts r's programs in dir over the ones there, keeping each
    /// old one as .<name>.previous. Each new program must start and say r's
    /// version before any is replaced. On Windows a running program can't be
    /// replaced, only renamed: the old one moves aside instead. Once they are
    /// in place, what versions with Her left in dir goes.
    pub async fn install(&self, dir: &Path, r: &Release) -> Result<Vec<&'static str>, String> {
        let _lock = self.lock()?;
        let names: Vec<&'static str> = PROGRAMS.iter().copied().filter(|n| present(dir, n)).collect();
        if names.is_empty() {
            return Err(format!("no Aide programs in {}", dir.display()));
        }
        // Whatever ends this early, by an error or given up, leaves none of
        // the new programs behind.
        let _new = RemoveNew { dir, names: names.clone() };
        for name in &names {
            self.download(dir, name, r).await?;
        }
        // Each program is replaced, or, when one can't be, the ones before it
        // go back too: no mix of versions is left (工单 #297).
        let mut steps = Vec::new();
        for name in &names {
            let (step, r) = self.replace(dir, name);
            steps.push(step);
            if let Err(e) = r {
                undo(dir, &steps);
                return Err(format!("{name} not replaced, the programs are as they were: {e}"));
            }
        }
        remove_her_leftovers(dir);
        place_legacy(dir, &names).map_err(|e| format!("updated, but not the programs' old names: {e}"))?;
        Ok(names)
    }

    fn lock(&self) -> Result<flock::Lock, String> {
        flock::acquire(self.data_dir.join("update")).map_err(|_| "another update is running".to_string())
    }

    fn replace(&self, dir: &Path, name: &'static str) -> (Step, io::Result<()>) {
        let path = dir.join(name);
        let mut st = Step { name, aside: None, alias: None, placed: false };
        // An alias under its new name (a link to the old file) gives way to
        // the program itself only once every download is verified.
        if path.symlink_metadata().is_ok_and(|m| m.file_type().is_symlink()) {
            let old = legacy_of(name);
            if !old.is_empty() && exists(&dir.join(old)) {
                st.alias = std::fs::read_link(&path).ok();
                let _ = std::fs::remove_file(&path);
            }
        }
        let prev = previous_path(dir, name);
        let _ = std::fs::remove_file(&prev);
        let mut r = Ok(());
        if !exists(&path) {
            // Only under its old name until now: nothing to move aside.
        } else if cfg!(windows) {
            for o in numbered(&prev) {
                let _ = std::fs::remove_file(o); // unless it runs
            }
            // The one before may still run (the service's supervisor): it
            // stays, and this one moves beside it.
            let beside = now_numbered(&prev);
            r = match std::fs::rename(&path, &prev) {
                Ok(()) => {
                    st.aside = Some(prev);
                    Ok(())
                }
                Err(_) => std::fs::rename(&path, &beside).map(|()| st.aside = Some(beside)),
            };
        } else {
            // No hard links here (a file system without them): a copy, or no
            // previous to go back to, and no update.
            r = self
                .link(&path, &prev)
                .or_else(|_| std::fs::read(&path).and_then(|body| write_synced(&prev, &body, 0o755)));
            if r.is_ok() {
                st.aside = Some(prev); // path keeps the old one until the rename
            } else {
                let _ = std::fs::remove_file(&prev);
            }
        }
        if r.is_ok() {
            r = std::fs::rename(new_path(dir, name), &path);
            st.placed = r.is_ok();
        }
        (st, r)
    }

    fn link(&self, from: &Path, to: &Path) -> io::Result<()> {
        if self.build.no_hard_links {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        std::fs::hard_link(from, to)
    }

    /// `download`: puts name's next version beside it, checked.
    async fn download(&self, dir: &Path, name: &str, r: &Release) -> Result<(), String> {
        let file = asset(name);
        let want = r.sums.get(&file).ok_or_else(|| format!("{file} is not in the release's signed checksum list"))?;
        let url = format!("{}/download/v{}/{file}", self.build.releases, r.version);
        let body = fetch(&url, 512 << 20).await?;
        if sha256(&body) != *want {
            return Err(format!("{file} does not match its checksum"));
        }
        let tmp = new_path(dir, name);
        write_synced(&tmp, &body, 0o755).map_err(|e| {
            format!("cannot write {}: {}", dir.display(), aide_base::gofile::path_error("open", &tmp, e))
        })?;
        match version_of(&tmp).await {
            Ok(v) if v == r.version => Ok(()),
            Ok(v) => Err(format!("the downloaded {name} does not start as {}: it says {v:?}", r.version)),
            Err(e) => Err(format!("the downloaded {name} does not start as {}: {e}", r.version)),
        }
    }

    /// `restore`: puts back in dir each program's previous version, the one
    /// that says version: .<name>.previous, or on Windows one moved beside it
    /// with a number (install). The running program is moved aside on
    /// Windows, which can't replace it. Nothing changes unless each program
    /// has one.
    pub(crate) async fn restore(&self, dir: &Path, version: &str) -> Result<(), String> {
        let _lock = self.lock()?;
        let mut back: HashMap<&str, PathBuf> = HashMap::new();
        let mut names: Vec<&str> = Vec::new();
        for &name in PROGRAMS {
            if !exists(&dir.join(name)) {
                continue;
            }
            let prev = previous_path(dir, name);
            for p in std::iter::once(prev.clone()).chain(numbered(&prev)) {
                if version_of(&p).await.is_ok_and(|v| v == version) {
                    back.insert(name, p);
                    break;
                }
            }
            if !back.contains_key(name) {
                return Err(format!("no previous {name} that is {version}"));
            }
            names.push(name);
        }
        if names.is_empty() {
            return Err(format!("no Aide programs in {}", dir.display()));
        }
        for name in &names {
            let path = dir.join(name);
            if cfg!(windows) {
                let aside = sibling(dir, name, "failed");
                let _ = std::fs::remove_file(&aside); // unless it runs
                std::fs::rename(&path, &aside)
                    .or_else(|_| std::fs::rename(&path, now_numbered(&aside)))
                    .map_err(|e| e.to_string())?;
            }
            std::fs::rename(&back[name], &path).map_err(|e| e.to_string())?;
        }
        place_legacy(dir, &names).map_err(|e| e.to_string())
    }
}

/// Puts back what steps replaced, the last first.
fn undo(dir: &Path, steps: &[Step]) {
    for st in steps.iter().rev() {
        let path = dir.join(st.name);
        if st.placed {
            let _ = std::fs::rename(&path, new_path(dir, st.name));
        }
        if let Some(aside) = &st.aside {
            let _ = std::fs::rename(aside, &path);
        } else if let Some(alias) = &st.alias {
            #[cfg(unix)]
            let _ = std::os::unix::fs::symlink(alias, &path);
            #[cfg(windows)]
            let _ = std::os::windows::fs::symlink_file(alias, &path);
        }
    }
}

struct RemoveNew<'a> {
    dir: &'a Path,
    names: Vec<&'static str>,
}

impl Drop for RemoveNew<'_> {
    fn drop(&mut self) {
        for n in &self.names {
            let _ = std::fs::remove_file(new_path(self.dir, n));
        }
    }
}

/// `versionOf`: the version the program at path says it is. It runs in a
/// group of its own, killed at the time limit, and waiting stops soon after
/// it is gone though a process it left holds the output (工单 #239, I-02's
/// kind).
pub(crate) async fn version_of(path: &Path) -> Result<String, String> {
    version_within(path, Duration::from_secs(30)).await
}

pub(crate) async fn version_within(path: &Path, limit: Duration) -> Result<String, String> {
    let bin = path.to_string_lossy().into_owned();
    let mut tries = 0;
    loop {
        let until = tokio::time::sleep(limit);
        let args = ["version".to_string()];
        let keep = aide_provider::Keep::All;
        let (out, ended) = aide_provider::run_command_until(&bin, &args, "", None, keep, until).await;
        return match out.result {
            _ if ended => Err("it did not end in time".into()),
            Ok(()) => Ok(String::from_utf8_lossy(&out.stdout).trim().to_string()),
            // Just written, it can still be open for writing in a process
            // another thread is starting (ETXTBSY), for as long as that takes.
            Err(e) if tries < 20 && e.to_string().contains("text file busy") => {
                tries += 1;
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
            Err(e) => Err(e.to_string()),
        };
    }
}

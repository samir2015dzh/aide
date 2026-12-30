//! `bridge_offline.go` (Go's dshnative): why the plugin does not answer
//! (工单 #307). Installed and silent is not one state: DSH Desktop may be
//! closed, or run since before the plugin was put in, or run with a plugin
//! that does not come up (one too old for that DSH). Restarting DSH Desktop
//! mends only the second, so it is said only on evidence of it: a plugin on
//! disk newer than DSH Desktop's process.

use std::path::Path;
use std::time::{Duration, SystemTime};

use crate::dshbridge::ERR_NOT_RUNNING;
use crate::dshbridgeinstall::{bridge_installed, last_install, read_json};

/// `Offline`: why a plugin recorded as installed does not answer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Offline {
    /// Whether DSH Desktop runs can't be told here.
    #[default]
    Unknown,
    /// DSH Desktop does not run. Nothing is wrong with the plugin.
    Closed,
    /// Installed since DSH Desktop started, which loads it when it starts again.
    Restart,
    /// DSH Desktop started, or the plugin last answered, only a moment ago.
    Starting,
    /// DSH Desktop runs, started with this plugin installed, and the plugin
    /// has not answered for long: it does not come up.
    Silent,
}

/// `silentAfter`: how long DSH Desktop may run without its plugin
/// answering before the plugin is taken not to come up
/// (AIDE_DSH_SILENT_AFTER, a Go duration, for tests).
const SILENT_AFTER: Duration = Duration::from_secs(120);
/// `freshInstall`: where DSH Desktop's process can't be seen, how long
/// after an install the plugin is taken to wait for a restart.
const FRESH_INSTALL: Duration = Duration::from_secs(600);

/// `desktopNames`: DSH Desktop's program's names.
const DESKTOP_NAMES: &[&str] = &["DSH Desktop", "DeepSeek Harness"];

// A test's own DesktopStarted.
#[cfg(test)]
thread_local! {
    pub(crate) static DESKTOP_STARTED: std::cell::Cell<Option<(Option<SystemTime>, bool)>> =
        const { std::cell::Cell::new(None) };
}

/// `DesktopStarted`: when the DSH Desktop running now started (None: it
/// does not run), and whether that can be told. One that runs aided names
/// a stand-in's program in AIDE_DSH_DESKTOP_APP, so it sees neither the
/// computer's own DSH Desktop nor another test's.
pub fn desktop_started() -> (Option<SystemTime>, bool) {
    #[cfg(test)]
    if let Some(v) = DESKTOP_STARTED.get() {
        return v;
    }
    match std::env::var("AIDE_DSH_DESKTOP_APP") {
        Ok(app) if !app.is_empty() => aide_provider::running_app(&[&app]),
        _ => aide_provider::running_app(DESKTOP_NAMES),
    }
}

/// `Plugin`: the plugin as DSH Desktop's profile has it on disk.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plugin {
    /// The profile names it, or, where the profile can't be read, it ran
    /// there or DSH reported it installed.
    pub installed: bool,
    /// Version on disk, "" when it can't be read.
    pub version: String,
    /// When it was put there; None when nothing says.
    pub at: Option<SystemTime>,
}

/// `InstalledPlugin`: the plugin DSH Desktop's profile has.
pub fn installed_plugin(home: &str) -> Plugin {
    let profile = Path::new(home).join("profiles").join("desktop");
    let mut p = Plugin { installed: bridge_installed(home), ..Default::default() };
    let (_, rep) = last_install(home);
    if !p.installed && std::fs::metadata(profile.join("package.json")).is_err() {
        p.installed = rep.as_ref().is_some_and(|r| r.ok);
    }
    if !p.installed {
        return p;
    }
    let scope = profile.join("node_modules").join("@aide");
    let dir = scope.join("dsh-bridge");
    #[derive(serde::Deserialize, Default)]
    #[serde(default)]
    struct Pkg {
        version: String,
    }
    if let Ok(pkg) = read_json::<Pkg>(&dir.join("package.json")) {
        p.version = pkg.version;
        // When the package manager put it there: its folder (or the link to
        // it) and the one that lists it, not the files in it.
        for f in [&scope, &dir] {
            if let Ok(m) = std::fs::symlink_metadata(f).and_then(|m| m.modified())
                && p.at.is_none_or(|at| m > at)
            {
                p.at = Some(m);
            }
        }
    } else if let Some(r) = rep.filter(|r| r.ok) {
        p.at = crate::parse_go_time(&r.at).filter(|t| *t > SystemTime::UNIX_EPOCH);
    }
    p
}

fn after(a: Option<SystemTime>, b: Option<SystemTime>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a > b,
        (Some(_), None) => true,
        _ => false,
    }
}

/// `WhyOffline`: why the plugin p, installed, does not answer now. heard
/// is when it last did (None: not since aided started).
pub fn why_offline(p: &Plugin, heard: Option<SystemTime>, now: SystemTime) -> Offline {
    let (started, known) = desktop_started();
    let since = if after(heard, started) { heard } else { started };
    let since_d = |t: Option<SystemTime>| now.duration_since(t.unwrap_or(SystemTime::UNIX_EPOCH)).unwrap_or_default();
    if known && started.is_none() {
        return Offline::Closed;
    }
    if known && after(p.at, started) {
        return Offline::Restart;
    }
    if known && since_d(since) < silent() {
        return Offline::Starting;
    }
    if known {
        return Offline::Silent;
    }
    if after(p.at, heard) && since_d(p.at) < FRESH_INSTALL {
        return Offline::Restart;
    }
    Offline::Unknown
}

fn silent() -> Duration {
    std::env::var("AIDE_DSH_SILENT_AFTER")
        .ok()
        .and_then(|s| crate::notify::parse_go_duration(&s))
        .unwrap_or(SILENT_AFTER)
}

/// `OfflineError.Error`: ErrBridgeNotRunning with why, and what to do.
pub fn offline_text(why: Offline) -> String {
    match why {
        Offline::Closed => "DSH Desktop is not running: open it".into(),
        Offline::Restart => {
            "the Aide plugin was installed after DSH Desktop started: restart DSH Desktop to load it".into()
        }
        Offline::Starting => "the Aide plugin in DSH Desktop does not answer yet: DSH Desktop just started, or just let it go; try again in a minute or two".into(),
        Offline::Silent => "DSH Desktop runs, but its Aide plugin does not come up; it may be too old for this DSH, and restarting does not help: reinstall it (Connect page, or `aided dsh-bridge prepare`), and check it is on in DSH Desktop's Plugins page".into(),
        Offline::Unknown => format!(
            "{ERR_NOT_RUNNING}; if DSH Desktop is open, reinstall the plugin (Connect page, or `aided dsh-bridge prepare`)"
        ),
    }
}

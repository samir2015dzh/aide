//! Aide updating itself (工单 #320 S1; internal/update): newer releases
//! installed over the programs in place, for `aided update`, `aide update`,
//! the owner's devices and aided's background updater
//! (docs/machine-updates.md). Go's programs install these, and these Go's:
//! the releases, the files kept beside the programs and the state are the
//! same.

mod background;
mod command;
mod install;
mod release;
mod remote;
mod semver;
mod state;
#[cfg(test)]
mod tests;
mod verify;

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

pub use install::PROGRAMS;
pub use release::Release;
pub use remote::{Asked, Busy, Remote, Status};
pub use state::State;

/// Where aided logs: a level, a message and its attributes (aide-machine's
/// `Log`).
pub type Log = Arc<dyn Fn(&str, &str, &[(&str, String)]) + Send + Sync>;

/// The release signing key, scripts/release-pubkey.pem as base64 DER.
const PUBLIC_KEY: &str = "MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEzD/o6QtTf/uoNlaxWkJ9d/wLLUMGMmUzv8882oxECt9fQtjjhZqDaRuq6w1x4fz5tNHzpwE6nTRZUitMp7VkuA==";

/// What a build is made with. Only a test's build has others than a
/// release's, given as it is compiled: nothing on the computer it runs on
/// changes them.
#[derive(Clone)]
struct Build {
    /// Where the releases are.
    releases: String,
    public_key: String,
    /// When set, replaces every wait of the background updater.
    interval: Option<Duration>,
    /// How long a background update's new version has to connect. Ten times
    /// the minute `aided update` waits (command.rs), which only waits for the
    /// new version to answer: this also covers opening and migrating a large
    /// store and the relay link's retries (at most 10 s apart). A version
    /// that cannot come up leaves the machine offline about this long.
    verify_within: Duration,
    /// A pending update's version notes in the state when it was last seen
    /// running: as it starts, then every so often while it waits to connect.
    seen_every: Duration,
    /// How often a waiting update looks whether the sessions ended.
    idle_every: Duration,
    /// How long aided answers before it exits for its service.
    restart_after: Duration,
    /// The running program.
    executable: Result<PathBuf, String>,
    /// %LOCALAPPDATA%, on Windows.
    local_app_data: Option<PathBuf>,
    /// The programs' folder has no hard links (tests).
    no_hard_links: bool,
}

/// Seconds given as a test build is compiled.
fn seconds(given: Option<&str>) -> Option<Duration> {
    given.and_then(|s| s.parse().ok()).map(Duration::from_secs_f64)
}

impl Build {
    fn this() -> Build {
        Build {
            releases: option_env!("AIDE_UPDATE_RELEASES")
                .unwrap_or("https://github.com/samir2015dzh/aide/releases")
                .into(),
            public_key: option_env!("AIDE_UPDATE_PUBLIC_KEY").unwrap_or(PUBLIC_KEY).into(),
            interval: seconds(option_env!("AIDE_UPDATE_TEST_INTERVAL")),
            verify_within: seconds(option_env!("AIDE_UPDATE_VERIFY_WITHIN")).unwrap_or(Duration::from_secs(600)),
            seen_every: Duration::from_secs(60),
            idle_every: Duration::from_secs(10),
            restart_after: Duration::from_secs(1),
            executable: executable(),
            local_app_data: cfg!(windows).then(|| std::env::var_os("LOCALAPPDATA")).flatten().map(PathBuf::from),
            no_hard_links: false,
        }
    }
}

/// `os.Executable`: where the running program was when this was first
/// asked, which aided does as it starts: once an update has replaced it,
/// Linux no longer says.
fn executable() -> Result<PathBuf, String> {
    static EXE: OnceLock<Result<PathBuf, String>> = OnceLock::new();
    EXE.get_or_init(|| {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        Ok(match exe.to_str().and_then(|p| p.strip_suffix(" (deleted)")) {
            Some(p) if !exe.exists() => PathBuf::from(p),
            _ => exe,
        })
    })
    .clone()
}

/// The updates of the Aide at version current that keeps its data in
/// data_dir.
pub struct Updates {
    data_dir: PathBuf,
    current: String,
    log: Option<Log>,
    build: Build,
}

impl Updates {
    pub fn new(data_dir: &Path, current: &str, log: Option<Log>) -> Updates {
        Updates { data_dir: data_dir.into(), current: current.into(), log, build: Build::this() }
    }

    /// `Load`: the state.
    pub fn load(&self) -> State {
        state::load(&self.data_dir)
    }

    /// `Edit`: changes the state.
    pub fn edit(&self, f: impl FnOnce(&mut State)) -> io::Result<()> {
        state::edit(&self.data_dir, f)
    }

    /// edit, where not being able to is only worth a line in the log: the
    /// next edit tries again.
    fn keep(&self, f: impl FnOnce(&mut State)) {
        if let Err(e) = self.edit(f) {
            self.say("WARN", "keeping the update's state", &[("err", &e.to_string())]);
        }
    }

    fn say(&self, level: &str, msg: &str, args: &[(&str, &str)]) {
        if let Some(log) = &self.log {
            let args: Vec<(&str, String)> = args.iter().map(|(k, v)| (*k, v.to_string())).collect();
            log(level, msg, &args);
        }
    }
}

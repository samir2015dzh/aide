//! The PATH and environment a new terminal of the user's would have (Go's
//! `internal/shellenv`): the login shell's on Unix, where launchd and
//! systemd start daemons with a minimal PATH that misses user-installed
//! CLIs, and none of what ~/.profile exports; the registry's PATH on
//! Windows.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

#[cfg(unix)]
mod unix;
#[cfg(unix)]
use unix as sys;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as sys;

pub use sys::{on_user_path, source};

/// How long a failed read is kept before the next call reads again.
const RETRY_AFTER: Duration = Duration::from_secs(60);

/// What bounds the login shell, in milliseconds (a test may shorten it).
static TIMEOUT_MS: AtomicU64 = AtomicU64::new(10_000);

#[cfg_attr(windows, allow(dead_code))]
fn timeout() -> Duration {
    Duration::from_millis(TIMEOUT_MS.load(Ordering::Relaxed))
}

#[derive(Default)]
struct State {
    path: String,
    /// The login shell's variables but PATH.
    login: Vec<String>,
    /// Why the login shell's PATH could not be read; "" once it was.
    problem: String,
    read_at: Option<Instant>,
}

/// Held while the login shell runs; STATE only while the state is read
/// or set: last_problem, and the login variables environ adds, do not
/// wait for the shell (工单 #239 I-02).
static READING: Mutex<()> = Mutex::new(());
static STATE: Mutex<State> =
    Mutex::new(State { path: String::new(), login: Vec::new(), problem: String::new(), read_at: None });

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|p| p.into_inner())
}

/// The login-shell PATH merged with the current one. A read that worked
/// is kept (on Windows, for 30 s: reading it starts no program, and a
/// tool installed after aided started is on it then); one that failed is
/// tried again a minute later, and meanwhile the current PATH and the
/// usual install directories are used. A shell that could not start for
/// want of processes is no fault of the shell's: it is tried again on the
/// next call.
pub fn path() -> String {
    if let Some(p) = kept() {
        return p;
    }
    let _reading = READING.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(p) = kept() {
        return p; // read while this call waited
    }
    let (p, env, why, short) = sys::resolve();
    if short {
        return p;
    }
    let mut st = state();
    st.path = p;
    st.read_at = Some(Instant::now());
    if why.is_empty() {
        st.login = env;
    }
    st.problem = why;
    st.path.clone()
}

/// The PATH read before, while it may still be used.
fn kept() -> Option<String> {
    let st = state();
    let since = st.read_at.map(|t| t.elapsed());
    let within = |d: Duration| since.is_some_and(|s| s < d);
    let fresh = sys::REFRESH_AFTER.is_none_or(within);
    (!st.path.is_empty() && fresh && (st.problem.is_empty() || within(RETRY_AFTER))).then(|| st.path.clone())
}

/// Why the login shell's PATH could not be read the last time it was
/// tried, or "" when it was (or was not tried yet); it never starts the
/// shell.
pub fn last_problem() -> String {
    state().problem.clone()
}

/// This process's environment, as Go's `os.Environ` gives it.
fn os_environ() -> Vec<String> {
    std::env::vars_os().map(|(k, v)| format!("{}={}", k.to_string_lossy(), v.to_string_lossy())).collect()
}

/// A new terminal's environment: this process's, then the login shell's
/// variables it lacks (CLAUDE_CONFIG_DIR, ANTHROPIC_BASE_URL, a proxy),
/// with the resolved PATH.
pub fn environ() -> Vec<String> {
    let p = path();
    let extra = state().login.clone();
    let mut env = without(&os_environ(), &["PATH"]);
    let have: std::collections::HashSet<String> =
        env.iter().map(|kv| kv.split_once('=').map_or(kv.as_str(), |(n, _)| n).to_string()).collect();
    for kv in extra {
        let name = kv.split_once('=').map_or(kv.as_str(), |(n, _)| n);
        if !have.contains(name) {
            env.push(kv);
        }
    }
    env.push(format!("PATH={p}"));
    env
}

/// The environment for a child process: a new terminal's (see
/// [`environ`]), and tmp_dir as its temp folder.
pub fn env(tmp_dir: &str) -> Vec<String> {
    let mut env = without(&environ(), sys::TEMP_VARS);
    if !tmp_dir.is_empty() {
        for v in sys::TEMP_VARS {
            env.push(format!("{v}={tmp_dir}"));
        }
    }
    env
}

/// env without the variables named (on Windows, whatever their case:
/// "Path" is PATH there).
pub fn without(env: &[String], names: &[&str]) -> Vec<String> {
    env.iter()
        .filter(|kv| {
            let name = kv.split_once('=').map_or(kv.as_str(), |(n, _)| n);
            !names.iter().any(|n| sys::same_name(name, n))
        })
        .cloned()
        .collect()
}

/// Forgets what was read, so that the next call reads again (for tests).
#[doc(hidden)]
pub fn forget() {
    *state() = State::default();
}

/// Sets what bounds the login shell and returns what did (for tests).
#[doc(hidden)]
pub fn set_timeout(d: Duration) -> Duration {
    Duration::from_millis(TIMEOUT_MS.swap(d.as_millis() as u64, Ordering::Relaxed))
}

/// Makes what was read d older (for tests).
#[doc(hidden)]
pub fn age(d: Duration) {
    let mut st = state();
    st.read_at = st.read_at.and_then(|t| t.checked_sub(d));
}

/// Go's `filepath.SplitList`.
fn split_list(p: &str) -> Vec<String> {
    if p.is_empty() {
        return Vec::new();
    }
    if cfg!(windows) {
        // Separators inside quotes are no separators, and the quotes go.
        let mut out = Vec::new();
        let (mut cur, mut quoted) = (String::new(), false);
        for c in p.chars() {
            match c {
                '"' => quoted = !quoted,
                ';' if !quoted => out.push(std::mem::take(&mut cur)),
                c => cur.push(c),
            }
        }
        out.push(cur);
        return out;
    }
    p.split(':').map(String::from).collect()
}

/// Go's `filepath.ListSeparator`.
const LIST_SEP: &str = if cfg!(windows) { ";" } else { ":" };

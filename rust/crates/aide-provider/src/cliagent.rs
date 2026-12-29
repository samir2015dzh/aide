//! What the omp, pi and zcode providers share: finding the CLI (Go's
//! `lookInPath`, `exeName` and `firstLine`, repeated in each of their
//! packages), reading its output and handing on its events.

use std::sync::{Mutex, MutexGuard};

use tokio::sync::mpsc;

use crate::{Done, Event, EventSender, Proc};

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// `os.UserHomeDir`: "" when it is not set (where Go errs).
pub(crate) fn home_dir() -> String {
    std::env::var(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).unwrap_or_default()
}

/// `exeName`: name as an executable's file name here.
#[cfg(any(feature = "omp", feature = "pi"))]
pub(crate) fn exe_name(name: &str) -> String {
    if cfg!(windows) { format!("{name}.exe") } else { name.to_string() }
}

/// `os.Stat(p)` succeeds (a folder too).
pub(crate) fn stat_ok(p: &str) -> bool {
    std::fs::metadata(p).is_ok()
}

/// A file, not a folder, is at p ("" none).
pub(crate) fn file_exists(p: &str) -> bool {
    !p.is_empty() && crate::proc::file_exists(p)
}

/// `filepath.Join`.
pub(crate) fn join(elems: &[&str]) -> String {
    aide_base::paths::join(elems)
}

/// `lookInPath`: the first file called name (on Windows name.exe, .cmd,
/// .bat, then name) in a folder of path_env; with path_env "", name
/// looked up on this process's PATH (`exec.LookPath`).
pub(crate) fn look_in_path(name: &str, path_env: &str) -> String {
    if path_env.is_empty() {
        return crate::look_path(name, &std::env::var("PATH").unwrap_or_default(), &[]);
    }
    let names: Vec<String> = if cfg!(windows) {
        vec![format!("{name}.exe"), format!("{name}.cmd"), format!("{name}.bat"), name.to_string()]
    } else {
        vec![name.to_string()]
    };
    for dir in std::env::split_paths(path_env) {
        let dir = dir.to_string_lossy();
        if dir.is_empty() {
            continue;
        }
        for n in &names {
            let full = join(&[&dir, n]);
            if file_exists(&full) {
                return full;
            }
        }
    }
    String::new()
}

/// `firstLine`: the first line of s, trimmed.
pub(crate) fn first_line(s: &str) -> String {
    let s = s.trim();
    match s.find('\n') {
        Some(i) => s[..i].trim().to_string(),
        None => s.to_string(),
    }
}

/// When a session's process started, in Unix nanoseconds (Go's
/// `time.Now().UnixNano()`), for a session name.
#[cfg(any(feature = "omp", feature = "pi"))]
pub(crate) fn unix_nano() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or_default()
}

/// The text of an output line that may be a JSON object (Go: trimmed, and
/// starting with "{"); None for any other.
pub(crate) fn object_line(b: &[u8]) -> Option<String> {
    let s = String::from_utf8_lossy(b);
    let t = s.trim();
    t.starts_with('{').then(|| t.to_string())
}

/// The process's output lines, read apart from handling them: reading
/// stdout never waits for the handler.
pub(crate) fn read_lines(proc: &Proc) -> mpsc::UnboundedReceiver<Vec<u8>> {
    let (tx, rx) = mpsc::unbounded_channel();
    let p = proc.clone();
    tokio::spawn(async move {
        let _ = p
            .lines(move |b| {
                let _ = tx.send(b.to_vec());
            })
            .await;
    });
    rx
}

/// The sending half of a session's events (Go's `chan Event`): a send
/// waits while the reader's buffer is full, as Go's does, until the
/// session is closed (then the event is dropped, no one reads it).
pub(crate) struct Out {
    pub tx: EventSender,
    pub closing: Done,
}

impl Out {
    pub async fn emit(&self, e: Event) {
        tokio::select! {
            biased;
            _ = self.tx.send(e) => {}
            _ = self.closing.clone().wait() => {}
        }
    }
}

/// Stops the process when Start is given up before it returned (Go's
/// ctx cancelled): a guard dropped while armed.
pub(crate) struct StopOnDrop(pub Option<Proc>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        if let Some(p) = self.0.take() {
            tokio::spawn(async move { p.stop(std::time::Duration::from_secs(2)).await });
        }
    }
}

/// serde: a field JSON null leaves at its zero value, as Go's
/// encoding/json does.
pub(crate) fn nullable<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de> + Default,
{
    use serde::Deserialize as _;
    Option::<T>::deserialize(d).map(Option::unwrap_or_default)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_line_trims() {
        assert_eq!(first_line("  omp 1.2.0\nmore\n"), "omp 1.2.0");
        assert_eq!(first_line(" v1 \r\n"), "v1");
        assert_eq!(first_line(""), "");
    }

    #[test]
    fn object_lines() {
        assert_eq!(object_line(b"  {\"a\":1}  ").as_deref(), Some("{\"a\":1}"));
        assert_eq!(object_line(b"[1]"), None);
        assert_eq!(object_line(b""), None);
    }

    #[cfg(unix)]
    #[test]
    fn look_in_path_finds_files_only() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().to_string_lossy().into_owned();
        std::fs::create_dir(d.path().join("omp")).unwrap();
        let other = tempfile::tempdir().unwrap();
        std::fs::write(other.path().join("omp"), "").unwrap();
        let path = format!("{dir}::{}", other.path().to_string_lossy());
        assert_eq!(look_in_path("omp", &path), join(&[&other.path().to_string_lossy(), "omp"]));
        assert_eq!(look_in_path("nope", &path), "");
    }
}

//! What aided reads and sets of internal/update's state
//! (`<data>/update/update.json`): `aided status`'s line, `aided update
//! auto` and the version that failed. Updating itself (`aided update`,
//! the background updater, the owner's UpdateMachine) is internal/update's
//! 2.2k lines, in no batch of the port yet: until it is, the Rust aided
//! says so and updates nothing.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

fn state_path(data_dir: &Path) -> PathBuf {
    data_dir.join("update").join("update.json")
}

/// `Load`: the state; none yet is the zero State (automatic updates on).
fn load(data_dir: &Path) -> serde_json::Map<String, serde_json::Value> {
    std::fs::read(state_path(data_dir))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

fn field(s: &serde_json::Map<String, serde_json::Value>, k: &str) -> String {
    s.get(k).and_then(|v| v.as_str()).unwrap_or_default().to_string()
}

/// `Edit`, for `off`: under the state's lock, the state written whole.
fn set_off(data_dir: &Path, off: bool) -> std::io::Result<()> {
    let path = state_path(data_dir);
    aide_base::gofile::mkdir_all(&data_dir.join("update"), 0o700)?;
    let mut lock_path = path.clone().into_os_string();
    lock_path.push(".lock");
    let lock = aide_base::flock::wait(PathBuf::from(lock_path))?;
    let mut s = load(data_dir);
    if off {
        s.insert("off".into(), serde_json::Value::Bool(true));
    } else {
        s.remove("off");
    }
    let b = serde_json::to_vec_pretty(&serde_json::Value::Object(s)).unwrap_or_default();
    let mut tmp = path.clone().into_os_string();
    tmp.push(".tmp");
    aide_base::gofile::write_file(Path::new(&tmp), &b, 0o600)?;
    let r = std::fs::rename(&tmp, &path);
    lock.release();
    r
}

/// `Auto`: `aided update auto [on|off]`.
pub fn auto(data_dir: &Path, arg: &str) -> Result<String, String> {
    match arg {
        "on" | "off" => set_off(data_dir, arg == "off").map_err(|e| e.to_string())?,
        "" => {}
        _ => return Err(format!("{arg:?}: on or off")),
    }
    Ok(if load(data_dir).get("off").and_then(|v| v.as_bool()).unwrap_or(false) {
        "Automatic updates are off. `aided update` still updates.\n".into()
    } else {
        "Automatic updates are on: Aide updates itself when no session is running.\n".into()
    })
}

fn ago(d: Duration) -> String {
    let m = d.as_secs() / 60;
    match d.as_secs() {
        s if s < 120 => "just now".into(),
        s if s < 7200 => format!("{m} minutes ago"),
        s if s < 48 * 3600 => format!("{} hours ago", s / 3600),
        s => format!("{} days ago", s / 3600 / 24),
    }
}

/// `Line`: how updates are, for `aided status`.
pub fn line(data_dir: &Path) -> String {
    let s = load(data_dir);
    let mut line =
        if s.get("off").and_then(|v| v.as_bool()).unwrap_or(false) { "off" } else { "automatic" }.to_string();
    let available = field(&s, "available");
    let checked = field(&s, "checked");
    if !available.is_empty() {
        line += &format!(" · {available} is available");
    } else if let Ok(t) = checked.parse::<jiff::Timestamp>() {
        let then = SystemTime::from(t);
        line += &format!(" · checked {}", ago(SystemTime::now().duration_since(then).unwrap_or_default()));
    }
    let failed = field(&s, "failed");
    if !failed.is_empty() {
        line += &format!(" · went back from {failed}, which did not connect");
    }
    line
}

/// `Failed`: the version this machine updated itself to and went back
/// from, when newer than this one.
pub fn failed(data_dir: &Path, current: &str) -> String {
    let f = field(&load(data_dir), "failed");
    if !f.is_empty() && newer(&f, current) { f } else { String::new() }
}

/// Whether version a is after b (v1.2.3 numbers, a dev build before all).
fn newer(a: &str, b: &str) -> bool {
    let nums = |s: &str| -> Option<Vec<u64>> {
        s.trim_start_matches('v').split(['-', '+']).next()?.split('.').map(|p| p.parse().ok()).collect()
    };
    match (nums(a), nums(b)) {
        (Some(x), Some(y)) => x > y,
        (Some(_), None) => true,
        _ => false,
    }
}

/// What `aided update` says until internal/update is ported.
pub const NOT_PORTED: &str =
    "updating Aide is not in this aided yet (internal/update is not ported to Rust): install the new release by hand";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_turns_updates_off_and_on() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(line(d.path()), "automatic");
        assert!(auto(d.path(), "off").unwrap().starts_with("Automatic updates are off"));
        assert_eq!(line(d.path()), "off");
        assert!(auto(d.path(), "on").unwrap().starts_with("Automatic updates are on"));
        assert_eq!(auto(d.path(), "x").unwrap_err(), "\"x\": on or off");
        std::fs::write(state_path(d.path()), r#"{"available":"v9.0.0","failed":"v2.0.0"}"#).unwrap();
        assert_eq!(line(d.path()), "automatic · v9.0.0 is available · went back from v2.0.0, which did not connect");
        assert_eq!(failed(d.path(), "v1.0.0"), "v2.0.0");
        assert_eq!(failed(d.path(), "v3.0.0"), "");
    }
}

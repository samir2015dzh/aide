//! `State`: what the updater keeps in `<data dir>/update/update.json`. Go's
//! aided and this one read each other's: an update goes from one to the
//! other, and back when the new one does not connect.

use std::io;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde_json::{Map, Value};

/// `State`. The zero State is automatic updates on, nothing checked.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    /// Automatic updates turned off.
    pub off: bool,
    /// The last successful check.
    pub checked: Option<Timestamp>,
    /// A newer version it found.
    pub available: String,
    /// The last update's versions.
    pub from: String,
    pub to: String,
    pub updated: Option<Timestamp>,
    /// The last update was the background updater's or a device's, and
    /// `to` has not connected to its relay yet; `started` is when `to` first
    /// started.
    pub pending: bool,
    pub started: Option<Timestamp>,
    /// The version it went back from, skipped until a newer one.
    pub failed: String,
    /// When `to` was last seen running while pending.
    pub seen: Option<Timestamp>,
}

pub(crate) fn path(data_dir: &Path) -> PathBuf {
    data_dir.join("update").join("update.json")
}

/// `Load`: the state; none yet is the zero State.
pub fn load(data_dir: &Path) -> State {
    let m = std::fs::read(path(data_dir)).ok();
    let m = m.and_then(|b| serde_json::from_slice::<Map<String, Value>>(&b).ok()).unwrap_or_default();
    let text = |k: &str| m.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
    let flag = |k: &str| m.get(k).and_then(Value::as_bool).unwrap_or_default();
    // Go's zero time, year 1, is none.
    let time = |k: &str| text(k).parse::<Timestamp>().ok().filter(|t| *t > zero());
    State {
        off: flag("off"),
        checked: time("checked"),
        available: text("available"),
        from: text("from"),
        to: text("to"),
        updated: time("updated"),
        pending: flag("pending"),
        started: time("started"),
        failed: text("failed"),
        seen: time("seen"),
    }
}

fn zero() -> Timestamp {
    Timestamp::from_second(-62_135_596_800).expect("Go's zero time")
}

impl State {
    /// As Go's json.MarshalIndent writes it: the fields that are set, in
    /// their order.
    fn text(&self) -> String {
        let mut fields: Vec<(&str, Value)> = Vec::new();
        let time = |t: &Option<Timestamp>| t.map(|t| Value::from(t.to_string())).unwrap_or(Value::Null);
        for (k, v) in [
            ("off", Value::from(self.off)),
            ("checked", time(&self.checked)),
            ("available", Value::from(self.available.as_str())),
            ("from", Value::from(self.from.as_str())),
            ("to", Value::from(self.to.as_str())),
            ("updated", time(&self.updated)),
            ("pending", Value::from(self.pending)),
            ("started", time(&self.started)),
            ("failed", Value::from(self.failed.as_str())),
            ("seen", time(&self.seen)),
        ] {
            if !(v.is_null() || v == false || v == "") {
                fields.push((k, v));
            }
        }
        if fields.is_empty() {
            return "{}".into();
        }
        let lines: Vec<String> = fields.iter().map(|(k, v)| format!("  \"{k}\": {v}")).collect();
        format!("{{\n{}\n}}", lines.join(",\n"))
    }
}

/// `Edit`: changes the state. aided's updater and `aided update` are apart:
/// each edit is under a lock, or one would write back what it read over the
/// other's change (工单 #239 I-L01).
pub fn edit(data_dir: &Path, f: impl FnOnce(&mut State)) -> io::Result<()> {
    let path = path(data_dir);
    let with = |ext: &str| PathBuf::from(format!("{}{ext}", path.display()));
    let lock = aide_base::flock::wait(with(".lock"))?;
    let mut s = load(data_dir);
    f(&mut s);
    let tmp = with(".tmp");
    let r = write_synced(&tmp, s.text().as_bytes(), 0o600).and_then(|()| std::fs::rename(&tmp, &path));
    lock.release();
    r
}

/// `writeSynced`: writes a file, its data on disk when it returns: a file
/// renamed into place is whole after a power loss too, not empty, which
/// would leave no aided that starts, or the zero State (工单 #239 I-05).
pub(crate) fn write_synced(path: &Path, b: &[u8], perm: u32) -> io::Result<()> {
    use std::io::Write;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, perm);
    #[cfg(not(unix))]
    let _ = perm;
    let mut f = o.open(path)?;
    f.write_all(b)?;
    #[cfg(test)]
    crate::tests::synced(path, f.metadata()?.len());
    f.sync_all()
}

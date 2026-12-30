//! Which Claude Code conversations on this computer
//! the CLI agent's hooks have seen (docs/agent-messages.md §15.4): the
//! SessionStart hook (`aide message hook claude`) records the
//! conversation's key, under the agent's address, in the CLI's home;
//! aided, listing the Claude app's sessions, gives a session whose
//! conversation is recorded its address (c_…/<key>). Nothing is worked out
//! from the Claude app's data: only a conversation the hooks reported
//! takes messages.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::json::Json;

/// `keep`: how long a conversation stays recorded after its last start.
const KEEP: Duration = Duration::from_secs(90 * 24 * 3600);
/// `most`: how many are kept.
pub const MOST: usize = 5000;

/// `Report`: what the hooks recorded: the agent and its conversations,
/// each with when it last started.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub agent: String,
    pub conversations: BTreeMap<String, SystemTime>,
}

/// The report's file in the CLI home.
pub fn file(home: &Path) -> PathBuf {
    home.join("conversations.json")
}

/// `Load`: the report in the CLI home; an empty one when there is none (or
/// it is not one).
pub fn load(home: &Path) -> Report {
    let Ok(b) = std::fs::read(file(home)) else { return Report::default() };
    Report::from_json(&b)
}

impl Report {
    /// Go's `json.Unmarshal` into a Report: what does not parse is left out.
    pub fn from_json(b: &[u8]) -> Report {
        let mut r = Report::default();
        let Ok(serde_json::Value::Object(o)) = serde_json::from_slice::<serde_json::Value>(b) else { return r };
        let get = |k: &str| o.get(k).or_else(|| o.iter().find(|(x, _)| x.eq_ignore_ascii_case(k)).map(|(_, v)| v));
        if let Some(serde_json::Value::String(a)) = get("agent") {
            r.agent = a.clone();
        }
        if let Some(serde_json::Value::Object(cs)) = get("conversations") {
            for (k, v) in cs {
                // Go stops at the first time that does not parse, keeping those before it.
                let Some(t) = v.as_str().and_then(|s| s.parse::<jiff::Timestamp>().ok()) else { break };
                r.conversations.insert(k.clone(), SystemTime::from(t));
            }
        }
        r
    }

    /// Go's `json.Marshal(r)`: keys in order, times as RFC 3339 in UTC.
    pub fn to_json(&self) -> String {
        let cs = self
            .conversations
            .iter()
            .map(|(k, t)| {
                (k.clone(), Json::Str(jiff::Timestamp::try_from(*t).map(|t| t.to_string()).unwrap_or_default()))
            })
            .collect();
        let j = crate::obj! {"agent" => self.agent.as_str(), "conversations" => Json::Obj(cs)};
        j.compact().replace('<', "\\u003c").replace('>', "\\u003e").replace('&', "\\u0026")
    }

    /// `Address`: the address of conversation key under the agent that
    /// reported it; "" when it was not reported.
    pub fn address(&self, key: &str) -> String {
        if self.agent.is_empty() || key.is_empty() || !self.conversations.contains_key(key) {
            return String::new();
        }
        format!("{}/{key}", self.agent)
    }
}

/// `Record`: notes that conversation key started under agent at now,
/// forgetting those not seen for 90 days (and the oldest beyond 5000), and
/// those of another agent (the home logged in again as another).
pub fn record(home: &Path, agent: &str, key: &str, now: SystemTime) -> std::io::Result<()> {
    // Each hook is a process of its own: the read, change and write are
    // under a lock on a file beside the report, or two hooks starting at
    // once would each write back what they read and one key would be lost
    // (工单 #239 I-03).
    let f = file(home);
    let lock = aide_base::flock::wait(f.with_extension("json.lock"))?;
    let mut r = load(home);
    if r.agent != agent {
        r = Report { agent: agent.into(), conversations: BTreeMap::new() };
    }
    r.conversations.insert(key.into(), now);
    r.conversations.retain(|_, at| now.duration_since(*at).map_or(true, |d| d <= KEEP));
    while r.conversations.len() > MOST {
        let oldest = r.conversations.iter().min_by_key(|(_, t)| **t).map(|(k, _)| k.clone());
        match oldest {
            Some(k) => r.conversations.remove(&k),
            None => break,
        };
    }
    let tmp = f.with_extension("json.tmp");
    write_synced(&tmp, r.to_json().as_bytes())?;
    std::fs::rename(&tmp, &f)?;
    lock.release();
    Ok(())
}

/// `writeSynced`: os.WriteFile, the data on disk when it returns: renamed
/// into place, the report is whole after a power loss too, not empty
/// (工单 #239, found with I-05).
fn write_synced(path: &Path, b: &[u8]) -> std::io::Result<()> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let mut f = o.open(path)?;
    f.write_all(b)?;
    f.sync_all()?;
    #[cfg(test)]
    tests::SYNCED.lock().unwrap().push((path.into(), f.metadata()?.len()));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The files synced, and with how many bytes.
    pub(super) static SYNCED: std::sync::Mutex<Vec<(PathBuf, u64)>> = std::sync::Mutex::new(Vec::new());

    /// The report is on disk, whole, before it is renamed into place: after
    /// a power loss the rename may be there and the data not (工单 #239).
    #[test]
    fn synced_before_it_is_renamed() {
        let home = tempfile::tempdir().unwrap();
        record(home.path(), "c_desk", "conv-1", SystemTime::now()).unwrap();
        let f = file(home.path());
        let tmp = PathBuf::from(format!("{}.tmp", f.display()));
        let whole = (tmp, std::fs::metadata(&f).unwrap().len());
        assert!(SYNCED.lock().unwrap().contains(&whole), "{whole:?} not synced");
    }

    fn at(s: &str) -> SystemTime {
        SystemTime::from(s.parse::<jiff::Timestamp>().unwrap())
    }

    /// TestRecord.
    #[test]
    fn records() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let now = at("2026-11-22T10:00:00Z");
        assert_eq!(load(home).address("conv-1"), "", "nothing reported");
        record(home, "c_desk", "conv-1", now - Duration::from_secs(100 * 24 * 3600)).unwrap();
        record(home, "c_desk", "conv-2", now).unwrap();
        let r = load(home);
        assert_eq!(r.address("conv-2"), "c_desk/conv-2");
        assert_eq!(r.address("conv-1"), "", "not started for 100 days");
        assert_eq!(r.address("conv-3"), "", "never reported");
        record(home, "c_other", "conv-3", now).unwrap();
        let r = load(home);
        assert!(r.address("conv-2").is_empty() && r.address("conv-3") == "c_other/conv-3", "logged in as another");
        let mut full = Report { agent: "c_other".into(), conversations: BTreeMap::new() };
        for i in 0..MOST + 2 {
            full.conversations.insert(format!("k{i}"), now + Duration::from_secs(i as u64));
        }
        std::fs::write(file(home), full.to_json()).unwrap();
        record(home, "c_other", &format!("k{}", MOST + 2), now + Duration::from_secs(3600)).unwrap();
        let r = load(home);
        assert_eq!(r.conversations.len(), MOST);
        assert_eq!(r.address("k0"), "");
        assert!(!r.address(&format!("k{}", MOST + 2)).is_empty());
        assert!(!home.join("conversations.json.tmp").exists());
    }

    /// TestRecordFutureTimestampsNoInfiniteLoop.
    #[test]
    fn future_timestamps() {
        let home = tempfile::tempdir().unwrap();
        let now = at("2026-11-22T10:00:00Z");
        let mut full = Report { agent: "c_clock".into(), conversations: BTreeMap::new() };
        for i in 0..MOST + 5 {
            full.conversations.insert(format!("f{i}"), now + Duration::from_secs(60 * (i as u64 + 1)));
        }
        std::fs::write(file(home.path()), full.to_json()).unwrap();
        record(home.path(), "c_clock", "current", now).unwrap();
        assert_eq!(load(home.path()).conversations.len(), MOST);
    }

    /// TestI03RecordConcurrent: hooks of conversations starting at once
    /// each keep theirs.
    #[test]
    fn concurrent_records() {
        let home = tempfile::tempdir().unwrap();
        let now = at("2026-11-22T10:00:00Z");
        let (hooks, rounds) = (8, 50);
        std::thread::scope(|s| {
            for h in 0..hooks {
                let home = home.path();
                s.spawn(move || {
                    for i in 0..rounds {
                        record(home, "c_desk", &format!("h{h}-{i}"), now).unwrap();
                    }
                });
            }
        });
        assert_eq!(load(home.path()).conversations.len(), hooks * rounds);
    }

    /// Go's JSON, read and written: times in UTC to the nanosecond, any
    /// offset read as its instant.
    #[test]
    fn go_json() {
        let r = Report::from_json(
            br#"{"agent":"c_a","conversations":{"b":"2026-11-22T18:00:00.5+08:00","a":"2026-11-22T10:00:00Z"}}"#,
        );
        assert_eq!(r.agent, "c_a");
        assert_eq!(r.conversations["b"], at("2026-11-22T10:00:00.5Z"));
        assert_eq!(
            r.to_json(),
            r#"{"agent":"c_a","conversations":{"a":"2026-11-22T10:00:00Z","b":"2026-11-22T10:00:00.5Z"}}"#
        );
        assert_eq!(Report::from_json(b"null"), Report::default());
    }
}

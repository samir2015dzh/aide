//! The CLI's home ($AIDE_HOME, docs/cli.md): the files an agent on this
//! computer keeps its login and its inbox in, which the Go and the Rust
//! `aide` take turns on. state.json holds only public objects; the private
//! keys live next to it, client.key and inbox.key.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use aide_base::gofile::{mkdir_all, read_file, rename, write_file};
use aide_identity::pb::{RootChain, Signed};
use aide_proto::aide::session::v1::Session;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use buffa::Message as _;
use serde::{Deserialize, Serialize};

use crate::errors::{EXIT_USAGE, Failure, Result, not_logged_in};
use crate::gotime;
use crate::peer::SeenMachine;

/// state.json, as Go's encoding/json has it.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct State {
    #[serde(deserialize_with = "nullable")]
    pub relay_url: String,
    #[serde(deserialize_with = "nullable")]
    pub owner_id: String,
    #[serde(deserialize_with = "nullable", skip_serializing_if = "String::is_empty")]
    root_chain: String,
    #[serde(deserialize_with = "nullable", skip_serializing_if = "String::is_empty")]
    grant: String,
    /// What the last machine list showed, so that the next command connects
    /// to its machine while the list is on its way.
    #[serde(deserialize_with = "nullable", skip_serializing_if = "Vec::is_empty")]
    pub machines: Vec<Seen>,
    /// The inbox public key the post office has.
    #[serde(deserialize_with = "nullable", skip_serializing_if = "String::is_empty")]
    inbox_key: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct Seen {
    #[serde(deserialize_with = "nullable")]
    id: String,
    #[serde(deserialize_with = "nullable")]
    name: String,
    #[serde(deserialize_with = "nullable", skip_serializing_if = "is_false")]
    online: bool,
}

fn is_false(b: &bool) -> bool {
    !b
}

/// A field that is null is as one that is not there.
pub(crate) fn nullable<'de, D: serde::Deserializer<'de>, T: Deserialize<'de> + Default>(d: D) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

fn bytes(s: &str) -> Result<Vec<u8>> {
    STANDARD.decode(s).map_err(|e| Failure::plain(e.to_string()))
}

impl State {
    /// A new login's, before its credentials.
    pub fn of(relay_url: &str, owner_id: &str) -> State {
        State { relay_url: relay_url.into(), owner_id: owner_id.into(), ..Default::default() }
    }

    pub fn root_chain(&self) -> Result<RootChain> {
        RootChain::decode_from_slice(&bytes(&self.root_chain)?).map_err(|e| Failure::plain(e.to_string()))
    }

    pub fn set_root_chain(&mut self, rc: &RootChain) {
        self.root_chain = STANDARD.encode(rc.encode_to_vec());
    }

    /// The grant, None while there is none.
    pub fn grant(&self) -> Result<Option<Signed>> {
        if self.grant.is_empty() {
            return Ok(None);
        }
        Signed::decode_from_slice(&bytes(&self.grant)?).map(Some).map_err(|e| Failure::plain(e.to_string()))
    }

    pub fn set_grant(&mut self, g: &Signed) {
        self.grant = STANDARD.encode(g.encode_to_vec());
    }

    pub fn seen(&self) -> Vec<SeenMachine> {
        let one = |m: &Seen| SeenMachine { id: m.id.clone(), name: m.name.clone(), online: m.online };
        self.machines.iter().map(one).collect()
    }

    pub fn set_seen(&mut self, seen: &[SeenMachine]) {
        let one = |m: &SeenMachine| Seen { id: m.id.clone(), name: m.name.clone(), online: m.online };
        self.machines = seen.iter().map(one).collect();
    }

    pub fn registered(&self, inbox_key: &[u8]) -> bool {
        self.inbox_key == STANDARD.encode(inbox_key)
    }

    pub fn set_registered(&mut self, inbox_key: &[u8]) {
        self.inbox_key = STANDARD.encode(inbox_key);
    }
}

/// The home's files.
#[derive(Clone, Debug, Default)]
pub(crate) struct Home {
    pub dir: String,
}

impl Home {
    pub fn path(&self, name: &str) -> PathBuf {
        PathBuf::from(aide_base::paths::join(&[&self.dir, name]))
    }

    /// state.json; None when there is none.
    pub fn read_state(&self) -> Result<Option<State>> {
        let b = match read_file(&self.path("state.json")) {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(Failure::plain(e.to_string())),
        };
        serde_json::from_slice(&b).map(Some).map_err(|e| Failure::plain(go_json_error(&e, &b)))
    }

    /// state.json of a home that is logged in.
    pub fn logged_in(&self) -> Result<State> {
        match self.read_state()? {
            Some(st) if !st.grant.is_empty() => Ok(st),
            _ => Err(not_logged_in()),
        }
    }

    pub fn write_state(&self, st: &State) -> io::Result<()> {
        mkdir_all(Path::new(&self.dir), 0o700)?;
        let b = go_escaped(&serde_json::to_string_pretty(st).unwrap());
        let path = self.path("state.json");
        let tmp = self.path("state.json.tmp");
        write_file(&tmp, b.as_bytes(), 0o600)?;
        rename(&tmp, &path)
    }

    pub fn key(&self) -> io::Result<aide_identity::SoftwareKey> {
        aide_identity::SoftwareKey::load_or_create(&self.path("client.key"))
    }

    /// inboxKey: this client's inbox private key, made on first use.
    pub fn inbox_key(&self) -> Result<Vec<u8>> {
        let path = self.path("inbox.key");
        // One of the wrong length is never made anew, as what was sealed to
        // it would be lost.
        let checked = |r: io::Result<Vec<u8>>| -> Result<Option<Vec<u8>>> {
            match r {
                Ok(b) if b.len() == 32 => Ok(Some(b)),
                Ok(b) => Err(Failure::exit(
                    EXIT_USAGE,
                    "invalid_state",
                    format!("{} is damaged ({} bytes, not 32): messages sealed to it can't be opened", path.display(), b.len()),
                )
                .hint("restore it from a backup; or move it aside, and a new key is made (messages waiting for the old one stay unread)")),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(Failure::plain(e.to_string())),
            }
        };
        if let Some(k) = checked(read_file(&path))? {
            return Ok(k);
        }
        // First use: one CLI makes it, whole on disk before it is there, and
        // any other at the same moment reads that one (工单 #297).
        let io = |e: io::Error| Failure::plain(e.to_string());
        mkdir_all(Path::new(&self.dir), 0o700).map_err(io)?;
        let _lock = aide_base::flock::wait(self.path("inbox.key.lock")).map_err(io)?;
        if let Some(k) = checked(read_file(&path))? {
            return Ok(k);
        }
        let (private, _) = aide_identity::new_inbox_key();
        let tmp = self.path("inbox.key.tmp");
        let kept = write_file(&tmp, &private, 0o600)
            .and_then(|()| std::fs::OpenOptions::new().write(true).open(&tmp)?.sync_all())
            .and_then(|()| rename(&tmp, &path));
        if let Err(e) = kept {
            let _ = std::fs::remove_file(&tmp);
            return Err(io(e));
        }
        Ok(private)
    }

    /// seen: the ids this inbox handled, with when, so that a message the
    /// relay sends again after it was acknowledged is not shown twice.
    pub fn seen(&self) -> BTreeMap<String, i64> {
        std::fs::read(self.path("seen.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    /// markSeen.
    pub fn mark_seen(&self, ids: &[String]) {
        let now = unix_now();
        let mut seen = self.seen();
        seen.retain(|_, at| now - *at <= 31 * 24 * 3600);
        seen.extend(ids.iter().map(|id| (id.clone(), now)));
        let tmp = self.path("seen.json.tmp");
        if write_file(&tmp, go_escaped(&serde_json::to_string(&seen).unwrap()).as_bytes(), 0o600).is_ok() {
            let _ = rename(&tmp, &self.path("seen.json"));
        }
    }

    /// forget removes the grant and the key; whether there was any.
    pub fn forget(&self) -> Result<bool> {
        let mut removed = false;
        for name in ["state.json", "client.key"] {
            let path = self.path(name);
            match std::fs::remove_file(&path) {
                Ok(()) => removed = true,
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => {
                    return Err(Failure::plain(aide_base::gofile::path_error("remove", &path, e).to_string()));
                }
            }
        }
        Ok(removed)
    }
}

/// The sessions this client last read of each machine
/// (sessions-seen.json): while a machine cannot be read, session list and
/// get say what was last known of its sessions, marked lost
/// (docs/session-states.md §6), rather than nothing.
#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct SeenFile {
    #[serde(deserialize_with = "nullable")]
    machines: BTreeMap<String, SeenOf>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct SeenOf {
    /// When the machine last answered this client.
    #[serde(deserialize_with = "nullable")]
    read_at: String,
    /// protojson, the newest first.
    #[serde(deserialize_with = "nullable")]
    sessions: Vec<serde_json::Value>,
}

/// How many sessions are kept per machine, the newest.
const SEEN_PER_MACHINE: usize = 100;

impl SeenOf {
    fn sessions(&self) -> Vec<Session> {
        self.sessions.iter().filter_map(|s| Session::deserialize(s).ok()).collect()
    }

    fn read_at(&self) -> Option<SystemTime> {
        gotime::parse_rfc3339(&self.read_at).filter(|t| *t > UNIX_EPOCH)
    }
}

impl Home {
    fn sessions_seen(&self) -> SeenFile {
        if self.dir.is_empty() {
            return SeenFile::default();
        }
        std::fs::read(self.path("sessions-seen.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    /// keepSeen keeps sessions just read from a machine at read_at.
    pub fn keep_seen(&self, machine_id: &str, read_at: SystemTime, sessions: &[Session]) {
        if self.dir.is_empty() || machine_id.is_empty() {
            return;
        }
        let mut f = self.sessions_seen();
        let m = f.machines.entry(machine_id.into()).or_default();
        if m.read_at().is_none_or(|t| read_at > t) {
            m.read_at = gotime::format_nanos(read_at);
        }
        let mut by_id: BTreeMap<String, Session> =
            m.sessions().into_iter().map(|s| (s.session_id.clone(), s)).collect();
        for s in sessions.iter().filter(|s| !s.session_id.is_empty()) {
            by_id.insert(s.session_id.clone(), s.clone());
        }
        let mut all: Vec<Session> = by_id.into_values().collect();
        let at = |s: &Session| gotime::of_ts(&s.updated_at);
        all.sort_by(|a, b| at(b).cmp(&at(a)).then_with(|| b.session_id.cmp(&a.session_id)));
        all.truncate(SEEN_PER_MACHINE);
        m.sessions = all.iter().filter_map(|s| serde_json::to_value(s).ok()).collect();
        let Ok(b) = serde_json::to_vec(&f) else { return };
        let tmp = self.path(&format!(".sessions-seen-{}", crate::cmd_session::new_ulid()));
        if write_file(&tmp, &b, 0o600).and_then(|()| rename(&tmp, &self.path("sessions-seen.json"))).is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
    }

    /// seenSessions is what this client last read of a machine, and when.
    pub fn seen_sessions(&self, machine_id: &str) -> (Vec<Session>, Option<SystemTime>) {
        match self.sessions_seen().machines.get(machine_id) {
            Some(m) => (m.sessions(), m.read_at()),
            None => (Vec::new(), None),
        }
    }

    /// seenSession is a session as this client last read it, and when.
    pub fn seen_session(&self, id: &str) -> Option<(Session, Option<SystemTime>)> {
        let f = self.sessions_seen();
        f.machines.values().find_map(|m| Some((m.sessions().into_iter().find(|s| s.session_id == id)?, m.read_at())))
    }
}

/// encoding/json's error for what serde could not read, as near as it
/// comes: the two say the same thing in their own words.
pub(crate) fn go_json_error(e: &serde_json::Error, b: &[u8]) -> String {
    use serde_json::error::Category;
    match e.classify() {
        Category::Eof => "unexpected end of JSON input".into(),
        Category::Syntax => {
            // The character serde stopped at.
            let line = b.split(|c| *c == b'\n').nth(e.line().saturating_sub(1)).unwrap_or_default();
            let c = match line.get(e.column().saturating_sub(1)) {
                Some(c) => (*c as char).to_string(),
                None => "\\n".into(),
            };
            format!("invalid character '{c}' looking for beginning of value")
        }
        _ => format!("json: {e}"),
    }
}

/// JSON text with <, > and & (and the two line separators) escaped, as
/// encoding/json writes it.
pub(crate) fn go_escaped(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '<' | '>' | '&' | '\u{2028}' | '\u{2029}' => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

pub(crate) fn unix_now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// TestInboxKeyOnceAndNeverOverwritten: CLIs that use the inbox for the
    /// first time at once make one key, not each its own over the others'; a
    /// key file of the wrong length is an error, never replaced (what was
    /// sealed to it would be lost).
    #[test]
    fn one_inbox_key_never_replaced() {
        let d = tempfile::tempdir().unwrap();
        let home = Home { dir: d.path().join("home").to_str().unwrap().into() };
        let keys: Vec<Vec<u8>> = std::thread::scope(|s| {
            let made: Vec<_> = (0..8).map(|_| s.spawn(|| home.inbox_key().unwrap())).collect();
            made.into_iter().map(|t| t.join().unwrap()).collect()
        });
        let kept = std::fs::read(home.path("inbox.key")).unwrap();
        assert!(kept.len() == 32 && keys.iter().all(|k| *k == kept));

        let damaged = Home { dir: d.path().to_str().unwrap().into() };
        std::fs::write(damaged.path("inbox.key"), "short").unwrap();
        assert!(damaged.inbox_key().is_err());
        assert_eq!(std::fs::read(damaged.path("inbox.key")).unwrap(), b"short");
    }
}

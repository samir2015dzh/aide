//! What this agent keeps of the chains of messages (chains.go,
//! docs/agent-messages.md §15), in its home: the chain each message it took
//! belongs to, so that a reply goes on with it; when a reply came to a
//! message it sent (replied, which only the sender sees); and when each
//! chain reached it, to hold one that goes round.

use std::collections::BTreeMap;
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use crate::gotime;
use crate::home::{Home, nullable};
use crate::msgchain;

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct Record {
    #[serde(deserialize_with = "nullable")]
    trace: String,
    #[serde(deserialize_with = "nullable")]
    hop: u32,
    #[serde(with = "at")]
    at: Option<SystemTime>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct Book {
    #[serde(deserialize_with = "nullable")]
    traces: BTreeMap<String, Record>,
    #[serde(deserialize_with = "nullable")]
    replied: BTreeMap<String, At>,
    #[serde(deserialize_with = "nullable")]
    passes: BTreeMap<String, Vec<At>>,
}

/// A time as encoding/json has it; none for one that is not.
#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(transparent)]
struct At(#[serde(with = "at")] Option<SystemTime>);

mod at {
    use super::*;

    pub fn serialize<S: serde::Serializer>(t: &Option<SystemTime>, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&t.map(gotime::format_nanos).unwrap_or_else(|| "0001-01-01T00:00:00Z".into()))
    }

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<SystemTime>, D::Error> {
        Ok(gotime::parse_rfc3339(&String::deserialize(d)?))
    }
}

/// How long what the post office no longer keeps either is kept.
const KEPT: Duration = Duration::from_secs(31 * 24 * 3600);

fn within(t: Option<SystemTime>, now: SystemTime, d: Duration) -> bool {
    t.is_some_and(|t| now.duration_since(t).unwrap_or_default() < d)
}

impl Book {
    /// The home's book; an agent with no home of its own (the MCP
    /// gateway's) has one that lasts one command.
    pub fn read(home: &Home) -> Book {
        if home.dir.is_empty() {
            return Book::default();
        }
        std::fs::read(home.path("chains.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    /// saveChains keeps the book, forgetting what the post office no longer
    /// keeps either (31 days) and passes older than the window.
    pub fn save(mut self, home: &Home, now: SystemTime) {
        if home.dir.is_empty() {
            return;
        }
        self.traces.retain(|_, r| within(r.at, now, KEPT));
        self.replied.retain(|_, at| within(at.0, now, KEPT));
        self.passes.retain(|_, ats| {
            ats.retain(|at| within(at.0, now, msgchain::WINDOW));
            !ats.is_empty()
        });
        if let Ok(b) = serde_json::to_vec(&self) {
            let _ = aide_base::gofile::write_file(&home.path("chains.json"), &b, 0o600);
        }
    }

    /// took records a message this agent took the first time it sees it: its
    /// chain, the reply it is, and its pass through endpoint. It says why to
    /// hold it for the owner, "" to take it.
    pub fn took(
        &mut self,
        endpoint: &str,
        id: &str,
        trace: &str,
        hop: u32,
        in_reply_to: &str,
        now: SystemTime,
    ) -> String {
        if self.traces.contains_key(id) {
            return String::new(); // listed again: counted once
        }
        self.traces.insert(id.into(), Record { trace: trace.into(), hop, at: Some(now) });
        if !in_reply_to.is_empty() {
            self.replied.insert(in_reply_to.into(), At(Some(now)));
        }
        let mut g = msgchain::Guard::default();
        let key = format!("{endpoint}\0{trace}");
        for at in self.passes.get(&key).into_iter().flatten().filter_map(|at| at.0) {
            g.check(endpoint, trace, 1, at);
        }
        let why = g.check(endpoint, trace, hop, now);
        if !trace.is_empty() {
            self.passes.entry(key).or_default().push(At(Some(now)));
        }
        why
    }

    /// next is the chain a message goes on with: the one reply_to was in,
    /// one hop more, or a new one.
    pub fn next(&self, reply_to: &str) -> (String, u32) {
        match self.traces.get(reply_to).filter(|_| !reply_to.is_empty()) {
            Some(r) if !r.trace.is_empty() => (r.trace.clone(), r.hop + 1),
            _ => msgchain::new(),
        }
    }

    /// When a reply came to a message this agent sent.
    pub fn replied(&self, id: &str) -> Option<SystemTime> {
        self.replied.get(id).and_then(|at| at.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A book one command keeps is the next one's, Go's spelling of times
    /// and an old record included.
    #[test]
    fn kept_between_commands() {
        let d = tempfile::tempdir().unwrap();
        let home = Home { dir: d.path().to_str().unwrap().into() };
        let now = SystemTime::now();
        let go = r#"{"traces":{"msg_old":{"trace":"tr_0","hop":1,"at":"2020-01-01T08:00:00.123456789+08:00"},
            "msg_1":{"trace":"tr_1","hop":2,"at":"2099-01-01T08:00:00+08:00"}},"replied":null}"#;
        std::fs::write(home.path("chains.json"), go).unwrap();
        let mut b = Book::read(&home);
        assert_eq!(b.next("msg_1"), ("tr_1".to_string(), 3));
        assert_eq!(b.next("msg_none").1, 1);
        assert_eq!(b.took("c_me/", "msg_2", "tr_1", 4, "msg_mine", now), "");
        assert_eq!(b.took("c_me/", "msg_2", "tr_1", 4, "msg_mine", now), "", "listed again");
        assert!(b.took("c_me/", "msg_3", "tr_1", 5, "", now).contains("more than 4 hops"));
        b.save(&home, now);
        let b = Book::read(&home);
        assert!(!b.traces.contains_key("msg_old") && b.traces.contains_key("msg_1"));
        assert!(b.replied("msg_mine").is_some());
        assert_eq!(b.passes["c_me/\0tr_1"].len(), 2);
    }

    /// The fourth time in an hour a chain comes round to an endpoint, it is
    /// held.
    #[test]
    fn going_round() {
        let (mut b, now) = (Book::default(), SystemTime::now());
        for i in 0..3 {
            assert_eq!(b.took("c_me/", &format!("msg_{i}"), "tr_1", 2, "", now), "");
        }
        assert!(b.took("c_me/", "msg_4", "tr_1", 2, "", now).contains("more than 3 times in an hour"));
        assert_eq!(b.took("c_me/other", "msg_5", "tr_1", 2, "", now), "", "another endpoint");
    }
}

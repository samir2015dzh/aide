//! Chains of messages between agents, and the guard that holds one gone too
//! far (internal/msgchain).

use std::collections::HashMap;
use std::time::{Duration, SystemTime};

pub(crate) const MAX_HOPS: u32 = 4;
pub(crate) const MAX_PASSES: usize = 3;
pub(crate) const WINDOW: Duration = Duration::from_secs(3600);

/// A new chain: its trace id, and the first hop.
pub(crate) fn new() -> (String, u32) {
    (format!("tr_{}", crate::cmd_session::new_ulid()), 1)
}

/// Guard: how often each chain came round to each endpoint.
#[derive(Default)]
pub(crate) struct Guard {
    seen: HashMap<String, Vec<SystemTime>>,
}

fn age(now: SystemTime, at: SystemTime) -> Duration {
    now.duration_since(at).unwrap_or_default()
}

impl Guard {
    /// Check: why a message of the chain must be held for the owner, or "".
    pub(crate) fn check(&mut self, endpoint: &str, trace_id: &str, hop: u32, now: SystemTime) -> String {
        if hop > MAX_HOPS {
            return "the chain of messages it belongs to has gone more than 4 hops without the owner".into();
        }
        if trace_id.is_empty() {
            return String::new();
        }
        let key = format!("{endpoint}\0{trace_id}");
        let mut recent: Vec<SystemTime> =
            self.seen.get(&key).into_iter().flatten().copied().filter(|at| age(now, *at) < WINDOW).collect();
        recent.push(now);
        let n = recent.len();
        self.seen.insert(key, recent);
        if n > MAX_PASSES {
            return "the chain of messages it belongs to came round to this endpoint more than 3 times in an hour"
                .into();
        }
        String::new()
    }
}

//! What one connection may make the relay hold (`pkg/relay/limits.go`,
//! `pkg/transport/limits.go`).

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::server::OWNER_QUIET;

pub use aide_peer::limits::{
    MAX_CONTROL_CALL, MAX_CONTROL_CALLS, MAX_PUBLIC_CALL, MAX_STREAMS, REASON_BUSY, REASON_TOO_BIG,
};

/// Streams refused or over that the peer has not closed count too, for the 5
/// minutes yamux keeps them.
pub const HOARDED_STREAMS: i32 = 4 * MAX_STREAMS;
/// How long one write to a peer may wait before its connection is closed.
/// No shorter than `OWNER_QUIET`: an iPhone in the background takes nothing.
pub const WRITE_STALL: Duration = OWNER_QUIET;

/// n hits per key in each sliding window (`rateLimiter`).
pub struct RateLimiter {
    n: usize,
    window: Duration,
    inner: Mutex<Hits>,
}

/// Each key's hits, and when keys with none in the window were last let go.
type Hits = (HashMap<String, Vec<Instant>>, Option<Instant>);

impl RateLimiter {
    pub fn new(n: usize, window: Duration) -> Self {
        RateLimiter { n, window, inner: Mutex::new((HashMap::new(), None)) }
    }

    pub fn allow(&self, key: &str) -> bool {
        let mut g = self.inner.lock().unwrap();
        let now = Instant::now();
        let window = self.window;
        if g.1.is_none_or(|s| now.duration_since(s) >= window) {
            g.1 = Some(now);
            g.0.retain(|_, hs| hs.last().is_some_and(|t| now.duration_since(*t) < window));
        }
        let hits = g.0.entry(key.to_string()).or_default();
        hits.retain(|t| now.duration_since(*t) < window);
        if hits.len() >= self.n {
            return false;
        }
        hits.push(now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits() {
        let r = RateLimiter::new(2, Duration::from_secs(60));
        assert!(r.allow("a"));
        assert!(r.allow("a"));
        assert!(!r.allow("a"));
        assert!(r.allow("b"));
    }
}

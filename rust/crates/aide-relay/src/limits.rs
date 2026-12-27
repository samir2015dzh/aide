//! What one connection may make the relay hold (`pkg/relay/limits.go`,
//! `pkg/transport/limits.go`).

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::server::OWNER_QUIET;

/// How many streams a peer may hold open on its connection.
pub const MAX_STREAMS: i32 = 128;
/// Streams refused or over that the peer has not closed count too, for the 5
/// minutes yamux keeps them.
pub const HOARDED_STREAMS: i32 = 4 * MAX_STREAMS;
/// How long one write to a peer may wait before its connection is closed.
/// No shorter than `OWNER_QUIET`: an iPhone in the background takes nothing.
pub const WRITE_STALL: Duration = OWNER_QUIET;
/// One call to the relay by an admitted peer.
pub const MAX_CONTROL_CALL: usize = 4 << 20;
/// One by anybody (logging in, setting up).
pub const MAX_PUBLIC_CALL: usize = 1 << 20;
/// Calls one control stream carries at a time.
pub const MAX_CONTROL_CALLS: u32 = 256;

/// The reasons the relay gives (StreamRefusal.reason, ErrorReason.reason).
pub const REASON_BUSY: &str = "relay_busy";
pub const REASON_TOO_BIG: &str = "relay_too_big";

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

//! What of `internal/sessionstate` the owner keeps: the limits sessions'
//! states are worked out with (docs/session-states.md).

use std::time::Duration;

/// `Limits`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// lost_after: a machine not heard from for this long is lost.
    pub lost_after: Duration,
    /// stall_after: a running session with no event for this long is
    /// stalled.
    pub stall_after: Duration,
}

/// `DefaultLostAfter`, `DefaultStallAfter`.
pub const DEFAULT_LOST_AFTER: Duration = Duration::from_secs(30);
pub const DEFAULT_STALL_AFTER: Duration = Duration::from_secs(5 * 60);

impl Default for Limits {
    /// `Default`.
    fn default() -> Limits {
        Limits { lost_after: DEFAULT_LOST_AFTER, stall_after: DEFAULT_STALL_AFTER }
    }
}

/// `FromEnv`: the default limits, less those AIDE_LOST_AFTER and
/// AIDE_STALL_AFTER set (a Go duration, "90s", or seconds, "90").
pub fn from_env() -> Limits {
    from_lookup(|name| std::env::var(name).ok())
}

/// `from_env` with the environment read by env.
fn from_lookup(env: impl Fn(&str) -> Option<String>) -> Limits {
    let mut l = Limits::default();
    if let Some(d) = duration(&env("AIDE_LOST_AFTER").unwrap_or_default()) {
        l.lost_after = d;
    }
    if let Some(d) = duration(&env("AIDE_STALL_AFTER").unwrap_or_default()) {
        l.stall_after = d;
    }
    l
}

/// `envDuration`: a positive number of seconds, or a positive Go
/// duration; None for anything else.
fn duration(v: &str) -> Option<Duration> {
    let v = v.trim();
    if v.is_empty() {
        return None;
    }
    // strconv.Atoi: an optional sign, then digits.
    if let Ok(n) = v.parse::<i64>()
        && n > 0
    {
        return Some(Duration::from_secs(n as u64));
    }
    match aide_cli::godur::parse(v) {
        Ok(d) if d > 0 => Some(Duration::from_nanos(d as u64)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_env_takes_seconds_or_durations() {
        let env = |lost: &'static str, stall: &'static str| {
            from_lookup(move |n| Some(if n == "AIDE_LOST_AFTER" { lost } else { stall }.to_string()))
        };
        assert_eq!(env("", ""), Limits::default());
        let l = env(" 90 ", "1m30s");
        assert_eq!((l.lost_after, l.stall_after), (Duration::from_secs(90), Duration::from_secs(90)));
        for bad in ["0", "-5", "soon", "-1s", "0s"] {
            assert_eq!(env(bad, bad), Limits::default(), "{bad:?}");
        }
        assert_eq!(env("1500ms", "").lost_after, Duration::from_millis(1500));
    }
}

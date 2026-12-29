//! `internal/sessionstate`: what the CLI says of a session
//! (docs/session-states.md), what it is doing and how fresh that is, two
//! things never folded into one; and the limits both are worked out with,
//! which the owner has too.

use std::sync::LazyLock;
use std::time::{Duration, SystemTime};

use aide_proto::aide::session::v1::{FailureKind, Session, SessionStatus};
use buffa_types::google::protobuf::Timestamp;

use crate::gotime::of_ts;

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
    match crate::godur::parse(v) {
        Ok(d) if d > 0 => Some(Duration::from_nanos(d as u64)),
        _ => None,
    }
}

/// The CLI's limits: the defaults, or AIDE_LOST_AFTER and
/// AIDE_STALL_AFTER.
pub(crate) static LIMITS: LazyLock<Limits> = LazyLock::new(from_env);

/// What the viewer knows of a session's machine (`Machine`, as the CLI has
/// it: always a listed one).
#[derive(Clone, Copy)]
pub(crate) enum Machine {
    /// It answered just now.
    Live,
    /// It cannot be read now, and was last heard from then.
    Unreachable(Option<SystemTime>),
}

/// How fresh what is known of a session is (`SessionLink`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Link {
    Live,
    Stalled,
    Checking,
    Lost,
}

/// What is shown of a session (`View`).
#[derive(Clone, Debug)]
pub(crate) struct View {
    pub state: &'static str,
    pub link: Link,
    pub last_event_at: Option<SystemTime>,
    /// How long since its last event, while it runs.
    pub quiet: Duration,
    /// How long its machine has not been heard from, while it cannot be
    /// read.
    pub silent: Duration,
}

/// `StateOf`: what a session is doing, from its status and progress alone.
fn state_of(s: &Session) -> &'static str {
    use SessionStatus::*;
    let p = s.progress.as_option();
    match s.status.as_known() {
        Some(SESSION_STATUS_QUEUED | SESSION_STATUS_PREPARING) => "queued",
        Some(SESSION_STATUS_RUNNING) => "running",
        Some(SESSION_STATUS_WAITING_INPUT) => "waiting_input",
        Some(SESSION_STATUS_ARCHIVED) => "archived",
        Some(SESSION_STATUS_CRASHED) => "failed",
        Some(SESSION_STATUS_IDLE) => {
            let unseen = s.seen.as_option().is_some_and(|seen| p.map(|p| p.turn_count).unwrap_or(0) > seen.turns);
            match p.and_then(|p| p.last_failure.as_option()) {
                None if unseen => "done_unseen",
                None => "done",
                Some(f) if f.kind.to_i32() == FailureKind::FAILURE_KIND_INTERRUPTED as i32 => "interrupted",
                Some(_) => "failed",
            }
        }
        _ => "unknown",
    }
}

/// `LastEventAt`: its last event's time, else (an older machine) when it
/// last changed.
fn last_event_at(s: &Session) -> Option<SystemTime> {
    let nz = |ts: Option<&Timestamp>| ts.filter(|t| t.seconds > 0).map(of_ts);
    nz(s.progress.as_option().and_then(|p| p.last_event_at.as_option())).or_else(|| nz(s.updated_at.as_option()))
}

/// `Of`: what is shown of a session at now.
pub(crate) fn of(s: &Session, m: Machine, l: &Limits, now: SystemTime) -> View {
    let since = |t: SystemTime| now.duration_since(t).unwrap_or_default();
    let mut v = View {
        state: state_of(s),
        link: Link::Live,
        last_event_at: last_event_at(s),
        quiet: Duration::ZERO,
        silent: Duration::ZERO,
    };
    match m {
        Machine::Live => {}
        Machine::Unreachable(None) => v.link = Link::Lost,
        Machine::Unreachable(Some(heard)) => {
            // Checked until the lost limit passes since it was last heard
            // from, then lost.
            v.silent = since(heard);
            v.link = if v.silent >= l.lost_after { Link::Lost } else { Link::Checking };
        }
    }
    if let (true, Some(t)) = (v.state == "running", v.last_event_at) {
        v.quiet = since(t);
        if v.link == Link::Live && v.quiet >= l.stall_after {
            v.link = Link::Stalled;
        }
    }
    v
}

impl Link {
    pub fn name(self) -> &'static str {
        match self {
            Link::Live => "live",
            Link::Stalled => "stalled",
            Link::Checking => "checking",
            Link::Lost => "lost",
        }
    }
}

impl View {
    /// `Live`: whether what is shown is current.
    pub fn live(&self) -> bool {
        matches!(self.link, Link::Live | Link::Stalled)
    }

    /// `Text`: the one line every end shows ("running", "running · quiet
    /// 12m", "lost · last known running · 7m ago").
    pub fn text(&self) -> String {
        let st = self.state.replace('_', " ");
        match self.link {
            Link::Live => st,
            Link::Stalled => format!("{st} · quiet {}", ago(self.quiet)),
            Link::Checking => format!("{st}? · machine not answering"),
            Link::Lost if self.silent > Duration::ZERO => {
                format!("lost · last known {st} · {} ago", ago(self.silent))
            }
            Link::Lost => format!("lost · last known {st}"),
        }
    }
}

/// `Ago`: a duration as lists say it, "40s", "12m", "3h", "2d".
pub(crate) fn ago(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        _ if s < 60 => format!("{s}s"),
        _ if s < 3600 => format!("{}m", s / 60),
        _ if s < 48 * 3600 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86400),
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

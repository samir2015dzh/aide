//! What the machine measures of itself (Go's `m…` variables, by their
//! metrics' names); `--debug-addr` serves it.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use aide_base::metrics::{Counter, DEFAULT, Gauge, Histogram};
use buffa::Enumeration as _;

macro_rules! metrics {
    ($($field:ident: $kind:ident $make:ident $name:literal,)*) => {
        pub(crate) struct Metrics {
            $(pub(crate) $field: Arc<$kind>,)*
        }
        pub(crate) static M: LazyLock<Metrics> = LazyLock::new(|| Metrics {
            $($field: DEFAULT.$make(concat!("aide_machine_", $name)),)*
        });
    };
}

metrics! {
    queue_wait: Histogram histogram "queue_wait_seconds",
    worktree: Histogram histogram "worktree_create_seconds",
    provider_start: Histogram histogram "provider_start_seconds",
    first_event: Histogram histogram "first_event_seconds",
    turn: Histogram histogram "turn_seconds",
    snapshot: Histogram histogram "snapshot_seconds",
    snapshot_skipped: Counter counter "snapshot_skipped_total",
    events: Counter counter "events_total",
    procs: Gauge gauge "provider_processes",
    start_commit: Histogram histogram "start_commit_seconds",
    watchdog: Counter counter "watchdog_stops_total",
    archived: Counter counter "sessions_archived_total",
    checkpoint: Histogram histogram "wal_checkpoint_seconds",
    handshake: Histogram histogram "handshake_seconds",
    tunnels: Gauge gauge "tunnels_active",
    git_wait: Histogram histogram "git_wait_seconds",
    batch: Histogram histogram "write_batch_seconds",
    batch_ops: Counter counter "write_ops_total",
    batches: Counter counter "write_batches_total",
    write_wait: Histogram histogram "write_enqueue_seconds",
    // begin covers waiting for the writer connection; commit is the WAL
    // append.
    batch_begin: Histogram histogram "write_begin_seconds",
    batch_commit: Histogram histogram "write_commit_seconds",
    batch_retries: Counter counter "write_retries_total",
}

/// Every metric of the machine and its agents, from 0 on.
pub fn metrics() {
    LazyLock::force(&M);
    aide_provider::metrics();
}

/// One more of a gauge, until it is dropped.
pub(crate) struct Up(&'static Gauge);

pub(crate) fn up(g: &'static Gauge) -> Up {
    g.add(1);
    Up(g)
}

impl Drop for Up {
    fn drop(&mut self) {
        self.0.add(-1);
    }
}

/// `countResume`: resume attempts by outcome.
pub(crate) fn count_resume(agent: &str, outcome: &str) {
    DEFAULT.counter(&format!("aide_machine_resume_total{{agent=\"{agent}\",outcome=\"{outcome}\"}}")).inc();
}

/// `countFailure`: a turn's or a session's failure, by agent and kind.
pub(crate) fn count_failure(agent: &str, f: &aide_proto::aide::session::v1::Failure) {
    let kind = match f.kind.as_known() {
        Some(k) => k.proto_name().trim_start_matches("FAILURE_KIND_").to_lowercase(),
        None => f.kind.to_i32().to_string(),
    };
    DEFAULT.counter(&format!("aide_machine_turn_failures_total{{agent=\"{agent}\",kind=\"{kind}\"}}")).inc();
}

/// A histogram for each value of a label, looked up without making its
/// name each time.
pub(crate) struct By {
    name: &'static str,
    label: &'static str,
    made: Mutex<HashMap<String, Arc<Histogram>>>,
}

impl By {
    fn new(name: &'static str, label: &'static str) -> By {
        By { name, label, made: Mutex::default() }
    }

    pub(crate) fn of(&self, value: &str) -> Arc<Histogram> {
        let mut made = self.made.lock().unwrap();
        if let Some(h) = made.get(value) {
            return h.clone();
        }
        let h = DEFAULT.histogram(&format!("{}{{{}=\"{value}\"}}", self.name, self.label));
        made.insert(value.to_string(), h.clone());
        h
    }
}

/// How long the calls through tunnels take, by method.
pub(crate) static RPC: LazyLock<By> = LazyLock::new(|| By::new("aide_machine_rpc_seconds", "method"));
/// How long git's commands take, by command.
pub(crate) static GIT: LazyLock<By> = LazyLock::new(|| By::new("aide_machine_git_seconds", "cmd"));

/// `gitHistogram`'s command: args' first that is no option.
pub(crate) fn git_command<'a>(args: &[&'a str]) -> &'a str {
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if *a == "-c" || *a == "-C" {
            it.next();
        } else if !a.starts_with('-') {
            return a;
        }
    }
    "?"
}

#[cfg(test)]
mod tests {
    use super::*;
    use aide_proto::aide::session::v1::{Failure, FailureKind};

    #[test]
    fn named_as_go_names_them() {
        assert_eq!(git_command(&["-c", "a=b", "-C", "/x", "--no-pager", "status", "-s"]), "status");
        assert_eq!(git_command(&["--version"]), "?");
        GIT.of("test-only").observe(std::time::Duration::from_millis(3));
        count_resume("test-only", "resumed");
        let kind = FailureKind::FAILURE_KIND_RATE_LIMIT.into();
        let f = Failure { kind, ..Default::default() };
        count_failure("test-only", &f);
        let m = DEFAULT.write_prometheus();
        for want in [
            "aide_machine_git_seconds_count{cmd=\"test-only\"} 1\n",
            "aide_machine_resume_total{agent=\"test-only\",outcome=\"resumed\"} 1\n",
            "aide_machine_turn_failures_total{agent=\"test-only\",kind=\"rate_limit\"} 1\n",
        ] {
            assert!(m.contains(want), "no {want:?} in\n{m}");
        }
    }
}

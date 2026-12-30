//! The report, in Markdown.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::atomic::Ordering;
use std::time::Duration;

use crate::Measured;
use crate::opts::Opts;
use crate::procs::{AGENTS, AIDED, ENDED, ROLES, Sample, Use};

/// The q-quantile of sorted times: the smallest that q of them don't exceed.
fn quantile(sorted: &[Duration], q: f64) -> Duration {
    let i = (q * sorted.len() as f64).ceil() as usize;
    sorted.get(i.clamp(1, sorted.len().max(1)) - 1).copied().unwrap_or_default()
}

/// A histogram of /metrics: each bucket's bound in seconds, and how many
/// are within it.
type Buckets = Vec<(f64, f64)>;

/// The histograms of Prometheus' text, by their names with their labels.
fn histograms(text: &str) -> BTreeMap<String, Buckets> {
    let mut all = BTreeMap::<String, Buckets>::new();
    let bucket = |l: &str| {
        let (name, count) = l.rsplit_once(' ')?;
        let (base, labels) = name.split_once("_bucket{")?;
        let (labels, le) = labels.split_once("le=\"")?;
        let name = match labels.trim_end_matches(',') {
            "" => base.to_string(),
            l => format!("{base}{{{l}}}"),
        };
        Some((name, (le.strip_suffix("\"}")?.parse().ok()?, count.parse().ok()?)))
    };
    for (name, b) in text.lines().filter_map(bucket) {
        all.entry(name).or_default().push(b);
    }
    all
}

/// The q-quantile of a histogram, between the bounds of its bucket.
fn bucket_quantile(h: &Buckets, q: f64) -> Duration {
    let want = q * h.last().map_or(0., |b| b.1);
    let (mut bound, mut count) = (0., 0.);
    for &(b, c) in h {
        if c >= want && c > count {
            let v = if b.is_finite() { bound + (b - bound) * (want - count) / (c - count) } else { bound };
            return Duration::from_secs_f64(v);
        }
        (bound, count) = (b, c);
    }
    Duration::ZERO
}

fn time(d: Duration) -> String {
    let s = d.as_secs_f64();
    match s {
        0. => "—".into(),
        s if s < 1e-3 => format!("{:.0}µs", s * 1e6),
        s if s < 1. => format!("{:.1}ms", s * 1e3),
        s => format!("{s:.2}s"),
    }
}

fn mib(kib: u64) -> String {
    if kib == 0 { "—".into() } else { format!("{:.1}MiB", kib as f64 / 1024.) }
}

/// Average and maximum.
fn over(samples: &[Sample], of: impl Fn(&Sample) -> f64) -> (f64, f64) {
    let all: Vec<f64> = samples.iter().map(of).collect();
    (all.iter().sum::<f64>() / all.len().max(1) as f64, all.into_iter().fold(0., f64::max))
}

pub fn write(o: &Opts, m: &Measured) -> String {
    let mut s = String::new();
    // Writing to a String does not fail.
    macro_rules! w { ($($a:tt)*) => { let _ = write!(s, $($a)*); } }
    let l = &m.load;
    w!("# Aide bench {}\n\n", o.label);
    if let Some(d) = &o.bin_dir {
        w!("programs of {d}\n\n");
    }
    w!(
        "sessions={} concurrency={} agents={} turns={} hold={:?} no-worktree={} | ",
        o.sessions,
        o.concurrency,
        o.agents,
        o.turns,
        o.hold,
        o.no_worktree
    );
    w!(
        "fake agent: turn={}ms deltas={} commands={} messages={} output={}B writes={} ballast={}MB watchers={}\n\n",
        o.turn_ms,
        o.deltas,
        o.commands,
        o.messages,
        o.output_bytes,
        o.writes,
        o.ballast_mb,
        o.watchers
    );
    let took = m.elapsed.as_secs_f64();
    let rate = l.completed.load(Ordering::SeqCst) as f64 / took;
    w!("## Outcome\n\n- elapsed {:.3}s, **{rate:.1} sessions/s**, {}\n", took, l.outcome());
    let (events, bytes) = (l.events.load(Ordering::SeqCst), l.event_bytes.load(Ordering::SeqCst));
    let event_rate = events as f64 / took;
    w!(
        "- events delivered to subscribers: {events} ({event_rate:.0}/s over the load, {:.1} MiB)\n",
        bytes as f64 / (1 << 20) as f64
    );
    match m.reclaimed {
        Some(d) => {
            w!("- all agent processes gone {:.3}s after the first archive\n", d.as_secs_f64());
        }
        None if !o.hold.is_zero() => {
            w!("- agent processes still alive 30s after archiving\n");
        }
        None => {}
    }
    let errors = l.errors.lock().unwrap();
    if !errors.is_empty() {
        w!("- errors:\n");
    }
    for (e, n) in errors.iter() {
        w!("  - {n}× {}\n", e.replace('\n', " "));
    }

    w!("\n## Client-side latency (agent's view)\n\n| phase | n | p50 | p90 | p99 | max |\n|---|---|---|---|---|---|\n");
    for (phase, times) in l.times.lock().unwrap().iter_mut() {
        times.sort();
        let [p50, p90, p99, max] = [0.5, 0.9, 0.99, 1.].map(|q| time(quantile(times, q)));
        w!("| {phase} | {} | {p50} | {p90} | {p99} | {max} |\n", times.len());
    }
    for (title, text) in &m.metrics {
        w!("\n## Server-side latency: {title}\n\n| metric | n | p50 | p90 | p99 |\n|---|---|---|---|---|\n");
        for (name, h) in histograms(text) {
            let n = h.last().map_or(0., |b| b.1);
            if n > 0. {
                let name = name.trim_start_matches("aide_machine_").trim_start_matches("aide_relay_");
                let [p50, p90, p99] = [0.5, 0.9, 0.99].map(|q| time(bucket_quantile(&h, q)));
                w!("| {name} | {n} | {p50} | {p90} | {p99} |\n");
            }
        }
    }

    w!(
        "\n## Resources (sampled every 1s)\n\n| process | avg CPU | peak CPU | CPU holding | baseline RSS | peak RSS | peak threads |\n|---|---|---|---|---|---|---|\n"
    );
    let first = m.samples.first().map(|s| s.used.clone()).unwrap_or_default();
    for role in ROLES {
        let of = |f: fn(&Use) -> f64| over(&m.samples, |s| f(&s.used[role]));
        let (avg, peak) = of(|u| u.cpu);
        let holding = m.holding.as_ref().map_or("—".into(), |h| format!("{:.2}%", h[role]));
        let count = if role == AGENTS { format!(" ({} procs)", of(|u| u.procs as f64).1) } else { String::new() };
        let base = first.get(role).map_or(0, |u| u.rss_kib);
        let (rss, threads) = (of(|u| u.rss_kib as f64).1 as u64, of(|u| u.threads as f64).1);
        w!("| {role} | {avg:.0}% | {peak:.0}% | {holding} | {} | {}{count} | {threads} |\n", mib(base), mib(rss));
    }
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    let (avg, peak) = over(&m.samples, |s| s.machine_cpu);
    w!("| whole machine ({cores} cores) | {avg:.0}% | {peak:.0}% | — | — | — | — |\n");
    let live = over(&m.samples, |s| s.used[AGENTS].procs as f64).1.max(1.);
    let grown = over(&m.samples, |s| s.used[AIDED].rss_kib as f64).1 - first.get(AIDED).map_or(0, |u| u.rss_kib) as f64;
    w!(
        "\n- aided marginal memory per live session: **{:.1} KiB** ((peak − baseline) / {live} live processes)\n",
        grown / live
    );
    let agents = over(&m.samples, |s| s.used[AGENTS].rss_kib as f64).1;
    w!("- agent process RSS each: {:.1} MiB\n", agents / live / 1024.);
    w!("- aided peak open fds: {}\n", over(&m.samples, |s| s.aided_fds as f64).1);
    w!("- peak SQLite WAL: {:.1} MiB\n", over(&m.samples, |s| s.wal_bytes as f64).1 / (1 << 20) as f64);

    w!("\n## CPU of the load\n\n| process | seconds | ms per session |\n|---|---|---|\n");
    for role in ROLES.iter().chain([&ENDED]) {
        let s = m.cpu[role];
        w!("| {role} | {s:.2} | {:.1} |\n", s * 1e3 / o.sessions.max(1) as f64);
    }

    w!("\n## Memory (RSS / PSS)\n\n| |");
    for role in ROLES {
        w!(" {role} |");
    }
    w!("\n|---|{}\n", "---|".repeat(ROLES.len()));
    for (when, used) in &m.memory {
        w!("| {when} |");
        for role in ROLES {
            w!(" {} / {} |", mib(used[role].rss_kib), mib(used[role].pss_kib));
        }
        w!("\n");
    }

    w!(
        "\n<details><summary>timeline</summary>\n\n| t | relay cpu | aided cpu | owner's cpu | helpers cpu | agents cpu | machine cpu | aided rss | agent procs | aided threads | aided fds | events/s recv | max event lag |\n|{}\n",
        "---|".repeat(13)
    );
    for x in &m.samples {
        w!("| {:.0} |", x.t);
        for role in ROLES {
            w!(" {:.0}% |", x.used[role].cpu);
        }
        let (aided, procs) = (x.used[AIDED], x.used[AGENTS].procs);
        w!(
            " {:.0}% | {} | {procs} | {} | {} | {} | {} |\n",
            x.machine_cpu,
            mib(aided.rss_kib),
            aided.threads,
            x.aided_fds,
            x.events,
            time(x.max_lag)
        );
    }
    w!("\n</details>\n");
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quantiles() {
        let t: Vec<Duration> = (1..=200).map(Duration::from_millis).collect();
        assert_eq!([0., 0.5, 0.9, 0.99, 1.].map(|q| quantile(&t, q).as_millis()), [1, 100, 180, 198, 200]);
        assert_eq!([0.5, 0.99, 1.].map(|q| quantile(&t[..1], q).as_millis()), [1, 1, 1]);
        assert_eq!(quantile(&[], 0.5), Duration::ZERO);
    }

    #[test]
    fn histograms_of_metrics() {
        let r = aide_base::metrics::Registry::default();
        for ms in 1..=100 {
            r.histogram("git_seconds{cmd=\"add\"}").observe(Duration::from_millis(ms));
        }
        r.histogram("none_seconds").observe(Duration::from_secs(100_000));
        r.counter("n_total").inc();
        let all = histograms(&r.write_prometheus());
        assert_eq!(all.keys().collect::<Vec<_>>(), ["git_seconds{cmd=\"add\"}", "none_seconds"]);
        let h = &all["git_seconds{cmd=\"add\"}"];
        assert_eq!(h.last().unwrap(), &(f64::INFINITY, 100.));
        // A bucket is a fifth wide.
        for (q, ms) in [(0.5, 50.), (0.9, 90.)] {
            let got = bucket_quantile(h, q).as_secs_f64() * 1e3;
            assert!((got - ms).abs() < ms * 0.05, "p{q}: {got}ms");
        }
        // Past the last bound: that bound.
        assert!((7200..=10800).contains(&bucket_quantile(&all["none_seconds"], 0.5).as_secs()));
        assert_eq!(bucket_quantile(&vec![], 0.5), Duration::ZERO);
    }

    #[test]
    fn times() {
        let of = |us| time(Duration::from_micros(us));
        assert_eq!([0, 250, 12_340, 1_500_000].map(of), ["—", "250µs", "12.3ms", "1.50s"]);
    }
}

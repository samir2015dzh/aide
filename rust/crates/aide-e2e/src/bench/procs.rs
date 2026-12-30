//! What the programs use: from /proc on Linux, from ps(1) elsewhere, which
//! knows neither PSS nor threads.

use std::collections::{BTreeMap, HashMap};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aide_e2e::http_get;
use serde::Serialize;

use crate::load::Load;

const LINUX: bool = cfg!(target_os = "linux");

#[derive(Clone, Debug, PartialEq)]
struct Proc {
    ppid: u32,
    comm: String,
    rss_kib: u64,
    /// Seconds it computed so far.
    cpu: f64,
    /// Seconds the children it waited for computed (0: ps doesn't say).
    ended: f64,
    threads: u64,
}

type Procs = HashMap<u32, Proc>;

fn all() -> Procs {
    if !LINUX {
        let out = Command::new("ps").args(["-A", "-o", "pid=,ppid=,rss=,time=,comm="]).output();
        let out = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
        return out.lines().filter_map(ps_line).collect();
    }
    let (ticks, page_kib) = units();
    let dirs = std::fs::read_dir("/proc").into_iter().flatten().flatten();
    dirs.filter_map(|d| {
        let pid = d.file_name().to_str()?.parse().ok()?;
        let stat = std::fs::read_to_string(d.path().join("stat")).ok()?;
        Some((pid, proc_stat(&stat, ticks, page_kib)?))
    })
    .collect()
}

/// The ticks a second /proc counts in, and a page's KiB.
fn units() -> (f64, u64) {
    #[cfg(target_os = "linux")]
    // SAFETY: plain questions to the C library.
    return unsafe { (libc::sysconf(libc::_SC_CLK_TCK) as f64, libc::sysconf(libc::_SC_PAGESIZE) as u64 / 1024) };
    #[cfg(not(target_os = "linux"))]
    (100., 4)
}

/// /proc/<pid>/stat (proc(5)): the name, in brackets, may hold anything.
fn proc_stat(s: &str, ticks: f64, page_kib: u64) -> Option<Proc> {
    let (before, after) = s.rsplit_once(')')?;
    let comm = before.split_once('(')?.1.to_string();
    let f: Vec<&str> = after.split_whitespace().collect();
    // What proc(5) counts from 1, the pid and the name being 1 and 2.
    let n = |i: usize| f.get(i - 3).and_then(|v| v.parse::<u64>().ok());
    Some(Proc {
        ppid: n(4)? as u32,
        comm,
        rss_kib: n(24)? * page_kib,
        cpu: (n(14)? + n(15)?) as f64 / ticks,
        ended: (n(16)? + n(17)?) as f64 / ticks,
        threads: n(20)?,
    })
}

/// "pid ppid rss time comm" of ps.
fn ps_line(s: &str) -> Option<(u32, Proc)> {
    let mut f = s.split_whitespace();
    let mut n = || f.next()?.parse::<u64>().ok();
    let (pid, ppid, rss_kib) = (n()? as u32, n()? as u32, n()?);
    let cpu = ps_time(f.next()?)?;
    let comm = f.collect::<Vec<_>>().join(" ");
    Some((pid, Proc { ppid, comm, rss_kib, cpu, ended: 0., threads: 0 }))
}

/// "[[dd-]hh:]mm:ss.ss" in seconds.
fn ps_time(s: &str) -> Option<f64> {
    let (days, s) = s.split_once('-').unwrap_or(("0", s));
    let of_day = s.split(':').try_fold(0., |sum, v| Some(sum * 60. + v.parse::<f64>().ok()?))?;
    Some(days.parse::<f64>().ok()? * 86400. + of_day)
}

/// The seconds all of the computer's cores computed, of /proc/stat.
fn busy(stat: &str, ticks: f64) -> Option<f64> {
    let f: Vec<u64> =
        stat.lines().next()?.strip_prefix("cpu ")?.split_whitespace().map_while(|v| v.parse().ok()).collect();
    // user nice system idle iowait irq softirq steal (guest is in user)
    Some((f.iter().take(8).sum::<u64>() - f.get(3)? - f.get(4)?) as f64 / ticks)
}

/// The KiB a line of /proc/<pid>/smaps_rollup says ("Pss:  123 kB").
fn kib(rollup: &str, name: &str) -> Option<u64> {
    let l = rollup.lines().find_map(|l| l.strip_prefix(name)?.strip_prefix(':'))?;
    l.split_whitespace().next()?.parse().ok()
}

/// A value for each kind of program.
pub type ByRole<V> = BTreeMap<&'static str, V>;

pub const RELAY: &str = "relay";
pub const AIDED: &str = "aided";
pub const OWNER: &str = "owner's aided";
pub const HELPERS: &str = "spawn helpers";
pub const AGENTS: &str = "agent processes";
/// Not processes that run: those aided ran to their end, git mostly.
pub const ENDED: &str = "ended processes of aided";
pub const ROLES: [&str; 5] = [RELAY, AIDED, OWNER, HELPERS, AGENTS];

/// What the processes of a kind use together.
#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct Use {
    pub procs: u64,
    /// Percent of one core.
    pub cpu: f64,
    pub rss_kib: u64,
    /// Memory shared between processes counted once (`Roles::memory` only).
    pub pss_kib: u64,
    pub threads: u64,
}

/// The programs that run, by their pids.
#[derive(Clone, Copy)]
pub struct Roles {
    pub relay: u32,
    pub aided: u32,
    pub owner: u32,
}

impl Roles {
    /// The processes of each kind: spawn helpers are aided's children of its
    /// name, agents the fakecodex it started, itself or through a helper.
    fn split(&self, ps: &Procs) -> ByRole<Vec<u32>> {
        let of_aided = |mut pid: u32| {
            while let Some(p) = ps.get(&pid) {
                if p.ppid == self.aided {
                    return true;
                }
                pid = p.ppid;
            }
            false
        };
        let named = |name: &'static str| ps.iter().filter(move |(_, p)| p.comm.contains(name)).map(|(pid, _)| *pid);
        BTreeMap::from([
            (RELAY, vec![self.relay]),
            (AIDED, vec![self.aided]),
            (OWNER, vec![self.owner]),
            (HELPERS, named("aided").filter(|pid| ps[pid].ppid == self.aided).collect()),
            (AGENTS, named("fakecodex").filter(|pid| of_aided(*pid)).collect()),
        ])
    }

    /// How many agents run.
    pub fn agents(&self) -> usize {
        self.split(&all())[AGENTS].len()
    }

    /// The seconds each kind computed so far, and ENDED.
    pub fn cpu(&self) -> ByRole<f64> {
        let ps = all();
        let sum = |pids: Vec<u32>| pids.iter().filter_map(|p| ps.get(p)).map(|p| p.cpu).sum();
        let mut by: ByRole<f64> = self.split(&ps).into_iter().map(|(role, pids)| (role, sum(pids))).collect();
        by.insert(ENDED, ps.get(&self.aided).map_or(0., |p| p.ended));
        by
    }

    /// The memory of each kind, exact where the system says it: too slow to
    /// ask of every process each second.
    pub fn memory(&self) -> ByRole<Use> {
        let ps = all();
        let sum = |pids: Vec<u32>| {
            let mut u = Use::default();
            for (pid, p) in pids.iter().filter_map(|pid| Some((pid, ps.get(pid)?))) {
                let rollup = std::fs::read_to_string(format!("/proc/{pid}/smaps_rollup")).unwrap_or_default();
                u.procs += 1;
                u.threads += p.threads;
                u.rss_kib += kib(&rollup, "Rss").unwrap_or(p.rss_kib);
                u.pss_kib += kib(&rollup, "Pss").unwrap_or(0);
            }
            u
        };
        self.split(&ps).into_iter().map(|(role, pids)| (role, sum(pids))).collect()
    }
}

/// One second of the run.
#[derive(Clone, Debug, Serialize)]
pub struct Sample {
    /// Seconds since the sampling began.
    pub t: f64,
    pub used: ByRole<Use>,
    /// Everything on the computer, percent of one core.
    pub machine_cpu: f64,
    pub aided_fds: u64,
    /// aided's write-ahead logs.
    pub wal_bytes: u64,
    /// The events subscribers received, and the worst lag of one.
    pub events: u64,
    pub max_lag: Duration,
}

pub struct Sampler {
    pub roles: Roles,
    /// Where aided serves /metrics, and the folder of its database.
    pub debug: String,
    pub data: String,
    pub load: Arc<Load>,
}

impl Sampler {
    /// Samples each second until stop.
    pub fn run(&self, samples: &Mutex<Vec<Sample>>, stop: &AtomicBool) {
        let machine = |ps: &Procs| {
            let stat = std::fs::read_to_string("/proc/stat").unwrap_or_default();
            busy(&stat, units().0).unwrap_or_else(|| ps.values().map(|p| p.cpu).sum())
        };
        let began = Instant::now();
        let (mut then, mut before) = (began, all());
        let mut machine_before = machine(&before);
        let mut next = began;
        while !stop.load(Ordering::SeqCst) {
            next += Duration::from_secs(1);
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
            let (now, ps) = (Instant::now(), all());
            let took = now.duration_since(then).as_secs_f64();
            let used = self.roles.split(&ps).into_iter();
            let used = used.map(|(role, pids)| (role, used_since(&before, &ps, &pids, took))).collect();
            let machine_now = machine(&ps);
            let (events, max_lag) = self.load.lately();
            samples.lock().unwrap().push(Sample {
                t: now.duration_since(began).as_secs_f64(),
                used,
                machine_cpu: (machine_now - machine_before).max(0.) / took * 100.,
                aided_fds: self.fds(),
                wal_bytes: self.wal(),
                events,
                max_lag,
            });
            (then, before, machine_before) = (now, ps, machine_now);
        }
    }

    fn fds(&self) -> u64 {
        let (_, text) = http_get(&self.debug, "/metrics").unwrap_or_default();
        let fds = text.lines().find_map(|l| l.strip_prefix("process_open_fds ")?.parse().ok());
        fds.unwrap_or(0)
    }

    fn wal(&self) -> u64 {
        let files = std::fs::read_dir(&self.data).into_iter().flatten().flatten();
        let wals = files.filter(|f| f.file_name().to_string_lossy().ends_with("-wal"));
        wals.filter_map(|f| f.metadata().ok()).map(|m| m.len()).sum()
    }
}

/// What pids use, with the CPU since `before`, `took` seconds ago: one that
/// was not there then began since.
fn used_since(before: &Procs, now: &Procs, pids: &[u32], took: f64) -> Use {
    let mut u = Use::default();
    for (pid, p) in pids.iter().filter_map(|pid| Some((pid, now.get(pid)?))) {
        u.procs += 1;
        u.rss_kib += p.rss_kib;
        u.threads += p.threads;
        u.cpu += (p.cpu - before.get(pid).map_or(0., |b| b.cpu)).max(0.) / took * 100.;
    }
    u
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proc(ppid: u32, comm: &str, cpu: f64) -> Proc {
        Proc { ppid, comm: comm.into(), rss_kib: 100, cpu, ended: 0., threads: 2 }
    }

    #[test]
    fn stat_of_a_process() {
        let s = "42 (a) b (c) S 7 42 42 0 -1 4194560 900 10 0 0 150 50 9 21 20 0 13 0 777 1000000 2500 18446744073709551615 1 1";
        let want = Proc { ppid: 7, comm: "a) b (c".into(), rss_kib: 10000, cpu: 2., ended: 0.3, threads: 13 };
        assert_eq!(proc_stat(s, 100., 4), Some(want));
        assert_eq!(proc_stat("42 (a) S 7", 100., 4), None);
    }

    #[test]
    fn ps() {
        let (pid, p) = ps_line("  12   3  2048   1:02.50 /a b/aided").unwrap();
        assert_eq!((pid, p.ppid, p.rss_kib, p.cpu, p.comm.as_str()), (12, 3, 2048, 62.5, "/a b/aided"));
        assert_eq!(ps_time("2-01:00:01"), Some(2. * 86400. + 3601.));
        assert_eq!(ps_line("x"), None);
    }

    #[test]
    fn the_computer() {
        assert_eq!(busy("cpu  100 1 49 1000 500 20 20 10 70 0\ncpu0 1 1", 100.), Some(2.));
        assert_eq!(busy("", 100.), None);
        let rollup = "5-7 ---p 0 0:0 0 [rollup]\nRss:  900 kB\nPss:  123 kB\nPss_Dirty:  7 kB\n";
        assert_eq!((kib(rollup, "Rss"), kib(rollup, "Pss"), kib(rollup, "Swap")), (Some(900), Some(123), None));
    }

    #[test]
    fn by_role() {
        let ps = Procs::from([
            (10, proc(1, "aide-relay", 1.)),
            (11, proc(1, "aided", 1.)),
            (12, proc(1, "aided", 1.)),
            (20, proc(11, "aided", 1.)),
            (21, proc(12, "aided", 1.)),
            (30, proc(11, "fakecodex", 1.)),
            (31, proc(20, "sh", 1.)),
            (32, proc(31, "fakecodex", 1.)),
            (33, proc(12, "fakecodex", 1.)),
        ]);
        let mut by = Roles { relay: 10, aided: 11, owner: 12 }.split(&ps);
        by.get_mut(AGENTS).unwrap().sort();
        let want =
            [(RELAY, vec![10]), (AIDED, vec![11]), (OWNER, vec![12]), (HELPERS, vec![20]), (AGENTS, vec![30, 32])];
        assert_eq!(by, BTreeMap::from(want));
    }

    #[test]
    fn cpu_since() {
        let before = Procs::from([(1, proc(0, "a", 1.)), (2, proc(0, "a", 5.))]);
        // 3 began since; 2 is another process with an old one's pid.
        let now = Procs::from([(1, proc(0, "a", 2.)), (2, proc(0, "a", 0.)), (3, proc(0, "a", 0.5))]);
        let u = used_since(&before, &now, &[1, 2, 3, 4], 2.);
        assert_eq!((u.procs, u.cpu, u.rss_kib, u.threads), (3, 75., 300, 6));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn this_process() {
        let me = std::process::id();
        let roles = Roles { relay: me, aided: me, owner: me };
        let m = roles.memory()[RELAY];
        assert!(m.procs == 1 && m.threads > 0 && m.rss_kib > 1000 && (1..=m.rss_kib).contains(&m.pss_kib), "{m:?}");
        let p = &all()[&me];
        assert!(p.rss_kib > 1000 && p.ppid == std::os::unix::process::parent_id(), "{p:?}");
    }
}

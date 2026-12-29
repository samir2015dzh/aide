//! `tree.go` and `proctable_linux.go`: agents run their tools in process
//! groups (or sessions) of their own, so killing the agent's group leaves
//! them running, and when the agent dies they are reparented to init. A
//! tracker samples the process table and remembers every descendant of
//! each running agent (pid and start time, so a reused pid is never
//! killed), to stop them when the agent ends. The process table is read on
//! Linux and on macOS (proctable_darwin.go, in proctable_darwin.rs);
//! elsewhere there is none: nothing is tracked. On Windows a session's job
//! object holds all of its descendants (tree_windows.go, docs/windows.md
//! §4.3), so nothing samples the process table there.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ProcInfo {
    pub(crate) pid: i32,
    pub(crate) ppid: i32,
    pub(crate) start: i64,
}

/// `tracked`: an agent and the descendants seen of it (pid → start).
pub(crate) struct Tracked {
    root: Mutex<ProcInfo>,
    known: Mutex<HashMap<i32, i64>>,
}

struct Tracker {
    roots: Vec<Arc<Tracked>>,
    running: bool,
}

static TRACKER: Mutex<Tracker> = Mutex::new(Tracker { roots: Vec::new(), running: false });

/// `trackEvery`.
pub(crate) const TRACK_EVERY: Duration = Duration::from_secs(1);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// `track`: starts remembering pid's descendants.
pub(crate) fn track(pid: i32) -> Arc<Tracked> {
    let mut root = ProcInfo { pid, ..Default::default() };
    for p in list_procs() {
        if p.pid == pid {
            root = p;
        }
    }
    let t = Arc::new(Tracked { root: Mutex::new(root), known: Mutex::new(HashMap::new()) });
    if !cfg!(any(target_os = "linux", target_os = "macos")) || pid <= 0 {
        return t; // no process table here (Windows: the job holds them)
    }
    let mut tr = lock(&TRACKER);
    tr.roots.push(t.clone());
    if !tr.running {
        tr.running = true;
        std::thread::spawn(track_loop);
    }
    t
}

fn track_loop() {
    loop {
        std::thread::sleep(TRACK_EVERY);
        let ts = {
            let mut tr = lock(&TRACKER);
            if tr.roots.is_empty() {
                tr.running = false;
                return;
            }
            tr.roots.clone()
        };
        let procs = list_procs();
        for t in ts {
            t.update(&procs);
        }
    }
}

impl Tracked {
    /// `update`: adds the current descendants of the root and of every
    /// known descendant that is still the same process.
    fn update(&self, procs: &[ProcInfo]) {
        let mut children: HashMap<i32, Vec<ProcInfo>> = HashMap::new();
        let mut alive: HashMap<i32, i64> = HashMap::new();
        for p in procs {
            children.entry(p.ppid).or_default().push(*p);
            alive.insert(p.pid, p.start);
        }
        let root = *lock(&self.root);
        let mut known = lock(&self.known);
        let mut queue = vec![root.pid];
        known.retain(|pid, st| {
            if alive.get(pid) == Some(st) {
                queue.push(*pid);
                true
            } else {
                false
            }
        });
        let mut i = 0;
        while i < queue.len() {
            let pid = queue[i];
            i += 1;
            for c in children.get(&pid).map(Vec::as_slice).unwrap_or(&[]) {
                if c.pid == root.pid {
                    continue;
                }
                if !known.contains_key(&c.pid) && c.start >= root.start {
                    known.insert(c.pid, c.start);
                    queue.push(c.pid);
                }
            }
        }
    }

    /// `running`: the arguments of the descendants alive now, the newest
    /// first.
    pub(crate) fn running(&self) -> Vec<Vec<String>> {
        let procs = list_procs();
        self.update(&procs);
        let alive: HashMap<i32, i64> = procs.iter().map(|p| (p.pid, p.start)).collect();
        let mut live: Vec<ProcInfo> = lock(&self.known)
            .iter()
            .filter(|(pid, st)| alive.get(pid) == Some(st))
            .map(|(pid, st)| ProcInfo { pid: *pid, ppid: 0, start: *st })
            .collect();
        live.sort_by(|a, b| b.start.cmp(&a.start).then(b.pid.cmp(&a.pid)));
        live.into_iter().map(|p| proc_args(p.pid)).filter(|a| !a.is_empty()).collect()
    }

    /// `stop`: kills every remembered descendant still alive and stops
    /// tracking; how many were killed.
    pub(crate) fn stop(self: &Arc<Self>) -> usize {
        lock(&TRACKER).roots.retain(|t| !Arc::ptr_eq(t, self));
        let mut killed = 0;
        for _ in 0..3 {
            // catch processes forked meanwhile
            let procs = list_procs();
            self.update(&procs);
            let alive: HashMap<i32, i64> = procs.iter().map(|p| (p.pid, p.start)).collect();
            let mut n = 0;
            for (pid, st) in lock(&self.known).iter() {
                if alive.get(pid) == Some(st) && kill(*pid) {
                    n += 1;
                }
            }
            killed += n;
            if n == 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        killed
    }
}

#[cfg(unix)]
fn kill(pid: i32) -> bool {
    // SAFETY: kill(2); no memory is involved.
    unsafe { libc::kill(pid, libc::SIGKILL) == 0 }
}

#[cfg(not(unix))]
fn kill(_pid: i32) -> bool {
    false
}

/// `ProcStart`: when pid started, as the process table says (its clock:
/// compare it only with another proc_start); 0 when it cannot be told.
/// Stored with an agent's process group, it lets kill_tree tell that agent
/// from a process that has its number since (工单 #239 S-01).
pub fn proc_start(pid: i32) -> i64 {
    if pid <= 1 {
        return 0;
    }
    list_procs().into_iter().find(|p| p.pid == pid).map_or(0, |p| p.start)
}

/// `KillTree`: kills a process group left by a previous daemon and every
/// descendant of its leader, wherever they moved (at recovery). start is
/// the leader's proc_start when it was started: a leader alive now that
/// started at another time (or cannot be told) is another process that got
/// the number since, and nothing is killed (工单 #239 S-01). With the
/// leader gone, what is left of its group is killed.
#[cfg(unix)]
pub fn kill_tree(pgid: i32, start: i64) {
    if pgid <= 1 {
        return;
    }
    let procs = list_procs();
    let leader = procs.iter().find(|p| p.pid == pgid).copied();
    // SAFETY: kill(2) with signal 0 only checks.
    let leader_gone =
        || unsafe { libc::kill(pgid, 0) } != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
    match leader {
        Some(l) if start == 0 || l.start != start => return,
        None if !leader_gone() => return,
        _ => {}
    }
    let t = Arc::new(Tracked {
        root: Mutex::new(leader.unwrap_or(ProcInfo { pid: pgid, ..Default::default() })),
        known: Mutex::new(HashMap::new()),
    });
    t.update(&procs);
    crate::proc::kill_group(pgid);
    t.stop();
}

/// `KillTree` on Windows has nothing to do: when a daemon exits, its jobs
/// end their processes (tree_windows.go).
#[cfg(not(unix))]
pub fn kill_tree(_pgid: i32, _start: i64) {}

/// `procArgs`: pid's arguments (empty when they cannot be read).
#[cfg(target_os = "linux")]
pub(crate) fn proc_args(pid: i32) -> Vec<String> {
    match std::fs::read(format!("/proc/{pid}/cmdline")) {
        Ok(b) if !b.is_empty() => {
            let s = String::from_utf8_lossy(&b);
            s.trim_end_matches('\0').split('\0').map(str::to_string).collect()
        }
        _ => Vec::new(),
    }
}

#[cfg(target_os = "macos")]
pub(crate) use crate::proctable_darwin::proc_args;

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(crate) fn proc_args(_pid: i32) -> Vec<String> {
    Vec::new()
}

/// `listProcs`: this user's processes (/proc/<pid>/stat: ppid is field 4,
/// the start time field 22, counted after the command).
#[cfg(target_os = "linux")]
pub(crate) fn list_procs() -> Vec<ProcInfo> {
    use std::os::unix::fs::MetadataExt;
    let Ok(ents) = std::fs::read_dir("/proc") else { return Vec::new() };
    // SAFETY: getuid(2) cannot fail.
    let uid = unsafe { libc::getuid() };
    let mut ps = Vec::new();
    for e in ents.flatten() {
        let name = e.file_name();
        let Some(pid) = name.to_str().and_then(|n| n.parse::<i32>().ok()) else { continue };
        match std::fs::metadata(e.path()) {
            Ok(m) if m.uid() == uid => {}
            _ => continue,
        }
        let Ok(s) = std::fs::read_to_string(e.path().join("stat")) else { continue };
        let Some(i) = s.rfind(')') else { continue };
        let f: Vec<&str> = s[i + 1..].split_whitespace().collect(); // f[0] is field 3 (state)
        if f.len() < 20 {
            continue;
        }
        let ppid = f[1].parse().unwrap_or(0);
        let start = f[19].parse().unwrap_or(0);
        ps.push(ProcInfo { pid, ppid, start });
    }
    ps
}

#[cfg(target_os = "macos")]
pub(crate) use crate::proctable_darwin::list_procs;

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(crate) fn list_procs() -> Vec<ProcInfo> {
    Vec::new()
}

impl ProcInfo {
    /// `startTime`: when p started, to the second (boot time plus its
    /// start in ticks, 100 a second); None when it can't be told.
    #[cfg(target_os = "linux")]
    pub(crate) fn start_time(&self) -> Option<std::time::SystemTime> {
        let b = std::fs::read_to_string("/proc/stat").ok()?;
        let (_, after) = b.split_once("\nbtime ")?;
        let line = after.split('\n').next()?;
        let boot: u64 = line.trim().parse().ok()?;
        Some(std::time::UNIX_EPOCH + Duration::from_secs(boot) + Duration::from_millis(self.start as u64 * 10))
    }

    /// `startTime` on macOS: when p started, to the microsecond.
    #[cfg(target_os = "macos")]
    pub(crate) fn start_time(&self) -> Option<std::time::SystemTime> {
        crate::proctable_darwin::start_time(self)
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    #[cfg_attr(windows, allow(dead_code))] // Windows' running apps read their own
    pub(crate) fn start_time(&self) -> Option<std::time::SystemTime> {
        None
    }
}

//! Agents run their tools in process
//! groups (or sessions) of their own, so killing the agent's group leaves
//! them running, and when the agent dies they are reparented to init. A
//! tracker samples the process table and remembers every descendant of
//! each running agent (pid and start time, so a reused pid is never
//! killed), to stop them when the agent ends. The process table is read on
//! Linux and on macOS (in proctable_darwin.rs);
//! elsewhere there is none: nothing is tracked. On Windows a session's job
//! object holds all of its descendants (docs/windows.md
//! §4.3), so nothing samples the process table there.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ProcInfo {
    pub(crate) pid: i32,
    pub(crate) ppid: i32,
    pub(crate) start: i64,
}

/// One reading of the process table: when each process started, and the
/// children of each.
#[derive(Default)]
struct Table {
    start: HashMap<i32, i64>,
    children: HashMap<i32, Vec<i32>>,
}

impl Table {
    fn add(&mut self, p: ProcInfo) {
        self.start.insert(p.pid, p.start);
        self.children.entry(p.ppid).or_default().push(p.pid);
    }
}

/// The last reading, and when it began.
static TABLE: Mutex<Option<(Instant, Arc<Table>)>> = Mutex::new(None);

/// The process table as it is now. Reading it costs a few system calls a
/// process on Linux, and many agents end at once: whoever waited for
/// another's reading that began after they asked has that one.
fn table() -> Arc<Table> {
    let asked = Instant::now();
    let mut last = lock(&TABLE);
    match &*last {
        Some((began, t)) if *began >= asked => t.clone(),
        _ => {
            let began = Instant::now();
            let mut t = Table::default();
            list_procs().into_iter().for_each(|p| t.add(p));
            let t = Arc::new(t);
            *last = Some((began, t.clone()));
            t
        }
    }
}

/// `tracked`: an agent and the descendants seen of it (pid → start).
pub(crate) struct Tracked {
    pid: i32,
    start: i64,
    known: Mutex<HashMap<i32, i64>>,
}

struct Tracker {
    roots: Vec<Arc<Tracked>>,
    running: bool,
}

static TRACKER: Mutex<Tracker> = Mutex::new(Tracker { roots: Vec::new(), running: false });

/// `trackEvery`.
pub(crate) const TRACK_EVERY: Duration = Duration::from_secs(1);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// `track`: starts remembering pid's descendants.
pub(crate) fn track(pid: i32) -> Arc<Tracked> {
    let t = Arc::new(Tracked { pid, start: proc_info(pid).map_or(0, |p| p.start), known: Mutex::default() });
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
        let now = table();
        for t in ts {
            drop(t.update(&now));
        }
    }
}

impl Tracked {
    /// `update`: adds the current descendants of the root and of every
    /// known descendant that is still the same process, and forgets the
    /// others: what it returns are the descendants alive in now.
    fn update(&self, now: &Table) -> MutexGuard<'_, HashMap<i32, i64>> {
        let mut known = lock(&self.known);
        known.retain(|pid, start| now.start.get(pid) == Some(start));
        let mut queue: Vec<i32> = known.keys().copied().chain([self.pid]).collect();
        while let Some(pid) = queue.pop() {
            for c in now.children.get(&pid).into_iter().flatten() {
                let start = now.start[c];
                if *c != self.pid && start >= self.start && known.insert(*c, start).is_none() {
                    queue.push(*c);
                }
            }
        }
        known
    }

    /// `running`: the arguments of the descendants alive now, the newest
    /// first.
    pub(crate) fn running(&self) -> Vec<Vec<String>> {
        let mut live: Vec<(i64, i32)> = self.update(&table()).iter().map(|(pid, start)| (*start, *pid)).collect();
        live.sort_unstable_by(|a, b| b.cmp(a));
        live.into_iter().map(|(_, pid)| proc_args(pid)).filter(|a| !a.is_empty()).collect()
    }

    /// `stop`: kills every remembered descendant still alive and stops
    /// tracking; how many were killed.
    pub(crate) fn stop(self: &Arc<Self>) -> usize {
        lock(&TRACKER).roots.retain(|t| !Arc::ptr_eq(t, self));
        let mut killed = 0;
        for _ in 0..3 {
            // catch processes forked meanwhile
            let n = self.update(&table()).keys().filter(|pid| kill(**pid)).count();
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
    proc_info(pid).map_or(0, |p| p.start)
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
    let now = table();
    let leader = now.start.get(&pgid).copied();
    // SAFETY: kill(2) with signal 0 only checks.
    let leader_gone =
        || unsafe { libc::kill(pgid, 0) } != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
    match leader {
        Some(l) if start == 0 || l != start => return,
        None if !leader_gone() => return,
        _ => {}
    }
    let t = Arc::new(Tracked { pid: pgid, start: leader.unwrap_or(0), known: Mutex::default() });
    drop(t.update(&now));
    crate::proc::kill_group(pgid);
    t.stop();
}

/// `KillTree` on Windows has nothing to do: when a daemon exits, its jobs
/// end their processes.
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

/// `listProcs`: this user's processes.
#[cfg(target_os = "linux")]
pub(crate) fn list_procs() -> Vec<ProcInfo> {
    let Ok(ents) = std::fs::read_dir("/proc") else { return Vec::new() };
    ents.flatten().filter_map(|e| proc_info(e.file_name().to_str()?.parse().ok()?)).collect()
}

/// pid, when it is a process of this user (/proc/<pid>/stat: ppid is field
/// 4, the start time field 22, counted after the command, which can be any
/// bytes).
#[cfg(target_os = "linux")]
fn proc_info(pid: i32) -> Option<ProcInfo> {
    use std::io::Read;
    use std::os::unix::fs::MetadataExt;
    let dir = format!("/proc/{pid}");
    // SAFETY: getuid(2) cannot fail.
    if std::fs::metadata(&dir).ok()?.uid() != unsafe { libc::getuid() } {
        return None;
    }
    let mut buf = [0; 1024]; // about 50 numbers and a short name, in one read
    let n = std::fs::File::open(dir + "/stat").ok()?.read(&mut buf).ok()?;
    let after = buf[..n].iter().rposition(|&c| c == b')')? + 1;
    let mut fields = std::str::from_utf8(&buf[after..n]).ok()?.split_ascii_whitespace().skip(1); // the state
    Some(ProcInfo { pid, ppid: fields.next()?.parse().ok()?, start: fields.nth(17)?.parse().ok()? })
}

#[cfg(target_os = "macos")]
pub(crate) use crate::proctable_darwin::{list_procs, proc_info};

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(crate) fn list_procs() -> Vec<ProcInfo> {
    Vec::new()
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn proc_info(_pid: i32) -> Option<ProcInfo> {
    None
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A process table of (pid, ppid, start).
    fn now(procs: &[(i32, i32, i64)]) -> Table {
        let mut t = Table::default();
        for (pid, ppid, start) in procs {
            t.add(ProcInfo { pid: *pid, ppid: *ppid, start: *start });
        }
        t
    }

    fn update(t: &Tracked, procs: &[(i32, i32, i64)]) -> Vec<i32> {
        let mut pids: Vec<i32> = t.update(&now(procs)).keys().copied().collect();
        pids.sort_unstable();
        pids
    }

    /// Descendants are remembered at any depth, and after they moved to
    /// init; a number that another process has since is not theirs, nor is
    /// a child older than the agent.
    #[test]
    fn descendants_remembered() {
        let t = Tracked { pid: 10, start: 100, known: Mutex::default() };
        assert_eq!(update(&t, &[(1, 0, 1), (10, 1, 100), (11, 10, 101), (12, 11, 102), (13, 1, 99)]), [11, 12]);
        // 11 is gone; 12, init's now, has a child of its own.
        assert_eq!(update(&t, &[(1, 0, 1), (10, 1, 100), (12, 1, 102), (14, 12, 103), (15, 10, 50)]), [12, 14]);
        // Another process is 12.
        assert_eq!(update(&t, &[(1, 0, 1), (12, 1, 200), (14, 1, 103), (16, 12, 201)]), [14]);
        assert_eq!(update(&t, &[(1, 0, 1)]), [0; 0]);
    }

    /// A process whose name ends inside a character (the kernel keeps 15
    /// bytes of it), or has spaces and brackets, is in the table.
    #[cfg(target_os = "linux")]
    #[test]
    fn any_name_is_read() {
        use std::os::unix::process::CommandExt;
        let dir = tempfile::tempdir().unwrap();
        for name in ["x睡睡睡睡睡", "a) S 1 (b"] {
            let bin = dir.path().join(name);
            std::os::unix::fs::symlink("/bin/sleep", &bin).unwrap();
            let mut c = std::process::Command::new(&bin).arg0("sleep").arg("60").spawn().unwrap();
            let p = proc_info(c.id() as i32);
            let listed = list_procs();
            let _ = c.kill();
            let _ = c.wait();
            let p = p.unwrap_or_else(|| panic!("{name}: not read"));
            assert_eq!(p.ppid, std::process::id() as i32, "{name}");
            assert!(p.start > 0 && listed.contains(&p), "{name}: {p:?} not listed");
        }
    }

    /// Whoever asks gets a reading that began after they did, though many
    /// share it.
    #[cfg(unix)]
    #[test]
    fn a_reading_is_never_older_than_the_question() {
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    for _ in 0..5 {
                        let mut c = std::process::Command::new("/bin/sleep").arg("60").spawn().unwrap();
                        let pid = c.id() as i32;
                        let there = table().start.contains_key(&pid);
                        let _ = c.kill();
                        let _ = c.wait();
                        assert!(there, "a process started before the question is missing");
                        assert!(!table().start.contains_key(&pid), "a process gone before the question is there");
                    }
                });
            }
        });
    }
}

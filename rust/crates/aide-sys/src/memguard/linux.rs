//! memguard_linux.go.

use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use aide_base::brandenv;

use super::stopped;
use crate::goexec::errno_text;
use crate::log::{Level, Log};

/// What makes or removes a group's directory.
pub type DirOp = Box<dyn Fn(&str) -> io::Result<()> + Send + Sync>;

/// Where the system's are, and what makes and removes groups (tests point
/// them at a directory of their own).
pub struct Sys {
    pub cgroup_root: String,
    pub self_cgroup: String,
    pub meminfo: String,
    pub mkdir: DirOp,
    pub rmdir: DirOp,
    /// Whether a cgroup was handed to its processes to manage: systemd
    /// (≥ 251) marks one so for a unit with Delegate=. Without it, systemd
    /// may undo what aided writes there.
    pub delegated: Box<dyn Fn(&str) -> bool + Send + Sync>,
}

impl Sys {
    /// This system's.
    pub fn system() -> Sys {
        Sys {
            cgroup_root: "/sys/fs/cgroup".into(),
            self_cgroup: "/proc/self/cgroup".into(),
            meminfo: "/proc/meminfo".into(),
            mkdir: Box::new(|d| {
                use std::os::unix::fs::DirBuilderExt;
                std::fs::DirBuilder::new().mode(0o755).create(d)
            }),
            rmdir: Box::new(|d| std::fs::remove_dir(d)),
            delegated: Box::new(delegated),
        }
    }
}

fn delegated(dir: &str) -> bool {
    let Ok(path) = std::ffi::CString::new(dir) else { return false };
    for name in [c"user.delegate", c"trusted.delegate"] {
        let mut b = [0u8; 8];
        // SAFETY: path and name are NUL-terminated; b is the buffer, with
        // its length.
        let n = unsafe { libc::getxattr(path.as_ptr(), name.as_ptr(), b.as_mut_ptr().cast(), b.len()) };
        if n >= 0 && &b[..n as usize] == b"1" {
            return true;
        }
    }
    false
}

/// `leaf`: aided's own processes' group: a cgroup v2 group that hands a
/// controller to its children holds no processes itself.
const LEAF: &str = "aided";

struct Guard {
    base: String, // aided's delegated cgroup: the agents' groups are made in it
    max: i64,     // each agent's memory.max (and memory.swap.max)
    high: i64,    // and memory.high
    log: Arc<dyn Log>,
    seq: AtomicU64,
    warned: AtomicBool,
    sys: Arc<Sys>,
}

static ON: RwLock<Option<Arc<Guard>>> = RwLock::new(None);

fn on() -> Option<Arc<Guard>> {
    ON.read().unwrap().clone()
}

/// A failed call on a group's file, as Go's *fs.PathError says it.
struct PathErr {
    op: &'static str,
    path: String,
    err: io::Error,
}

impl std::fmt::Display for PathErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}: {}", self.op, self.path, errno_text(&self.err))
    }
}

impl PathErr {
    fn is(&self, errno: i32) -> bool {
        self.err.raw_os_error() == Some(errno)
    }
    fn not_exist(&self) -> bool {
        self.err.kind() == io::ErrorKind::NotFound
    }
}

fn join(dir: &str, name: &str) -> String {
    crate::service::text::join_unix(&[dir, name])
}

fn parent(dir: &str) -> String {
    match dir.rfind('/') {
        Some(0) => "/".into(),
        Some(i) => crate::service::text::clean_unix(&dir[..i]),
        None => ".".into(),
    }
}

fn read(path: &str) -> Result<String, PathErr> {
    std::fs::read(path).map(|b| String::from_utf8_lossy(&b).into_owned()).map_err(|err| PathErr {
        op: "open",
        path: path.into(),
        err,
    })
}

/// `write`: writes a group's interface file (it must be there: the kernel
/// makes them).
fn write(dir: &str, name: &str, value: &str) -> Result<(), PathErr> {
    use std::io::Write;
    let path = join(dir, name);
    let mut f = std::fs::OpenOptions::new().write(true).open(&path).map_err(|err| PathErr {
        op: "open",
        path: path.clone(),
        err,
    })?;
    f.write_all(value.as_bytes()).map_err(|err| PathErr { op: "write", path, err })
}

/// `Setup`: turns the guard on for the agents started from now on, when
/// aided's cgroup lets it; it says in the log, once, whether it is on and
/// with which limits, or why not.
pub fn setup(log: Arc<dyn Log>) {
    setup_with(log, Sys::system())
}

/// `Setup` on sys.
pub fn setup_with(log: Arc<dyn Log>, sys: Sys) {
    let sys = Arc::new(sys);
    match setup_guard(&sys) {
        Err(why) => log.log(Level::Info, "agent memory guard off", &[("why", why)]),
        Ok((base, max)) => {
            log.log(
                Level::Info,
                "agent memory guard on",
                &[
                    ("max_mb", (max >> 20).to_string()),
                    ("high_mb", ((max / 10 * 9) >> 20).to_string()),
                    ("swap_max_mb", (max >> 20).to_string()),
                ],
            );
            *ON.write().unwrap() = Some(Arc::new(Guard {
                base,
                max,
                high: max / 10 * 9,
                log,
                seq: AtomicU64::new(0),
                warned: AtomicBool::new(false),
                sys,
            }));
        }
    }
}

fn setup_guard(sys: &Sys) -> Result<(String, i64), String> {
    let set = brandenv::get("AGENT_MEMORY_MAX_MB");
    if set == "0" {
        return Err("turned off (AIDE_AGENT_MEMORY_MAX_MB=0)".into());
    }
    if std::fs::metadata(join(&sys.cgroup_root, "cgroup.controllers")).is_err() {
        return Err(format!("no cgroup v2 at {}", sys.cgroup_root));
    }
    let rel = own_cgroup(sys)?;
    let mut dir = join(&sys.cgroup_root, &rel);
    if dir.rsplit('/').next() == Some(LEAF) && (sys.delegated)(&parent(&dir)) {
        dir = parent(&dir); // an earlier aided in this group set it up
    }
    if !(sys.delegated)(&dir) {
        return Err("aided's cgroup is not delegated to it (it needs to run as the systemd service, whose unit has Delegate=memory, on systemd 251 or later)".into());
    }
    let b = read(&join(&dir, "cgroup.controllers")).map_err(|e| e.to_string())?;
    if !b.split_whitespace().any(|c| c == "memory") {
        return Err("the memory controller is not delegated to aided's cgroup".into());
    }
    let own = join(&dir, LEAF);
    if let Err(e) = (sys.mkdir)(&own)
        && e.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(PathErr { op: "mkdir", path: own, err: e }.to_string());
    }
    // aided's processes to their group, then the controller to the
    // children; a process started in between makes that busy: again.
    let mut tries = 0;
    loop {
        move_all(&dir, &own)?;
        match write(&dir, "cgroup.subtree_control", "+memory") {
            Ok(()) => break,
            Err(e) if !e.is(libc::EBUSY) || tries == 2 => {
                return Err(format!("handing the memory controller to agents: {e}"));
            }
            Err(_) => tries += 1,
        }
    }
    let mut max = available(sys, &dir) / 2;
    if let Ok(n) = set.parse::<i64>()
        && n > 0
    {
        max = n << 20;
    }
    if max <= 0 {
        return Err("this machine's memory is unknown".into());
    }
    // Groups an earlier aided left: their agents are gone (a group with a
    // process in it stays).
    if let Ok(ents) = std::fs::read_dir(&dir) {
        let mut names: Vec<String> = ents
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("agent-"))
            .collect();
        names.sort();
        for n in names {
            let _ = (sys.rmdir)(&join(&dir, &n));
        }
    }
    Ok((dir, max))
}

/// `ownCgroup`: this process's cgroup v2 group, from the root.
fn own_cgroup(sys: &Sys) -> Result<String, String> {
    let b = read(&sys.self_cgroup).map_err(|e| e.to_string())?;
    b.split('\n')
        .find_map(|l| l.strip_prefix("0::"))
        .map(str::to_string)
        .ok_or_else(|| "this process is in no cgroup v2 group".into())
}

/// `moveAll`: moves every process of the group from into to.
fn move_all(from: &str, to: &str) -> Result<(), String> {
    let b = read(&join(from, "cgroup.procs")).map_err(|e| e.to_string())?;
    for pid in b.split_whitespace() {
        if let Err(e) = write(to, "cgroup.procs", pid)
            && !e.is(libc::ESRCH)
        {
            return Err(format!("moving aided's processes to a group of their own: {e}"));
        }
    }
    Ok(())
}

/// `available`: the memory aided may use: the machine's, or less where a
/// group above it is limited.
fn available(sys: &Sys, dir: &str) -> i64 {
    let mut total = mem_total(&sys.meminfo);
    let prefix = format!("{}/", sys.cgroup_root);
    let mut dir = dir.to_string();
    while dir.starts_with(&prefix) {
        if let Ok(b) = read(&join(&dir, "memory.max"))
            && let Ok(n) = b.trim().parse::<i64>()
            && (total == 0 || n < total)
        {
            total = n; // "max" is no limit
        }
        dir = parent(&dir);
    }
    total
}

fn mem_total(meminfo: &str) -> i64 {
    let Ok(b) = std::fs::read(meminfo) else { return 0 };
    for l in String::from_utf8_lossy(&b).lines() {
        if let Some(v) = l.strip_prefix("MemTotal:") {
            let v = v.trim();
            return v.strip_suffix("kB").unwrap_or(v).trim().parse::<i64>().unwrap_or(0) << 10;
        }
    }
    0
}

/// `Group`: one agent's cgroup.
pub struct Group {
    dir: String,
    max: i64, // bytes
    sys: Arc<Sys>,
}

/// `New`: the group of an agent about to start; None without a guard. A
/// group that cannot be made is said in the log once, and the agent starts
/// without one.
pub fn new() -> Option<Group> {
    let g = on()?;
    let dir = join(&g.base, &format!("agent-{}-{}", std::process::id(), g.seq.fetch_add(1, Ordering::SeqCst) + 1));
    if let Err(e) = (g.sys.mkdir)(&dir) {
        g.warn(&PathErr { op: "mkdir", path: dir, err: e }.to_string());
        return None;
    }
    let (max, high) = (g.max.to_string(), g.high.to_string());
    for (k, v) in [
        ("memory.max", &max),
        ("memory.high", &high),
        ("memory.swap.max", &max),
        ("memory.oom.group", &"1".to_string()),
    ] {
        // memory.swap.max is missing without swap accounting.
        if let Err(e) = write(&dir, k, v)
            && !(k == "memory.swap.max" && e.not_exist())
        {
            let _ = (g.sys.rmdir)(&dir);
            g.warn(&e.to_string());
            return None;
        }
    }
    Some(Group { dir, max: g.max, sys: g.sys.clone() })
}

impl Guard {
    fn warn(&self, err: &str) {
        if !self.warned.swap(true, Ordering::SeqCst) {
            self.log.log(Level::Warn, "agent memory guard: an agent starts without its group", &[("err", err.into())]);
        }
    }
}

impl Group {
    /// The group's directory.
    pub fn dir(&self) -> &str {
        &self.dir
    }

    /// `Add`: puts the agent's process, just started, in its group; the
    /// programs it starts are in it too.
    pub fn add(&self, pid: u32) -> Result<(), String> {
        let r = write(&self.dir, "cgroup.procs", &pid.to_string()).map_err(|e| e.to_string());
        if let (Err(e), Some(g)) = (&r, on()) {
            g.warn(e);
        }
        r
    }

    /// `End`: for once the agent has exited: what is left in its group is
    /// killed and the group removed. The error, when the guard stopped the
    /// agent, says so.
    pub fn end(&self) -> Result<(), String> {
        let kills = oom_kills(&self.dir);
        let _ = write(&self.dir, "cgroup.kill", "1"); // Linux ≥ 5.14; the process tree is ended anyway
        let (sys, dir) = (self.sys.clone(), self.dir.clone());
        std::thread::spawn(move || {
            for _ in 0..50 {
                // its processes take a moment to go
                match (sys.rmdir)(&dir) {
                    Ok(()) => return,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => return,
                    Err(_) => std::thread::sleep(Duration::from_millis(100)),
                }
            }
        });
        if kills == 0 {
            return Ok(());
        }
        if let Some(g) = on() {
            g.log.log(
                Level::Warn,
                "agent memory guard stopped an agent",
                &[("max_mb", (self.max >> 20).to_string()), ("oom_kills", kills.to_string())],
            );
        }
        Err(stopped(self.max))
    }
}

/// `oomKills`: how many of the group's processes the kernel killed at its
/// limit (memory.events, its descendants' included).
fn oom_kills(dir: &str) -> i64 {
    let Ok(b) = read(&join(dir, "memory.events")) else { return 0 };
    b.split('\n').find_map(|l| l.strip_prefix("oom_kill ")).map(|v| v.trim().parse().unwrap_or(0)).unwrap_or(0)
}

/// The guard off (tests).
#[cfg(test)]
pub(crate) fn off() {
    *ON.write().unwrap() = None;
}

#[cfg(test)]
mod tests;

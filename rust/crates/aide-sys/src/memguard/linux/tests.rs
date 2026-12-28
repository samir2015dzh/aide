//! memguard_linux_test.go's and proc_linux_test.go's cases, on export_test.go's
//! fake tree.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};

use super::*;
use crate::log::Buffer;
use crate::memguard::STOPPED;
use crate::testutil::{Env, TempDir, one_at_a_time};

/// A GiB, in the KiB meminfo counts in.
const GIB_KB: i64 = 1 << 20;

/// A cgroup v2 tree of plain files in a temporary directory, which the
/// guard uses in place of the system's: aided in own
/// (user.slice/aided.service, two processes), delegated, the memory
/// controller there; the machine with total KiB of memory.
struct FakeTree {
    // Dropped in this order: the environment put back, the files gone,
    // then the next test's turn.
    env: Env,
    _tmp: TempDir,
    root: String,
    own: String,
    self_cgroup_path: String,
    meminfo: String,
    /// What /proc/self/cgroup says.
    self_cgroup: String,
    delegated: Arc<Mutex<HashMap<String, bool>>>,
    /// Interface files a new group goes without.
    missing: Arc<Mutex<Vec<&'static str>>>,
    log: Arc<Buffer>,
    /// The groups rmdir removed: what their cgroup.kill held then.
    removed: Arc<Mutex<HashMap<String, String>>>,
    _one: MutexGuard<'static, ()>,
}

fn fake_mkdir(missing: &Mutex<Vec<&'static str>>, dir: &str) -> io::Result<()> {
    std::fs::create_dir(dir)?;
    for name in [
        "cgroup.procs",
        "cgroup.kill",
        "cgroup.controllers",
        "cgroup.subtree_control",
        "memory.max",
        "memory.high",
        "memory.swap.max",
        "memory.oom.group",
        "memory.events",
    ] {
        if !missing.lock().unwrap().contains(&name) {
            std::fs::write(join(dir, name), "")?;
        }
    }
    Ok(())
}

fn fw(dir: &str, name: &str, text: &str) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(join(dir, name), text).unwrap();
}

fn fr(dir: &str, name: &str) -> String {
    std::fs::read_to_string(join(dir, name)).unwrap()
}

impl FakeTree {
    fn new(total_kb: i64) -> FakeTree {
        let one = one_at_a_time();
        off();
        let tmp = TempDir::new();
        let root = join(&tmp.str(), "cgroup");
        let own = join(&root, "user.slice/aided.service");
        let f = FakeTree {
            env: Env::new(),
            self_cgroup_path: join(&tmp.str(), "self-cgroup"),
            meminfo: join(&tmp.str(), "meminfo"),
            _tmp: tmp,
            _one: one,
            root,
            own,
            self_cgroup: "1:name=systemd:/user.slice/aided.service\n0::/user.slice/aided.service\n".into(),
            delegated: Arc::default(),
            missing: Arc::default(),
            log: Arc::default(),
            removed: Arc::default(),
        };
        fw(&f.root, "cgroup.controllers", "cpuset cpu io memory pids");
        fake_mkdir(&f.missing, &parent(&f.own)).unwrap();
        fake_mkdir(&f.missing, &f.own).unwrap();
        fw(&f.own, "cgroup.controllers", "cpu memory pids");
        fw(&f.own, "cgroup.procs", "4242\n4243\n");
        f.delegated.lock().unwrap().insert(f.own.clone(), true);
        std::fs::write(&f.meminfo, format!("MemTotal:       {total_kb} kB\nMemFree:        1024 kB\n")).unwrap();
        f
    }

    /// Setup: the guard's setup on the tree as it is now, its log in f.log.
    fn setup(&self) {
        std::fs::write(&self.self_cgroup_path, &self.self_cgroup).unwrap();
        let (missing, removed, delegated) = (self.missing.clone(), self.removed.clone(), self.delegated.clone());
        let sys = Sys {
            cgroup_root: self.root.clone(),
            self_cgroup: self.self_cgroup_path.clone(),
            meminfo: self.meminfo.clone(),
            mkdir: Box::new(move |d| fake_mkdir(&missing, d)),
            // rmdir removes a group without processes, as the kernel does.
            rmdir: Box::new(move |d| {
                if std::fs::read_to_string(join(d, "cgroup.procs")).is_ok_and(|b| !b.trim().is_empty()) {
                    return Err(io::Error::from_raw_os_error(libc::EBUSY));
                }
                std::fs::metadata(d)?;
                let kill = std::fs::read_to_string(join(d, "cgroup.kill")).unwrap_or_default();
                std::fs::remove_dir_all(d)?;
                removed.lock().unwrap().insert(d.to_string(), kill);
                Ok(())
            }),
            delegated: Box::new(move |d| delegated.lock().unwrap().get(d).copied().unwrap_or(false)),
        };
        setup_with(self.log.clone(), sys);
    }

    /// Removed: waits for rmdir to remove the group dir (end does it in the
    /// background) and is what its cgroup.kill held then.
    fn removed(&self, dir: &str) -> String {
        for _ in 0..250 {
            if let Some(k) = self.removed.lock().unwrap().get(dir) {
                return k.clone();
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("{dir} is still there");
    }
}

impl Drop for FakeTree {
    fn drop(&mut self) {
        off();
    }
}

fn pid() -> String {
    std::process::id().to_string()
}

/// Set up in aided's delegated cgroup, the guard moves aided's processes to
/// a group of their own, hands the memory controller to the agents'
/// groups, removes the empty groups an earlier aided left, and says so once
/// in the log; each agent's group has half the machine's memory (as much
/// swap again), memory.high at 90% of that, and is stopped whole.
#[test]
fn guard_on() {
    let f = FakeTree::new(8 * GIB_KB);
    fw(&join(&f.own, "agent-1-1"), "cgroup.procs", "");
    fw(&join(&f.own, "agent-1-2"), "cgroup.procs", "77\n");
    f.setup();
    let l = f.log.string();
    assert!(l.contains("agent memory guard on") && l.contains("max_mb=4096 high_mb=3686 swap_max_mb=4096"), "log: {l}");
    assert_eq!(fr(&join(&f.own, "aided"), "cgroup.procs"), "4243"); // the last one written (a plain file)
    assert_eq!(fr(&f.own, "cgroup.subtree_control"), "+memory");
    assert!(std::fs::metadata(join(&f.own, "agent-1-1")).is_err(), "an empty group left before is still there");
    assert!(std::fs::metadata(join(&f.own, "agent-1-2")).is_ok(), "a group left with a process in it was removed");

    let g = new().expect("a group");
    assert_eq!(parent(g.dir()), f.own);
    assert_eq!(g.dir().rsplit('/').next().unwrap(), format!("agent-{}-1", pid()));
    for (name, want) in [
        ("memory.max", "4294967296"),
        ("memory.high", "3865470561"),
        ("memory.swap.max", "4294967296"),
        ("memory.oom.group", "1"),
    ] {
        assert_eq!(fr(g.dir(), name), want, "{name}");
    }
    g.add(1234).unwrap();
    assert_eq!(fr(g.dir(), "cgroup.procs"), "1234");
    fw(g.dir(), "cgroup.procs", ""); // it exited
    fw(g.dir(), "memory.events", "low 0\nhigh 4\nmax 2\noom 0\noom_kill 0\n");
    g.end().expect("an agent within its limit");
    assert_eq!(f.removed(g.dir()), "1", "what was left in the group not killed before the group was removed");
    let g2 = new().expect("the next group");
    assert_eq!(g2.dir().rsplit('/').next().unwrap(), format!("agent-{}-2", pid()));
}

/// An agent the kernel stopped at its group's limit ends with the guard's
/// error, the limit in it, and the log says so.
#[test]
fn guard_stops() {
    let f = FakeTree::new(8 * GIB_KB);
    f.setup();
    let g = new().unwrap();
    g.add(1234).unwrap();
    fw(g.dir(), "memory.events", "low 0\nhigh 9\nmax 31\noom 1\noom_kill 1\noom_group_kill 1\n");
    fw(g.dir(), "cgroup.procs", "");
    let e = g.end().unwrap_err();
    assert!(e.starts_with(&format!("{STOPPED}:")) && e.contains("4096 MB"), "error: {e}");
    assert_eq!(
        e,
        "the memory guard stopped the agent: it and the programs it ran went over 4096 MB, the limit for each agent on this machine"
    );
    assert!(f.log.string().contains("agent memory guard stopped an agent"), "log: {}", f.log.string());
    f.removed(g.dir());
}

/// The limit is half of what aided may have: the machine's memory, or a
/// lower limit of a group above it; AIDE_AGENT_MEMORY_MAX_MB sets it.
#[test]
fn guard_limits() {
    {
        let f = FakeTree::new(16 * GIB_KB);
        fw(&parent(&f.own), "memory.max", "2147483648\n");
        fw(&f.own, "memory.max", "max\n");
        f.setup();
        let g = new().unwrap_or_else(|| panic!("under a limited slice: {}", f.log.string()));
        assert_eq!(fr(g.dir(), "memory.max"), "1073741824");
    }
    let mut f = FakeTree::new(16 * GIB_KB);
    f.env.set("AIDE_AGENT_MEMORY_MAX_MB", "512");
    f.setup();
    let g = new().unwrap_or_else(|| panic!("set: {}", f.log.string()));
    assert_eq!(fr(g.dir(), "memory.max"), "536870912");
    assert_eq!(fr(g.dir(), "memory.high"), "483183819");
}

/// Where the guard cannot be, aided says why once and starts agents as
/// before: no group.
#[test]
fn guard_off() {
    type Change = fn(&mut FakeTree);
    let cases: [(&str, &str, Change); 6] = [
        ("turned off", "AIDE_AGENT_MEMORY_MAX_MB=0", |f| f.env.set("AIDE_AGENT_MEMORY_MAX_MB", "0")),
        ("no cgroup v2", "no cgroup v2", |f| std::fs::remove_file(join(&f.root, "cgroup.controllers")).unwrap()),
        ("cgroup v1 only", "in no cgroup v2 group", |f| {
            f.self_cgroup = "4:memory:/user.slice\n1:name=systemd:/user.slice\n".into()
        }),
        ("not delegated", "Delegate=memory", |f| {
            f.delegated.lock().unwrap().remove(&f.own);
        }),
        ("no memory controller", "memory controller is not delegated", |f| {
            fw(&f.own, "cgroup.controllers", "cpu pids")
        }),
        ("controller refused", "handing the memory controller", |f| {
            std::fs::remove_file(join(&f.own, "cgroup.subtree_control")).unwrap()
        }),
    ];
    for (name, why, change) in cases {
        let mut f = FakeTree::new(8 * GIB_KB);
        change(&mut f);
        f.setup();
        let l = f.log.string();
        assert!(
            l.contains("agent memory guard off") && l.contains(why) && l.matches('\n').count() == 1,
            "{name}: log: {l}"
        );
        assert!(new().is_none(), "{name}: a group");
    }
}

/// aided started again in the group an earlier one made for itself (not by
/// systemd, which starts a service in a fresh group) uses the delegated
/// group above it.
#[test]
fn guard_started_in_its_group() {
    let mut f = FakeTree::new(8 * GIB_KB);
    f.self_cgroup = "0::/user.slice/aided.service/aided\n".into();
    fw(&join(&f.own, "aided"), "cgroup.procs", "");
    f.setup();
    let g = new().unwrap_or_else(|| panic!("log: {}", f.log.string()));
    assert_eq!(parent(g.dir()), f.own);
}

/// Without swap accounting (no memory.swap.max), groups are made all the
/// same; a group that cannot be made is said once, and the agent starts
/// without one.
#[test]
fn guard_group_files() {
    let f = FakeTree::new(8 * GIB_KB);
    f.setup();
    *f.missing.lock().unwrap() = vec!["memory.swap.max"];
    assert!(new().is_some(), "without swap accounting: {}", f.log.string());
    *f.missing.lock().unwrap() = vec!["memory.oom.group"];
    for _ in 0..2 {
        assert!(new().is_none(), "a group without memory.oom.group");
    }
    let l = f.log.string();
    assert_eq!(l.matches("an agent starts without its group").count(), 1, "said: {l}");
    let groups = std::fs::read_dir(&f.own)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("agent-"))
        .count();
    assert_eq!(groups, 1, "groups left");
}

/// An agent's process in its group: killed at the group's limit, it ends
/// with the guard's error; one that ends by itself ends as it would without
/// the guard (proc_linux_test.go, the guard's part of it: the provider that
/// starts agents is not this crate's).
#[test]
fn agent_process_in_its_group() {
    use std::os::unix::process::CommandExt;
    let f = FakeTree::new(8 << 20);
    f.setup();
    let g = new().unwrap();
    let mut child = std::process::Command::new("sh").args(["-c", "sleep 30"]).process_group(0).spawn().unwrap();
    g.add(child.id()).unwrap();
    assert_eq!(fr(g.dir(), "cgroup.procs"), child.id().to_string());
    fw(g.dir(), "memory.events", "oom 1\noom_kill 1\n");
    // SAFETY: kill(2) of the child's own process group.
    unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) }; // as the kernel stops the group
    child.wait().unwrap();
    fw(g.dir(), "cgroup.procs", "");
    let e = g.end().unwrap_err();
    assert!(e.starts_with(STOPPED), "its error: {e}");

    let q = new().unwrap();
    let st = std::process::Command::new("sh").args(["-c", "exit 3"]).status().unwrap();
    assert_eq!(st.code(), Some(3));
    q.end().expect("an agent that exited by itself");
    f.removed(g.dir());
    f.removed(q.dir());
}

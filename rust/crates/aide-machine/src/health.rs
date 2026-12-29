//! `health.go` and its platform files: what would keep the machine from
//! working, read from the system without starting a process (the very
//! thing that may fail) or reading the user's files, and sent with its
//! status to every screen of the owner. It is read only while its status
//! is asked for, at most every HEALTH_EVERY: nothing runs in the
//! background. When the processes are no longer at their limit, coding
//! agents whose last check failed for want of them are checked again.

use std::sync::Arc;
use std::time::{Duration, Instant};

use aide_proto::aide::machine::v1::{MachineProblem, MachineProblemKind};
use buffa::{EnumValue, Enumeration as _};

use crate::Machine;

/// `healthEvery`.
pub(crate) const HEALTH_EVERY: Duration = Duration::from_secs(15);
/// `diskLow`: free space under which the disk with Aide's data is a
/// problem.
pub(crate) const DISK_LOW: u64 = 2 << 30;
/// `culpritMin`: ended, unreaped processes of one parent worth naming it
/// for.
pub(crate) const CULPRIT_MIN: u32 = 50;

/// `procCount`: the user's processes, their limit, and the program holding
/// the most ended processes nobody reaped.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ProcCount {
    pub(crate) used: u64,
    pub(crate) limit: u64,
    pub(crate) culprit: String,
    pub(crate) culprit_count: u32,
}

/// `nearLimit`: 90% or more of a limit is in use.
pub(crate) fn near_limit(used: u64, limit: u64) -> bool {
    limit > 0 && used * 10 >= limit * 9
}

fn kind(p: &MachineProblem) -> MachineProblemKind {
    p.kind.as_known().unwrap_or(MachineProblemKind::MACHINE_PROBLEM_KIND_UNSPECIFIED)
}

/// `outOf`: the user's processes are at their limit.
pub(crate) fn out_of(ps: &[MachineProblem]) -> bool {
    ps.iter().any(|p| kind(p) == MachineProblemKind::MACHINE_PROBLEM_KIND_PROCESSES && p.used >= p.limit)
}

/// `hasProblem`.
pub(crate) fn has_problem(ps: &[MachineProblem], k: MachineProblemKind) -> bool {
    ps.iter().any(|p| kind(p) == k)
}

/// `MachineProblemKind.String()`.
fn kind_name(p: &MachineProblem) -> String {
    match p.kind.as_known() {
        Some(k) => k.proto_name().to_string(),
        None => p.kind.to_i32().to_string(),
    }
}

impl Machine {
    /// `checkHealth`.
    pub(crate) fn check_health(&self) -> Vec<MachineProblem> {
        let mut out = Vec::new();
        if let Ok(pc) = user_processes()
            && near_limit(pc.used, pc.limit)
        {
            let mut p = MachineProblem {
                kind: EnumValue::from(MachineProblemKind::MACHINE_PROBLEM_KIND_PROCESSES),
                used: pc.used,
                limit: pc.limit,
                ..Default::default()
            };
            if pc.culprit_count >= CULPRIT_MIN {
                p.culprit = pc.culprit;
                p.culprit_count = pc.culprit_count;
            }
            out.push(p);
        }
        if let Some((free, size)) = disk_space(&self.cfg.data_dir)
            && free < DISK_LOW
        {
            out.push(MachineProblem {
                kind: EnumValue::from(MachineProblemKind::MACHINE_PROBLEM_KIND_DISK),
                used: free,
                limit: size,
                ..Default::default()
            });
        }
        if let Some((open, limit)) = open_files()
            && near_limit(open, limit)
        {
            out.push(MachineProblem {
                kind: EnumValue::from(MachineProblemKind::MACHINE_PROBLEM_KIND_FILES),
                used: open,
                limit,
                ..Default::default()
            });
        }
        // Out of processes, the shell can't start either: that says it already.
        let why = aide_proc::shellenv::last_problem();
        if !why.is_empty() && !has_problem(&out, MachineProblemKind::MACHINE_PROBLEM_KIND_PROCESSES) {
            out.push(MachineProblem {
                kind: EnumValue::from(MachineProblemKind::MACHINE_PROBLEM_KIND_SHELL_PATH),
                detail: why,
                ..Default::default()
            });
        }
        if !self.cfg.update_failed.is_empty() {
            out.push(MachineProblem {
                kind: EnumValue::from(MachineProblemKind::MACHINE_PROBLEM_KIND_UPDATE_FAILED),
                version: self.cfg.update_failed.clone(),
                ..Default::default()
            });
        }
        out
    }

    /// `refreshHealth`: the health now; a change is logged, and processes
    /// coming back check the coding agents again.
    pub(crate) fn refresh_health(self: &Arc<Self>) {
        let now = self.check_health();
        let before = std::mem::replace(&mut self.mu.lock().unwrap().health, now.clone());
        if before == now {
            return;
        }
        for p in &now {
            if !has_problem(&before, kind(p)) {
                self.warn(
                    "machine problem",
                    &[
                        ("kind", kind_name(p)),
                        ("used", p.used.to_string()),
                        ("limit", p.limit.to_string()),
                        ("culprit", p.culprit.clone()),
                        ("detail", p.detail.clone()),
                    ],
                );
            }
        }
        for p in &before {
            if !has_problem(&now, kind(p)) {
                self.info("machine problem gone", &[("kind", kind_name(p))]);
            }
        }
        if out_of(&before) && !out_of(&now) {
            let short =
                self.mu.lock().unwrap().infos.values().any(|i| i.problem == aide_provider::Problem::NoProcesses);
            if short {
                drop(self.check_agents(true, Duration::ZERO));
            }
        }
    }

    /// `freshHealth`: the health read again when it is older than
    /// HEALTH_EVERY.
    pub(crate) fn fresh_health(self: &Arc<Self>) {
        let stale = {
            let mut c = self.mu.lock().unwrap();
            let stale = c.health_at.is_none_or(|at| at.elapsed() >= HEALTH_EVERY);
            if stale {
                c.health_at = Some(Instant::now());
            }
            stale
        };
        if stale {
            self.refresh_health();
        }
    }

    /// `outOfProcesses`: when the user's processes are at their limit, how
    /// many there are; "" otherwise.
    pub(crate) fn out_of_processes(self: &Arc<Self>) -> String {
        self.fresh_health();
        let c = self.mu.lock().unwrap();
        for p in &c.health {
            if out_of(std::slice::from_ref(p)) {
                let mut why = format!("the user's processes are at their limit ({} / {})", p.used, p.limit);
                if !p.culprit.is_empty() {
                    why += &format!(", {} of them ended processes {} never reaped", p.culprit_count, p.culprit);
                }
                return why;
            }
        }
        String::new()
    }
}

/// `userProcesses` (health_linux.go): the user's processes from /proc, and
/// RLIMIT_NPROC.
#[cfg(target_os = "linux")]
pub(crate) fn user_processes() -> std::io::Result<ProcCount> {
    use std::collections::HashMap;
    use std::os::unix::fs::MetadataExt;
    let mut pc = ProcCount::default();
    let mut rl = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: getrlimit writes the struct it is given.
    if unsafe { libc::getrlimit(libc::RLIMIT_NPROC, &mut rl) } == 0 && rl.rlim_cur != libc::RLIM_INFINITY {
        pc.limit = rl.rlim_cur;
    }
    // SAFETY: getuid cannot fail.
    let uid = unsafe { libc::getuid() };
    let mut names: HashMap<i64, String> = HashMap::new();
    let mut zombies: HashMap<i64, u32> = HashMap::new();
    for e in std::fs::read_dir("/proc")?.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Ok(pid) = name.parse::<i64>() else { continue };
        match std::fs::metadata(format!("/proc/{name}")) {
            Ok(m) if m.uid() == uid => {}
            _ => continue,
        }
        let Ok(b) = std::fs::read(format!("/proc/{name}/stat")) else { continue };
        pc.used += 1;
        // "pid (comm) state ppid …"; comm may hold spaces and parentheses.
        let s = String::from_utf8_lossy(&b);
        let (Some(open), Some(end)) = (s.find('('), s.rfind(')')) else { continue };
        if end < open {
            continue;
        }
        names.insert(pid, s[open + 1..end].to_string());
        let f: Vec<&str> = s[end + 1..].split_whitespace().collect();
        if f.len() >= 2
            && f[0] == "Z"
            && let Ok(ppid) = f[1].parse::<i64>()
        {
            *zombies.entry(ppid).or_default() += 1;
        }
    }
    for (ppid, c) in zombies {
        if c > pc.culprit_count {
            pc.culprit = names.get(&ppid).cloned().unwrap_or_default();
            pc.culprit_count = c;
        }
    }
    Ok(pc)
}

/// `userProcesses` on macOS: from sysctl (health_darwin.go, in
/// health_darwin.rs).
#[cfg(target_os = "macos")]
pub(crate) use crate::health_darwin::user_processes;

/// `userProcesses` elsewhere: Windows sets no limit on a user's
/// processes.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(crate) fn user_processes() -> std::io::Result<ProcCount> {
    Err(std::io::Error::other(if cfg!(windows) {
        "Windows sets no limit on a user's processes"
    } else {
        "the user's processes are not read on this system yet"
    }))
}

/// `diskSpace` (health_unix.go): the free and the total space, in bytes,
/// of the disk that holds dir.
#[cfg(unix)]
pub(crate) fn disk_space(dir: &std::path::Path) -> Option<(u64, u64)> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    // SAFETY: statvfs writes the struct it is given; c is a C string.
    let mut fs: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut fs) } != 0 {
        return None;
    }
    let bsize = fs.f_frsize as u64;
    Some((fs.f_bavail as u64 * bsize, fs.f_blocks as u64 * bsize))
}

/// `diskSpace` on Windows (health_windows.go): the free (to this user)
/// and the total space, in bytes, of the disk that holds dir.
#[cfg(windows)]
pub(crate) fn disk_space(dir: &std::path::Path) -> Option<(u64, u64)> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let p: Vec<u16> = dir.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    if p[..p.len() - 1].contains(&0) {
        return None; // UTF16PtrFromString refuses a NUL
    }
    let (mut free, mut total, mut total_free) = (0u64, 0u64, 0u64);
    // SAFETY: p is NUL-terminated; the counts are written by the call.
    if unsafe { GetDiskFreeSpaceExW(p.as_ptr(), &mut free, &mut total, &mut total_free) } == 0 {
        return None;
    }
    Some((free, total))
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn disk_space(_dir: &std::path::Path) -> Option<(u64, u64)> {
    None
}

/// `openFiles` (health_unix.go): how many files this process has open,
/// and its limit.
#[cfg(unix)]
pub(crate) fn open_files() -> Option<(u64, u64)> {
    let mut rl = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: getrlimit writes the struct it is given.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut rl) } != 0 {
        return None;
    }
    let dir = if cfg!(target_os = "linux") { "/proc/self/fd" } else { "/dev/fd" };
    let n = std::fs::read_dir(dir).ok()?.count() as u64;
    Some((n, rl.rlim_cur))
}

#[cfg(not(unix))]
pub(crate) fn open_files() -> Option<(u64, u64)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::Config;

    // TestUpdateFailedIsAProblem: a background update that went back is a
    // problem in the status, naming the version it went back from.
    #[test]
    fn update_failed_is_a_problem() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg =
            Config { data_dir: dir.path().to_path_buf(), update_failed: "0.2.0".into(), ..Default::default() };
        cfg.log = Some(Arc::new(|_, _, _| {}));
        let n = Machine::open(cfg).unwrap();
        assert!(
            n.check_health()
                .iter()
                .any(|p| kind(p) == MachineProblemKind::MACHINE_PROBLEM_KIND_UPDATE_FAILED && p.version == "0.2.0"),
            "no UPDATE_FAILED problem"
        );
    }

    // TestUserProcesses: the user's processes and their limit are read
    // without starting one.
    #[cfg(target_os = "linux")]
    #[test]
    fn user_processes_are_counted() {
        let pc = user_processes().unwrap();
        assert!(pc.used > 0, "no processes counted: {pc:?}");
        assert!(pc.limit == 0 || pc.used <= pc.limit * 2, "more processes than the limit allows: {pc:?}");
    }

    /// TestNearLimit.
    #[test]
    fn near_limit_cases() {
        for (used, limit, near) in [(2669, 2666, true), (2400, 2666, true), (2300, 2666, false), (5, 0, false)] {
            assert_eq!(near_limit(used, limit), near, "near_limit({used}, {limit})");
        }
    }
}

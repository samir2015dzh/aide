//! power_windows.go, trim_windows.go and memory_windows.go.

use std::sync::RwLock;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::{
    ABOVE_NORMAL_PRIORITY_CLASS, BELOW_NORMAL_PRIORITY_CLASS, GetCurrentProcess, GetPriorityClass, HIGH_PRIORITY_CLASS,
    IDLE_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS, OpenProcess, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
    PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE, PROCESS_QUERY_INFORMATION,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_INFORMATION, PROCESS_SET_QUOTA, PROCESS_VM_READ,
    ProcessPowerThrottling, REALTIME_PRIORITY_CLASS, SetPriorityClass, SetProcessInformation, SetProcessWorkingSetSize,
};

use super::Memory;

pub(super) const SUPPORTED: bool = true;

fn last_error(what: &str) -> String {
    let e = std::io::Error::last_os_error();
    format!("{what}: {}", crate::goexec::errno_text(&e))
}

/// `throttleHandle`: turns execution speed throttling on (EcoQoS on
/// Windows 11, where Task Manager shows it as efficiency mode), or back to
/// the system's own choice, and sets the priority class to match.
fn throttle_handle(h: HANDLE, on: bool) -> Result<(), String> {
    let mut st = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: 0,
        StateMask: 0,
    };
    let mut class = NORMAL_PRIORITY_CLASS;
    if on {
        st.ControlMask = PROCESS_POWER_THROTTLING_EXECUTION_SPEED;
        st.StateMask = PROCESS_POWER_THROTTLING_EXECUTION_SPEED;
        class = BELOW_NORMAL_PRIORITY_CLASS;
    }
    let mut errs = Vec::new();
    // SAFETY: st is the class's structure, with its size.
    let ok = unsafe {
        SetProcessInformation(
            h,
            ProcessPowerThrottling,
            (&raw const st).cast(),
            size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        )
    };
    if ok == 0 {
        errs.push(last_error("SetProcessInformation"));
    }
    // SAFETY: h is a process handle with PROCESS_SET_INFORMATION.
    if unsafe { SetPriorityClass(h, class) } == 0 {
        errs.push(last_error("SetPriorityClass"));
    }
    if errs.is_empty() { Ok(()) } else { Err(errs.join("\n")) }
}

pub(super) fn throttle_self(on: bool) -> Result<(), String> {
    // SAFETY: the pseudo handle of this process.
    throttle_handle(unsafe { GetCurrentProcess() }, on)
}

/// `groupPids`: the processes in the job of the tree whose first process
/// is pid (each agent's tree runs in a job of its own).
type GroupPids = Box<dyn Fn(i32) -> Vec<i32> + Send + Sync>;
static GROUP_PIDS: RwLock<Option<GroupPids>> = RwLock::new(None);

/// `SetGroupPids`: tells the saver how to find a tree's processes.
pub fn set_group_pids(f: Box<dyn Fn(i32) -> Vec<i32> + Send + Sync>) {
    *GROUP_PIDS.write().unwrap() = Some(f);
}

/// `throttle`: throttles the process pid or not; and, with tree, the
/// processes of its job too (what it started while it ran below normal
/// took that).
pub(super) fn throttle(pid: i32, on: bool, tree: bool) -> Result<(), String> {
    let mut pids = vec![pid];
    if tree && let Some(f) = GROUP_PIDS.read().unwrap().as_ref() {
        pids.extend(f(pid));
    }
    let mut errs = Vec::new();
    for (i, &p) in pids.iter().enumerate() {
        if i > 0 && p == pid {
            continue;
        }
        // SAFETY: opening a process by id; the handle is closed below.
        let h = unsafe { OpenProcess(PROCESS_SET_INFORMATION | PROCESS_QUERY_LIMITED_INFORMATION, 0, p as u32) };
        if h.is_null() {
            if i == 0 {
                errs.push(last_error(&format!("process {p}")));
            }
            continue; // gone meanwhile
        }
        if let Err(e) = throttle_handle(h, on)
            && i == 0
        {
            errs.push(e);
        }
        // SAFETY: h was opened above.
        unsafe { CloseHandle(h) };
    }
    if errs.is_empty() { Ok(()) } else { Err(errs.join("\n")) }
}

/// `priority`: this process's priority class, as Task Manager names it.
pub(super) fn priority() -> String {
    // SAFETY: the pseudo handle of this process.
    let c = unsafe { GetPriorityClass(GetCurrentProcess()) };
    if c == 0 {
        return "unknown".into();
    }
    priority_name(c)
}

fn priority_name(c: u32) -> String {
    match c {
        IDLE_PRIORITY_CLASS => "low".into(),
        BELOW_NORMAL_PRIORITY_CLASS => "below normal".into(),
        NORMAL_PRIORITY_CLASS => "normal".into(),
        ABOVE_NORMAL_PRIORITY_CLASS => "above normal".into(),
        HIGH_PRIORITY_CLASS => "high".into(),
        REALTIME_PRIORITY_CLASS => "realtime".into(),
        c => format!("{c:#x}"),
    }
}

/// `SaveAlways`: throttles this process for good: the service's
/// supervisor, which only waits on the daemon (and starts its daemon at
/// normal priority).
pub fn save_always() -> Result<(), String> {
    throttle_self(true)
}

/// `trimWorkingSet`: asks Windows to take from pid's working set every page
/// it can (SetProcessWorkingSetSize with -1, -1, as EmptyWorkingSet does):
/// they go to the standby list, still in memory for the process to touch
/// again at the cost of a soft fault, free for anything else that needs
/// memory. The working set before and after, in bytes.
pub(super) fn trim_working_set(pid: i32) -> Result<(u64, u64), String> {
    // SAFETY: opening a process by id; the handle is closed below.
    let h = unsafe {
        OpenProcess(
            PROCESS_SET_QUOTA | PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_QUERY_INFORMATION | PROCESS_VM_READ,
            0,
            pid as u32,
        )
    };
    if h.is_null() {
        return Err(last_error("OpenProcess"));
    }
    let before = working_set(h);
    // SAFETY: h has PROCESS_SET_QUOTA.
    let r = if unsafe { SetProcessWorkingSetSize(h, usize::MAX, usize::MAX) } == 0 {
        Err(last_error("SetProcessWorkingSetSize"))
    } else {
        Ok((before, working_set(h)))
    };
    // SAFETY: h was opened above.
    unsafe { CloseHandle(h) };
    r
}

fn working_set(h: HANDLE) -> u64 {
    // SAFETY: an all-zero PROCESS_MEMORY_COUNTERS is valid; cb is its size.
    unsafe {
        let mut c: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        c.cb = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        if K32GetProcessMemoryInfo(h, &mut c, c.cb) == 0 {
            return 0;
        }
        c.WorkingSetSize as u64
    }
}

/// `descendants`: the processes under pid (its children, theirs, …), as a
/// snapshot of the system's processes shows them now.
pub(super) fn descendants(pid: i32) -> Vec<i32> {
    use std::collections::{HashMap, HashSet, VecDeque};
    // SAFETY: a snapshot of the processes, closed below.
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snap == INVALID_HANDLE_VALUE {
        return Vec::new();
    }
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    // SAFETY: an all-zero PROCESSENTRY32W is valid, its size set.
    let mut e: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    e.dwSize = size_of::<PROCESSENTRY32W>() as u32;
    // SAFETY: snap is open; e is the entry to fill.
    let mut ok = unsafe { Process32FirstW(snap, &mut e) } != 0;
    while ok {
        children.entry(e.th32ParentProcessID).or_default().push(e.th32ProcessID);
        // SAFETY: as above.
        ok = unsafe { Process32NextW(snap, &mut e) } != 0;
    }
    // SAFETY: snap was opened above.
    unsafe { CloseHandle(snap) };
    let mut out = Vec::new();
    let mut seen = HashSet::from([pid as u32]);
    let mut queue = VecDeque::from([pid as u32]);
    while let Some(p) = queue.pop_front() {
        for &c in children.get(&p).into_iter().flatten() {
            if seen.insert(c) {
                out.push(c as i32);
                queue.push_back(c);
            }
        }
    }
    out
}

/// `readMemory`: GlobalMemoryStatusEx.
pub(super) fn read_memory() -> Option<Memory> {
    // SAFETY: an all-zero MEMORYSTATUSEX is valid, its length set.
    unsafe {
        let mut st: MEMORYSTATUSEX = std::mem::zeroed();
        st.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        if GlobalMemoryStatusEx(&mut st) == 0 {
            return None;
        }
        Some(Memory { total: st.ullTotalPhys, available: st.ullAvailPhys })
    }
}

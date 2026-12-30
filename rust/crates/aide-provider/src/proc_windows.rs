//! Each agent runs in a job object of its own
//! (docs/windows.md §4.3). It starts suspended and joins its job before it
//! runs, so none of its descendants ever runs outside the job. Ending the
//! job ends them all, and so does aided's exit: its jobs' last handles
//! close. There are no spawn helpers on Windows: CreateProcess copies no
//! descriptor table.

use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};

use windows_sys::Win32::Foundation::{CloseHandle, ERROR_MORE_DATA, GetLastError, HANDLE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicProcessIdList, JobObjectExtendedLimitInformation,
    QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Threading::{
    CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, CREATE_SUSPENDED, NORMAL_PRIORITY_CLASS, OpenProcess,
    PROCESS_SET_QUOTA, PROCESS_SUSPEND_RESUME, PROCESS_TERMINATE, TerminateProcess,
};

use crate::Error;

/// A job's handle, kept in [`JOBS`] (a HANDLE is a pointer).
#[derive(Clone, Copy)]
struct Job(HANDLE);

// SAFETY: a job handle is a kernel object's: any thread may use it, and
// JOBS' lock keeps it from use after release_group closes it.
unsafe impl Send for Job {}

/// `jobs` and `killedJobs`: the job of each process tree this daemon
/// runs, by the pid of its first process (the "pgid" the shared code
/// passes around); the trees killed before they joined theirs. One lock
/// keeps kill_group and group_pids from using a handle after
/// release_group closes it.
struct Jobs {
    jobs: HashMap<i32, Job>,
    killed: HashSet<i32>,
}

static JOBS: LazyLock<Mutex<Jobs>> =
    LazyLock::new(|| Mutex::new(Jobs { jobs: HashMap::new(), killed: HashSet::new() }));

fn jobs() -> std::sync::MutexGuard<'static, Jobs> {
    JOBS.lock().unwrap_or_else(|p| p.into_inner())
}

fn last_error() -> std::io::Error {
    // SAFETY: GetLastError reads this thread's last error.
    std::io::Error::from_raw_os_error(unsafe { GetLastError() } as i32)
}

/// `setGroup`: the child starts suspended, with a console no window
/// shows, at normal priority: without it a child of aided's power saving
/// would take its below normal, and agents never run
/// slowed.
pub(crate) fn set_group(cmd: &mut tokio::process::Command) {
    cmd.creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP | NORMAL_PRIORITY_CLASS);
}

/// `ntResumeProcess`: ntdll's NtResumeProcess, which resumes every thread
/// of a process (std keeps no handle of its first thread).
type NtResume = unsafe extern "system" fn(HANDLE) -> i32;

static NT_RESUME_PROCESS: LazyLock<Option<NtResume>> = LazyLock::new(|| {
    let ntdll: Vec<u16> = "ntdll.dll\0".encode_utf16().collect();
    // SAFETY: ntdll is in every process; the names are NUL-terminated.
    unsafe {
        let m = GetModuleHandleW(ntdll.as_ptr());
        if m.is_null() {
            return None;
        }
        // SAFETY: NtResumeProcess(HANDLE) -> NTSTATUS is its signature.
        GetProcAddress(m, c"NtResumeProcess".as_ptr().cast()).map(|f| std::mem::transmute::<_, NtResume>(f))
    }
});

/// `joinGroup`: puts the suspended child pid into a new job, then lets it
/// run.
pub(crate) fn join_group(pid: i32) -> Result<(), Error> {
    // SAFETY: plain Win32 calls on handles this function owns; each is
    // closed on every path but the job's, which JOBS then keeps.
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return Err(Error::new(format!("job object: {}", last_error())));
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&raw const info).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        ) == 0
        {
            let e = last_error();
            CloseHandle(job);
            return Err(Error::new(format!("job object: {e}")));
        }
        let h = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE | PROCESS_SUSPEND_RESUME, 0, pid as u32);
        if h.is_null() {
            let e = last_error();
            CloseHandle(job);
            return Err(Error::new(format!("process {pid}: {e}")));
        }
        let close = |r: Result<(), Error>| {
            CloseHandle(h);
            r
        };
        if AssignProcessToJobObject(job, h) == 0 {
            let e = last_error();
            CloseHandle(job);
            return close(Err(Error::new(format!("job object: {e}"))));
        }
        // The job is registered before the process resumes, so a kill_group
        // meanwhile ends the job; one that ran before keeps it from resuming.
        {
            let mut j = jobs();
            if j.killed.remove(&pid) {
                drop(j);
                TerminateJobObject(job, 1);
                CloseHandle(job);
                return close(Err(Error::new("process cancelled before resume")));
            }
            j.jobs.insert(pid, Job(job));
        }
        let st = match *NT_RESUME_PROCESS {
            Some(resume) => resume(h),
            None => -1,
        };
        if st != 0 {
            jobs().jobs.remove(&pid);
            TerminateJobObject(job, 1);
            CloseHandle(job);
            return close(Err(Error::new(format!("resuming process {pid}: NTSTATUS {:#x}", st as u32))));
        }
        close(Ok(()))
    }
}

/// `killGroup`: ends the whole tree now; a tree not in a job yet is
/// marked, so it never resumes, and its first process ended.
pub(crate) fn kill_group(pgid: i32) {
    let mut j = jobs();
    if let Some(job) = j.jobs.get(&pgid) {
        // SAFETY: the handle is open while JOBS holds it, and the lock is held.
        unsafe { TerminateJobObject(job.0, 1) };
        return;
    }
    j.killed.insert(pgid);
    drop(j);
    // SAFETY: a handle opened and closed here.
    unsafe {
        let h = OpenProcess(PROCESS_TERMINATE, 0, pgid as u32);
        if !h.is_null() {
            TerminateProcess(h, 1);
            CloseHandle(h);
        }
    }
}

/// Whether the tree of pid was marked as ended before it joined its job.
#[cfg(test)]
pub(crate) fn killed(pid: i32) -> bool {
    jobs().killed.contains(&pid)
}

/// `releaseGroup`: ends what is left of the tree and forgets its job.
pub(crate) fn release_group(pgid: i32) {
    let mut j = jobs();
    j.killed.remove(&pgid);
    if let Some(job) = j.jobs.remove(&pgid) {
        // SAFETY: the handle was open in JOBS; it is closed once, here.
        unsafe {
            TerminateJobObject(job.0, 1);
            CloseHandle(job.0);
        }
    }
}

/// `GroupPids`: the processes now in the job of the tree whose first
/// process is pgid; none for a tree this daemon did not start.
pub fn group_pids(pgid: i32) -> Vec<i32> {
    let j = jobs();
    let Some(job) = j.jobs.get(&pgid) else { return Vec::new() };
    // JOBOBJECT_BASIC_PROCESS_ID_LIST: two DWORD counts, then the ids
    // (ULONG_PTR); usize-aligned here.
    const WORD: usize = size_of::<usize>();
    let mut n = 64usize;
    while n <= 1 << 16 {
        let mut buf = vec![0usize; 8 / WORD + n];
        let len = (buf.len() * WORD) as u32;
        // SAFETY: buf is len bytes; the handle is open while the lock is held.
        let ok = unsafe {
            QueryInformationJobObject(
                job.0,
                JobObjectBasicProcessIdList,
                buf.as_mut_ptr().cast(),
                len,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            // SAFETY: GetLastError reads this thread's last error.
            if unsafe { GetLastError() } == ERROR_MORE_DATA {
                n *= 4;
                continue;
            }
            return Vec::new();
        }
        let bytes: &[u8] =
            // SAFETY: buf's own memory, as bytes.
            unsafe { std::slice::from_raw_parts(buf.as_ptr().cast(), buf.len() * WORD) };
        let listed = u32::from_ne_bytes(bytes[4..8].try_into().expect("4 bytes")) as usize;
        let first = 8 / WORD;
        return buf[first..first + listed.min(n)].iter().map(|&p| p as i32).collect();
    }
    Vec::new()
}

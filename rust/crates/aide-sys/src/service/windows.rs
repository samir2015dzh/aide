//! `service_windows.go`: on Windows aided runs from a Task Scheduler task
//! of this user's, at logon, so no administrator is needed (docs/windows.md
//! §4.4). The task runs aidedw.exe, aided's windowless twin (a console
//! program started at logon would open a console window), with
//! --supervise: Task Scheduler restarts a task that fails to start, not a
//! program that exits, so the supervisor restarts the daemon itself.

use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime};

use aide_base::{brandenv, flock, legacy, paths};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, LocalFree};
use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_SUSPENDED, GetCurrentProcess, NORMAL_PRIORITY_CLASS, OpenProcessToken,
};

use super::text::{self, TaskState, escape_arg, xml_escape};
use super::{Error, Kind, NEW_TASK};
use crate::goexec::{self, path_err, trim_space};

/// `taskName`: this user's task: tasks share one namespace per computer.
/// An installation from before the rename keeps its task's name while it
/// has that task.
fn task_name() -> &'static str {
    static TASK: OnceLock<String> = OnceLock::new();
    TASK.get_or_init(|| {
        let u: String = std::env::var("USERNAME")
            .unwrap_or_default()
            .chars()
            .map(|r| if "\\/:*?\"<>|".contains(r) { '_' } else { r })
            .collect();
        let old = format!("{} ({u})", legacy::LOGON_TASK);
        if schtasks(&["/Query", "/TN", &old]).is_ok() {
            return old;
        }
        format!("{NEW_TASK} ({u})")
    })
}

/// `definition`: where Install keeps the task it registered for data_dir:
/// in data_dir, so that installing the service makes no directory the data
/// directory's choice has not made.
fn definition(data_dir: &str) -> PathBuf {
    Path::new(data_dir).join("service").join("aided.xml")
}

/// `os.UserCacheDir`: %LocalAppData%.
fn cache_dir() -> String {
    std::env::var("LocalAppData").unwrap_or_default()
}

/// `definitions`: the places a task's definition for data_dir may be: its
/// own, where an installation from before the rename kept it, and where the
/// first build after the rename put it, whatever the data directory.
fn definitions(data_dir: &str) -> [PathBuf; 3] {
    let cache = PathBuf::from(cache_dir());
    [
        definition(data_dir),
        cache.join(legacy::DATA_DIR_TITLE).join("service").join(format!("{}.xml", legacy::DAEMON)),
        cache.join("Aide").join("service").join("aided.xml"),
    ]
}

/// `stray`: removes what the first build after the rename made outside the
/// data directory: its task definition, and the folders that only held it.
fn stray(data_dir: &str) {
    let dir = PathBuf::from(cache_dir()).join("Aide");
    let clean = |p: &Path| p.components().collect::<PathBuf>().to_string_lossy().to_lowercase();
    if clean(&dir) == clean(Path::new(data_dir)) {
        return;
    }
    let _ = fs::remove_file(dir.join("service").join("aided.xml"));
    let _ = fs::remove_dir(dir.join("service")); // only while empty
    let _ = fs::remove_dir(&dir); // the same
}

/// `windowless`: aidedw.exe next to bin, when there is one.
fn windowless(bin: &str) -> String {
    let w = Path::new(bin).parent().unwrap_or(Path::new("")).join("aidedw.exe");
    if w.exists() { w.to_string_lossy().into_owned() } else { bin.into() }
}

fn schtasks(args: &[&str]) -> Result<(), Error> {
    let mut cmd = Command::new("schtasks");
    cmd.args(args).creation_flags(CREATE_NO_WINDOW);
    let (out, r) = goexec::combined_output(&mut cmd);
    r.map_err(|e| Error::new(format!("schtasks {}: {e}: {}", args[0], trim_space(&out))))
}

/// This process's user's SID, as "S-1-5-…".
fn user_sid() -> Result<String, Error> {
    let fail = |what: &str| Error::new(format!("{what}: {}", goexec::errno_text(&std::io::Error::last_os_error())));
    // SAFETY: each call gets buffers of the sizes it is told, and every
    // handle and allocation is given back before returning.
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(fail("OpenProcessToken"));
        }
        let mut n = 0u32;
        GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut n);
        let mut buf = vec![0u64; (n as usize).div_ceil(8)];
        let ok = GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), n, &mut n);
        CloseHandle(token);
        if ok == 0 {
            return Err(fail("GetTokenInformation"));
        }
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut s: *mut u16 = std::ptr::null_mut();
        if ConvertSidToStringSidW(user.User.Sid, &mut s) == 0 {
            return Err(fail("ConvertSidToStringSidW"));
        }
        let len = (0..).take_while(|&i| *s.add(i) != 0).count();
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(s, len));
        LocalFree(s.cast());
        Ok(sid)
    }
}

/// `Install`: registers and starts the task running `bin run`, with args
/// before its data directory (a trusted device: --owner --no-machine). The
/// daemon writes its own log, under data_dir.
pub fn install(bin: &str, data_dir: &str, _log_dir: &str, args: &[String]) -> Result<(), Error> {
    let sid = user_sid()?;
    let mut argv = vec!["run".to_string(), "--supervise".into()];
    argv.extend(args.iter().cloned());
    argv.extend(["--data-dir".to_string(), data_dir.into()]);
    stray(data_dir);
    let path = definition(data_dir);
    let p = path.to_string_lossy().into_owned();
    let parent = path.parent().unwrap_or(Path::new("")).to_string_lossy().into_owned();
    fs::create_dir_all(&parent).map_err(|e| Error::new(path_err("mkdir", &parent, &e)))?;
    fs::write(&path, text::utf16_file(&text::task_xml(&windowless(bin), &argv, &sid)))
        .map_err(|e| Error::new(path_err("open", &p, &e)))?;
    let _ = schtasks(&["/End", "/TN", task_name()]); // an older one, still running
    schtasks(&["/Create", "/TN", task_name(), "/XML", &p, "/F"])?;
    schtasks(&["/Run", "/TN", task_name()])
}

/// `Uninstall`.
pub fn uninstall() -> Result<(), Error> {
    let _ = schtasks(&["/End", "/TN", task_name()]);
    for d in definitions(&paths::data_dir()) {
        let _ = fs::remove_file(d);
    }
    if !installed() {
        return Ok(());
    }
    schtasks(&["/Delete", "/TN", task_name(), "/F"])
}

/// `Restart`: restarts the installed task, and with it the daemon.
pub fn restart() -> Result<(), Error> {
    let _ = schtasks(&["/End", "/TN", task_name()]);
    schtasks(&["/Run", "/TN", task_name()])
}

/// `queryTask`.
fn query_task() -> Option<TaskState> {
    let script = format!(
        "$t = Get-ScheduledTask -TaskName '{}' -ErrorAction Stop; $i = $t | Get-ScheduledTaskInfo; \
         $t.State.ToString(); $t.Actions[0].Execute; $i.LastTaskResult; if ($i.LastRunTime) {{ $i.LastRunTime.ToString('yyyy-MM-dd HH:mm:ss') }}",
        task_name().replace('\'', "''")
    );
    let mut cmd = Command::new("powershell");
    cmd.args(["-NoProfile", "-NonInteractive", "-Command", &script]).creation_flags(CREATE_NO_WINDOW);
    let out = goexec::output(&mut cmd).ok()?;
    Some(text::parse_task_state(&String::from_utf8_lossy(&out)))
}

/// `Running`: whether the installed task is running now.
pub fn running() -> bool {
    query_task().is_some_and(|t| t.state == "Running")
}

/// `AtBoot`: whether the service starts by itself at logon, as a
/// LaunchAgent does: its task is there, not disabled, and the program it
/// starts is there (工单 #128).
pub fn at_boot() -> bool {
    query_task().is_some_and(|t| t.will_start().is_empty())
}

/// `NotRunningWhy`: why the installed service is not running, as far as
/// Task Scheduler knows: the task cannot start, or how its last run ended.
pub fn not_running_why() -> String {
    let Some(t) = query_task() else { return String::new() };
    let why = t.will_start();
    if !why.is_empty() {
        return why;
    }
    t.last_run_text()
}

/// `Installed`.
pub fn installed() -> bool {
    schtasks(&["/Query", "/TN", task_name()]).is_ok()
}

/// `supervisorEnv`: marks a daemon its supervisor started: the logon
/// task's (AIDE_SUPERVISED, or the old prefix's: a supervisor from before
/// the rename sets that).
const SUPERVISOR_ENV: &str = "SUPERVISED";

/// `Supervised`: whether this process is the installed service's daemon
/// for data_dir, which its supervisor starts again when it exits after an
/// update (docs/machine-updates.md).
pub fn supervised(data_dir: &str) -> bool {
    brandenv::get(SUPERVISOR_ENV) == "1" && installed_for(data_dir)
}

/// `ReloadOldJob` is for launchd, which keeps a job as it loaded it.
pub fn reload_old_job(_data_dir: &str) -> (bool, Option<Error>) {
    (false, None)
}

/// `DelegateMemory` is for systemd (the agents' memory guard is Linux's).
pub fn delegate_memory(_data_dir: &str) -> (bool, Option<Error>) {
    (false, None)
}

/// `InstalledFor`: whether the installed service runs the machine in
/// data_dir.
pub fn installed_for(data_dir: &str) -> bool {
    let arg = xml_escape(&format!(" --data-dir {}", escape_arg(data_dir))) + "</Arguments>";
    for d in definitions(data_dir) {
        if let Ok(b) = fs::read(d)
            && text::from_utf16(&b).contains(&arg)
        {
            return installed();
        }
    }
    false
}

/// `RunInBackground` is for Linux and macOS: Setup.exe installs the logon
/// task.
pub fn run_in_background(_bin: &str, _data_dir: &str) -> Result<u32, Error> {
    Err(Error { kind: Kind::Unsupported, msg: "unsupported operation".into() })
}

/// `Supervise`: runs exe with args, the daemon, in a job of its own (it
/// ends with the supervisor), and starts it again whenever it exits but for
/// a clean stop (exit status 0): soon at first, then backing off. A clean
/// stop after an update replaced exe starts the new program at once. One
/// supervisor runs per data directory: the logon task's and the app's may
/// start together, and the second one leaves.
pub fn supervise(data_dir: &str, exe: &str, args: &[String]) -> Result<(), Error> {
    let lock =
        flock::acquire(Path::new(data_dir).join("run").join("supervisor")).map_err(|e| Error::new(e.to_string()))?;
    // It only waits on the daemon: below normal and throttled for good
    // (docs/resident.md §2); the daemon starts at normal and saves by itself.
    let _ = crate::resident::save_always();
    let stamp = |p: &str| fs::metadata(p).ok().map(|m| (m.modified().unwrap_or(SystemTime::UNIX_EPOCH), m.len()));
    let mut backoff = Duration::from_secs(1);
    loop {
        let began = Instant::now();
        let before = stamp(exe);
        if let Ok(0) = run_in_job(exe, args) {
            // Not the file's ID: Windows reads it by path when asked, so
            // before would be the new program too.
            if let (Some(b), Some(a)) = (before, stamp(exe))
                && a != b
            {
                continue; // updated
            }
            lock.release();
            return Ok(());
        }
        if began.elapsed() > Duration::from_secs(60) {
            backoff = Duration::from_secs(1);
        }
        std::thread::sleep(backoff);
        backoff = (2 * backoff).min(Duration::from_secs(60));
    }
}

/// A job's handle, closed (and the daemon in it ended) when dropped.
struct Job(HANDLE);

impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: the job's handle, closed once.
        unsafe { CloseHandle(self.0) };
    }
}

fn run_in_job(exe: &str, args: &[String]) -> Result<i32, String> {
    let last = || goexec::errno_text(&std::io::Error::last_os_error());
    // SAFETY: a job with no name or security attributes.
    let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if job.is_null() {
        return Err(last());
    }
    let job = Job(job); // ends the daemon if it is still there
    // SAFETY: an all-zero JOBOBJECT_EXTENDED_LIMIT_INFORMATION is valid.
    let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: info is the class's structure, with its size.
    let ok = unsafe {
        SetInformationJobObject(
            job.0,
            JobObjectExtendedLimitInformation,
            (&raw const info).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    };
    if ok == 0 {
        return Err(last());
    }
    let mut cmd = Command::new(exe);
    cmd.args(args);
    for kv in brandenv::both(SUPERVISOR_ENV, "1") {
        if let Some((k, v)) = kv.split_once('=') {
            cmd.env(k, v);
        }
    }
    cmd.creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW | NORMAL_PRIORITY_CLASS);
    let mut child = cmd.spawn().map_err(|e| goexec::path_err("fork/exec", exe, &e))?;
    use std::os::windows::io::AsRawHandle;
    let h = child.as_raw_handle() as HANDLE;
    // SAFETY: h is the child's process handle, which it holds open.
    let mut r = if unsafe { AssignProcessToJobObject(job.0, h) } == 0 { Err(last()) } else { Ok(()) };
    if r.is_ok() {
        let st = nt_resume_process(h);
        if st != 0 {
            r = Err(format!("resuming the daemon: NTSTATUS {st:#x}"));
        }
    }
    if let Err(e) = r {
        let _ = child.kill();
        let _ = child.wait();
        return Err(e);
    }
    let st = child.wait().map_err(|e| e.to_string())?;
    Ok(st.code().unwrap_or(-1))
}

/// ntdll's NtResumeProcess: std starts a process without giving its
/// thread's handle, as Go's os/exec does.
fn nt_resume_process(h: HANDLE) -> u32 {
    type Resume = unsafe extern "system" fn(HANDLE) -> i32;
    static PROC: OnceLock<Option<Resume>> = OnceLock::new();
    let f = PROC.get_or_init(|| {
        let name: Vec<u16> = "ntdll.dll\0".encode_utf16().collect();
        // SAFETY: ntdll is in every process; the name is NUL-terminated,
        // and NtResumeProcess has this signature.
        unsafe {
            let m = GetModuleHandleW(name.as_ptr());
            if m.is_null() {
                return None;
            }
            GetProcAddress(m, c"NtResumeProcess".as_ptr().cast()).map(|p| std::mem::transmute::<_, Resume>(p))
        }
    });
    match f {
        // SAFETY: h is a process handle opened with the rights to resume it.
        Some(f) => unsafe { f(h) as u32 },
        None => 0xC000_0139, // STATUS_ENTRYPOINT_NOT_FOUND
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Env, TempDir};

    /// A second supervisor of a data directory leaves at once; the only one
    /// ends when the daemon stops cleanly.
    #[test]
    fn supervise_once() {
        let dir = TempDir::new();
        let lock = flock::acquire(dir.path().join("run").join("supervisor")).unwrap();
        let args = |c: &str| vec!["/c".to_string(), "exit".into(), c.into()];
        assert!(supervise(&dir.str(), "cmd.exe", &args("1")).is_err(), "a second supervisor ran");
        lock.release();
        supervise(&dir.str(), "cmd.exe", &args("0")).unwrap();
    }

    /// The task's definition follows the data directory, and the folder the
    /// first build after the rename left only for it goes.
    #[test]
    fn definition_follows_the_data_directory() {
        let _one = crate::testutil::one_at_a_time();
        let write = |f: &Path| {
            fs::create_dir_all(f.parent().unwrap()).unwrap();
            fs::write(f, "x").unwrap();
        };
        let mut env = Env::new();
        env.set("AIDE_DATA_DIR", "");
        env.set(&format!("{}DATA_DIR", legacy::ENV_PREFIX), "");
        let local = TempDir::new();
        env.set("LOCALAPPDATA", &local.str());
        write(&local.path().join(legacy::DATA_DIR_TITLE).join("owner").join("current"));
        write(&local.path().join("Aide").join("service").join("aided.xml"));
        let data_dir = paths::data_dir();
        assert_eq!(PathBuf::from(&data_dir), local.path().join(legacy::DATA_DIR_TITLE));
        assert_eq!(definition(&data_dir), local.path().join(legacy::DATA_DIR_TITLE).join("service").join("aided.xml"));
        stray(&data_dir);
        assert!(!local.path().join("Aide").exists(), "%LocalAppData%\\Aide left");
        assert_eq!(paths::data_dir(), data_dir);

        let local = TempDir::new();
        env.set("LOCALAPPDATA", &local.str());
        let data_dir = paths::data_dir();
        assert_eq!(PathBuf::from(&data_dir), local.path().join("Aide"));
        write(&definition(&data_dir));
        stray(&data_dir);
        assert!(definition(&data_dir).exists(), "new computer: the definition went");
        assert_eq!(paths::data_dir(), data_dir);
    }
}

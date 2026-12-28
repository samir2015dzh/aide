//! `runningapp_windows.go`: whether a coding agent's desktop app runs now,
//! from Windows' process list: each process's program name, then for the
//! app's own the command line and start time this user may read.

use std::sync::LazyLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, LocalFree};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
use windows_sys::Win32::UI::Shell::CommandLineToArgvW;

use crate::runningapp::is_app_itself;
use crate::winapps::{processes, wide};

/// `RunningApp`: when the desktop app named one of names (its program's
/// file name, without .exe) that runs now for this user started; None when
/// it doesn't run. known is false where that can't be told.
pub fn running_app(names: &[&str]) -> (Option<SystemTime>, bool) {
    let mut started: Option<SystemTime> = None;
    let mut unread = false;
    for (pid, exe) in processes() {
        if !is_app_itself(std::slice::from_ref(&exe), names) {
            continue; // not one of its processes at all
        }
        let Some((mut args, at)) = proc_details(pid) else {
            unread = true; // another user's, or gone since
            continue;
        };
        args[0] = exe;
        if is_app_itself(&args, names) && started.is_none_or(|s| at < s) {
            started = Some(at);
        }
    }
    (started, started.is_some() || !unread)
}

/// ntdll's NtQueryInformationProcess.
type NtQuery = unsafe extern "system" fn(HANDLE, i32, *mut core::ffi::c_void, u32, *mut u32) -> i32;

static NT_QUERY_INFORMATION_PROCESS: LazyLock<Option<NtQuery>> = LazyLock::new(|| {
    let ntdll = wide("ntdll.dll");
    // SAFETY: ntdll is in every process; the names are NUL-terminated, and
    // the signature is NtQueryInformationProcess's.
    unsafe {
        let m = GetModuleHandleW(ntdll.as_ptr());
        if m.is_null() {
            return None;
        }
        GetProcAddress(m, c"NtQueryInformationProcess".as_ptr().cast()).map(|f| std::mem::transmute::<_, NtQuery>(f))
    }
});

/// ProcessCommandLineInformation.
const PROCESS_COMMAND_LINE_INFORMATION: i32 = 60;

/// FILETIME's 100 ns ticks from 1601 to 1970.
const EPOCH_TICKS: u64 = 116_444_736_000_000_000;

/// `procDetails`: pid's command line and when it started; None when this
/// user may not ask.
fn proc_details(pid: u32) -> Option<(Vec<String>, SystemTime)> {
    let query = (*NT_QUERY_INFORMATION_PROCESS)?;
    // SAFETY: a process handle owned here and closed at the end; buf is
    // len bytes, usize-aligned, as the UNICODE_STRING it receives needs.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let out = (|| {
            let z = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
            let (mut created, mut exited, mut kernel, mut user) = (z, z, z, z);
            if GetProcessTimes(h, &mut created, &mut exited, &mut kernel, &mut user) == 0 {
                return None;
            }
            // A UNICODE_STRING, its text after it in the same buffer (at
            // most 64 KiB).
            let mut buf = vec![0u64; ((64 << 10) + 64) / 8];
            let mut n = 0u32;
            if query(h, PROCESS_COMMAND_LINE_INFORMATION, buf.as_mut_ptr().cast(), (buf.len() * 8) as u32, &mut n) != 0
            {
                return None;
            }
            let base = buf.as_ptr().cast::<u8>();
            let len = usize::from(u16::from_ne_bytes([*base, *base.add(1)])) / 2;
            let text = *base.add(size_of::<usize>()).cast::<*const u16>();
            let line = if len == 0 || text.is_null() {
                String::new()
            } else {
                String::from_utf16_lossy(std::slice::from_raw_parts(text, len))
            };
            let args = decompose(line.trim())?;
            let ticks = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
            let at = UNIX_EPOCH + Duration::from_nanos(ticks.checked_sub(EPOCH_TICKS)?.saturating_mul(100));
            Some((args, at))
        })();
        CloseHandle(h);
        out
    }
}

/// `windows.DecomposeCommandLine`: a command line as CommandLineToArgvW
/// splits it; None for an empty one.
fn decompose(line: &str) -> Option<Vec<String>> {
    if line.is_empty() {
        return None;
    }
    let w = wide(line);
    let mut argc = 0i32;
    // SAFETY: w is NUL-terminated; the array CommandLineToArgvW gives is
    // read argc long, then freed with LocalFree.
    unsafe {
        let argv = CommandLineToArgvW(w.as_ptr(), &mut argc);
        if argv.is_null() {
            return None;
        }
        let mut args = Vec::with_capacity(argc as usize);
        for i in 0..argc as usize {
            let p = *argv.add(i);
            let mut n = 0;
            while *p.add(n) != 0 {
                n += 1;
            }
            args.push(String::from_utf16_lossy(std::slice::from_raw_parts(p, n)));
        }
        LocalFree(argv.cast());
        (!args.is_empty()).then_some(args)
    }
}

//! Programs run as Go's os/exec runs them, with its errors' words: what the
//! service's messages quote (`systemctl --user restart …: exit status 1: …`).

use std::io;
use std::process::{Command, ExitStatus, Stdio};

/// `*exec.ExitError`'s text: "exit status 1", "signal: killed".
fn status_text(st: ExitStatus) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = st.signal() {
            return format!("signal: {}", signal_name(sig));
        }
    }
    format!("exit status {}", st.code().unwrap_or(-1))
}

#[cfg(unix)]
fn signal_name(sig: i32) -> String {
    let name = match sig {
        1 => "hangup",
        2 => "interrupt",
        3 => "quit",
        4 => "illegal instruction",
        5 => "trace/breakpoint trap",
        6 => "aborted",
        7 if cfg!(target_os = "linux") => "bus error",
        8 => "floating point exception",
        9 => "killed",
        11 => "segmentation fault",
        13 => "broken pipe",
        14 => "alarm clock",
        15 => "terminated",
        _ => return format!("signal {sig}"),
    };
    name.into()
}

/// The error starting the program, as Go words it.
fn start_text(cmd: &Command, e: &io::Error) -> String {
    let name = cmd.get_program().to_string_lossy().into_owned();
    if e.kind() == io::ErrorKind::NotFound && !name.contains('/') && !name.contains('\\') {
        return format!("exec: {name:?}: executable file not found in $PATH");
    }
    format!("fork/exec {name}: {e}")
}

/// `cmd.Run()`: with Go's default of no stdin, stdout or stderr from this
/// process (the null device).
#[cfg_attr(windows, allow(dead_code))] // Windows' service runs schtasks for its output
pub fn run(cmd: &mut Command) -> Result<(), String> {
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    match cmd.status() {
        Err(e) => Err(start_text(cmd, &e)),
        Ok(st) if st.success() => Ok(()),
        Ok(st) => Err(status_text(st)),
    }
}

/// `cmd.CombinedOutput()`: stdout and stderr in one pipe, as Go's, in the
/// order the program wrote them.
pub fn combined_output(cmd: &mut Command) -> (Vec<u8>, Result<(), String>) {
    let pipe = io::pipe().and_then(|(r, w)| Ok((r, w.try_clone()?, w)));
    let (mut r, w2, w) = match pipe {
        Ok(p) => p,
        Err(e) => return (Vec::new(), Err(start_text(cmd, &e))),
    };
    cmd.stdin(Stdio::null()).stdout(w).stderr(w2);
    let spawned = cmd.spawn();
    // The write ends cmd still holds go, or the read below never ends.
    cmd.stdout(Stdio::null()).stderr(Stdio::null());
    let mut child = match spawned {
        Ok(c) => c,
        Err(e) => return (Vec::new(), Err(start_text(cmd, &e))),
    };
    let mut out = Vec::new();
    let _ = io::Read::read_to_end(&mut r, &mut out);
    match child.wait() {
        Err(e) => (out, Err(e.to_string())),
        Ok(st) if st.success() => (out, Ok(())),
        Ok(st) => (out, Err(status_text(st))),
    }
}

/// `cmd.Output()`: stdout, stderr kept from this process's.
pub fn output(cmd: &mut Command) -> Result<Vec<u8>, String> {
    cmd.stdin(Stdio::null());
    match cmd.output() {
        Err(e) => Err(start_text(cmd, &e)),
        Ok(o) if o.status.success() => Ok(o.stdout),
        Ok(o) => Err(status_text(o.status)),
    }
}

/// `exec.LookPath`: the program name runs as, in $PATH.
#[cfg(unix)]
pub fn look_path(name: &str) -> Option<std::path::PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let exec =
        |p: &std::path::Path| std::fs::metadata(p).is_ok_and(|m| !m.is_dir() && m.permissions().mode() & 0o111 != 0);
    if name.contains('/') {
        return exec(name.as_ref()).then(|| name.into());
    }
    let path = std::env::var("PATH").unwrap_or_default();
    for dir in path.split(':') {
        let dir = if dir.is_empty() { "." } else { dir };
        let p = std::path::Path::new(dir).join(name);
        if exec(&p) {
            return Some(p);
        }
    }
    None
}

/// Trims what Go's bytes.TrimSpace trims (ASCII and Unicode white space).
pub fn trim_space(b: &[u8]) -> String {
    String::from_utf8_lossy(b).trim().to_string()
}

/// Go's text of a system error: its errno's words as Go's table has them
/// (the C library's, starting lower case), else Rust's.
pub fn errno_text(e: &io::Error) -> String {
    #[cfg(unix)]
    if let Some(n) = e.raw_os_error() {
        // SAFETY: strerror returns a NUL-terminated string the C library
        // keeps; it is copied at once.
        let s = unsafe { std::ffi::CStr::from_ptr(libc::strerror(n)) }.to_string_lossy().into_owned();
        let mut c = s.chars();
        return match c.next() {
            Some(f) => f.to_lowercase().chain(c).collect(),
            None => s,
        };
    }
    #[cfg(windows)]
    if let Some(n) = e.raw_os_error() {
        // Go's syscall.Errno.Error() on Windows: FormatMessage's text
        // without its line end, as Rust's, which adds " (os error N)".
        let s = e.to_string();
        return s.strip_suffix(&format!(" (os error {n})")).unwrap_or(&s).to_string();
    }
    e.to_string()
}

/// `*fs.PathError`'s text: "open /x/y: permission denied".
pub fn path_err(op: &str, path: &str, e: &io::Error) -> String {
    format!("{op} {path}: {}", errno_text(e))
}

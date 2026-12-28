//! The login shell's PATH and environment.

use std::io::{self, Read};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use super::{LIST_SEP, split_list, timeout};
use crate::gosys::errno_text;
use crate::spawn::{WaitStatus, exit_err};

/// How long, once the login shell exited or was killed, its output may
/// take to arrive.
const WAIT_DELAY: Duration = Duration::from_secs(2);

/// The login shell's PATH, once read, is kept (reading it starts a shell).
pub(super) const REFRESH_AFTER: Option<Duration> = None;

/// What names the temp folder in a child's environment.
pub(super) const TEMP_VARS: &[&str] = &["TMPDIR"];

pub(super) fn same_name(a: &str, b: &str) -> bool {
    a == b
}

/// Windows' (the registry's user PATH).
pub fn on_user_path(_dir: &str, _on: bool) -> io::Result<()> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "unsupported operation"))
}

/// Where the PATH comes from, for diagnostics.
pub fn source() -> String {
    format!("{} -lic", shell())
}

fn shell() -> String {
    match std::env::var("SHELL") {
        Ok(sh) if !sh.is_empty() => sh,
        _ => "/bin/sh".into(),
    }
}

/// Go's `filepath.Base`.
fn base(p: &str) -> String {
    if p.is_empty() {
        return ".".into();
    }
    let p = p.trim_end_matches('/');
    if p.is_empty() {
        return "/".into();
    }
    p.rsplit('/').next().unwrap_or(p).to_string()
}

/// What reads one of the shell's pipes: what it read so far, and word
/// once the pipe closed.
struct PipeReader {
    buf: Arc<Mutex<Vec<u8>>>,
    done: mpsc::Receiver<()>,
}

/// Reads fd until it closes or stop is set (then the descriptor is
/// closed, as os/exec closes the pipes WaitDelay after the shell went).
fn read_pipe(fd: OwnedFd, stop: Arc<AtomicBool>) -> PipeReader {
    let buf = Arc::new(Mutex::new(Vec::new()));
    let (tx, done) = mpsc::channel();
    let b = buf.clone();
    std::thread::spawn(move || {
        let mut f = std::fs::File::from(fd);
        let mut chunk = [0u8; 8192];
        while !stop.load(Ordering::Relaxed) {
            let mut pfd = libc::pollfd { fd: f.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            // SAFETY: one valid pollfd.
            let r = unsafe { libc::poll(&mut pfd, 1, 100) };
            if r < 0 && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted || r == 0 {
                continue;
            }
            match f.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => b.lock().unwrap_or_else(|p| p.into_inner()).extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        let _ = tx.send(());
    });
    PipeReader { buf, done }
}

/// How running the shell went wrong, worded as os/exec words it.
enum Failure {
    /// It could not start (`errno` of fork/exec).
    Start(String, Option<i32>),
    /// It did not exit successfully.
    Exit(String),
}

/// The shell's stdout, stderr, and what went wrong, if anything; with
/// whether the timeout ended it.
fn run(sh: &str, script: &str) -> (Vec<u8>, String, Option<Failure>) {
    let mut cmd = Command::new(sh);
    cmd.args(["-lic", script]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    // The shell leads a session of its own, without a terminal: an
    // interactive shell in the background of aided's terminal (nohup
    // aided run &) would stop aided's whole group with SIGTTIN. On the
    // timeout the session's group is killed, and the output stops being
    // waited for WAIT_DELAY after the shell is gone, whatever the rc
    // files left holding the pipes (工单 #239 I-01, I-02).
    // SAFETY: setsid is async-signal-safe.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            let n = e.raw_os_error();
            let text = if !sh.contains('/') && e.kind() == io::ErrorKind::NotFound {
                format!("exec: {}: executable file not found in $PATH", aide_base::goquote::quote(sh))
            } else {
                format!("fork/exec {sh}: {}", n.map_or_else(|| e.to_string(), errno_text))
            };
            return (Vec::new(), String::new(), Some(Failure::Start(text, n)));
        }
    };
    let pid = child.id() as libc::pid_t;
    let stop = Arc::new(AtomicBool::new(false));
    let out = read_pipe(child.stdout.take().expect("piped").into(), stop.clone());
    let err = read_pipe(child.stderr.take().expect("piped").into(), stop.clone());
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait());
    });
    let status = match rx.recv_timeout(timeout()) {
        Ok(s) => s,
        Err(_) => {
            // SAFETY: kill on the shell's process group.
            unsafe { libc::kill(-pid, libc::SIGKILL) };
            rx.recv().unwrap_or_else(|_| Err(io::Error::other("wait")))
        }
    };
    let until = Instant::now() + WAIT_DELAY;
    for p in [&out, &err] {
        let _ = p.done.recv_timeout(until.saturating_duration_since(Instant::now()));
    }
    // A helper the shell started holds the pipes: what came is all.
    stop.store(true, Ordering::Relaxed);
    let take = |p: &PipeReader| std::mem::take(&mut *p.buf.lock().unwrap_or_else(|p| p.into_inner()));
    let (stdout, stderr) = (take(&out), String::from_utf8_lossy(&take(&err)).into_owned());
    let failure = match status {
        Ok(s) => exit_err(WaitStatus::from(s)).err().map(|e| Failure::Exit(e.to_string())),
        Err(e) => Some(Failure::Exit(e.to_string())),
    };
    (stdout, stderr, failure)
}

const SCRIPT: &str = r#"printf '__AIDE_PATH__%s__AIDE_ENV__' "$PATH"; env -0; printf '__AIDE_END__'"#;

fn cut<'a>(s: &'a [u8], sep: &[u8]) -> Option<(&'a [u8], &'a [u8])> {
    s.windows(sep.len()).position(|w| w == sep).map(|i| (&s[..i], &s[i + sep.len()..]))
}

/// Reads the login shell's PATH and environment: the merged PATH, the
/// shell's other variables, why the shell's could not be read, and
/// whether that was for want of processes.
pub(super) fn resolve() -> (String, Vec<String>, String, bool) {
    let cur = std::env::var("PATH").unwrap_or_default();
    let sh = shell();
    let started = Instant::now();
    let (out, stderr, failure) = run(&sh, SCRIPT);
    let mut parts = Vec::new();
    let mut env = Vec::new();
    let (mut problem, mut short) = (String::new(), false);
    match (&failure, cut(&out, b"__AIDE_PATH__")) {
        (None, Some((_, p))) => {
            let (p, vars) = cut(p, b"__AIDE_ENV__").unwrap_or((p, b""));
            parts.extend(split_list(String::from_utf8_lossy(p).trim()));
            let vars = cut(vars, b"__AIDE_END__").map_or(vars, |(v, _)| v);
            for kv in vars.split(|&b| b == 0) {
                let kv = String::from_utf8_lossy(kv);
                // The shell's own, not the terminal's.
                if let Some((name, _)) = kv.split_once('=')
                    && !name.is_empty()
                    && !["PATH", "PWD", "OLDPWD", "SHLVL", "_"].contains(&name)
                {
                    env.push(kv.into_owned());
                }
            }
        }
        _ => {
            problem = describe(started, &sh, failure.as_ref(), &stderr);
            short = matches!(failure, Some(Failure::Start(_, Some(libc::EAGAIN)))) || stderr.contains("fork failed");
        }
    }
    parts.extend(split_list(&cur));
    let home = std::env::var("HOME").unwrap_or_default();
    parts.push(aide_base::paths::join(&[&home, ".local/bin"]));
    for d in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin", "/usr/sbin", "/sbin"] {
        parts.push(d.into());
    }
    let mut seen = std::collections::HashSet::new();
    let merged: Vec<String> = parts.into_iter().filter(|p| !p.is_empty() && seen.insert(p.clone())).collect();
    (merged.join(LIST_SEP), env, problem, short)
}

fn describe(started: Instant, sh: &str, failure: Option<&Failure>, stderr: &str) -> String {
    let shell = format!("{} -lic", base(sh));
    if started.elapsed() >= timeout() {
        return format!("{shell} did not finish within {} s", timeout().as_secs());
    }
    let err = match failure {
        None => return format!("{shell} printed no PATH"),
        Some(Failure::Start(e, _) | Failure::Exit(e)) => e,
    };
    for l in stderr.split('\n') {
        let l = l.trim();
        if !l.is_empty() {
            return format!("{shell} failed: {l}");
        }
    }
    format!("{shell} failed: {err}")
}

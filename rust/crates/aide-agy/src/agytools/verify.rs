//! verify_unix.go / verify_windows.go, and running a command with its
//! stdout and stderr on one pipe, as os/exec's CombinedOutput and the
//! verify command's shared writer have it.

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::search::go_string;
use super::slim::MAX_SPILL_BYTES;

/// provider's `drainGrace`: how long the output may take to end after the
/// command exited (a descendant can hold the pipe open for good).
const DRAIN_GRACE: Duration = Duration::from_secs(2);

/// `headTail`: the first and the last `keep` bytes written (工单 #239
/// I-L10: a verify command may print for its whole timeout).
pub(crate) struct HeadTail {
    keep: usize,
    head: Vec<u8>,
    tail: Vec<u8>,
    dropped: usize,
}

/// `verifyKeep`.
pub(crate) const VERIFY_KEEP: usize = MAX_SPILL_BYTES / 2;

impl HeadTail {
    pub(crate) fn new(keep: usize) -> HeadTail {
        HeadTail { keep, head: Vec::new(), tail: Vec::new(), dropped: 0 }
    }

    pub(crate) fn write(&mut self, p: &[u8]) {
        let k = (self.keep - self.head.len()).min(p.len());
        self.head.extend_from_slice(&p[..k]);
        self.tail.extend_from_slice(&p[k..]);
        if self.tail.len() > self.keep.saturating_mul(2) {
            let cut = self.tail.len() - self.keep;
            self.dropped += cut;
            self.tail.drain(..cut);
        }
    }

    pub(crate) fn bytes(&self) -> Vec<u8> {
        if self.dropped == 0 {
            return [&self.head[..], &self.tail[..]].concat();
        }
        let mid = format!("\n... [{} bytes of output omitted] ...\n", self.dropped);
        [&self.head[..], mid.as_bytes(), &self.tail[..]].concat()
    }
}

pub(crate) struct Run {
    /// What it printed, as Go's string of the bytes reaches the answers.
    pub(crate) output: String,
    /// os/exec's error text ("exit status 1", "signal: killed", …).
    pub(crate) err: Option<String>,
    /// `ExitCode()`: -1 for a signal; 1 when it did not start.
    pub(crate) exit_code: i64,
    pub(crate) timed_out: bool,
}

/// Runs bin with env (and nothing else) in dir, stdin empty, stdout and
/// stderr on one pipe kept by a [`HeadTail`] of keep bytes; killed at
/// timeout (in group: with every process it started, as StartInGroup
/// does). A command that exited well while something it started still
/// holds the pipe counts as done well after the drain grace.
pub(crate) fn run_combined_keep(
    mut cmd: Command,
    env: &[(String, String)],
    dir: &str,
    timeout: Duration,
    in_group: bool,
    keep: usize,
) -> Run {
    let start_fail = |e: String| Run { output: String::new(), err: Some(e), exit_code: 1, timed_out: false };
    let deadline = Instant::now() + timeout;
    cmd.env_clear().envs(env.iter().map(|(k, v)| (k, v))).current_dir(dir).stdin(Stdio::null());
    #[cfg(unix)]
    if in_group {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let (mut reader, writer) = match std::io::pipe() {
        Ok(p) => p,
        Err(e) => return start_fail(aide_base::gofile::errno_text(&e)),
    };
    let w2 = match writer.try_clone() {
        Ok(w) => w,
        Err(e) => return start_fail(aide_base::gofile::errno_text(&e)),
    };
    cmd.stdout(writer).stderr(w2);
    let child = cmd.spawn();
    drop(cmd); // our ends of the pipe's write side
    let mut child = match child {
        Ok(c) => c,
        Err(e) => return start_fail(start_error(&e)),
    };
    let pid = child.id() as i32;

    let buf = Arc::new(Mutex::new(HeadTail::new(keep)));
    let (read_tx, read_rx) = mpsc::channel::<()>();
    {
        let buf = buf.clone();
        std::thread::spawn(move || {
            let mut chunk = vec![0u8; 32 << 10];
            loop {
                match reader.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => buf.lock().unwrap_or_else(|p| p.into_inner()).write(&chunk[..n]),
                }
            }
            let _ = read_tx.send(());
        });
    }
    let (wait_tx, wait_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = wait_tx.send(child.wait());
    });

    let mut timed_out = false;
    let status = match wait_rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Ok(s) => s,
        Err(_) => {
            timed_out = true;
            kill(pid, in_group);
            wait_rx.recv().unwrap_or_else(|_| Err(std::io::Error::other("wait failed")))
        }
    };
    let _ = read_rx.recv_timeout(DRAIN_GRACE);
    if Instant::now() >= deadline {
        timed_out = true;
    }
    let output = go_string(&buf.lock().unwrap_or_else(|p| p.into_inner()).bytes());
    let (err, exit_code) = match status {
        Ok(st) => match aide_proc::spawn::exit_err(st.into()) {
            Ok(()) => (None, 0),
            Err(e) => (Some(e.to_string()), e.exit_code().unwrap_or(-1)),
        },
        Err(e) => (Some(aide_base::gofile::errno_text(&e)), 1),
    };
    Run { output, err, exit_code, timed_out }
}

fn start_error(e: &std::io::Error) -> String {
    if e.kind() == std::io::ErrorKind::NotFound {
        return "executable file not found in $PATH".into();
    }
    aide_base::gofile::errno_text(e)
}

fn kill(pid: i32, in_group: bool) {
    #[cfg(unix)]
    if pid > 1 {
        // SAFETY: kill(2) on a process or its group; no memory involved.
        unsafe { libc::kill(if in_group { -pid } else { pid }, libc::SIGKILL) };
    }
    #[cfg(windows)]
    if pid > 0 {
        let mut c = Command::new("taskkill");
        if in_group {
            c.arg("/T");
        }
        let _ = c.args(["/F", "/PID", &pid.to_string()]).stdout(Stdio::null()).stderr(Stdio::null()).status();
    }
}

/// CombinedOutput of bin args, all of it kept.
pub(crate) fn run_combined(
    bin: &str,
    args: &[String],
    dir: &str,
    env: &[(String, String)],
    timeout: Duration,
    in_group: bool,
) -> Run {
    let mut cmd = Command::new(bin);
    cmd.args(args);
    let mut run = run_combined_keep(cmd, env, dir, timeout, in_group, usize::MAX / 4);
    if let Some(e) = &run.err
        && e == "executable file not found in $PATH"
    {
        run.err = Some(format!("exec: {}: executable file not found in $PATH", aide_base::goquote::quote(bin)));
    }
    run
}

/// `runVerifyShell`: the command in sh (Windows: cmd.exe as given, so its
/// quotes reach cmd unescaped), in its own process group.
pub(crate) fn run_verify_shell(work_root: &str, command: &str, env: &[(String, String)], timeout: Duration) -> Run {
    #[cfg(not(windows))]
    let cmd = {
        let mut c = Command::new("sh");
        c.args(["-c", command]);
        c
    };
    #[cfg(windows)]
    let cmd = {
        use std::os::windows::process::CommandExt;
        if command.contains('\0') {
            return Run {
                output: String::new(),
                err: Some("verify command contains NUL byte".into()),
                exit_code: 1,
                timed_out: false,
            };
        }
        let exe = std::env::var("COMSPEC").ok().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| "cmd.exe".into());
        let mut c = Command::new(exe);
        c.raw_arg(format!("/d /s /c \"{command}\""));
        c
    };
    run_combined_keep(cmd, env, work_root, timeout, true, VERIFY_KEEP)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn head_tail_keeps_the_ends() {
        let mut h = HeadTail::new(4);
        h.write(b"abcdefghijklmnop");
        h.write(b"qrst");
        assert_eq!(String::from_utf8(h.bytes()).unwrap(), "abcd\n... [8 bytes of output omitted] ...\nmnopqrst");
        let mut h = HeadTail::new(4);
        h.write(b"abcdef");
        assert_eq!(h.bytes(), b"abcdef");
    }

    #[cfg(unix)]
    #[test]
    fn combined_output_timeout_and_held_pipe() {
        let env: Vec<(String, String)> = std::env::vars().collect();
        let r = run_combined(
            "sh",
            &["-c".into(), "echo out; echo err >&2; exit 3".into()],
            ".",
            &env,
            Duration::from_secs(10),
            false,
        );
        assert_eq!((r.output.as_str(), r.err.as_deref(), r.exit_code), ("out\nerr\n", Some("exit status 3"), 3));
        let r = run_verify_shell(".", "echo start; sleep 30", &env, Duration::from_millis(300));
        assert!(r.timed_out && r.err.as_deref() == Some("signal: killed") && r.exit_code == -1, "{:?}", r.err);
        assert_eq!(r.output, "start\n");
        // Exits at once, but a child it left keeps the pipe for 5 s.
        let t = Instant::now();
        let r = run_verify_shell(".", "sleep 5 & echo done", &env, Duration::from_secs(20));
        assert!(!r.timed_out && r.err.is_none() && r.output == "done\n", "{:?} {:?}", r.err, r.output);
        assert!(t.elapsed() < Duration::from_secs(10));
        let r = run_combined("no-such-binary-aide", &[], ".", &env, Duration::from_secs(5), false);
        assert_eq!(r.err.as_deref(), Some("exec: \"no-such-binary-aide\": executable file not found in $PATH"));
    }
}

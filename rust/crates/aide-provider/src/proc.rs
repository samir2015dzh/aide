//! An agent's process in a process group of
//! its own, its output read line by line, and what is left of it killed
//! when it ends; and commands run to completion. On Windows the group is
//! a job object (in proc_windows.rs) and npm's and
//! Volta's shims give way to what they start (shim.rs).

use std::io;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

use aide_base::metrics::{Counter, DEFAULT, Histogram};

use crate::tree::Tracked;
use crate::types::{Done, DoneSignal};
use crate::{Error, redact};

/// How long creating an agent's process takes, and how often posix_spawn
/// could not and it was made the other way.
static SPAWN: LazyLock<Arc<Histogram>> = LazyLock::new(|| DEFAULT.histogram("aide_provider_spawn_seconds"));
static SPAWN_FALLBACK: LazyLock<Arc<Counter>> = LazyLock::new(|| DEFAULT.counter("aide_provider_spawn_fallback_total"));

/// The processes' metrics, from 0 on.
pub fn metrics() {
    LazyLock::force(&SPAWN);
    LazyLock::force(&SPAWN_FALLBACK);
}

/// `MaxLine`: the longest stdout line accepted (Codex can put a whole
/// thread on one line).
pub const MAX_LINE: usize = 32 << 20;

/// `drainGrace`: how long, after the agent exits, its output may take to
/// reach the end (a descendant can hold the pipes open forever).
pub(crate) const DRAIN_GRACE: Duration = Duration::from_secs(2);

type Writer = Box<dyn AsyncWrite + Send + Unpin>;
type Reader = Box<dyn AsyncRead + Send + Unpin>;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

struct Inner {
    pid: i32,
    stdin: Arc<tokio::sync::Mutex<Option<Writer>>>,
    stdout: Mutex<Option<Reader>>,
    stderr: Arc<Ring>,
    done: DoneSignal,
    err: Mutex<Option<Error>>,
    /// `groupMu`/`released`: orders the kills of stop and lines against
    /// the release once the agent exited: its group id may be another
    /// process's since (工单 #239 P-L02).
    group: Mutex<bool>,
    tree: Arc<Tracked>,
    /// Its memory limit (工单 #249); None: none.
    guard: Mutex<Option<aide_sys::memguard::Group>>,
    /// lines reached the end of stdout.
    lines_done: DoneSignal,
    /// Closes stdout for lines (after_exit, past the grace).
    stdout_closed: DoneSignal,
    /// Unix nanos of the last stdout line.
    last_out: AtomicI64,
    /// Why lines stopped early (overrides the exit error).
    scan_err: Mutex<Option<Error>>,
}

/// `Proc`: a child process in its own process group. Cloned, it is the
/// same process.
#[derive(Clone)]
pub struct Proc(Arc<Inner>);

/// How [`Proc`] creates a process: Go's `useSpawn` and its helpers, as a
/// choice of each start rather than a global, so that tests of each run
/// side by side.
#[doc(hidden)]
#[derive(Clone)]
pub enum SpawnMode {
    /// The standard library's spawning (Go's os/exec; Linux's way).
    Exec,
    /// posix_spawn in this process.
    #[cfg(unix)]
    Spawn,
    /// posix_spawn through a helper.
    #[cfg(unix)]
    Helper(Arc<aide_proc::spawn::Helper>),
}

/// The spawn helpers in use (`UseSpawnHelpers`): agents are spawned
/// through them in turn.
#[cfg(unix)]
static HELPERS: Mutex<Vec<Arc<aide_proc::spawn::Helper>>> = Mutex::new(Vec::new());
#[cfg(unix)]
static HELPER_NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// `UseSpawnHelpers`: processes are spawned through hs (none: in-process).
#[cfg(unix)]
pub fn use_spawn_helpers(hs: Vec<Arc<aide_proc::spawn::Helper>>) {
    *lock(&HELPERS) = hs;
}

#[cfg(unix)]
fn next_helper() -> Option<Arc<aide_proc::spawn::Helper>> {
    let hs = lock(&HELPERS);
    if hs.is_empty() {
        return None;
    }
    let i = HELPER_NEXT.fetch_add(1, Ordering::Relaxed).wrapping_add(1) % hs.len();
    Some(hs[i].clone())
}

fn default_mode() -> SpawnMode {
    #[cfg(unix)]
    if aide_proc::spawn::SUPPORTED {
        return match next_helper() {
            Some(h) => SpawnMode::Helper(h),
            None => SpawnMode::Spawn,
        };
    }
    SpawnMode::Exec
}

/// env as `KEY=value` pairs for a Command: the last of a key wins, as
/// os/exec has it; entries without "=" are left out.
fn env_pairs(env: &[String]) -> Vec<(String, String)> {
    dedup_env(env)
        .into_iter()
        .filter_map(|kv| kv.split_once('=').map(|(k, v)| (k.to_string(), v.to_string())))
        .collect()
}

fn set_env(cmd: &mut tokio::process::Command, env: Option<&[String]>) {
    if let Some(env) = env {
        cmd.env_clear();
        cmd.envs(env_pairs(env));
    }
}

impl Proc {
    /// `StartProc`: starts bin with args in dir (none: this process's)
    /// with env (None: this process's). Must be called within a Tokio
    /// runtime.
    pub fn start(bin: &str, args: &[String], dir: &str, env: Option<&[String]>) -> Result<Proc, Error> {
        Proc::start_mode(bin, args, dir, env, default_mode())
    }

    #[doc(hidden)]
    pub fn start_mode(
        bin: &str,
        args: &[String],
        dir: &str,
        env: Option<&[String]>,
        mode: SpawnMode,
    ) -> Result<Proc, Error> {
        let (bin, args) = startable(bin, args)?;
        let (bin, args) = (bin.as_str(), args.as_slice());
        match mode {
            SpawnMode::Exec => Proc::start_exec(bin, args, dir, env),
            #[cfg(unix)]
            SpawnMode::Spawn => match Proc::start_spawn(bin, args, dir, env, None) {
                Err(SpawnErr::FdRange) => Proc::start_exec(bin, args, dir, env),
                Err(SpawnErr::Other(e)) => Err(e),
                Ok(p) => Ok(p),
            },
            #[cfg(unix)]
            SpawnMode::Helper(h) => match Proc::start_spawn(bin, args, dir, env, Some(h)) {
                Err(SpawnErr::FdRange) => Proc::start_exec(bin, args, dir, env),
                Err(SpawnErr::Other(e)) => Err(e),
                Ok(p) => Ok(p),
            },
        }
    }

    fn new_inner(pid: i32, stdin: Writer, stdout: Reader, guard: Option<aide_sys::memguard::Group>) -> Arc<Inner> {
        Arc::new(Inner {
            pid,
            stdin: Arc::new(tokio::sync::Mutex::new(Some(stdin))),
            stdout: Mutex::new(Some(stdout)),
            stderr: Arc::new(Ring::new(64 << 10)),
            done: DoneSignal::new(),
            err: Mutex::new(None),
            group: Mutex::new(false),
            tree: crate::tree::track(pid),
            guard: Mutex::new(guard),
            lines_done: DoneSignal::new(),
            stdout_closed: DoneSignal::new(),
            last_out: AtomicI64::new(0),
            scan_err: Mutex::new(None),
        })
    }

    fn start_exec(bin: &str, args: &[String], dir: &str, env: Option<&[String]>) -> Result<Proc, Error> {
        let mut cmd = tokio::process::Command::new(bin);
        cmd.args(args).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped());
        cmd.stderr(std::process::Stdio::piped());
        if !dir.is_empty() {
            cmd.current_dir(dir);
        }
        set_env(&mut cmd, env);
        set_group(&mut cmd);
        let guard = aide_sys::memguard::new();
        let start = Instant::now();
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                if let Some(g) = guard {
                    let _ = g.end();
                }
                return Err(start_error(bin, &e));
            }
        };
        let pid = child.id().map(|p| p as i32).unwrap_or(0);
        // Into its memory group before it starts anything (工单 #249).
        let guard = guard.and_then(|g| match g.add(pid as u32) {
            Ok(()) => Some(g),
            Err(_) => {
                let _ = g.end();
                None
            }
        });
        if let Err(e) = join_group(pid) {
            let _ = child.start_kill();
            tokio::spawn(async move {
                let _ = child.wait().await;
                release_group(pid);
            });
            if let Some(g) = guard {
                let _ = g.end();
            }
            return Err(e);
        }
        SPAWN.since(start);
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");
        let mut stderr = child.stderr.take().expect("piped stderr");
        let inner = Proc::new_inner(pid, Box::new(stdin), Box::new(stdout), guard);
        let ring = inner.stderr.clone();
        let copied = DoneSignal::new();
        let copied_done = copied.done();
        tokio::spawn(async move {
            let mut buf = vec![0u8; 4 << 10];
            loop {
                match stderr.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => ring.write(&buf[..n]),
                }
            }
            copied.close();
        });
        let p = Proc(inner);
        let w = p.clone();
        tokio::spawn(async move {
            let status = child.wait().await;
            // Like exec.Cmd.Wait with WaitDelay: stderr is complete once it
            // returns, or the grace ran out.
            let _ = tokio::time::timeout(DRAIN_GRACE, copied_done.wait()).await;
            w.after_exit().await;
            let err = match status {
                Ok(s) => exit_result(s.into()),
                Err(e) => Err(Error::from(e)),
            };
            w.finish(err);
        });
        Ok(p)
    }

    /// `startSpawn`: starts the process with posix_spawn (see
    /// aide_proc::spawn), through h when given.
    #[cfg(unix)]
    fn start_spawn(
        bin: &str,
        args: &[String],
        dir: &str,
        env: Option<&[String]>,
        h: Option<Arc<aide_proc::spawn::Helper>>,
    ) -> Result<Proc, SpawnErr> {
        use std::os::fd::AsFd;
        let bin = if bin.contains('/') { bin.to_string() } else { look_path_exec(bin).map_err(SpawnErr::Other)? };
        let env = match env {
            Some(e) => dedup_env(e),
            None => dedup_env(&std::env::vars().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>()),
        };
        let io_err = |e: io::Error| SpawnErr::Other(Error::from(e));
        let (in_w, in_r) = aide_proc::spawn::pipe(false).map_err(io_err)?;
        let (out_r, out_w) = aide_proc::spawn::pipe(true).map_err(io_err)?;
        let (err_r, err_w) = aide_proc::spawn::pipe(true).map_err(io_err)?;
        let mut argv = vec![bin.clone()];
        argv.extend(args.iter().cloned());
        let start = Instant::now();
        let mut started = Err(aide_proc::spawn::Error::HelperGone(None));
        if let Some(h) = &h {
            started =
                h.start(&bin, &argv, &env, dir, in_r.as_fd(), out_w.as_fd(), err_w.as_fd()).map(|(p, x)| (p, Some(x)));
        }
        if matches!(&started, Err(e) if e.is_helper_gone()) {
            started = aide_proc::spawn::start(&bin, &argv, &env, dir, in_r.as_fd(), out_w.as_fd(), err_w.as_fd())
                .map(|p| (p, None));
        }
        drop((in_r, out_w, err_w));
        let (pid, exited) = match started {
            Ok(v) => v,
            Err(aide_proc::spawn::Error::FdRange) => {
                SPAWN_FALLBACK.inc();
                return Err(SpawnErr::FdRange);
            }
            Err(e) => return Err(SpawnErr::Other(Error::new(e.to_string()))),
        };
        SPAWN.since(start);
        let stdin = tokio::net::unix::pipe::Sender::from_owned_fd(in_w).map_err(io_err)?;
        let stdout = tokio::net::unix::pipe::Receiver::from_owned_fd(out_r).map_err(io_err)?;
        let mut stderr = tokio::net::unix::pipe::Receiver::from_owned_fd(err_r).map_err(io_err)?;
        let inner = Proc::new_inner(pid, Box::new(stdin), Box::new(stdout), None);
        let ring = inner.stderr.clone();
        let copied = DoneSignal::new();
        let copied_done = copied.done();
        let stop_copy = DoneSignal::new();
        let stop_copy_done = stop_copy.done();
        tokio::spawn(async move {
            let mut buf = vec![0u8; 4 << 10];
            loop {
                tokio::select! {
                    r = stderr.read(&mut buf) => match r {
                        Ok(0) | Err(_) => break,
                        Ok(n) => ring.write(&buf[..n]),
                    },
                    _ = stop_copy_done.clone().wait() => break,
                }
            }
            copied.close();
        });
        let p = Proc(inner);
        let w = p.clone();
        tokio::spawn(async move {
            let ws = match exited {
                Some(rx) => rx.await.unwrap_or(aide_proc::spawn::UNKNOWN_STATUS),
                None => wait_pid(pid).await,
            };
            w.after_exit_with(async move {
                if tokio::time::timeout(DRAIN_GRACE, copied_done.clone().wait()).await.is_err() {
                    stop_copy.close();
                    copied_done.wait().await;
                }
            })
            .await;
            w.finish(exit_result(ws));
        });
        Ok(p)
    }

    async fn after_exit(&self) {
        self.after_exit_with(async {}).await;
    }

    /// `afterExit`: once the agent exited, kills what is left of its
    /// process group, lets stderr (wait_stderr) and the stdout reader reach
    /// the end within the grace, then closes stdout.
    async fn after_exit_with(&self, wait_stderr: impl std::future::Future<Output = ()>) {
        let inner = self.0.clone();
        let _ = tokio::task::spawn_blocking(move || {
            kill_group_now(inner.pid);
            inner.tree.stop(); // descendants in groups of their own (agents' tools)
            let mut released = lock(&inner.group);
            release_group(inner.pid);
            *released = true;
        })
        .await;
        wait_stderr.await;
        let _ = tokio::time::timeout(DRAIN_GRACE, self.0.lines_done.done().wait()).await;
        self.0.stdout_closed.close();
        lock(&self.0.stdout).take();
    }

    /// `wait`'s end: the error it ended with, the scanner's or the memory
    /// guard's first, with the end of its stderr.
    fn finish(&self, mut err: Result<(), Error>) {
        if let Some(e) = lock(&self.0.scan_err).clone() {
            err = Err(e);
        }
        if let Some(g) = lock(&self.0.guard).take()
            && let Err(gerr) = g.end()
        {
            // The memory guard stopped it (工单 #249).
            err = Err(Error::new(gerr));
        }
        if let Err(e) = &mut err {
            let tail = self.0.stderr.string();
            let tail = tail.trim();
            if !tail.is_empty() {
                *e = e.clone().with_suffix(last_lines(tail, 5));
            }
        }
        *lock(&self.0.err) = err.err();
        self.0.done.close();
    }

    pub fn pgid(&self) -> i32 {
        self.0.pid
    }

    /// `WriteLine`: writes one line to stdin. Once begun, a line is written
    /// whole even if its caller stops waiting: half of one would spoil the
    /// next, too.
    pub async fn write_line(&self, b: &[u8]) -> Result<(), Error> {
        let mut g = self.0.stdin.clone().lock_owned().await;
        let mut line = Vec::with_capacity(b.len() + 1);
        line.extend_from_slice(b);
        line.push(b'\n');
        let wrote = tokio::spawn(async move {
            let Some(w) = g.as_mut() else { return Err(Error::new("write |1: file already closed")) };
            w.write_all(&line).await.map_err(|e| write_error(&e))?;
            w.flush().await.map_err(|e| write_error(&e))
        });
        wrote.await.unwrap_or_else(|e| Err(Error::new(e.to_string())))
    }

    /// `Lines`: calls f for every stdout line until the end. A line longer
    /// than MAX_LINE stops the agent: nothing would read its output any
    /// more. Called once.
    pub async fn lines(&self, mut f: impl FnMut(&[u8])) -> Result<(), Error> {
        struct DoneOnDrop<'a>(&'a DoneSignal);
        impl Drop for DoneOnDrop<'_> {
            fn drop(&mut self) {
                self.0.close();
            }
        }
        let _done = DoneOnDrop(&self.0.lines_done);
        let Some(r) = lock(&self.0.stdout).take() else { return Ok(()) };
        let mut r = BufReader::with_capacity(64 << 10, r);
        let closed = self.0.stdout_closed.done();
        let mut line: Vec<u8> = Vec::new();
        loop {
            let buf = tokio::select! {
                b = r.fill_buf() => match b {
                    Ok(b) => b,
                    Err(e) => return Err(Error::from(e)),
                },
                _ = closed.clone().wait() => return Ok(()),
            };
            if buf.is_empty() {
                if !line.is_empty() {
                    self.saw_line();
                    f(drop_cr(&line));
                }
                return Ok(());
            }
            let (take, end) = match buf.iter().position(|&c| c == b'\n') {
                Some(i) => (i + 1, true),
                None => (buf.len(), false),
            };
            line.extend_from_slice(&buf[..take]);
            r.consume(take);
            if end {
                line.pop();
                self.saw_line();
                f(drop_cr(&line));
                line.clear();
            } else if line.len() >= MAX_LINE {
                let e = Error::new(format!("the agent wrote an output line longer than {} MiB", MAX_LINE >> 20));
                *lock(&self.0.scan_err) = Some(e.clone());
                let inner = self.0.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    let released = lock(&inner.group); // as in stop (工单 #239 P-L02)
                    if !*released {
                        kill_group_now(inner.pid);
                    }
                })
                .await;
                return Err(Error::new("bufio.Scanner: token too long"));
            }
        }
    }

    fn saw_line(&self) {
        let n = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as i64).unwrap_or(1);
        self.0.last_out.store(n.max(1), Ordering::Relaxed);
    }

    /// `LastOutput`: when the agent last wrote a line (None: never).
    pub fn last_output(&self) -> Option<SystemTime> {
        match self.0.last_out.load(Ordering::Relaxed) {
            0 => None,
            n => Some(UNIX_EPOCH + Duration::from_nanos(n as u64)),
        }
    }

    pub fn done(&self) -> Done {
        self.0.done.done()
    }

    pub fn err(&self) -> Option<Error> {
        lock(&self.0.err).clone()
    }

    pub fn stderr_tail(&self) -> String {
        self.0.stderr.string()
    }

    /// `Diagnose`: what the process is doing now.
    pub fn diagnose(&self) -> Diagnosis {
        let mut d = Diagnosis::default();
        for args in self.0.tree.running() {
            let base = args[0].rsplit(['/', '\\']).next().unwrap_or(&args[0]).to_string();
            let mut words = vec![base];
            words.extend(args[1..].iter().cloned());
            d.running.push(clip(&redact(&words.join(" ")), 200));
        }
        d.stderr = redact(&last_lines(self.0.stderr.string().trim(), 10));
        d
    }

    /// `Stop`: closes stdin, then terminates the process group: SIGTERM,
    /// wait, SIGKILL, and a few extra sweeps for stragglers.
    pub async fn stop(&self, grace: Duration) {
        // Apart, and not waiting for a write: a write to an agent that does
        // not read stdin holds the lock for good, and only the kill below
        // ends it (工单 #239 P-01).
        let inner = self.0.clone();
        tokio::spawn(async move {
            inner.stdin.lock().await.take();
        });
        if let Ok(mut g) = self.0.stdin.try_lock() {
            g.take();
        }
        if tokio::time::timeout(grace, self.done().wait()).await.is_ok() {
            return;
        }
        let inner = self.0.clone();
        let _ = tokio::task::spawn_blocking(move || {
            let released = lock(&inner.group);
            if !*released {
                kill_group(inner.pid);
            }
        })
        .await;
        self.done().wait().await;
    }
}

#[cfg(unix)]
enum SpawnErr {
    FdRange,
    Other(Error),
}

/// An exit status as os/exec words it: Ok for 0, else "exit status n" or
/// "signal: killed" with the exit code.
fn exit_result(ws: aide_proc::spawn::WaitStatus) -> Result<(), Error> {
    match aide_proc::spawn::exit_err(ws) {
        Ok(()) => Ok(()),
        Err(e) => Err(Error::exit(e.to_string(), e.exit_code().unwrap_or(-1))),
    }
}

/// What a write to a program's stdin failed with. That its reader is gone is
/// said in the same words on every system: Windows words it in the owner's
/// language, and only its number (std's kind) is a reliable test (工单 #126).
fn write_error(e: &io::Error) -> Error {
    let text = match e.kind() {
        io::ErrorKind::BrokenPipe => "broken pipe".into(),
        _ => aide_proc::gosys::error_text(e),
    };
    Error::new(format!("write |1: {text}"))
}

/// What starting bin failed with, as os/exec says it.
fn start_error(bin: &str, e: &io::Error) -> Error {
    if e.kind() == io::ErrorKind::NotFound && !bin.contains('/') {
        return Error::new(format!("exec: \"{bin}\": executable file not found in $PATH"));
    }
    Error::new(format!("fork/exec {bin}: {}", aide_proc::gosys::error_text(e)))
}

#[cfg(unix)]
fn look_path_exec(bin: &str) -> Result<String, Error> {
    let path = std::env::var("PATH").unwrap_or_default();
    let found = look_path(bin, &path, &[]);
    if found.is_empty() {
        return Err(Error::new(format!("exec: \"{bin}\": executable file not found in $PATH")));
    }
    Ok(found)
}

/// Reaps a child of this process (`waitPid`).
#[cfg(unix)]
async fn wait_pid(pid: i32) -> aide_proc::spawn::WaitStatus {
    if pid <= 0 {
        return aide_proc::spawn::UNKNOWN_STATUS;
    }
    tokio::task::spawn_blocking(move || {
        let mut ws: libc::c_int = 0;
        loop {
            // SAFETY: wait4 on our own child, with a valid status pointer.
            let r = unsafe { libc::waitpid(pid, &mut ws, 0) };
            if r >= 0 || io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
                break;
            }
        }
        aide_proc::spawn::WaitStatus(ws as u32)
    })
    .await
    .unwrap_or(aide_proc::spawn::UNKNOWN_STATUS)
}

fn drop_cr(b: &[u8]) -> &[u8] {
    b.strip_suffix(b"\r").unwrap_or(b)
}

/// `Diagnosis`: what an agent's process is doing, for the report of a
/// stall: the programs still running under it, newest first, and the
/// last lines of its stderr. Windows lists no programs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Diagnosis {
    pub running: Vec<String>,
    pub stderr: String,
}

impl std::fmt::Display for Diagnosis {
    /// d on one line for a failure message: the newest programs and the
    /// end of stderr.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut parts = Vec::new();
        let n = self.running.len();
        if n > 0 {
            let mut s = format!("running: {}", self.running[..n.min(5)].join(", "));
            if n > 5 {
                s += &format!(" and {} more", n - 5);
            }
            parts.push(s);
        }
        if !self.stderr.is_empty() {
            let s = &self.stderr;
            let s = if s.len() > 300 {
                let mut i = s.len() - 300;
                while !s.is_char_boundary(i) {
                    i += 1;
                }
                format!("…{}", &s[i..])
            } else {
                s.clone()
            };
            parts.push(format!("stderr: {s}"));
        }
        f.write_str(&parts.join("; "))
    }
}

/// `clip`: s cut to n bytes, the cut marked.
fn clip(s: &str, n: usize) -> String {
    match truncate(s, n) {
        (t, true) => t + "…",
        _ => s.to_string(),
    }
}

/// `ring`: the last bytes written.
struct Ring {
    buf: Mutex<Vec<u8>>,
    max: usize,
}

impl Ring {
    fn new(max: usize) -> Ring {
        Ring { buf: Mutex::new(Vec::new()), max }
    }

    fn write(&self, b: &[u8]) {
        keep_last(&mut lock(&self.buf), b, self.max);
    }

    /// The bytes as text, invalid UTF-8 left out (bytes.ToValidUTF8).
    fn string(&self) -> String {
        to_valid_utf8(&lock(&self.buf))
    }
}

/// b added to buf, and only the last max bytes of it kept.
fn keep_last(buf: &mut Vec<u8>, b: &[u8], max: usize) {
    buf.extend_from_slice(b);
    if buf.len() > max {
        let cut = buf.len() - max;
        buf.drain(..cut);
    }
}

fn to_valid_utf8(b: &[u8]) -> String {
    let mut out = String::new();
    for chunk in b.utf8_chunks() {
        out.push_str(chunk.valid());
    }
    out
}

/// `lastLines`: the last n lines of s, joined with " | ".
pub(crate) fn last_lines(s: &str, n: usize) -> String {
    let lines: Vec<&str> = s.split('\n').collect();
    let from = lines.len().saturating_sub(n);
    lines[from..].join(" | ")
}

/// `Truncate`: s cut to at most n bytes on a character boundary, NULs
/// taken out.
pub fn truncate(s: &str, n: usize) -> (String, bool) {
    let s = s.replace('\0', "");
    if s.len() <= n {
        return (s, false);
    }
    let mut n = n;
    while n > 0 && !s.is_char_boundary(n) {
        n -= 1;
    }
    (s[..n].to_string(), true)
}

/// `KeptOutput`: bytes of a tool's output kept at most.
pub const KEPT_OUTPUT: usize = 1 << 20;

/// `KeepOutput`: a tool's output as it is recorded: whole up to
/// KEPT_OUTPUT bytes; past that its first and last half, with a line
/// between saying how much was left out (cut: true).
pub fn keep_output(s: &str) -> (String, bool) {
    let s = s.replace('\0', "");
    if s.len() <= KEPT_OUTPUT {
        return (s, false);
    }
    let (mut head, mut tail) = (KEPT_OUTPUT / 2, s.len() - KEPT_OUTPUT / 2);
    while head > 0 && !s.is_char_boundary(head) {
        head -= 1;
    }
    while tail < s.len() && !s.is_char_boundary(tail) {
        tail += 1;
    }
    (format!("{}\n… {} bytes left out …\n{}", &s[..head], tail - head, &s[tail..]), true)
}

/// `LookPath`: bin on path, then in the extra locations; "" when none.
pub fn look_path(bin: &str, path: &str, extra: &[String]) -> String {
    for dir in split_list(path) {
        let p = executable_path(&aide_base::paths::join(&[&dir, bin]));
        if !p.is_empty() {
            return p;
        }
    }
    for p in extra {
        let p = executable_path(p);
        if !p.is_empty() {
            return p;
        }
    }
    String::new()
}

/// `filepath.SplitList`.
fn split_list(path: &str) -> Vec<String> {
    if path.is_empty() {
        return Vec::new();
    }
    let sep = if cfg!(windows) { ';' } else { ':' };
    path.split(sep).map(|s| s.trim_matches('"').to_string()).collect()
}

/// `executable`: p is a file that may be run.
#[cfg(feature = "claude")]
pub(crate) fn executable(p: &str) -> bool {
    !executable_path(p).is_empty()
}

/// Go's `executable`: the program p names, "" for none: p, a file that
/// may be run; on Windows p itself when it ends in .exe, .com or .cmd,
/// else p.exe, else p.cmd.
#[cfg(unix)]
fn executable_path(p: &str) -> String {
    use std::os::unix::fs::PermissionsExt;
    match std::fs::metadata(p) {
        Ok(st) if !st.is_dir() && st.permissions().mode() & 0o111 != 0 => p.to_string(),
        _ => String::new(),
    }
}

#[cfg(windows)]
fn executable_path(p: &str) -> String {
    crate::shim::executable(p)
}

#[cfg(not(any(unix, windows)))]
fn executable_path(p: &str) -> String {
    if std::fs::metadata(p).is_ok_and(|st| !st.is_dir()) { p.to_string() } else { String::new() }
}

/// `startable`: what runs bin with args: bin itself, but on Windows npm's
/// and Volta's shims give way to what they start.
#[cfg(not(windows))]
pub fn startable(bin: &str, args: &[String]) -> Result<(String, Vec<String>), Error> {
    Ok((bin.to_string(), args.to_vec()))
}

#[cfg(windows)]
pub fn startable(bin: &str, args: &[String]) -> Result<(String, Vec<String>), Error> {
    crate::shim::startable(bin, args)
}

/// `fileExists`.
#[cfg_attr(windows, allow(dead_code))] // the CLIs' only there
pub(crate) fn file_exists(p: &str) -> bool {
    std::fs::metadata(p).is_ok_and(|st| !st.is_dir())
}

/// `dedupEnv`: env with one entry a key, its last, as os/exec passes an
/// environment on: callers add a value to override one already there.
/// posix_spawn passes env as it is, and a child takes the first entry of a
/// key, so the override would be lost (macOS).
pub fn dedup_env(env: &[String]) -> Vec<String> {
    fn key(kv: &str) -> &str {
        kv.split_once('=').map_or(kv, |(k, _)| k)
    }
    let mut last = std::collections::HashMap::new();
    for (i, kv) in env.iter().enumerate() {
        last.insert(key(kv), i);
    }
    env.iter().enumerate().filter(|(i, kv)| last[key(kv)] == *i).map(|(_, kv)| kv.clone()).collect()
}

#[cfg(unix)]
fn set_group(cmd: &mut tokio::process::Command) {
    cmd.process_group(0);
}

/// `setGroup` on Windows: started suspended, to join its job
/// (proc_windows.rs).
#[cfg(windows)]
fn set_group(cmd: &mut tokio::process::Command) {
    crate::proc_windows::set_group(cmd);
}

/// `joinGroup`: nothing to do on Unix, where the group exists from the
/// start; on Windows the suspended child joins a job of its own, then
/// runs.
#[cfg(unix)]
fn join_group(_pid: i32) -> Result<(), Error> {
    Ok(())
}

#[cfg(windows)]
fn join_group(pid: i32) -> Result<(), Error> {
    crate::proc_windows::join_group(pid)
}

/// `GroupPids`: the processes now in the job of the tree whose first
/// process is pgid, for Windows' power saving; none on Unix.
#[cfg(not(windows))]
pub fn group_pids(_pgid: i32) -> Vec<i32> {
    Vec::new()
}

#[cfg(windows)]
pub fn group_pids(pgid: i32) -> Vec<i32> {
    crate::proc_windows::group_pids(pgid)
}

/// `killGroup`: kills a process group now.
#[cfg(unix)]
pub(crate) fn kill_group_now(pgid: i32) {
    if pgid > 1 {
        // SAFETY: kill(2) on a process group; no memory is involved.
        unsafe { libc::kill(-pgid, libc::SIGKILL) };
    }
}

/// `killGroup` on Windows: the whole job now (proc_windows.rs).
#[cfg(windows)]
pub(crate) fn kill_group_now(pid: i32) {
    crate::proc_windows::kill_group(pid);
}

/// `releaseGroup`: nothing to free on Unix (a group ends with its
/// members).
#[cfg(unix)]
fn release_group(_pgid: i32) {}

/// `releaseGroup` on Windows: what is left of the tree ended, its job
/// forgotten.
#[cfg(windows)]
fn release_group(pgid: i32) {
    crate::proc_windows::release_group(pgid);
}

/// `KillGroup`: terminates a process group (also orphans after a daemon
/// restart): SIGTERM, up to 5 s for it to go, then SIGKILL three times.
#[cfg(unix)]
pub fn kill_group(pgid: i32) {
    if pgid <= 1 {
        return;
    }
    // SAFETY (each kill below): kill(2) on a process group.
    unsafe { libc::kill(-pgid, libc::SIGTERM) };
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        if unsafe { libc::kill(-pgid, 0) } != 0 {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    for _ in 0..3 {
        unsafe { libc::kill(-pgid, libc::SIGKILL) };
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// `KillGroup` on Windows: ends a process tree this daemon started. Stop
/// has closed the agent's stdin and waited already; Windows has no
/// gentler signal to send.
#[cfg(windows)]
pub fn kill_group(pid: i32) {
    kill_group_now(pid);
}

/// What [`run_command`] gives: what was printed, and how it ended.
#[derive(Debug)]
pub struct RunOutput {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub result: Result<(), Error>,
}

/// What is kept of each of a command's stdout and stderr: a command can
/// print without end, and what is dropped is read all the same, so that it
/// runs on.
#[derive(Clone, Copy)]
pub enum Keep {
    All,
    First(usize),
    Last(usize),
}

/// Kills a command's group when its run is given up (ctx done), and
/// releases the group once the run is over either way (`releaseGroup`
/// after Wait).
struct KillOnDrop {
    pid: i32,
    armed: Arc<AtomicBool>,
}

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        if self.armed.load(Ordering::SeqCst) {
            kill_group_now(self.pid);
        }
        release_group(self.pid);
    }
}

/// `RunCommand`: runs bin to completion with empty stdin and gives its
/// stdout and stderr, through the spawn helpers when they are in use.
/// Giving up the future (Go's ctx) kills its process group. The output
/// may take the drain grace after it exited to reach the end: a
/// descendant can hold the pipes open for good (工单 #239 P-03).
pub async fn run_command(bin: &str, args: &[String], dir: &str, env: Option<&[String]>) -> RunOutput {
    run_command_until(bin, args, dir, env, Keep::All, std::future::pending()).await.0
}

/// `RunCommandTo` with its ctx: run_command until `until` resolves, when
/// its process group is ended and what it printed by then is kept, as much
/// as keep says (true: it was ended so). The output is read as it comes, so a command ended
/// for running too long still says what it said.
pub async fn run_command_until(
    bin: &str,
    args: &[String],
    dir: &str,
    env: Option<&[String]>,
    keep: Keep,
    until: impl std::future::Future<Output = ()> + Send,
) -> (RunOutput, bool) {
    let ended = AtomicBool::new(false);
    let (bin, args) = match startable(bin, args) {
        Ok(b) => b,
        Err(e) => return (RunOutput { stdout: Vec::new(), stderr: Vec::new(), result: Err(e) }, false),
    };
    let (bin, args) = (bin.as_str(), args.as_slice());
    #[cfg(unix)]
    if let Some(h) = next_helper() {
        let out = run_spawned(h, bin, args, dir, env, keep, until, &ended).await;
        return (out, ended.load(Ordering::SeqCst));
    }
    let out = run_exec(bin, args, dir, env, keep, until, &ended).await;
    (out, ended.load(Ordering::SeqCst))
}

/// The exit of a command's process pid, or, once until resolves first,
/// its group ended (ended set) and then its exit.
async fn exit_or_end(
    exited: impl std::future::Future<Output = aide_proc::spawn::WaitStatus>,
    until: impl std::future::Future<Output = ()>,
    pid: i32,
    ended: &AtomicBool,
) -> aide_proc::spawn::WaitStatus {
    tokio::pin!(exited);
    tokio::select! {
        s = &mut exited => s,
        _ = until => {
            ended.store(true, Ordering::SeqCst);
            kill_group_now(pid);
            exited.await
        }
    }
}

async fn run_exec(
    bin: &str,
    args: &[String],
    dir: &str,
    env: Option<&[String]>,
    keep: Keep,
    until: impl std::future::Future<Output = ()>,
    ended: &AtomicBool,
) -> RunOutput {
    let fail = |e: Error| RunOutput { stdout: Vec::new(), stderr: Vec::new(), result: Err(e) };
    let mut cmd = tokio::process::Command::new(bin);
    cmd.args(args).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped());
    cmd.stderr(std::process::Stdio::piped());
    if !dir.is_empty() {
        cmd.current_dir(dir);
    }
    set_env(&mut cmd, env);
    set_group(&mut cmd);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return fail(start_error(bin, &e)),
    };
    let pid = child.id().map(|p| p as i32).unwrap_or(0);
    if let Err(e) = join_group(pid) {
        let _ = child.kill().await;
        release_group(pid);
        return fail(e);
    }
    let armed = Arc::new(AtomicBool::new(true));
    let _kill = KillOnDrop { pid, armed: armed.clone() };
    let out = child.stdout.take().expect("piped stdout");
    let errp = child.stderr.take().expect("piped stderr");
    let status = async move {
        match child.wait().await {
            Ok(s) => s.into(),
            Err(_) => aide_proc::spawn::UNKNOWN_STATUS,
        }
    };
    let (stdout, stderr, ws) = drain(Box::new(out), Box::new(errp), keep, async move {
        let s = exit_or_end(status, until, pid, ended).await;
        armed.store(false, Ordering::SeqCst);
        s
    })
    .await;
    RunOutput { stdout, stderr, result: exit_result(ws) }
}

/// `runSpawned`: run_command through a spawn helper.
#[cfg(unix)]
#[allow(clippy::too_many_arguments)]
async fn run_spawned(
    h: Arc<aide_proc::spawn::Helper>,
    bin: &str,
    args: &[String],
    dir: &str,
    env: Option<&[String]>,
    keep: Keep,
    until: impl std::future::Future<Output = ()>,
    ended: &AtomicBool,
) -> RunOutput {
    use std::os::fd::AsFd;
    let fail = |e: Error| RunOutput { stdout: Vec::new(), stderr: Vec::new(), result: Err(e) };
    let bin = if bin.contains('/') {
        bin.to_string()
    } else {
        match look_path_exec(bin) {
            Ok(b) => b,
            Err(e) => return fail(e),
        }
    };
    let null = match std::fs::File::open("/dev/null") {
        Ok(f) => f,
        Err(e) => return fail(e.into()),
    };
    let env = match env {
        Some(e) => dedup_env(e),
        None => dedup_env(&std::env::vars().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>()),
    };
    let pipes = aide_proc::spawn::pipe(true).and_then(|o| aide_proc::spawn::pipe(true).map(|e| (o, e)));
    let ((out_r, out_w), (err_r, err_w)) = match pipes {
        Ok(p) => p,
        Err(e) => return fail(e.into()),
    };
    let mut argv = vec![bin.clone()];
    argv.extend(args.iter().cloned());
    let mut started =
        h.start(&bin, &argv, &env, dir, null.as_fd(), out_w.as_fd(), err_w.as_fd()).map(|(p, x)| (p, Some(x)));
    if matches!(&started, Err(e) if e.is_helper_gone()) {
        started = aide_proc::spawn::start(&bin, &argv, &env, dir, null.as_fd(), out_w.as_fd(), err_w.as_fd())
            .map(|p| (p, None));
    }
    drop((out_w, err_w, null));
    let (pid, exited) = match started {
        Ok(v) => v,
        Err(e) => return fail(Error::new(e.to_string())),
    };
    let (out, errp) = match (
        tokio::net::unix::pipe::Receiver::from_owned_fd(out_r),
        tokio::net::unix::pipe::Receiver::from_owned_fd(err_r),
    ) {
        (Ok(o), Ok(e)) => (o, e),
        (Err(e), _) | (_, Err(e)) => return fail(e.into()),
    };
    let armed = Arc::new(AtomicBool::new(true));
    let _kill = KillOnDrop { pid, armed: armed.clone() };
    let (stdout, stderr, ws) = drain(Box::new(out), Box::new(errp), keep, async move {
        let exited = async move {
            match exited {
                Some(rx) => rx.await.unwrap_or(aide_proc::spawn::UNKNOWN_STATUS),
                None => wait_pid(pid).await,
            }
        };
        let ws = exit_or_end(exited, until, pid, ended).await;
        armed.store(false, Ordering::SeqCst);
        ws
    })
    .await;
    RunOutput { stdout, stderr, result: exit_result(ws) }
}

/// `drainSpawned`: reads stdout and stderr to the end and waits for the
/// exit; the output may take the drain grace after it to reach the end.
/// It gives what keep keeps of them.
pub(crate) async fn drain(
    mut out: Reader,
    mut errp: Reader,
    keep: Keep,
    exited: impl std::future::Future<Output = aide_proc::spawn::WaitStatus>,
) -> (Vec<u8>, Vec<u8>, aide_proc::spawn::WaitStatus) {
    let (out_buf, err_buf) = (Mutex::new(Vec::new()), Mutex::new(Vec::new()));
    let read = async |mut r: Reader, buf: &Mutex<Vec<u8>>| {
        let mut b = vec![0u8; 32 << 10];
        loop {
            match r.read(&mut b).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let mut buf = lock(buf);
                    match keep {
                        Keep::First(max) => {
                            let n = n.min(max - buf.len());
                            buf.extend_from_slice(&b[..n]);
                        }
                        Keep::Last(max) => keep_last(&mut buf, &b[..n], max),
                        Keep::All => buf.extend_from_slice(&b[..n]),
                    }
                }
            }
        }
    };
    let reads = async {
        tokio::join!(
            read(std::mem::replace(&mut out, Box::new(tokio::io::empty())), &out_buf),
            read(std::mem::replace(&mut errp, Box::new(tokio::io::empty())), &err_buf)
        );
    };
    tokio::pin!(reads);
    tokio::pin!(exited);
    let mut read_all = false;
    let ws = tokio::select! {
        s = &mut exited => s,
        _ = &mut reads => {
            read_all = true;
            exited.await
        }
    };
    if !read_all {
        let _ = tokio::time::timeout(DRAIN_GRACE, &mut reads).await;
    }
    let (o, e) = (std::mem::take(&mut *lock(&out_buf)), std::mem::take(&mut *lock(&err_buf)));
    (o, e, ws)
}

#[cfg(test)]
mod tests;

//! The programs under test, started as people start them: where they are,
//! those that run on (`Proc`) and those that answer and end (`run`).

use std::io::{BufRead, BufReader, PipeReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::testing::{OrFatal, T};

/// Ends a program's file name.
pub const EXE: &str = std::env::consts::EXE_SUFFIX;

/// The repository's folder, which the tests run in.
pub fn repo_root() -> PathBuf {
    let built = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let mut dir = std::env::current_dir().unwrap_or_default();
    loop {
        if dir.join("proto/aide").is_dir() && dir.join("rust/Cargo.toml").is_file() {
            return dir;
        }
        if !dir.pop() {
            return aide_base::paths::real(&built).unwrap_or(built);
        }
    }
}

const PROGRAMS: [&str; 7] = ["aide-relay", "aided", "aide", "aide-mobile-core", "fakeacp", "fakeclaude", "fakecodex"];

/// The folder of aide-relay, aided, aide and the scripted agents: the
/// prebuilt ones of AIDE_E2E_BIN_DIR, else those cargo builds, once a run.
/// AIDE_E2E_AIDED and AIDE_E2E_CLI name an aided and an aide to run instead
/// (a release's, say).
#[track_caller]
pub fn bin_dir(t: &T) -> String {
    static DIR: OnceLock<Result<String, String>> = OnceLock::new();
    DIR.get_or_init(|| {
        let mut dir = match std::env::var("AIDE_E2E_BIN_DIR") {
            Ok(d) if !d.is_empty() => std::path::absolute(d).map_err(|e| e.to_string())?,
            _ => build()?,
        };
        for p in PROGRAMS {
            // The phone's core only the tests of the phone need.
            if p != "aide-mobile-core" && !dir.join(format!("{p}{EXE}")).is_file() {
                return Err(format!("{}: no {p}{EXE}", dir.display()));
            }
        }
        for (var, name) in [("AIDE_E2E_AIDED", "aided"), ("AIDE_E2E_CLI", "aide")] {
            if let Ok(prog) = std::env::var(var)
                && !prog.is_empty()
            {
                dir = with_program(&dir, name, Path::new(&prog)).map_err(|e| format!("{var}={prog:?}: {e}"))?;
            }
        }
        dir.into_os_string().into_string().map_err(|d| format!("{d:?}"))
    })
    .clone()
    .or_fatal(t, "the programs under test")
}

fn build() -> Result<PathBuf, String> {
    let made = cargo_build(&[
        "--bins",
        "-p",
        "aide-relay",
        "-p",
        "aide-daemon",
        "-p",
        "aide",
        "-p",
        "aide-fakes",
        "-p",
        "aide-owner",
    ])?;
    let exe = made.last().ok_or("cargo build made no program")?;
    Ok(exe.parent().unwrap_or(exe).to_path_buf())
}

/// The programs `cargo build` with args makes.
pub fn cargo_build(args: &[&str]) -> Result<Vec<PathBuf>, String> {
    let mut c = Command::new("cargo");
    c.current_dir(repo_root().join("rust")).args(["build", "--locked", "--message-format=json"]).args(args);
    let out = c.stderr(Stdio::inherit()).output().map_err(|e| format!("cargo: {e}"))?;
    if !out.status.success() {
        return Err(format!("cargo build: {}", out.status));
    }
    let made = String::from_utf8_lossy(&out.stdout);
    let made = made.lines().filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok());
    Ok(made.filter_map(|m| m["executable"].as_str().map(PathBuf::from)).collect())
}

/// A folder with dir's programs, but name is the one at prog.
fn with_program(dir: &Path, name: &str, prog: &Path) -> std::io::Result<PathBuf> {
    let prog = std::path::absolute(prog)?;
    std::fs::metadata(&prog)?;
    let to = tempfile::Builder::new().prefix("aide-e2e-bin").tempdir()?.keep();
    for p in PROGRAMS {
        let file = format!("{p}{EXE}");
        let from = if p == name { prog.clone() } else { dir.join(&file) };
        if from.exists() {
            link(&from, &to.join(&file))?;
        }
    }
    Ok(to)
}

/// A link to a program; a copy on Windows, where a link needs rights a
/// test hasn't.
pub fn link(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    return std::os::unix::fs::symlink(from, to);
    #[cfg(not(unix))]
    std::fs::copy(from, to).map(|_| ())
}

/// Keeps the programs under test off this computer's own state; the folders
/// it made go when the tests are over.
pub fn isolate() -> Vec<tempfile::TempDir> {
    let temp = |prefix: &str| tempfile::Builder::new().prefix(prefix).tempdir().expect("a temp folder");
    // Real Codex runs (AIDE_REAL_CLI, AIDE_CHAOS) must not write threads or
    // trusted projects into the user's own Codex state; its sign-in stays.
    let codex = temp("aide-codex-home-");
    let user = std::env::var_os("CODEX_HOME").filter(|h| !h.is_empty()).map(PathBuf::from);
    let user = user.or_else(|| std::env::home_dir().map(|h| h.join(".codex")));
    if let Some(user) = user {
        let _ = link(&user.join("auth.json"), &codex.path().join("auth.json"));
    }
    std::fs::write(codex.path().join("config.toml"), "").expect("Codex's configuration");
    let dsh = temp("aide-dsh-home-");
    let mut env = vec![
        ("CODEX_HOME", codex.path().as_os_str().to_owned()),
        // These tests' agents stand for agents on other computers, though
        // they run on this one beside the machines: they reach them through
        // the relay. TestLocalAgent turns the local way on for its own.
        ("AIDE_LOCAL", "off".into()),
        // Every agent here was let in a moment before: none is new, but in
        // TestHeldForTheOwner, which holds a new one's messages as the owner
        // ruled (docs/agent-messages.md §15.5).
        ("AIDE_TEST_NEW_AGENT_DAYS", "0".into()),
        // The CLI's words are read in English here, whatever this computer's
        // language (work order #38); TestCLIInChinese asks for Chinese.
        ("AIDE_LANG", "en".into()),
        // The machines started here keep to the built-in model catalog
        // snapshot rather than download models.dev and LiteLLM (#114).
        ("AIDE_NO_MODEL_CATALOG_SYNC", "1".into()),
    ];
    // Nor may a machine here run its DSH sessions in the user's own DSH
    // Desktop (工单 #303): a test names its DSH home.
    if std::env::var_os("AIDE_REAL_DSH").is_none_or(|v| v.is_empty()) {
        env.push(("DSH_HOME", dsh.path().as_os_str().to_owned()));
    }
    for (name, value) in env {
        // SAFETY: no other thread runs yet.
        unsafe { std::env::set_var(name, value) };
    }
    vec![codex, dsh]
}

/// The program `name` of the folder dir.
pub fn program(dir: &str, name: &str) -> String {
    aide_base::paths::join(&[dir, &format!("{name}{EXE}")])
}

/// The programs that run now.
static RUNNING: Mutex<Vec<Running>> = Mutex::new(Vec::new());

#[derive(Clone, Copy, PartialEq)]
enum Running {
    /// With a group of its own.
    Group(u32),
    One(u32),
}

/// Starts cmd as one of RUNNING.
fn spawn(cmd: &mut Command, as_running: fn(u32) -> Running) -> std::io::Result<Child> {
    let mut running = RUNNING.lock().unwrap();
    let child = cmd.spawn()?;
    running.push(as_running(child.id()));
    Ok(child)
}

/// p, which ended, is none of RUNNING any more.
fn ended(p: Running) {
    RUNNING.lock().unwrap().retain(|x| *x != p);
}

/// Ends every program that runs, before this one ends too: the tests start
/// none after it.
pub fn kill_all() {
    let running = RUNNING.lock().unwrap();
    for p in running.iter() {
        match *p {
            Running::Group(pid) => kill_group(pid),
            Running::One(pid) => kill_process(pid),
        }
    }
    std::mem::forget(running); // still locked: `spawn` waits
    for (_, home) in HOMES.lock().unwrap().iter().filter(|(_, home)| Path::new(home).exists()) {
        end_link(home);
    }
}

/// A program running in the background, its output kept.
pub struct Proc {
    name: String,
    pid: u32,
    now: Mutex<Now>,
    changed: Condvar,
}

#[derive(Default)]
struct Now {
    out: String,
    code: Option<i32>,
}

/// Starts bin with args; env ("NAME=value") adds to this process's. It has
/// a process group of its own and is killed when the test is over.
#[track_caller]
pub fn start<E: AsRef<str>, A: AsRef<str>>(t: &T, name: &str, env: &[E], bin: &str, args: &[A]) -> Arc<Proc> {
    let mut cmd = command(env, bin, args);
    start_command(t, name, &mut cmd)
}

/// `start`, for a command that needs more said (a folder, its input).
#[track_caller]
pub fn start_command(t: &T, name: &str, cmd: &mut Command) -> Arc<Proc> {
    let (from, to) = std::io::pipe().or_fatal(t, "a pipe");
    cmd.stdout(to.try_clone().or_fatal(t, "a pipe")).stderr(to);
    begin(t, name, cmd, from).0
}

/// Starts cmd, which writes what `Proc` keeps to the other end of `from`.
#[track_caller]
fn begin(
    t: &T,
    name: &str,
    cmd: &mut Command,
    from: PipeReader,
) -> (Arc<Proc>, Option<ChildStdin>, Option<ChildStdout>) {
    end_links(t, cmd);
    own_group(cmd);
    let mut child = spawn(cmd, Running::Group).or_fatal(t, format_args!("start {name}"));
    let (stdin, stdout) = (child.stdin.take(), child.stdout.take());
    // The command holds the pipe's other end, which must close with the program.
    cmd.stdout(Stdio::null()).stderr(Stdio::null());
    let p = Arc::new(Proc { name: name.into(), pid: child.id(), now: Mutex::default(), changed: Condvar::new() });
    let read = {
        let p = p.clone();
        std::thread::spawn(move || {
            let mut r = BufReader::new(from);
            let mut line = Vec::new();
            while r.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
                p.now.lock().unwrap().out.push_str(&String::from_utf8_lossy(&line));
                p.changed.notify_all();
                line.clear();
            }
        })
    };
    let q = p.clone();
    std::thread::spawn(move || {
        let mut child = child;
        let code = child.wait().ok().and_then(|s| s.code()).unwrap_or(-1);
        // What it said last; a program it left behind may keep the pipe open.
        let end = Instant::now() + Duration::from_secs(2);
        while !read.is_finished() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
        ended(Running::Group(q.pid));
        q.now.lock().unwrap().code = Some(code);
        q.changed.notify_all();
    });
    let q = p.clone();
    t.cleanup(move || q.kill());
    (p, stdin, stdout)
}

/// A program the test talks with a line at a time.
pub struct Talk {
    /// It, with its stderr as its output.
    pub proc: Arc<Proc>,
    stdin: Mutex<Option<ChildStdin>>,
    lines: Mutex<Receiver<String>>,
}

/// Starts cmd to talk with; its stderr is told when the test fails.
#[track_caller]
pub fn talk(t: &T, name: &str, cmd: &mut Command) -> Talk {
    let (from, to) = std::io::pipe().or_fatal(t, "a pipe");
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(to);
    let (proc, stdin, stdout) = begin(t, name, cmd, from);
    let (to, lines) = channel();
    std::thread::spawn(move || {
        for l in BufReader::new(stdout.expect("piped")).lines().map_while(Result::ok) {
            if to.send(l).is_err() {
                return;
            }
        }
    });
    let (failed, p) = (t.clone(), proc.clone());
    t.cleanup(move || {
        if failed.failed() {
            failed.log(format_args!("==== {} ====\n{}", p.name(), p.output()));
        }
    });
    Talk { proc, stdin: Mutex::new(stdin), lines: Mutex::new(lines) }
}

impl Talk {
    #[track_caller]
    pub fn say(&self, t: &T, line: &str) {
        let mut stdin = self.stdin.lock().unwrap();
        let w = stdin.as_mut().or_fatal(t, "its input is closed");
        w.write_all(format!("{line}\n").as_bytes()).or_fatal(t, format_args!("say {line:?} to {}", self.proc.name()));
    }

    /// The next line; none when it said none in time, or ended.
    pub fn line(&self, within: Duration) -> Option<String> {
        self.lines.lock().unwrap().recv_timeout(within).ok()
    }

    /// Closes its input and waits until it ended, which it does by itself.
    pub fn close(&self) {
        drop(self.stdin.lock().unwrap().take());
        if !self.proc.until(Duration::from_secs(10), |_, code| code.is_some()) {
            self.proc.kill();
        }
    }
}

impl Proc {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Has its output told if the test fails.
    pub fn told_on_failure(self: &Arc<Self>, t: &T) {
        let (t2, p) = (t.clone(), self.clone());
        t.cleanup(move || {
            if t2.failed() {
                t2.log(format_args!("==== {} output ====\n{}", p.name(), p.output()));
            }
        });
    }

    /// Sends it, and not what it started, a signal.
    #[cfg(unix)]
    pub fn signal(&self, sig: i32) {
        // SAFETY: a plain system call.
        unsafe { libc::kill(self.pid as i32, sig) };
    }

    /// What it printed so far, both of its outputs.
    pub fn output(&self) -> String {
        self.now.lock().unwrap().out.clone()
    }

    /// Its exit status once it ended (-1: a signal's).
    pub fn ended(&self) -> Option<i32> {
        self.now.lock().unwrap().code
    }

    /// Whether ok came true of its output and exit status within a time.
    pub fn until(&self, within: Duration, ok: impl Fn(&str, Option<i32>) -> bool) -> bool {
        let now = self.now.lock().unwrap();
        let (now, _) = self.changed.wait_timeout_while(now, within, |n| !ok(&n.out, n.code)).unwrap();
        ok(&now.out, now.code)
    }

    /// Waits for it to end by itself; its exit status.
    #[track_caller]
    pub fn wait(&self, t: &T, within: Duration) -> i32 {
        if !self.until(within, |_, code| code.is_some()) {
            t.fatal(format_args!("{} did not exit:\n{}", self.name, self.output()));
        }
        self.ended().unwrap_or(-1)
    }

    /// Kills it and what it started (kill -9).
    pub fn kill(&self) {
        if self.ended().is_none() {
            kill_group(self.pid);
            self.until(Duration::from_secs(60), |_, code| code.is_some());
        }
    }

    /// Asks it to end, as a service manager does, and waits for it.
    pub fn stop(&self) {
        if self.ended().is_none() {
            stop_group(self.pid);
            if !self.until(Duration::from_secs(10), |_, code| code.is_some()) {
                self.kill();
            }
        }
    }
}

/// What a command that ended said.
#[derive(Clone, Debug, Default)]
pub struct Out {
    pub stdout: String,
    pub stderr: String,
    pub code: i32,
}

impl Out {
    /// Both outputs, the standard one first.
    pub fn both(&self) -> String {
        format!("{}{}", self.stdout, self.stderr)
    }

    /// Its standard output as JSON (null when it is none).
    pub fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.stdout).unwrap_or_default()
    }

    /// It, if it ended with code and its standard output has all of texts;
    /// else the test's end.
    #[track_caller]
    pub fn must(self, t: &T, what: impl std::fmt::Display, code: i32, texts: &[&str]) -> Out {
        if self.code != code {
            t.fatal(format_args!("{what}: ended with {}, not {code}: {self:?}", self.code));
        }
        for x in texts {
            if !self.stdout.contains(x) {
                t.fatal(format_args!("{what}: no {x:?} in\n{}\n{}", self.stdout, self.stderr));
            }
        }
        self
    }

    /// `must`, of its standard error.
    #[track_caller]
    pub fn must_err(self, t: &T, what: impl std::fmt::Display, code: i32, texts: &[&str]) -> Out {
        let r = self.must(t, &what, code, &[]);
        for x in texts {
            if !r.stderr.contains(x) {
                t.fatal(format_args!("{what}: no {x:?} on stderr: {r:?}"));
            }
        }
        r
    }
}

/// Runs bin with args to its end; one still running after `within` fails
/// the test.
#[track_caller]
pub fn run<E: AsRef<str>, A: AsRef<str>>(t: &T, env: &[E], within: Duration, bin: &str, args: &[A]) -> Out {
    let mut cmd = command(env, bin, args);
    run_command(t, within, &mut cmd)
}

/// `run`, for a command that needs more said.
#[track_caller]
pub fn run_command(t: &T, within: Duration, cmd: &mut Command) -> Out {
    end_links(t, cmd);
    let said = |cmd: &Command| {
        let prog = Path::new(cmd.get_program()).file_name().unwrap_or_default().to_string_lossy().into_owned();
        format!("{prog} {:?}", cmd.get_args().collect::<Vec<_>>())
    };
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = spawn(cmd, Running::One).or_fatal(t, said(cmd));
    let (out, err) = (collect(child.stdout.take()), collect(child.stderr.take()));
    let end = Instant::now() + within;
    let code = wait_until(&mut child, end);
    if code.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    ended(Running::One(child.id()));
    // A program it left running may hold them open: not longer than it had.
    let end = end.max(Instant::now() + Duration::from_secs(1));
    let done = |h: &(std::thread::JoinHandle<()>, Arc<Mutex<Vec<u8>>>)| {
        while !h.0.is_finished() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(1));
        }
        String::from_utf8_lossy(&h.1.lock().unwrap()).into_owned()
    };
    let (stdout, stderr) = (done(&out), done(&err));
    match code {
        Some(code) => Out { stdout, stderr, code },
        None => t.fatal(format_args!("{} timed out\nstdout:{stdout}\nstderr:{stderr}", said(cmd))),
    }
}

fn wait_until(child: &mut Child, end: Instant) -> Option<i32> {
    let mut pause = Duration::from_micros(500);
    loop {
        match child.try_wait() {
            Ok(Some(s)) => return Some(s.code().unwrap_or(-1)),
            Ok(None) if Instant::now() < end => std::thread::sleep(pause),
            _ => return None,
        }
        pause = (pause * 2).min(Duration::from_millis(10));
    }
}

fn collect(r: Option<impl Read + Send + 'static>) -> (std::thread::JoinHandle<()>, Arc<Mutex<Vec<u8>>>) {
    let got = Arc::new(Mutex::new(Vec::new()));
    let to = got.clone();
    let h = std::thread::spawn(move || {
        let Some(mut r) = r else { return };
        let mut b = [0; 16 << 10];
        while let Ok(n @ 1..) = r.read(&mut b) {
            to.lock().unwrap().extend_from_slice(&b[..n]);
        }
    });
    (h, got)
}

/// bin with args, env ("NAME=value") added to this process's environment.
pub fn command<E: AsRef<str>, A: AsRef<str>>(env: &[E], bin: &str, args: &[A]) -> Command {
    let mut cmd = Command::new(bin);
    cmd.args(args.iter().map(|a| a.as_ref())).stdin(Stdio::null());
    cmd.envs(env.iter().filter_map(|e| e.as_ref().split_once('=')));
    cmd
}

#[cfg(unix)]
mod os {
    use std::os::unix::process::CommandExt;

    pub fn own_group(cmd: &mut super::Command) {
        cmd.process_group(0);
    }
    fn signal(pid: i32, sig: i32) {
        // SAFETY: a plain system call.
        unsafe { libc::kill(pid, sig) };
    }
    pub fn kill_group(pid: u32) {
        signal(-(pid as i32), libc::SIGKILL)
    }
    pub fn stop_group(pid: u32) {
        signal(-(pid as i32), libc::SIGTERM)
    }
    pub fn kill_process(pid: u32) {
        signal(pid as i32, libc::SIGKILL)
    }
}

/// On Windows a test's program is the root of a tree that taskkill ends as
/// a whole; there is no gentler stop to send it.
#[cfg(windows)]
mod os {
    use std::os::windows::process::CommandExt;

    pub fn own_group(cmd: &mut super::Command) {
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x200;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP);
    }
    fn taskkill(args: &[&str], pid: u32) {
        let _ = super::Command::new("taskkill").args(args).args(["/F", "/PID", &pid.to_string()]).output();
    }
    pub fn kill_group(pid: u32) {
        taskkill(&["/T"], pid)
    }
    pub fn stop_group(pid: u32) {
        kill_group(pid)
    }
    pub fn kill_process(pid: u32) {
        taskkill(&[], pid)
    }
}

pub use os::{kill_group, kill_process, own_group, stop_group};

/// A temp folder whose paths stay short enough for sockets.
pub fn short_temp(t: &T) -> String {
    let base = if cfg!(windows) { std::env::temp_dir() } else { "/tmp".into() };
    let dir = tempfile::Builder::new().prefix("hm").tempdir_in(base).or_fatal(t, "a short temp folder").keep();
    let d = dir.clone();
    t.cleanup(move || {
        let _ = std::fs::remove_dir_all(d);
    });
    dir.into_os_string().into_string().expect("a temp folder's name")
}

/// Gives a process home as its home folder, with its AppData on Windows.
pub fn home_env(home: &str) -> Vec<String> {
    let mut env = vec![format!("HOME={home}")];
    if cfg!(windows) {
        env.push(format!("USERPROFILE={home}"));
        env.push(format!("LOCALAPPDATA={}", aide_base::paths::join(&[home, "AppData", "Local"])));
        env.push(format!("APPDATA={}", aide_base::paths::join(&[home, "AppData", "Roaming"])));
    }
    env
}

/// Has the agent's link (docs/cli.md), which a command with an AIDE_HOME
/// may start apart from itself, end with the test: it outlives the command,
/// and writing in its home while the test's temp folder is removed it would
/// fail the test. Once a home; it runs before that removal.
fn end_links(t: &T, cmd: &Command) {
    let home = cmd.get_envs().find(|(k, _)| *k == "AIDE_HOME").and_then(|(_, v)| v);
    let Some(home) = home.map(|h| h.to_string_lossy().into_owned()) else { return };
    let mut homes = HOMES.lock().unwrap();
    let this = (t.name().to_string(), home.clone());
    if !homes.contains(&this) {
        homes.push(this);
        t.cleanup(move || end_link(&home));
    }
}

/// The tests with the homes of their agents.
static HOMES: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

fn end_link(home: &str) {
    let dir = PathBuf::from(aide_base::paths::link_lock(home));
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end {
        let pid = std::fs::read_to_string(dir.join("lock")).ok().and_then(|p| p.trim().parse().ok());
        // Its lock held: a link runs, the one whose pid the lock says.
        if let Ok(l) = aide_base::flock::acquire(&dir) {
            l.release();
            return;
        }
        if let Some(pid) = pid.filter(|p| *p > 0) {
            kill_process(pid);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::testing::told;

    const NONE: &[&str] = &[];

    #[test]
    fn programs_are_run_and_ended() {
        let mut left = None;
        let (t, _) = told(|t| {
            let r = run(t, &["A=b"], Duration::from_secs(5), "/bin/sh", &["-c", "echo $A; echo no >&2; exit 3"]);
            assert_eq!((r.stdout.as_str(), r.stderr.as_str(), r.code), ("b\n", "no\n", 3));

            let p = start(
                t,
                "p",
                NONE,
                "/bin/sh",
                &["-c", "echo up; trap 'echo bye; exit 4' TERM; while :; do sleep 0.02; done"],
            );
            assert!(p.until(Duration::from_secs(5), |out, _| out.contains("up")));
            assert!(!p.until(Duration::from_millis(50), |_, code| code.is_some()));
            p.stop();
            assert!(p.output().ends_with("bye\n") && p.ended() == Some(4), "{}", p.output());

            // One nobody ends, and what it started: the test's end does.
            let p = start(t, "q", NONE, "/bin/sh", &["-c", "sleep 60 & echo $!; wait"]);
            assert!(p.until(Duration::from_secs(5), |out, _| out.ends_with('\n')));
            left = Some(p);
        });
        assert!(!t.failed());
        let p = left.unwrap();
        assert_eq!(p.ended(), Some(-1));
        let child: i32 = p.output().trim().parse().unwrap();
        // SAFETY: asks whether the process is there.
        let there = || unsafe { libc::kill(child, 0) } == 0 && !std::fs::read_to_string(format!("/proc/{child}/stat")).is_ok_and(|s| s.contains(") Z"));
        assert!((0..100).any(|_| {
            std::thread::sleep(Duration::from_millis(10));
            !there()
        }));
    }

    #[test]
    fn a_command_that_does_not_end_fails_the_test() {
        let began = Instant::now();
        let (t, _) = told(|t| drop(run(t, NONE, Duration::from_millis(100), "/bin/sh", &["-c", "sleep 30"])));
        assert!(t.failed() && began.elapsed() < Duration::from_secs(10));
    }
}

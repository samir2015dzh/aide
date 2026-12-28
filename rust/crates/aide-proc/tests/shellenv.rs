//! Go's shellenv tests (shellenv_test.go, shellenv_unix_test.go,
//! shellenv_linux_test.go). They change this process's environment and
//! what shellenv read, so they run one at a time.
#![cfg(unix)]

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use aide_proc::shellenv;

static LOCK: Mutex<()> = Mutex::new(());

fn lock() -> std::sync::MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|p| p.into_inner())
}

/// Sets the variables for the test and puts them back when dropped.
struct Env(Vec<(String, Option<String>)>);

impl Env {
    fn set(vars: &[(&str, &str)]) -> Env {
        let old = vars.iter().map(|(k, _)| (k.to_string(), std::env::var(k).ok())).collect();
        for (k, v) in vars {
            // SAFETY: the tests that touch the environment hold LOCK.
            unsafe { std::env::set_var(k, v) };
        }
        shellenv::forget();
        Env(old)
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        for (k, v) in &self.0 {
            // SAFETY: as in set.
            unsafe {
                match v {
                    Some(v) => std::env::set_var(k, v),
                    None => std::env::remove_var(k),
                }
            }
        }
        shellenv::forget();
    }
}

/// A folder under the target directory, gone when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> TempDir {
        let p = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("aide-proc-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        TempDir(p)
    }

    fn path(&self) -> &str {
        self.0.to_str().unwrap()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// without drops a variable by its name (on Windows whatever its case).
#[test]
fn without() {
    let env: Vec<String> = ["PATH=/a", "Path=/b", "HOME=/h", "PATHX=/c"].map(String::from).to_vec();
    let got = shellenv::without(&env, &["PATH"]);
    let want: &[&str] = if cfg!(windows) { &["HOME=/h", "PATHX=/c"] } else { &["Path=/b", "HOME=/h", "PATHX=/c"] };
    assert_eq!(got, want);
}

/// A session's environment has one PATH, the resolved one, and its own
/// temp folder.
#[test]
fn env() {
    let _l = lock();
    let env = shellenv::env("/tmp/session");
    let (mut paths, mut temps) = (0, 0);
    for kv in &env {
        let (name, value) = kv.split_once('=').unwrap_or((kv, ""));
        if name == "PATH" {
            paths += 1;
            assert_eq!(value, shellenv::path());
        }
        if name == "TMPDIR" {
            temps += 1;
            assert_eq!(value, "/tmp/session");
        }
    }
    assert_eq!((paths, temps), (1, 1), "{env:?}");
}

/// A daemon's child gets what the login shell exports and the daemon's
/// environment lacks, the daemon's own winning, a value with a newline
/// whole, and the shell's own variables not at all.
#[test]
fn environ_login_shell() {
    let _l = lock();
    let home = TempDir::new("environ");
    let profile =
        "export AIDE_T_LOGIN=from-profile\nexport AIDE_T_BOTH=from-profile\nexport AIDE_T_LINES='a\nb'\necho noise\n";
    std::fs::write(home.0.join(".profile"), profile).unwrap();
    let _e = Env::set(&[("HOME", home.path()), ("SHELL", "/bin/sh"), ("ENV", ""), ("AIDE_T_BOTH", "from-daemon")]);
    let env = shellenv::environ();
    for want in ["AIDE_T_LOGIN=from-profile", "AIDE_T_BOTH=from-daemon", "AIDE_T_LINES=a\nb"] {
        assert!(env.iter().any(|kv| kv == want), "no {want:?} in {env:?}");
    }
    let mut paths = 0;
    for kv in &env {
        let name = kv.split_once('=').map_or(kv.as_str(), |(n, _)| n);
        if ["PWD", "SHLVL", "_"].contains(&name) && std::env::var(name).is_err() {
            panic!("the shell's own {kv:?}");
        }
        if name == "PATH" {
            paths += 1;
        }
    }
    assert_eq!(paths, 1);
    assert_eq!(shellenv::last_problem(), "");
}

fn kill_pid_in(home: &TempDir) {
    if let Ok(s) = std::fs::read_to_string(home.0.join("pid"))
        && let Ok(pid) = s.trim().parse::<i32>()
        && pid > 1
    {
        // SAFETY: kill what the test's profile started.
        unsafe {
            libc::kill(pid, libc::SIGKILL);
            libc::kill(-pid, libc::SIGKILL);
        }
    }
}

/// A login shell is bounded by the timeout even when what its rc file
/// started keeps its output open, and last_problem does not wait for it
/// meanwhile (工单 #239 I-02).
#[test]
fn i02_login_shell_bounded() {
    let _l = lock();
    let old = shellenv::set_timeout(Duration::from_secs(2));
    for (name, profile, problem) in [
        // A helper left running holds the shell's stdout: the shell's
        // output is whole once the shell exits.
        ("background", "export AIDE_T_I02=yes\nsleep 30 &\necho $! >\"$HOME/pid\"\n", false),
        // The shell itself hangs on a child that holds its stdout.
        ("hang", "echo $$ >\"$HOME/pid\"\nsleep 30\n", true),
    ] {
        let home = TempDir::new(&format!("i02-{name}"));
        std::fs::write(home.0.join(".profile"), profile).unwrap();
        let _e = Env::set(&[("HOME", home.path()), ("SHELL", "/bin/sh"), ("ENV", "")]);
        let start = Instant::now();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(shellenv::environ());
        });
        std::thread::sleep(Duration::from_millis(200));
        let asked = Instant::now();
        shellenv::last_problem();
        let waited = asked.elapsed();
        let got = rx.recv_timeout(Duration::from_secs(20));
        kill_pid_in(&home);
        assert!(waited <= Duration::from_secs(1), "{name}: last_problem waited {waited:?} for the login shell");
        let env = got.unwrap_or_else(|_| panic!("{name}: environ still waiting after 20 s"));
        let took = start.elapsed();
        assert!(took <= Duration::from_secs(2 + 5), "{name}: environ took {took:?}");
        let why = shellenv::last_problem();
        assert_eq!(!why.is_empty(), problem, "{name}: problem {why:?}");
        if problem {
            assert_eq!(why, "sh -lic did not finish within 2 s");
        } else {
            assert!(env.iter().any(|kv| kv == "AIDE_T_I02=yes"), "{name}: no AIDE_T_I02 in {env:?}");
        }
    }
    shellenv::set_timeout(old);
}

/// Not a test: the I-01 launcher, a session leader on a terminal that
/// starts the daemon (i01_daemon) in a group of its own, a background job
/// of that terminal, and says how it ended.
#[test]
#[ignore]
fn i01_launch() {
    use std::os::unix::process::CommandExt;
    let exe = std::env::current_exe().unwrap();
    let child = std::process::Command::new(exe)
        .args(["i01_daemon", "--exact", "--ignored", "--nocapture", "-q"])
        .process_group(0)
        .spawn();
    let pid = match child {
        Ok(c) => c.id() as i32,
        Err(e) => {
            println!("i01: {e}");
            std::process::exit(1);
        }
    };
    let mut ws = 0;
    // SAFETY: waitpid on our own child, with a valid status pointer.
    if unsafe { libc::waitpid(pid, &mut ws, libc::WUNTRACED) } < 0 {
        println!("i01: {}", std::io::Error::last_os_error());
        std::process::exit(1);
    }
    if libc::WIFSTOPPED(ws) {
        println!("i01: stopped by {}", libc::WSTOPSIG(ws));
        // SAFETY: kill the group this test started.
        unsafe { libc::kill(-pid, libc::SIGKILL) };
        std::process::exit(1);
    }
    println!("i01: exited {}", libc::WEXITSTATUS(ws));
    std::process::exit(libc::WEXITSTATUS(ws));
}

/// Not a test: the I-01 daemon, which reads the login shell's PATH.
#[test]
#[ignore]
fn i01_daemon() {
    shellenv::path();
    let why = shellenv::last_problem();
    if !why.is_empty() {
        println!("i01: {why}");
    }
    std::process::exit(0);
}

/// A daemon started as a background job of a terminal (nohup aided run &)
/// is not stopped by the interactive login shell it reads PATH from: bash
/// and dash, finding the terminal's foreground group not theirs, send
/// SIGTTIN to their whole group (工单 #239 I-01).
#[cfg(target_os = "linux")]
#[test]
fn i01_background_job_not_stopped() {
    use std::fs::File;
    use std::io::Read;
    use std::os::fd::{FromRawFd, OwnedFd};
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;

    for sh in ["/bin/bash", "/bin/dash"] {
        if !std::path::Path::new(sh).exists() {
            eprintln!("skip {sh}: not here");
            continue;
        }
        // SAFETY: the pty calls get valid arguments; the descriptors they
        // return are owned once each.
        let (ptmx, tty) = unsafe {
            let m = libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY);
            if m < 0 {
                eprintln!("skip: no pty: {}", std::io::Error::last_os_error());
                return;
            }
            let ptmx = OwnedFd::from_raw_fd(m);
            assert_eq!(libc::grantpt(m), 0);
            assert_eq!(libc::unlockpt(m), 0);
            let mut name = [0 as libc::c_char; 128];
            assert_eq!(libc::ptsname_r(m, name.as_mut_ptr(), name.len()), 0);
            let s = libc::open(name.as_ptr(), libc::O_RDWR | libc::O_NOCTTY);
            assert!(s >= 0, "open the pty's slave: {}", std::io::Error::last_os_error());
            (File::from(ptmx), File::from(OwnedFd::from_raw_fd(s)))
        };
        let home = TempDir::new(&format!("i01-{}", sh.rsplit('/').next().unwrap()));
        let exe = std::env::current_exe().unwrap();
        let mut cmd = std::process::Command::new(exe);
        cmd.args(["i01_launch", "--exact", "--ignored", "--nocapture", "-q"])
            .env("HOME", home.path())
            .env("SHELL", sh)
            .env("ENV", "")
            .stdin(Stdio::from(tty.try_clone().unwrap()))
            .stdout(Stdio::from(tty.try_clone().unwrap()))
            .stderr(Stdio::from(tty.try_clone().unwrap()));
        // The launcher leads a session whose terminal is tty.
        // SAFETY: setsid and ioctl are async-signal-safe.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = cmd.spawn().unwrap();
        // Only the launcher and its children hold the terminal now (the
        // command holds its copies until dropped).
        drop(cmd);
        drop(tty);
        let mut m = ptmx;
        let reader = std::thread::spawn(move || {
            let mut out = Vec::new();
            let mut b = [0u8; 4096];
            // The master reads EIO once the terminal's last holder is gone.
            while let Ok(n) = m.read(&mut b) {
                if n == 0 {
                    break;
                }
                out.extend_from_slice(&b[..n]);
            }
            String::from_utf8_lossy(&out).into_owned()
        });
        let start = Instant::now();
        let status = loop {
            if let Some(st) = child.try_wait().unwrap() {
                break Some(st);
            }
            if start.elapsed() > Duration::from_secs(60) {
                let _ = child.kill();
                break None;
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        let got = reader.join().unwrap();
        let st = status.unwrap_or_else(|| panic!("{sh}: launcher did not finish: {got}"));
        assert!(st.success() && got.contains("i01: exited"), "{sh}: {st:?}: {got}");
    }
}

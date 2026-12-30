//! Go's spawn tests, on
//! every Unix: posix_spawn in-process, the pipes, and the helper, which is
//! this test binary running `helper_main`.
#![cfg(unix)]

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::path::PathBuf;
use std::time::Duration;

use aide_proc::spawn::{self, Error, Exited, Helper, UNKNOWN_STATUS, WaitStatus, exit_err};

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn wait(pid: i32) -> WaitStatus {
    let mut ws = 0;
    // SAFETY: wait4 on our own child, with a valid status pointer.
    unsafe { libc::waitpid(pid, &mut ws, 0) };
    WaitStatus(ws as u32)
}

fn std_pipe() -> (File, File) {
    let (r, w) = std::io::pipe().unwrap();
    (File::from(OwnedFd::from(r)), File::from(OwnedFd::from(w)))
}

fn null() -> File {
    File::open("/dev/null").unwrap()
}

/// A folder under the target directory, gone when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> TempDir {
        let p = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("aide-proc-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&p).unwrap();
        TempDir(aide_base::paths::real(&p).unwrap())
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn start() {
    let (in_r, mut in_w) = std_pipe();
    let (mut out_r, out_w) = std_pipe();
    let (mut err_r, err_w) = std_pipe();
    let dir = TempDir::new("start");
    let pid = spawn::start(
        "/bin/sh",
        &s(&["sh", "-c", "pwd -P; cat; echo $X; echo oops >&2; ls /dev/fd | wc -l"]),
        &s(&["X=1"]),
        dir.0.to_str().unwrap(),
        in_r.as_fd(),
        out_w.as_fd(),
        err_w.as_fd(),
    )
    .unwrap();
    drop((in_r, out_w, err_w));
    in_w.write_all(b"hello\n").unwrap();
    drop(in_w);
    let (mut out, mut serr) = (String::new(), String::new());
    out_r.read_to_string(&mut out).unwrap();
    err_r.read_to_string(&mut serr).unwrap();
    assert_eq!(exit_err(wait(pid)), Ok(()));
    let lines: Vec<&str> = out.split_whitespace().collect();
    assert_eq!(lines.len(), 4, "out={out:?}");
    assert_eq!(&lines[..3], &[dir.0.to_str().unwrap(), "hello", "1"], "out={out:?}");
    // 0, 1, 2 and what ls opens itself (two on macOS, one on Linux):
    // nothing leaked.
    let want = if cfg!(target_os = "macos") { "5" } else { "4" };
    assert_eq!(lines[3], want, "child saw {} fds", lines[3]);
    assert_eq!(serr.trim(), "oops");

    let n = null();
    match spawn::start("/nonexistent", &s(&["x"]), &[], "", n.as_fd(), n.as_fd(), n.as_fd()) {
        Err(Error::Io(e)) => assert_eq!(e.to_string(), "posix_spawn /nonexistent: no such file or directory"),
        other => panic!("{other:?}"),
    }
    match spawn::start("/bin/sh", &s(&["sh", "a\0b"]), &[], "", n.as_fd(), n.as_fd(), n.as_fd()) {
        Err(Error::Io(e)) => assert_eq!(e.to_string(), "invalid argument"),
        other => panic!("{other:?}"),
    }
    match spawn::start("/usr/bin/true", &s(&["true"]), &[], "/nonexistent", n.as_fd(), n.as_fd(), n.as_fd()) {
        // glibc reports the chdir as posix_spawn's error.
        Err(Error::Io(e)) => assert_eq!(e.to_string(), "posix_spawn /usr/bin/true: no such file or directory"),
        other => panic!("{other:?}"),
    }
}

/// A child's exit as os/exec words it, and its own process group.
#[test]
fn start_exits_and_group() {
    let n = null();
    let (mut out_r, out_w) = std_pipe();
    let run = |script: &str, out: &File| {
        let pid = spawn::start("/bin/sh", &s(&["sh", "-c", script]), &[], "", n.as_fd(), out.as_fd(), n.as_fd());
        let pid = pid.unwrap();
        (pid, wait(pid))
    };
    assert_eq!(exit_err(run("exit 3", &out_w).1).unwrap_err().to_string(), "exit status 3");
    assert_eq!(exit_err(run("kill -TERM $$", &out_w).1).unwrap_err().to_string(), "signal: terminated");
    let (pid, _) = run("ps -o pgid= -p $$", &out_w);
    drop(out_w);
    let mut out = String::new();
    out_r.read_to_string(&mut out).unwrap();
    assert_eq!(out.trim(), pid.to_string(), "the child leads its own group");
}

fn flags(fd: &impl AsRawFd) -> (bool, bool) {
    // SAFETY: fcntl reads the flags of a descriptor we own.
    unsafe {
        let fl = libc::fcntl(fd.as_raw_fd(), libc::F_GETFL);
        let fd_fl = libc::fcntl(fd.as_raw_fd(), libc::F_GETFD);
        (fl & libc::O_NONBLOCK != 0, fd_fl & libc::FD_CLOEXEC != 0)
    }
}

/// Parent ends are non-blocking, for a poller (a blocking read would pin
/// a thread per agent process); the child's end blocks, as a program's
/// stdio does; neither leaks into other children.
#[test]
fn pipe_is_pollable() {
    for parent_reads in [true, false] {
        let (p, c) = spawn::pipe(parent_reads).unwrap();
        assert_eq!(flags(&p), (true, true), "parent_reads={parent_reads}: parent end");
        assert_eq!(flags(&c), (false, true), "parent_reads={parent_reads}: child end");
        let (mut r, mut w) = if parent_reads { (File::from(p), File::from(c)) } else { (File::from(c), File::from(p)) };
        w.write_all(b"x").unwrap();
        let mut b = [0u8; 1];
        r.read_exact(&mut b).unwrap();
    }
}

/// Not a test: the spawn helper the helper tests start, this binary run
/// with `--ignored --exact helper_main` and its connection on fd 3.
#[test]
#[ignore]
fn helper_main() {
    // SAFETY: fd 3 is the connection start_helper passed.
    let conn = unsafe { OwnedFd::from_raw_fd(3) };
    let _ = spawn::serve(conn);
    std::process::exit(0);
}

fn start_test_helper() -> Helper {
    let exe = std::env::current_exe().unwrap();
    Helper::start_helper(exe.to_str().unwrap(), &["helper_main", "--exact", "--ignored", "-q"]).unwrap()
}

fn recv(exited: Exited, d: Duration) -> Option<WaitStatus> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(exited.blocking_recv());
    });
    rx.recv_timeout(d).ok().and_then(Result::ok)
}

fn run(h: &Helper, script: &str, input: &str) -> (String, String, i32, WaitStatus) {
    let (in_w, in_r) = spawn::pipe(false).unwrap();
    let (out_r, out_w) = spawn::pipe(true).unwrap();
    let (err_r, err_w) = spawn::pipe(true).unwrap();
    let r =
        h.start("/bin/sh", &s(&["sh", "-c", script]), &s(&["X=1"]), "/", in_r.as_fd(), out_w.as_fd(), err_w.as_fd());
    drop((in_r, out_w, err_w));
    let (pid, exited) = r.unwrap();
    // The parent ends are non-blocking: read them with a blocking copy.
    let blocking = |fd: OwnedFd| {
        // SAFETY: fcntl on a descriptor we own.
        unsafe {
            let fl = libc::fcntl(fd.as_raw_fd(), libc::F_GETFL);
            libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, fl & !libc::O_NONBLOCK);
        }
        File::from(fd)
    };
    let mut w = blocking(in_w);
    w.write_all(input.as_bytes()).unwrap();
    drop(w);
    let mut e = blocking(err_r);
    let errs = std::thread::spawn(move || {
        let mut s = String::new();
        e.read_to_string(&mut s).unwrap();
        s
    });
    let mut out = String::new();
    blocking(out_r).read_to_string(&mut out).unwrap();
    let err_out = errs.join().unwrap();
    let ws = recv(exited, Duration::from_secs(10)).expect("no exit");
    (out, err_out, pid, ws)
}

#[test]
fn helper() {
    let h = start_test_helper();
    let (out, err_out, pid, ws) = run(&h, "cat; echo $X; pwd; echo oops >&2; ps -o ppid=,pgid= -p $$", "hello\n");
    let f: Vec<&str> = out.split_whitespace().collect();
    assert!(
        f.len() == 5
            && f[..3] == ["hello", "1", "/"]
            && err_out.trim() == "oops"
            && ws.exited()
            && ws.exit_status() == 0,
        "out={out:?} err={err_out:?} ws={ws:?}"
    );
    assert_eq!((f[3], f[4]), (h.pid().to_string().as_str(), pid.to_string().as_str()), "ppid/pgid: helper / own pid");
    assert_eq!(run(&h, "exit 3", "").3.exit_status(), 3);
    let ws = run(&h, "kill -TERM $$", "").3;
    assert!(ws.signaled() && ws.signal() == libc::SIGTERM, "signal status {ws:?}");
    let n = null();
    match h.start("/nonexistent", &s(&["x"]), &[], "", n.as_fd(), n.as_fd(), n.as_fd()) {
        Err(Error::Io(e)) => assert_eq!(
            e.to_string(),
            "posix_spawn /nonexistent: posix_spawn /nonexistent: no such file or directory",
            "as Go words it"
        ),
        Err(e) => panic!("{e}"),
        Ok(_) => panic!("want error"),
    }
    // Many concurrent spawns, children that exit at once included.
    std::thread::scope(|sc| {
        for _ in 0..300 {
            sc.spawn(|| {
                let n = null();
                let (_, exited) =
                    h.start("/usr/bin/true", &s(&["true"]), &[], "", n.as_fd(), n.as_fd(), n.as_fd()).unwrap();
                let ws = recv(exited, Duration::from_secs(20)).expect("lost an exit");
                assert_eq!(ws.exit_status(), 0, "status {ws:?}");
            });
        }
    });
    h.close();
    assert!(h.is_dead());
}

#[test]
fn helper_dies() {
    let h = start_test_helper();
    let n = null();
    let (pid, exited) = h.start("/bin/sleep", &s(&["sleep", "1"]), &[], "", n.as_fd(), n.as_fd(), n.as_fd()).unwrap();
    // SAFETY: kill the helper this test started.
    unsafe { libc::kill(h.pid(), libc::SIGKILL) };
    assert!(h.wait_dead(Duration::from_secs(10)), "helper not seen gone");
    match h.start("/usr/bin/true", &s(&["true"]), &[], "", n.as_fd(), n.as_fd(), n.as_fd()) {
        Err(e) => assert!(e.is_helper_gone(), "{e}"),
        Ok(_) => panic!("spawn after helper death should fail"),
    }
    match recv(exited, Duration::from_secs(10)) {
        Some(ws) => assert_eq!(ws, UNKNOWN_STATUS),
        None => panic!("orphan {pid} not noticed"),
    }
}

/// Environments far beyond the socket buffer, from many threads at once:
/// one variable of 256 KiB, as Go's test has it; on Linux, which takes no
/// string over 128 KiB, eight of 100 KiB.
#[test]
fn helper_large_requests() {
    let h = start_test_helper();
    let (n, size) = if cfg!(target_os = "linux") { (8, 100 << 10) } else { (1, 256 << 10) };
    let env: Vec<String> = (0..n).map(|i| format!("BIG{i}={}", "x".repeat(size))).collect();
    let check: Vec<String> = (0..n).map(|i| format!("[ ${{#BIG{i}}} -eq {size} ]")).collect();
    let check = check.join(" && ");
    std::thread::scope(|sc| {
        for _ in 0..64 {
            sc.spawn(|| {
                let n = null();
                let r = h.start("/bin/sh", &s(&["sh", "-c", &check]), &env, "", n.as_fd(), n.as_fd(), n.as_fd());
                let (_, exited) = r.unwrap();
                let ws = recv(exited, Duration::from_secs(20)).expect("no exit");
                assert_eq!(ws.exit_status(), 0, "child saw a truncated environment: {ws:?}");
            });
        }
    });
    h.close();
}

/// raise_nofile leaves the soft limit where it says, at least where it was.
#[test]
fn raise_nofile() {
    let mut before = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: a valid rlimit to fill.
    unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut before) };
    let got = aide_proc::rlimit::raise_nofile();
    let mut after = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: as above.
    unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut after) };
    assert!(
        got >= before.rlim_cur && got == after.rlim_cur && got <= after.rlim_max,
        "{got} {} {}",
        before.rlim_cur,
        after.rlim_cur
    );
}

/// On macOS the parent keeps its end of a pipe above OPEN_MAX, which leaves
/// the low descriptors to the children: libc's file actions take no others,
/// and one above is refused before they are asked.
#[test]
#[cfg_attr(not(target_os = "macos"), ignore = "only macOS has the limit")]
fn pipe_above_open_max() {
    aide_proc::rlimit::raise_nofile();
    // SAFETY: duplicates /dev/null's descriptor, if this process may have
    // one that high; owned once.
    let hi = unsafe { libc::fcntl(null().as_raw_fd(), libc::F_DUPFD_CLOEXEC, spawn::OPEN_MAX) };
    if hi < 0 {
        return; // the system's own limit is lower (GitHub's macOS runners)
    }
    // SAFETY: as above.
    drop(unsafe { OwnedFd::from_raw_fd(hi) });
    let (out_r, out_w) = spawn::pipe(true).unwrap();
    assert!(out_r.as_raw_fd() >= spawn::OPEN_MAX && out_w.as_raw_fd() < spawn::OPEN_MAX, "{out_r:?} {out_w:?}");
    let n = null();
    let echo =
        |out: &OwnedFd| spawn::start("/bin/echo", &s(&["echo", "hi"]), &[], "", n.as_fd(), out.as_fd(), out.as_fd());
    let pid = echo(&out_w).unwrap();
    assert!(matches!(echo(&out_r), Err(Error::FdRange)));
    drop(out_w);
    assert_eq!(wait(pid).exit_status(), 0);
    let mut got = [0; 3];
    File::from(out_r).read_exact(&mut got).unwrap();
    assert_eq!(&got, b"hi\n");
}

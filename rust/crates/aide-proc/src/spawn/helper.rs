//! The spawn helper (Go's `helper_darwin.go`). The kernel copies the
//! parent's whole descriptor table on every spawn while holding its
//! descriptor lock, so spawning from a daemon that holds three pipes per
//! agent gets slower with every agent and stalls the daemon's other I/O
//! meanwhile. A helper is a small process with almost no descriptors that
//! spawns on the daemon's behalf: the child's stdio travels over a
//! socketpair (SCM_RIGHTS), and the helper, as the parent, reports each
//! child's exit.
//!
//! Frames in both directions are a 4-byte big-endian length and JSON. A
//! request carries its three descriptors on its header.

use std::collections::HashMap;
use std::io::{self, BufReader, Read, Write};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

use super::{Error, HELPER_GONE, UNKNOWN_STATUS, WaitStatus};
use crate::gosys::errno_text;

#[derive(Serialize, Deserialize, Default)]
struct Request {
    id: u64,
    path: String,
    #[serde(default)]
    argv: Option<Vec<String>>,
    #[serde(default)]
    env: Option<Vec<String>>,
    dir: String,
}

fn is_zero_u64(n: &u64) -> bool {
    *n == 0
}
fn is_zero_i32(n: &i32) -> bool {
    *n == 0
}
fn is_zero_u32(n: &u32) -> bool {
    *n == 0
}
fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Serialize, Deserialize, Default, Clone, Debug)]
struct Reply {
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    id: u64,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pid: i32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    err: String,
    #[serde(default, skip_serializing_if = "is_false")]
    exit: bool,
    /// The wait status.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    status: u32,
}

/// Both socket buffers' size (the macOS default is 8 KiB).
const SOCK_BUF: libc::c_int = 1 << 20;

fn frame<T: Serialize>(v: &T) -> Vec<u8> {
    let b = serde_json::to_vec(v).unwrap_or_default();
    let mut out = Vec::with_capacity(4 + b.len());
    out.extend_from_slice(&(b.len() as u32).to_be_bytes());
    out.extend_from_slice(&b);
    out
}

fn set_bufs(fd: RawFd) {
    for opt in [libc::SO_RCVBUF, libc::SO_SNDBUF] {
        // SAFETY: setsockopt on a socket this process owns, with an int.
        unsafe {
            libc::setsockopt(
                fd,
                libc::SOL_SOCKET,
                opt,
                (&SOCK_BUF as *const libc::c_int).cast(),
                std::mem::size_of::<libc::c_int>() as libc::socklen_t,
            )
        };
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
const SEND_FLAGS: libc::c_int = libc::MSG_NOSIGNAL;
#[cfg(not(any(target_os = "linux", target_os = "android")))]
const SEND_FLAGS: libc::c_int = 0;
#[cfg(any(target_os = "linux", target_os = "android"))]
const RECV_FLAGS: libc::c_int = libc::MSG_CMSG_CLOEXEC;
#[cfg(not(any(target_os = "linux", target_os = "android")))]
const RECV_FLAGS: libc::c_int = 0;

/// Reads into buf with recvmsg, taking the descriptors that came with it.
fn recv_with_fds(fd: RawFd, buf: &mut [u8]) -> io::Result<(usize, Vec<OwnedFd>)> {
    // Room for a few more than three, so that extra ones are closed, not
    // left behind as truncated control data.
    let mut cmsg = [0u64; 16];
    let mut iov = libc::iovec { iov_base: buf.as_mut_ptr().cast(), iov_len: buf.len() };
    // SAFETY: msghdr is plain data; the pointers set below outlive the
    // call, and the control messages are walked with the CMSG macros
    // within msg_controllen.
    unsafe {
        let mut msg: libc::msghdr = std::mem::zeroed();
        msg.msg_iov = &mut iov;
        msg.msg_iovlen = 1;
        msg.msg_control = cmsg.as_mut_ptr().cast();
        msg.msg_controllen = std::mem::size_of_val(&cmsg) as _;
        let n = loop {
            let n = libc::recvmsg(fd, &mut msg, RECV_FLAGS);
            if n < 0 && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            break n;
        };
        if n < 0 {
            return Err(io::Error::last_os_error());
        }
        let mut fds = Vec::new();
        let mut c = libc::CMSG_FIRSTHDR(&msg);
        while !c.is_null() {
            if (*c).cmsg_level == libc::SOL_SOCKET && (*c).cmsg_type == libc::SCM_RIGHTS {
                let data = libc::CMSG_DATA(c) as *const RawFd;
                let len = (*c).cmsg_len as usize - (data as usize - c as usize);
                for i in 0..len / std::mem::size_of::<RawFd>() {
                    let fd = std::ptr::read_unaligned(data.add(i));
                    if cfg!(not(any(target_os = "linux", target_os = "android"))) {
                        libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
                    }
                    fds.push(OwnedFd::from_raw_fd(fd));
                }
            }
            c = libc::CMSG_NXTHDR(&msg, c);
        }
        Ok((n as usize, fds))
    }
}

/// Writes buf with sendmsg, the descriptors riding on it; returns how much
/// of buf went.
fn send_with_fds(fd: RawFd, buf: &[u8], fds: &[RawFd]) -> io::Result<usize> {
    let mut cmsg = [0u64; 8];
    let mut iov = libc::iovec { iov_base: buf.as_ptr() as *mut _, iov_len: buf.len() };
    let data_len = std::mem::size_of_val(fds) as libc::c_uint;
    // SAFETY: as in recv_with_fds; the control buffer has room for three
    // descriptors' message (CMSG_SPACE(12) is well under 64 bytes).
    unsafe {
        let mut msg: libc::msghdr = std::mem::zeroed();
        msg.msg_iov = &mut iov;
        msg.msg_iovlen = 1;
        msg.msg_control = cmsg.as_mut_ptr().cast();
        msg.msg_controllen = libc::CMSG_SPACE(data_len) as _;
        let c = libc::CMSG_FIRSTHDR(&msg);
        (*c).cmsg_level = libc::SOL_SOCKET;
        (*c).cmsg_type = libc::SCM_RIGHTS;
        (*c).cmsg_len = libc::CMSG_LEN(data_len) as _;
        std::ptr::copy_nonoverlapping(fds.as_ptr(), libc::CMSG_DATA(c) as *mut RawFd, fds.len());
        loop {
            let n = libc::sendmsg(fd, &msg, SEND_FLAGS);
            if n < 0 {
                let e = io::Error::last_os_error();
                if e.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(e);
            }
            return Ok(n as usize);
        }
    }
}

/// Go's error text for what a write or read said.
fn io_text(e: &io::Error) -> String {
    match e.raw_os_error() {
        Some(n) => errno_text(n),
        None => e.to_string(),
    }
}

/// Runs the helper on conn (fd 3 of the helper process) until the daemon
/// closes it. Requests are handled one at a time, so a reply always
/// precedes the next spawn and a reused pid cannot be confused with an
/// earlier child.
pub fn serve(conn: OwnedFd) -> io::Result<()> {
    // The daemon decides when children stop; a Ctrl-C to the process
    // group must not take the helper (and with it exit reporting) first.
    for sig in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        // SAFETY: setting a signal's disposition to SIG_IGN.
        unsafe { libc::signal(sig, libc::SIG_IGN) };
    }
    set_bufs(conn.as_raw_fd());
    let c = UnixStream::from(conn);
    let w = Arc::new(Mutex::new(c.try_clone()?));
    let send = {
        let w = w.clone();
        move |r: &Reply| -> io::Result<()> {
            let mut c = w.lock().unwrap_or_else(|p| p.into_inner());
            c.write_all(&frame(r))
        }
    };
    let (kids, live) = mpsc::channel::<()>();
    {
        // Reaps children: one token per live child.
        let send = send.clone();
        std::thread::spawn(move || {
            for () in live {
                loop {
                    let mut ws: libc::c_int = 0;
                    // SAFETY: wait4 with a valid status pointer and no rusage.
                    let pid = unsafe { libc::wait4(-1, &mut ws, 0, std::ptr::null_mut()) };
                    if pid < 0 && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    if pid > 0 {
                        let _ = send(&Reply { exit: true, pid, status: ws as u32, ..Default::default() });
                    }
                    break;
                }
            }
        });
    }
    let fd = c.as_raw_fd();
    let mut c = c;
    let mut hdr = [0u8; 4];
    loop {
        let (n, mut fds) = match recv_with_fds(fd, &mut hdr) {
            Ok((n, fds)) if n > 0 => (n, fds),
            _ => return Ok(()), // the daemon is gone
        };
        if n < 4 && c.read_exact(&mut hdr[n..]).is_err() {
            return Ok(());
        }
        let mut body = vec![0u8; u32::from_be_bytes(hdr) as usize];
        if c.read_exact(&mut body).is_err() {
            return Ok(());
        }
        let mut r = Reply::default();
        match serde_json::from_slice::<Request>(&body) {
            Err(e) => r.err = format!("bad request: {e}"),
            Ok(req) if fds.len() != 3 => {
                r.id = req.id;
                r.err = format!("want 3 descriptors, got {}", fds.len());
            }
            Ok(req) => {
                r.id = req.id;
                let res = super::start(
                    &req.path,
                    &req.argv.unwrap_or_default(),
                    &req.env.unwrap_or_default(),
                    &req.dir,
                    fds[0].as_fd(),
                    fds[1].as_fd(),
                    fds[2].as_fd(),
                );
                match res {
                    Ok(pid) => r.pid = pid,
                    Err(e) => r.err = e.to_string(),
                }
            }
        }
        fds.clear();
        if send(&r).is_err() {
            return Ok(());
        }
        if r.pid != 0 {
            let _ = kids.send(());
        }
    }
}

/// Receives a child's wait status once it exits ([`UNKNOWN_STATUS`] when
/// its helper died first and the status was lost).
pub type Exited = oneshot::Receiver<WaitStatus>;

struct Spawned {
    reply: Reply,
    exited: Option<Exited>,
}

#[derive(Default)]
struct State {
    next_id: u64,
    /// None once the helper is gone.
    pending: Option<HashMap<u64, mpsc::Sender<Spawned>>>,
    waiters: Option<HashMap<i32, oneshot::Sender<WaitStatus>>>,
    /// Exits that arrived before their reply.
    early: HashMap<i32, WaitStatus>,
}

struct Shared {
    mu: Mutex<State>,
    dead: Mutex<bool>,
    dead_cv: Condvar,
}

/// The daemon's side of a running helper process.
pub struct Helper {
    c: Mutex<UnixStream>,
    pid: i32,
    shared: Arc<Shared>,
}

impl Helper {
    /// Starts exe with args as a helper (the command must call [`serve`]
    /// on fd 3).
    pub fn start_helper(exe: &str, args: &[&str]) -> io::Result<Helper> {
        let mut fds = [0 as RawFd; 2];
        // SAFETY: fds has room for the pair.
        if unsafe { libc::socketpair(libc::AF_UNIX, libc::SOCK_STREAM, 0, fds.as_mut_ptr()) } != 0 {
            let e = io::Error::last_os_error();
            let n = e.raw_os_error().unwrap_or(0);
            return Err(io::Error::new(e.kind(), format!("socketpair: {}", errno_text(n))));
        }
        for fd in fds {
            // SAFETY: fcntl on a descriptor just made.
            unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
        }
        // SAFETY: both were just made, and are owned once each.
        let (ours, theirs) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
        let tfd = theirs.as_raw_fd();
        let mut cmd = Command::new(exe);
        cmd.args(args).stdin(Stdio::null()).stdout(io::stderr()).stderr(Stdio::inherit());
        // SAFETY: the closure only calls dup2 and fcntl, which are
        // async-signal-safe.
        unsafe {
            cmd.pre_exec(move || {
                if tfd == 3 {
                    let fl = libc::fcntl(3, libc::F_GETFD);
                    libc::fcntl(3, libc::F_SETFD, fl & !libc::FD_CLOEXEC);
                } else if libc::dup2(tfd, 3) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = cmd.spawn();
        drop(theirs);
        let mut child = child?;
        set_bufs(ours.as_raw_fd());
        let c = UnixStream::from(ours);
        let reader = match c.try_clone() {
            Ok(r) => r,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e);
            }
        };
        let shared = Arc::new(Shared {
            mu: Mutex::new(State {
                pending: Some(HashMap::new()),
                waiters: Some(HashMap::new()),
                ..Default::default()
            }),
            dead: Mutex::new(false),
            dead_cv: Condvar::new(),
        });
        let pid = child.id() as i32;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        let sh = shared.clone();
        std::thread::spawn(move || read(reader, sh));
        Ok(Helper { c: Mutex::new(c), pid, shared })
    }

    /// The helper's process id.
    pub fn pid(&self) -> i32 {
        self.pid
    }

    /// Whether the helper has exited.
    pub fn is_dead(&self) -> bool {
        *self.shared.dead.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Waits until the helper has exited, for at most d; whether it has.
    pub fn wait_dead(&self, d: Duration) -> bool {
        let g = self.shared.dead.lock().unwrap_or_else(|p| p.into_inner());
        let (g, _) = self.shared.dead_cv.wait_timeout_while(g, d, |dead| !*dead).unwrap_or_else(|p| p.into_inner());
        *g
    }

    /// Ends the connection, which ends the helper, and waits for it to go.
    pub fn close(&self) {
        let c = self.c.lock().unwrap_or_else(|p| p.into_inner());
        let _ = c.shutdown(std::net::Shutdown::Both);
        drop(c);
        let g = self.shared.dead.lock().unwrap_or_else(|p| p.into_inner());
        let _g = self.shared.dead_cv.wait_while(g, |dead| !*dead).unwrap_or_else(|p| p.into_inner());
    }

    /// Spawns as [`super::start`] does, through the helper: the child's
    /// pid, and what receives its wait status once it exits.
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        &self,
        path: &str,
        argv: &[String],
        env: &[String],
        dir: &str,
        stdin: BorrowedFd<'_>,
        stdout: BorrowedFd<'_>,
        stderr: BorrowedFd<'_>,
    ) -> Result<(i32, Exited), Error> {
        let fds = [stdin.as_raw_fd(), stdout.as_raw_fd(), stderr.as_raw_fd()];
        // SCM_RIGHTS works, but keep one rule for both paths.
        if cfg!(target_os = "macos") && fds.iter().any(|&fd| fd >= super::OPEN_MAX) {
            return Err(Error::FdRange);
        }
        let (tx, rx) = mpsc::channel();
        let id = {
            let mut st = self.shared.mu.lock().unwrap_or_else(|p| p.into_inner());
            st.next_id += 1;
            let id = st.next_id;
            match st.pending.as_mut() {
                None => return Err(Error::HelperGone(None)),
                Some(p) => p.insert(id, tx),
            };
            id
        };
        let b = frame(&Request {
            id,
            path: path.into(),
            argv: Some(argv.to_vec()),
            env: Some(env.to_vec()),
            dir: dir.into(),
        });
        // The descriptors ride on the 4-byte header alone: a sendmsg
        // carrying control data must fit the socket buffer whole (EMSGSIZE
        // otherwise), and the body (the environment) can be larger than
        // that.
        let res = {
            let mut c = self.c.lock().unwrap_or_else(|p| p.into_inner());
            let res = send_with_fds(c.as_raw_fd(), &b[..4], &fds)
                .and_then(|n| if n < 4 { c.write_all(&b[n..4]) } else { Ok(()) })
                .and_then(|()| c.write_all(&b[4..]));
            if res.is_err() {
                // A partial write would desynchronize framing for future
                // requests.
                let _ = c.shutdown(std::net::Shutdown::Both);
            }
            res
        };
        if let Err(e) = res {
            let mut st = self.shared.mu.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(p) = st.pending.as_mut() {
                p.remove(&id);
            }
            // The helper died before read saw it go, or the connection is
            // closed now: either way it is gone, and the spawn goes
            // in-process (工单 #239 P-L05).
            return Err(Error::HelperGone(Some(io_text(&e))));
        }
        // read answers every pending request, also when the helper dies.
        let Ok(r) = rx.recv() else { return Err(Error::HelperGone(None)) };
        if r.reply.err == HELPER_GONE {
            return Err(Error::HelperGone(None));
        }
        if !r.reply.err.is_empty() {
            // As Go words it: the helper's error, which names posix_spawn
            // and the path already, in a PathError of its own.
            return Err(Error::Io(io::Error::other(format!("posix_spawn {path}: {}", r.reply.err))));
        }
        match r.exited {
            Some(exited) => Ok((r.reply.pid, exited)),
            None => Err(Error::HelperGone(None)),
        }
    }

    /// A Helper on a connection whose reader has not started (a test's).
    #[cfg(test)]
    fn on(c: UnixStream) -> Helper {
        let shared = Arc::new(Shared {
            mu: Mutex::new(State {
                pending: Some(HashMap::new()),
                waiters: Some(HashMap::new()),
                ..Default::default()
            }),
            dead: Mutex::new(false),
            dead_cv: Condvar::new(),
        });
        Helper { c: Mutex::new(c), pid: 0, shared }
    }
}

fn read(c: UnixStream, sh: Arc<Shared>) {
    let mut br = BufReader::with_capacity(64 << 10, c);
    let mut hdr = [0u8; 4];
    loop {
        if br.read_exact(&mut hdr).is_err() {
            break;
        }
        let mut body = vec![0u8; u32::from_be_bytes(hdr) as usize];
        if br.read_exact(&mut body).is_err() {
            break;
        }
        let Ok(r) = serde_json::from_slice::<Reply>(&body) else { continue };
        let mut st = sh.mu.lock().unwrap_or_else(|p| p.into_inner());
        let st = &mut *st;
        if r.exit {
            let ws = WaitStatus(r.status);
            match st.waiters.as_mut().and_then(|w| w.remove(&r.pid)) {
                Some(w) => {
                    let _ = w.send(ws);
                }
                None => {
                    st.early.insert(r.pid, ws);
                }
            }
        } else if let Some(ch) = st.pending.as_mut().and_then(|p| p.remove(&r.id)) {
            let mut sp = Spawned { reply: r, exited: None };
            if sp.reply.pid != 0 {
                // Register the waiter here, in stream order, before the
                // caller can see the pid.
                let (tx, rx) = oneshot::channel();
                match st.early.remove(&sp.reply.pid) {
                    Some(ws) => {
                        let _ = tx.send(ws);
                    }
                    None => {
                        if let Some(w) = st.waiters.as_mut() {
                            w.insert(sp.reply.pid, tx);
                        }
                    }
                }
                sp.exited = Some(rx);
            }
            let _ = ch.send(sp);
        }
    }
    // The helper is gone: fail pending spawns, and watch the children it
    // left behind until they exit (their status is lost).
    let mut st = sh.mu.lock().unwrap_or_else(|p| p.into_inner());
    *sh.dead.lock().unwrap_or_else(|p| p.into_inner()) = true;
    sh.dead_cv.notify_all();
    for (id, ch) in st.pending.take().unwrap_or_default() {
        let _ = ch.send(Spawned { reply: Reply { id, err: HELPER_GONE.into(), ..Default::default() }, exited: None });
    }
    for (pid, w) in st.waiters.take().unwrap_or_default() {
        std::thread::spawn(move || watch_gone(pid, w));
    }
}

fn watch_gone(pid: i32, w: oneshot::Sender<WaitStatus>) {
    // SAFETY: kill with signal 0 only checks that pid exists.
    while unsafe { libc::kill(pid, 0) } == 0 {
        std::thread::sleep(Duration::from_millis(500));
    }
    let _ = w.send(UNKNOWN_STATUS);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A spawn on a helper that died before its reader saw it go fails the
    /// request's write: it is HelperGone, so that the caller spawns
    /// in-process, not a failed start (工单 #239 P-L05).
    #[test]
    fn p_l05_write_to_dead_helper_is_helper_gone() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        drop(theirs); // the helper's end: it died
        // No reader: it has not seen the helper go yet.
        let h = Helper::on(ours);
        let null = std::fs::File::open("/dev/null").unwrap();
        let n = null.as_fd();
        match h.start("/usr/bin/true", &["true".into()], &[], "", n, n, n) {
            Err(e @ Error::HelperGone(Some(_))) => {
                assert!(e.to_string().starts_with("spawn helper: spawn helper exited: "), "{e}");
            }
            Err(e) => panic!("Start on a dead helper: {e}, want HelperGone"),
            Ok(_) => panic!("Start on a dead helper worked"),
        }
    }

    /// Frames are Go's: a big-endian length, and JSON without the fields
    /// that are zero.
    #[test]
    fn frames_are_gos() {
        let f = frame(&Reply { exit: true, pid: 7, status: 256, ..Default::default() });
        assert_eq!(&f[..4], &(f.len() as u32 - 4).to_be_bytes());
        assert_eq!(&f[4..], br#"{"pid":7,"exit":true,"status":256}"#);
        let f = frame(&Reply { id: 1, err: "x".into(), ..Default::default() });
        assert_eq!(&f[4..], br#"{"id":1,"err":"x"}"#);
        let r: Request =
            serde_json::from_slice(br#"{"id":2,"path":"/bin/sh","argv":null,"env":null,"dir":""}"#).unwrap();
        assert_eq!((r.id, r.argv, r.env), (2, None, None));
    }
}

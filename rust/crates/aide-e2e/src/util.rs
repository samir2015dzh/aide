//! Small things many tests need.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::process::Command;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub use aide_base::paths::join;
use serde_json::Value;

use crate::testing::{OrFatal, T};

pub const fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

pub const fn millis(n: u64) -> Duration {
    Duration::from_millis(n)
}

pub const MINUTE: Duration = secs(60);

/// An environment variable that says something.
pub fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

/// Waits until ok; the test's end when it takes longer than a time.
#[track_caller]
pub fn eventually(t: &T, within: Duration, what: &str, mut ok: impl FnMut() -> bool) {
    let end = Instant::now() + within;
    while !ok() {
        if Instant::now() > end {
            t.fatal(format_args!("timed out waiting for {what}"));
        }
        std::thread::sleep(millis(200));
    }
}

/// `eventually` at one try a second: MCP tools are rate limited.
#[track_caller]
pub fn slowly(t: &T, within: Duration, what: &str, mut ok: impl FnMut() -> bool) {
    let mut last = None;
    eventually(t, within, what, || {
        if last.is_some_and(|l: Instant| l.elapsed() < secs(1)) {
            return false;
        }
        last = Some(Instant::now());
        ok()
    });
}

/// A JSON string, "" where there is none.
pub fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}

/// A JSON list's entries, none where there is no list.
pub fn list(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

/// A PNG of size × size pixels, each as pixel(x, y) says (RGBA).
pub fn png(size: u32, pixel: impl Fn(u8, u8) -> [u8; 4]) -> Vec<u8> {
    let pixels: Vec<u8> = (0..size * size).flat_map(|i| pixel((i % size) as u8, (i / size) as u8)).collect();
    let mut out = Vec::new();
    let mut e = png::Encoder::new(&mut out, size, size);
    e.set_color(png::ColorType::Rgba);
    e.write_header().and_then(|mut w| w.write_image_data(&pixels)).expect("a picture");
    out
}

/// How long ok took to come true, looking every 10 ms; none when it did not
/// within a time.
pub fn took(within: Duration, mut ok: impl FnMut() -> bool) -> Option<Duration> {
    let began = Instant::now();
    while began.elapsed() < within {
        if ok() {
            return Some(began.elapsed());
        }
        std::thread::sleep(millis(10));
    }
    None
}

/// How long f takes.
pub fn timed(f: impl FnOnce()) -> Duration {
    let began = Instant::now();
    f();
    began.elapsed()
}

/// How long f takes at best, of three times.
pub fn best_of_3(mut f: impl FnMut()) -> Duration {
    (0..3).map(|_| timed(&mut f)).min().unwrap()
}

/// Texts as a list of their own, for the calls that take &[String].
pub fn strings<S: AsRef<str>>(list: &[S]) -> Vec<String> {
    list.iter().map(|s| s.as_ref().to_string()).collect()
}

/// One list after the other.
pub fn concat<A: AsRef<str>, B: AsRef<str>>(a: &[A], b: &[B]) -> Vec<String> {
    strings(a).into_iter().chain(strings(b)).collect()
}

/// A port of this computer nothing listens on just now.
#[track_caller]
pub fn free_port(t: &T) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").or_fatal(t, "a free port");
    l.local_addr().or_fatal(t, "a free port").port()
}

#[track_caller]
pub fn write(t: &T, path: &str, text: impl AsRef<[u8]>) {
    if let Some(dir) = std::path::Path::new(path).parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    std::fs::write(path, text).or_fatal(t, path);
}

#[track_caller]
pub fn read(t: &T, path: &str) -> String {
    std::fs::read_to_string(path).or_fatal(t, path)
}

pub fn exists(path: &str) -> bool {
    std::path::Path::new(path).exists()
}

/// Whether a and b name the same folder.
pub fn same(a: &str, b: &str) -> bool {
    let real = |p| aide_base::paths::real(p).ok();
    real(a).is_some() && real(a) == real(b)
}

/// Writes a script at path that can be run. Another process writes it: a
/// program this one still held open as it started another can't be run
/// ("text file busy").
#[track_caller]
pub fn write_script(t: &T, path: &str, text: &str) {
    let mut sh = Command::new("sh");
    sh.args(["-c", r#"cat > "$1" && chmod 755 "$1""#, "sh", path]).stdin(std::process::Stdio::piped());
    let mut sh = sh.spawn().or_fatal(t, path);
    sh.stdin.take().unwrap().write_all(text.as_bytes()).or_fatal(t, path);
    if !sh.wait().is_ok_and(|s| s.success()) {
        t.fatal(format_args!("{path}: not written"));
    }
}

/// A git repository on main, files committed in it.
#[track_caller]
pub fn git_repo(t: &T, files: &[(&str, &str)]) -> String {
    let dir = aide_base::paths::real(t.temp_dir()).or_fatal(t, "the repository's folder");
    let dir = dir.into_os_string().into_string().expect("a folder's name");
    git_repo_at(t, &dir, files);
    dir
}

/// Makes dir a git repository on main with files committed.
#[track_caller]
pub fn git_repo_at(t: &T, dir: &str, files: &[(&str, &str)]) {
    std::fs::create_dir_all(dir).or_fatal(t, dir);
    for (name, text) in files {
        write(t, &join(&[dir, name]), text);
    }
    git(t, dir, &["init", "-q", "-b", "main"]);
    git(t, dir, &["add", "-A"]);
    git(t, dir, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "init"]);
}

/// What git with args says in dir, trimmed; the test's end when it fails.
#[track_caller]
pub fn git(t: &T, dir: &str, args: &[&str]) -> String {
    let out = Command::new("git").args(["-C", dir]).args(args).output().or_fatal(t, "git");
    let said = [out.stdout.as_slice(), &out.stderr].concat();
    let said = String::from_utf8_lossy(&said).trim().to_string();
    if !out.status.success() {
        t.fatal(format_args!("git {args:?}: {}\n{said}", out.status));
    }
    said
}

/// The sum of the metrics whose names begin with prefix, of the program
/// that serves /metrics on addr.
#[track_caller]
pub fn metric(t: &T, addr: &str, prefix: &str) -> i64 {
    let (_, body) = http_get(addr, "/metrics").or_fatal(t, "/metrics");
    let lines = body.lines().filter_map(|l| l.split_once(' ')).filter(|(name, _)| name.starts_with(prefix));
    lines.map(|(_, v)| v.parse::<i64>().unwrap_or(0)).sum()
}

/// GET path of the plain HTTP server on addr ("host:port"): its status and
/// its body.
pub fn http_get(addr: &str, path: &str) -> std::io::Result<(u16, String)> {
    let mut c = TcpStream::connect(addr)?;
    c.set_read_timeout(Some(secs(30)))?;
    write!(c, "GET {path} HTTP/1.0\r\nHost: {addr}\r\nConnection: close\r\n\r\n")?;
    let mut r = BufReader::new(c);
    let mut line = String::new();
    r.read_line(&mut line)?;
    let status = line.split(' ').nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
    while r.read_line(&mut line)? > 2 {
        line.clear();
    }
    let mut body = Vec::new();
    r.read_to_end(&mut body)?;
    Ok((status, String::from_utf8_lossy(&body).into_owned()))
}

/// A proxy to target ("host:port") that has everything take one_way, there
/// and back; its own address.
#[track_caller]
pub fn delay_proxy(t: &T, target: &str, one_way: Duration) -> String {
    let l = TcpListener::bind("127.0.0.1:0").or_fatal(t, "a proxy");
    let addr = l.local_addr().or_fatal(t, "a proxy").to_string();
    let target = target.to_string();
    std::thread::spawn(move || {
        for c in l.incoming().map_while(Result::ok) {
            let Ok(r) = TcpStream::connect(&target) else { continue };
            for s in [&c, &r] {
                let _ = s.set_nodelay(true);
            }
            if let (Ok(c2), Ok(r2)) = (c.try_clone(), r.try_clone()) {
                pump(c, r, one_way);
                pump(r2, c2, one_way);
            }
        }
    });
    addr
}

fn pump(mut from: TcpStream, mut to: TcpStream, one_way: Duration) {
    let (tx, rx) = channel::<(Instant, Vec<u8>)>();
    std::thread::spawn(move || {
        let mut b = [0; 32 << 10];
        while let Ok(n @ 1..) = from.read(&mut b) {
            if tx.send((Instant::now() + one_way, b[..n].to_vec())).is_err() {
                break;
            }
        }
        let _ = from.shutdown(Shutdown::Read);
    });
    std::thread::spawn(move || {
        for (at, b) in rx {
            std::thread::sleep(at.saturating_duration_since(Instant::now()));
            if to.write_all(&b).is_err() {
                break;
            }
        }
        let _ = to.shutdown(Shutdown::Both);
    });
}

/// stderr without the line saying messages wait in the agent's inbox
/// (docs/agent-messages.md): a hint, not a warning.
pub fn without_inbox_note(stderr: &str) -> String {
    let lines = stderr.split('\n').filter(|l| !l.contains("wait in your inbox: aide message list"));
    lines.collect::<Vec<_>>().join("\n")
}

/// Now, in milliseconds since 1970.
pub fn now_millis() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// A message's time.
pub fn time_of(at: &buffa_types::google::protobuf::Timestamp) -> SystemTime {
    let secs = UNIX_EPOCH + Duration::from_secs(at.seconds.try_into().unwrap_or(0));
    secs + Duration::from_nanos(at.nanos.try_into().unwrap_or(0))
}

/// How long before `at` a message's time was; none before it.
pub fn since(at: SystemTime, then: &buffa_types::google::protobuf::Timestamp) -> Duration {
    at.duration_since(time_of(then)).unwrap_or_default()
}

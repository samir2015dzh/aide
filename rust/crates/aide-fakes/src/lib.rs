//! What the stand-in agents share: their output, the signal that cancels a
//! turn, Go's reading of durations and lines (the tests' scripts were
//! written for the Go stand-ins), and an MCP client (fakeacp's).

use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;

pub mod golden;
pub mod mcp;
pub mod script;

/// The path of one of this crate's programs, for another crate's tests:
/// cargo builds them all, once a run of the test program.
pub fn program(name: &str) -> String {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    let dir = DIR.get_or_init(|| {
        let mut c = std::process::Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
        c.current_dir(env!("CARGO_MANIFEST_DIR")).args(["build", "--locked", "--bins", "--message-format=json"]);
        let out = c.stderr(std::process::Stdio::inherit()).output().expect("run cargo");
        assert!(out.status.success(), "cargo build of the scripted agents: {}", out.status);
        let made = String::from_utf8_lossy(&out.stdout);
        let made = made.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok());
        let exe = made.filter_map(|m| m["executable"].as_str().map(PathBuf::from)).next().expect("a program built");
        exe.parent().expect("its folder").to_path_buf()
    });
    dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX)).to_string_lossy().into_owned()
}

/// The environment variable `k`, "" when it is not set.
pub fn env(k: &str) -> String {
    std::env::var_os(k).map(|v| v.to_string_lossy().into_owned()).unwrap_or_default()
}

/// The switch `k` is on ("1").
pub fn on(k: &str) -> bool {
    env(k) == "1"
}

/// The first of `v` that is not "".
pub fn or(v: &[&str]) -> String {
    v.iter().find(|s| !s.is_empty()).unwrap_or(&"").to_string()
}

pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A panic in any thread ends the program with status 2, as Go's does.
pub fn panics_end_it() {
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |p| {
        hook(p);
        std::process::exit(2);
    }));
}

/// Writes one line on standard output, whole. None is a message Go could
/// not encode (a script's raw JSON that is none): an empty line.
pub fn send(v: Option<&Value>) {
    static OUT: Mutex<()> = Mutex::new(());
    let mut b = v.map(|v| v.to_string().into_bytes()).unwrap_or_default();
    b.push(b'\n');
    let _one = lock(&OUT);
    let mut out = std::io::stdout();
    if out.write_all(&b).and_then(|()| out.flush()).is_err() && cfg!(unix) {
        std::process::exit(1); // nobody reads it any more (SIGPIPE ends Go's)
    }
}

/// Calls `f` with each line of standard input, without its end, up to its
/// end or a line over `max` bytes, as bufio.Scanner reads them.
pub fn lines(max: usize, mut f: impl FnMut(&[u8])) {
    let mut r = std::io::BufReader::with_capacity(1 << 20, std::io::stdin());
    let mut b = Vec::new();
    loop {
        b.clear();
        match r.read_until(b'\n', &mut b) {
            Ok(0) | Err(_) => return,
            Ok(_) if b.len() > max => return,
            Ok(_) => {}
        }
        if b.last() == Some(&b'\n') {
            b.pop();
        }
        if b.last() == Some(&b'\r') {
            b.pop();
        }
        f(&b);
    }
}

/// `b` as Go's encoding/json writes a string of it: U+FFFD for each byte
/// that is not UTF-8.
pub fn text(b: &[u8]) -> String {
    let mut s = String::with_capacity(b.len());
    for c in b.utf8_chunks() {
        s.push_str(c.valid());
        s.extend(c.invalid().iter().map(|_| '\u{fffd}'));
    }
    s
}

/// Appends `line` and a newline to the file at `path`, made with `mode`; an
/// error is passed over.
pub fn append(path: impl AsRef<std::path::Path>, line: &[u8], mode: u32) {
    let mut o = std::fs::OpenOptions::new();
    o.append(true).create(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, mode);
    #[cfg(not(unix))]
    let _ = mode;
    if let Ok(mut f) = o.open(path) {
        let _ = f.write_all(&[line, b"\n"].concat());
    }
}

/// `strings.Cut` at the first space: what is before it and after it.
pub fn cut(s: &str) -> (&str, &str) {
    s.split_once(' ').unwrap_or((s, ""))
}

/// Unix time in nanoseconds.
pub fn nanos() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos() as i64
}

/// `time.ParseDuration`: a signed run of decimal numbers with units
/// ("300ms", "-1.5h", "2h45m"), in nanoseconds; none when it is not one.
pub fn duration(s: &str) -> Option<i64> {
    let (neg, mut s) = match s.as_bytes().first()? {
        b'-' => (true, &s[1..]),
        b'+' => (false, &s[1..]),
        _ => (false, s),
    };
    if s == "0" {
        return Some(0);
    }
    if s.is_empty() {
        return None;
    }
    let mut total: u64 = 0;
    while !s.is_empty() {
        let digits = |s: &str| s.bytes().take_while(u8::is_ascii_digit).count();
        let n = digits(s);
        let whole: u64 = if n == 0 { 0 } else { s[..n].parse().ok()? };
        s = &s[n..];
        let mut frac = 0;
        if let Some(rest) = s.strip_prefix('.') {
            frac = digits(rest);
            if n == 0 && frac == 0 {
                return None;
            }
            s = rest;
        } else if n == 0 {
            return None;
        }
        let part = &s[..frac];
        s = &s[frac..];
        let end = s.find(|c: char| c == '.' || c.is_ascii_digit()).unwrap_or(s.len());
        let unit: u64 = match &s[..end] {
            "ns" => 1,
            "us" | "µs" | "μs" => 1_000,
            "ms" => 1_000_000,
            "s" => 1_000_000_000,
            "m" => 60_000_000_000,
            "h" => 3_600_000_000_000,
            _ => return None,
        };
        s = &s[end..];
        let mut v = whole.checked_mul(unit)?;
        if !part.is_empty() {
            v = v.checked_add((format!("0.{part}").parse::<f64>().ok()? * unit as f64) as u64)?;
        }
        total = total.checked_add(v)?;
        if total > 1 << 63 {
            return None;
        }
    }
    if neg { Some((total as i64).wrapping_neg()) } else { i64::try_from(total).ok() }
}

/// A Go duration to sleep: nothing when it is negative or was none.
pub fn pause(ns: Option<i64>) -> Duration {
    Duration::from_nanos(ns.unwrap_or(0).max(0) as u64)
}

/// `t` (Unix nanoseconds) as RFC 3339 in UTC, to the second.
pub fn rfc3339(t: i64) -> String {
    let secs = t.div_euclid(1_000_000_000);
    let (days, s) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Days to a civil date (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", s / 3_600, s / 60 % 60, s % 60)
}

/// A cancel that waits to be taken: a Go channel holding one.
#[derive(Default)]
pub struct Signal {
    set: Mutex<bool>,
    changed: Condvar,
}

impl Signal {
    pub const fn new() -> Signal {
        Signal { set: Mutex::new(false), changed: Condvar::new() }
    }

    pub fn put(&self) {
        *lock(&self.set) = true;
        self.changed.notify_all();
    }

    /// Takes the cancel that waits, if one does.
    pub fn take(&self) -> bool {
        std::mem::take(&mut *lock(&self.set))
    }

    /// Waits for a cancel up to `d`: whether one came. It stays (as a closed
    /// channel is read again and again) until it is taken.
    pub fn wait(&self, d: Duration) -> bool {
        let end = Instant::now() + d;
        let mut set = lock(&self.set);
        while !*set {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            set = self.changed.wait_timeout(set, left).unwrap_or_else(PoisonError::into_inner).0;
        }
        true
    }

    /// Waits for a cancel up to `d` and takes it: whether one came.
    pub fn wait_take(&self, d: Duration) -> bool {
        self.wait(d) && self.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_as_go_reads_them() {
        let ms = 1_000_000;
        for (s, want) in [
            ("300ms", Some(300 * ms)),
            ("1.5s", Some(1500 * ms)),
            ("1m30s", Some(90_000 * ms)),
            ("2h45m0.5s", Some(9_900_500 * ms)),
            ("-10s", Some(-10_000 * ms)),
            ("+.5s", Some(500 * ms)),
            ("1.s", Some(1000 * ms)),
            ("0", Some(0)),
            ("3µs", Some(3000)),
            ("", None),
            ("-", None),
            ("5", None),
            (".s", None),
            ("1d", None),
            ("1s ", None),
            ("9999999999h", None),
        ] {
            assert_eq!(duration(s), want, "{s:?}");
        }
        assert_eq!(pause(Some(-5)), Duration::ZERO);
        assert_eq!(pause(None), Duration::ZERO);
    }

    #[test]
    fn times() {
        for (t, want) in [
            (0, "1970-01-01T00:00:00Z"),
            (951_782_400, "2000-02-29T00:00:00Z"),
            (1_798_675_199, "2026-12-30T23:59:59Z"),
            (-1, "1969-12-31T23:59:59Z"),
        ] {
            assert_eq!(rfc3339(t * 1_000_000_000), want);
        }
    }

    #[test]
    fn bytes_that_are_no_text() {
        assert_eq!(text(b"a\xff\xe4\xbdb\xe4\xbd\xa0"), "a\u{fffd}\u{fffd}\u{fffd}b你");
    }

    #[test]
    fn a_cancel_waits_to_be_taken() {
        let s = Signal::new();
        assert!(!s.take() && !s.wait_take(Duration::from_millis(5)));
        s.put();
        s.put();
        assert!(s.wait(Duration::ZERO) && s.wait_take(Duration::ZERO) && !s.take());
    }
}

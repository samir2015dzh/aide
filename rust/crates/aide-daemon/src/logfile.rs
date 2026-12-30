//! aided's log (logger, openLogFile and logFile): lines as slog's
//! text handler writes them, on stderr and in `<data>/logs/aided.log`,
//! which is moved aside to aided.log.1 once it grows past 20 MiB, at the
//! start and while aided runs.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// `maxLogSize`: how big aided.log grows before it is moved aside.
pub static MAX_LOG_SIZE: AtomicU64 = AtomicU64::new(20 << 20);

/// `logFile`: aided.log as the log writes to it, with stdout and stderr when
/// they are the file (std).
struct LogFile {
    path: PathBuf,
    f: File,
    size: u64,
    std: Vec<i32>,
}

impl LogFile {
    fn write(&mut self, p: &[u8]) {
        if self.size > MAX_LOG_SIZE.load(Ordering::Relaxed) {
            self.rotate();
        }
        if self.f.write_all(p).is_ok() {
            self.size += p.len() as u64;
        }
    }

    /// Moves the file aside and goes on in a new one. A file that can't be
    /// moved goes on as it is.
    fn rotate(&mut self) {
        self.size = 0; // tried: not again at every line
        if std::fs::rename(&self.path, aside(&self.path)).is_err() {
            if !cfg!(windows) {
                return;
            }
            // Windows moves no file open: it is closed first there.
            let _ = std::fs::rename(&self.path, aside(&self.path));
            match open_append(&self.path) {
                Ok(f) => self.f = f,
                Err(_) => {
                    if let Ok(f) = OpenOptions::new().write(true).open(null_device()) {
                        self.f = f;
                    }
                }
            }
            return;
        }
        let Ok(f) = open_append(&self.path) else { return };
        if !self.std.is_empty() && redirect(&f, &self.std).is_err() {
            self.std.clear();
        }
        self.f = f;
    }
}

fn null_device() -> &'static str {
    if cfg!(windows) { "NUL" } else { "/dev/null" }
}

fn aside(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(".1");
    PathBuf::from(s)
}

fn open_append(path: &Path) -> std::io::Result<File> {
    let mut o = OpenOptions::new();
    o.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(path)
}

/// Where log lines go: stderr, the file, or both.
#[derive(Default)]
struct Out {
    file: Option<LogFile>,
    stderr: bool,
}

static OUT: Mutex<Option<Out>> = Mutex::new(None);

fn write(line: &str) {
    let mut g = OUT.lock().unwrap();
    let out = g.get_or_insert_with(|| Out { file: None, stderr: true });
    if out.stderr {
        let _ = std::io::stderr().write_all(line.as_bytes());
    }
    if let Some(f) = &mut out.file {
        f.write(line.as_bytes());
    }
}

/// `openLogFile`: sends the log to `<data>/logs/aided.log` as well
/// (launchd and SMAppService give the daemon no terminal).
pub fn open_log_file(data_dir: &Path) {
    let dir = data_dir.join("logs");
    let _ = aide_base::gofile::mkdir_all(&dir, 0o700);
    let path = dir.join("aided.log");
    // launchd's job has stdout and stderr in this file already: a line goes
    // to it once, not twice, and once it is rotated they move to the new
    // file rather than grow the one moved aside (工单 #239 I-06).
    let mut std = Vec::new();
    if let Ok(st) = std::fs::metadata(&path) {
        for fd in [2, 1] {
            if same_file(&path, fd) {
                std.push(fd);
            }
        }
        if st.len() > MAX_LOG_SIZE.load(Ordering::Relaxed) {
            let _ = std::fs::rename(&path, aside(&path));
        }
    }
    let Ok(f) = open_append(&path) else { return };
    let size = f.metadata().map(|m| m.len()).unwrap_or(0);
    let mut l = LogFile { path, f, size, std: Vec::new() };
    let mut out = Out { file: None, stderr: true };
    if std.contains(&2) {
        let f = l.f.try_clone();
        if let Ok(f) = f
            && redirect(&f, &std).is_ok()
        {
            l.std = std;
            out.stderr = false;
        }
    }
    out.file = Some(l);
    *OUT.lock().unwrap() = Some(out);
}

/// Whether fd is the file at path.
#[cfg(unix)]
fn same_file(path: &Path, fd: i32) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(m) = std::fs::metadata(path) else { return false };
    // SAFETY: fstat writes into st, a plain struct of ours.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd, &mut st) } != 0 {
        return false;
    }
    st.st_dev as u64 == m.dev() && st.st_ino as u64 == m.ino()
}

#[cfg(not(unix))]
fn same_file(_: &Path, _: i32) -> bool {
    false
}

/// `redirect`: makes each of std write to f.
#[cfg(unix)]
fn redirect(f: &File, std: &[i32]) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    for &fd in std {
        // SAFETY: dup2 of an open descriptor onto stdout or stderr.
        if unsafe { libc::dup2(f.as_raw_fd(), fd) } < 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Unix's: no service of Windows writes stderr to the log.
#[cfg(not(unix))]
fn redirect(_: &File, _: &[i32]) -> std::io::Result<()> {
    Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
}

/// slog's text quoting: bare unless empty or with a space, `"`, `=` or what
/// does not print; else strconv.Quote's.
fn quote(v: &str) -> String {
    if !v.is_empty() && v.chars().all(|c| c > ' ' && c != '"' && c != '=' && c != '\u{7f}' && !c.is_control()) {
        return v.to_string();
    }
    let mut out = String::from("\"");
    for c in v.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c == '\u{7f}' => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A line as slog's text handler writes it.
pub fn line(level: &str, msg: &str, attrs: &[(&str, String)]) -> String {
    let now = jiff::Zoned::now();
    let mut s = format!("time={} level={level} msg={}", now.strftime("%Y-%m-%dT%H:%M:%S%.3f%:z"), quote(msg));
    if s.contains("+00:00 level") {
        s = s.replacen("+00:00 level", "Z level", 1);
    }
    for (k, v) in attrs {
        s.push(' ');
        s.push_str(k);
        s.push('=');
        s.push_str(&quote(v));
    }
    s.push('\n');
    s
}

/// `logger`: the log, Debug lines too when verbose.
pub fn logger(verbose: bool) -> aide_machine::Log {
    Arc::new(move |level: &str, msg: &str, attrs: &[(&str, String)]| {
        if level == "DEBUG" && !verbose {
            return;
        }
        write(&line(level, msg, attrs));
    })
}

/// The same log for aide-sys's parts.
pub struct SysLog;

impl aide_sys::log::Log for SysLog {
    fn log(&self, level: aide_sys::log::Level, msg: &str, attrs: &[(&str, String)]) {
        write(&line(level.as_str(), msg, attrs));
    }
}

/// `logHint`: how to read the log in this system's terminal: following
/// it, or its last lines.
pub fn log_hint(path: &str, follow: bool) -> String {
    match (cfg!(windows), follow) {
        (true, true) => format!("Get-Content -Wait \"{path}\""),
        (true, false) => format!("Get-Content -Tail 50 \"{path}\""),
        (false, true) => format!("tail -f {path}"),
        (false, false) => format!("tail {path}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_as_slog_writes_them() {
        let l = line("INFO", "serving local API", &[("socket", "/tmp/a b".into()), ("n", "3".into())]);
        assert!(l.starts_with("time=2"), "{l}");
        assert!(l.ends_with(" level=INFO msg=\"serving local API\" socket=\"/tmp/a b\" n=3\n"), "{l}");
        assert_eq!(quote(""), "\"\"");
        assert_eq!(quote("a=b"), "\"a=b\"");
        assert_eq!(quote("ok"), "ok");
    }

    // The file is moved aside
    // once it grows past the size, while the log goes on.
    #[test]
    fn log_rotates_while_running() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("aided.log");
        let f = open_append(&path).unwrap();
        let mut l = LogFile { path: path.clone(), f, size: 0, std: Vec::new() };
        MAX_LOG_SIZE.store(4 << 10, Ordering::Relaxed);
        let chunk = vec![b'x'; 1000];
        for _ in 0..10 {
            l.write(&chunk);
        }
        MAX_LOG_SIZE.store(20 << 20, Ordering::Relaxed);
        let old = std::fs::metadata(aside(&path)).unwrap().len();
        let new = std::fs::metadata(&path).unwrap().len();
        assert_eq!(old, 5000);
        assert_eq!(new, 5000);
    }

    /// Under the launchd job, stdout and stderr are aided.log already: each
    /// log line is in it once, and once it is rotated, in the new file, not
    /// in the one moved aside, stderr's own writes too (工单 #239 I-06). The
    /// test's own program, run again, is that aided.
    #[cfg(unix)]
    #[test]
    fn i06_log_file_is_stderr() {
        const RUN: &str = "AIDE_T_I06";
        if let Some(data) = std::env::var_os(RUN) {
            open_log_file(Path::new(&data));
            logger(false)("INFO", "i06 logged", &[]);
            std::io::stderr().write_all(b"i06 stderr\n").unwrap();
            std::process::exit(0);
        }
        for rotate in [false, true] {
            let data = tempfile::tempdir().unwrap();
            let path = data.path().join("logs").join("aided.log");
            std::fs::create_dir(path.parent().unwrap()).unwrap();
            let f = open_append(&path).unwrap();
            if rotate {
                f.set_len(21 << 20).unwrap();
            }
            let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
            cmd.args(["logfile::tests::i06_log_file_is_stderr", "--exact", "--nocapture"]).env(RUN, data.path());
            cmd.stdout(f.try_clone().unwrap()).stderr(f);
            assert!(cmd.status().unwrap().success());
            let read = |p: &Path| String::from_utf8_lossy(&std::fs::read(p).unwrap()).into_owned();
            let now = read(&path);
            assert_eq!(now.matches("i06 logged").count(), 1, "rotate {rotate}: {now:?}");
            assert_eq!(now.matches("i06 stderr").count(), 1, "rotate {rotate}: {now:?}");
            assert_eq!(aside(&path).exists(), rotate);
            assert!(!rotate || !read(&aside(&path)).contains("i06"), "written to the file moved aside");
        }
    }
}

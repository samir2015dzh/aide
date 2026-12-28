//! The log these parts write to, as Go's `*slog.Logger` they are given: a
//! level, a message and its attributes. `text` is a line as slog's text
//! handler writes one, without the time.

use std::sync::Mutex;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Info,
    Warn,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Info => "INFO",
            Level::Warn => "WARN",
        }
    }
}

/// Where a line goes.
pub trait Log: Send + Sync {
    fn log(&self, level: Level, msg: &str, attrs: &[(&str, String)]);
}

/// slog's text quoting: bare unless empty or with a space, `"`, `=` or what
/// does not print.
fn quote(v: &str) -> String {
    if !v.is_empty() && v.chars().all(|c| c > ' ' && c != '"' && c != '=' && c != '\\' && !c.is_control()) {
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
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `level=INFO msg="…" k=v …`.
pub fn text(level: Level, msg: &str, attrs: &[(&str, String)]) -> String {
    let mut s = format!("level={} msg={}", level.as_str(), quote(msg));
    for (k, v) in attrs {
        s.push(' ');
        s.push_str(k);
        s.push('=');
        s.push_str(&quote(v));
    }
    s
}

/// Lines to stderr, as aided's own log.
pub struct Stderr;

impl Log for Stderr {
    fn log(&self, level: Level, msg: &str, attrs: &[(&str, String)]) {
        eprintln!("{}", text(level, msg, attrs));
    }
}

/// Nothing.
pub struct Discard;

impl Log for Discard {
    fn log(&self, _: Level, _: &str, _: &[(&str, String)]) {}
}

/// Lines kept in memory (tests read them).
#[derive(Default)]
pub struct Buffer(Mutex<String>);

impl Buffer {
    pub fn string(&self) -> String {
        self.0.lock().unwrap().clone()
    }
}

impl Log for Buffer {
    fn log(&self, level: Level, msg: &str, attrs: &[(&str, String)]) {
        let mut b = self.0.lock().unwrap();
        b.push_str(&text(level, msg, attrs));
        b.push('\n');
    }
}

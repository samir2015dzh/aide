//! The relay's log, as Go's slog text handler writes it to stderr:
//! `time=… level=INFO msg="peer connected" owner=o_… role=ROLE_MACHINE`.

use std::io::Write;
use std::time::SystemTime;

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
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn rfc3339_millis(t: SystemTime) -> String {
    let d = t.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
    let (year, month, day, h, m, sec) = crate::gofmt::civil(t);
    format!("{year:04}-{month:02}-{day:02}T{h:02}:{m:02}:{sec:02}.{:03}Z", d.subsec_millis())
}

pub fn line(level: &str, msg: &str, args: &[(&str, String)]) -> String {
    let mut s = format!("time={} level={level} msg={}", rfc3339_millis(SystemTime::now()), quote(msg));
    for (k, v) in args {
        s.push(' ');
        s.push_str(k);
        s.push('=');
        s.push_str(&quote(v));
    }
    s
}

fn write(level: &str, msg: &str, args: &[(&str, String)]) {
    let mut l = line(level, msg, args);
    l.push('\n');
    let _ = std::io::stderr().write_all(l.as_bytes());
}

pub fn info(msg: &str, args: &[(&str, String)]) {
    write("INFO", msg, args);
}

pub fn error(msg: &str, args: &[(&str, String)]) {
    write("ERROR", msg, args);
}

pub fn warn(msg: &str, args: &[(&str, String)]) {
    write("WARN", msg, args);
}

#[cfg(test)]
mod tests {
    #[test]
    fn quoting() {
        let l = super::line("INFO", "peer connected", &[("role", "ROLE_MACHINE".into()), ("err", "a b".into())]);
        assert!(l.ends_with(r#"level=INFO msg="peer connected" role=ROLE_MACHINE err="a b""#), "{l}");
    }
}

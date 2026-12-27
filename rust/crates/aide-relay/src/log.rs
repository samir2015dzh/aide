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
    let secs = d.as_secs() as i64;
    let (days, rem) = (secs.div_euclid(86400), secs.rem_euclid(86400));
    // Civil from days (Howard Hinnant's algorithm).
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3600,
        rem / 60 % 60,
        rem % 60,
        d.subsec_millis()
    )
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

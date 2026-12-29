//! Times as the Go CLI writes them.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use buffa_types::google::protobuf::Timestamp;

/// Seconds and nanoseconds since the epoch (negative before it).
pub(crate) fn unix(t: SystemTime) -> (i64, u32) {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => (d.as_secs() as i64, d.subsec_nanos()),
        Err(e) => {
            let d = e.duration();
            let (s, n) = (d.as_secs() as i64, d.subsec_nanos());
            if n == 0 { (-s, 0) } else { (-s - 1, 1_000_000_000 - n) }
        }
    }
}

pub(crate) fn from_unix(secs: i64, nanos: u32) -> SystemTime {
    if secs >= 0 {
        UNIX_EPOCH + Duration::new(secs as u64, nanos)
    } else {
        UNIX_EPOCH - Duration::from_secs(secs.unsigned_abs()) + Duration::from_nanos(nanos as u64)
    }
}

/// ts.AsTime().
pub(crate) fn of_ts(ts: &Timestamp) -> SystemTime {
    from_unix(ts.seconds, ts.nanos.clamp(0, 999_999_999) as u32)
}

/// The civil date of days since 1970-01-01 (Howard Hinnant's algorithm).
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// timestamppb.New.
pub(crate) fn timestamp_of(t: SystemTime) -> Timestamp {
    let (seconds, nanos) = unix(t);
    Timestamp { seconds, nanos: nanos as i32, ..Default::default() }
}

/// t.UTC().Format("2006-01-02T15:04:05.000Z07:00").
pub(crate) fn format_millis(t: SystemTime) -> String {
    let (s, n) = unix(t);
    let (days, secs) = (s.div_euclid(86_400), s.rem_euclid(86_400));
    let (y, m, d) = civil(days);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z", secs / 3600, secs / 60 % 60, secs % 60, n / 1_000_000)
}

/// time.Parse(time.RFC3339, s), fractions of a second included.
pub(crate) fn parse_rfc3339(s: &str) -> Option<SystemTime> {
    let t: jiff::Timestamp = s.parse().ok()?;
    let (secs, nanos) = (t.as_second(), t.subsec_nanosecond());
    Some(if nanos < 0 { from_unix(secs - 1, (nanos + 1_000_000_000) as u32) } else { from_unix(secs, nanos as u32) })
}

/// t.UTC().Format(time.RFC3339Nano).
pub(crate) fn format_nanos(t: SystemTime) -> String {
    let (_, n) = unix(t);
    let whole = &format_millis(t)[..19];
    if n == 0 {
        return format!("{whole}Z");
    }
    format!("{whole}.{}Z", format!("{n:09}").trim_end_matches('0'))
}

/// timeJSON: a time in the contract's format, or null for the zero time.
pub(crate) fn time_json(t: Option<SystemTime>) -> crate::json::Json {
    match t {
        Some(t) => format_millis(t).into(),
        None => crate::json::Json::Null,
    }
}

/// tsJSON.
pub(crate) fn ts_json(ts: Option<&Timestamp>) -> crate::json::Json {
    // A Timestamp of the zero time.Time (year 1) is still a time: Go prints it.
    time_json(ts.map(of_ts))
}

/// approx: a duration in rough words ("3 days", "5 hours").
pub(crate) fn approx(d: Duration) -> String {
    let unit = |n: u64, s: &str| if n == 1 { format!("1 {s}") } else { format!("{n} {s}s") };
    let secs = d.as_secs_f64();
    if secs < 60.0 {
        "less than a minute".into()
    } else if secs < 3600.0 {
        unit((secs / 60.0 + 0.5) as u64, "minute")
    } else if secs < 48.0 * 3600.0 {
        unit((secs / 3600.0 + 0.5) as u64, "hour")
    } else {
        unit((secs / 3600.0 / 24.0 + 0.5) as u64, "day")
    }
}

/// time.Since(t), 0 for a time ahead.
pub(crate) fn since(t: SystemTime) -> Duration {
    SystemTime::now().duration_since(t).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        assert_eq!(format_millis(from_unix(0, 0)), "1970-01-01T00:00:00.000Z");
        assert_eq!(format_millis(from_unix(1_798_416_123, 456_789_000)), "2026-12-28T00:02:03.456Z");
        assert_eq!(format_millis(from_unix(253_402_300_799, 0)), "9999-12-31T23:59:59.000Z");
        for (s, back) in [
            ("2026-12-28T00:02:03.456Z", "2026-12-28T00:02:03.456Z"),
            ("2026-12-28T08:02:03.000000009+08:00", "2026-12-28T00:02:03.000000009Z"),
            ("1969-12-31T23:59:59.5Z", "1969-12-31T23:59:59.5Z"),
            ("2026-12-28T00:02:03Z", "2026-12-28T00:02:03Z"),
        ] {
            assert_eq!(format_nanos(parse_rfc3339(s).unwrap()), back);
        }
        assert_eq!(parse_rfc3339("yesterday"), None);
        assert_eq!(approx(Duration::from_secs(90)), "2 minutes");
        assert_eq!(approx(Duration::from_secs(3 * 86400)), "3 days");
    }
}

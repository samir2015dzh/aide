//! Time zones as Go's time package has them, and the days and hours of a
//! range in one (`internal/workstats`, docs/work-stats.md).

use std::time::SystemTime;

use jiff::tz::TimeZone;

/// `QuarterSeconds`: the length of the buckets work is counted in: every
/// time zone in use is a whole number of quarter hours from UTC, so any
/// local hour or day is a run of them.
pub const QUARTER_SECONDS: i64 = 900;

/// `Quarter`: the quarter hour the Unix time t (seconds) is in.
pub fn quarter(t: i64) -> i64 {
    t / QUARTER_SECONDS
}

/// `QuarterStart`: when quarter q begins (Unix seconds).
pub fn quarter_start(q: i64) -> i64 {
    q * QUARTER_SECONDS
}

/// `Hour`: the hour quarter q is in (Unix seconds / 3600).
pub fn hour(q: i64) -> i64 {
    q / 4
}

/// `MaxDays` a range may cover, and `MaxHourDays` when it is counted by
/// hour.
pub const MAX_DAYS: i64 = 400;
pub const MAX_HOUR_DAYS: i64 = 31;

/// `Bound`: a run of quarters, from included, to not.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Bound {
    pub from: i64,
    pub to: i64,
}

/// `Buckets`: each hour (hourly) or day of the `days` days from first_day
/// (YYYY-MM-DD) in the time zone tz, as runs of quarters, and the whole
/// range. A day is from its midnight to the next, so a day that changes
/// clocks has 23 or 25 hours. The errors are Go's words.
pub fn buckets(tz: &str, first_day: &str, days: i64, hourly: bool) -> Result<(Vec<Bound>, Bound), String> {
    let loc = match zone(tz) {
        Some(z) if !tz.is_empty() => z,
        _ => return Err(format!("unknown time zone {}", aide_base::goquote::quote(tz))),
    };
    if !(1..=MAX_DAYS).contains(&days) || hourly && days > MAX_HOUR_DAYS {
        return Err(format!("days must be 1 to {MAX_DAYS} ({MAX_HOUR_DAYS} by hour)"));
    }
    let Some((y, m, d)) = parse_date(first_day) else {
        return Err("first_day must be YYYY-MM-DD".into());
    };
    let midnight = |i: i64| go_date(&loc, y, m, d + i);
    let whole = Bound { from: quarter(midnight(0)), to: quarter(midnight(days)) };
    let mut out = Vec::new();
    if hourly {
        let mut q = whole.from;
        while q < whole.to {
            out.push(Bound { from: q, to: (q + 4).min(whole.to) });
            q += 4;
        }
        return Ok((out, whole));
    }
    for i in 0..days {
        out.push(Bound { from: quarter(midnight(i)), to: quarter(midnight(i + 1)) });
    }
    Ok((out, whole))
}

/// `time.LoadLocation`: a zone of the system's time zone database, "UTC"
/// (and "", without one) or "Local", this computer's.
pub(crate) fn zone(tz: &str) -> Option<TimeZone> {
    match tz {
        "UTC" | "" => Some(TimeZone::UTC),
        "Local" => Some(local()),
        _ => TimeZone::get(tz).ok(),
    }
}

/// `time.Local`: UTC where the system names no zone.
pub(crate) fn local() -> TimeZone {
    TimeZone::try_system().unwrap_or(TimeZone::UTC)
}

/// `t.In(loc).Format("2006-01-02 15:04:05")`.
pub(crate) fn date_time(t: SystemTime, loc: &TimeZone) -> String {
    strf(t, loc, "%Y-%m-%d %H:%M:%S")
}

/// t in loc, in strftime's words.
pub(crate) fn strf(t: SystemTime, loc: &TimeZone, format: &str) -> String {
    let (s, n) = crate::gotime::unix(t);
    let at = jiff::Timestamp::new(s, n as i32).unwrap_or(jiff::Timestamp::UNIX_EPOCH);
    at.to_zoned(loc.clone()).strftime(format).to_string()
}

/// `time.Date(y, m, d, 0, 0, 0, 0, loc).Unix()`: the day normalized as Go
/// does (a day past the month's end is in the next), and a midnight a
/// clock change skips or repeats resolved as Go resolves it.
fn go_date(loc: &TimeZone, y: i64, m: i64, d: i64) -> i64 {
    let local = days_from_civil(y, m, d) * 86400;
    let offset = |unix: i64| -> i64 {
        jiff::Timestamp::from_second(unix).map(|t| i64::from(loc.to_offset(t).seconds())).unwrap_or(0)
    };
    // Go looks the offset up at the local time as if it were UTC, then
    // again at the UTC time that gives, if it is in another of the zone's
    // periods.
    let first = offset(local);
    if first == 0 {
        return local;
    }
    local - offset(local - first)
}

/// `time.ParseInLocation(time.DateOnly, s, loc)`'s date: four digits, two,
/// two, with "-" between, and a day the month has.
fn parse_date(s: &str) -> Option<(i64, i64, i64)> {
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let num = |r: std::ops::Range<usize>| -> Option<i64> {
        let part = &b[r];
        if !part.iter().all(u8::is_ascii_digit) {
            return None;
        }
        std::str::from_utf8(part).ok()?.parse().ok()
    };
    let (y, m, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    if !(1..=12).contains(&m) || d < 1 || d > days_in(m, y) {
        return None;
    }
    Some((y, m, d))
}

fn days_in(m: i64, y: i64) -> i64 {
    match m {
        2 if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days from 1970-01-01 to (year, month, day); a day past the month's end
/// counts on into the next.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_as_go_parses_them() {
        assert_eq!(parse_date("2026-02-28"), Some((2026, 2, 28)));
        assert_eq!(parse_date("2028-02-29"), Some((2028, 2, 29)));
        for bad in ["2026-02-29", "2026-2-01", "2026-13-01", " 2026-01-01", "2026-01-01x", "+026-01-01", "2026/01/01"] {
            assert_eq!(parse_date(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn buckets_in_utc() {
        let (days, whole) = buckets("UTC", "2026-01-01", 2, false).unwrap();
        let q = quarter(1_767_225_600);
        assert_eq!(whole, Bound { from: q, to: q + 192 });
        assert_eq!(days, [Bound { from: q, to: q + 96 }, Bound { from: q + 96, to: q + 192 }]);
        let (hours, _) = buckets("UTC", "2026-01-01", 1, true).unwrap();
        assert_eq!(hours.len(), 24);
        assert_eq!(hours[1], Bound { from: q + 4, to: q + 8 });
        assert_eq!(buckets("", "2026-01-01", 1, false).unwrap_err(), "unknown time zone \"\"");
        assert_eq!(buckets("UTC", "2026-01-01", 32, true).unwrap_err(), "days must be 1 to 400 (31 by hour)");
        assert_eq!(buckets("UTC", "01/01/2026", 1, false).unwrap_err(), "first_day must be YYYY-MM-DD");
    }
}

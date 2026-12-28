//! `internal/workstats`: what machines and owner devices share of counting
//! work (docs/work-stats.md): quarter hours, the hours and days of a range
//! in a time zone, the queries that add up a range, and how a turn's time
//! spreads over quarters (`Spread`, which only a machine uses).

use aide_proto::aide::session::v1::SessionStatus;
use aide_sqlite::rusqlite::Connection;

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

/// `maxSpreadSpan`: the longest a turn counts as at work, a month: a clock
/// gone wrong must not count years.
pub const MAX_SPREAD_SECONDS: i64 = 31 * 24 * 3600;

/// `Spread`: the seconds of the time from start to end (Unix nanoseconds) in
/// each quarter it overlaps; an end at a quarter's very start does not count
/// that quarter, unless the time is an instant.
pub fn spread(start_ns: i128, end_ns: i128) -> std::collections::BTreeMap<i64, u32> {
    let mut start = start_ns.min(end_ns);
    let max = i128::from(MAX_SPREAD_SECONDS) * 1_000_000_000;
    if end_ns - start > max {
        start = end_ns - max;
    }
    let unix = |ns: i128| ns.div_euclid(1_000_000_000) as i64;
    let (s, e) = (unix(start), unix(end_ns));
    let mut last = quarter(e);
    if start < end_ns && e % QUARTER_SECONDS == 0 {
        last -= 1;
    }
    let mut out = std::collections::BTreeMap::new();
    let mut q = quarter(s);
    while q <= last {
        let (a, b) = (s.max(q * QUARTER_SECONDS), e.min((q + 1) * QUARTER_SECONDS));
        *out.entry(q).or_insert(0u32) += (b - a).max(0) as u32;
        q += 1;
    }
    out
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

/// `machine.WorkKey`: what a machine's counts are keyed by.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct WorkKey {
    pub client: String,
    pub agent: String,
    pub project: String,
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

/// `time.LoadLocation`: a zone of the system's time zone database, as Go
/// reads it ("UTC" without one).
fn zone(tz: &str) -> Option<jiff::tz::TimeZone> {
    if tz == "UTC" {
        return Some(jiff::tz::TimeZone::UTC);
    }
    jiff::tz::TimeZone::get(tz).ok()
}

/// `time.Date(y, m, d, 0, 0, 0, 0, loc).Unix()`: the day normalized as Go
/// does (a day past the month's end is in the next), and a midnight a
/// clock change skips or repeats resolved as Go resolves it.
fn go_date(loc: &jiff::tz::TimeZone, y: i64, m: i64, d: i64) -> i64 {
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

/// `Row`: what the counting queries return for one bucket (-1: the whole
/// range), machine (0 on a machine itself) and key.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Row {
    pub bucket: i64,
    pub m: i64,
    pub k: i64,
    pub sessions: u32,
    pub done: u32,
    pub turns: u32,
    pub failed_turns: u32,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub busy_seconds: u64,
}

/// `Count`: adds up the work tables in db over each bucket and the whole
/// range: sessions at work (each once a bucket) and of them those done now,
/// by key; and turns, failed turns, tokens and busy seconds, by key.
/// with_machine: db is an owner device's, its tables keyed by machine too.
pub fn count(
    db: &Connection,
    with_machine: bool,
    buckets: &[Bound],
    whole: Bound,
) -> aide_sqlite::rusqlite::Result<(Vec<Row>, Vec<Row>)> {
    let mut bounds = String::from("WITH b(i, q0, q1) AS (VALUES ");
    for (i, x) in std::iter::once(&whole).chain(buckets).enumerate() {
        if i > 0 {
            bounds.push(',');
        }
        bounds.push_str(&format!("({},{},{})", i as i64 - 1, x.from, x.to));
    }
    bounds.push_str(") ");
    let (m, join, group) =
        if with_machine { ("p.m", "s.m = p.m AND s.n = p.n", ", p.m") } else { ("0", "s.n = p.n", "") };
    // CROSS JOIN keeps the bounds outside: each is one range of the
    // quarters' primary key.
    let done = format!(
        "(s.status = {} OR (s.status = {} AND s.failed = 0))",
        SessionStatus::SESSION_STATUS_ARCHIVED as i32,
        SessionStatus::SESSION_STATUS_IDLE as i32
    );
    let q = format!(
        "{bounds}SELECT b.i, {m}, p.k, count(DISTINCT p.n), count(DISTINCT CASE WHEN {done} THEN p.n END)
		FROM b CROSS JOIN work_quarters p ON p.q >= b.q0 AND p.q < b.q1
		JOIN work_sessions s ON {join}
		GROUP BY b.i{group}, p.k"
    );
    let mut sessions = Vec::new();
    {
        let mut st = db.prepare(&q)?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            sessions.push(Row {
                bucket: r.get(0)?,
                m: r.get(1)?,
                k: r.get(2)?,
                sessions: r.get::<_, i64>(3)? as u32,
                done: r.get::<_, i64>(4)? as u32,
                ..Default::default()
            });
        }
    }
    let (wm, wgroup) = (m.replace("p.", "w."), group.replace("p.", "w."));
    let q = format!(
        "{bounds}SELECT b.i, {wm}, w.k, sum(w.turns), sum(w.failed_turns), sum(w.input_tokens), sum(w.output_tokens), sum(w.busy_seconds)
		FROM b CROSS JOIN work_measures w ON w.q >= b.q0 AND w.q < b.q1
		GROUP BY b.i{wgroup}, w.k"
    );
    let mut turns = Vec::new();
    let mut st = db.prepare(&q)?;
    let mut rows = st.query([])?;
    while let Some(r) = rows.next()? {
        turns.push(Row {
            bucket: r.get(0)?,
            m: r.get(1)?,
            k: r.get(2)?,
            turns: r.get::<_, i64>(3)? as u32,
            failed_turns: r.get::<_, i64>(4)? as u32,
            input_tokens: r.get::<_, i64>(5)? as u64,
            output_tokens: r.get::<_, i64>(6)? as u64,
            busy_seconds: r.get::<_, i64>(7)? as u64,
            ..Default::default()
        });
    }
    Ok((sessions, turns))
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

    /// TestSpread.
    #[test]
    fn spread_over_quarters() {
        let at = |h: i64, m: i64, s: i64| -> i128 {
            // 2026-03-04 UTC
            let day = 1_772_582_400i64;
            i128::from(day + h * 3600 + m * 60 + s) * 1_000_000_000
        };
        let q = |h: i64, m: i64| quarter((at(h, m, 0) / 1_000_000_000) as i64);
        let got = spread(at(10, 14, 50), at(10, 15, 5));
        assert!(got.len() == 2 && got[&q(10, 0)] == 10 && got[&q(10, 15)] == 5, "over a quarter's edge: {got:?}");
        let got = spread(at(10, 0, 0), at(10, 15, 0));
        assert!(got.len() == 1 && got[&q(10, 0)] == 900, "up to the next quarter: {got:?}");
        let got = spread(at(10, 15, 0), at(10, 15, 0));
        assert!(got.len() == 1 && got[&q(10, 15)] == 0, "no time: {got:?}");
        let got = spread(at(10, 20, 0), at(10, 10, 0));
        assert!(got.len() == 1 && got[&q(10, 0)] == 0, "start after end: {got:?}");
        let ten_years = i128::from(10 * 365 * 24 * 3600i64) * 1_000_000_000;
        let got = spread(at(10, 0, 0), at(10, 0, 0) + ten_years);
        assert!(got.len() as i64 <= MAX_SPREAD_SECONDS / QUARTER_SECONDS + 1, "not capped: {}", got.len());
    }
}

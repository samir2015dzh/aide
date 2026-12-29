//! `internal/workstats`: what machines and owner devices share of counting
//! work (docs/work-stats.md): quarter hours, the hours and days of a range
//! in a time zone, the queries that add up a range, and how a turn's time
//! spreads over quarters (`Spread`, which only a machine uses).

use aide_proto::aide::session::v1::SessionStatus;
use aide_sqlite::rusqlite::Connection;

/// The quarters and the days of a range, which the CLI counts by too.
pub use aide_cli::zone::{Bound, MAX_DAYS, MAX_HOUR_DAYS, QUARTER_SECONDS, buckets, hour, quarter, quarter_start};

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

/// `machine.WorkKey`: what a machine's counts are keyed by.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct WorkKey {
    pub client: String,
    pub agent: String,
    pub project: String,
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

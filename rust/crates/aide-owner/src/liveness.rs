//! `liveness.go`: whether each machine is there, as the screens show it
//! next to its sessions' states (docs/session-states.md §3–4): when it was
//! last heard from, since when it cannot be read, and the times it was
//! lost.
//!
//! Here (O1.2): whether the relay connection is up, the limits states are
//! worked out with, and the lost spans as they are kept. Bringing each
//! machine's liveness up to date is the replica's (O1.4).

use std::time::{Duration, SystemTime};

use aide_proto::aide::local::v1::StateLimits;
use serde::{Deserialize, Serialize};

use crate::owner::Owner;

/// `livenessEvery` is how often the machines' liveness is brought up to
/// date: a heartbeat's time is this precise.
pub(crate) const LIVENESS_EVERY: Duration = Duration::from_secs(2);

/// `livenessBackground`: how often liveness is brought up to date while no
/// window looks (the notification area's state, notices).
pub(crate) const LIVENESS_BACKGROUND: Duration = Duration::from_secs(10);

/// Lost spans kept per machine: those of the last day, at most this many.
pub(crate) const LOST_SPANS_KEPT: usize = 20;
pub(crate) const LOST_SPANS_FOR: Duration = Duration::from_secs(24 * 3600);

/// `lostSpan`, as `kLostSpans` keeps it: {machine id: [{from, to}]}, in
/// JSON, times in RFC 3339; `to` left out while the span is open.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct LostSpan {
    #[serde(with = "rfc3339")]
    pub from: SystemTime,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "rfc3339_opt")]
    pub to: Option<SystemTime>,
}

impl Owner {
    /// `relayUp` says whether this device holds its connection to the
    /// relay now.
    pub(crate) fn relay_up(&self) -> bool {
        self.state.lock().unwrap().client.as_ref().is_some_and(|c| !crate::relay::done(c))
    }

    /// `stateLimits` are the limits this device works sessions' states out
    /// with.
    pub(crate) fn state_limits(&self) -> StateLimits {
        StateLimits {
            lost_after_seconds: self.limits.lost_after.as_secs() as u32,
            stall_after_seconds: self.limits.stall_after.as_secs() as u32,
            ..Default::default()
        }
    }
}

/// Go's time.Time in JSON: RFC 3339 with nanoseconds, trailing zeros cut
/// (`time.RFC3339Nano`), in UTC as this device writes it.
mod rfc3339 {
    use std::time::SystemTime;

    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(t: &SystemTime, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&super::format(*t))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<SystemTime, D::Error> {
        let s = String::deserialize(d)?;
        super::parse(&s).ok_or_else(|| serde::de::Error::custom(format!("parsing time {s:?}")))
    }
}

mod rfc3339_opt {
    use std::time::SystemTime;

    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(t: &Option<SystemTime>, s: S) -> Result<S::Ok, S::Error> {
        match t {
            Some(t) => s.serialize_str(&super::format(*t)),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<SystemTime>, D::Error> {
        let s = Option::<String>::deserialize(d)?;
        match s {
            None => Ok(None),
            // Go's zero time reads as none (omitzero leaves it out).
            Some(s) if s == "0001-01-01T00:00:00Z" => Ok(None),
            Some(s) => {
                super::parse(&s).map(Some).ok_or_else(|| serde::de::Error::custom(format!("parsing time {s:?}")))
            }
        }
    }
}

/// `t.Format(time.RFC3339Nano)` in UTC.
pub(crate) fn format(t: SystemTime) -> String {
    let d = t.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
    let secs = d.as_secs() as i64;
    let (y, mo, da) = civil(secs.div_euclid(86400));
    let rem = secs.rem_euclid(86400);
    let mut out = format!("{y:04}-{mo:02}-{da:02}T{:02}:{:02}:{:02}", rem / 3600, rem / 60 % 60, rem % 60);
    let ns = d.subsec_nanos();
    if ns != 0 {
        let mut f = format!("{ns:09}");
        while f.ends_with('0') {
            f.pop();
        }
        out.push('.');
        out.push_str(&f);
    }
    out.push('Z');
    out
}

/// RFC 3339 (any offset, any fraction) as Go's time.Parse reads it.
pub(crate) fn parse(s: &str) -> Option<SystemTime> {
    let b = s.as_bytes();
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let num = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, mo, d, h, mi, se) = (num(0..4)?, num(5..7)?, num(8..10)?, num(11..13)?, num(14..16)?, num(17..19)?);
    let mut i = 19;
    let mut nanos: i64 = 0;
    if b.get(i) == Some(&b'.') {
        i += 1;
        let start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        let frac = &s[start..i];
        if frac.is_empty() {
            return None;
        }
        let digits: String = frac.chars().take(9).collect();
        nanos = format!("{digits:0<9}").parse().ok()?;
    }
    let off = match &s[i..] {
        "Z" => 0,
        o if o.len() == 6 && (o.starts_with('+') || o.starts_with('-')) && &o[3..4] == ":" => {
            let v = o[1..3].parse::<i64>().ok()? * 3600 + o[4..6].parse::<i64>().ok()? * 60;
            if o.starts_with('-') { -v } else { v }
        }
        _ => return None,
    };
    let days = days_from_civil(y, mo, d);
    let secs = days * 86400 + h * 3600 + mi * 60 + se - off;
    if secs < 0 {
        return None;
    }
    Some(SystemTime::UNIX_EPOCH + Duration::new(secs as u64, nanos as u32))
}

/// Days since 1970-01-01 to (year, month, day).
fn civil(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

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
    fn times_as_go_writes_them() {
        let t = SystemTime::UNIX_EPOCH + Duration::new(1_767_225_600, 120_000_000);
        assert_eq!(format(t), "2026-01-01T00:00:00.12Z");
        assert_eq!(parse("2026-01-01T00:00:00.12Z"), Some(t));
        assert_eq!(parse("2026-01-01T08:00:00.12+08:00"), Some(t));
        assert_eq!(format(SystemTime::UNIX_EPOCH + Duration::from_secs(951_782_400)), "2000-02-29T00:00:00Z");
    }

    #[test]
    fn spans_as_go_keeps_them() {
        let t = SystemTime::UNIX_EPOCH + Duration::from_secs(1_767_225_600);
        let mut m = std::collections::BTreeMap::new();
        m.insert(
            "m1",
            vec![LostSpan { from: t, to: Some(t + Duration::from_secs(30)) }, LostSpan { from: t, to: None }],
        );
        let b = serde_json::to_string(&m).unwrap();
        assert_eq!(
            b,
            r#"{"m1":[{"from":"2026-01-01T00:00:00Z","to":"2026-01-01T00:00:30Z"},{"from":"2026-01-01T00:00:00Z"}]}"#
        );
        let back: std::collections::BTreeMap<String, Vec<LostSpan>> = serde_json::from_str(&b).unwrap();
        assert_eq!(back["m1"], m["m1"]);
    }
}

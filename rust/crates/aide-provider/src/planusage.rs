//! `planusage.go`: plan usage asked of a coding agent when it is checked
//! (工单 #143, after upstream 1c862bde): Claude Code's get_usage control
//! request and Codex's account/rateLimits/read, each on the process the
//! check already starts for the agent's models, so no turn and no extra
//! process. It is the same reading as the Claude plan usage of 工单 #86
//! (docs/claude-usage.md): the machine takes it into that one reading,
//! never a second store of its own. The ctx mark (`AskUsage`) is
//! [`crate::Check::ask_usage`].

use std::time::SystemTime;

use serde::{Deserialize, Serialize};

/// `UsageWindow`: one rate-limit window's reading: key names it as the
/// Claude usage endpoint does ("five_hour", "seven_day", a model's own week
/// `"seven_day_<model>"`), utilization is how full it is (0 to 100),
/// resets_at when it starts again (None: not said).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UsageWindow {
    pub key: String,
    pub utilization: f64,
    /// RFC 3339 as Go's time.Time marshals; the zero time for none.
    #[serde(with = "go_time")]
    pub resets_at: Option<SystemTime>,
    /// The agent's name for the group of models the window is of, when its
    /// limits are by group (Antigravity's); "" otherwise.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
}

/// `PlanUsage`: what an agent said of its account's plan usage when its
/// check asked (Info::plan_usage). unavailable is empty when windows came,
/// else why none did: USAGE_NONE (it answered, with no window: an API key,
/// a plan without limits), USAGE_FAILED (it did not answer it). detail says
/// it in one line; never a token.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlanUsage {
    /// The plan, when the agent says it ("max", "pro").
    pub plan: String,
    pub windows: Vec<UsageWindow>,
    pub at: Option<SystemTime>,
    pub unavailable: String,
    pub detail: String,
}

/// Why an asked agent gave no plan usage (PlanUsage::unavailable).
pub const USAGE_NONE: &str = "check_no_windows";
pub const USAGE_FAILED: &str = "check_failed";

/// time.Time's JSON: RFC 3339 with nanoseconds, "0001-01-01T00:00:00Z" for
/// the zero time.
mod go_time {
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use serde::{Deserialize, Deserializer, Serializer};

    const ZERO: &str = "0001-01-01T00:00:00Z";

    pub fn serialize<S: Serializer>(t: &Option<SystemTime>, s: S) -> Result<S::Ok, S::Error> {
        match t {
            None => s.serialize_str(ZERO),
            Some(t) => s.serialize_str(&format_rfc3339(*t)),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<SystemTime>, D::Error> {
        let s = String::deserialize(d)?;
        if s == ZERO {
            return Ok(None);
        }
        parse_rfc3339(&s).map(Some).ok_or_else(|| serde::de::Error::custom(format!("bad time {s:?}")))
    }

    fn civil(days: i64) -> (i64, u32, u32) {
        // Howard Hinnant's civil_from_days.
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

    fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
        let y = if m <= 2 { y - 1 } else { y };
        let era = y.div_euclid(400);
        let yoe = y.rem_euclid(400);
        let mp = if m > 2 { m - 3 } else { m + 9 } as i64;
        let doy = (153 * mp + 2) / 5 + d as i64 - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146_097 + doe - 719_468
    }

    pub(super) fn format_rfc3339(t: SystemTime) -> String {
        let (secs, nanos) = match t.duration_since(UNIX_EPOCH) {
            Ok(d) => (d.as_secs() as i64, d.subsec_nanos()),
            Err(e) => {
                let d = e.duration();
                let (s, n) = (d.as_secs() as i64, d.subsec_nanos());
                if n == 0 { (-s, 0) } else { (-s - 1, 1_000_000_000 - n) }
            }
        };
        let (y, mo, d) = civil(secs.div_euclid(86_400));
        let r = secs.rem_euclid(86_400);
        let mut out = format!("{y:04}-{mo:02}-{d:02}T{:02}:{:02}:{:02}", r / 3600, r / 60 % 60, r % 60);
        if nanos != 0 {
            let f = format!("{nanos:09}");
            out.push('.');
            out.push_str(f.trim_end_matches('0'));
        }
        out.push('Z');
        out
    }

    pub(super) fn parse_rfc3339(s: &str) -> Option<SystemTime> {
        let b = s.as_bytes();
        if b.len() < 20
            || b[4] != b'-'
            || b[7] != b'-'
            || !matches!(b[10], b'T' | b't')
            || b[13] != b':'
            || b[16] != b':'
        {
            return None;
        }
        let num = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
        let (y, mo, d, h, mi, se) = (num(0..4)?, num(5..7)?, num(8..10)?, num(11..13)?, num(14..16)?, num(17..19)?);
        let mut rest = &s[19..];
        let mut nanos = 0i64;
        if let Some(f) = rest.strip_prefix('.') {
            let n = f.bytes().take_while(u8::is_ascii_digit).count();
            if n == 0 {
                return None;
            }
            let digits = &f[..n.min(9)];
            nanos = digits.parse::<i64>().ok()? * 10i64.pow(9 - digits.len() as u32);
            rest = &f[n..];
        }
        let off = match rest {
            "Z" | "z" => 0,
            o if o.len() == 6 && (o.starts_with('+') || o.starts_with('-')) && &o[3..4] == ":" => {
                let v = o[1..3].parse::<i64>().ok()? * 3600 + o[4..6].parse::<i64>().ok()? * 60;
                if o.starts_with('-') { -v } else { v }
            }
            _ => return None,
        };
        let secs = days_from_civil(y, mo as u32, d as u32) * 86_400 + h * 3600 + mi * 60 + se - off;
        let total = Duration::from_secs(secs.unsigned_abs()) + Duration::from_nanos(nanos as u64);
        if secs >= 0 {
            Some(UNIX_EPOCH + total)
        } else {
            UNIX_EPOCH
                .checked_sub(Duration::from_secs(secs.unsigned_abs()))?
                .checked_add(Duration::from_nanos(nanos as u64))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use super::go_time::parse_rfc3339;
    use super::*;

    #[test]
    fn usage_window_json_as_go() {
        let w = UsageWindow {
            key: "five_hour".into(),
            utilization: 42.5,
            resets_at: Some(UNIX_EPOCH + Duration::from_secs(1_767_225_600) + Duration::from_millis(500)),
            label: String::new(),
        };
        let j = serde_json::to_string(&w).unwrap();
        assert_eq!(j, r#"{"key":"five_hour","utilization":42.5,"resets_at":"2026-01-01T00:00:00.5Z"}"#);
        assert_eq!(serde_json::from_str::<UsageWindow>(&j).unwrap(), w);
        let z = UsageWindow { key: "k".into(), label: "Gemini".into(), ..Default::default() };
        let j = serde_json::to_string(&z).unwrap();
        assert_eq!(j, r#"{"key":"k","utilization":0.0,"resets_at":"0001-01-01T00:00:00Z","label":"Gemini"}"#);
        assert_eq!(serde_json::from_str::<UsageWindow>(&j).unwrap(), z);
        let t = parse_rfc3339("2026-01-01T08:00:00+08:00").unwrap();
        assert_eq!(t, UNIX_EPOCH + Duration::from_secs(1_767_225_600));
    }
}

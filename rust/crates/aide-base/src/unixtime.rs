//! Times as Unix seconds, on a system whose clock can't hold every one of
//! them: Windows counts from 1601, and since Rust 1.94 `SystemTime`
//! panics on a time before. Go's zero time (year 1), which stored rows and
//! messages hold for "no time", is one, so times are made from seconds, and
//! turned back into them, here and nowhere else.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Go's `time.Time{}.Unix()`: 0001-01-01T00:00:00Z.
pub const GO_ZERO: i64 = -62_135_596_800;
/// 9999-12-31T23:59:59Z, the last second a protobuf Timestamp can name.
const LAST: i64 = 253_402_300_799;
/// 1601-01-01T00:00:00Z, the first time Windows can hold.
const WINDOWS_FIRST: i64 = -11_644_473_600;

/// `time.Unix(secs, nanos)`: the nearest time from year 1 to 9999 that this
/// system can hold. Go's zero time comes back from [`to_unix`] as itself.
pub fn from_unix(secs: i64, nanos: u32) -> SystemTime {
    let at = |s: i64, nanos: u32| {
        let whole = Duration::from_secs(s.unsigned_abs());
        let t = if s >= 0 { UNIX_EPOCH.checked_add(whole) } else { UNIX_EPOCH.checked_sub(whole) };
        t.and_then(|t| t.checked_add(Duration::from_nanos(nanos.into())))
    };
    let first = if cfg!(windows) { WINDOWS_FIRST } else { GO_ZERO };
    match secs {
        s if s < first => at(first, 0),
        s if s > LAST => at(LAST, 0),
        s => at(s, nanos),
    }
    .unwrap_or(UNIX_EPOCH)
}

/// Go's zero time.
pub fn go_zero() -> SystemTime {
    from_unix(GO_ZERO, 0)
}

/// `t.Unix()` and `t.Nanosecond()`, before 1970 too.
pub fn to_unix(t: SystemTime) -> (i64, u32) {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => (d.as_secs() as i64, d.subsec_nanos()),
        Err(_) if t == go_zero() => (GO_ZERO, 0),
        Err(e) => {
            let (s, n) = (e.duration().as_secs() as i64, e.duration().subsec_nanos());
            if n == 0 { (-s, 0) } else { (-s - 1, 1_000_000_000 - n) }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_time_can_be_made_and_go_s_zero_time_comes_back() {
        for s in [GO_ZERO, i64::MIN, GO_ZERO - 1] {
            assert_eq!(to_unix(from_unix(s, 5)).0, GO_ZERO, "{s}");
        }
        assert_eq!(to_unix(go_zero()), (GO_ZERO, 0));
        for (s, n) in [(0, 0), (-1, 500_000_000), (1_798_585_200, 100), (WINDOWS_FIRST + 1, 0), (LAST, 0)] {
            assert_eq!(to_unix(from_unix(s, n)), (s, n));
        }
        // Milliseconds taken for seconds, say: no panic, and room to add to it.
        assert_eq!(to_unix(from_unix(i64::MAX, 0) + Duration::from_secs(60)).0, LAST + 60);
        assert!(go_zero() < from_unix(0, 0));
    }
}

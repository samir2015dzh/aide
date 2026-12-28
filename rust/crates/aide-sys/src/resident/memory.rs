//! Memory pressure (docs/resident.md §3): while the system is short of
//! memory, new sessions stay queued instead of starting an agent (30–60 MB
//! each, and what it runs) into a computer that is already paging; they
//! start in order once it has memory again.

use std::sync::{LazyLock, Mutex};

use aide_base::brandenv;

/// `Memory`: the system's physical memory now, in bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Memory {
    pub total: u64,
    pub available: u64,
}

/// `Pressure`: whether memory is low, with a margin so that it does not
/// flip around the threshold.
pub struct Pressure {
    read: Box<dyn Fn() -> Option<Memory> + Send + Sync>,
    low: Mutex<bool>,
}

/// Thresholds: low below the reserve (AIDE_MEMORY_RESERVE_MB, default 1024
/// MB) or under 8% of the total free; it stays low until 25% more than that
/// is free again. AIDE_MEMORY_RESERVE_MB=0 turns it off.
const DEFAULT_RESERVE: u64 = 1 << 30;
const LOW_SHARE: f64 = 0.08;
const RECOVER_FACTOR: f64 = 1.25;

fn reserve() -> u64 {
    // strconv.ParseUint: digits only (Rust's parse also takes a "+").
    let v = brandenv::get("MEMORY_RESERVE_MB");
    match v.parse::<u64>() {
        Ok(n) if !v.starts_with('+') => n << 20,
        _ => DEFAULT_RESERVE,
    }
}

static PRESSURE: LazyLock<Pressure> = LazyLock::new(|| Pressure::new(Box::new(super::sys::read_memory)));

/// `MemoryLow`: the system's memory pressure, with a few words on it when
/// low (for the log, and the session's queued reason).
pub fn memory_low() -> (bool, String) {
    PRESSURE.low()
}

impl Pressure {
    /// A pressure reading memory with read (the system's, or a test's).
    pub fn new(read: Box<dyn Fn() -> Option<Memory> + Send + Sync>) -> Pressure {
        Pressure { read, low: Mutex::new(false) }
    }

    /// `Low`: reads the memory now and says whether it is low, and how low.
    pub fn low(&self) -> (bool, String) {
        if brandenv::get("MEMORY_RESERVE_MB") == "0" {
            return (false, String::new());
        }
        let Some(m) = (self.read)().filter(|m| m.total != 0) else {
            return (false, String::new()); // unknown: never held back for it
        };
        let line = reserve().max((m.total as f64 * LOW_SHARE) as u64);
        let mut low = self.low.lock().unwrap();
        *low = if *low { m.available < (line as f64 * RECOVER_FACTOR) as u64 } else { m.available < line };
        if !*low {
            return (false, String::new());
        }
        (
            true,
            format!(
                "{} MB of {} MB free (needs {} MB)",
                m.available >> 20,
                m.total >> 20,
                ((line as f64 * RECOVER_FACTOR) as u64) >> 20
            ),
        )
    }
}

/// `readMemory` off Windows: Linux's /proc/meminfo (MemAvailable);
/// elsewhere memory is unknown, and never holds a session back.
#[cfg(not(windows))]
pub(super) fn read_meminfo(path: &str) -> Option<Memory> {
    let text = std::fs::read(path).ok()?;
    let text = String::from_utf8_lossy(&text);
    let mut m = Memory::default();
    let (mut total, mut avail) = (false, false);
    for l in text.lines() {
        let Some((k, v)) = l.split_once(':') else { continue };
        let v = v.trim();
        let Ok(kb) = v.strip_suffix("kB").unwrap_or(v).trim().parse::<u64>() else { continue };
        match k {
            "MemTotal" => (m.total, total) = (kb << 10, true),
            "MemAvailable" => (m.available, avail) = (kb << 10, true),
            _ => {}
        }
    }
    (total && avail).then_some(m)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Env, one_at_a_time};
    use std::sync::Arc;

    fn pressure(m: &Arc<Mutex<Memory>>) -> Pressure {
        let m = m.clone();
        Pressure::new(Box::new(move || Some(*m.lock().unwrap())))
    }

    #[test]
    fn memory_pressure() {
        let _one = one_at_a_time();
        let mut env = Env::new();
        env.set("AIDE_MEMORY_RESERVE_MB", "");
        const GB: u64 = 1 << 30;
        let m = Arc::new(Mutex::new(Memory { total: 16 * GB, available: 0 }));
        let p = pressure(&m);
        // 16 GB: the line is 8% of it, 1.28 GB; back above 1.6 GB.
        for (avail, want) in [
            (8192u64 << 20, false),
            (1340 << 20, false),
            (1290 << 20, true),
            (1500 << 20, true), // not yet back
            (1700 << 20, false),
            (1340 << 20, false),
        ] {
            m.lock().unwrap().available = avail;
            let (low, why) = p.low();
            assert!(low == want && low == !why.is_empty(), "{} MB free: low {low} ({why:?})", avail >> 20);
            assert!(!low || why.contains("MB free"), "{why}");
        }
        // A small computer: the reserve, 1 GB, is the line.
        *m.lock().unwrap() = Memory { total: 4 * GB, available: 900 << 20 };
        assert!(pressure(&m).low().0, "900 MB of 4 GB free is low");
        assert_eq!(pressure(&m).low().1, "900 MB of 4096 MB free (needs 1280 MB)");
        // The reserve can be set.
        env.set("AIDE_MEMORY_RESERVE_MB", "256");
        assert!(!pressure(&m).low().0, "900 MB free over a 320 MB line is not low");
        env.set("AIDE_MEMORY_RESERVE_MB", "0");
        *m.lock().unwrap() = Memory { total: 4 * GB, available: 1 };
        assert!(!pressure(&m).low().0, "turned off");
        // Unknown memory never holds back.
        assert!(!Pressure::new(Box::new(|| None)).low().0, "unknown is low");
        if let Some(m) = super::super::sys::read_memory() {
            assert!(m.total != 0 && m.available <= m.total, "this system: {m:?}");
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn meminfo() {
        let d = crate::testutil::TempDir::new();
        let p = d.path().join("meminfo");
        std::fs::write(&p, "MemTotal:       16384 kB\nMemFree: 1 kB\nMemAvailable:    2048 kB\nBad line\nHuge: x kB\n")
            .unwrap();
        assert_eq!(read_meminfo(p.to_str().unwrap()), Some(Memory { total: 16 << 20, available: 2 << 20 }));
        std::fs::write(&p, "MemTotal: 16384 kB\n").unwrap();
        assert_eq!(read_meminfo(p.to_str().unwrap()), None);
    }
}

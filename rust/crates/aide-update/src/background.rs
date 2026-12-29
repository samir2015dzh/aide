//! `Background`: aided's updater, for an aided its service runs.

use std::time::Duration;

use jiff::Timestamp;
use tokio_util::sync::CancellationToken;

use crate::{Release, Updates};

const MINUTE: Duration = Duration::from_secs(60);
const HOUR: Duration = Duration::from_secs(3600);

/// Up to d, at random.
fn jitter(d: Duration) -> Duration {
    use std::hash::{BuildHasher, Hasher};
    let r = std::collections::hash_map::RandomState::new().build_hasher().finish();
    d.mul_f64(r as f64 / u64::MAX as f64)
}

impl Updates {
    /// `Background`: now and then it looks for a newer release and, once
    /// busy (the sessions a restart would stop) is 0, installs it and returns
    /// true: aided then exits, and its service starts the new program. It
    /// returns false when stop is.
    pub async fn background(&self, stop: &CancellationToken, busy: impl Fn() -> usize) -> bool {
        if !self.wait(stop, 5 * MINUTE + jitter(10 * MINUTE)).await {
            return false;
        }
        loop {
            if let Some(r) = self.check(stop).await
                && self.idle(stop, &busy).await
                && !self.load().off
                && self.installed(&r).await
                && self.idle(stop, &busy).await
            {
                return true;
            }
            if !self.wait(stop, 6 * HOUR + jitter(HOUR)).await {
                return false;
            }
        }
    }

    /// Waits d; false once stop is.
    async fn wait(&self, stop: &CancellationToken, d: Duration) -> bool {
        tokio::select! {
            _ = stop.cancelled() => false,
            _ = tokio::time::sleep(self.build.interval.unwrap_or(d)) => true,
        }
    }

    /// Waits until busy is 0; false once stop is.
    async fn idle(&self, stop: &CancellationToken, busy: &impl Fn() -> usize) -> bool {
        while busy() > 0 {
            if !self.wait(stop, 10 * MINUTE).await {
                return false;
            }
        }
        true
    }

    /// `check`: a newer release, when automatic updates are on.
    async fn check(&self, stop: &CancellationToken) -> Option<Release> {
        let st = self.load();
        if st.off {
            return None;
        }
        let r = tokio::select! {
            _ = stop.cancelled() => return None,
            r = self.latest() => r,
        };
        let r = r.map_err(|e| self.say("WARN", "update check", &[("err", &e)])).ok()?;
        let newer = r.newer(&self.current) && (st.failed.is_empty() || r.newer(&st.failed));
        if r.newer(&self.current) && !newer {
            self.say("INFO", "update skipped: it went back from it before", &[("version", &r.version)]);
        }
        self.found(newer.then_some(&r));
        if !newer {
            return None;
        }
        self.say("INFO", "update found", &[("version", &r.version)]);
        Some(r)
    }

    /// Keeps that it looked now, and the newer release it found.
    pub(crate) fn found(&self, r: Option<&Release>) {
        self.keep(|s| {
            s.checked = Some(Timestamp::now());
            s.available = r.map(|r| r.version.clone()).unwrap_or_default();
        });
    }

    async fn installed(&self, r: &Release) -> bool {
        if let Err(e) = self.place(r).await {
            self.say("WARN", "update", &[("version", &r.version), ("err", &e)]);
            return false;
        }
        self.say("INFO", "updated; restarting", &[("from", &self.current), ("to", &r.version)]);
        true
    }

    /// Installs r in the running program's folder, pending until it
    /// connects (verify.rs).
    pub(crate) async fn place(&self, r: &Release) -> Result<(), String> {
        let dir = self.dir()?;
        self.install(&dir, r).await?;
        self.updated(r, true);
        Ok(())
    }

    /// Keeps that r is installed.
    pub(crate) fn updated(&self, r: &Release, pending: bool) {
        self.keep(|s| {
            (s.from, s.to) = (self.current.clone(), r.version.clone());
            s.updated = Some(Timestamp::now());
            s.available.clear();
            s.pending = pending;
            if pending {
                s.started = None;
            }
        });
    }
}

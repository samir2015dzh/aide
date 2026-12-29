//! A background update is pending until its new version connects to its
//! relay (工单 #162). One that has not within verify_within of its first
//! start is undone: the programs it replaced go back in place, aided exits,
//! and its service starts them. The version it went back from is skipped
//! until a newer one is out, and is a problem on the owner's screens until
//! then. Both are the new program's doing, whatever the one before was
//! written in.

use std::time::{Duration, Instant};

use jiff::{SignedDuration, Timestamp};
use tokio_util::sync::CancellationToken;

use crate::release::newer;
use crate::{State, Updates};

/// `offAfter`: a start more than this after a pending update's version was
/// last seen running, or before it, followed a time the computer was off or
/// a jump of its clock, which does not count against the version: services
/// restart a version that fails within a minute (the Windows supervisor's
/// longest wait), systemd and launchd sooner (工单 #239 I-L03).
const OFF_AFTER: SignedDuration = SignedDuration::from_mins(3);

fn signed(d: Duration) -> SignedDuration {
    SignedDuration::try_from(d).unwrap_or(SignedDuration::MAX)
}

impl Updates {
    /// `Starting`: for aided's service as it starts, before anything that
    /// could fail: it notes the first start of a pending update's version,
    /// and when that was verify_within ago, undoes the update and returns
    /// true. A version that fails as it starts, again and again, is undone
    /// at its first start after that.
    pub async fn starting(&self) -> bool {
        let mut s = self.load();
        let now = Timestamp::now();
        if s.pending && s.to != self.current {
            // Updated or installed since by other means.
            self.keep(|s| s.pending = false);
        } else if s.pending {
            if let Some(mut started) = s.started {
                if let Some(seen) = s.seen {
                    let gap = now.duration_since(seen);
                    if gap.is_negative() || gap > OFF_AFTER {
                        started = started.checked_add(gap).unwrap_or(now);
                        s.started = Some(started);
                    }
                }
                if now.duration_since(started) >= signed(self.build.verify_within) {
                    return self.roll_back(&s).await;
                }
                self.keep(|st| (st.started, st.seen) = (Some(started), Some(now)));
            } else {
                self.keep(|s| (s.started, s.seen) = (Some(now), Some(now)));
            }
        }
        if !s.failed.is_empty() && !newer(&s.failed, &self.current) {
            self.keep(|s| s.failed.clear());
        }
        false
    }

    /// `Confirm`: for aided's service once it runs, after starting: a
    /// pending update's version that is connected is no longer pending. When
    /// verify_within passes first, it undoes the update and returns true.
    pub async fn confirm(&self, stop: &CancellationToken, mut connected: impl FnMut() -> bool) -> bool {
        let s = self.load();
        if !self.is_pending(&s) {
            return false;
        }
        let within = self.build.verify_within;
        let began = Instant::now();
        let wall = Timestamp::now();
        let ran = wall.duration_since(s.started.unwrap_or(wall));
        let left = signed(within).saturating_sub(ran);
        let deadline = tokio::time::sleep(Duration::try_from(left).unwrap_or_default());
        tokio::pin!(deadline);
        let every = Duration::from_secs(1).min(within / 20).min(self.build.seen_every);
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut seen = began;
        while !connected() {
            tokio::select! {
                biased;
                _ = stop.cancelled() => return false,
                _ = &mut deadline => {
                    // As it is now: settled meanwhile (the owner updated by
                    // hand), there is nothing to go back from (工单 #239 I-L02).
                    let s = self.load();
                    return self.is_pending(&s) && self.roll_back(&s).await;
                }
                _ = tick.tick() => {}
            }
            if seen.elapsed() >= self.build.seen_every {
                seen = Instant::now();
                // Started as the monotonic clock has it, should the wall
                // clock have jumped since.
                let now = Timestamp::now();
                let started = now.checked_sub(ran.saturating_add(signed(began.elapsed()))).unwrap_or(now);
                self.keep(|st| {
                    if self.is_pending(st) {
                        (st.started, st.seen) = (Some(started), Some(now));
                    }
                });
            }
        }
        self.keep(|s| s.pending = false);
        self.say("INFO", "update confirmed: connected to the relay", &[("version", &self.current)]);
        false
    }

    fn is_pending(&self, s: &State) -> bool {
        s.pending && s.to == self.current
    }

    /// `Failed`: the version a background update went back from, while the
    /// current one is older: "" for none.
    pub fn failed(&self) -> String {
        let f = self.load().failed;
        if !f.is_empty() && newer(&f, &self.current) { f } else { String::new() }
    }

    /// `rollBack`: puts back the programs s's update replaced and keeps that
    /// it failed. When it cannot, the update stays: it is no longer pending.
    async fn roll_back(&self, s: &State) -> bool {
        let r = match self.dir() {
            Ok(dir) => self.restore(&dir, &s.from).await,
            Err(e) => Err(e),
        };
        if let Err(e) = r {
            self.say(
                "ERROR",
                "update did not connect to the relay, and could not go back",
                &[("from", &s.from), ("to", &s.to), ("err", &e)],
            );
            self.keep(|s| s.pending = false);
            return false;
        }
        self.keep(|st| (st.pending, st.failed) = (false, s.to.clone()));
        self.say(
            "WARN",
            "update did not connect to the relay in time: went back; it is skipped until a newer one",
            &[("failed", &s.to), ("back_to", &s.from), ("within", &format!("{:?}", self.build.verify_within))],
        );
        true
    }
}

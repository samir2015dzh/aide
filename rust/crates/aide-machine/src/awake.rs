//! The computer stays awake while an agent is in the middle of a turn here:
//! a long turn left alone on a laptop would otherwise stop as it falls
//! asleep. On unless the owner turned it off for this machine
//! (SetKeepAwake).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::sync::Notify;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::Result;
use crate::machine::Machine;

/// "0" once turned off.
const K_KEEP_AWAKE: &str = "keep_awake";

/// How long the hold outlasts the last turn, so that one turn after another
/// does not let go and take it each time (AIDE_TEST_AWAKE_SETTLE: in
/// seconds, for the tests).
fn settle() -> Duration {
    Duration::from_secs(aide_base::brandenv::get("TEST_AWAKE_SETTLE").parse().unwrap_or(45))
}

impl Machine {
    pub(crate) fn load_keep_awake(&self) {
        let v = self.st.get(K_KEEP_AWAKE).ok().flatten();
        self.mu.lock().unwrap().may_sleep = v.as_deref() == Some(b"0");
    }

    pub(crate) fn set_keep_awake(&self, on: bool) -> Result<()> {
        self.st.set(K_KEEP_AWAKE, if on { b"1" } else { b"0" })?;
        self.mu.lock().unwrap().may_sleep = !on;
        self.sessions.turns_changed.notify_one();
        Ok(())
    }

    /// Holds sleep off while a turn runs here, until ctx.
    pub(crate) async fn keep_awake(self: Arc<Self>, ctx: CancellationToken) {
        let (told, log) = (Arc::new(AtomicBool::new(false)), self.log.clone());
        let hold = || {
            let (told, log) = (told.clone(), log.clone());
            aide_sys::awake::hold(Box::new(move |why| {
                if !told.swap(true, Ordering::SeqCst) {
                    log(
                        "INFO",
                        "this computer may fall asleep while agents work: nothing here holds it off",
                        &[("err", why)],
                    );
                }
            }))
        };
        let on = || !self.mu.lock().unwrap().may_sleep;
        let runs = || self.sessions.turn_runs();
        tokio::select! {
            _ = ctx.cancelled() => {}
            _ = hold_while(on, runs, &self.sessions.turns_changed, settle(), hold) => {}
        }
    }
}

/// Keeps a hold while it is on and a turn runs, and for settle after the
/// last one; turned off, it lets go at once. changed is told of each change.
async fn hold_while<H>(
    on: impl Fn() -> bool,
    runs: impl Fn() -> bool,
    changed: &Notify,
    settle: Duration,
    hold: impl Fn() -> H,
) {
    let mut held = None;
    loop {
        if !on() {
            held = None;
        } else if runs() {
            held.get_or_insert_with(&hold);
        } else if held.is_some() {
            // No longer than settle, however often others end meanwhile.
            let until = Instant::now() + settle;
            while on() && !runs() {
                if tokio::time::timeout_at(until, changed.notified()).await.is_err() {
                    held = None;
                    break;
                }
            }
            continue;
        }
        changed.notified().await;
    }
}

#[cfg(test)]
mod tests;

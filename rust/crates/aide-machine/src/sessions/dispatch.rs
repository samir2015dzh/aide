//! Dispatch, which starts queued sessions while
//! slots are free, and the hold while the system is short of memory. A
//! claimed session's start is prepare's (sessions/turns.rs); M1.4's and
//! M1.5's tests turn it off (Sessions.prepares), claiming a session only
//! where one watches it (Sessions.preparing_hook).

use crate::metrics::M;
use std::sync::atomic::Ordering;

use super::*;

/// `PhaseQueuedLowMemory`: the progress phase of a session kept queued
/// while the system is short of memory (docs/resident.md §3): its status
/// stays QUEUED, and the screens say why.
pub(crate) const PHASE_QUEUED_LOW_MEMORY: &str = "queued_low_memory";

/// `memoryRecheck`: how often memory is looked at again while sessions
/// wait for it.
pub(crate) const MEMORY_RECHECK: Duration = Duration::from_secs(5);

impl Sessions {
    /// `dispatch`: moves queued sessions to PREPARING while slots are free.
    /// It is serialized so a session is never claimed twice.
    pub(crate) fn dispatch(&self) {
        if self.count_of(QUEUED) == 0 && self.side_counts[QUEUED as usize].load(Ordering::SeqCst) == 0 {
            return;
        }
        let hook = self.preparing_hook.lock().unwrap().clone();
        let prepares = self.prepares.load(Ordering::SeqCst);
        if !prepares && hook.is_none() {
            return; // a test's sessions that start no agent
        }
        let mut retry = self.dispatch_mu.lock().unwrap();
        let mut queued = Vec::new();
        let mut running = 0;
        for l in self.all_live() {
            let st = l.mu.lock().unwrap();
            match st.row.status {
                s if s == QUEUED && !st.never_runs => queued.push((st.queued_at, l.clone())),
                s if s == PREPARING || s == RUNNING || s == WAITING_INPUT => {
                    running += usize::from(l.side_of.is_empty());
                }
                _ => {}
            }
        }
        let max = self.limits.max_concurrent;
        let limited = max > 0;
        if limited && running >= max {
            // A side chat takes no slot and waits for none.
            queued.retain(|(_, l)| !l.side_of.is_empty());
        }
        if queued.is_empty() {
            return;
        }
        queued.sort_by_key(|(at, _)| *at);
        let queued: Vec<Arc<Live>> = queued.into_iter().map(|(_, l)| l).collect();
        if self.hold_for_memory(&queued, &mut retry) {
            return;
        }
        if self.closing.load(Ordering::SeqCst) {
            return;
        }
        // Out of power saving before anything starts (aide_sys::resident).
        aide_sys::resident::wake("a session starts");
        for l in queued {
            if self.closing.load(Ordering::SeqCst) {
                return;
            }
            if l.side_of.is_empty() && limited && running >= max {
                continue;
            }
            let changed = {
                let mut st = l.mu.lock().unwrap();
                if st.row.status != QUEUED || st.never_runs {
                    continue;
                }
                M.queue_wait.since_time(st.queued_at);
                if st.held_memory {
                    st.held_memory = false;
                    let waited = SystemTime::now().duration_since(st.queued_at).unwrap_or_default().as_secs();
                    self.info(
                        "memory is back: the session starts",
                        &[("session", l.id.clone()), ("waited", format!("{waited}s"))],
                    );
                }
                // Preparing under the same lock as the check: an interrupt
                // in between would find it queued, drop what it was to run
                // and end the turn, and this start would go on over it, an
                // empty turn. Now the interrupt finds it preparing, and
                // prepare stops it.
                self.set_status_locked(&mut st, PREPARING)
            };
            if let Some(h) = &hook {
                h(&l.id);
            }
            if changed {
                self.status_changed(&l, PREPARING, "");
            }
            running += usize::from(l.side_of.is_empty());
            if prepares && let Some(s) = self.arc() {
                go(self.preparing.track_future(s.prepare(l)));
            }
        }
    }

    /// `holdForMemory`: keeps the queued sessions from starting while the
    /// system is short of memory, saying so on each, and looks again
    /// within MEMORY_RECHECK; it reports whether they are held. retry is
    /// dispatch_mu's guard (Go's memRetry under dispatchMu).
    pub(crate) fn hold_for_memory(&self, queued: &[Arc<Live>], retry: &mut Option<tokio::task::AbortHandle>) -> bool {
        let Some(low) = self.memory_low.lock().unwrap().clone() else { return false };
        let (low, why) = low();
        if !low {
            return false;
        }
        for l in queued {
            {
                let mut st = l.mu.lock().unwrap();
                if st.row.status != QUEUED || st.held_memory {
                    continue;
                }
                st.held_memory = true;
                st.row.progress.phase = PHASE_QUEUED_LOW_MEMORY.into();
            }
            self.warn(
                "the system is short of memory: the session waits queued",
                &[("session", l.id.clone()), ("memory", why.clone())],
            );
            self.emit(l, status_event(QUEUED, &format!("waiting for memory: {why}")));
        }
        if retry.is_none()
            && let Some(s) = self.arc()
            && let Ok(rt) = tokio::runtime::Handle::try_current()
        {
            let task = rt.spawn(async move {
                tokio::time::sleep(MEMORY_RECHECK).await;
                *s.dispatch_mu.lock().unwrap() = None;
                s.dispatch();
            });
            *retry = Some(task.abort_handle());
        }
        true
    }
}

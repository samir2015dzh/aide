//! Work an agent leaves running in the background between
//! turns (工单 #276). A local coding agent (Claude Code) runs a background
//! command, a Monitor or a subagent on after its turn ended, and begins a
//! turn by itself when it ends. That needs its process kept (the janitor
//! keeps one with work in the background, provider Backgrounder, up to
//! Limits.background_process_ttl), the turn it begins to be a turn like any
//! other (running, then finished, its news to whoever asked for the last),
//! and the session to show the work it waits on, or that the work stopped
//! and will not wake it.
//!
//! M1.6's event loop calls these, as the agent's events say so.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::SystemTime;

use aide_proto::aide::session::v1::__buffa::oneof::session_event::Kind;
use aide_proto::aide::session::v1::{BackgroundStopped, SessionStatus, TurnStarted};
use buffa::MessageField;

use crate::message::Message;
use crate::sessions::{Live, LiveState, Sessions, event, same_sess};

/// `wakeText`: what the agent is told a turn it began by itself was for,
/// should the turn have to run again (a fresh process, after a rate limit).
pub(crate) fn wake_text(what: &str) -> String {
    let what = if what.is_empty() { "(not said)" } else { what };
    format!(
        "[Aide] Work you left running in the background ended: {what}. Go on with what was left to do after it; if nothing is, say so."
    )
}

fn is(a: &Option<Arc<dyn aide_provider::Session>>, b: &Arc<dyn aide_provider::Session>) -> bool {
    a.as_ref().is_some_and(|a| same_sess(a, b))
}

impl Sessions {
    /// `setBackground`: records the work ps's agent leaves running in the
    /// background now.
    pub(crate) fn set_background(&self, l: &Arc<Live>, ps: &Arc<dyn aide_provider::Session>, tasks: &[String]) {
        {
            let mut st = l.mu.lock().unwrap();
            if !is(&st.sess, ps) || st.row.background == tasks {
                return;
            }
            let ended = !st.row.background.is_empty() && tasks.is_empty();
            st.row.background = tasks.to_vec();
            st.bg_proc = Some(ps.clone());
            if ended {
                // Idle again from now, not from the last turn's end: the
                // turn the agent begins for it comes next, and the janitor
                // must not let the process go in between (工单 #299).
                st.idle_since = SystemTime::now();
            }
        }
        self.store_quietly(l);
    }

    /// `wake`: begins the turn the agent of an idle session began by
    /// itself, as work it left in the background ended (what). A session
    /// with a turn in progress has the agent's output in that turn.
    pub(crate) fn wake(&self, l: &Arc<Live>, ps: &Arc<dyn aide_provider::Session>, what: &str) {
        let idle = |st: &LiveState| is(&st.sess, ps) && st.row.status == SessionStatus::SESSION_STATUS_IDLE;
        if let Some(turn) = self.begin_woken(l, what, idle) {
            self.info(
                "the agent began a turn by itself: background work ended",
                &[("session", l.id.clone()), ("turn", turn.to_string()), ("what", what.to_string())],
            );
        }
    }

    /// Begins a turn nobody here asked for (what woke it), if may says so of
    /// the session as it is now: its number.
    pub(crate) fn begin_woken(&self, l: &Arc<Live>, what: &str, may: impl FnOnce(&LiveState) -> bool) -> Option<u32> {
        let (turn, changed) = {
            let mut st = l.mu.lock().unwrap();
            if !may(&st) || !st.continuing.is_empty() {
                return None;
            }
            let now = SystemTime::now();
            st.turn += 1;
            st.turn_started = now;
            st.last_event = now;
            st.awaiting_first = true;
            st.row.progress.turn_started_at = MessageField::some(now.into());
            st.last_progress = now;
            st.last_err = None;
            // Run again, it is told what it was for; its news goes where
            // the last turn's went.
            st.turn_msg = Message {
                text: wake_text(what),
                by: st.asker.clone(),
                conv: st.asker_conv.clone(),
                quiet: true,
                ..Default::default()
            };
            st.turn_tools = 0;
            st.resumed_start = false;
            st.finishing = false;
            st.retries = 0;
            let turn = st.turn;
            (turn, self.set_status_locked(&mut st, SessionStatus::SESSION_STATUS_RUNNING))
        };
        if changed {
            self.status_changed(l, SessionStatus::SESSION_STATUS_RUNNING, "");
        }
        let ts = TurnStarted { turn, woken: true, woken_by: what.to_string(), ..Default::default() };
        self.emit(l, event(Kind::TurnStarted(Box::new(ts))));
        Some(turn)
    }

    /// `backgroundStopped`, once ps ended: the work it left running in the
    /// background stopped with it, and will not wake the session. Said in
    /// the session, unless the session was retired or the machine is
    /// closing.
    pub(crate) fn background_stopped(&self, l: &Arc<Live>, ps: &Arc<dyn aide_provider::Session>) {
        let (tasks, why, ended) = {
            let mut st = l.mu.lock().unwrap();
            if !is(&st.bg_proc, ps) {
                return;
            }
            let tasks = std::mem::take(&mut st.row.background);
            let why = std::mem::take(&mut st.bg_stop);
            st.bg_proc = None;
            (tasks, if why.is_empty() { "exited".to_string() } else { why }, st.ended)
        };
        if tasks.is_empty() || ended || self.closing.load(Ordering::SeqCst) {
            return;
        }
        self.info(
            "work left in the background stopped with the agent process",
            &[("session", l.id.clone()), ("why", why.clone()), ("tasks", tasks.len().to_string())],
        );
        let e = BackgroundStopped { tasks, reason: why, ..Default::default() };
        self.emit(l, event(Kind::BackgroundStopped(Box::new(e))));
        self.store_quietly(l);
    }
}

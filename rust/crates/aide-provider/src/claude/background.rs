//! `background.go`: work left running in the background (工单 #276).
//!
//! Claude Code runs a background command, a Monitor or a background
//! subagent on after the turn that started it; when one ends it tells the
//! conversation and, between turns, begins a turn by itself to go on with
//! it. Aide follows that work from Claude Code's own messages:
//! background_tasks_changed lists all of it after each change (replace,
//! not add up), task_started and task_notification stand in for it with a
//! CLI that does not send it. While some runs, the session's idle process
//! is kept (Backgrounder): stopping it stops the work, and nothing would
//! wake the session.
//!
//! A turn Claude Code begins by itself is reported (EventKind::Wake) before
//! its first output, so it is a turn here like any other. Should Claude
//! Code not begin one within the grace of saying that some work ended,
//! Aide begins it, with a message saying what ended: the session goes on
//! either way.

use serde::Deserialize;

use super::Level;
use super::session::{BgTask, Inner, State, lock};
use crate::{Event, EventKind, Input};

#[derive(Default, Deserialize)]
#[serde(default)]
struct TaskLine {
    task_id: Option<String>,
    description: Option<String>,
    status: Option<String>,
    summary: Option<String>,
    is_backgrounded: Option<bool>,
    parent_task_id: Option<String>,
    ambient: Option<bool>,
    skip_transcript: Option<bool>,
    state: Option<String>,
    tasks: Option<Vec<ListedTask>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ListedTask {
    task_id: Option<String>,
    description: Option<String>,
    parent_task_id: Option<String>,
    ambient: Option<bool>,
}

fn s(o: &Option<String>) -> String {
    o.clone().unwrap_or_default()
}

fn descriptions(bg: &[BgTask]) -> Vec<String> {
    bg.iter().map(|t| if t.desc.trim().is_empty() { t.id.clone() } else { t.desc.trim().to_string() }).collect()
}

impl Inner {
    /// `background`: takes a system line about background work; false: it
    /// is not one.
    pub(super) fn background(&self, subtype: &str, b: &[u8]) -> bool {
        if !matches!(
            subtype,
            "background_tasks_changed" | "task_started" | "task_notification" | "session_state_changed"
        ) {
            return false;
        }
        let Ok(t) = serde_json::from_slice::<TaskLine>(b) else { return true };
        let mut st = lock(&self.st);
        let before = st.bg.clone();
        let (id, ambient, parent) = (s(&t.task_id), t.ambient.unwrap_or(false), s(&t.parent_task_id));
        match subtype {
            "background_tasks_changed" => {
                st.bg_listed = true;
                // What a subagent of its own leaves running ends with it
                // and is its own; housekeeping is not work.
                st.bg = t
                    .tasks
                    .unwrap_or_default()
                    .iter()
                    .filter(|x| !x.ambient.unwrap_or(false) && s(&x.parent_task_id).is_empty())
                    .map(|x| BgTask { id: s(&x.task_id), desc: s(&x.description) })
                    .collect();
            }
            "task_started" => {
                if !st.bg_listed && t.is_backgrounded == Some(true) && !ambient && parent.is_empty() && !id.is_empty() {
                    st.bg.retain(|x| x.id != id);
                    st.bg.push(BgTask { id: id.clone(), desc: s(&t.description) });
                }
            }
            "task_notification" => {
                if !st.bg_listed {
                    st.bg.retain(|x| x.id != id);
                }
                if !st.in_turn && !ambient && !t.skip_transcript.unwrap_or(false) && parent.is_empty() {
                    let what = {
                        let sum = s(&t.summary).trim().to_string();
                        if sum.is_empty() {
                            let d = s(&t.description);
                            let mut w = if d.is_empty() { id.trim().to_string() } else { d.trim().to_string() };
                            let status = s(&t.status);
                            if !status.is_empty() {
                                w.push_str(&format!(" ({status})"));
                            }
                            w
                        } else {
                            sum
                        }
                    };
                    self.ended_locked(&mut st, what);
                }
            }
            _ => {
                // session_state_changed
                if t.state.as_deref() == Some("running") && !st.in_turn {
                    drop(st);
                    self.wake();
                    return true;
                }
            }
        }
        let changed = before != st.bg;
        let tasks = descriptions(&st.bg);
        drop(st);
        if changed {
            self.emit(Event { kind: EventKind::Background, tasks, ..Default::default() });
        }
        true
    }

    /// `endedLocked`: notes, between turns, that background work ended:
    /// what the turn Claude Code begins for it is woken by, and Aide's own
    /// turn for it should Claude Code begin none.
    fn ended_locked(&self, st: &mut State, what: String) {
        st.ended.push(what);
        if st.wake_timer.is_none() {
            let (me, grace) = (self.me.clone(), self.wake_grace);
            let t = tokio::spawn(async move {
                tokio::time::sleep(grace).await;
                if let Some(s) = me.upgrade() {
                    s.wake_itself().await;
                }
            });
            st.wake_timer = Some(t.abort_handle());
        }
    }

    /// `wake`: reports the turn Claude Code began by itself, between turns,
    /// before its output. Nothing when a turn runs.
    pub(super) fn wake(&self) {
        let what = {
            let mut st = lock(&self.st);
            if st.in_turn {
                return;
            }
            (st.in_turn, st.interrupted) = (true, false);
            take_ended_locked(&mut st)
        };
        self.emit(Event { kind: EventKind::Wake, text: what, ..Default::default() });
    }

    /// `wakeItself`: begins the turn Claude Code did not begin when its
    /// background work ended: a message saying what ended, for it to go on.
    async fn wake_itself(&self) {
        let what = {
            let mut st = lock(&self.st);
            st.wake_timer = None;
            if st.in_turn || st.ended.is_empty() {
                st.ended.clear();
                return;
            }
            if self.closing.is_done() {
                return;
            }
            let what = take_ended_locked(&mut st);
            (st.in_turn, st.interrupted) = (true, false);
            st.sent += 1;
            what
        };
        self.emit(Event { kind: EventKind::Wake, text: what.clone(), ..Default::default() });
        let text = format!(
            "[Aide] Work you left running in the background ended: {what}. Go on with what was left to do after it; if nothing is, say so."
        );
        if let Err(e) = self.write_user(Input { text, ..Default::default() }).await {
            (self.log)(
                Level::Warn,
                &format!("could not wake the session for its background work err={:?}", e.to_string()),
            );
        }
    }
}

/// `takeEndedLocked`: what ended, said once, and Aide's own wake stopped.
fn take_ended_locked(st: &mut State) -> String {
    let what = st.ended.join("; ");
    st.ended.clear();
    if let Some(t) = st.wake_timer.take() {
        t.abort();
    }
    what
}

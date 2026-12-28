//! `titles.go`: Claude Code names its conversation itself, and Aide
//! follows it (所有者 2026-12-18 裁定，工单 #292 跟进):
//!
//! - a rename (/rename, or rename_session) comes as a system line
//!   session_title_changed and is the session's title from then on;
//! - the title Claude Code makes up from the first prompt (stored in its
//!   transcript, with no line said) is asked for with the
//!   generate_session_title control request, which answers with the title
//!   it stored or is making; it replaces only Aide's default title.
//!
//! Claude Code also says the title it holds as it starts, before it
//! answers initialize: that is no change and is not followed, so a name the
//! owner gave in Aide while it was not running stays. A rename in Aide goes
//! to Claude Code (set_title), and its echo is no change either.

use serde_json::{Value, json};

use super::session::{Inner, lock};
use crate::{Error, Event, EventKind};

/// The request ids of initialize and of the title asked for.
pub(super) const TITLE_INIT: &str = "aide-init";
pub(super) const TITLE_ASK: &str = "aide-title";

impl Inner {
    /// `titleChanged`: a session_title_changed line.
    pub(super) fn title_changed(&self, title: &str) {
        let title = title.trim();
        let (ready, mine) = {
            let mut st = lock(&self.st);
            let mine = match st.my_titles.iter().position(|t| t == title) {
                Some(i) => {
                    st.my_titles.remove(i);
                    true
                }
                None => false,
            };
            (st.title_ready, mine)
        };
        if !ready || mine || title.is_empty() {
            return;
        }
        self.emit(Event { kind: EventKind::Title, text: title.into(), ..Default::default() });
    }

    /// `titleResponse`: the answer to initialize or to the title asked
    /// for; whether it was one of them.
    pub(super) fn title_response(&self, raw: &Value) -> bool {
        if !raw.is_object() {
            return false;
        }
        match raw.get("request_id").and_then(Value::as_str).unwrap_or("") {
            TITLE_INIT => {
                lock(&self.st).title_ready = true;
                true
            }
            TITLE_ASK => {
                if raw.get("subtype").and_then(Value::as_str) == Some("success")
                    && let Some(t) = raw.pointer("/response/title").and_then(Value::as_str)
                    && !t.trim().is_empty()
                {
                    self.emit(Event {
                        kind: EventKind::Title,
                        text: t.trim().into(),
                        generated: true,
                        ..Default::default()
                    });
                }
                true
            }
            _ => false,
        }
    }

    /// `askTitle`: asks Claude Code for the title it makes up from the
    /// session's first prompt (the one it makes by itself: no second
    /// request to the model). A prompt too short to title from gets none.
    pub(super) async fn ask_title(&self, prompt: &str) -> Result<(), Error> {
        let prompt = prompt.trim();
        if prompt.chars().count() < 10 {
            return Ok(());
        }
        self.write(json!({"type": "control_request", "request_id": TITLE_ASK,
            "request": {"subtype": "generate_session_title", "description": prompt, "persist": true}}))
            .await
    }

    /// `SetTitle`: names the conversation in Claude Code (its own lists,
    /// and the title it says when it starts again).
    pub(super) async fn set_title(&self, title: &str) -> Result<(), Error> {
        let title = title.trim();
        if title.is_empty() {
            return Ok(());
        }
        let id = {
            let mut st = lock(&self.st);
            st.req_seq += 1;
            st.my_titles.push(title.into());
            format!("aide-rename-{}", st.req_seq)
        };
        let r = self
            .write(json!({"type": "control_request", "request_id": id,
                "request": {"subtype": "rename_session", "title": title, "source": "host"}}))
            .await;
        if r.is_err() {
            let mut st = lock(&self.st);
            if let Some(i) = st.my_titles.iter().position(|t| t == title) {
                st.my_titles.remove(i);
            }
        }
        r
    }
}

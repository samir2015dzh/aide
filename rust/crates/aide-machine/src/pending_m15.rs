//! Stand-ins for what M1.5 (sessions II) ports of `sessions.go` 1811–3336,
//! which M1.4's core calls: dispatch (starting the queued turns while a
//! slot is free), interrupting a session's turn, and dropping what a turn
//! that never ran took. M1.5 moves them into sessions.rs and removes this
//! file.
//!
//! Before M1.5 a queued session stays queued: nothing starts its agent.

use crate::message::Message;
use crate::sessions::{Live, Sessions};

/// `dispatch`: starts the queued sessions while a slot is free (M1.5,
/// with M1.6's prepare). A no-op before them: queued sessions wait.
pub(crate) fn dispatch(_s: &Sessions) {}

/// `interrupt`: stops the session's turn, by (M1.5). A no-op before it:
/// no turn runs.
pub(crate) fn interrupt(_s: &Sessions, _l: &Live, _by: &str) {}

/// `dropQueuedMessages`: forgets messages taken for a turn that will not
/// run: their files, and their client_message_ids, so that a resend is
/// taken again.
pub(crate) fn drop_queued_messages(s: &Sessions, id: &str, msgs: &[Message]) {
    for m in msgs {
        m.drop_files();
        if !m.by.is_empty() {
            for cid in m.client_ids.iter().filter(|c| !c.is_empty()) {
                s.st.forget_sent_message(&m.by, id, cid);
            }
        }
    }
}

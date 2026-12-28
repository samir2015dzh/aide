//! `letters.go`: messages for this machine's sessions and rooms, from the
//! post office (DeliverMessage, followInbox), and what the sender is told
//! of one that did not reach them (bounce, tell).

use std::time::Duration;

use aide_proto::aide::inbox::v1::{Address, Message};
use buffa::MessageField;

use crate::Machine;
use crate::held::inbox_address;
use crate::rooms::{new_id, ts_now};

impl Machine {
    /// `bounce`: the sender is told why its message did not reach the
    /// session.
    pub(crate) fn bounce(&self, m: &Message, why: &str) {
        self.tell(
            m,
            "Not delivered",
            &format!("Your message {} to {} could not be delivered: {why}", m.message_id, inbox_address(&m.to)),
        );
    }

    /// `tell`: writes the agent that sent m what became of it.
    pub(crate) fn tell(&self, m: &Message, subject: &str, text: &str) {
        let Some(from) = m.from.as_option().filter(|a| a.inbox.starts_with("c_")).cloned() else { return };
        let Some(n) = self.sessions.machine() else { return };
        let (trace, hop) = crate::chains::next_hop(&m.trace_id, m.hop);
        let session = m.to.as_option().map(|a| a.session.clone()).unwrap_or_default();
        let mut reply = Message {
            message_id: new_id("msg_"),
            from: MessageField::some(Address { inbox: self.machine_id.clone(), session, ..Default::default() }),
            to: MessageField::some(from),
            sent_at: ts_now(),
            in_reply_to: m.message_id.clone(),
            subject: subject.into(),
            text: text.into(),
            trace_id: trace,
            hop,
            ..Default::default()
        };
        crate::sessions::go(async move {
            for attempt in 0..3u64 {
                if n.send_message(&mut reply).await.is_ok() {
                    return;
                }
                tokio::time::sleep(Duration::from_secs(5 * (attempt + 1))).await;
            }
        });
    }
}

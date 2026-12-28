//! `held.go`: the messages each machine holds for the owner before they
//! reach a session (docs/agent-messages.md §15.5): listed over the
//! machines that answer, released or discarded on the one that holds it.

use std::sync::{Arc, Mutex};

use aide_proto::aide::local::v1::{
    HeldMessageEntry, ListHeldMessagesResponse, Machine as LocalMachineView, ReleaseHeldMessageRequest, Unreachable,
};
use aide_proto::aide::machine::v1 as machinev1;

use crate::owner::Owner;
use crate::{Result, go_text};

/// When a message was held, to sort them by (none: the zero time).
fn held_at(e: &HeldMessageEntry) -> (i64, i32) {
    e.message
        .as_option()
        .and_then(|m| m.held_at.as_option())
        .map(|t| (t.seconds, t.nanos))
        .unwrap_or((-62_135_596_800, 0))
}

impl Owner {
    /// `ListHeldMessages` gathers them, oldest first.
    pub async fn list_held_messages(self: &Arc<Self>) -> Result<ListHeldMessagesResponse> {
        let (on, off) = self.online_machines("").await?;
        let got: Arc<Mutex<Vec<HeldMessageEntry>>> = Arc::default();
        let add =
            |res: machinev1::ListHeldMessagesResponse, meta: &LocalMachineView, got: &Mutex<Vec<HeldMessageEntry>>| {
                got.lock().unwrap().extend(res.messages.into_iter().map(|m| HeldMessageEntry {
                    machine_id: meta.machine_id.clone(),
                    machine_name: meta.machine_name.clone(),
                    message: buffa::MessageField::some(m),
                    ..Default::default()
                }));
            };
        let (g1, g2) = (got.clone(), got.clone());
        let (mut bad, err) = self
            .fan_out(
                &on,
                move |l, meta| {
                    let r = l.held_messages().map(|res| add(res, &meta, &g1));
                    std::future::ready(r)
                },
                move |n, meta| {
                    let g = g2.clone();
                    async move {
                        let res = n.admin().list_held_messages(machinev1::ListHeldMessagesRequest::default()).await?;
                        add(res.into_owned(), &meta, &g);
                        Ok(())
                    }
                },
            )
            .await;
        if let Some(e) = err {
            for n in on.iter().filter(|n| !n.local) {
                bad.push(Unreachable {
                    machine_id: n.machine_id.clone(),
                    machine_name: n.machine_name.clone(),
                    error: go_text(&e),
                    ..Default::default()
                });
            }
        }
        let mut messages = std::mem::take(&mut *got.lock().unwrap());
        messages.sort_by_key(held_at);
        let mut unreachable = off;
        unreachable.extend(bad);
        Ok(ListHeldMessagesResponse { messages, unreachable, ..Default::default() })
    }

    /// `ReleaseHeldMessage` releases one to its session, or discards it,
    /// on its machine.
    pub async fn release_held_message(self: &Arc<Self>, req: &ReleaseHeldMessageRequest) -> Result<()> {
        let m = self.find_machine(&req.machine_id).await?;
        if m.local
            && let Some(l) = self.local()
        {
            return l.release_held_message(&req.message_id, req.release).await;
        }
        let n = self.machine_client(&m.machine_id).await?;
        let r = machinev1::ReleaseHeldMessageRequest {
            message_id: req.message_id.clone(),
            release: req.release,
            ..Default::default()
        };
        n.admin().release_held_message(r).await?;
        Ok(())
    }
}

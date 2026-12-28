//! `cards.go`: contact cards (docs/agent-messages.md §4). This device
//! signs, with its device key, a card for each of the owner's agents that
//! lacks a current one, so the others can write to it: its name, kind and
//! key, nothing of its grant. A card grants nothing, so it needs no Touch
//! ID; any trusted device may sign it, and the relay keeps the latest.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use aide_identity::pb::{ContactCard, Grant};
use aide_peer::Client;
use aide_proto::aide::relay::v1::{ClientEntry, ListClientsRequest, PublishCardsRequest};
use buffa::MessageField;

use crate::localmachine::BoxFuture;
use crate::login::now_ts;
use crate::owner::Owner;
use crate::relay::Control;

/// How long a card sync may take.
const CARDS_WITHIN: Duration = Duration::from_secs(30);

/// The card an agent's grant calls for (without its time).
pub(crate) fn want_card(owner_id: &str, g: &Grant) -> ContactCard {
    ContactCard {
        owner_id: owner_id.to_string(),
        client_id: g.client_id.clone(),
        client_public_key: g.client_public_key.clone(),
        name: g.client_label.clone(),
        kind: if g.custodian.is_empty() { "cli" } else { "mcp" }.to_string(),
        category: g.client_category.clone(),
        category_machine_id: g.client_category_machine_id.clone(),
        ..Default::default()
    }
}

impl Owner {
    /// `refreshCards` lists the owner's agents and signs the cards they
    /// lack.
    pub(crate) async fn refresh_cards(self: &Arc<Self>) {
        let _ = tokio::time::timeout(CARDS_WITHIN, async {
            if let Ok((ctl, _)) = self.control().await {
                self.refresh_cards_with(&ctl).await;
            }
        })
        .await;
    }

    /// `refreshCardsOn` refreshes cards over the connection c that just
    /// opened, without redialing if c has already dropped (工单 #253).
    pub(crate) async fn refresh_cards_on(self: &Arc<Self>, c: &Client) {
        let _ = tokio::time::timeout(CARDS_WITHIN, async {
            if let Ok(ctl) = self.control_on(c).await {
                self.refresh_cards_with(&ctl).await;
            }
        })
        .await;
    }

    async fn refresh_cards_with(self: &Arc<Self>, ctl: &Control) {
        if let Ok(res) = ctl.list_clients(ListClientsRequest::default()).await {
            self.sync_cards(&res.into_owned().clients).await;
        }
    }

    /// `syncCards` signs and publishes the cards the listed agents lack,
    /// or whose card says something else or no longer verifies; and the
    /// owner's information boundary, when it changed (boundary.rs).
    ///
    /// Boxed: it reaches the relay connection, which starts it again.
    pub(crate) fn sync_cards<'a>(self: &'a Arc<Self>, entries: &'a [ClientEntry]) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            self.sync_cards_only(entries).await;
            self.sync_boundary().await;
        })
    }

    async fn sync_cards_only(self: &Arc<Self>, entries: &[ClientEntry]) {
        let _g = self.cards_mu.lock().await;
        let (trust, dev, owner_id) = {
            let s = self.state.lock().unwrap();
            (s.trust.clone(), s.device.clone(), s.owner_id.clone())
        };
        let (Some(trust), Some(dev)) = (trust, dev) else {
            return;
        };
        let mut cards = Vec::new();
        for e in entries {
            let Some(grant) = e.grant.as_option() else {
                continue;
            };
            let Ok((g, _)) = trust.verify_grant(grant, SystemTime::now()) else {
                continue; // expired: it reaches nobody until renewed
            };
            let mut want = want_card(&owner_id, &g);
            if let Some(card) = e.card.as_option()
                && let Ok((have, _)) =
                    trust.verify_card(card, e.card_device_cert.as_option().unwrap_or(&Default::default()))
                && aide_identity::same_card(&have, &want)
            {
                continue;
            }
            want.issued_at = MessageField::some(now_ts());
            if let Ok(signed) = aide_identity::sign(&want, &*dev) {
                cards.push(signed);
            }
        }
        if cards.is_empty() {
            return;
        }
        let _ = tokio::time::timeout(CARDS_WITHIN, async {
            let Ok((ctl, _)) = self.control().await else {
                return;
            };
            if let Err(e) = ctl.publish_cards(PublishCardsRequest { cards, ..Default::default() }).await {
                self.warn("publishing contact cards", &[("err", crate::go_text(&e))]);
            }
        })
        .await;
    }
}

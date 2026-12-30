//! The post office's part of the store (from
//! `PutMessage` on, and the bots' directions): messages, inbox
//! registrations, contact cards, the information boundary and the bot
//! directions. Message times are Unix nanoseconds, so messages keep their
//! order of arrival; the others' `updated_at` are Unix seconds, as Go's.

use std::collections::HashMap;

use aide_identity::pb::Signed;
use aide_proto::aide::relay::v1::BotDirections;
use aide_sqlite::Cached as _;
use buffa::{Message as _, MessageField};
use rusqlite::{OptionalExtension, params};

use crate::store::{Result, Store, now};

/// How long a message waits, and how long its state is remembered after it
/// is gone (`MessageRetention`), in nanoseconds.
pub(crate) const MESSAGE_RETENTION_NS: i64 = 30 * 24 * 3600 * 1_000_000_000;

/// The meta key the bot directions are kept under (`metaBotDirectionsKey`).
const META_BOT_DIRECTIONS: &str = "bot_directions";

/// A signed object with the device cert it was signed under (`StoredCard`).
#[derive(Clone, Default)]
pub struct StoredCard {
    pub card: Signed,
    pub device_cert: Option<Signed>,
}

/// A sealed message at the post office (`Message`).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Message {
    pub id: String,
    pub inbox: String,
    pub sealed: Vec<u8>,
    pub received_at: i64,
    pub expires_at: i64,
    /// The doorbell the sender asked to ring: a name under the inbox, "" for
    /// the inbox itself; None for none (SealedMessage.ring).
    pub ring: Option<String>,
    /// Who sent it, "" for one kept from before senders were.
    pub sender: String,
    /// The room it is for, as its sender said, "" for none.
    pub room: String,
}

/// What became of a message (`MessageState`): "waiting", "taken", "handed",
/// "handled", "held", "refused" or "expired", since when, and its sender.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct MessageState {
    pub state: String,
    pub at: i64,
    pub sender: String,
}

fn decode_signed(b: &[u8]) -> Result<Signed> {
    Ok(Signed::decode_from_slice(b)?)
}

impl Store {
    pub(crate) fn put_message(&self, m: &Message) -> Result<()> {
        let db = self.db.lock().unwrap();
        db.execute_cached(
            "INSERT INTO messages (id, inbox, sealed, state, state_at, received_at, expires_at, ring, sender, room) VALUES (?, ?, ?, 'waiting', ?, ?, ?, ?, ?, ?)
ON CONFLICT(id) DO NOTHING",
            params![m.id, m.inbox, m.sealed, m.received_at, m.received_at, m.expires_at, m.ring, m.sender, m.room],
        )?;
        Ok(())
    }

    /// An inbox's unacknowledged messages, oldest first.
    pub(crate) fn waiting_messages(&self, inbox: &str) -> Result<Vec<Message>> {
        let out = {
            let db = self.db.lock().unwrap();
            let mut st = db.prepare_cached(
                "SELECT id, sealed, received_at, expires_at, ring, room, COALESCE(sender, '') FROM messages WHERE inbox = ? AND sealed IS NOT NULL ORDER BY received_at, id",
            )?;
            let rows = st.query_map([inbox], |r| {
                Ok(Message {
                    id: r.get(0)?,
                    inbox: inbox.to_string(),
                    sealed: r.get(1)?,
                    received_at: r.get(2)?,
                    expires_at: r.get(3)?,
                    ring: r.get(4)?,
                    room: r.get(5)?,
                    sender: r.get(6)?,
                })
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        self.during("waiting_messages")?;
        Ok(out)
    }

    /// How many messages wait in an inbox and the bytes of their bodies,
    /// without reading them.
    pub(crate) fn waiting_size(&self, inbox: &str) -> Result<(usize, usize)> {
        let (n, size): (i64, i64) = {
            let db = self.db.lock().unwrap();
            db.query_row_cached(
                "SELECT COUNT(*), COALESCE(SUM(length(sealed)), 0) FROM messages WHERE inbox = ? AND sealed IS NOT NULL",
                [inbox],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?
        };
        self.during("waiting_size")?;
        Ok((n as usize, size as usize))
    }

    /// Records what became of messages of an inbox: "taken" keeps a message
    /// waiting, any other state drops its body. A message handed to its agent
    /// has left the post office, and is acknowledged handled (or held,
    /// refused) after; a held one waits for the owner on its recipient's
    /// side, which says later what became of it.
    pub(crate) fn set_message_states(&self, inbox: &str, ids: &[String], state: &str, at: i64) -> Result<()> {
        let mut db = self.db.lock().unwrap();
        let tx = db.transaction()?;
        let q = if state == "taken" {
            "UPDATE messages SET state = ?, state_at = ? WHERE id = ? AND inbox = ? AND sealed IS NOT NULL"
        } else {
            "UPDATE messages SET state = ?, state_at = ?, sealed = NULL WHERE id = ? AND inbox = ? AND (sealed IS NOT NULL OR state IN ('handed', 'held'))"
        };
        for id in ids {
            tx.execute_cached(q, params![state, at, id, inbox])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The states of messages, by id; an id the post office does not know is
    /// left out.
    pub(crate) fn message_states(&self, ids: &[String]) -> Result<HashMap<String, MessageState>> {
        let db = self.db.lock().unwrap();
        let mut out = HashMap::new();
        for id in ids {
            let st = db
                .query_row_cached(
                    "SELECT state, state_at, COALESCE(sender, '') FROM messages WHERE id = ?",
                    [id],
                    |r| Ok(MessageState { state: r.get(0)?, at: r.get(1)?, sender: r.get(2)? }),
                )
                .optional()?;
            if let Some(st) = st {
                out.insert(id.clone(), st);
            }
        }
        Ok(out)
    }

    /// Drops the bodies past their expiry (state "expired") and forgets the
    /// states a retention later.
    pub(crate) fn expire_messages(&self, now_ns: i64) -> Result<()> {
        let db = self.db.lock().unwrap();
        db.execute(
            "UPDATE messages SET state = 'expired', state_at = ?, sealed = NULL WHERE sealed IS NOT NULL AND expires_at < ?",
            params![now_ns, now_ns],
        )?;
        db.execute("DELETE FROM messages WHERE expires_at < ?", [now_ns - MESSAGE_RETENTION_NS])?;
        Ok(())
    }

    /// Forgets an inbox that ended: its messages (expired), registration and
    /// card.
    pub(crate) fn drop_inbox(&self, inbox: &str, now_ns: i64) -> Result<()> {
        let db = self.db.lock().unwrap();
        db.execute_cached(
            "UPDATE messages SET state = 'expired', state_at = ?, sealed = NULL WHERE inbox = ? AND sealed IS NOT NULL",
            params![now_ns, inbox],
        )?;
        db.execute_cached("DELETE FROM inbox_registrations WHERE inbox = ?", [inbox])?;
        db.execute_cached("DELETE FROM contact_cards WHERE client_id = ?", [inbox])?;
        Ok(())
    }

    pub(crate) fn put_registration(&self, inbox: &str, reg: &Signed) -> Result<()> {
        let db = self.db.lock().unwrap();
        db.execute_cached(
            "INSERT INTO inbox_registrations (inbox, registration, updated_at) VALUES (?, ?, ?)
ON CONFLICT(inbox) DO UPDATE SET registration = excluded.registration, updated_at = excluded.updated_at",
            params![inbox, reg.encode_to_vec(), now()],
        )?;
        Ok(())
    }

    /// An inbox's signed registration.
    pub(crate) fn registration(&self, inbox: &str) -> Result<Option<Signed>> {
        let db = self.db.lock().unwrap();
        let b: Option<Vec<u8>> = db
            .query_row_cached("SELECT registration FROM inbox_registrations WHERE inbox = ?", [inbox], |r| r.get(0))
            .optional()?;
        b.map(|b| decode_signed(&b)).transpose()
    }

    /// The inboxes' signed registrations, by inbox.
    pub fn registrations(&self) -> Result<HashMap<String, Signed>> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare_cached("SELECT inbox, registration FROM inbox_registrations")?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?)))?;
        let mut out = HashMap::new();
        for row in rows {
            let (inbox, b) = row?;
            out.insert(inbox, decode_signed(&b)?);
        }
        Ok(out)
    }

    /// Keeps an agent's card with the cert of the device that signed it.
    pub(crate) fn put_card(&self, client_id: &str, card: &Signed, device_cert: &Signed) -> Result<()> {
        let db = self.db.lock().unwrap();
        db.execute_cached(
            "INSERT INTO contact_cards (client_id, card, device_cert, updated_at) VALUES (?, ?, ?, ?)
ON CONFLICT(client_id) DO UPDATE SET card = excluded.card, device_cert = excluded.device_cert, updated_at = excluded.updated_at",
            params![client_id, card.encode_to_vec(), device_cert.encode_to_vec(), now()],
        )?;
        Ok(())
    }

    /// The agents' contact cards, by client id.
    pub fn cards(&self) -> Result<HashMap<String, StoredCard>> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare_cached("SELECT client_id, card, device_cert FROM contact_cards")?;
        let rows =
            st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?, r.get::<_, Vec<u8>>(2)?)))?;
        let mut out = HashMap::new();
        for row in rows {
            let (id, cb, db) = row?;
            out.insert(id, StoredCard { card: decode_signed(&cb)?, device_cert: Some(decode_signed(&db)?) });
        }
        Ok(out)
    }

    /// Keeps the owner's information boundary (the signed policy) with the
    /// cert of the device that signed it.
    pub(crate) fn put_boundary(&self, b: &StoredCard) -> Result<()> {
        let db = self.db.lock().unwrap();
        let dc = b.device_cert.clone().unwrap_or_default();
        db.execute_cached(
            "INSERT INTO boundary_policy (id, policy, device_cert, updated_at) VALUES (1, ?, ?, ?)
ON CONFLICT(id) DO UPDATE SET policy = excluded.policy, device_cert = excluded.device_cert, updated_at = excluded.updated_at",
            params![b.card.encode_to_vec(), dc.encode_to_vec(), now()],
        )?;
        Ok(())
    }

    pub(crate) fn boundary(&self) -> Result<Option<StoredCard>> {
        let row: Option<(Vec<u8>, Vec<u8>)> = {
            let db = self.db.lock().unwrap();
            db.query_row_cached("SELECT policy, device_cert FROM boundary_policy WHERE id = 1", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?
        };
        let b = match row {
            Some((pb, db)) => Some(StoredCard { card: decode_signed(&pb)?, device_cert: Some(decode_signed(&db)?) }),
            None => None,
        };
        self.during("boundary")?;
        Ok(b)
    }

    /// Keeps the owner's bot directions, as a `relayv1.BotDirections` in meta.
    pub(crate) fn put_bot_directions(&self, d: &StoredCard) -> Result<()> {
        let bd = BotDirections {
            policy: MessageField::some(d.card.clone()),
            device_cert: d.device_cert.clone().map(MessageField::some).unwrap_or_default(),
            ..Default::default()
        };
        self.set_meta(META_BOT_DIRECTIONS, &bd.encode_to_vec())
    }

    pub(crate) fn bot_directions(&self) -> Result<Option<StoredCard>> {
        let Some(raw) = self.get_meta(META_BOT_DIRECTIONS)? else { return Ok(None) };
        let bd = BotDirections::decode_from_slice(&raw)?;
        Ok(Some(StoredCard {
            card: bd.policy.as_option().cloned().unwrap_or_default(),
            device_cert: bd.device_cert.as_option().cloned(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signed(typ: &str) -> Signed {
        Signed { r#type: typ.into(), ..Default::default() }
    }

    #[test]
    fn message_store() {
        let dir = tempfile::tempdir().unwrap();
        let ms = Store::open(&dir.path().join("relay.db")).unwrap();
        const S: i64 = 1_000_000_000;
        let t0 = crate::messages::now_ns();
        let put = |id: &str, inbox: &str, at: i64, sender: &str, room: &str| {
            ms.put_message(&Message {
                id: id.into(),
                inbox: inbox.into(),
                sealed: id.as_bytes().to_vec(),
                received_at: at,
                expires_at: at + MESSAGE_RETENTION_NS,
                sender: sender.into(),
                room: room.into(),
                ..Default::default()
            })
            .unwrap()
        };
        // A room's mail (工单 #74): what waits for a host, by the room its
        // envelope names.
        for (i, r) in ["room_a", "", "room_b", "room_a"].iter().enumerate() {
            put(&format!("msg_r{i}"), "m_host", t0 + i as i64 * S, "", r);
        }
        let rw = crate::messages::room_counts(&ms.waiting_messages("m_host").unwrap()).rooms;
        assert_eq!(rw.len(), 2);
        assert_eq!((rw[0].room_id.as_str(), rw[0].messages), ("room_a", 2));
        assert_eq!(rw[0].since.as_option().map(|t| t.seconds), Some(t0 / S));
        assert_eq!((rw[1].room_id.as_str(), rw[1].messages), ("room_b", 1));

        put("msg_b", "c_1", t0 + S, "", "");
        put("msg_a", "c_1", t0, "", "");
        put("msg_c", "c_2", t0, "", "");
        put("msg_a", "c_1", t0 + 3600 * S, "", ""); // sent again: kept once
        let ids = |inbox: &str| ms.waiting_messages(inbox).unwrap().into_iter().map(|m| m.id).collect::<Vec<_>>();
        assert_eq!(ids("c_1"), ["msg_a", "msg_b"]);
        assert_eq!(ms.waiting_messages("c_1").unwrap()[0].sealed, b"msg_a");
        // Taken: still waiting. Handled: gone, its state remembered.
        let v = |s: &[&str]| s.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        ms.set_message_states("c_1", &v(&["msg_a"]), "taken", t0).unwrap();
        assert_eq!(ids("c_1").len(), 2);
        assert_eq!(ms.waiting_size("c_1").unwrap(), (2, 10)); // 工单 #239 L-L07
        ms.set_message_states("c_2", &v(&["msg_a"]), "handled", t0).unwrap(); // not c_2's
        ms.set_message_states("c_1", &v(&["msg_a"]), "handled", t0).unwrap();
        assert_eq!(ids("c_1"), ["msg_b"]);
        assert_eq!(ms.waiting_size("c_1").unwrap(), (1, 5));
        let states = ms.message_states(&v(&["msg_a", "msg_b", "msg_z"])).unwrap();
        assert_eq!(states["msg_a"].state, "handled");
        assert_eq!(states["msg_b"].state, "waiting");
        assert!(!states.contains_key("msg_z"));
        // Handed to its agent: out of the post office, then handled. Its
        // sender is kept.
        put("msg_h", "c_1", t0, "c_9", "");
        ms.set_message_states("c_1", &v(&["msg_h"]), "handed", t0).unwrap();
        assert_eq!(ids("c_1"), ["msg_b"]);
        ms.set_message_states("c_1", &v(&["msg_h"]), "taken", t0).unwrap(); // never back
        let st = &ms.message_states(&v(&["msg_h"])).unwrap()["msg_h"];
        assert_eq!((st.state.as_str(), st.sender.as_str()), ("handed", "c_9"));
        // What waits says who put it there (工单 #297).
        put("msg_k", "m_hooked", t0, "hook:hk_1", "");
        assert_eq!(ms.waiting_messages("m_hooked").unwrap()[0].sender, "hook:hk_1");
        ms.set_message_states("c_1", &v(&["msg_h"]), "handled", t0).unwrap();
        assert_eq!(ms.message_states(&v(&["msg_h"])).unwrap()["msg_h"].state, "handled");
        // Expired after the retention, forgotten a retention later.
        ms.expire_messages(t0 + MESSAGE_RETENTION_NS + 2 * S).unwrap();
        assert!(ids("c_1").is_empty());
        assert_eq!(ms.message_states(&v(&["msg_b"])).unwrap()["msg_b"].state, "expired");
        ms.expire_messages(t0 + 2 * MESSAGE_RETENTION_NS + 2 * S).unwrap();
        assert!(ms.message_states(&v(&["msg_b"])).unwrap().is_empty());
        // An inbox that ends loses its messages, registration and card.
        ms.put_registration("c_2", &signed("reg")).unwrap();
        ms.put_card("c_2", &signed("card"), &signed("dev")).unwrap();
        assert_eq!(ms.registrations().unwrap()["c_2"].r#type, "reg");
        let cards = ms.cards().unwrap();
        assert_eq!(cards["c_2"].card.r#type, "card");
        assert_eq!(cards["c_2"].device_cert.as_ref().unwrap().r#type, "dev");
        put("msg_d", "c_2", t0, "", "");
        ms.drop_inbox("c_2", t0).unwrap();
        assert!(!ms.registrations().unwrap().contains_key("c_2"));
        assert!(!ms.cards().unwrap().contains_key("c_2"));
        assert!(ids("c_2").is_empty());
        assert_eq!(ms.message_states(&v(&["msg_d"])).unwrap()["msg_d"].state, "expired");
        // The boundary and the bot directions: one each.
        assert!(ms.boundary().unwrap().is_none() && ms.bot_directions().unwrap().is_none());
        ms.put_boundary(&StoredCard { card: signed("b1"), device_cert: Some(signed("d")) }).unwrap();
        ms.put_boundary(&StoredCard { card: signed("b2"), device_cert: Some(signed("d")) }).unwrap();
        assert_eq!(ms.boundary().unwrap().unwrap().card.r#type, "b2");
        ms.put_bot_directions(&StoredCard { card: signed("p"), device_cert: Some(signed("d")) }).unwrap();
        let bd = ms.bot_directions().unwrap().unwrap();
        assert_eq!((bd.card.r#type.as_str(), bd.device_cert.unwrap().r#type.as_str()), ("p", "d"));
    }
}

//! What is checked of messages: an agent's contact card, the owner's information
//! boundary (and its rules), a contact and its inbox registration, a room's
//! charter. (Sealing a message to an inbox is `seal.rs`.)

use std::time::SystemTime;

use buffa::MessageField;
use buffa_types::google::protobuf::Timestamp;

use crate::keys::{client_id, parse_public_key};
use crate::names::go_quote;
use crate::pb::{
    BoundaryPolicy, BoundaryRule, Contact, ContactCard, InboxRegistration, MachineCert, RoomCharter, Signed,
};
use crate::signed::{sign, unverified, verify_with};
use crate::{Error, PublicKey, Signer, Trust};

/// `ContactInfo`: a contact that verified against the owner's trust.
#[derive(Clone, Debug)]
pub struct ContactInfo {
    /// The client id (c_…) or machine id (m_…).
    pub inbox: String,
    /// The agent's as the owner approved it; "" for a machine.
    pub name: String,
    /// "mcp" or "cli" for an agent, "machine" for a machine.
    pub kind: String,
    /// The identity key that signs the inbox's registration and its messages.
    pub key: PublicKey,
    /// The registered X25519 key, empty until the inbox has one.
    pub inbox_key: Vec<u8>,
    /// How the inbox said it takes messages.
    pub takes_messages: String,
    /// When a message reaches it: "push", "turn" or "pull" (`tier_of`).
    pub tier: String,
    /// The kind of agent the owner set ("personal", "local"), "" for none;
    /// with "local", its machine.
    pub category: String,
    pub category_machine_id: String,
}

/// `TierOf`: when a message reaches an inbox that takes them as takes says
/// (InboxRegistration.takes_messages): "push" for a session's (the machine
/// hands it in at once), a socket's ("wait") and a doorbell's ("webhook");
/// "turn" for hooks, read at the agent's next turn; "pull" for an inbox
/// read when its agent next checks it ("poll", or none said).
pub fn tier_of(takes: &str) -> &'static str {
    match takes {
        "session" | "wait" | "webhook" => "push",
        "hook" => "turn",
        _ => "pull",
    }
}

/// `CheckBoundaryRules`: what is wrong with rules: too many, too long, a
/// pattern that isn't a (Go) regular expression.
pub fn check_boundary_rules(rules: &[BoundaryRule]) -> Result<(), Error> {
    if rules.len() > 100 {
        return Err(Error::new("more than 100 rules"));
    }
    for r in rules {
        if r.category.is_empty()
            || r.category.len() > 100
            || r.patterns.is_empty()
            || r.patterns.len() > 200
            || r.recipient_kinds.len() > 20
        {
            return Err(Error::new(format!(
                "rule {}: a category (at most 100 bytes), 1 to 200 patterns, at most 20 kinds",
                go_quote(&r.category)
            )));
        }
        for pat in &r.patterns {
            if pat.len() > 1000 {
                return Err(Error::new(format!("rule {}: a pattern longer than 1000 bytes", go_quote(&r.category))));
            }
            if let Err(e) = crate::goregexp::check_go_regexp(pat) {
                return Err(Error::new(format!("rule {}: {e}", go_quote(&r.category))));
            }
        }
    }
    Ok(())
}

/// `SignRegistration`: an inbox's registration, signed with its identity key.
pub fn sign_registration(
    key: &impl Signer,
    owner_id: &str,
    inbox: &str,
    inbox_key: &[u8],
    takes: &str,
) -> Result<Signed, Error> {
    sign(
        &InboxRegistration {
            owner_id: owner_id.into(),
            inbox: inbox.into(),
            inbox_public_key: inbox_key.to_vec(),
            takes_messages: takes.into(),
            tier: tier_of(takes).into(),
            issued_at: MessageField::some(Timestamp::from(SystemTime::now())),
            ..Default::default()
        },
        key,
    )
}

/// `SameCard`: whether two cards say the same (issued_at aside).
pub fn same_card(a: &ContactCard, b: &ContactCard) -> bool {
    a.owner_id == b.owner_id
        && a.client_id == b.client_id
        && a.client_public_key == b.client_public_key
        && a.name == b.name
        && a.kind == b.kind
        && a.category == b.category
        && a.category_machine_id == b.category_machine_id
}

impl Trust {
    /// `VerifyCard`: an agent's contact card, signed by the device key of a
    /// current trusted device, for this owner, its client id that of its key.
    pub fn verify_card(&self, card: &Signed, device_cert: &Signed) -> Result<(ContactCard, PublicKey), Error> {
        let (_, dev) = self.verify_device_cert(device_cert).map_err(|e| e.wrap("card"))?;
        let c: ContactCard = verify_with(card, &dev).map_err(|e| e.wrap("card"))?;
        if c.owner_id != self.owner_id() {
            return Err(Error::new("card: wrong owner"));
        }
        if c.client_id != client_id(&c.client_public_key) {
            return Err(Error::new("card: client id does not match key"));
        }
        let pub_key = parse_public_key(&c.client_public_key)?;
        Ok((c, pub_key))
    }

    /// `VerifyBoundary`: the owner's information boundary
    /// (docs/agent-messages.md §15.5), signed by one of the owner's trusted
    /// devices, for this owner, its rules readable.
    pub fn verify_boundary(&self, policy: &Signed, device_cert: &Signed) -> Result<BoundaryPolicy, Error> {
        const W: &str = "information boundary";
        let (_, dev) = self.verify_device_cert(device_cert).map_err(|e| e.wrap(W))?;
        let p: BoundaryPolicy = verify_with(policy, &dev).map_err(|e| e.wrap(W))?;
        if p.owner_id != self.owner_id() {
            return Err(Error::new("information boundary: wrong owner"));
        }
        if p.issued_at.as_option().is_none() {
            return Err(Error::new("information boundary: no issued_at"));
        }
        check_boundary_rules(&p.rules).map_err(|e| e.wrap(W))?;
        Ok(p)
    }

    /// `VerifyContact`: who the inbox is, and its registration if it has one.
    pub fn verify_contact(&self, c: &Contact) -> Result<ContactInfo, Error> {
        let none = Signed::default();
        let mut info = if let Some(card) = c.card.as_option() {
            let (card, key) = self.verify_card(card, c.device_cert.as_option().unwrap_or(&none))?;
            ContactInfo {
                inbox: card.client_id,
                name: card.name,
                kind: card.kind,
                key,
                inbox_key: Vec::new(),
                takes_messages: String::new(),
                tier: String::new(),
                category: card.category,
                category_machine_id: card.category_machine_id,
            }
        } else if let Some(mc) = c.machine_cert.as_option() {
            let (mc, key) = self.verify_machine_cert(mc)?;
            ContactInfo {
                inbox: mc.machine_id,
                name: String::new(),
                kind: "machine".into(),
                key,
                inbox_key: Vec::new(),
                takes_messages: String::new(),
                tier: String::new(),
                category: String::new(),
                category_machine_id: String::new(),
            }
        } else {
            return Err(Error::new("contact: neither a card nor a machine cert"));
        };
        if let Some(reg) = c.registration.as_option() {
            let reg: InboxRegistration = verify_with(reg, &info.key).map_err(|e| e.wrap("inbox registration"))?;
            if reg.owner_id != self.owner_id() || reg.inbox != info.inbox || reg.inbox_public_key.len() != 32 {
                return Err(Error::new("inbox registration: not this inbox's"));
            }
            info.inbox_key = reg.inbox_public_key;
            info.tier = if reg.tier.is_empty() {
                tier_of(&reg.takes_messages).to_string() // a registration from before tiers
            } else {
                reg.tier
            };
            info.takes_messages = reg.takes_messages;
        }
        Ok(info)
    }

    /// Whom of list the inbox is, verified. Only what says it is that inbox
    /// is verified: a machine looks one up for every message it sends, and
    /// the signatures of a whole list take milliseconds.
    pub fn find_contact(&self, list: &[Contact], inbox: &str) -> Option<ContactInfo> {
        let says = |c: &&Contact| match (c.card.as_option(), c.machine_cert.as_option()) {
            (Some(card), _) => unverified::<ContactCard>(card).is_ok_and(|card| card.client_id == inbox),
            (None, Some(cert)) => unverified::<MachineCert>(cert).is_ok_and(|cert| cert.machine_id == inbox),
            (None, None) => false,
        };
        list.iter().filter(says).find_map(|c| self.verify_contact(c).ok())
    }

    /// `VerifyRoomCharter`: a room's charter, signed by a device of this
    /// owner's whose certificate the owner's root signed.
    pub fn verify_room_charter(&self, charter: &Signed, device_cert: &Signed) -> Result<RoomCharter, Error> {
        let (_, dev) = self.verify_device_cert(device_cert).map_err(|e| e.wrap("room charter"))?;
        let c: RoomCharter = verify_with(charter, &dev).map_err(|e| e.wrap("room charter"))?;
        if c.owner_id != self.owner_id() {
            return Err(Error::new("room charter: wrong owner"));
        }
        if c.room_id.is_empty() || c.host_machine_id.is_empty() {
            return Err(Error::new("room charter: no room or host"));
        }
        Ok(c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pb::{OwnerDeviceCert, RootCert, RootChain, RootKey};
    use crate::{SoftwareKey, marshal_public_key, new_inbox_key, owner_id};

    struct Owner {
        root: SoftwareKey,
        id: String,
        trust: Trust,
    }

    fn owner() -> Owner {
        let root = SoftwareKey::generate();
        let id = owner_id(&marshal_public_key(&root.public()));
        let rc = RootCert {
            owner_id: id.clone(),
            version: 1,
            root_keys: vec![RootKey { public_key: marshal_public_key(&root.public()), ..Default::default() }],
            ..Default::default()
        };
        let trust = Trust::new(id.clone());
        trust.accept_root_chain(&RootChain { certs: vec![sign(&rc, &root).unwrap()], ..Default::default() }).unwrap();
        Owner { root, id, trust }
    }

    fn device_card(o: &Owner, dev: &SoftwareKey, client: &SoftwareKey, name: &str) -> (Signed, Signed) {
        let dc = sign(
            &OwnerDeviceCert {
                owner_id: o.id.clone(),
                device_public_key: marshal_public_key(&dev.public()),
                label: "mac".into(),
                ..Default::default()
            },
            &o.root,
        )
        .unwrap();
        let spki = marshal_public_key(&client.public());
        let card = ContactCard {
            owner_id: o.id.clone(),
            client_id: client_id(&spki),
            client_public_key: spki,
            name: name.into(),
            kind: "cli".into(),
            ..Default::default()
        };
        (sign(&card, dev).unwrap(), dc)
    }

    #[test]
    fn contacts() {
        let o = owner();
        let (dev, client) = (SoftwareKey::generate(), SoftwareKey::generate());
        let (card, dc) = device_card(&o, &dev, &client, "bot");
        let (_, inbox_pub) = new_inbox_key();
        let cid = client_id(&marshal_public_key(&client.public()));
        let reg = sign_registration(&client, &o.id, &cid, &inbox_pub, "poll").unwrap();
        let contact = |card: &Signed, dc: &Signed, reg: Option<&Signed>| Contact {
            card: MessageField::some(card.clone()),
            device_cert: MessageField::some(dc.clone()),
            registration: reg.cloned().map(MessageField::some).unwrap_or_default(),
            ..Default::default()
        };
        let info = o.trust.verify_contact(&contact(&card, &dc, Some(&reg))).unwrap();
        assert_eq!(
            (info.name.as_str(), info.kind.as_str(), info.takes_messages.as_str(), info.inbox_key.len()),
            ("bot", "cli", "poll", 32)
        );
        assert_eq!(info.tier, "pull");
        // A registration from before tiers: its tier comes from how it takes
        // messages.
        let old = sign(
            &InboxRegistration {
                owner_id: o.id.clone(),
                inbox: cid.clone(),
                inbox_public_key: inbox_pub.clone(),
                takes_messages: "hook".into(),
                ..Default::default()
            },
            &client,
        )
        .unwrap();
        assert_eq!(o.trust.verify_contact(&contact(&card, &dc, Some(&old))).unwrap().tier, "turn");
        // A card signed by a key no trusted device holds.
        let stranger = SoftwareKey::generate();
        let (forged, _) = device_card(&o, &stranger, &stranger, "bot");
        assert!(o.trust.verify_contact(&contact(&forged, &dc, None)).is_err());
        // A device cert no root key signed.
        let self_cert = sign(
            &OwnerDeviceCert {
                owner_id: o.id.clone(),
                device_public_key: marshal_public_key(&stranger.public()),
                ..Default::default()
            },
            &stranger,
        )
        .unwrap();
        assert!(o.trust.verify_contact(&contact(&forged, &self_cert, None)).is_err());
        // The relay swapping in an inbox key of its own.
        let (_, relay_pub) = new_inbox_key();
        let swapped = sign_registration(&stranger, &o.id, &cid, &relay_pub, "poll").unwrap();
        assert!(o.trust.verify_contact(&contact(&card, &dc, Some(&swapped))).is_err());
        // Looked up by its inbox: another's and those that do not verify are
        // passed over, wherever they are.
        let (other, other_dc) = device_card(&o, &dev, &stranger, "another");
        let list = [contact(&other, &other_dc, None), contact(&card, &dc, Some(&swapped)), contact(&card, &dc, None)];
        assert_eq!(o.trust.find_contact(&list, &cid).unwrap().name, "bot");
        assert!(o.trust.find_contact(&list[..2], &cid).is_none());
        assert!(o.trust.find_contact(&list, "c_nobody").is_none());
        // A registration for another inbox.
        let elsewhere = sign_registration(&client, &o.id, "c_other", &inbox_pub, "poll").unwrap();
        assert!(o.trust.verify_contact(&contact(&card, &dc, Some(&elsewhere))).is_err());
    }

    #[test]
    fn tiers() {
        for (takes, want) in [
            ("session", "push"),
            ("wait", "push"),
            ("webhook", "push"),
            ("hook", "turn"),
            ("poll", "pull"),
            ("", "pull"),
        ] {
            assert_eq!(tier_of(takes), want, "{takes:?}");
        }
    }
}

//! The post office's part of the store (`pkg/relay/store.go`, from
//! `PutMessage` on): messages, inbox registrations, contact cards and the
//! information boundary.

use std::collections::HashMap;

use aide_identity::pb::Signed;

use crate::store::{Result, Store};

/// A signed object with the device cert it was signed under (`StoredCard`).
#[derive(Clone, Default)]
pub struct StoredCard {
    pub card: Signed,
    pub device_cert: Option<Signed>,
}

impl Store {
    /// The agents' contact cards, by client id.
    pub fn cards(&self) -> Result<HashMap<String, StoredCard>> {
        Ok(HashMap::new())
    }

    /// The inboxes' signed registrations, by inbox.
    pub fn registrations(&self) -> Result<HashMap<String, Signed>> {
        Ok(HashMap::new())
    }
}

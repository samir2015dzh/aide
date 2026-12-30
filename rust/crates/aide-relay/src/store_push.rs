//! The owner's devices' push registrations in the store
//! (`PushTargets`, `PutPushTarget`, `DeletePushTarget`):
//! the relay keeps them across restarts, so it has no in-memory `memoryPush`.

use std::collections::BTreeMap;

use aide_proto::aide::relay::v1::PushTarget;
use aide_sqlite::Cached as _;
use buffa::Message;
use rusqlite::params;

use crate::store::{Result, Store, now};

impl Store {
    /// The owner's push registrations, by device key id.
    pub fn push_targets(&self) -> Result<BTreeMap<String, PushTarget>> {
        let out = {
            let db = self.db.lock().unwrap();
            let mut st = db.prepare_cached("SELECT device_key_id, target FROM push_targets")?;
            let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?)))?;
            let mut out = BTreeMap::new();
            for row in rows {
                let (id, b) = row?;
                out.insert(id, PushTarget::decode_from_slice(&b)?);
            }
            out
        };
        self.during("push_targets")?;
        Ok(out)
    }

    pub fn put_push_target(&self, device_key_id: &str, t: &PushTarget) -> Result<()> {
        let db = self.db.lock().unwrap();
        db.execute_cached(
            "INSERT INTO push_targets (device_key_id, target, updated_at) VALUES (?, ?, ?)
ON CONFLICT(device_key_id) DO UPDATE SET target = excluded.target, updated_at = excluded.updated_at",
            params![device_key_id, t.encode_to_vec(), now()],
        )?;
        Ok(())
    }

    pub fn delete_push_target(&self, device_key_id: &str) -> Result<()> {
        let db = self.db.lock().unwrap();
        db.execute_cached("DELETE FROM push_targets WHERE device_key_id = ?", [device_key_id])?;
        Ok(())
    }
}

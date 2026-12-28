//! `grants.go`: the grants that cover this machine, as the relay sends them
//! whenever one changes, each checked against the owner's root keys: who
//! may start sessions here, for a machine only to show. A client is still
//! let in only by the grant it presents (checkGrant, M1.3).

use std::collections::HashMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aide_identity::pb::Grant;
use aide_proto::aide::relay::v1::MachineGrants;

use crate::machine::{Core, Machine};

/// `kGrants`: the verified grants (relayv1.MachineGrants), so they show
/// while the relay can't be reached.
pub(crate) const K_GRANTS: &str = "grants";

impl Machine {
    /// `acceptGrants`.
    pub(crate) fn accept_grants(&self, input: &MachineGrants) {
        let Some(trust) = self.mu.lock().unwrap().trust.clone() else { return };
        let mut kept = MachineGrants::default();
        let mut gs = Vec::new();
        for sg in &input.grants {
            let Ok((g, _)) = trust.verify_grant(sg, SystemTime::now()) else { continue };
            if !aide_identity::allows(&g.machine_ids, &self.machine_id) {
                continue;
            }
            kept.grants.push(sg.clone());
            gs.push(g);
        }
        self.mu.lock().unwrap().grants = gs;
        let _ = self.st.set_proto(K_GRANTS, &kept);
        // An agent that connected again: its rooms are its own again (工单 #234).
        self.move_rooms();
    }

    /// `loadGrants`.
    pub(crate) fn load_grants(&self) {
        let mut input = MachineGrants::default();
        if let Ok(true) = self.st.get_proto(K_GRANTS, &mut input) {
            self.accept_grants(&input);
        }
    }

    /// `Local.Grants`.
    pub(crate) fn grants(&self) -> Vec<Grant> {
        let c = self.mu.lock().unwrap();
        let mut latest: HashMap<&str, &Grant> = HashMap::new();
        for g in &c.grants {
            if grant_problem(&c, &self.machine_id, g).is_some() {
                continue;
            }
            match latest.get(g.grant_id.as_str()) {
                Some(cur) if cur.version >= g.version => {}
                _ => {
                    latest.insert(&g.grant_id, g);
                }
            }
        }
        latest.into_values().cloned().collect()
    }
}

/// `grantProblemLocked`: why g lets no one in now; None: it does. mu is
/// held (c).
pub(crate) fn grant_problem(c: &Core, machine_id: &str, g: &Grant) -> Option<&'static str> {
    if c.revocations.revoked_grant_ids.contains(&g.grant_id) {
        return Some("grant revoked");
    }
    if g.version < c.revocations.min_grant_versions.get(&g.grant_id).copied().unwrap_or(0) {
        return Some("grant superseded by a newer version");
    }
    if let Some(e) = g.expires_at.as_option() {
        let exp = if e.seconds >= 0 {
            UNIX_EPOCH + Duration::new(e.seconds as u64, e.nanos.max(0) as u32)
        } else {
            UNIX_EPOCH - Duration::from_secs(e.seconds.unsigned_abs()) + Duration::from_nanos(e.nanos.max(0) as u64)
        };
        if SystemTime::now() > exp + aide_identity::CLOCK_SKEW {
            return Some("grant expired");
        }
    }
    if !aide_identity::allows(&g.machine_ids, machine_id) {
        return Some("grant does not cover this machine");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::test_machine;

    fn grant(id: &str, version: u64, expires: i64) -> Grant {
        Grant {
            grant_id: id.into(),
            version,
            machine_ids: vec!["*".into()],
            expires_at: buffa::MessageField::some(buffa_types::google::protobuf::Timestamp {
                seconds: expires,
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    /// TestGrantExpiry: a machine never turns a long-lived grant away for
    /// its age; one that ran out, or was revoked whatever its expiry, it
    /// does.
    #[test]
    fn grant_expiry() {
        let mut c = Core::default();
        let long = grant("g_long", 1, aide_identity::NO_EXPIRY_UNIX);
        assert_eq!(grant_problem(&c, "m_1", &long), None, "long-lived");
        let hour_ago = crate::store::now_unix() - 3600;
        assert_eq!(grant_problem(&c, "m_1", &grant("g_old", 1, hour_ago)), Some("grant expired"));
        c.revocations.revoked_grant_ids = vec!["g_long".into()];
        assert_eq!(grant_problem(&c, "m_1", &long), Some("grant revoked"));
        c.revocations.min_grant_versions.insert("g_v".into(), 2);
        assert_eq!(
            grant_problem(&c, "m_1", &grant("g_v", 1, aide_identity::NO_EXPIRY_UNIX)),
            Some("grant superseded by a newer version")
        );
        let mut other = grant("g_o", 1, aide_identity::NO_EXPIRY_UNIX);
        other.machine_ids = vec!["m_2".into()];
        assert_eq!(grant_problem(&c, "m_1", &other), Some("grant does not cover this machine"));
    }

    /// Grants lists the newest version of each grant that lets a client in.
    #[test]
    fn newest_grants() {
        let (_dir, n) = test_machine();
        n.mu.lock().unwrap().grants = vec![
            grant("g_a", 1, aide_identity::NO_EXPIRY_UNIX),
            grant("g_a", 3, aide_identity::NO_EXPIRY_UNIX),
            grant("g_a", 2, aide_identity::NO_EXPIRY_UNIX),
            grant("g_b", 1, 1),
        ];
        let gs = n.grants();
        assert_eq!(gs.len(), 1);
        assert_eq!((gs[0].grant_id.as_str(), gs[0].version), ("g_a", 3));
        assert_eq!(n.local().grants().len(), 1);
        // Without the owner's trust none is taken from the relay.
        n.accept_grants(&MachineGrants::default());
        assert_eq!(n.grants().len(), 1);
    }
}

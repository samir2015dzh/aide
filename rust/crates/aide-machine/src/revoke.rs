//! `machine.go`'s revocations and grant checks: what the owner took back
//! (grants, machines, devices, grant versions) and whether a grant lets
//! its agent in now.

use std::collections::BTreeMap;

use aide_identity::pb::{Grant, RevocationList};

use crate::Machine;
use crate::audit::AuditRecord;
use crate::grants::grant_problem;
use crate::open::K_REVOCATIONS;
use crate::sessions::PrincipalKind;
use crate::{Result, plain};

/// `grantSeenKept`: how many grants' versions the cache holds.
pub(crate) const GRANT_SEEN_KEPT: usize = 1024;

/// Go's `%v` of a list of strings: "[a b]".
pub(crate) fn go_list(v: &[String]) -> String {
    format!("[{}]", v.join(" "))
}

/// `mergeRevocations`: in added to cur (a revocation is never taken back).
pub(crate) fn merge_revocations(cur: &mut RevocationList, input: &RevocationList) {
    fn add(dst: &mut Vec<String>, ids: &[String]) {
        for id in ids {
            if !dst.contains(id) {
                dst.push(id.clone());
            }
        }
    }
    add(&mut cur.revoked_grant_ids, &input.revoked_grant_ids);
    add(&mut cur.revoked_machine_ids, &input.revoked_machine_ids);
    add(&mut cur.revoked_device_keys, &input.revoked_device_keys);
    for (k, v) in &input.min_grant_versions {
        let e = cur.min_grant_versions.entry(k.clone()).or_default();
        if *v > *e {
            *e = *v;
        }
    }
}

impl Machine {
    /// `applyRevocations`: merges r (which can only reduce permissions),
    /// closes the tunnels it affects and stops the sessions of the agents
    /// it revokes.
    pub(crate) fn apply_revocations(&self, r: &RevocationList) {
        let (cur, close) = {
            let mut c = self.mu.lock().unwrap();
            let mut cur = c.revocations.clone();
            merge_revocations(&mut cur, r);
            if cur == c.revocations {
                return;
            }
            c.revocations = cur.clone();
            let close: Vec<_> = c
                .tunnels
                .values()
                .filter(|t| {
                    let p = &t.principal;
                    p.kind == PrincipalKind::Client
                        && p.grant.as_ref().is_none_or(|g| grant_problem(&c, &self.machine_id, g).is_some())
                        || !p.device_key.is_empty() && cur.revoked_device_keys.contains(&p.device_key)
                })
                .map(|t| t.close.clone())
                .collect();
            (cur, close)
        };
        let _ = self.st.set_proto(K_REVOCATIONS, &cur);
        self.prune_push_targets(&cur.revoked_device_keys);
        for t in close {
            t.cancel();
        }
        for id in &r.revoked_grant_ids {
            for c in self.clients_for_grant(id) {
                self.sessions.interrupt_by_client(&c, "agent access revoked");
            }
        }
        let min: BTreeMap<_, _> = cur.min_grant_versions.iter().collect();
        let min = min.iter().map(|(k, v)| format!("{k}:{v}")).collect::<Vec<_>>().join(" ");
        self.audit_log(AuditRecord {
            kind: "revocations".into(),
            detail: format!(
                "grants={} machines={} devices={} min=map[{min}]",
                go_list(&cur.revoked_grant_ids),
                go_list(&cur.revoked_machine_ids),
                go_list(&cur.revoked_device_keys)
            ),
            ..Default::default()
        });
    }

    /// `deviceSignedOut`: the owner's device with this device key id was
    /// signed out.
    pub(crate) fn device_signed_out(&self, key_id: &str) -> bool {
        self.mu.lock().unwrap().revocations.revoked_device_keys.iter().any(|k| k == key_id)
    }

    /// `machineRevoked`.
    pub(crate) fn machine_revoked(&self, id: &str) -> bool {
        self.mu.lock().unwrap().revocations.revoked_machine_ids.iter().any(|k| k == id)
    }

    /// `clientsForGrant`: the agents that started sessions under the
    /// grant.
    pub(crate) fn clients_for_grant(&self, grant_id: &str) -> Vec<String> {
        let Ok(rows) = self.st.sessions("grant_id = ?", &[&grant_id]) else { return Vec::new() };
        let mut out: Vec<String> = Vec::new();
        for r in rows {
            if !out.contains(&r.created_by) {
                out.push(r.created_by);
            }
        }
        out
    }

    /// `checkGrant`: g lets its agent in now: no newer version of it was
    /// seen, it is not revoked, superseded or expired, and it covers this
    /// machine.
    pub(crate) fn check_grant(&self, g: &Grant) -> Result<()> {
        let seen = self.mu.lock().unwrap().grant_seen.get(&g.grant_id).copied();
        let max_seen = match seen {
            Some(v) if g.version <= v => v,
            _ => {
                let stored = self.st.see_grant_version(&g.grant_id, g.version)?;
                let mut c = self.mu.lock().unwrap();
                if c.grant_seen.len() >= GRANT_SEEN_KEPT {
                    // Only a cache of the store's (see_grant_version): every
                    // MCP connection is a grant, so it is not let grow.
                    c.grant_seen.clear();
                }
                let e = c.grant_seen.entry(g.grant_id.clone()).or_insert(stored);
                if stored > *e {
                    *e = stored;
                }
                *e
            }
        };
        if g.version < max_seen {
            return Err(plain("a newer version of this grant exists"));
        }
        let c = self.mu.lock().unwrap();
        match grant_problem(&c, &self.machine_id, g) {
            Some(why) => Err(plain(why)),
            None => Ok(()),
        }
    }
}

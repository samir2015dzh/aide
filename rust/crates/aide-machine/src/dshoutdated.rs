//! `dshoutdated.go`: the bridge plugin out of date (工单 #283). The machine
//! works it out, not each screen: a plugin that answers with a version
//! older than the one this aided ships (or answers in a way it can't use)
//! is out of date, said on DSHBridge.outdated. And the owner is reminded of
//! it once: the moment it goes from not out of date to out of date is kept
//! in the store (dsh-bridge/outdated), across restarts, and shown as
//! DSHBridge.outdated_since while it stays out of date.

use std::time::SystemTime;

use aide_proto::aide::machine::v1::{DSHBridge, DSHBridgeState as BS};
use serde::{Deserialize, Serialize};

use crate::Machine;
use crate::audit::AuditRecord;

pub(crate) const DSH_OUTDATED_KEY: &str = "dsh-bridge/outdated";

/// `dshOutdated`: the kept state: out of date or not, since when, and the
/// versions it was found with.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct DshOutdated {
    pub(crate) outdated: bool,
    /// Go's time.Time (omitzero: left out when zero).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) since: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) version: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) latest: String,
}

/// `bridgeOutdated`: b is a plugin that answers out of date: running with a
/// version older than the latest, or incompatible.
pub(crate) fn bridge_outdated(b: &DSHBridge) -> bool {
    match b.state.as_known() {
        Some(BS::DSH_BRIDGE_STATE_RUNNING) => {
            !b.latest_version.is_empty() && !b.version.is_empty() && newer_version(&b.latest_version, &b.version)
        }
        Some(BS::DSH_BRIDGE_STATE_INCOMPATIBLE) => true,
        _ => false,
    }
}

/// `newerVersion`: a is a later version than b ("0.4.0" > "0.3.0"),
/// compared dot by dot, each part's leading digits (none: 0), a missing
/// part 0.
pub(crate) fn newer_version(a: &str, b: &str) -> bool {
    let (pa, pb): (Vec<&str>, Vec<&str>) = (a.split('.').collect(), b.split('.').collect());
    for i in 0..pa.len().max(pb.len()) {
        let (x, y) = (version_part(&pa, i), version_part(&pb, i));
        if x != y {
            return x > y;
        }
    }
    false
}

fn version_part(parts: &[&str], i: usize) -> i64 {
    let Some(s) = parts.get(i).map(|s| s.trim()) else { return 0 };
    let b = s.as_bytes();
    let mut end = 0;
    if end < b.len() && (b[0] == b'+' || b[0] == b'-') {
        end += 1;
    }
    while end < b.len() && b[end].is_ascii_digit() {
        end += 1;
    }
    s[..end].parse().unwrap_or(0)
}

impl Machine {
    fn read_dsh_outdated(&self) -> DshOutdated {
        match self.st.get(DSH_OUTDATED_KEY) {
            Ok(Some(b)) => serde_json::from_slice(&b).unwrap_or_default(),
            _ => DshOutdated::default(),
        }
    }

    /// `noteDSHBridgeOutdated`: marks b out of date or not, and keeps the
    /// moment it went out of date (the owner's one reminder of it).
    pub(crate) fn note_dsh_bridge_outdated(&self, b: &mut DSHBridge, now: SystemTime) {
        b.outdated = bridge_outdated(b);
        let _g = self.dsh.outdated_mu.lock().unwrap();
        let mut o = self.read_dsh_outdated();
        let save = |o: &DshOutdated, detail: String| {
            let raw = serde_json::to_vec(o).unwrap_or_default();
            if let Err(e) = self.st.set(DSH_OUTDATED_KEY, &raw) {
                self.warn("the DSH plugin's out-of-date state not kept", &[("err", crate::text(&e))]);
                return;
            }
            self.audit_log(AuditRecord {
                kind: "dsh.bridge.outdated".into(),
                subject: "machine".into(),
                decision: "allow".into(),
                detail,
                ..Default::default()
            });
        };
        if b.outdated && !o.outdated {
            // The edge: one reminder for the owner, from now on.
            o = DshOutdated {
                outdated: true,
                since: crate::go_time_json(now),
                version: b.version.clone(),
                latest: b.latest_version.clone(),
            };
            save(&o, format!("outdated version={} latest={}", b.version, b.latest_version));
            self.info(
                "the Aide plugin in DSH Desktop is out of date: the owner is reminded",
                &[("version", b.version.clone()), ("latest", b.latest_version.clone())],
            );
        } else if !b.outdated && o.outdated && b.state.as_known() == Some(BS::DSH_BRIDGE_STATE_RUNNING) {
            // Up to date again: the reminder is over; falling behind again is a new one.
            o = DshOutdated { version: b.version.clone(), latest: b.latest_version.clone(), ..Default::default() };
            save(&o, format!("up to date version={}", b.version));
        }
        if b.outdated
            && o.outdated
            && let Some(t) = crate::parse_go_time(&o.since)
        {
            b.outdated_since = buffa::MessageField::some(crate::checks::timestamp(t));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// TestNewerVersion.
    #[test]
    fn newer_version_cases() {
        for (a, b, want) in [
            ("0.4.0", "0.3.0", true),
            ("0.3.0", "0.4.0", false),
            ("0.4.0", "0.4.0", false),
            ("0.10.0", "0.9.9", true),
            ("1", "0.9", true),
            ("0.4", "0.4.0", false),
            ("0.4.1", "0.4", true),
            ("0.4.0-beta", "0.4.0", false), // "0-beta" is 0, as parseInt reads it
            ("v1.0", "0.9", false),         // "v1" is no number: 0
        ] {
            assert_eq!(newer_version(a, b), want, "{a} > {b}");
        }
    }
}

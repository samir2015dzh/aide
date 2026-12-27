//! `botdirections.go`: the owner's bot-to-bot directional permission policy
//! (工单 #257). Open by default (every direction allowed); the policy lists
//! only the directed pairs the owner turned off.

use crate::pb::{BotDirectionPolicy, Signed};
use crate::signed::verify_with;
use crate::{Error, Trust};

impl Trust {
    /// `VerifyBotDirections`: signed by one of the owner's trusted devices,
    /// for this owner.
    pub fn verify_bot_directions(&self, policy: &Signed, device_cert: &Signed) -> Result<BotDirectionPolicy, Error> {
        let (_, dev) = self.verify_device_cert(device_cert).map_err(|e| e.wrap("bot directions"))?;
        let p: BotDirectionPolicy = verify_with(policy, &dev).map_err(|e| e.wrap("bot directions"))?;
        if p.owner_id != self.owner_id() {
            return Err(Error::new("bot directions: wrong owner"));
        }
        if p.issued_at.as_option().is_none() {
            return Err(Error::new("bot directions: no issued_at"));
        }
        if p.disabled.len() > 2000 {
            return Err(Error::new("bot directions: more than 2000 disabled rules"));
        }
        if p.disabled.iter().any(|d| d.from_bot_key.trim().is_empty() || d.to_bot_key.trim().is_empty()) {
            return Err(Error::new("bot directions: empty bot key"));
        }
        Ok(p)
    }
}

/// `NormalizeBotKey`: a bot address or key in the one form directions are
/// matched in: "c_abc" → "c:c_abc", "c_abc/bot" → "c:c_abc/bot",
/// "m:m1/claude" as it is.
pub fn normalize_bot_key(k: &str) -> String {
    let k = k.trim();
    if k.is_empty() || k.starts_with("c:") || k.starts_with("m:") {
        return k.to_string();
    }
    if k.starts_with("c_") {
        return format!("c:{k}");
    }
    k.to_string()
}

/// `IsBotDirectionAllowed`: whether messages from one bot to another are
/// permitted under policy. No policy, or none disabled, allows every
/// direction (Aide's open default).
pub fn is_bot_direction_allowed(policy: Option<&BotDirectionPolicy>, from_bot_key: &str, to_bot_key: &str) -> bool {
    let Some(policy) = policy.filter(|p| !p.disabled.is_empty()) else { return true };
    let (from, to) = (normalize_bot_key(from_bot_key), normalize_bot_key(to_bot_key));
    if from.is_empty() || to.is_empty() {
        return true;
    }
    let (from_base, to_base) = (base_bot_key(&from), base_bot_key(&to));
    !policy.disabled.iter().any(|d| {
        let (df, dt) = (normalize_bot_key(&d.from_bot_key), normalize_bot_key(&d.to_bot_key));
        (df == from || df == from_base) && (dt == to || dt == to_base)
    })
}

/// An agent's key without the name under it ("c:c_abc/bot" → "c:c_abc").
fn base_bot_key(k: &str) -> &str {
    if k.starts_with("c:")
        && let Some(i) = k.find('/')
        && i > 0
    {
        return &k[..i];
    }
    k
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pb::BotDirection;

    // botdirections_test.go: open by default; a disabled direction is one way.
    #[test]
    fn directions() {
        assert!(is_bot_direction_allowed(None, "m:m1/claude", "m:m2/codex"));
        let p = BotDirectionPolicy {
            disabled: vec![BotDirection {
                from_bot_key: "m:m1/claude".into(),
                to_bot_key: "m:m2/codex".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(!is_bot_direction_allowed(Some(&p), "m:m1/claude", "m:m2/codex"));
        assert!(is_bot_direction_allowed(Some(&p), "m:m2/codex", "m:m1/claude"));
        assert_eq!(normalize_bot_key(" c_abc/bot "), "c:c_abc/bot");
    }
}

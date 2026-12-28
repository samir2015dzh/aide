//! `internal/brandenv`: the environment variables Aide takes, under the
//! names they have since the product was called Aide (AIDE_X) and, as
//! machines and containers set up before then have them, under the names
//! they had (docs/aide-rename.md). The new name wins when both are set.

/// The prefix since the rename.
pub const PREFIX: &str = "AIDE_";
/// The one before.
pub const OLD_PREFIX: &str = crate::legacy::ENV_PREFIX;

/// `Get`: AIDE_<name>, or the old name's if that is empty or unset.
pub fn get(name: &str) -> String {
    for p in [PREFIX, OLD_PREFIX] {
        if let Ok(v) = std::env::var(format!("{p}{name}"))
            && !v.is_empty()
        {
            return v;
        }
    }
    String::new()
}

/// `Both`: name=value under both names, for a process of ours to read
/// whichever it knows: one from before the rename reads only the old name.
pub fn both(name: &str, value: &str) -> [String; 2] {
    [format!("{PREFIX}{name}={value}"), format!("{OLD_PREFIX}{name}={value}")]
}

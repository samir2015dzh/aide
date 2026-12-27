//! `internal/brandenv`: AIDE_<name>, else the old name's prefix.

/// The old product's prefix (`legacy.EnvPrefix`).
pub const OLD_PREFIX: &str = "HERMESH_";
pub const PREFIX: &str = "AIDE_";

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

/// `envOr`.
pub fn or(name: &str, def: &str) -> String {
    let v = get(name);
    if v.is_empty() { def.to_string() } else { v }
}

/// `envBool`: strconv.ParseBool, false when it is not a bool.
pub fn bool(name: &str) -> bool {
    matches!(get(name).as_str(), "1" | "t" | "T" | "TRUE" | "true" | "True")
}

/// `envDuration`.
pub fn duration(name: &str, def: std::time::Duration) -> std::time::Duration {
    crate::gofmt::parse_duration(&get(name)).unwrap_or(def)
}

//! The relay's environment: AIDE_<name>, else the old name's
//! (`internal/brandenv`, in aide-base), and how the relay reads values.

pub use aide_base::brandenv::get;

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

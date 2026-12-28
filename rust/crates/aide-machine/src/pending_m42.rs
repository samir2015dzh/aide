//! Stand-ins for what M4.2 (accounts) ports, which M1.4's sessions call:
//! the agent's account a session starts with (`activeAccount`). M4.2
//! removes this file.

/// `activeAccount`: the account agent's new sessions run with; "" the
/// system default, the only one before M4.2.
pub(crate) fn active_account(_agent: &str) -> String {
    String::new()
}

//! `owner.go`'s relay connection: Run, dialing and keeping the relay, the
//! status. Not ported yet (O1.2): here is only the type `State` holds.

/// `relayDial`: a dial to the relay under way, which callers that come
/// meanwhile wait on (O1.2 fills it in).
pub(crate) struct RelayDial {}

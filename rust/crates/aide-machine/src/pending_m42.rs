//! Stand-ins for what M4.2 (accounts) ports, which M1.4's sessions call:
//! the agent's account a session starts with (`activeAccount`). M4.2
//! removes this file.

/// `activeAccount`: the account agent's new sessions run with; "" the
/// system default, the only one before M4.2.
pub(crate) fn active_account(_agent: &str) -> String {
    String::new()
}

/// `acknowledgeBurnForSession` (burnmonitor.go): the owner saw what
/// session id's turn spent (M4.2).
pub(crate) fn burn_ack(_id: &str) {}

/// `accountEnv` (agentaccounts.go): what agent's account gives its
/// processes (工单 #191); None: the system default, the only one before
/// M4.2.
pub(crate) fn account_env(_agent: &str, _account: &str) -> crate::Result<Option<Vec<String>>> {
    Ok(None)
}

/// `offTurnOutput` (burnmonitor.go): an event that spends tokens when it
/// comes between turns.
pub(crate) fn off_turn_output(_e: &aide_provider::Event) -> bool {
    false
}

/// `noteOffTurn` (burnmonitor.go): the session's agent spent tokens
/// between turns (its mu held).
pub(crate) fn note_off_turn(_st: &mut crate::sessions::LiveState, _now: std::time::SystemTime) {}

/// `signedIn` (agentaccounts.go): what a turn showed of the sign-in of
/// agent's account.
pub(crate) fn session_signed_in(_n: &crate::Machine, _agent: &str, _account: &str, _ok: bool, _why: &str) {}

#[allow(unused_imports)]
use aide_proto::aide::{machine::v1 as mv1, session::v1 as sv1};

// The calls of M4.2's, until it ports them (M1.5's dispatch calls them).
crate::services_m15::unported_rpcs! { "M4.2";
    unary rpc_start_agent_login(mv1::StartAgentLoginRequest) -> mv1::StartAgentLoginResponse;
    unary rpc_change_agent_account(mv1::ChangeAgentAccountRequest) -> mv1::ChangeAgentAccountResponse;
    unary rpc_update_agent(mv1::UpdateAgentRequest) -> mv1::UpdateAgentResponse;
}

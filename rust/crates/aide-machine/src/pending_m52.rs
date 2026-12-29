//! Stand-ins for what M5.2 (agyapp, agysessions.go) ports: the calls on
//! Antigravity's own sessions, which M1.5's dispatch calls. M5.2 removes
//! this file.

/// `agyapp.EstimateReferenceCost`: an Antigravity turn's cost by open
/// reference pricing; none before M5.2.
pub(crate) fn estimate_reference_cost(
    _model: &str,
    _uncached: u64,
    _cache_read: u64,
    _cache_write: u64,
    _output: u64,
) -> Option<f64> {
    None
}

#[allow(unused_imports)]
use aide_proto::aide::{machine::v1 as mv1, session::v1 as sv1};

// The calls of M5.2's, until it ports them (M1.5's dispatch calls them).
crate::services_m15::unported_rpcs! { "M5.2";
    unary rpc_get_session_stats(sv1::GetSessionStatsRequest) -> sv1::AntigravitySessionStats;
    unary rpc_list_antigravity_sessions(mv1::ListAntigravitySessionsRequest) -> mv1::ListAntigravitySessionsResponse;
    unary rpc_read_antigravity_session(mv1::ReadAntigravitySessionRequest) -> mv1::ReadAntigravitySessionResponse;
    unary rpc_search_antigravity_sessions(mv1::SearchAntigravitySessionsRequest) -> mv1::SearchAntigravitySessionsResponse;
}

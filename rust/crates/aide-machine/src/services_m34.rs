//! M3.4's calls: rescue, restart and handoff come with the second half of
//! the batch.

#[allow(unused_imports)]
use aide_proto::aide::session::v1 as sv1;

// The calls of M3.4's second half, until it ports them (M1.5's dispatch
// calls them).
crate::services_m15::unported_rpcs! { "M3.4";
    unary rpc_rescue_session(sv1::RescueSessionRequest) -> sv1::Session;
    unary rpc_restart_session(sv1::RestartSessionRequest) -> sv1::RestartSessionResponse;
    unary rpc_handoff_session(sv1::HandoffSessionRequest) -> sv1::HandoffSessionResponse;
}

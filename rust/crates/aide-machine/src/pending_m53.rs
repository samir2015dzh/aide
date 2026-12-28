//! Stand-ins for what M5.3 (dshtidy.go) ports, which M1.4's sessions
//! call: a DSH session an agent dispatched is archived once the agent read
//! its result back (工单 #317). M5.3 removes this file.

use aide_proto::aide::session::v1::Session;

use crate::sessionmeta::ReceiptMeta;
use crate::sessions::{LiveState, Principal, Sessions};
use crate::store::SessionRow;

/// `noteResultRead`: p read sess's result (Get).
pub(crate) fn note_result_read(_s: &Sessions, _p: &Principal, _sess: &Session) {}

/// `awaitsReadBack`: the session waits for its receipt's agent to read its
/// result back, to be archived (its mu held).
pub(crate) fn awaits_read_back(_st: &LiveState, _r: &ReceiptMeta) -> bool {
    false
}

/// `dshDispatched`: r is a DSH session an agent dispatched.
pub(crate) fn dsh_dispatched(_r: &SessionRow) -> bool {
    false
}

/// `dshArchiveKey` and `dshArchiveValue` (dsharchive.go): the note that
/// DSH Desktop's sidebar is to archive (or unarchive) the session of ref,
/// when its plugin next answers.
pub(crate) fn dsh_archive_key(r#ref: &str) -> String {
    format!("dsh-archive/{}", r#ref)
}

pub(crate) fn dsh_archive_value(archived: bool) -> &'static [u8] {
    if archived { b"1" } else { b"0" }
}

/// `sessionProject`'s bridge part (dshinstall.go): the bridge project a
/// DSH session goes on in, made for its folder; none before M5.3.
pub(crate) fn bridge_project(_s: &Sessions, _worktree: &str) -> crate::Result<Option<crate::store::Project>> {
    Ok(None)
}

/// `noteDSHShell` (dshshell.go): the agent's conversation ref of a DSH
/// shell, noted as it starts (made: a new one).
pub(crate) fn note_dsh_shell(_s: &Sessions, _agent: &str, _ref: &str, _made: bool) {}

#[allow(unused_imports)]
use aide_proto::aide::{machine::v1 as mv1, session::v1 as sv1};

// The calls of M5.3's, until it ports them (M1.5's dispatch calls them).
crate::services_m15::unported_rpcs! { "M5.3";
    unary rpc_machine_list_dsh_sessions(mv1::ListDSHSessionsRequest) -> mv1::ListDSHSessionsResponse;
    unary rpc_machine_read_dsh_session(mv1::ReadDSHSessionRequest) -> mv1::ReadDSHSessionResponse;
    unary rpc_machine_send_dsh_message(mv1::SendDSHMessageRequest) -> mv1::SendDSHMessageResponse;
    unary rpc_machine_dsh_session_options(mv1::DSHSessionOptionsRequest) -> mv1::DSHSessionOptionsResponse;
    unary rpc_list_dsh_sessions(mv1::ListDSHSessionsRequest) -> mv1::ListDSHSessionsResponse;
    unary rpc_read_dsh_session(mv1::ReadDSHSessionRequest) -> mv1::ReadDSHSessionResponse;
    unary rpc_dsh_session_options(mv1::DSHSessionOptionsRequest) -> mv1::DSHSessionOptionsResponse;
    unary rpc_set_dsh_takeover(mv1::SetDSHTakeoverRequest) -> mv1::SetDSHTakeoverResponse;
    unary rpc_send_dsh_message(mv1::SendDSHMessageRequest) -> mv1::SendDSHMessageResponse;
    unary rpc_interrupt_dsh_session(mv1::InterruptDSHSessionRequest) -> mv1::InterruptDSHSessionResponse;
    unary rpc_prepare_dsh_bridge(mv1::PrepareDSHBridgeRequest) -> mv1::PrepareDSHBridgeResponse;
    unary rpc_install_dsh_bridge(mv1::InstallDSHBridgeRequest) -> mv1::InstallDSHBridgeResponse;
}

/// `dshOf` (dshmail.go): DSH's id of the session a message to this
/// machine names; "" (none) before M5.3 ports DSH's mail.
pub(crate) fn dsh_of(_n: &crate::Machine, _session: &str) -> String {
    String::new()
}

/// `deliverDSHLetter` (dshmail.go): before M5.3 a message to a DSH session
/// is refused, said so to its sender.
pub(crate) fn deliver_dsh_letter() -> crate::Error {
    crate::cerr(
        connectrpc::ErrorCode::FailedPrecondition,
        "messages to DSH sessions are not in this aided yet (工单 #320 M5.3)",
    )
}

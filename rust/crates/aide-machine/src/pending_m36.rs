//! Stand-ins for what M3.6 (news, receipts, messages) ports, which M1.4's
//! sessions call: the notices of a project's change the sessions send
//! their watchers (`Sessions.changes().project`), and a receipt's
//! recipient's new state (`receiptDelivered`, receipts277.go). M3.6 removes
//! this file.

use aide_proto::aide::session::v1::receipt_recipient::State;

use crate::sessions::Sessions;

/// `Sessions.changes().project(id)`: the watchers are told project id
/// changed (M1.5's Stream and M3.7's sessionlist listen).
pub(crate) fn project_changed(_id: &str) {}

/// `receiptDelivered`: the recipient of session id's last receipt message
/// msg is now in state.
pub(crate) fn receipt_delivered(
    _s: &Sessions,
    _id: &str,
    _msg: &str,
    _state: State,
    _reason: &str,
    _redirected_from: &str,
    _name: &str,
) {
}

/// `insights` (insights.go): a session's review, made as it is archived
/// and kept (M3.6).
pub(crate) fn insights(_s: &Sessions, _r: &crate::store::SessionRow) {}

/// The rest of the notice hook (machine.go): what M3.5 and M3.6 do with a
/// session's notice (automation runs, the owner's notices, news, rooms,
/// usage notes); oc is the receipt's output check.
pub(crate) fn notice(
    _s: &Sessions,
    _ns: &crate::sessions::NoticeSession,
    _e: &aide_proto::aide::session::v1::SessionEvent,
    _oc: Option<aide_proto::aide::session::v1::OutputCheck>,
) {
}

#[allow(unused_imports)]
use aide_proto::aide::{machine::v1 as mv1, session::v1 as sv1};

// The calls of M3.6's, until it ports them (M1.5's dispatch calls them).
crate::services_m15::unported_rpcs! { "M3.6";
    unary rpc_get_session_insights(sv1::GetSessionInsightsRequest) -> sv1::SessionInsights;
    unary rpc_get_session_pull_request(sv1::GetSessionPullRequestRequest) -> sv1::SessionPullRequest;
    stream rpc_watch(mv1::WatchRequest) -> mv1::WatchResponse;
    unary rpc_pull_work(mv1::PullWorkRequest) -> mv1::PullWorkResponse;
}

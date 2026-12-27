//! `push.go: push targets and notices`.

use std::sync::Arc;

use aide_proto::aide::relay::v1::*;
use connectrpc::{ConnectError, ServiceStream};

use crate::rpc::Call;
use crate::server::Server;

pub(crate) async fn notify(_s: &Arc<Server>, _c: &Call, _req: NotifyRequest) -> Result<NotifyResponse, ConnectError> {
    Err(ConnectError::unimplemented("not yet"))
}

pub(crate) async fn register_push(
    _s: &Arc<Server>,
    _c: &Call,
    _req: RegisterPushRequest,
) -> Result<RegisterPushResponse, ConnectError> {
    Err(ConnectError::unimplemented("not yet"))
}

/// How many notices a machine sends a minute, at most.
pub const NOTICES_PER_MINUTE: usize = 60;

/// `pushTargets` as the machines are sent them.
pub(crate) fn push_targets_message(_s: &Server, _t: &crate::server::Tenant) -> PushTargets {
    PushTargets::default()
}

//! `botdirections.go: which bots may message which`.

use std::sync::Arc;

use aide_proto::aide::relay::v1::*;
use connectrpc::{ConnectError, ServiceStream};

use crate::rpc::Call;
use crate::server::Server;

pub(crate) async fn get_bot_directions(
    _s: &Arc<Server>,
    _c: &Call,
    _req: GetBotDirectionsRequest,
) -> Result<GetBotDirectionsResponse, ConnectError> {
    Err(ConnectError::unimplemented("not yet"))
}

pub(crate) async fn publish_bot_directions(
    _s: &Arc<Server>,
    _c: &Call,
    _req: PublishBotDirectionsRequest,
) -> Result<PublishBotDirectionsResponse, ConnectError> {
    Err(ConnectError::unimplemented("not yet"))
}

pub(crate) async fn message_status(
    _s: &Arc<Server>,
    _c: &Call,
    _req: MessageStatusRequest,
) -> Result<MessageStatusResponse, ConnectError> {
    Err(ConnectError::unimplemented("not yet"))
}

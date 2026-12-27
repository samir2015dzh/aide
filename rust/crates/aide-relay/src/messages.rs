//! `messages.go: the post office (inboxes, contacts, cards, boundaries)`.

use std::sync::Arc;

use aide_proto::aide::relay::v1::*;
use connectrpc::{ConnectError, ServiceStream};

use crate::rpc::Call;
use crate::server::Server;

pub(crate) async fn room_waiting(
    _s: &Arc<Server>,
    _c: &Call,
    _req: RoomWaitingRequest,
) -> Result<RoomWaitingResponse, ConnectError> {
    Err(ConnectError::unimplemented("not yet"))
}

pub(crate) async fn publish_cards(
    _s: &Arc<Server>,
    _c: &Call,
    _req: PublishCardsRequest,
) -> Result<PublishCardsResponse, ConnectError> {
    Err(ConnectError::unimplemented("not yet"))
}

pub(crate) async fn publish_boundary_policy(
    _s: &Arc<Server>,
    _c: &Call,
    _req: PublishBoundaryPolicyRequest,
) -> Result<PublishBoundaryPolicyResponse, ConnectError> {
    Err(ConnectError::unimplemented("not yet"))
}

pub(crate) async fn register(
    _s: &Arc<Server>,
    _c: &Call,
    _req: RegisterInboxRequest,
) -> Result<RegisterInboxResponse, ConnectError> {
    Err(ConnectError::unimplemented("not yet"))
}

pub(crate) async fn contacts(
    _s: &Arc<Server>,
    _c: &Call,
    _req: ContactsRequest,
) -> Result<ContactsResponse, ConnectError> {
    Err(ConnectError::unimplemented("not yet"))
}

pub(crate) async fn send(
    _s: &Arc<Server>,
    _c: &Call,
    _req: SendSealedRequest,
) -> Result<SendSealedResponse, ConnectError> {
    Err(ConnectError::unimplemented("not yet"))
}

pub(crate) async fn fetch(
    _s: &Arc<Server>,
    _c: &Call,
    _req: FetchMessagesRequest,
) -> Result<FetchMessagesResponse, ConnectError> {
    Err(ConnectError::unimplemented("not yet"))
}

pub(crate) async fn take(
    _s: &Arc<Server>,
    _c: &Call,
    _req: TakeMessagesRequest,
) -> Result<TakeMessagesResponse, ConnectError> {
    Err(ConnectError::unimplemented("not yet"))
}

pub(crate) async fn ack(
    _s: &Arc<Server>,
    _c: &Call,
    _req: AckMessagesRequest,
) -> Result<AckMessagesResponse, ConnectError> {
    Err(ConnectError::unimplemented("not yet"))
}

pub(crate) async fn watch(
    _s: &Arc<Server>,
    _c: &Call,
    _req: WatchInboxRequest,
) -> Result<ServiceStream<WatchInboxResponse>, ConnectError> {
    Err(ConnectError::unimplemented("not yet"))
}

pub(crate) async fn status(
    _s: &Arc<Server>,
    _c: &Call,
    _req: MessageStatusRequest,
) -> Result<MessageStatusResponse, ConnectError> {
    Err(ConnectError::unimplemented("not yet"))
}

pub const MESSAGES_PER_MINUTE: usize = 60;
pub const PAIR_PER_HOUR: usize = 30;

/// `dropInboxes`: the inboxes of revoked agents and removed machines go,
/// with what waits in them.
pub(crate) fn drop_inboxes(_s: &Server, _t: &crate::server::Tenant, _clients: &[String], _machines: &[String]) {}

/// `InboxWaiting`: how many messages wait in an inbox.
pub(crate) fn inbox_waiting(_s: &Server, _inbox: &str) -> usize {
    0
}

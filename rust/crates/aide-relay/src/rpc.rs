//! The relay's Connect services (`relayv1connect`): each call goes to the
//! function of the module that keeps what Go keeps in the file of that name
//! (services.go → services, account.go → account, …), with who called.
// The traits return `impl Future + Send`; these `async fn`s are that, and
// clippy reads them as refining it.
#![allow(refining_impl_trait)]

use std::sync::Arc;

use aide_proto::aide::relay::v1::*;
use connectrpc::{ConnectError, RequestContext, Response, ServiceRequest, ServiceResult, ServiceStream};

use crate::server::{Peer, Server};

/// Who a call came from: the peer on a control stream, or (public calls) the
/// address it came from.
pub(crate) struct Call {
    peer: Option<Arc<Peer>>,
    pub remote: String,
}

impl Call {
    fn of(ctx: &RequestContext) -> Call {
        let peer = ctx.extensions().get::<crate::control::PeerCtx>().map(|p| p.0.clone());
        let remote = ctx.extensions().get::<RemoteAddr>().map(|r| r.0.clone()).unwrap_or_default();
        Call { peer, remote }
    }

    /// A control call of p's, as a test makes it.
    #[cfg(test)]
    pub fn of_peer(p: Arc<Peer>) -> Call {
        Call { peer: Some(p), remote: String::new() }
    }

    /// A public call from remote, as a test makes it.
    #[cfg(test)]
    pub fn public(remote: &str) -> Call {
        Call { peer: None, remote: remote.into() }
    }

    /// The peer of a control call (every control call has one).
    pub fn peer(&self) -> &Arc<Peer> {
        self.peer.as_ref().expect("a control call's peer")
    }
}

/// The address a public call came from, in its request's extensions.
#[derive(Clone)]
pub(crate) struct RemoteAddr(pub String);

/// `errf`: a Connect error with a message.
pub(crate) fn errf(code: connectrpc::ErrorCode, msg: impl Into<String>) -> ConnectError {
    ConnectError::new(code, msg)
}

/// What connect-go makes of an error that is not a Connect one.
pub(crate) fn unknown(e: impl std::fmt::Display) -> ConnectError {
    ConnectError::new(connectrpc::ErrorCode::Unknown, e.to_string())
}

pub(crate) struct PublicSvc(pub Arc<Server>);
pub(crate) struct MachineSvc(pub Arc<Server>);
pub(crate) struct ClientSvc(pub Arc<Server>);
pub(crate) struct OwnerSvc(pub Arc<Server>);
pub(crate) struct MessageSvc(pub Arc<Server>);
pub(crate) struct HookSvc(pub Arc<Server>);

impl RelayPublicService for PublicSvc {
    async fn get_info(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, GetInfoRequest>,
    ) -> ServiceResult<GetInfoResponse> {
        Response::ok(crate::services::get_info(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn ack_erase(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, AckEraseRequest>,
    ) -> ServiceResult<AckEraseResponse> {
        Response::ok(crate::services::ack_erase(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn set_up(&self, ctx: RequestContext, req: ServiceRequest<'_, SetUpRequest>) -> ServiceResult<LogInResponse> {
        Response::ok(crate::account::set_up(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn log_in(&self, ctx: RequestContext, req: ServiceRequest<'_, LogInRequest>) -> ServiceResult<LogInResponse> {
        Response::ok(crate::account::log_in(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
}

impl MachineControlService for MachineSvc {
    async fn report_status(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, ReportStatusRequest>,
    ) -> ServiceResult<ReportStatusResponse> {
        Response::ok(crate::services::machine_report_status(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn watch_updates(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, WatchUpdatesRequest>,
    ) -> ServiceResult<ServiceStream<MachineUpdate>> {
        Response::ok(crate::services::machine_watch_updates(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn leave(&self, ctx: RequestContext, req: ServiceRequest<'_, LeaveRequest>) -> ServiceResult<LeaveResponse> {
        Response::ok(crate::services::machine_leave(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn notify(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, NotifyRequest>,
    ) -> ServiceResult<NotifyResponse> {
        Response::ok(crate::push::notify(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn get_screen_servers(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, GetScreenServersRequest>,
    ) -> ServiceResult<GetScreenServersResponse> {
        Response::ok(
            crate::services::machine_get_screen_servers(&self.0, &Call::of(&ctx), req.to_owned_message()).await?,
        )
    }
}

impl ClientControlService for ClientSvc {
    async fn who_am_i(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, WhoAmIRequest>,
    ) -> ServiceResult<WhoAmIResponse> {
        Response::ok(crate::services::client_who_am_i(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn list_machines(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, ListMachinesRequest>,
    ) -> ServiceResult<ListMachinesResponse> {
        Response::ok(crate::services::client_list_machines(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn get_latest_grant(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, GetLatestGrantRequest>,
    ) -> ServiceResult<GetLatestGrantResponse> {
        Response::ok(crate::services::client_get_latest_grant(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
}

impl OwnerControlService for OwnerSvc {
    async fn room_waiting(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, RoomWaitingRequest>,
    ) -> ServiceResult<RoomWaitingResponse> {
        Response::ok(crate::messages::room_waiting(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn sign(&self, ctx: RequestContext, req: ServiceRequest<'_, SignRequest>) -> ServiceResult<SignResponse> {
        Response::ok(crate::account::sign(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn list_machines(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, ListMachinesRequest>,
    ) -> ServiceResult<ListMachinesResponse> {
        Response::ok(crate::services::owner_list_machines(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn list_clients(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, ListClientsRequest>,
    ) -> ServiceResult<ListClientsResponse> {
        Response::ok(crate::services::owner_list_clients(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn watch_owner(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, WatchOwnerRequest>,
    ) -> ServiceResult<ServiceStream<OwnerUpdate>> {
        Response::ok(crate::ownerwatch::watch_owner(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn publish_grant(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, PublishGrantRequest>,
    ) -> ServiceResult<PublishGrantResponse> {
        Response::ok(crate::services::owner_publish_grant(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn publish_machine_cert(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, PublishMachineCertRequest>,
    ) -> ServiceResult<PublishMachineCertResponse> {
        Response::ok(
            crate::services::owner_publish_machine_cert(&self.0, &Call::of(&ctx), req.to_owned_message()).await?,
        )
    }
    async fn revoke(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, RevokeRequest>,
    ) -> ServiceResult<RevokeResponse> {
        Response::ok(crate::services::owner_revoke(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn get_login(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, GetLoginRequest>,
    ) -> ServiceResult<GetLoginResponse> {
        Response::ok(crate::account::get_login(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn set_login(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, SetLoginRequest>,
    ) -> ServiceResult<SetLoginResponse> {
        Response::ok(crate::account::set_login(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn list_devices(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, ListDevicesRequest>,
    ) -> ServiceResult<ListDevicesResponse> {
        Response::ok(crate::account::list_devices(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn remove_device(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, RemoveDeviceRequest>,
    ) -> ServiceResult<RemoveDeviceResponse> {
        Response::ok(crate::account::remove_device(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn erase_owner(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, EraseOwnerRequest>,
    ) -> ServiceResult<EraseOwnerResponse> {
        Response::ok(crate::services::owner_erase_owner(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn get_account(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, GetAccountRequest>,
    ) -> ServiceResult<GetAccountResponse> {
        Response::ok(crate::services::owner_get_account(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn get_mcp(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, GetMCPRequest>,
    ) -> ServiceResult<GetMCPResponse> {
        Response::ok(crate::services::owner_get_mcp(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn register_push(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, RegisterPushRequest>,
    ) -> ServiceResult<RegisterPushResponse> {
        Response::ok(crate::push::register_push(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn publish_cards(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, PublishCardsRequest>,
    ) -> ServiceResult<PublishCardsResponse> {
        Response::ok(crate::messages::publish_cards(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn publish_boundary_policy(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, PublishBoundaryPolicyRequest>,
    ) -> ServiceResult<PublishBoundaryPolicyResponse> {
        Response::ok(crate::messages::publish_boundary_policy(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn list_wakes(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, ListWakesRequest>,
    ) -> ServiceResult<ListWakesResponse> {
        Response::ok(crate::doorbells::list_wakes(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn set_wake(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, SetWakeRequest>,
    ) -> ServiceResult<SetWakeResponse> {
        Response::ok(crate::doorbells::set_wake(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn check_wake(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, CheckWakeRequest>,
    ) -> ServiceResult<CheckWakeResponse> {
        Response::ok(crate::doorbells::check_wake(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn clear_wake(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, ClearWakeRequest>,
    ) -> ServiceResult<ClearWakeResponse> {
        Response::ok(crate::doorbells::clear_wake(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn open_wake_link(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, OpenWakeLinkRequest>,
    ) -> ServiceResult<OpenWakeLinkResponse> {
        Response::ok(crate::doorbells::open_wake_link(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn list_wake_requests(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, ListWakeRequestsRequest>,
    ) -> ServiceResult<ListWakeRequestsResponse> {
        Response::ok(crate::doorbells::list_wake_requests(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn get_screen_servers(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, GetScreenServersRequest>,
    ) -> ServiceResult<GetScreenServersResponse> {
        Response::ok(crate::services::owner_get_screen_servers(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn list_personas(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, ListPersonasRequest>,
    ) -> ServiceResult<ListPersonasResponse> {
        Response::ok(crate::personas::list_personas(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn save_persona(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, SavePersonaRequest>,
    ) -> ServiceResult<SavePersonaResponse> {
        Response::ok(crate::personas::save_persona(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn delete_persona(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, DeletePersonaRequest>,
    ) -> ServiceResult<DeletePersonaResponse> {
        Response::ok(crate::personas::delete_persona(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn bind_persona_session(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, BindPersonaSessionRequest>,
    ) -> ServiceResult<BindPersonaSessionResponse> {
        Response::ok(crate::personas::bind_persona_session(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn get_bot_directions(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, GetBotDirectionsRequest>,
    ) -> ServiceResult<GetBotDirectionsResponse> {
        Response::ok(crate::botdirections::get_bot_directions(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn publish_bot_directions(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, PublishBotDirectionsRequest>,
    ) -> ServiceResult<PublishBotDirectionsResponse> {
        Response::ok(
            crate::botdirections::publish_bot_directions(&self.0, &Call::of(&ctx), req.to_owned_message()).await?,
        )
    }
    async fn message_status(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, MessageStatusRequest>,
    ) -> ServiceResult<MessageStatusResponse> {
        Response::ok(crate::botdirections::message_status(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
}

impl MessageService for MessageSvc {
    async fn register(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, RegisterInboxRequest>,
    ) -> ServiceResult<RegisterInboxResponse> {
        Response::ok(crate::messages::register(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn contacts(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, ContactsRequest>,
    ) -> ServiceResult<ContactsResponse> {
        Response::ok(crate::messages::contacts(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn send(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, SendSealedRequest>,
    ) -> ServiceResult<SendSealedResponse> {
        Response::ok(crate::messages::send(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn fetch(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, FetchMessagesRequest>,
    ) -> ServiceResult<FetchMessagesResponse> {
        Response::ok(crate::messages::fetch(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn take(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, TakeMessagesRequest>,
    ) -> ServiceResult<TakeMessagesResponse> {
        Response::ok(crate::messages::take(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn ack(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, AckMessagesRequest>,
    ) -> ServiceResult<AckMessagesResponse> {
        Response::ok(crate::messages::ack(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn watch(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, WatchInboxRequest>,
    ) -> ServiceResult<ServiceStream<WatchInboxResponse>> {
        Response::ok(crate::messages::watch(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn status(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, MessageStatusRequest>,
    ) -> ServiceResult<MessageStatusResponse> {
        Response::ok(crate::messages::status(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn wake_link(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, WakeLinkRequest>,
    ) -> ServiceResult<WakeLinkResponse> {
        Response::ok(crate::doorbells::message_wake_link(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
}

impl HookService for HookSvc {
    async fn register_hook(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, RegisterHookRequest>,
    ) -> ServiceResult<RegisterHookResponse> {
        Response::ok(crate::hooks::register_hook(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn remove_hook(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, RemoveHookRequest>,
    ) -> ServiceResult<RemoveHookResponse> {
        Response::ok(crate::hooks::remove_hook(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn test_hook(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, TestHookRequest>,
    ) -> ServiceResult<TestHookResponse> {
        Response::ok(crate::hooks::test_hook(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
    async fn list_hook_deliveries(
        &self,
        ctx: RequestContext,
        req: ServiceRequest<'_, ListHookDeliveriesRequest>,
    ) -> ServiceResult<ListHookDeliveriesResponse> {
        Response::ok(crate::hooks::list_hook_deliveries(&self.0, &Call::of(&ctx), req.to_owned_message()).await?)
    }
}

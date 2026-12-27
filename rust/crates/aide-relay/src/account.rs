//! `account.go: the account, setting up and logging in, signing for the owner's devices`.

use std::sync::Arc;

use aide_proto::aide::relay::v1::*;
use connectrpc::{ConnectError, ServiceStream};

use crate::rpc::Call;
use crate::server::Server;

pub(crate) async fn set_up(_s: &Arc<Server>, _c: &Call, _req: SetUpRequest) -> Result<LogInResponse, ConnectError> {
    Err(ConnectError::unimplemented("not yet"))
}

pub(crate) async fn log_in(_s: &Arc<Server>, _c: &Call, _req: LogInRequest) -> Result<LogInResponse, ConnectError> {
    Err(ConnectError::unimplemented("not yet"))
}

pub(crate) async fn sign(_s: &Arc<Server>, _c: &Call, _req: SignRequest) -> Result<SignResponse, ConnectError> {
    Err(ConnectError::unimplemented("not yet"))
}

pub(crate) async fn get_login(
    _s: &Arc<Server>,
    _c: &Call,
    _req: GetLoginRequest,
) -> Result<GetLoginResponse, ConnectError> {
    Err(ConnectError::unimplemented("not yet"))
}

pub(crate) async fn set_login(
    _s: &Arc<Server>,
    _c: &Call,
    _req: SetLoginRequest,
) -> Result<SetLoginResponse, ConnectError> {
    Err(ConnectError::unimplemented("not yet"))
}

pub(crate) async fn list_devices(
    _s: &Arc<Server>,
    _c: &Call,
    _req: ListDevicesRequest,
) -> Result<ListDevicesResponse, ConnectError> {
    Err(ConnectError::unimplemented("not yet"))
}

pub(crate) async fn remove_device(
    _s: &Arc<Server>,
    _c: &Call,
    _req: RemoveDeviceRequest,
) -> Result<RemoveDeviceResponse, ConnectError> {
    Err(ConnectError::unimplemented("not yet"))
}

pub const LOGINS_PER_MINUTE: usize = 20;

/// The account's run of wrong passwords (`loginGuard`).
#[derive(Default)]
pub(crate) struct LoginGuard {}

/// The setup code ("" once set up).
pub(crate) fn setup_code(_s: &Server) -> Result<String, String> {
    Ok(String::new())
}

/// `devices`: the owner's devices, as ListDevices lists them.
pub(crate) fn devices(_s: &Server, _t: &crate::server::Tenant) -> Result<ListDevicesResponse, ConnectError> {
    Ok(ListDevicesResponse::default())
}

//! `personas.go: the owner's personas`.

use std::sync::Arc;

use aide_proto::aide::relay::v1::*;
use connectrpc::{ConnectError, ServiceStream};

use crate::rpc::Call;
use crate::server::Server;

pub(crate) async fn list_personas(
    _s: &Arc<Server>,
    _c: &Call,
    _req: ListPersonasRequest,
) -> Result<ListPersonasResponse, ConnectError> {
    Err(ConnectError::unimplemented("not yet"))
}

pub(crate) async fn save_persona(
    _s: &Arc<Server>,
    _c: &Call,
    _req: SavePersonaRequest,
) -> Result<SavePersonaResponse, ConnectError> {
    Err(ConnectError::unimplemented("not yet"))
}

pub(crate) async fn delete_persona(
    _s: &Arc<Server>,
    _c: &Call,
    _req: DeletePersonaRequest,
) -> Result<DeletePersonaResponse, ConnectError> {
    Err(ConnectError::unimplemented("not yet"))
}

pub(crate) async fn bind_persona_session(
    _s: &Arc<Server>,
    _c: &Call,
    _req: BindPersonaSessionRequest,
) -> Result<BindPersonaSessionResponse, ConnectError> {
    Err(ConnectError::unimplemented("not yet"))
}

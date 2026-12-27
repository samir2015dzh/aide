//! A control stream: HTTP/2 (prior knowledge) with the Connect services of
//! the peer's role (`ServeControl`, `controlMux`). The services come in
//! stage 3; an unknown call is answered as Connect answers one.

use std::convert::Infallible;
use std::sync::Arc;
use std::time::SystemTime;

use aide_proto::aide::relay::v1::Role;
use bytes::Bytes;
use connectrpc::{ConnectRpcService, Limits, Router};
use http::{Request, Response, StatusCode};
use http_body_util::{Either, Full};
use hyper::body::Incoming;
use hyper_util::rt::{TokioExecutor, TokioIo};
use tower_service::Service;

use crate::limits::{MAX_CONTROL_CALL, MAX_CONTROL_CALLS};
use crate::server::{Peer, Server, grant_expired};

/// The peer a call came from, in its request's extensions.
#[derive(Clone)]
#[allow(dead_code)] // read by the services (stage 3)
pub(crate) struct PeerCtx(pub Arc<Peer>);

/// The services a peer of role may call.
fn router(_s: &Arc<Server>, _role: Role) -> Router {
    Router::new()
}

type Body = Either<connectrpc::ConnectRpcBody, Full<Bytes>>;

/// `checkClientLive`: an agent whose grant expired or was revoked since it
/// was admitted is refused, and its connection closed.
fn client_refused(s: &Server, p: &Peer) -> Option<Response<Body>> {
    if p.role != Role::ROLE_CLIENT {
        return None;
    }
    if !grant_expired(&p.subject, SystemTime::now()) && s.check_not_revoked(&p.t, &p.subject).is_ok() {
        return None;
    }
    p.sess.close();
    let mut r = Response::new(Either::Right(Full::new(Bytes::from_static(
        br#"{"code":"permission_denied","message":"grant expired or revoked"}"#,
    ))));
    *r.status_mut() = StatusCode::FORBIDDEN;
    r.headers_mut().insert(http::header::CONTENT_TYPE, http::HeaderValue::from_static("application/json"));
    Some(r)
}

pub(crate) async fn serve(s: Arc<Server>, p: Arc<Peer>, st: aide_yamux::Stream) {
    let limits = Limits::default().with_max_request_body_size(MAX_CONTROL_CALL).with_max_message_size(MAX_CONTROL_CALL);
    let svc = ConnectRpcService::new(router(&s, p.role)).with_limits(limits);
    let service = hyper::service::service_fn(move |mut req: Request<Incoming>| {
        let (s, p, mut svc) = (s.clone(), p.clone(), svc.clone());
        async move {
            if let Some(r) = client_refused(&s, &p) {
                return Ok::<_, Infallible>(r);
            }
            req.extensions_mut().insert(PeerCtx(p));
            let r = match svc.call(req).await {
                Ok(r) => r,
                Err(e) => match e {},
            };
            Ok(r.map(Either::Left))
        }
    });
    let _ = hyper::server::conn::http2::Builder::new(TokioExecutor::new())
        .max_concurrent_streams(MAX_CONTROL_CALLS)
        .serve_connection(TokioIo::new(st), service)
        .await;
}

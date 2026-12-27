//! `limitCalls`: a call whose request is larger than the most it may be is
//! refused as it is read, with the reason the apps have words for
//! (`relay_too_big`), once in the log a minute for whoever sent it.

use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll};

use bytes::Bytes;
use connectrpc::{ConnectError, ConnectRpcBody, ConnectRpcService, ErrorDetail};
use http::{Request, Response};
use http_body::{Body, Frame};
use tower_service::Service;

use crate::limits::REASON_TOO_BIG;
use crate::server::Server;

/// A request body that fails once more than `left` bytes came, noting it.
pub(crate) struct Limited<B> {
    inner: B,
    left: i64,
    hit: Arc<AtomicBool>,
}

impl<B> Body for Limited<B>
where
    B: Body<Data = Bytes> + Unpin,
    B::Error: std::error::Error + Send + Sync + 'static,
{
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        let this = &mut *self;
        if this.hit.load(Ordering::Relaxed) {
            return Poll::Ready(Some(Err(std::io::Error::other("request too large"))));
        }
        match Pin::new(&mut this.inner).poll_frame(cx) {
            Poll::Ready(Some(Ok(f))) => {
                if let Some(d) = f.data_ref() {
                    this.left -= d.len() as i64;
                    if this.left < 0 {
                        this.hit.store(true, Ordering::Relaxed);
                        return Poll::Ready(Some(Err(std::io::Error::other("request too large"))));
                    }
                }
                Poll::Ready(Some(Ok(f)))
            }
            Poll::Ready(Some(Err(e))) => Poll::Ready(Some(Err(std::io::Error::other(e)))),
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> http_body::SizeHint {
        self.inner.size_hint()
    }
}

/// Calls svc with req's body limited to most bytes; a request larger than
/// that is answered `resource_exhausted` with reason `relay_too_big`, and
/// logged (as `refused`) for who.
pub(crate) async fn call<D, B>(
    s: &Server,
    who: &str,
    most: usize,
    svc: &mut ConnectRpcService<D>,
    req: Request<B>,
) -> Response<ConnectRpcBody>
where
    D: connectrpc::Dispatcher,
    B: Body<Data = Bytes> + Send + Unpin + 'static,
    B::Error: std::error::Error + Send + Sync + 'static,
{
    let hit = Arc::new(AtomicBool::new(false));
    let headers = req.headers().clone();
    let path = req.uri().path().to_string();
    let req = req.map(|inner| Limited { inner, left: most as i64, hit: hit.clone() });
    let r = match svc.call(req).await {
        Ok(r) => r,
        Err(e) => match e {},
    };
    if !hit.load(Ordering::Relaxed) {
        return r;
    }
    s.refused(
        "too_big",
        who,
        "call refused: its request is too large",
        vec![("call", path), ("most", most.to_string())],
    );
    too_big(most).into_http_response(&headers)
}

/// The error a too-large call is answered with (`reason.New`).
pub(crate) fn too_big(most: usize) -> ConnectError {
    use aide_proto::aide::local::v1::ErrorReason;
    let reason = ErrorReason { reason: REASON_TOO_BIG.into(), ..Default::default() };
    ConnectError::resource_exhausted(format!("too large for the server: at most {} MiB", most >> 20))
        .with_detail(ErrorDetail::from_message("aide.local.v1.ErrorReason", &reason))
}

//! `--debug-addr` of the relay and aided: /metrics (Go's metrics.Serve,
//! without its pprof).

use std::convert::Infallible;

use bytes::Bytes;
use http_body_util::Full;
use tokio::net::TcpListener;

/// `net.Listen("tcp", addr)`: Go's ":port" is every interface.
pub async fn listen(addr: &str) -> Result<TcpListener, String> {
    let a = if addr.starts_with(':') { format!("[::]{addr}") } else { addr.to_string() };
    match TcpListener::bind(&a).await {
        Ok(l) => Ok(l),
        // No IPv6 here: every IPv4 interface.
        Err(_) if addr.starts_with(':') => {
            TcpListener::bind(format!("0.0.0.0{addr}")).await.map_err(|e| format!("listen tcp {addr}: {e}"))
        }
        Err(e) => Err(format!("listen tcp {addr}: {e}")),
    }
}

/// Serves /metrics on addr (a loopback address). It returns what stopped
/// it.
pub async fn serve(addr: &str) -> String {
    let ln = match listen(addr).await {
        Ok(l) => l,
        Err(e) => return e,
    };
    loop {
        let (tcp, _) = match ln.accept().await {
            Ok(c) => c,
            Err(e) => return e.to_string(),
        };
        tokio::spawn(async move {
            let svc = hyper::service::service_fn(|req: http::Request<hyper::body::Incoming>| async move {
                let resp = if req.uri().path() == "/metrics" {
                    http::Response::builder()
                        .header("content-type", "text/plain; version=0.0.4")
                        .body(Full::new(Bytes::from(aide_base::metrics::DEFAULT.write_prometheus())))
                } else {
                    http::Response::builder()
                        .status(404)
                        .header("content-type", "text/plain; charset=utf-8")
                        .body(Full::new(Bytes::from_static(b"404 page not found\n")))
                };
                Ok::<_, Infallible>(resp.expect("a response"))
            });
            let _ = hyper::server::conn::http1::Builder::new()
                .serve_connection(hyper_util::rt::TokioIo::new(tcp), svc)
                .await;
        });
    }
}

//! `--debug-addr` of the relay and aided: /metrics (Go's metrics.Serve,
//! without its pprof).

use std::convert::Infallible;

use bytes::Bytes;
use http_body_util::Full;
use tokio::net::TcpListener;

/// `net.Listen("tcp", addr)`: Go's ":port" is every interface, IPv4's and
/// IPv6's.
pub async fn listen(addr: &str) -> Result<TcpListener, String> {
    let ln = match addr.strip_prefix(':').map(str::parse) {
        Some(Ok(port)) => match every_interface(port) {
            Ok(l) => Ok(l),
            // No IPv6 here: every IPv4 interface.
            Err(_) => TcpListener::bind((std::net::Ipv4Addr::UNSPECIFIED, port)).await,
        },
        _ => TcpListener::bind(addr).await,
    };
    ln.map_err(|e| format!("listen tcp {addr}: {e}"))
}

/// Listens on port for IPv6 and IPv4 both. Windows, or a Linux set so, has
/// an IPv6 socket take IPv6 alone unless told.
fn every_interface(port: u16) -> std::io::Result<TcpListener> {
    let s = socket2::Socket::new(socket2::Domain::IPV6, socket2::Type::STREAM, Some(socket2::Protocol::TCP))?;
    s.set_only_v6(false)?;
    // As tokio's bind: taken again right after a restart. On Windows this
    // would let two programs have the port.
    #[cfg(not(windows))]
    s.set_reuse_address(true)?;
    s.set_nonblocking(true)?;
    s.bind(&std::net::SocketAddr::from((std::net::Ipv6Addr::UNSPECIFIED, port)).into())?;
    s.listen(1024)?;
    TcpListener::from_std(s.into())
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

#[cfg(test)]
mod tests {
    use tokio::net::TcpStream;

    #[tokio::test]
    async fn a_port_alone_is_every_interface() {
        let ln = super::listen(":0").await.unwrap();
        let port = ln.local_addr().unwrap().port();
        TcpStream::connect(("127.0.0.1", port)).await.expect("by IPv4");
        // The computer may have no IPv6.
        if tokio::net::TcpListener::bind("[::1]:0").await.is_ok() {
            TcpStream::connect(("::1", port)).await.expect("by IPv6");
        }
        assert!(super::listen(&format!(":{port}")).await.is_err(), "the port is taken");
        let e = super::listen("127.0.0.1:no").await.unwrap_err();
        assert!(e.starts_with("listen tcp 127.0.0.1:no: "), "{e}");
    }
}

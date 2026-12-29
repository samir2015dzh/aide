//! A call of the local API (aide.local.v1.LocalService) on its socket, as
//! `aided doctor` and `aided uninstall` ask the app's aided: one unary
//! Connect call over HTTP/1.1, the message in protobuf.

use std::time::Duration;

use buffa::Message;
use bytes::Bytes;
use http_body_util::{BodyExt, Full};

/// Calls method on the local API at sock with req, within limit.
pub async fn call<Req: Message, Resp: Message + Default>(
    sock: &str,
    method: &str,
    req: &Req,
    limit: Duration,
) -> Result<Resp, String> {
    let body = req.encode_to_vec();
    let path = format!("/aide.local.v1.LocalService/{method}");
    let run = async {
        let c = aide_local::dial(sock).await.map_err(|e| e.to_string())?;
        let (mut send, conn) =
            hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(c)).await.map_err(|e| e.to_string())?;
        tokio::spawn(conn);
        let r = http::Request::builder()
            .method("POST")
            .uri(path)
            .header(http::header::HOST, "local")
            .header(http::header::CONTENT_TYPE, "application/proto")
            .header("connect-protocol-version", "1")
            .body(Full::new(Bytes::from(body)))
            .map_err(|e| e.to_string())?;
        let res = send.send_request(r).await.map_err(|e| e.to_string())?;
        let ok = res.status().is_success();
        let b = res.into_body().collect().await.map_err(|e| e.to_string())?.to_bytes();
        if !ok {
            let v: serde_json::Value = serde_json::from_slice(&b).unwrap_or_default();
            let code = v["code"].as_str().unwrap_or("unknown").replace('_', " ");
            let msg = v["message"].as_str().unwrap_or_default();
            return Err(if msg.is_empty() { code } else { format!("{code}: {msg}") });
        }
        Resp::decode_from_slice(&b).map_err(|e| e.to_string())
    };
    tokio::time::timeout(limit, run).await.map_err(|_| "context deadline exceeded".to_string())?
}

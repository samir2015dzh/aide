//! The relay's public service over plain HTTP, as the Go CLI reaches it
//! with its http.Client (machine.FetchEraseOrder, machine.AckErase).

use std::time::Duration;

use aide_identity::pb::EraseOrder;
use aide_identity::{SoftwareKey, Trust};
use aide_peer::Connector;
use aide_proto::aide::relay::v1::{AckEraseRequest, AckEraseResponse, GetInfoRequest, GetInfoResponse};
use buffa::{Message, MessageField};
use bytes::Bytes;
use http_body_util::{BodyExt, Full};

/// One unary Connect call (binary protobuf) to the relay's public service.
async fn call<Req: Message, Resp: Message + Default>(
    connector: &Connector,
    relay_url: &str,
    method: &str,
    req: &Req,
) -> Result<Resp, String> {
    let base = relay_url.trim_end_matches('/');
    let url = format!("{base}/aide.relay.v1.RelayPublicService/{method}");
    let io = aide_peer::relayconn::connect_io(connector, &url).await.map_err(|e| e.to_string())?;
    let (mut send, conn) =
        hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(io)).await.map_err(|e| e.to_string())?;
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let authority =
        base.split_once("://").map(|(_, r)| r).unwrap_or(base).split('/').next().unwrap_or("relay").to_string();
    let path = url.split_once(&authority).map(|(_, p)| p.to_string()).unwrap_or_default();
    let r = http::Request::post(path)
        .header(http::header::HOST, authority)
        .header(http::header::CONTENT_TYPE, "application/proto")
        .header("connect-protocol-version", "1")
        .body(Full::new(Bytes::from(req.encode_to_vec())))
        .map_err(|e| e.to_string())?;
    let res = send.send_request(r).await.map_err(|e| e.to_string())?;
    let ok = res.status().is_success();
    let body = res.into_body().collect().await.map_err(|e| e.to_string())?.to_bytes();
    if !ok {
        return Err(String::from_utf8_lossy(&body).into_owned());
    }
    Resp::decode_from_slice(&body).map_err(|e| e.to_string())
}

/// The owner's erase order, if it erased everything and the order verifies
/// on trust.
pub(crate) async fn fetch_erase_order(
    connector: &Connector,
    relay_url: &str,
    owner_id: &str,
    trust: &Trust,
) -> Option<EraseOrder> {
    let req = GetInfoRequest { owner_id: owner_id.into(), ..Default::default() };
    let info: GetInfoResponse =
        tokio::time::timeout(Duration::from_secs(10), call(connector, relay_url, "GetInfo", &req)).await.ok()?.ok()?;
    let order = info.erase_order.as_option()?;
    if let Some(rc) = info.root_chain.as_option() {
        let _ = trust.accept_root_chain(rc);
    }
    trust.verify_erase_order(order).ok()
}

/// Tells the relay that subject is erasing for the order.
pub(crate) async fn ack_erase(
    connector: &Connector,
    relay_url: &str,
    erase_id: &str,
    subject: &str,
    key: &SoftwareKey,
) -> Result<(), String> {
    let ack = aide_identity::sign_erase_ack(erase_id, subject, None, key).map_err(|e| e.to_string())?;
    let req = AckEraseRequest { ack: MessageField::some(ack), ..Default::default() };
    let _: AckEraseResponse =
        tokio::time::timeout(Duration::from_secs(10), call(connector, relay_url, "AckErase", &req))
            .await
            .map_err(|_| "context deadline exceeded".to_string())??;
    Ok(())
}

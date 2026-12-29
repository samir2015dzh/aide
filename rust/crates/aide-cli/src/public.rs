//! The relay's public service over plain HTTP, as Go reaches it with its
//! http.Client, and what `internal/machine` asks of it for whoever logs in:
//! logging in (`LogInTo`), whether an owner is still there (`OwnerGone`),
//! and the owner's erase order. The command's, and a machine's and an
//! owner's too.

use std::time::{Duration, SystemTime};

use aide_identity::pb::__buffa::oneof::credentials::Subject;
use aide_identity::pb::{Credentials, EraseOrder};
use aide_identity::{SoftwareKey, Trust};
use aide_peer::Connector;
use aide_proto::aide::relay::v1::{
    AckEraseRequest, GetInfoRequest, JoinKind, Joiner, LogInRequest, LogInResponse, RelayPublicServiceClient,
};
use buffa::MessageField;
use bytes::Bytes;
use connectrpc::client::{ClientBody, ClientConfig, ClientTransport};
use connectrpc::{ConnectError as Error, ErrorCode};
use futures_util::future::BoxFuture;
use http_body_util::BodyExt as _;

/// An error the Go code makes with `errors.New`: no code of its own.
fn plain(msg: impl std::fmt::Display) -> Error {
    Error::new(ErrorCode::Unknown, msg.to_string())
}

/// Go's `err.Error()` of a connect error: its code and message, and only
/// the message of what [`plain`] made.
pub(crate) fn go_text(e: &Error) -> String {
    match (e.code, e.message.as_deref()) {
        (ErrorCode::Unknown, Some(m)) => m.to_string(),
        (c, None | Some("")) => c.as_str().to_string(),
        (c, Some(m)) => format!("{}: {m}", c.as_str()),
    }
}

/// The relay's public service.
pub type Public = RelayPublicServiceClient<PublicTransport>;

/// The relay's public service at relay_url.
pub fn public_client(connector: &Connector, relay_url: &str) -> Public {
    let uri = relay_url.trim_end_matches('/').parse().unwrap_or_else(|_| "http://invalid".parse().unwrap());
    RelayPublicServiceClient::new(PublicTransport { connector: connector.clone() }, ClientConfig::new(uri))
}

/// `cfg.HTTPClient` for the relay's public service: one HTTP/1.1
/// connection a call, over the network (TLS for https) or to the relay in
/// this process.
#[derive(Clone)]
pub struct PublicTransport {
    pub connector: Connector,
}

impl ClientTransport for PublicTransport {
    type ResponseBody = http_body_util::combinators::BoxBody<Bytes, hyper::Error>;
    type Error = Error;

    fn send(
        &self,
        req: http::Request<ClientBody>,
    ) -> BoxFuture<'static, std::result::Result<http::Response<Self::ResponseBody>, Error>> {
        let connector = self.connector.clone();
        Box::pin(async move {
            let url = req.uri().to_string();
            let authority = req.uri().authority().map(|a| a.to_string()).unwrap_or_default();
            // Go's net/http: `Post "url": err`.
            let fail = |e: String| Error::new(ErrorCode::Unavailable, format!("Post \"{url}\": {e}"));
            let io = aide_peer::relayconn::connect_io(&connector, &url)
                .await
                .map_err(|e| fail(dial_text(&authority, &url, &e)))?;
            let (mut send, conn) = hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(io))
                .await
                .map_err(|e| fail(e.to_string()))?;
            tokio::spawn(async move {
                let _ = conn.await;
            });
            let (mut parts, body) = req.into_parts();
            let path = parts.uri.path_and_query().map(|p| p.as_str().to_string()).unwrap_or_else(|| "/".into());
            parts.uri = path.parse().map_err(|e: http::uri::InvalidUri| fail(e.to_string()))?;
            parts
                .headers
                .insert(http::header::HOST, http::HeaderValue::from_str(&authority).map_err(|e| fail(e.to_string()))?);
            let res =
                send.send_request(http::Request::from_parts(parts, body)).await.map_err(|e| fail(e.to_string()))?;
            if let Some(e) = not_connect(&res) {
                return Err(e);
            }
            Ok(res.map(|b| b.boxed()))
        })
    }
}

/// connect-go's error for a response that is not the relay's: one that
/// failed with anything but a Connect error's JSON (a proxy's page, say)
/// is its HTTP status ("403 Forbidden"), coded as connect-go codes it.
fn not_connect<B>(res: &http::Response<B>) -> Option<Error> {
    let st = res.status();
    if st == http::StatusCode::OK {
        return None;
    }
    let ct = res.headers().get(http::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
    if ct == "application/json" || ct == "application/json; charset=utf-8" {
        return None;
    }
    let reason = res
        .extensions()
        .get::<hyper::ext::ReasonPhrase>()
        .map(|r| String::from_utf8_lossy(r.as_bytes()).into_owned())
        .or_else(|| st.canonical_reason().map(str::to_string))
        .unwrap_or_default();
    let code = match st.as_u16() {
        400 => ErrorCode::Internal,
        401 => ErrorCode::Unauthenticated,
        403 => ErrorCode::PermissionDenied,
        404 => ErrorCode::Unimplemented,
        429 | 502 | 503 | 504 => ErrorCode::Unavailable,
        _ => ErrorCode::Unknown,
    };
    Some(Error::new(code, format!("{} {reason}", st.as_u16())))
}

/// Go's words for a failed dial (`dial tcp host:port: connect: connection
/// refused`), where the io error says no more.
fn dial_text(authority: &str, url: &str, e: &std::io::Error) -> String {
    let tls = url.starts_with("https://");
    let addr = if authority.rsplit_once(':').is_some_and(|(_, p)| p.parse::<u16>().is_ok()) && !authority.ends_with(']')
    {
        authority.to_string()
    } else {
        format!("{authority}:{}", if tls { 443 } else { 80 })
    };
    match e.kind() {
        std::io::ErrorKind::ConnectionRefused => format!("dial tcp {addr}: connect: connection refused"),
        _ => e.to_string(),
    }
}

/// `LogInTo`: logs j in to the server public is of with the account and
/// password, and checks what the server signed.
pub async fn log_in_to(public: &Public, account: &str, password: &str, j: &Joiner) -> Result<LogInResponse, Error> {
    if account.trim().is_empty() || password.is_empty() {
        return Err(Error::new(ErrorCode::InvalidArgument, "the account and the password are needed"));
    }
    let res = public
        .log_in(LogInRequest {
            account: account.into(),
            password: password.into(),
            joiner: MessageField::some(j.clone()),
            ..Default::default()
        })
        .await?
        .into_owned();
    check_log_in(&res, j)?;
    Ok(res)
}

/// `CheckLogIn`: verifies what a server answered a login (or a setup)
/// with: a root chain naming the owner it says, and a credential for j's
/// key that it verifies.
pub fn check_log_in(res: &LogInResponse, j: &Joiner) -> Result<(), Error> {
    let trust = Trust::new(res.owner_id.clone());
    let chain = res.root_chain.as_option().cloned().unwrap_or_default();
    trust.accept_root_chain(&chain).map_err(|e| plain(format!("the server's root chain does not check out: {e}")))?;
    let cred = Box::new(res.credential.as_option().cloned().unwrap_or_default());
    let subject = match j.kind.as_known() {
        Some(JoinKind::JOIN_KIND_DEVICE) => Some(Subject::DeviceCert(cred)),
        Some(JoinKind::JOIN_KIND_MACHINE) => Some(Subject::MachineCert(cred)),
        Some(JoinKind::JOIN_KIND_AGENT) => Some(Subject::Grant(cred)),
        _ => None,
    };
    let creds = Credentials { root_chain: res.root_chain.clone(), subject, ..Default::default() };
    let sub = trust
        .verify_credentials(&creds, SystemTime::now())
        .map_err(|e| plain(format!("the server's answer does not check out: {e}")))?;
    if aide_identity::parse_public_key(&j.public_key).ok() != Some(sub.public_key) {
        return Err(plain("the server signed another key"));
    }
    if !j.machine_public_key.is_empty() {
        let mc = res.machine_cert.as_option().cloned().unwrap_or_default();
        let (_, public) = trust.verify_machine_cert(&mc).map_err(plain)?;
        if aide_identity::parse_public_key(&j.machine_public_key).ok() != Some(public) {
            return Err(plain("the server signed another machine's key"));
        }
    }
    Ok(())
}

/// `OwnerGone`: the server at relay_url says it no longer serves owner_id:
/// the owner erased everything, or another owner set it up. An unreachable
/// one does not count as gone.
pub async fn owner_gone(connector: &Connector, relay_url: &str, owner_id: &str) -> bool {
    let public = public_client(connector, relay_url);
    let call = public.get_info(GetInfoRequest { owner_id: owner_id.into(), ..Default::default() });
    match tokio::time::timeout(Duration::from_secs(10), call).await {
        Ok(Ok(info)) => info.into_owned().owner_id != owner_id,
        _ => false,
    }
}

/// `FetchEraseOrder`: whether owner_id erased everything, its order
/// verified against trust (which takes the chain the order was signed
/// under, if it extends the held one). None without an order, or with one
/// that does not verify.
pub async fn fetch_erase_order(
    connector: &Connector,
    relay_url: &str,
    owner_id: &str,
    trust: &Trust,
) -> Option<EraseOrder> {
    let public = public_client(connector, relay_url);
    let call = public.get_info(GetInfoRequest { owner_id: owner_id.into(), ..Default::default() });
    let info = tokio::time::timeout(Duration::from_secs(10), call).await.ok()?.ok()?.into_owned();
    let order = info.erase_order.as_option()?;
    if let Some(rc) = info.root_chain.as_option() {
        let _ = trust.accept_root_chain(rc);
    }
    trust.verify_erase_order(order).ok()
}

/// `AckErase`: tells the relay, with key, that subject is erasing for
/// order erase_id.
pub async fn ack_erase(
    connector: &Connector,
    relay_url: &str,
    erase_id: &str,
    subject: &str,
    key: &SoftwareKey,
) -> Result<(), String> {
    let ack = aide_identity::sign_erase_ack(erase_id, subject, None, key).map_err(|e| e.to_string())?;
    let public = public_client(connector, relay_url);
    let call = public.ack_erase(AckEraseRequest { ack: MessageField::some(ack), ..Default::default() });
    match tokio::time::timeout(Duration::from_secs(10), call).await {
        Err(_) => Err("context deadline exceeded".into()),
        Ok(Err(e)) => Err(e.to_string()),
        Ok(Ok(_)) => Ok(()),
    }
}

/// `runtime.GOOS + "/" + runtime.GOARCH`.
pub fn platform() -> String {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        o => o,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        "x86" => "386",
        a => a,
    };
    format!("{os}/{arch}")
}

/// `os.Hostname`.
pub fn hostname() -> String {
    #[cfg(unix)]
    {
        let mut b = [0u8; 256];
        // SAFETY: gethostname writes at most len bytes into b.
        if unsafe { libc::gethostname(b.as_mut_ptr().cast(), b.len()) } == 0 {
            let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
            return String::from_utf8_lossy(&b[..end]).into_owned();
        }
        String::new()
    }
    #[cfg(not(unix))]
    {
        std::env::var("COMPUTERNAME").unwrap_or_default()
    }
}

/// `HostLabel`: a default name from this host's name: prefix plus its
/// first DNS label, at most 64 bytes.
pub fn host_label(prefix: &str) -> String {
    host_label_of(prefix, &hostname())
}

fn host_label_of(prefix: &str, host: &str) -> String {
    let host = match host.find('.') {
        Some(i) if i > 0 => &host[..i],
        _ => host,
    };
    let mut s = format!("{prefix}{host}");
    while s.len() > 64 {
        s.pop();
    }
    s
}

#[cfg(test)]
mod tests {
    use aide_proto::aide::relay::v1::GetInfoResponse;
    use buffa::Message as _;
    use http_body_util::Full;

    use super::*;

    /// A relay's public service that answers GetInfo as a relay of owner
    /// does (hosted: a center), on an address of its own.
    async fn info_relay(owner: &'static str, hosted: bool) -> String {
        let ln = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = ln.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((c, _)) = ln.accept().await {
                let svc = hyper::service::service_fn(move |req: http::Request<hyper::body::Incoming>| async move {
                    let body = req.into_body().collect().await.unwrap().to_bytes();
                    let r = GetInfoRequest::decode_from_slice(&body).unwrap();
                    let res = if hosted && r.owner_id != owner {
                        GetInfoResponse { hosted: true, ..Default::default() }
                    } else {
                        GetInfoResponse { owner_id: owner.into(), hosted, ..Default::default() }
                    };
                    let mut out = http::Response::new(Full::new(Bytes::from(res.encode_to_vec())));
                    out.headers_mut().insert(http::header::CONTENT_TYPE, "application/proto".parse().unwrap());
                    Ok::<_, std::convert::Infallible>(out)
                });
                tokio::spawn(
                    hyper::server::conn::http1::Builder::new().serve_connection(hyper_util::rt::TokioIo::new(c), svc),
                );
            }
        });
        format!("http://{addr}")
    }

    // TestOwnerGone: an owner is gone when its relay serves another (or
    // none: it erased everything), on a server of one's own as on a
    // center; never when the relay can't be reached.
    #[tokio::test]
    async fn owner_gone_cases() {
        let net = aide_peer::Connector::Network;
        for (name, owner, hosted, gone) in [
            ("its own relay, still its owner", "o_old", false, false),
            ("its own relay, claimed by another", "o_new", false, true),
            ("its own relay, unclaimed", "", false, true),
            ("a center that serves it", "o_old", true, false),
            ("a center that no longer does", "o_new", true, true),
        ] {
            let url = info_relay(owner, hosted).await;
            assert_eq!(owner_gone(&net, &url, "o_old").await, gone, "{name}");
        }
        assert!(!owner_gone(&net, "http://127.0.0.1:1", "o_old").await, "an unreachable relay counts as gone");
    }

    // TestHostLabel.
    #[test]
    fn host_labels() {
        for (prefix, host, want) in [
            ("", "HomeBook.local", "HomeBook"),
            ("agent@", "vps-1", "agent@vps-1"),
            // GitHub's macOS runners: longer than the 64 bytes a relay accepts.
            (
                "",
                "sat12-bu160-a6c7fe88-0b0e-4c40-a6a9-26c42f3ac91d-0d1b7e2d9f3a4c5b8e6f-runner",
                "sat12-bu160-a6c7fe88-0b0e-4c40-a6a9-26c42f3ac91d-0d1b7e2d9f3a4c5",
            ),
        ] {
            assert_eq!(host_label_of(prefix, host), want, "host_label({prefix:?}, {host:?})");
        }
        let long = host_label_of("agent@", &"机".repeat(40));
        assert!(long.len() <= 64, "not within 64 bytes: {long:?} ({})", long.len());
    }
}

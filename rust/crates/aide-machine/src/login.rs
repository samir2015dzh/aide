//! `login.go`: a machine made one of the owner's (docs/accounts.md): it
//! logs in to the owner's server with the account and password, and the
//! server signs its machine cert itself; `Install` keeps what it signed.

use std::time::{Duration, SystemTime};

use aide_identity::Trust;
use aide_identity::pb::__buffa::oneof::credentials::Subject;
use aide_identity::pb::{Credentials, RootChain, Signed};
use aide_proto::aide::relay::v1::{
    GetInfoRequest, JoinKind, Joiner, LogInRequest, LogInResponse, RelayPublicServiceClient,
};
use buffa::{EnumValue, MessageField};
use bytes::Bytes;
use connectrpc::ErrorCode;
use connectrpc::client::{ClientBody, ClientConfig, ClientTransport};
use futures_util::future::BoxFuture;
use http_body_util::BodyExt as _;

use crate::audit::AuditRecord;
use crate::checks::platform;
use crate::open::{K_MACHINE_CERT, K_OWNER_ID, K_RELAY_URL, K_ROOT_CHAIN, sanitize_name};
use crate::{Error, Machine, Result, cerr, plain};

/// The relay's public service, over HTTP/1 to its URL (Go's connect client
/// on an http.Client).
#[derive(Clone)]
pub(crate) struct PublicTransport {
    pub(crate) connector: aide_peer::Connector,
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
            let fail = |e: String| Error::new(ErrorCode::Unavailable, format!("Post \"{url}\": {e}"));
            let io = aide_peer::relayconn::connect_io(&connector, &url).await.map_err(|e| fail(e.to_string()))?;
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
            Ok(res.map(|b| b.boxed()))
        })
    }
}

/// The relay's public service at relay_url.
pub(crate) fn public_client(
    connector: &aide_peer::Connector,
    relay_url: &str,
) -> Result<RelayPublicServiceClient<PublicTransport>> {
    let uri = relay_url.trim_end_matches('/').parse().map_err(|e: http::uri::InvalidUri| plain(e.to_string()))?;
    Ok(RelayPublicServiceClient::new(PublicTransport { connector: connector.clone() }, ClientConfig::new(uri)))
}

/// `LogInTo`: logs j in to the server at relay_url with the account and
/// password, and checks what the server signed.
pub(crate) async fn log_in_to(
    connector: &aide_peer::Connector,
    relay_url: &str,
    account: &str,
    password: &str,
    j: &Joiner,
) -> Result<LogInResponse> {
    if account.trim().is_empty() || password.is_empty() {
        return Err(cerr(ErrorCode::InvalidArgument, "the account and the password are needed"));
    }
    let res = public_client(connector, relay_url)?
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
pub(crate) fn check_log_in(res: &LogInResponse, j: &Joiner) -> Result<()> {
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
pub async fn owner_gone(connector: &aide_peer::Connector, relay_url: &str, owner_id: &str) -> bool {
    let Ok(c) = public_client(connector, relay_url) else { return false };
    let call = c.get_info(GetInfoRequest { owner_id: owner_id.into(), ..Default::default() });
    match tokio::time::timeout(Duration::from_secs(10), call).await {
        Ok(Ok(info)) => info.into_owned().owner_id != owner_id,
        _ => false,
    }
}

/// The relay's GetInfo at relay_url, within ten seconds (`aided doctor`):
/// its id, or what went wrong, as Go's error says it.
pub async fn relay_info(connector: &aide_peer::Connector, relay_url: &str) -> std::result::Result<String, String> {
    let c = public_client(connector, relay_url).map_err(|e| crate::go_text(&e))?;
    let call = c.get_info(GetInfoRequest::default());
    match tokio::time::timeout(Duration::from_secs(10), call).await {
        Ok(Ok(info)) => Ok(info.into_owned().relay_id),
        Ok(Err(e)) => Err(crate::go_text(&e)),
        Err(_) => Err("deadline_exceeded: context deadline exceeded".into()),
    }
}

/// `os.Hostname`.
fn hostname() -> String {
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

pub(crate) fn host_label_of(prefix: &str, host: &str) -> String {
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

impl Machine {
    /// `LogIn`: makes this machine one of the owner's: it logs in to the
    /// owner's server (its address, or a connection address) with the
    /// account and password, and the server signs its machine cert. What it
    /// says goes to out.
    pub async fn log_in(
        &self,
        server: &str,
        account: &str,
        password: &str,
        label: &str,
        out: &mut (dyn std::io::Write + Send),
    ) -> Result<()> {
        let relay_url = aide_base::connaddr::server(server);
        if relay_url.is_empty() {
            return Err(plain(aide_base::connaddr::ERR_NO_SERVER));
        }
        let connector = self.cfg.connector.clone().unwrap_or(aide_peer::Connector::Network);
        // A machine whose owner its server no longer serves (the owner
        // erased everything) logs in to whichever owner comes next; its
        // projects stay.
        let owner = self.owner_id();
        let was = self.owner_gone_now(&connector, &owner).await;
        if was {
            let _ = writeln!(
                out,
                "The previous owner {owner} is gone from its server (it erased everything); logging in to the new one."
            );
        }
        let label = sanitize_name(&if label.is_empty() { host_label("") } else { label.to_string() });
        let j = Joiner {
            kind: EnumValue::from(JoinKind::JOIN_KIND_MACHINE),
            public_key: self.public_key_spki(),
            label: label.clone(),
            hostname: hostname(),
            platform: platform(),
            ..Default::default()
        };
        let res = log_in_to(&connector, &relay_url, account, password, &j).await?;
        if self.paired() && !was && owner != res.owner_id {
            return Err(plain(format!("this machine already belongs to owner {owner}")));
        }
        let chain = res.root_chain.as_option().cloned().unwrap_or_default();
        let cred = res.credential.as_option().cloned().unwrap_or_default();
        self.install(&res.owner_id, &relay_url, &chain, &cred)?;
        // The machine names itself: its operator's --name or its host
        // name, or the free name the server gave for it.
        let name = if res.machine_name.is_empty() { label } else { res.machine_name.clone() };
        self.set_name(&name)?;
        let _ = writeln!(out, "✓ Logged in as “{}” ({})", self.name(), self.machine_id);
        Ok(())
    }

    async fn owner_gone_now(&self, connector: &aide_peer::Connector, owner: &str) -> bool {
        self.paired() && owner_gone(connector, &self.relay_url(), owner).await
    }

    /// `Install`: verifies and stores the owner's trust anchor and this
    /// machine's certificate (logging in, and a device's own machine).
    pub fn install(&self, owner_id: &str, relay_url: &str, chain: &RootChain, cert: &Signed) -> Result<()> {
        let trust = Trust::new(owner_id);
        trust.accept_root_chain(chain).map_err(|e| plain(format!("owner root chain: {e}")))?;
        let (_, public) = trust.verify_machine_cert(cert).map_err(plain)?;
        if public != aide_identity::Signer::public(&self.key) {
            return Err(plain("received a certificate for a different key"));
        }
        self.st.set(K_OWNER_ID, owner_id.as_bytes())?;
        self.st.set(K_RELAY_URL, relay_url.as_bytes())?;
        let _ = self.st.set_proto(K_ROOT_CHAIN, chain);
        let _ = self.st.set_proto(K_MACHINE_CERT, cert);
        {
            let mut c = self.mu.lock().unwrap();
            c.owner_id = owner_id.into();
            c.relay_url = relay_url.into();
            c.trust = Some(std::sync::Arc::new(trust));
            c.machine_cert = Some(cert.clone());
        }
        self.audit_log(AuditRecord { kind: "paired".into(), subject: owner_id.into(), ..Default::default() });
        Ok(())
    }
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

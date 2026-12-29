//! The Aide app on this computer (applogin.go): its aided's local API, which
//! only this user can open. An agent logs in through it, and the owner's
//! automations are reached by it.

use std::sync::Arc;
use std::time::Duration;

use aide_proto::aide::local::v1::{GetStatusRequest, GetStatusResponse, LocalServiceClient};
use connectrpc::client::ClientConfig;

use crate::public::PublicTransport;

pub(crate) type AppClient = LocalServiceClient<PublicTransport>;

/// appSocket: the app's local API on this computer: $AIDE_APP_SOCKET (set
/// when the app runs this command), else where the app's aided serves it.
fn socket() -> String {
    match aide_base::brandenv::get("APP_SOCKET") {
        s if s.is_empty() => aide_base::paths::local_api(&aide_base::paths::data_dir()),
        s => s,
    }
}

/// appClient is a client of the app's local API; none when nothing answers
/// there.
pub(crate) fn client() -> Option<AppClient> {
    let sock = socket();
    std::fs::metadata(&sock).ok()?;
    let dial = move || {
        let sock = sock.clone();
        Box::pin(async move { Ok(Box::new(aide_local::dial(sock).await?) as aide_peer::BoxIo) }) as _
    };
    let connector = aide_peer::Connector::InProcess(Arc::new(dial));
    Some(LocalServiceClient::new(PublicTransport { connector }, ClientConfig::new("http://local".parse().unwrap())))
}

/// appLoggedIn is the app's status when it answers and is logged in to an
/// owner; none otherwise.
pub(crate) async fn logged_in() -> Option<(AppClient, GetStatusResponse)> {
    let c = client()?;
    let call = c.get_status(GetStatusRequest::default());
    let st = tokio::time::timeout(Duration::from_secs(5), call).await.ok()?.ok()?.into_owned();
    if st.owner_id.is_empty() || st.relay_url.is_empty() || st.signed_out || st.removed {
        return None;
    }
    Some((c, st))
}

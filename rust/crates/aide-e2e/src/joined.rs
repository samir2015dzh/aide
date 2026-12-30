//! A device, a machine or an agent of the owner's that the test itself is:
//! logged in to the relay with a key of its own, and connecting to it.

use std::sync::Arc;

use aide_cli::public::PublicTransport;
use aide_identity::{Signer, SoftwareKey};
use aide_peer::{Connector, Dialer, RelayConn};
use aide_proto::aide::identity::v1::{self as iv1, __buffa::oneof::credentials::Subject};
use aide_proto::aide::relay::v1::{self as rv1, JoinKind, RelayPublicServiceClient, Role};
use connectrpc::ConnectError;

use crate::local::block;
use crate::world::ACCOUNT;

pub struct Joined {
    pub key: SoftwareKey,
    pub kind: JoinKind,
    /// What the relay answered: its credential, and the owner's root chain.
    pub answer: rv1::LogInResponse,
}

/// The relay's public calls.
pub fn public(relay_url: &str) -> RelayPublicServiceClient<PublicTransport> {
    let config = aide_peer::client_config(relay_url.parse().expect("the relay's URL"));
    RelayPublicServiceClient::new(PublicTransport { connector: Connector::Network }, config)
}

/// A new key, and what it asks the relay to be.
pub fn joiner(kind: JoinKind, label: &str) -> (SoftwareKey, rv1::Joiner) {
    let key = SoftwareKey::generate();
    let public_key = aide_identity::marshal_public_key(&key.public());
    (key, rv1::Joiner { kind: kind.into(), public_key, label: label.into(), ..Default::default() })
}

/// Logs in with a new key, the test account and a password.
pub fn join_relay(relay_url: &str, kind: JoinKind, label: &str, password: &str) -> Result<Joined, ConnectError> {
    let (key, joiner) = joiner(kind, label);
    let req = rv1::LogInRequest {
        account: ACCOUNT.into(),
        password: password.into(),
        joiner: joiner.into(),
        ..Default::default()
    };
    let answer = block(public(relay_url).log_in(req))?.into_owned();
    Ok(Joined { key, kind, answer })
}

impl Joined {
    pub fn creds(&self) -> iv1::Credentials {
        let signed = Box::new(self.answer.credential.clone().into_option().unwrap_or_default());
        let subject = match self.kind {
            JoinKind::JOIN_KIND_MACHINE => Subject::MachineCert(signed),
            JoinKind::JOIN_KIND_DEVICE => Subject::DeviceCert(signed),
            _ => Subject::Grant(signed),
        };
        iv1::Credentials { root_chain: self.answer.root_chain.clone(), subject: Some(subject), ..Default::default() }
    }

    /// How it connects to the relay, as what it is.
    pub fn dialer(&self, relay_url: &str) -> Dialer {
        let role = match self.kind {
            JoinKind::JOIN_KIND_MACHINE => Role::ROLE_MACHINE,
            JoinKind::JOIN_KIND_DEVICE => Role::ROLE_OWNER,
            _ => Role::ROLE_CLIENT,
        };
        let creds = self.creds();
        Dialer {
            relay_url: relay_url.into(),
            role,
            key: self.key.clone(),
            credentials: Arc::new(move || creds.clone()),
            connector: Connector::Network,
            pipeline: false,
            local: None,
            link: None,
        }
    }

    pub fn dial(&self, relay_url: &str) -> Result<RelayConn, aide_peer::Error> {
        block(self.dialer(relay_url).dial())
    }
}

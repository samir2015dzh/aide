//! `login.go`: a machine made one of the owner's (docs/accounts.md): it
//! logs in to the owner's server with the account and password, and the
//! server signs its machine cert itself; `Install` keeps what it signed.

use std::time::Duration;

use aide_cli::public::{host_label, hostname, log_in_to, owner_gone, public_client};
use aide_identity::Trust;
use aide_identity::pb::{RootChain, Signed};
use aide_proto::aide::relay::v1::{GetInfoRequest, JoinKind, Joiner};
use buffa::EnumValue;

use crate::audit::AuditRecord;
use crate::checks::platform;
use crate::open::{K_MACHINE_CERT, K_OWNER_ID, K_RELAY_URL, K_ROOT_CHAIN, sanitize_name};
use crate::{Machine, Result, plain};

/// The relay's GetInfo at relay_url, within ten seconds (`aided doctor`):
/// its id, or what went wrong, as Go's error says it.
pub async fn relay_info(connector: &aide_peer::Connector, relay_url: &str) -> std::result::Result<String, String> {
    let c = public_client(connector, relay_url);
    let call = c.get_info(GetInfoRequest::default());
    match tokio::time::timeout(Duration::from_secs(10), call).await {
        Ok(Ok(info)) => Ok(info.into_owned().relay_id),
        Ok(Err(e)) => Err(crate::go_text(&e)),
        Err(_) => Err("deadline_exceeded: context deadline exceeded".into()),
    }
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
        let res = log_in_to(&public_client(&connector, &relay_url), account, password, &j).await?;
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

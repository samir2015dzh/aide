//! The end-to-end handshake (transport.ClientHandshake, ServerHandshake):
//! TLS 1.3 inside a tunnel, both ends presenting their credentials. The
//! client checks the machine's against the owner's trust and the machine id
//! it asked for; the machine checks the client's, and who may connect.

use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use aide_identity::pb::{Credentials, RootChain};
use aide_identity::{SoftwareKey, Subject, SubjectKind, Trust};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{DigitallySignedStruct, DistinguishedName, SignatureScheme};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_rustls::client::TlsStream;
use tokio_rustls::{TlsAcceptor, TlsConnector};

use crate::Error;
use crate::tlscert::{peer_credentials, subject_key_matches, tls_certificate};

/// The most a handshake takes (transport's handshake, 15 s).
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);

fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

/// verifyPeerOn: the credentials in the one certificate, verified on a copy
/// of trust (an unauthenticated peer must not change it before the
/// handshake proves it holds the key).
fn verify_peer(trust: &Trust, certs: &[CertificateDer<'_>]) -> Result<(Subject, Option<RootChain>), Error> {
    let (pub_key, creds) = peer_credentials(certs)?;
    let sub = trust.clone().verify_credentials(&creds, SystemTime::now()).map_err(|e| Error::other(e.to_string()))?;
    if !subject_key_matches(&sub, &pub_key) {
        return Err(Error::other("certificate key does not match credentials"));
    }
    Ok((sub, creds.root_chain.as_option().cloned()))
}

struct MachineVerifier {
    trust: Arc<Trust>,
    machine_id: String,
    provider: Arc<CryptoProvider>,
    verified: Mutex<Option<(Subject, Option<RootChain>)>>,
}

impl std::fmt::Debug for MachineVerifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MachineVerifier").field("machine_id", &self.machine_id).finish()
    }
}

fn tls_err(e: Error) -> rustls::Error {
    rustls::Error::Other(rustls::OtherError(Arc::new(e)))
}

impl ServerCertVerifier for MachineVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let mut certs = vec![end_entity.clone()];
        certs.extend(intermediates.iter().cloned());
        let (sub, chain) = verify_peer(&self.trust, &certs).map_err(tls_err)?;
        if sub.kind != SubjectKind::Machine || sub.id != self.machine_id {
            return Err(tls_err(Error::other(format!("peer is {:?}, expected machine {:?}", sub.id, self.machine_id))));
        }
        *self.verified.lock().unwrap() = Some((sub, chain));
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::PeerIncompatible(rustls::PeerIncompatible::Tls13RequiredForQuic))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

/// The message of a handshake's failure, as Go has it: what the
/// verification said, the relay's refusal, or the TLS error.
fn handshake_err(e: std::io::Error) -> Error {
    if let Some(inner) = e.get_ref() {
        if let Some(r) = inner.downcast_ref::<Error>() {
            return r.clone();
        }
        if let Some(rustls::Error::Other(o)) = inner.downcast_ref::<rustls::Error>()
            && let Some(r) = o.0.downcast_ref::<Error>()
        {
            return r.clone();
        }
    }
    if e.kind() == std::io::ErrorKind::UnexpectedEof {
        // The tunnel closed before the machine answered (Go: io.EOF).
        return Error::other("EOF");
    }
    Error::from(e)
}

/// Runs the client side on raw, a tunnel to machine_id: the TLS stream and
/// the machine as it presented itself. The machine's root chain, once
/// verified, is adopted into trust (a longer one than it held).
pub async fn client_handshake<IO>(
    raw: IO,
    key: &SoftwareKey,
    creds: &Credentials,
    trust: &Arc<Trust>,
    machine_id: &str,
    within: Duration,
) -> Result<(TlsStream<IO>, Subject), Error>
where
    IO: AsyncRead + AsyncWrite + Unpin,
{
    let (cert, pkey) = tls_certificate(key, creds)?;
    let provider = provider();
    let verifier = Arc::new(MachineVerifier {
        trust: trust.clone(),
        machine_id: machine_id.to_string(),
        provider: provider.clone(),
        verified: Mutex::new(None),
    });
    let mut cfg = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| Error::other(format!("tls: {e}")))?
        .dangerous()
        .with_custom_certificate_verifier(verifier.clone())
        .with_client_auth_cert(vec![cert], pkey)
        .map_err(|e| Error::other(format!("tls: {e}")))?;
    cfg.alpn_protocols = vec![b"h2".to_vec()];
    // Go's client sends no server name (it skips the name check).
    cfg.enable_sni = false;
    let name = ServerName::try_from("machine").expect("a DNS name");
    let within = within.min(HANDSHAKE_TIMEOUT);
    let tc = match tokio::time::timeout(within, TlsConnector::from(Arc::new(cfg)).connect(name, raw)).await {
        Err(_) => return Err(Error::Timeout.context("e2e handshake")),
        Ok(Err(e)) => return Err(handshake_err(e).context("e2e handshake")),
        Ok(Ok(tc)) => tc,
    };
    let Some((sub, chain)) = verifier.verified.lock().unwrap().take() else {
        return Err(Error::other("e2e handshake: the machine presented no certificate"));
    };
    if let Some(chain) = chain {
        trust.accept_root_chain(&chain).map_err(|e| Error::other(e.to_string()))?;
    }
    Ok((tc, sub))
}

/// Who may open a session on the machine, once their credentials check out
/// (`ServerHandshake`'s accept): an error refuses the handshake with it.
pub type Accept = Arc<dyn Fn(&Subject) -> Result<(), Error> + Send + Sync>;

struct ClientVerifier {
    trust: Arc<Trust>,
    accept: Accept,
    provider: Arc<CryptoProvider>,
    verified: Mutex<Option<(Subject, Option<RootChain>)>>,
    refused: Mutex<Option<Error>>,
}

impl std::fmt::Debug for ClientVerifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClientVerifier").finish()
    }
}

impl ClientVerifier {
    /// A client the machine turns away: Go's server sends bad_certificate
    /// for any error of VerifyPeerCertificate, which rustls sends for
    /// BadEncoding; the error itself is the handshake's.
    fn refuse(&self, e: Error) -> rustls::Error {
        *self.refused.lock().unwrap() = Some(e);
        rustls::Error::InvalidCertificate(rustls::CertificateError::BadEncoding)
    }
}

impl ClientCertVerifier for ClientVerifier {
    // tls.RequireAnyClientCert: a certificate, whoever signed it.
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        let mut certs = vec![end_entity.clone()];
        certs.extend(intermediates.iter().cloned());
        let (sub, chain) = verify_peer(&self.trust, &certs).map_err(|e| self.refuse(e))?;
        if sub.kind == SubjectKind::Machine {
            return Err(self.refuse(Error::other("machines may not open sessions on machines")));
        }
        (self.accept)(&sub).map_err(|e| self.refuse(e))?;
        *self.verified.lock().unwrap() = Some((sub, chain));
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::PeerIncompatible(rustls::PeerIncompatible::Tls13RequiredForQuic))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

/// Runs the machine side on raw, a tunnel the relay opened: the TLS stream
/// and the client as it presented itself. A machine may not connect; accept
/// decides about the rest. The client's root chain, once verified, is
/// adopted into trust (a longer one than it held).
pub async fn server_handshake<IO>(
    raw: IO,
    key: &SoftwareKey,
    creds: &Credentials,
    trust: &Arc<Trust>,
    accept: Accept,
    within: Duration,
) -> Result<(tokio_rustls::server::TlsStream<IO>, Subject), Error>
where
    IO: AsyncRead + AsyncWrite + Unpin,
{
    let (cert, pkey) = tls_certificate(key, creds)?;
    let provider = provider();
    let verifier = Arc::new(ClientVerifier {
        trust: trust.clone(),
        accept,
        provider: provider.clone(),
        verified: Mutex::new(None),
        refused: Mutex::new(None),
    });
    let mut cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| Error::other(format!("tls: {e}")))?
        .with_client_cert_verifier(verifier.clone())
        .with_single_cert(vec![cert], pkey)
        .map_err(|e| Error::other(format!("tls: {e}")))?;
    cfg.alpn_protocols = vec![b"h2".to_vec()];
    let within = within.min(HANDSHAKE_TIMEOUT);
    let tc = match tokio::time::timeout(within, TlsAcceptor::from(Arc::new(cfg)).accept(raw)).await {
        Err(_) => return Err(Error::Timeout.context("e2e handshake")),
        Ok(Err(e)) => {
            let e = verifier.refused.lock().unwrap().take().unwrap_or_else(|| handshake_err(e));
            return Err(e.context("e2e handshake"));
        }
        Ok(Ok(tc)) => tc,
    };
    let Some((sub, chain)) = verifier.verified.lock().unwrap().take() else {
        return Err(Error::other("e2e handshake: the client presented no certificate"));
    };
    if let Some(chain) = chain {
        trust.accept_root_chain(&chain).map_err(|e| Error::other(e.to_string()))?;
    }
    Ok((tc, sub))
}

#[cfg(test)]
mod tests {
    use super::*;

    // TestHandshakeTimeLimit: a handshake with a peer that never answers
    // ends within its time limit, at either end.
    #[tokio::test]
    async fn handshakes_end_in_time() {
        let key = SoftwareKey::generate();
        let trust = Arc::new(Trust::new("o_owner"));
        let creds = Credentials::default();
        let within = Duration::from_millis(200);
        let (_peer, raw) = tokio::io::duplex(1 << 16);
        let started = std::time::Instant::now();
        let e = client_handshake(raw, &key, &creds, &trust, "m_machine", within).await.err().unwrap();
        assert_eq!(e.to_string(), "e2e handshake: context deadline exceeded");
        let (_peer, raw) = tokio::io::duplex(1 << 16);
        let accept: Accept = Arc::new(|_| Ok(()));
        let e = server_handshake(raw, &key, &creds, &trust, accept, within).await.err().unwrap();
        assert_eq!(e.to_string(), "e2e handshake: context deadline exceeded");
        assert!(started.elapsed() < Duration::from_secs(3));
    }
}

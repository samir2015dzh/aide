//! The certificates of the end-to-end handshake (pkg/identity/tlscert.go):
//! self-signed for a day, with the presenter's Aide credentials in an
//! extension. Trust comes from the credentials, never from the certificate.

use std::time::Duration;

use aide_identity::pb::Credentials;
use aide_identity::{PublicKey, SoftwareKey, Subject, parse_public_key};
use buffa::Message;
use rcgen::{
    CertificateParams, CustomExtension, DistinguishedName, DnType, ExtendedKeyUsagePurpose, KeyPair, KeyUsagePurpose,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};

use crate::Error;

/// `credentialsOID`: 2.25.<a private arc>.
pub const CREDENTIALS_OID: &[u64] = &[2, 25, 0x7f3c9a52, 0x0e1b4a70];

/// A certificate for key, carrying creds (`identity.TLSCertificate`), and the
/// key as rustls takes it.
pub fn tls_certificate(
    key: &SoftwareKey,
    creds: &Credentials,
) -> Result<(CertificateDer<'static>, PrivateKeyDer<'static>), Error> {
    let der = key.to_pkcs8_der();
    let pkcs8 = PrivatePkcs8KeyDer::from(der.clone());
    let kp = KeyPair::from_pkcs8_der_and_sign_algo(&pkcs8, &rcgen::PKCS_ECDSA_P256_SHA256)
        .map_err(|e| Error::other(format!("x509: {e}")))?;
    let mut p = CertificateParams::default();
    let mut serial = [0u8; 8];
    rand_core::RngCore::fill_bytes(&mut rand_core::OsRng, &mut serial);
    serial[0] &= 0x3f; // below 2^62, as Go draws it
    p.serial_number = Some(rcgen::SerialNumber::from_slice(&serial));
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, "aide");
    p.distinguished_name = dn;
    let now = time::OffsetDateTime::now_utc();
    p.not_before = now - Duration::from_secs(3600);
    p.not_after = now + Duration::from_secs(24 * 3600);
    p.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    p.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth, ExtendedKeyUsagePurpose::ClientAuth];
    p.custom_extensions = vec![CustomExtension::from_oid_content(CREDENTIALS_OID, creds.encode_to_vec())];
    let cert = p.self_signed(&kp).map_err(|e| Error::other(format!("x509: {e}")))?;
    Ok((cert.der().clone(), PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(der))))
}

/// The public key and the credentials a peer's one certificate carries
/// (`identity.PeerCredentials`).
pub fn peer_credentials(certs: &[CertificateDer<'_>]) -> Result<(PublicKey, Credentials), Error> {
    let [cert] = certs else {
        return Err(Error::other("expected exactly one peer certificate"));
    };
    let (_, c) = x509_parser::parse_x509_certificate(cert.as_ref()).map_err(|e| Error::other(format!("x509: {e}")))?;
    let spki = c.public_key().raw;
    if c.public_key().algorithm.algorithm != x509_parser::oid_registry::OID_KEY_TYPE_EC_PUBLIC_KEY {
        return Err(Error::other("peer key is not ECDSA"));
    }
    let pub_key = parse_public_key(spki).map_err(|e| Error::other(e.to_string()))?;
    let oid = x509_parser::der_parser::oid::Oid::from(CREDENTIALS_OID).expect("the credentials OID");
    for e in c.extensions() {
        if e.oid == oid {
            let creds = Credentials::decode_from_slice(e.value).map_err(|e| Error::other(format!("proto: {e}")))?;
            return Ok((pub_key, creds));
        }
    }
    Err(Error::other("peer certificate carries no aide credentials"))
}

/// Whether the verified subject's key is the TLS key the peer proved it
/// holds (`identity.SubjectPublicKeyMatches`).
pub fn subject_key_matches(s: &Subject, tls_key: &PublicKey) -> bool {
    s.public_key == *tls_key
}

/// The private key to sign the handshake with.
pub fn signing_key(key: &PrivateKeyDer<'_>) -> Result<std::sync::Arc<dyn rustls::sign::SigningKey>, Error> {
    rustls::crypto::aws_lc_rs::sign::any_ecdsa_type(key).map_err(|e| Error::other(format!("tls: {e}")))
}

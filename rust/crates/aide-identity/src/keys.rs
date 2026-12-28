use data_encoding::{BASE32_NOPAD, Encoding};
use p256::ecdsa::signature::{Signer as _, Verifier as _};
use p256::ecdsa::{DerSignature, Signature, SigningKey, VerifyingKey};
use p256::pkcs8::{DecodePrivateKey, DecodePublicKey, EncodePrivateKey, EncodePublicKey, LineEnding};
use rand_core::{OsRng, RngCore};
use sha2::{Digest, Sha256};
use std::path::Path;

use crate::Error;

/// A P-256 public key.
pub type PublicKey = VerifyingKey;

/// Signs domain-separated messages with a P-256 key: ASN.1 DER over
/// SHA-256(message).
pub trait Signer {
    fn public(&self) -> PublicKey;
    fn sign_message(&self, message: &[u8]) -> Result<Vec<u8>, Error>;
}

/// A P-256 private key held in memory.
#[derive(Clone)]
pub struct SoftwareKey {
    key: SigningKey,
}

impl SoftwareKey {
    pub fn generate() -> Self {
        // A uniform scalar by rejection, as SigningKey::random draws it (that
        // one takes the rand_core of p256's own version).
        loop {
            let mut b = [0u8; 32];
            OsRng.fill_bytes(&mut b);
            if let Ok(key) = SigningKey::from_slice(&b) {
                return SoftwareKey { key };
            }
        }
    }

    pub fn from_pkcs8_der(der: &[u8]) -> Result<Self, Error> {
        SigningKey::from_pkcs8_der(der).map(|key| SoftwareKey { key }).map_err(|_| Error::new("not a P-256 key"))
    }

    pub fn to_pkcs8_der(&self) -> Vec<u8> {
        self.key.to_pkcs8_der().expect("P-256 keys always marshal").as_bytes().to_vec()
    }

    /// Reads a key saved as PKCS#8 PEM.
    pub fn load(path: &Path) -> std::io::Result<Self> {
        let pem = std::fs::read_to_string(path)?;
        SigningKey::from_pkcs8_pem(&pem).map(|key| SoftwareKey { key }).map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, format!("{}: not a P-256 key", path.display()))
        })
    }

    /// Writes the key as PKCS#8 PEM, mode 0600, through a temporary file.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let pem = self.key.to_pkcs8_pem(LineEnding::LF).expect("P-256 keys always marshal");
        let tmp = path.with_extension(match path.extension() {
            Some(e) => format!("{}.tmp", e.to_string_lossy()),
            None => "tmp".to_string(),
        });
        write_private(&tmp, pem.as_bytes())?;
        std::fs::rename(&tmp, path)
    }

    /// Loads the key at path, creating it if missing.
    pub fn load_or_create(path: &Path) -> std::io::Result<Self> {
        match Self::load(path) {
            Ok(k) => Ok(k),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let k = Self::generate();
                k.save(path)?;
                Ok(k)
            }
            Err(e) => Err(e),
        }
    }
}

#[cfg(unix)]
fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?;
    f.write_all(data)
}

#[cfg(not(unix))]
fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    std::fs::write(path, data)
}

impl Signer for SoftwareKey {
    fn public(&self) -> PublicKey {
        *self.key.verifying_key()
    }

    fn sign_message(&self, message: &[u8]) -> Result<Vec<u8>, Error> {
        let sig: DerSignature = self.key.sign(message);
        Ok(sig.as_bytes().to_vec())
    }
}

/// The PKIX SubjectPublicKeyInfo DER encoding.
pub fn marshal_public_key(pub_key: &PublicKey) -> Vec<u8> {
    pub_key.to_public_key_der().expect("P-256 keys always marshal").as_bytes().to_vec()
}

pub fn parse_public_key(spki: &[u8]) -> Result<PublicKey, Error> {
    VerifyingKey::from_public_key_der(spki).map_err(|_| Error::new("not a P-256 public key"))
}

/// Checks an ASN.1 DER signature over SHA-256(message).
pub(crate) fn verify_der(pub_key: &PublicKey, message: &[u8], sig: &[u8]) -> bool {
    match Signature::from_der(sig) {
        Ok(s) => pub_key.verify(message, &s).is_ok(),
        Err(_) => false,
    }
}

/// Lowercase base32 of SHA-256(SPKI).
pub fn fingerprint(spki: &[u8]) -> String {
    BASE32_NOPAD.encode(&Sha256::digest(spki)).to_ascii_lowercase()
}

pub fn key_id(pub_key: &PublicKey) -> String {
    fingerprint(&marshal_public_key(pub_key))
}

pub fn owner_id(first_root_key: &[u8]) -> String {
    format!("o_{}", &fingerprint(first_root_key)[..24])
}

pub fn machine_id(spki: &[u8]) -> String {
    format!("m_{}", &fingerprint(spki)[..24])
}

pub fn client_id(spki: &[u8]) -> String {
    format!("c_{}", &fingerprint(spki)[..24])
}

/// For humans: "abcd efgh".
pub fn short_fingerprint(spki: &[u8]) -> String {
    let fp = fingerprint(spki);
    format!("{} {}", &fp[..4], &fp[4..8])
}

/// Crockford base32 (no I, L, O, U).
fn crockford() -> Encoding {
    let mut spec = data_encoding::Specification::new();
    spec.symbols.push_str("0123456789ABCDEFGHJKMNPQRSTVWXYZ");
    spec.encoding().expect("a valid alphabet")
}

/// n random Crockford base32 characters.
pub fn random_code(n: usize) -> String {
    let mut b = vec![0u8; (n * 5).div_ceil(8)];
    OsRng.fill_bytes(&mut b);
    let mut s = crockford().encode(&b);
    s.truncate(n);
    s
}

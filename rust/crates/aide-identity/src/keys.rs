use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED, UnparsedPublicKey};
use data_encoding::{BASE32_NOPAD, Encoding};
use p256::ecdsa::signature::Signer as _;
use p256::ecdsa::{DerSignature, Signature, SigningKey, VerifyingKey};
use p256::pkcs8::{EncodePrivateKey, EncodePublicKey};
use rand_core::{OsRng, RngCore};
use sha2::{Digest, Sha256};
use std::path::Path;

use crate::Error;
use crate::gox509::Pkcs8Key;
use aide_base::gofile;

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

    /// The key of a PKCS#8 DER document, as Go's `x509.ParsePKCS8PrivateKey`
    /// reads it, with its errors; "not a P-256 key" for another key.
    pub fn from_pkcs8_der(der: &[u8]) -> Result<Self, Error> {
        match crate::gox509::parse_pkcs8_private_key(der).map_err(Error::new)? {
            Pkcs8Key::P256(d) => Ok(SoftwareKey { key: SigningKey::from_slice(&d).expect("a scalar Go takes") }),
            Pkcs8Key::Other => Err(Error::new("not a P-256 key")),
        }
    }

    /// `x509.MarshalPKCS8PrivateKey`.
    pub fn to_pkcs8_der(&self) -> Vec<u8> {
        self.key.to_pkcs8_der().expect("P-256 keys always marshal").as_bytes().to_vec()
    }

    /// `LoadKey`: the key in a PEM file (its first block, whatever its
    /// type, as PKCS#8), with Go's errors: the file's
    /// (`open <path>: no such file or directory`, of kind NotFound), then
    /// `<path>: no PEM block`, Go's x509 errors, and
    /// `<path>: not a P-256 key`.
    pub fn load(path: &Path) -> std::io::Result<Self> {
        let data = gofile::read_file(path)?;
        let invalid = |m: String| std::io::Error::new(std::io::ErrorKind::InvalidData, m);
        let p = path.to_string_lossy();
        let Some((block, _)) = crate::gopem::decode(&data) else {
            return Err(invalid(format!("{p}: no PEM block")));
        };
        match crate::gox509::parse_pkcs8_private_key(&block.bytes).map_err(invalid)? {
            Pkcs8Key::P256(d) => Ok(SoftwareKey { key: SigningKey::from_slice(&d).expect("a scalar Go takes") }),
            Pkcs8Key::Other => Err(invalid(format!("{p}: not a P-256 key"))),
        }
    }

    /// `SaveKey`: the key as PKCS#8 PEM, mode 0600, written to path.tmp and
    /// renamed; the folder is made 0700 first. Go's errors.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        gofile::mkdir_all(&gofile::dir(path), 0o700)?;
        let data = crate::gopem::encode("PRIVATE KEY", &self.to_pkcs8_der());
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(".tmp");
        let tmp = std::path::PathBuf::from(tmp);
        gofile::write_file(&tmp, &data, 0o600)?;
        gofile::rename(&tmp, path)
    }

    /// `LoadOrCreateKey`: the key at path, made and saved if there is none.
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

/// `ParsePublicKey`: a P-256 key in PKIX form, refused with Go's words
/// (x509.ParsePKIXPublicKey's, gox509).
pub fn parse_public_key(spki: &[u8]) -> Result<PublicKey, Error> {
    match crate::gox509::parse_pkix_public_key(spki).map_err(Error::new)? {
        crate::gox509::PkixKey::P256(point) => {
            VerifyingKey::from_sec1_bytes(&point).map_err(|_| Error::new("P256 point not on curve"))
        }
        crate::gox509::PkixKey::Other => Err(Error::new("not a P-256 public key")),
    }
}

/// Checks an ASN.1 DER signature over SHA-256(message). The arithmetic is
/// aws-lc's, several times p256's speed: a machine checks two signatures at
/// each session's start.
pub(crate) fn verify_der(pub_key: &PublicKey, message: &[u8], sig: &[u8]) -> bool {
    let Ok(s) = Signature::from_der(sig) else { return false };
    let point = pub_key.to_sec1_point(false);
    UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, point.as_bytes()).verify(message, &s.to_bytes()).is_ok()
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

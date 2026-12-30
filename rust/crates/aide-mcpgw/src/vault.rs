//! The vault: seals the private keys the gateway holds for
//! agents, under one master key kept in a file. A sealed key opens only
//! with the aad it was sealed with, so a key copied to another
//! connection's row doesn't.
//!
//! AES-256-GCM; the sealed form is a version byte (1), the 12-byte nonce,
//! then the ciphertext and tag: what the Go vault writes and opens.

use std::io;
use std::path::Path;

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use rand_core::{OsRng, RngCore};

const VERSION: u8 = 1;
const NONCE: usize = 12;

/// `aesVault`.
pub struct Vault {
    aead: Aes256Gcm,
}

/// What the vault says when it can't: `vault: not a sealed key` and the
/// like, as Go's errors read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultError(pub String);

impl std::fmt::Display for VaultError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for VaultError {}

impl Vault {
    /// `NewAESVault`: a vault under a 32-byte master key.
    pub fn new(key: &[u8]) -> Result<Vault, VaultError> {
        if key.len() != 32 {
            return Err(VaultError(format!("vault key is {} bytes, want 32", key.len())));
        }
        Ok(Vault { aead: Aes256Gcm::new_from_slice(key).expect("32 bytes") })
    }

    /// `KeyFileVault`: a vault under the master key in path, making the file
    /// (mode 0600, 32 random bytes, its directory 0700) when create is set
    /// and it is missing.
    pub fn key_file(path: &Path, create: bool) -> io::Result<Vault> {
        let key = match std::fs::read(path) {
            Ok(k) => k,
            Err(e) if e.kind() == io::ErrorKind::NotFound && create => {
                let mut key = vec![0u8; 32];
                OsRng.fill_bytes(&mut key);
                if let Some(dir) = path.parent() {
                    create_dir(dir)?;
                }
                write_private(path, &key)?;
                key
            }
            Err(e) => return Err(e),
        };
        Vault::new(&key).map_err(|e| io::Error::other(e.0))
    }

    /// `Seal`.
    pub fn seal(&self, plaintext: &[u8], aad: &[u8]) -> Result<Vec<u8>, VaultError> {
        let mut nonce = [0u8; NONCE];
        OsRng.fill_bytes(&mut nonce);
        let ct = self
            .aead
            .encrypt(&Nonce::from(nonce), Payload { msg: plaintext, aad })
            .map_err(|_| VaultError("vault: seal".into()))?;
        let mut out = Vec::with_capacity(1 + NONCE + ct.len());
        out.push(VERSION);
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&ct);
        Ok(out)
    }

    /// `Open`.
    pub fn open(&self, sealed: &[u8], aad: &[u8]) -> Result<Vec<u8>, VaultError> {
        if sealed.len() < 1 + NONCE || sealed[0] != VERSION {
            return Err(VaultError("vault: not a sealed key".into()));
        }
        let nonce: [u8; NONCE] = sealed[1..1 + NONCE].try_into().expect("12 bytes");
        self.aead
            .decrypt(&Nonce::from(nonce), Payload { msg: &sealed[1 + NONCE..], aad })
            .map_err(|_| VaultError("cipher: message authentication failed".into()))
    }
}

fn create_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
    }
}

fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(path)?.write_all(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seals_and_opens() {
        let v = Vault::new(&[7u8; 32]).unwrap();
        let s = v.seal(b"key", b"aad").unwrap();
        assert_eq!(s.len(), 1 + 12 + 3 + 16);
        assert_eq!(v.open(&s, b"aad").unwrap(), b"key");
        assert_eq!(v.open(&s, b"other").unwrap_err().0, "cipher: message authentication failed");
        let mut tampered = s.clone();
        *tampered.last_mut().unwrap() ^= 1;
        assert!(v.open(&tampered, b"aad").is_err());
        assert!(Vault::new(&[8u8; 32]).unwrap().open(&s, b"aad").is_err(), "opened with another master key");
        assert_eq!(v.open(&s[..5], b"aad").unwrap_err().0, "vault: not a sealed key");
        assert_eq!(Vault::new(&[1; 31]).err().unwrap().0, "vault key is 31 bytes, want 32");
    }

    #[test]
    fn key_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("d/mcp-vault.key");
        assert!(Vault::key_file(&p, false).is_err());
        let s = Vault::key_file(&p, true).unwrap().seal(b"x", b"").unwrap();
        assert_eq!(std::fs::read(&p).unwrap().len(), 32);
        assert_eq!(Vault::key_file(&p, false).unwrap().open(&s, b"").unwrap(), b"x");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }
}

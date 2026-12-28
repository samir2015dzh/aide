//! `oscrypt.go`: Chromium's OSCrypt seals a value as "v10" followed by a
//! 12-byte AES-GCM nonce, the ciphertext, and its 16-byte tag, under a
//! 256-bit key the browser (here the Claude desktop app, built on
//! Electron/Chromium) keeps in its Local State. Only the key's retrieval is
//! platform-specific (on Windows DPAPI); sealing and opening a blob given
//! the key is the same everywhere, so it runs, and is tested, on any OS.

use std::sync::Arc;

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine;
use rand_core::{OsRng, RngCore};
use serde_json::Value;

const PREFIX: &[u8] = b"v10";
const NONCE_LEN: usize = 12;
const TAG_LEN: usize = 16;
pub(super) const KEY_LEN: usize = 32;

/// `errUnsupportedOS`: where the OS has no way to open the Claude desktop
/// app's token cache (the key store is Windows-only so far).
pub(super) const UNSUPPORTED_OS: &str =
    "reading the Claude desktop token cache is not supported on this operating system";

/// `oscryptKeyFunc`: the OSCrypt key for a desktop user-data dir (the one
/// holding config.json and Local State); an error of [`UNSUPPORTED_OS`]'s
/// text where this OS can't get it. Tests supply a known key.
pub type KeyFn = Arc<dyn Fn(&str) -> Result<Vec<u8>, String> + Send + Sync>;

/// `oscryptOpen`: decrypts a v10 blob with a 32-byte key.
pub(super) fn open(key: &[u8], blob: &[u8]) -> Result<Vec<u8>, String> {
    if key.len() != KEY_LEN {
        return Err(format!("os_crypt key is {} bytes, want {KEY_LEN}", key.len()));
    }
    if blob.len() < PREFIX.len() + NONCE_LEN + TAG_LEN {
        return Err("os_crypt blob too short".into());
    }
    if &blob[..PREFIX.len()] != PREFIX {
        return Err("os_crypt blob is not \"v10\" (DPAPI-only or another scheme)".into());
    }
    let body = &blob[PREFIX.len()..];
    let (nonce, ct) = body.split_at(NONCE_LEN);
    let nonce: [u8; NONCE_LEN] = nonce.try_into().map_err(|_| "os_crypt blob too short".to_string())?;
    let gcm = Aes256Gcm::new_from_slice(key).map_err(|e| e.to_string())?;
    gcm.decrypt(&Nonce::from(nonce), ct).map_err(|_| "os_crypt open: cipher: message authentication failed".to_string())
}

/// `oscryptSeal`: open's inverse: plain sealed into a fresh v10 blob, as
/// the desktop app would, so a rewritten cache opens the same way.
pub(super) fn seal(key: &[u8], plain: &[u8]) -> Result<Vec<u8>, String> {
    if key.len() != KEY_LEN {
        return Err(format!("os_crypt key is {} bytes, want {KEY_LEN}", key.len()));
    }
    let gcm = Aes256Gcm::new_from_slice(key).map_err(|e| e.to_string())?;
    let mut nonce = [0u8; NONCE_LEN];
    OsRng.try_fill_bytes(&mut nonce).map_err(|e| e.to_string())?;
    let ct = gcm.encrypt(&Nonce::from(nonce), plain).map_err(|e| e.to_string())?;
    let mut out = Vec::with_capacity(PREFIX.len() + NONCE_LEN + ct.len());
    out.extend_from_slice(PREFIX);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    Ok(out)
}

/// `localStateEncryptedKey`: os_crypt.encrypted_key of a Local State file,
/// its 5-byte "DPAPI" marker stripped: the part that still needs the
/// platform's user key store to unwrap.
pub(super) fn local_state_encrypted_key(path: &str) -> Result<Vec<u8>, String> {
    let b = std::fs::read(path).map_err(|e| crate::Error::from(e).wrap(format!("open {path}")).to_string())?;
    let v: Value = serde_json::from_slice(&b).map_err(|e| format!("parsing {path}: {e}"))?;
    let enc = v.get("os_crypt").and_then(|o| o.get("encrypted_key")).and_then(Value::as_str).unwrap_or("");
    if enc.is_empty() {
        return Err(format!("{path} has no os_crypt.encrypted_key"));
    }
    let raw = base64::engine::general_purpose::STANDARD
        .decode(enc)
        .map_err(|e| format!("decoding os_crypt.encrypted_key: {e}"))?;
    const MARKER: &[u8] = b"DPAPI";
    if raw.len() < MARKER.len() || &raw[..MARKER.len()] != MARKER {
        return Err("os_crypt.encrypted_key is not DPAPI-wrapped".into());
    }
    Ok(raw[MARKER.len()..].to_vec())
}

/// `desktopKeyStoreAvailable`: this OS can unwrap the token cache key.
pub(super) const KEY_STORE_AVAILABLE: bool = cfg!(windows);

/// `defaultOSCryptKey`: Local State's os_crypt key from the user-data dir,
/// unwrapped with the platform key store (DPAPI on Windows).
pub(super) fn default_key(user_data_dir: &str) -> Result<Vec<u8>, String> {
    if !KEY_STORE_AVAILABLE {
        return Err(UNSUPPORTED_OS.into());
    }
    let path = std::path::Path::new(user_data_dir).join("Local State");
    let wrapped = local_state_encrypted_key(&path.to_string_lossy())?;
    dpapi_unprotect(&wrapped)
}

/// `dpapiUnprotect`: the Local State os_crypt key unwrapped with
/// CryptUnprotectData for this Windows user: it opens only in this user's
/// processes on this PC, so a copy of the file taken elsewhere yields
/// nothing.
#[cfg(windows)]
fn dpapi_unprotect(b: &[u8]) -> Result<Vec<u8>, String> {
    use windows_sys::Win32::Foundation::{HLOCAL, LocalFree};
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptUnprotectData,
    };
    let mut data = b.to_vec();
    let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_mut_ptr() };
    let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
    // SAFETY: input points at data, alive for the call; out is filled by
    // the call and freed with LocalFree once copied.
    let ok = unsafe {
        CryptUnprotectData(
            &input,
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    // SAFETY: out.pbData holds out.cbData bytes the call allocated.
    let v = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec() };
    // SAFETY: allocated by CryptUnprotectData with LocalAlloc.
    unsafe { LocalFree(out.pbData as HLOCAL) };
    Ok(v)
}

/// No equivalent off Windows: the Claude desktop app's token cache is
/// sealed to the Windows user's key store, which this OS cannot reach. The
/// standard Claude Code credentials file (unencrypted) is the only token
/// source here.
#[cfg(not(windows))]
fn dpapi_unprotect(_: &[u8]) -> Result<Vec<u8>, String> {
    Err(UNSUPPORTED_OS.into())
}

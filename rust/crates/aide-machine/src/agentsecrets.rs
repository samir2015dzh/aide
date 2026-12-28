//! `agentsecrets_windows.go`, `agentsecrets_darwin.go` and
//! `agentsecrets_other.go`: how a custom agent's secrets are kept in the
//! machine's credential store (customagents.go, sealSecret and
//! openSecret): on Windows sealed with DPAPI for this user; on a Mac with
//! a key in the login keychain (agentsecrets_darwin.rs); elsewhere as
//! they are, in the keys folder beside the machine's own private key,
//! readable by this user only, as that key is.

/// `sealSecret` on Windows: a custom agent's secret sealed with DPAPI for
/// this Windows user (CryptProtectData): only processes of this user on
/// this PC open it, and a copy of the file taken elsewhere opens nowhere.
#[cfg(windows)]
pub(crate) fn seal_secret(b: &[u8]) -> std::io::Result<Vec<u8>> {
    dpapi(b, true)
}

/// `openSecret` on Windows: opens what seal_secret sealed.
#[cfg(windows)]
pub(crate) fn open_secret(b: &[u8]) -> std::io::Result<Vec<u8>> {
    dpapi(b, false)
}

/// `secretStore`: where the values are kept, for the log and the docs.
#[cfg(windows)]
pub(crate) const SECRET_STORE: &str = "Windows DPAPI";

/// CryptProtectData (seal) or CryptUnprotectData, with secretEntropy:
/// another program of the same user calling CryptUnprotectData without it
/// opens nothing.
#[cfg(windows)]
fn dpapi(b: &[u8], seal: bool) -> std::io::Result<Vec<u8>> {
    use windows_sys::Win32::Foundation::{HLOCAL, LocalFree};
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };
    let blob = |b: &mut Vec<u8>| CRYPT_INTEGER_BLOB {
        cbData: b.len() as u32,
        pbData: if b.is_empty() { std::ptr::null_mut() } else { b.as_mut_ptr() },
    };
    let (mut data, mut entropy) = (b.to_vec(), aide_base::legacy::AGENT_SECRET_ENTROPY.as_bytes().to_vec());
    let (input, ent) = (blob(&mut data), blob(&mut entropy));
    let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
    // SAFETY: input and ent point at data and entropy, alive for the call;
    // out is filled by the call and freed with LocalFree once copied.
    let ok = unsafe {
        if seal {
            CryptProtectData(
                &input,
                std::ptr::null(),
                &ent,
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &input,
                std::ptr::null_mut(),
                &ent,
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        }
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    if out.pbData.is_null() {
        return Ok(Vec::new());
    }
    // SAFETY: out.pbData holds out.cbData bytes the call allocated.
    let v = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec() };
    // SAFETY: allocated by the call with LocalAlloc.
    unsafe { LocalFree(out.pbData as HLOCAL) };
    Ok(v)
}

/// `sealSecret` elsewhere: a custom agent's secret kept as it is: outside
/// Windows the machine has no credential store it can use without a
/// person present (a systemd user unit reaches no unlocked keyring for
/// sure), so the value is in the keys folder beside the machine's own
/// private key, readable by this user only, as that key is.
#[cfg(not(any(windows, target_os = "macos")))]
pub(crate) fn seal_secret(b: &[u8]) -> std::io::Result<Vec<u8>> {
    Ok(b.to_vec())
}

#[cfg(not(any(windows, target_os = "macos")))]
pub(crate) fn open_secret(b: &[u8]) -> std::io::Result<Vec<u8>> {
    Ok(b.to_vec())
}

#[cfg(not(any(windows, target_os = "macos")))]
pub(crate) const SECRET_STORE: &str = "the machine's keys folder (this user only)";

#[cfg(target_os = "macos")]
#[allow(unused_imports)] // used by customagents (M2.6)
pub(crate) use crate::agentsecrets_darwin::{SECRET_STORE, open_secret, seal_secret};

#[cfg(test)]
mod tests {
    use super::*;

    /// What is sealed opens as it was (any store).
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn sealed_secret_opens() {
        for v in [&b"sk-test-123"[..], b""] {
            let sealed = seal_secret(v).unwrap();
            assert_eq!(open_secret(&sealed).unwrap(), v);
        }
        if cfg!(windows) {
            assert_ne!(seal_secret(b"sk-test-123").unwrap(), b"sk-test-123", "sealed as it was");
        }
        assert!(!SECRET_STORE.is_empty());
    }
}

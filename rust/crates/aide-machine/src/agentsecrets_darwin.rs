//! `agentsecrets_darwin.go`: on a Mac a custom agent's secrets are sealed
//! with a key kept in the owner's login keychain (工单 #232 裁定第 11 条
//! (a)): the file beside the machine's keys holds only ciphertext, which
//! opens nowhere without this user's keychain. aided runs as the owner's
//! LaunchAgent, in their session, where the login keychain is unlocked.
//! The keychain is reached through /usr/bin/security; the key goes in on its standard input (security
//! -i), never in a process's arguments, which other users can read. The
//! item is the security tool's, so reading it back asks nothing.

use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::Mutex;

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use rand_core::{OsRng, RngCore};

/// The item's names; the tests have one of their own.
const KEYCHAIN_SERVICE: &str =
    if cfg!(test) { "com.aide.app.agent-secrets.test" } else { "com.aide.app.agent-secrets" };
const KEYCHAIN_ACCOUNT: &str = "aided";

/// `sealedPrefix`: marks a value sealed here; one without it is from
/// before (kept as it was, in the keys folder) and is read as it is, then
/// sealed when next written.
const SEALED_PREFIX: &[u8] = b"aidekc1:";

/// `secretStore`.
pub(crate) const SECRET_STORE: &str = "the macOS login keychain (item com.aide.app.agent-secrets)";

/// `secretKey`: the sealing key once read.
static SECRET_KEY: Mutex<Option<[u8; 32]>> = Mutex::new(None);

fn hex(b: &[u8]) -> String {
    b.iter().map(|c| format!("{c:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

/// The key the keychain holds: Ok(None) when there is no such item.
fn read_key() -> std::io::Result<Option<[u8; 32]>> {
    let out = Command::new("/usr/bin/security")
        .args(["find-generic-password", "-s", KEYCHAIN_SERVICE, "-a", KEYCHAIN_ACCOUNT, "-w"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| std::io::Error::other(format!("reading the keychain: {e}")))?;
    if out.status.success() {
        return match unhex(String::from_utf8_lossy(&out.stdout).trim()).and_then(|k| <[u8; 32]>::try_from(k).ok()) {
            Some(k) => Ok(Some(k)),
            None => Err(std::io::Error::other(format!("the keychain item {KEYCHAIN_SERVICE} is not a key Aide made"))),
        };
    }
    if out.status.code() == Some(44) {
        return Ok(None); // no such item
    }
    Err(std::io::Error::other(format!("reading the keychain: {}", out.status)))
}

/// `keychainKey`: the sealing key, from the keychain. With create, it is
/// made and stored there the first time; open_secret passes false so
/// decrypting existing ciphertext never creates a brand-new key.
fn keychain_key(create: bool) -> std::io::Result<[u8; 32]> {
    let mut kept = SECRET_KEY.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(k) = *kept {
        return Ok(k);
    }
    if let Some(k) = read_key()? {
        *kept = Some(k);
        return Ok(k);
    }
    if !create {
        return Err(std::io::Error::other(format!("the keychain item {KEYCHAIN_SERVICE} is missing")));
    }
    let mut k = [0u8; 32];
    OsRng.fill_bytes(&mut k);
    // Without -U, so two processes racing on the first creation cannot
    // overwrite each other's key; if the other won, its item is read back.
    let run = || -> std::io::Result<(std::process::ExitStatus, String)> {
        let mut c = Command::new("/usr/bin/security")
            .arg("-i")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()?;
        let line = format!(
            "add-generic-password -s {KEYCHAIN_SERVICE} -a {KEYCHAIN_ACCOUNT} -l \"Aide agent secrets\" -w {}\n",
            hex(&k)
        );
        c.stdin.take().expect("piped stdin").write_all(line.as_bytes())?;
        let out = c.wait_with_output()?;
        Ok((out.status, String::from_utf8_lossy(&out.stderr).trim().to_string()))
    };
    match run() {
        Ok((st, err)) if st.success() && err.is_empty() => {
            *kept = Some(k);
            Ok(k)
        }
        r => {
            if let Ok(Some(existing)) = read_key() {
                *kept = Some(existing);
                return Ok(existing);
            }
            let why = match r {
                Ok((st, err)) => format!("{st} {err}"),
                Err(e) => e.to_string(),
            };
            Err(std::io::Error::other(format!("keeping the key in the keychain: {why}")))
        }
    }
}

/// `sealSecret`: a custom agent's secret sealed with the keychain's key
/// (AES-GCM, the prefix as its additional data).
pub(crate) fn seal_secret(b: &[u8]) -> std::io::Result<Vec<u8>> {
    let k = keychain_key(true)?;
    let gcm = Aes256Gcm::new_from_slice(&k).map_err(|e| std::io::Error::other(e.to_string()))?;
    let mut nonce = [0u8; 12];
    OsRng.fill_bytes(&mut nonce);
    let ct = gcm
        .encrypt(&Nonce::from(nonce), Payload { msg: b, aad: SEALED_PREFIX })
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    Ok([SEALED_PREFIX, &nonce, &ct].concat())
}

/// `openSecret`: opens what seal_secret sealed; a value from before, kept
/// as it was, as it is.
pub(crate) fn open_secret(b: &[u8]) -> std::io::Result<Vec<u8>> {
    let Some(rest) = b.strip_prefix(SEALED_PREFIX) else { return Ok(b.to_vec()) };
    let k = keychain_key(false)?;
    let gcm = Aes256Gcm::new_from_slice(&k).map_err(|e| std::io::Error::other(e.to_string()))?;
    if rest.len() < 12 {
        return Err(std::io::Error::other("a sealed secret too short"));
    }
    let nonce: [u8; 12] = rest[..12].try_into().expect("12 bytes");
    gcm.decrypt(&Nonce::from(nonce), Payload { msg: &rest[12..], aad: SEALED_PREFIX })
        .map_err(|_| std::io::Error::other("cipher: message authentication failed"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A secret sealed with the keychain's key opens again, and the file
    /// holds no trace of it; a value kept from before opens as it is
    /// (工单 #232 P1). It writes to the login keychain, so it runs where
    /// asked (the Mac workflow).
    #[test]
    fn keychain_secrets() {
        if std::env::var_os("AIDE_KEYCHAIN_TEST").is_none() {
            eprintln!("skipped: it writes to the login keychain; set AIDE_KEYCHAIN_TEST=1");
            return;
        }
        struct Clean;
        impl Drop for Clean {
            fn drop(&mut self) {
                let args = ["delete-generic-password", "-s", KEYCHAIN_SERVICE, "-a", KEYCHAIN_ACCOUNT];
                let _ = Command::new("/usr/bin/security").args(args).output();
            }
        }
        let _clean = Clean;
        let sealed = seal_secret(b"sk-test-123").unwrap();
        assert!(sealed.starts_with(SEALED_PREFIX) && !sealed.windows(7).any(|w| w == b"sk-test"));
        *SECRET_KEY.lock().unwrap() = None; // read the key back from the keychain
        assert_eq!(open_secret(&sealed).unwrap(), b"sk-test-123");
        assert_eq!(open_secret(b"kept-before").unwrap(), b"kept-before");
    }
}

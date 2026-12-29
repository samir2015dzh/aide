//! Whom TLS trusts, as crypto/x509: Windows and Apple's systems check
//! certificates themselves, with what a person or a company installed there;
//! elsewhere the system's root certificates are files, beside Mozilla's for a
//! computer that has none.

use std::io;
use std::sync::{Arc, OnceLock};

/// The TLS configuration of every client here.
pub fn client_config() -> io::Result<Arc<rustls::ClientConfig>> {
    static KEPT: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    if let Some(cfg) = KEPT.get() {
        return Ok(cfg.clone());
    }
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let builder = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(io::Error::other)?;
    #[cfg(any(windows, target_vendor = "apple"))]
    let builder = {
        use rustls_platform_verifier::BuilderVerifierExt;
        builder.with_platform_verifier().map_err(io::Error::other)?
    };
    #[cfg(not(any(windows, target_vendor = "apple")))]
    let builder = builder.with_root_certificates(files::roots());
    Ok(KEPT.get_or_init(|| Arc::new(builder.with_no_client_auth())).clone())
}

#[cfg(not(any(windows, target_vendor = "apple")))]
mod files {
    use std::collections::HashSet;
    use std::path::{Path, PathBuf};

    use rustls::pki_types::{CertificateDer, pem::PemObject};

    pub fn roots() -> rustls::RootCertStore {
        let env = |k| std::env::var(k).ok().filter(|v| !v.is_empty());
        let mut roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
        roots.add_parsable_certificates(system(env("SSL_CERT_FILE"), env("SSL_CERT_DIR")));
        roots
    }

    /// `loadSystemRoots`: the first file that has any, and every file of the
    /// folders. SSL_CERT_FILE and SSL_CERT_DIR (folders between colons) take
    /// their places.
    pub(super) fn system(file: Option<String>, dirs: Option<String>) -> Vec<CertificateDer<'static>> {
        let files = file.map(|f| vec![f]).unwrap_or_else(|| {
            [
                "/etc/ssl/certs/ca-certificates.crt",
                "/etc/pki/tls/certs/ca-bundle.crt",
                "/etc/ssl/ca-bundle.pem",
                "/etc/pki/tls/cacert.pem",
                "/etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem",
                "/etc/ssl/cert.pem",
                "/usr/local/etc/ssl/cert.pem",
            ]
            .map(String::from)
            .into()
        });
        let dirs = dirs.map(|d| d.split(':').map(String::from).collect()).unwrap_or_else(|| {
            let mut dirs = vec!["/etc/ssl/certs".to_string(), "/etc/pki/tls/certs".into()];
            if cfg!(target_os = "android") {
                dirs.push("/system/etc/security/cacerts".into());
                dirs.push("/data/misc/keychain/certs-added".into());
            }
            dirs
        });
        let read = |f: &Path| -> Vec<CertificateDer<'static>> {
            CertificateDer::pem_file_iter(f).map(|c| c.flatten().collect()).unwrap_or_default()
        };
        let mut certs = files.iter().map(|f| read(Path::new(f))).find(|c| !c.is_empty()).unwrap_or_default();
        certs.extend(dirs.iter().flat_map(|d| in_dir(Path::new(d))).flat_map(|f| read(&f)));
        let mut seen = HashSet::new();
        certs.retain(|c| seen.insert(c.clone()));
        certs
    }

    /// `readUniqueDirectoryEntries`: dir's files, without the links to
    /// others of them (OpenSSL's names by hash).
    fn in_dir(dir: &Path) -> Vec<PathBuf> {
        let all = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path());
        all.filter(|f| !std::fs::read_link(f).is_ok_and(|to| !to.to_string_lossy().contains('/'))).collect()
    }
}

#[cfg(all(test, not(any(windows, target_vendor = "apple"))))]
mod tests {
    use rustls::pki_types::pem::PemObject;

    /// The file SSL_CERT_FILE names and the folders of SSL_CERT_DIR, each
    /// certificate once.
    #[test]
    fn system_roots() {
        let tmp = tempfile::tempdir().unwrap();
        let (one, two) = (tmp.path().join("one"), tmp.path().join("two"));
        std::fs::create_dir(&one).unwrap();
        std::fs::create_dir(&two).unwrap();
        let cert = |name: &str| {
            use base64::Engine;
            let made = rcgen::generate_simple_self_signed([name.to_string()]).unwrap();
            let der = base64::engine::general_purpose::STANDARD.encode(made.cert.der());
            format!("-----BEGIN CERTIFICATE-----\n{der}\n-----END CERTIFICATE-----\n")
        };
        let (a, b, c) = (cert("a"), cert("b"), cert("c"));
        std::fs::write(tmp.path().join("bundle"), format!("{a}{b}")).unwrap();
        std::fs::write(one.join("a.pem"), &a).unwrap();
        std::os::unix::fs::symlink("a.pem", one.join("0123abcd.0")).unwrap();
        std::fs::write(two.join("c.pem"), &c).unwrap();
        std::fs::write(two.join("README"), "no certificate").unwrap();
        let dirs = format!("{}:{}", one.display(), two.display());
        let got = super::files::system(Some(tmp.path().join("bundle").display().to_string()), Some(dirs));
        let der = |pem: &str| rustls::pki_types::CertificateDer::from_pem_slice(pem.as_bytes()).unwrap();
        assert_eq!(got, [der(&a), der(&b), der(&c)]);
    }
}

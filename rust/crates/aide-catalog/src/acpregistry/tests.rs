//! registry_test.go. The servers are plain http on loopback, which
//! secure_download allows (a local mirror's), where Go's tests serve TLS.

use std::collections::BTreeMap;
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use super::archive::extract_archive;
use super::*;
use crate::testserver::{Reply, Server};

fn sum(b: &[u8]) -> String {
    hex(&Sha256::digest(b))
}

fn zip_archive(files: &[(&str, &[u8])]) -> (Vec<u8>, String) {
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, data) in files {
        w.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
        w.write_all(data).unwrap();
    }
    let b = w.finish().unwrap().into_inner();
    let s = sum(&b);
    (b, s)
}

fn tar_gz_archive(files: &[(&str, &[u8])]) -> (Vec<u8>, String) {
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut t = tar::Builder::new(gz);
    for (name, data) in files {
        let mut h = tar::Header::new_gnu();
        h.set_size(data.len() as u64);
        h.set_mode(0o755);
        h.set_cksum();
        t.append_data(&mut h, name, *data).unwrap();
    }
    let b = t.into_inner().unwrap().finish().unwrap();
    let s = sum(&b);
    (b, s)
}

fn bin(archive: String, cmd: &str, sha: &str) -> Distribution {
    let mut m = BTreeMap::new();
    m.insert(
        current_platform(),
        BinaryTarget { archive, cmd: cmd.into(), sha256: sha.into(), ..BinaryTarget::default() },
    );
    Distribution { binary: m, ..Distribution::default() }
}

fn entry(id: &str, version: &str, d: Distribution) -> Entry {
    Entry { id: id.into(), name: id.into(), version: version.into(), distribution: d, ..Entry::default() }
}

fn index(agents: Vec<Entry>) -> Vec<u8> {
    serde_json::to_vec(&Index { version: "1.0.0".into(), agents }).unwrap()
}

/// A server whose index names its own URL: what it serves at each path.
async fn registry_server(routes: impl Fn(&str, &str) -> Option<Reply> + Send + Sync + 'static) -> Server {
    let url: Arc<OnceLock<String>> = Arc::new(OnceLock::new());
    let u = url.clone();
    let srv = Server::start(move |path| {
        routes(u.get().map(String::as_str).unwrap_or(""), path)
            .unwrap_or_else(|| Reply::Full(404, b"404 page not found\n".to_vec()))
    })
    .await;
    url.set(srv.url.clone()).unwrap();
    srv
}

fn reg(dir: &Path, url: &str) -> Registry {
    Registry::new(Options { data_dir: Some(dir.to_path_buf()), url: url.into(), ..Options::default() })
}

#[tokio::test]
async fn embedded_fallback_and_remote_sync() {
    // 1. Offline, the snapshot.
    let d = tempfile::tempdir().unwrap();
    let res = reg(d.path(), "http://127.0.0.1:1/unreachable").list(true).await;
    assert_eq!(res.source, "embedded");
    assert!(!res.entries.is_empty());
    assert!(!res.last_error.is_empty(), "no error recorded on a remote failure");
    for e in &res.entries {
        if !dedicated_builtin(e).is_empty() {
            let (kind, _, reason) = best_distribution(e, &current_platform());
            assert!(
                kind.is_empty() && reason.contains("dedicated built-in"),
                "{} installable: {kind:?} {reason:?}",
                e.id
            );
        }
    }

    // 2. A healthy index syncs and is kept on disk.
    let srv = Server::start(|_| {
        Reply::ok(index(vec![Entry {
            distribution: Distribution {
                npx: Some(PackageTarget {
                    package: "@example/demo-acp@2.0.0".into(),
                    args: vec!["--acp".into()],
                    ..Default::default()
                }),
                ..Distribution::default()
            },
            ..entry("demo-acp", "2.0.0", Distribution::default())
        }]))
    })
    .await;
    let data = tempfile::tempdir().unwrap();
    let res = reg(data.path(), &srv.url).list(false).await;
    assert_eq!((res.source.as_str(), res.entries.len(), res.entries[0].id.as_str()), ("remote", 1, "demo-acp"));

    // 3. Another registry, unreachable, still serves the fresh disk cache.
    let res = reg(data.path(), "http://127.0.0.1:1/unreachable").list(false).await;
    assert_eq!((res.source.as_str(), res.entries.len(), res.entries[0].id.as_str()), ("cache", 1, "demo-acp"));
}

#[tokio::test]
async fn install_binary_sha256_and_uninstall() {
    let cmd = if cfg!(windows) { "bin/demo-agent.exe" } else { "bin/demo-agent" };
    let (zip_bytes, good) = zip_archive(&[(cmd, b"fake-binary-payload")]);
    let (tgz_bytes, tgz_sum) = tar_gz_archive(&[(cmd, b"fake-tgz-payload")]);
    let (evil, evil_sum) = zip_archive(&[("../escape.exe", b"evil")]);
    let srv = registry_server(move |base, path| {
        Some(match path {
            "/registry.json" => Reply::ok(index(vec![
                Entry {
                    distribution: {
                        let mut d = bin(format!("{base}/good.zip"), "./bin/demo-agent", &good);
                        d.binary.values_mut().for_each(|t| t.args = vec!["--acp".into()]);
                        d
                    },
                    ..entry("good-zip", "1.0.0", Distribution::default())
                },
                entry("bad-hash", "1.0.0", bin(format!("{base}/good.zip"), "./bin/demo-agent", &"0".repeat(64))),
                entry("good-tgz", "1.2.0", bin(format!("{base}/good.tar.gz"), "./bin/demo-agent", &tgz_sum)),
                entry("evil-zip", "1.0.0", bin(format!("{base}/evil.zip"), "./bin/demo-agent", &evil_sum)),
            ])),
            "/good.zip" => Reply::ok(zip_bytes.clone()),
            "/good.tar.gz" => Reply::ok(tgz_bytes.clone()),
            "/evil.zip" => Reply::ok(evil.clone()),
            _ => return None,
        })
    })
    .await;
    let data = tempfile::tempdir().unwrap();
    let r = reg(data.path(), &format!("{}/registry.json", srv.url));

    // Antigravity is refused (#111).
    let e = r.install("antigravity", "", None).await.unwrap_err();
    assert!(e.contains("dedicated built-in provider"), "{e}");
    // A wrong SHA-256 is refused before unpacking.
    let e = r.install("bad-hash", "", None).await.unwrap_err();
    assert!(e.contains("SHA-256 verification failed"), "{e}");
    // Zip Slip is refused.
    let e = r.install("evil-zip", "", None).await.unwrap_err();
    assert!(e.contains("escapes target directory"), "{e}");

    // A good zip installs under data/acp-registry/installed/<name>/<version>.
    let inst = r.install("good-zip", "", None).await.unwrap();
    let (_, good) = zip_archive(&[(cmd, b"fake-binary-payload")]);
    assert_eq!((inst.distribution.as_str(), inst.sha256.as_str()), ("binary", good.as_str()));
    assert_eq!(inst.args, ["--acp"]);
    assert!(
        Path::new(&inst.install_dir).starts_with(data.path().join("acp-registry").join("installed").join("good-zip")),
        "{}",
        inst.install_dir
    );
    assert!(Path::new(&inst.command).exists(), "{}", inst.command);

    // And a tar.gz.
    let inst_tgz = r.install("good-tgz", "", None).await.unwrap();
    let (_, tgz_sum) = tar_gz_archive(&[(cmd, b"fake-tgz-payload")]);
    assert_eq!(inst_tgz.sha256, tgz_sum);

    // Uninstalling removes its folder.
    r.uninstall("good-zip").unwrap();
    assert!(!Path::new(&inst.install_dir).exists());
}

/// A .tar.bz2 holding bin/demo-agent ("fake-bz2-payload"), as Go's test has it.
const TAR_BZ2_FIXTURE: &str = "QlpoOTFBWSZTWUnbWw0AAHJ7gMqAEABAAv6AEAB3r94wCAggAHUVlMgDQB6h6Rk009QSSobQ1MEwjAaJh1u88IQXekIRRt8kI3s5AhgYhfXCp3lkOYBRTArVf2bViW9INJxR4Y44G9J4ChxGUrqEeiMtIAQdi7kinChIJO2thoA=";

/// 审计 D: what is offered as installable is what install does.
#[test]
fn best_distribution_honesty() {
    let plat = "linux-x86_64";
    let b = |archive: &str, sha: &str| {
        let mut m = BTreeMap::new();
        m.insert(
            plat.to_string(),
            BinaryTarget { archive: archive.into(), cmd: "./agent".into(), sha256: sha.into(), ..Default::default() },
        );
        m
    };
    let good = "a".repeat(64);
    let npx = Some(PackageTarget { package: "@example/agent@1.0.0".into(), ..Default::default() });
    let e = |id: &str, name: &str, binary: BTreeMap<String, BinaryTarget>, npx: Option<PackageTarget>| Entry {
        id: id.into(),
        name: name.into(),
        distribution: Distribution { binary, npx, uvx: None },
        ..Entry::default()
    };
    for (what, entry, kind, verified, reason) in [
        ("binary with sha", e("a", "", b("https://example.com/a.zip", &good), None), "binary", true, ""),
        (
            "sha256: prefix",
            e("a", "", b("https://example.com/a.zip", &format!("sha256:{}", good.to_uppercase())), None),
            "binary",
            true,
            "",
        ),
        ("no sha, no fallback", e("a", "", b("https://example.com/a.zip", ""), None), "", false, "no SHA-256"),
        (
            "no sha, npx fallback",
            e("a", "", b("https://example.com/a.zip", ""), npx.clone()),
            "npx",
            false,
            "no SHA-256",
        ),
        ("http url", e("a", "", b("http://example.com/a.zip", &good), None), "", false, "not an https URL"),
        ("tar.xz", e("a", "", b("https://example.com/a.tar.xz", &good), None), "", false, "format Aide cannot unpack"),
        ("tar.bz2", e("a", "", b("https://example.com/a.tar.bz2", &good), None), "binary", true, ""),
        (
            "bare executable",
            e("a", "", b("https://example.com/download/agent-linux-amd64", &good), None),
            "binary",
            true,
            "",
        ),
        (
            "antigravity-acp",
            e("antigravity-acp", "", b("https://example.com/a.zip", &good), None),
            "",
            false,
            "dedicated built-in",
        ),
        (
            "antigravity by name",
            e("agy", "Google Antigravity", BTreeMap::new(), npx.clone()),
            "",
            false,
            "dedicated built-in",
        ),
    ] {
        let (k, v, r) = best_distribution(&entry, plat);
        assert!(
            k == kind && v == verified && reason.is_empty() == r.is_empty() && r.contains(reason),
            "{what}: got {k:?} {v} {r:?}"
        );
    }
}

#[tokio::test]
async fn install_refusals() {
    let (zip_bytes, zip_sum) = zip_archive(&[("agent", b"payload")]);
    let downloads = Arc::new(AtomicUsize::new(0));
    let dl = downloads.clone();
    let srv = registry_server(move |base, path| {
        if path == "/registry.json" {
            return Some(Reply::ok(index(vec![
                entry("no-sha", "1", bin(format!("{base}/a.zip"), "./agent", "")),
                // Plain http off this computer (loopback http is allowed: secure_download).
                entry("plain-http", "1", bin("http://192.0.2.10/a.zip".into(), "./agent", &zip_sum)),
                entry("antigravity-acp", "1", bin(format!("{base}/a.zip"), "./agent", &zip_sum)),
                entry("good", "1", bin(format!("{base}/a.zip"), "./agent", &zip_sum)),
            ])));
        }
        dl.fetch_add(1, Ordering::SeqCst);
        Some(Reply::ok(zip_bytes.clone()))
    })
    .await;
    let data = tempfile::tempdir().unwrap();
    let r = reg(data.path(), &format!("{}/registry.json", srv.url));
    let taken = |n: &str| n == "taken";
    for (id, name, want) in [
        ("no-sha", "", "no SHA-256"),
        ("plain-http", "", "not an https URL"),
        ("antigravity-acp", "", "dedicated built-in"),
        ("good", "Bad Name", "not one Aide can use"),
        ("good", "taken", "already used by another agent"),
    ] {
        let e = r.install(id, name, Some(&taken)).await.unwrap_err();
        assert!(e.contains(want), "{id} {name:?}: {e}");
    }
    assert_eq!(downloads.load(Ordering::SeqCst), 0, "refused installs downloaded");
    let inst = r.install("good", "mine", Some(&taken)).await.unwrap();
    assert_eq!(inst.name, "mine");
}

#[tokio::test]
async fn install_tar_bz2_and_bare_executable() {
    use base64::Engine;
    let bz = base64::engine::general_purpose::STANDARD.decode(TAR_BZ2_FIXTURE).unwrap();
    let exe = b"#!/bin/sh\necho bare\n".to_vec();
    let (bz_sum, exe_sum) = (sum(&bz), sum(&exe));
    let (b2, e2) = (bz.clone(), exe.clone());
    let srv = registry_server(move |base, path| {
        Some(match path {
            "/registry.json" => Reply::ok(index(vec![
                entry("bz", "1", bin(format!("{base}/agent.tar.bz2"), "./bin/demo-agent", &bz_sum)),
                entry("bare", "1", bin(format!("{base}/download/?file=agent-linux"), "./agent", &exe_sum)),
            ])),
            "/agent.tar.bz2" => Reply::ok(b2.clone()),
            p if p.starts_with("/download/") => Reply::ok(e2.clone()),
            _ => return None,
        })
    })
    .await;
    let data = tempfile::tempdir().unwrap();
    let r = reg(data.path(), &format!("{}/registry.json", srv.url));
    let inst = r.install("bz", "", None).await.unwrap();
    assert_eq!(std::fs::read_to_string(&inst.command).unwrap(), "fake-bz2-payload");
    let inst = r.install("bare", "", None).await.unwrap();
    assert_eq!(std::fs::read(&inst.command).unwrap(), exe);
    assert_eq!(Path::new(&inst.command).file_name().unwrap(), "agent");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&inst.command).unwrap().permissions().mode();
        assert!(mode & 0o100 != 0, "{mode:o}");
    }
}

/// 审计 D: a large download on a slow line succeeds while bytes keep
/// coming; one that stops sending fails on the idle timeout, not a total
/// one. On real time with short durations (Go runs it on synctest's clock
/// with the production timeout).
#[tokio::test]
async fn download_idle_timeout() {
    const CHUNKS: usize = 4;
    let pause = Duration::from_millis(600);
    let srv = Server::start(move |path| Reply::Chunks {
        data: b"chunk".to_vec(),
        n: CHUNKS,
        pause,
        stall_after: (path == "/stall").then_some(2),
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let mut r = reg(dir.path(), "");
    r.idle = Duration::from_millis(1000);
    let dst = dir.path().join("f");

    let start = Instant::now();
    r.download_and_hash(&format!("{}/slow", srv.url), &dst).await.unwrap();
    let took = start.elapsed();
    assert!(took >= pause * CHUNKS as u32 && took > r.idle, "the slow download took {took:?}");
    assert_eq!(std::fs::read_to_string(&dst).unwrap(), "chunk".repeat(CHUNKS));

    let start = Instant::now();
    let e = r.download_and_hash(&format!("{}/stall", srv.url), &dst).await.unwrap_err();
    assert_eq!(e, "the download stalled: no data for 1s");
    let took = start.elapsed();
    assert!(took >= pause + r.idle && took < pause * 2 + r.idle * 2, "the stalled download failed after {took:?}");
}

/// Redirects are followed only to where a download may come from.
#[tokio::test]
async fn download_redirects() {
    let srv = registry_server(|base, path| {
        Some(match path {
            "/to-plain" => Reply::Redirect("http://192.0.2.10/a.zip".into()),
            "/to-file" => Reply::Redirect(format!("{base}/file")),
            "/file" => Reply::ok("payload"),
            "/loop" => Reply::Redirect("/loop".into()),
            _ => return None,
        })
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let r = reg(dir.path(), "");
    let dst = dir.path().join("f");
    let e = r.download_and_hash(&format!("{}/to-plain", srv.url), &dst).await.unwrap_err();
    assert_eq!(e, "Get \"http://192.0.2.10/a.zip\": refusing a redirect to a non-https URL (http://192.0.2.10/a.zip)");
    assert_eq!(r.download_and_hash(&format!("{}/to-file", srv.url), &dst).await.unwrap(), sum(b"payload"));
    let e = r.download_and_hash(&format!("{}/loop", srv.url), &dst).await.unwrap_err();
    assert!(e.ends_with(": too many redirects"), "{e}");
    let e = r.download_and_hash(&format!("{}/missing", srv.url), &dst).await.unwrap_err();
    assert_eq!(e, "HTTP 404");
}

/// 审计 D: offline, list serves its fallback for a while instead of
/// waiting on the network every time.
#[tokio::test]
async fn list_caches_failure() {
    let hits = Arc::new(AtomicUsize::new(0));
    let h = hits.clone();
    let srv = Server::start(move |_| {
        h.fetch_add(1, Ordering::SeqCst);
        Reply::Full(503, b"down\n".to_vec())
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let r = reg(dir.path(), &srv.url);
    for i in 0..3 {
        let res = r.list(false).await;
        assert!(res.source == "embedded" && res.last_error == "registry HTTP 503", "list {i}: {res:?}");
    }
    assert_eq!(hits.load(Ordering::SeqCst), 1, "asked again while the failure is cached");
    r.list(true).await; // an explicit refresh tries again
    assert_eq!(hits.load(Ordering::SeqCst), 2);
}

/// The snapshot is the official index (and Go's, byte for byte): its
/// antigravity entry is the Registry's id, guarded; it has no ids the
/// Registry does not.
#[test]
fn embedded_snapshot_is_official() {
    let go = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../internal/acpregistry/snapshot.json");
    if let Ok(b) = std::fs::read(&go) {
        assert!(b == EMBEDDED_SNAPSHOT, "data/acp-registry.json differs from {}", go.display());
    }
    let idx = embedded_index().unwrap();
    let ids: BTreeMap<&str, &Entry> = idx.agents.iter().map(|e| (e.id.as_str(), e)).collect();
    for wrong in ["claude-agent-acp", "amp"] {
        assert!(!ids.contains_key(wrong), "snapshot has {wrong:?}, which is not a Registry id");
    }
    let ag = ids.get("antigravity-acp").expect("antigravity-acp");
    assert_eq!(dedicated_builtin(ag), "antigravity");
    assert_eq!(builtin("antigravity-acp"), "antigravity");
}

/// Plain http is only for this computer's own loopback (a test's or a
/// local mirror's registry); anywhere else a binary comes over https (#147).
#[test]
fn secure_downloads() {
    for (raw, want) in [
        ("https://example.com/a.zip", true),
        ("http://127.0.0.1:8080/a.zip", true),
        ("http://[::1]:8080/a.zip", true),
        ("http://localhost/a.zip", true),
        ("http://example.com/a.zip", false),
        ("http://192.0.2.10/a.zip", false),
        ("http://127.0.0.1.example.com/a", false),
        ("ftp://127.0.0.1/a.zip", false),
        ("file:///tmp/a.zip", false),
    ] {
        assert_eq!(secure_download(&Url::parse(raw).unwrap()), want, "{raw}");
    }
}

/// Installing the same version again goes beside the earlier files: on
/// Windows the earlier agent may still be running from them (#147).
#[test]
fn reinstall_goes_beside() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().join("1.2.3");
    assert_eq!(fresh_dir(&dir).unwrap(), dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::create_dir_all(t.path().join("1.2.3-2")).unwrap();
    assert_eq!(fresh_dir(&dir).unwrap(), t.path().join("1.2.3-3"));
    // A parent that is a file (ENOTDIR) fails instead of looping forever.
    let file = t.path().join("not-a-dir");
    std::fs::write(&file, "x").unwrap();
    assert!(fresh_dir(&file.join("child")).is_err());
}

#[test]
fn agent_names() {
    let none = None;
    assert_eq!(normalize_agent_name("Demo_ACP", none), "demo-acp");
    assert_eq!(normalize_agent_name("9lives", none), "acp-9lives");
    assert_eq!(normalize_agent_name("  ", none), "acp-");
    assert_eq!(normalize_agent_name(&"a".repeat(40), none), "a".repeat(32));
    let taken = |n: &str| n == "demo" || n == "demo-acp";
    assert_eq!(normalize_agent_name("demo", Some(&taken)), "demo-2");
    let taken = |n: &str| n == "demo";
    assert_eq!(normalize_agent_name("demo", Some(&taken)), "demo-acp");
    assert_eq!(platform_for("windows", "amd64"), "windows-x86_64");
    assert_eq!(platform_for("darwin", "arm64"), "darwin-aarch64");
    assert_eq!(go_duration(Duration::from_secs(60)), "1m0s");
    assert_eq!(go_duration(Duration::from_millis(1500)), "1.5s");
    assert_eq!(go_duration(Duration::from_millis(100)), "100ms");
}

/// Hostile archives are refused as Go's extractArchive refuses them, and
/// nothing lands outside the target: a "../" name, an absolute name, a
/// symlink (zip) or link (tar) pointing out; setuid bits are dropped
/// (Go keeps `Mode().Perm()`).
#[test]
fn hostile_archives() {
    fn zip_with(add: impl FnOnce(&mut zip::ZipWriter<std::io::Cursor<Vec<u8>>>)) -> Vec<u8> {
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        add(&mut w);
        w.finish().unwrap().into_inner()
    }
    fn tar_with(name: &[u8], kind: tar::EntryType, link: Option<&str>) -> Vec<u8> {
        let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        let mut t = tar::Builder::new(gz);
        let mut h = tar::Header::new_old();
        h.as_old_mut().name[..name.len()].copy_from_slice(name);
        h.set_entry_type(kind);
        h.set_mode(0o755);
        if let Some(l) = link {
            h.set_link_name(l).unwrap();
        }
        let data: &[u8] = if kind == tar::EntryType::Regular { b"evil" } else { b"" };
        h.set_size(data.len() as u64);
        h.set_cksum();
        t.append(&h, data).unwrap();
        t.into_inner().unwrap().finish().unwrap()
    }
    let opts = zip::write::SimpleFileOptions::default;
    let file = |name: &'static str| {
        move |w: &mut zip::ZipWriter<std::io::Cursor<Vec<u8>>>| {
            w.start_file(name, opts()).unwrap();
            w.write_all(b"evil").unwrap();
        }
    };
    let cases: Vec<(&str, Vec<u8>, &str, &str)> = vec![
        ("zip ../", zip_with(file("../evil")), "a.zip", "archive entry \"../evil\" escapes target directory"),
        (
            "zip nested ../",
            zip_with(file("a/../../evil")),
            "a.zip",
            "archive entry \"a/../../evil\" escapes target directory",
        ),
        ("zip absolute", zip_with(file("/tmp/evil")), "a.zip", "archive entry \"/tmp/evil\" escapes target directory"),
        (
            "zip symlink out",
            zip_with(|w| w.add_symlink("bin/agent", "../../../etc/passwd", opts()).unwrap()),
            "a.zip",
            "archive contains disallowed symlink \"bin/agent\"",
        ),
        (
            "tar ../",
            tar_with(b"../evil", tar::EntryType::Regular, None),
            "a.tar.gz",
            "archive entry \"../evil\" escapes target directory",
        ),
        (
            "tar absolute",
            tar_with(b"/tmp/evil", tar::EntryType::Regular, None),
            "a.tar.gz",
            "archive entry \"/tmp/evil\" escapes target directory",
        ),
        (
            "tar symlink out",
            tar_with(b"agent", tar::EntryType::Symlink, Some("/etc/passwd")),
            "a.tar.gz",
            "archive contains disallowed link \"agent\"",
        ),
        (
            "tar hard link",
            tar_with(b"agent", tar::EntryType::Link, Some("../outside")),
            "a.tar.gz",
            "archive contains disallowed link \"agent\"",
        ),
    ];
    for (what, bytes, url, want) in cases {
        let t = tempfile::tempdir().unwrap();
        let archive = t.path().join("archive");
        std::fs::write(&archive, &bytes).unwrap();
        let dst = t.path().join("x").join("out");
        std::fs::create_dir_all(&dst).unwrap();
        let err = extract_archive(&archive, &format!("/{url}"), "./agent", &dst).unwrap_err();
        assert_eq!(err, want, "{what}");
        // Sniffed (no extension in the URL) the same.
        let err = extract_archive(&archive, "/download", "./agent", &dst).unwrap_err();
        assert_eq!(err, want, "{what}, sniffed");
        let mut left: Vec<_> = std::fs::read_dir(t.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        left.sort();
        assert_eq!(left, ["archive", "x"], "{what}: something was written outside");
        assert_eq!(std::fs::read_dir(t.path().join("x")).unwrap().count(), 1, "{what}");
    }

    // setuid, setgid and sticky bits are dropped; the permission bits kept.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let bytes = zip_with(|w| {
            w.start_file("agent", opts().unix_permissions(0o6755)).unwrap();
            w.write_all(b"x").unwrap();
        });
        let t = tempfile::tempdir().unwrap();
        let archive = t.path().join("archive");
        std::fs::write(&archive, &bytes).unwrap();
        let dst = t.path().join("out");
        std::fs::create_dir_all(&dst).unwrap();
        extract_archive(&archive, "/a.zip", "./agent", &dst).unwrap();
        let mode = std::fs::metadata(dst.join("agent")).unwrap().permissions().mode();
        assert_eq!(mode & 0o7000, 0, "{mode:o}");
        assert_eq!(mode & 0o700, 0o700, "{mode:o}");
    }
}

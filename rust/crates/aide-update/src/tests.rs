//! Updating, on signed releases served as GitHub serves
//! them, with programs that are shell scripts (on Windows the release's
//! programs are real ones: e2e's TestWindowsUpdate).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use jiff::{SignedDuration, Timestamp};
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{DerSignature, SigningKey};
use p256::pkcs8::EncodePublicKey;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

use crate::install::*;
use crate::release::{newer, sha256};
use crate::*;

static SYNCED: Mutex<Vec<(PathBuf, u64)>> = Mutex::new(Vec::new());

/// Notes what write_synced puts on disk.
pub(crate) fn synced(path: &Path, len: u64) {
    SYNCED.lock().unwrap().push((path.into(), len));
}

type Files = HashMap<String, Vec<u8>>;

/// `release`: a signed release served the way GitHub serves one: what is
/// asked for is somewhere else.
struct TestRelease {
    key: SigningKey,
    files: Arc<Mutex<Files>>,
    url: String,
}

fn key(seed: u8) -> SigningKey {
    SigningKey::from_slice(&[seed; 32]).unwrap()
}

fn sign(key: &SigningKey, b: &[u8]) -> Vec<u8> {
    let sig: DerSignature = key.sign(b);
    sig.as_bytes().to_vec()
}

fn program(version: &str) -> Vec<u8> {
    format!("#!/bin/sh\necho {version}\n").into_bytes()
}

impl TestRelease {
    async fn new() -> TestRelease {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/releases", l.local_addr().unwrap());
        let files: Arc<Mutex<Files>> = Arc::default();
        let served = files.clone();
        tokio::spawn(async move {
            while let Ok((mut c, _)) = l.accept().await {
                let served = served.clone();
                tokio::spawn(async move {
                    let mut head = Vec::new();
                    while !head.ends_with(b"\r\n\r\n") {
                        let Ok(b) = c.read_u8().await else { return };
                        head.push(b);
                    }
                    let head = String::from_utf8_lossy(&head).into_owned();
                    let path = head.split_whitespace().nth(1).unwrap_or_default().to_string();
                    let name = path.rsplit('/').next().unwrap_or_default().to_string();
                    let asked =
                        path.starts_with("/releases/latest/download/") || path.starts_with("/releases/download/v");
                    let body = served.lock().unwrap().get(&name).cloned();
                    let (line, body) = match body {
                        Some(_) if asked => (format!("302 Found\r\nLocation: /assets/{name}"), Vec::new()),
                        Some(b) if path.starts_with("/assets/") => ("200 OK".to_string(), b),
                        _ => ("404 Not Found".to_string(), b"404 page not found\n".to_vec()),
                    };
                    let head = format!("HTTP/1.1 {line}\r\nContent-Length: {}\r\n\r\n", body.len());
                    let _ = c.write_all(&[head.into_bytes(), body].concat()).await;
                });
            }
        });
        TestRelease { key: key(7), files, url }
    }

    /// Makes version the latest, with programs that say it.
    fn publish(&self, version: &str) {
        let mut files = Files::from([("version".into(), format!("{version}\n").into_bytes())]);
        for name in PROGRAMS {
            files.insert(asset(name), program(version));
        }
        *self.files.lock().unwrap() = files;
        self.sign();
    }

    fn put(&self, name: &str, b: Vec<u8>) {
        self.files.lock().unwrap().insert(name.into(), b);
    }

    fn sign(&self) {
        let mut files = self.files.lock().unwrap();
        files.retain(|name, _| !name.starts_with("checksums"));
        let sums: String = files.iter().map(|(name, b)| format!("{}  {name}\n", sha256(b))).collect();
        files.insert("checksums.txt.sig".into(), sign(&self.key, sums.as_bytes()));
        files.insert("checksums.txt".into(), sums.into_bytes());
    }

    /// The updates of the programs in dir, at version current.
    fn at(&self, data: &Path, dir: &Path, current: &str) -> Updates {
        let der = self.key.verifying_key().to_public_key_der().unwrap();
        Updates {
            data_dir: data.into(),
            current: current.into(),
            log: None,
            build: Build {
                releases: self.url.clone(),
                public_key: base64::engine::general_purpose::STANDARD.encode(der.as_bytes()),
                interval: Some(Duration::from_millis(20)),
                verify_within: Duration::from_millis(600),
                idle_every: Duration::from_millis(20),
                restart_after: Duration::from_millis(1),
                executable: Ok(dir.join(PROGRAMS[0])),
                local_app_data: None,
                ..Build::this()
            },
        }
    }
}

fn read(p: impl AsRef<Path>) -> String {
    String::from_utf8_lossy(&std::fs::read(p).unwrap_or_default()).into_owned()
}

fn write_program(p: impl AsRef<Path>, version: &str) {
    crate::state::write_synced(p.as_ref(), &program(version), 0o755).unwrap();
}

/// A folder with the programs at version.
fn programs_at(version: &str) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    for name in PROGRAMS {
        write_program(d.path().join(name), version);
    }
    d
}

fn temp() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

/// Fails unless each program in dir says version.
#[track_caller]
fn programs_are(dir: &Path, version: &str) {
    for name in PROGRAMS {
        assert_eq!(read(dir.join(name)), read_of(version), "{name}");
    }
}

fn read_of(version: &str) -> String {
    String::from_utf8(program(version)).unwrap()
}

async fn eventually(what: &str, mut cond: impl FnMut() -> bool) {
    let began = Instant::now();
    while !cond() {
        assert!(began.elapsed() < Duration::from_secs(10), "{what}: not in time");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn latest() {
    let r = TestRelease::new().await;
    let up = r.at(Path::new(""), Path::new(""), "0.1.0");
    r.publish("0.2.0");
    let rel = up.latest().await.unwrap();
    assert_eq!(rel.version, "0.2.0");
    assert!(rel.newer("0.1.1-beta.5") && !rel.newer("0.2.0") && !rel.newer("0.10.0"));
    assert!(newer("0.0.1", "dev"), "a build with no version is older than any");

    // A version the list doesn't sign.
    r.put("version", b"9.9.9\n".to_vec());
    let e = up.latest().await.unwrap_err();
    assert!(e.contains("not in its signed checksum list"), "{e}");
    // One that is none, signed.
    r.put("version", b"latest\n".to_vec());
    r.sign();
    assert_eq!(up.latest().await.unwrap_err(), "the release's version \"latest\" is not a version");
    // A list signed by another key, and one with no signature at all.
    r.publish("0.2.0");
    let sums = r.files.lock().unwrap()["checksums.txt"].clone();
    for sig in [sign(&key(8), &sums), Vec::new(), b"signature".to_vec()] {
        r.put("checksums.txt.sig", sig);
        let e = up.latest().await.unwrap_err();
        assert!(e.contains("does not verify"), "{e}");
    }
    // No release yet.
    r.files.lock().unwrap().clear();
    let e = up.latest().await.unwrap_err();
    assert_eq!(e, format!("{}/latest/download/checksums.txt: 404 Not Found", r.url));
}

/// The built-in key is the release key.
#[test]
fn public_key_is_the_release_key() {
    let pem = include_str!("../../../../scripts/release-pubkey.pem");
    let b: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
    assert_eq!(b, PUBLIC_KEY);
}

/// A signature `openssl dgst -sha256 -sign` makes, as scripts/release.sh
/// does, verifies.
#[test]
fn verifies_an_openssl_signature() {
    let d = temp();
    let run = |args: &[&str]| {
        let o = std::process::Command::new("openssl").args(args).current_dir(d.path()).output();
        o.is_ok_and(|o| o.status.success())
    };
    if !run(&["ecparam", "-genkey", "-name", "prime256v1", "-noout", "-out", "key.pem"]) {
        eprintln!("no openssl here");
        return;
    }
    assert!(run(&["ec", "-in", "key.pem", "-pubout", "-outform", "DER", "-out", "pub.der"]));
    let version = b"1.2.3\n";
    let public = base64::engine::general_purpose::STANDARD.encode(std::fs::read(d.path().join("pub.der")).unwrap());
    // Several: half of all signatures have a high S.
    for i in 0..8 {
        let sums = format!("{}  version\n{}  f{i}\n", sha256(version), sha256(b""));
        std::fs::write(d.path().join("sums"), &sums).unwrap();
        assert!(run(&["dgst", "-sha256", "-sign", "key.pem", "-out", "sig", "sums"]));
        let sig = std::fs::read(d.path().join("sig")).unwrap();
        let r = crate::release::verify(&public, sums.as_bytes(), &sig, version).unwrap();
        assert_eq!(r.version, "1.2.3");
        let e = crate::release::verify(&public, sums.to_uppercase().as_bytes(), &sig, version).unwrap_err();
        assert!(e.contains("does not verify"), "{e}");
    }
}

/// What Go's update.json holds is read, and written back as Go writes it.
#[test]
fn state_as_go() {
    let d = temp();
    let p = crate::state::path(d.path());
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    let go = r#"{
  "off": true,
  "checked": "2026-12-03T18:00:00.123456789+08:00",
  "from": "0.1.0",
  "to": "0.2.0",
  "updated": "2026-12-03T10:00:01Z",
  "pending": true,
  "started": "2026-12-03T10:00:02.5Z",
  "failed": "0.1.9",
  "seen": "0001-01-01T00:00:00Z",
  "more": 1
}"#;
    std::fs::write(&p, go).unwrap();
    let at = |s: &str| Some(s.parse::<Timestamp>().unwrap());
    let want = State {
        off: true,
        checked: at("2026-12-03T10:00:00.123456789Z"),
        available: String::new(),
        from: "0.1.0".into(),
        to: "0.2.0".into(),
        updated: at("2026-12-03T10:00:01Z"),
        pending: true,
        started: at("2026-12-03T10:00:02.5Z"),
        failed: "0.1.9".into(),
        seen: None,
    };
    assert_eq!(crate::state::load(d.path()), want);
    crate::state::edit(d.path(), |s| s.available = "0.3.0".into()).unwrap();
    assert_eq!(
        read(&p),
        r#"{
  "off": true,
  "checked": "2026-12-03T10:00:00.123456789Z",
  "available": "0.3.0",
  "from": "0.1.0",
  "to": "0.2.0",
  "updated": "2026-12-03T10:00:01Z",
  "pending": true,
  "started": "2026-12-03T10:00:02.5Z",
  "failed": "0.1.9"
}"#
    );
    crate::state::edit(d.path(), |s| *s = State::default()).unwrap();
    assert_eq!(read(&p), "{}");
}

#[cfg(unix)]
#[tokio::test]
async fn install() {
    let r = TestRelease::new().await;
    r.publish("0.2.0");
    let (data, dir) = (temp(), programs_at("0.1.0"));
    let up = r.at(data.path(), dir.path(), "0.1.0");
    let rel = up.latest().await.unwrap();
    assert_eq!(up.install(dir.path(), &rel).await.unwrap(), PROGRAMS);
    programs_are(dir.path(), "0.2.0");
    for name in PROGRAMS {
        assert_eq!(read(previous_path(dir.path(), name)), read_of("0.1.0"), "{name}'s previous");
        assert!(!new_path(dir.path(), name).exists(), "{name}'s new left behind");
        // Its old name is not made where there was none.
        assert!(dir.path().join(legacy_of(name)).symlink_metadata().is_err(), "{name}'s old name made");
        // On disk, whole, before it is renamed into place (工单 #239 I-05).
        let new = (new_path(dir.path(), name), program("0.2.0").len() as u64);
        assert!(SYNCED.lock().unwrap().contains(&new), "{name} not synced");
    }

    // Only the programs there: an agent CLI alone.
    let cli = temp();
    write_program(cli.path().join("aide"), "0.1.0");
    assert_eq!(up.install(cli.path(), &rel).await.unwrap(), ["aide"]);
    let none = temp();
    let e = up.install(none.path(), &rel).await.unwrap_err();
    assert_eq!(e, format!("no Aide programs in {}", none.path().display()));

    // One at a time.
    let _held = aide_base::flock::acquire(data.path().join("update")).unwrap();
    assert_eq!(up.install(dir.path(), &rel).await.unwrap_err(), "another update is running");
}

/// On Windows the programs' old names are copies, written in place: on
/// disk, whole, once the update is done, or a power loss could leave the
/// service of an installation from before the rename an empty program
/// (工单 #239).
#[cfg(windows)]
#[test]
fn legacy_copy_synced() {
    let dir = temp();
    for name in PROGRAMS {
        std::fs::write(dir.path().join(name), "new program").unwrap();
        std::fs::write(dir.path().join(legacy_of(name)), "old").unwrap();
    }
    crate::install::place_legacy(dir.path(), PROGRAMS).unwrap();
    for name in PROGRAMS {
        let old = dir.path().join(legacy_of(name));
        assert_eq!(std::fs::read(&old).unwrap(), b"new program");
        assert!(SYNCED.lock().unwrap().contains(&(old, 11)), "{name}'s old name not synced");
    }
}

/// A machine from a version with Her: her and the folders beside her, with
/// what an update kept of them, go with the update.
#[cfg(unix)]
#[tokio::test]
async fn install_removes_her_leftovers() {
    let r = TestRelease::new().await;
    r.publish("0.2.0");
    let (data, dir) = (temp(), programs_at("0.1.0"));
    let up = r.at(data.path(), dir.path(), "0.1.0");
    let mut left = Vec::new();
    for name in ["her", "her.exe"] {
        write_program(dir.path().join(name), "0.1.0");
        write_program(previous_path(dir.path(), name), "0.0.9");
        left.extend([dir.path().join(name), previous_path(dir.path(), name)]);
    }
    for name in ["her-console", "her-computer", "her-pdf"] {
        std::fs::create_dir_all(dir.path().join(name).join("assets")).unwrap();
        std::fs::write(dir.path().join(name).join("assets").join("a"), "0.1.0").unwrap();
        std::fs::create_dir_all(previous_path(dir.path(), name)).unwrap();
        left.extend([dir.path().join(name), previous_path(dir.path(), name)]);
    }
    std::fs::write(dir.path().join("hermit"), "mine").unwrap(); // not Her's: stays
    let rel = up.latest().await.unwrap();
    up.install(dir.path(), &rel).await.unwrap();
    for p in left {
        assert!(p.symlink_metadata().is_err(), "{} left", p.display());
    }
    assert_eq!(read(dir.path().join("hermit")), "mine");
    programs_are(dir.path(), "0.2.0");

    // A failed update leaves them as they are.
    r.publish("0.3.0");
    r.put(&asset("aide"), [program("0.3.0"), b" ".to_vec()].concat());
    write_program(dir.path().join("her"), "0.1.0");
    let rel = up.latest().await.unwrap();
    up.install(dir.path(), &rel).await.unwrap_err();
    assert!(dir.path().join("her").exists(), "her removed by a failed update");
}

/// A program that doesn't match its hash, doesn't say its version, or isn't
/// in the list replaces nothing.
#[cfg(unix)]
#[tokio::test]
async fn install_refuses() {
    let r = TestRelease::new().await;
    let cli = asset("aide");
    for what in ["does not match its checksum", "does not start as 0.2.0", "is not in the release's signed"] {
        r.publish("0.2.0");
        match what {
            "does not match its checksum" => r.put(&cli, [program("0.2.0"), b" ".to_vec()].concat()),
            "does not start as 0.2.0" => {
                r.put(&cli, program("0.1.9"));
                r.sign();
            }
            _ => {
                r.files.lock().unwrap().remove(&cli);
                r.sign();
            }
        }
        let (data, dir) = (temp(), programs_at("0.1.0"));
        let up = r.at(data.path(), dir.path(), "0.1.0");
        let rel = up.latest().await.unwrap();
        let e = up.install(dir.path(), &rel).await.unwrap_err();
        assert!(e.contains(what), "{what}: {e}");
        programs_are(dir.path(), "0.1.0");
        for name in PROGRAMS {
            assert!(!new_path(dir.path(), name).exists(), "{what}: {name}'s new left behind");
        }
    }
}

#[tokio::test]
async fn dir_refuses_the_app() {
    let r = TestRelease::new().await;
    let d = temp();
    let app = d.path().join("Aide.app").join("Contents").join("Resources");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::write(app.join(PROGRAMS[0]), "").unwrap();
    #[cfg(unix)]
    assert!(r.at(d.path(), &app, "0.1.0").dir().unwrap_err().contains("the Aide app"));
    // The Windows app's programs, in the folder install.ps1 uses.
    let bin = programs_at("0.1.0");
    let mut up = r.at(d.path(), bin.path(), "0.1.0");
    assert_eq!(up.dir().unwrap(), aide_base::paths::real(bin.path()).unwrap());
    up.build.local_app_data = Some(d.path().into());
    up.dir().unwrap();
    std::fs::create_dir_all(d.path().join("AideApp")).unwrap();
    std::fs::write(d.path().join("AideApp").join("Update.exe"), "").unwrap();
    assert!(up.dir().unwrap_err().contains("the Aide app"));
}

/// An installation from before the rename: its programs under their old
/// names, the new names links to them, and its service running the old name.
/// The update writes the programs under their new names and keeps the old ones
/// as links to them.
#[cfg(unix)]
#[tokio::test]
async fn install_over_an_installation_from_before_the_rename() {
    let r = TestRelease::new().await;
    r.publish("0.2.0");
    let (data, dir) = (temp(), temp());
    let up = r.at(data.path(), dir.path(), "0.1.0");
    for name in PROGRAMS {
        write_program(dir.path().join(legacy_of(name)), "0.1.0");
        std::os::unix::fs::symlink(legacy_of(name), dir.path().join(name)).unwrap();
    }
    let rel = up.latest().await.unwrap();
    // One that fails leaves the links as they were.
    r.put(&asset("aide"), b"broken".to_vec());
    up.install(dir.path(), &rel).await.unwrap_err();
    for name in PROGRAMS {
        assert_eq!(std::fs::read_link(dir.path().join(name)).unwrap(), Path::new(&legacy_of(name)));
    }
    r.publish("0.2.0");
    up.install(dir.path(), &rel).await.unwrap();
    for name in PROGRAMS {
        let p = dir.path().join(name);
        assert!(!p.symlink_metadata().unwrap().file_type().is_symlink(), "{name} is not the program itself");
        let old = dir.path().join(legacy_of(name));
        assert_eq!(std::fs::read_link(&old).unwrap(), Path::new(name));
        assert_eq!(read(old), read_of("0.2.0"));
    }
    programs_are(dir.path(), "0.2.0");
    assert_eq!((legacy_of("aided.exe"), legacy_of("aidedw.exe")), ("hermeshd.exe".into(), "hermeshdw.exe".into()));
}

/// 工单 #297: with no hard links the old program is kept by a copy, so
/// going back still works; when it can't be kept either, nothing is
/// replaced: the programs replaced before it go back, no mix is left.
#[cfg(unix)]
#[tokio::test]
async fn install_keeps_previous_or_replaces_nothing() {
    let r = TestRelease::new().await;
    r.publish("0.2.0");
    let (data, dir) = (temp(), programs_at("0.1.0"));
    let mut up = r.at(data.path(), dir.path(), "0.1.0");
    up.build.no_hard_links = true;
    let rel = up.latest().await.unwrap();
    up.install(dir.path(), &rel).await.unwrap();
    for name in PROGRAMS {
        assert_eq!(read(previous_path(dir.path(), name)), read_of("0.1.0"), "{name}'s previous");
    }

    // The last program's previous can't be made (a folder holds its place).
    let dir = programs_at("0.1.0");
    let last = PROGRAMS.last().unwrap();
    std::fs::create_dir_all(previous_path(dir.path(), last).join("x")).unwrap();
    up.build.no_hard_links = false;
    let e = up.install(dir.path(), &rel).await.unwrap_err();
    assert!(e.starts_with(&format!("{last} not replaced, the programs are as they were: ")), "{e}");
    programs_are(dir.path(), "0.1.0");
    for name in PROGRAMS {
        assert!(!new_path(dir.path(), name).exists(), "{name}'s new left behind");
    }
}

/// Edits at once each keep their change (工单 #239 I-L01), and are on disk
/// before they are in place (I-05).
#[test]
fn edit_concurrent() {
    let d = temp();
    let at = "2026-12-03T10:00:00Z".parse::<Timestamp>().unwrap();
    std::thread::scope(|s| {
        for i in 0..50 {
            let d = d.path();
            s.spawn(move || crate::state::edit(d, |s| s.off = true).unwrap());
            s.spawn(move || {
                let t = at.checked_add(SignedDuration::from_secs(i)).unwrap();
                crate::state::edit(d, |s| s.checked = s.checked.max(Some(t))).unwrap();
            });
        }
    });
    let s = crate::state::load(d.path());
    assert!(s.off && s.checked == Some(at.checked_add(SignedDuration::from_secs(49)).unwrap()), "{s:?}");
    let p = crate::state::path(d.path());
    let len = p.metadata().unwrap().len();
    assert!(SYNCED.lock().unwrap().contains(&(format!("{}.tmp", p.display()).into(), len)));
}

/// The background updater waits while a session runs, installs once none
/// does, and does nothing while automatic updates are off.
#[cfg(unix)]
#[tokio::test]
async fn background() {
    let r = TestRelease::new().await;
    r.publish("0.2.0");
    let (data, dir) = (temp(), programs_at("0.1.0"));
    let up = Arc::new(r.at(data.path(), dir.path(), "0.1.0"));
    up.edit(|s| s.off = true).unwrap();
    let stop = CancellationToken::new();
    let off = tokio::time::timeout(Duration::from_millis(300), up.background(&stop, || 0)).await;
    assert!(off.is_err(), "installed while off");
    assert_eq!(up.load().checked, None);

    up.edit(|s| s.off = false).unwrap();
    let busy = Arc::new(AtomicUsize::new(1));
    let (up2, busy2, stop2) = (up.clone(), busy.clone(), stop.clone());
    let done = tokio::spawn(async move { up2.background(&stop2, || busy2.load(Ordering::SeqCst)).await });
    eventually("the check on record", || up.load().available == "0.2.0" && up.load().checked.is_some()).await;
    tokio::time::sleep(Duration::from_millis(100)).await; // a few more of its waits while busy
    programs_are(dir.path(), "0.1.0");
    busy.store(0, Ordering::SeqCst);
    assert!(tokio::time::timeout(Duration::from_secs(10), done).await.expect("not installed once idle").unwrap());
    programs_are(dir.path(), "0.2.0");
    let s = up.load();
    assert!(s.from == "0.1.0" && s.to == "0.2.0" && s.available.is_empty() && s.pending, "{s:?}");
    assert_eq!(up.line(), "automatic · checked just now");

    // Stopped, it ends.
    stop.cancel();
    assert!(!up.background(&stop, || 0).await);
}

/// The version it went back from is not installed again; a newer one is, and
/// the skip ends with it.
#[cfg(unix)]
#[tokio::test]
async fn background_skips_a_failed_version() {
    let r = TestRelease::new().await;
    r.publish("0.2.0");
    let (data, dir) = (temp(), programs_at("0.1.0"));
    let up = r.at(data.path(), dir.path(), "0.1.0");
    up.edit(|s| (s.from, s.to, s.failed) = ("0.1.0".into(), "0.2.0".into(), "0.2.0".into())).unwrap();
    let stop = CancellationToken::new();
    let again = tokio::time::timeout(Duration::from_millis(300), up.background(&stop, || 0)).await;
    assert!(again.is_err(), "installed the version it went back from");
    programs_are(dir.path(), "0.1.0");
    let s = up.load();
    assert!(s.available.is_empty() && s.checked.is_some(), "{s:?}");

    r.publish("0.3.0");
    assert!(tokio::time::timeout(Duration::from_secs(10), up.background(&stop, || 0)).await.unwrap());
    programs_are(dir.path(), "0.3.0");
    let s = up.load();
    assert!(s.pending && s.to == "0.3.0", "{s:?}");
    r.at(data.path(), dir.path(), "0.3.0").starting().await;
    assert_eq!(up.load().failed, "");
}

/// A machine the background updater has just updated from 0.1.0 to 0.2.0,
/// as the new version finds it.
#[cfg(unix)]
async fn updated() -> (Updates, tempfile::TempDir, tempfile::TempDir) {
    let r = TestRelease::new().await;
    r.publish("0.2.0");
    let (data, dir) = (temp(), programs_at("0.1.0"));
    let old = r.at(data.path(), dir.path(), "0.1.0");
    let rel = old.latest().await.unwrap();
    old.place(&rel).await.unwrap();
    let s = old.load();
    assert!(s.pending && s.from == "0.1.0" && s.to == "0.2.0", "{s:?}");
    (r.at(data.path(), dir.path(), "0.2.0"), data, dir)
}

/// The new version connects in time: it stays, and is no longer pending.
#[cfg(unix)]
#[tokio::test]
async fn confirm_keeps_an_update_that_connects() {
    let (mut up, _data, dir) = updated().await;
    up.build.verify_within = Duration::from_secs(10);
    assert!(!up.starting().await, "went back at the first start");
    assert!(up.load().pending && up.load().started.is_some());
    let mut looks = 0;
    let connected = || {
        looks += 1;
        looks > 1
    };
    assert!(!up.confirm(&CancellationToken::new(), connected).await, "went back though connected");
    assert_eq!(looks, 2);
    let s = up.load();
    assert!(!s.pending && s.failed.is_empty(), "{s:?}");
    shift(&up, SignedDuration::from_secs(20)); // a later start, long after
    assert!(!up.starting().await, "went back at a later start");
    programs_are(dir.path(), "0.2.0");
}

/// The new version runs but never connects: once verify_within has passed,
/// it goes back to 0.1.0 and keeps that 0.2.0 failed.
#[cfg(unix)]
#[tokio::test]
async fn confirm_goes_back_when_not_connected() {
    let (mut up, _data, dir) = updated().await;
    up.starting().await;
    let began = Instant::now();
    assert!(up.confirm(&CancellationToken::new(), || false).await, "did not go back");
    assert!(began.elapsed() >= up.build.verify_within / 2, "went back after {:?}", began.elapsed());
    programs_are(dir.path(), "0.1.0");
    let s = up.load();
    assert!(!s.pending && s.failed == "0.2.0", "{s:?}");
    // The version before, started again, says so and keeps saying it.
    up.current = "0.1.0".into();
    assert!(!up.starting().await, "went back again");
    assert_eq!(up.failed(), "0.2.0");
    assert!(up.line().contains("went back from 0.2.0, which did not connect"), "{}", up.line());
    up.current = "0.3.0".into();
    assert_eq!(up.failed(), "");
}

/// The new version fails as it starts, again and again: its first start
/// after verify_within goes back, before anything else.
#[cfg(unix)]
#[tokio::test]
async fn starting_goes_back_from_a_crash_loop() {
    let (mut up, _data, dir) = updated().await;
    up.build.verify_within = Duration::from_secs(60);
    for _ in 0..3 {
        assert!(!up.starting().await, "went back too soon");
    }
    // Started a minute ago, and seen running just now.
    up.edit(|s| s.started = Some(s.started.unwrap().checked_sub(SignedDuration::from_secs(60)).unwrap())).unwrap();
    assert!(up.starting().await, "did not go back");
    programs_are(dir.path(), "0.1.0");
    let s = up.load();
    assert!(!s.pending && s.failed == "0.2.0", "{s:?}");
}

/// With nothing to go back to, the update stays and is no longer pending;
/// so it does with one program's alone, for no mix of versions is made.
#[cfg(unix)]
#[tokio::test]
async fn starting_without_a_previous() {
    for gone in [PROGRAMS, &PROGRAMS[1..]] {
        let (up, _data, dir) = updated().await;
        for name in gone {
            std::fs::remove_file(previous_path(dir.path(), name)).unwrap();
        }
        up.starting().await;
        tokio::time::sleep(up.build.verify_within).await;
        assert!(!up.starting().await, "went back to nothing");
        programs_are(dir.path(), "0.2.0");
        let s = up.load();
        assert!(!s.pending && s.failed.is_empty(), "{s:?}");
    }
}

/// Moves the state's times back by d, as if it had been written d ago.
#[cfg(unix)]
fn shift(up: &Updates, d: SignedDuration) {
    let back = |t: Option<Timestamp>| t.map(|t| t.checked_sub(d).unwrap());
    up.edit(|s| (s.started, s.seen) = (back(s.started), back(s.seen))).unwrap();
}

/// The new version started, and the computer went off (or its clock jumped
/// ahead) before it connected: the time it was not running does not count
/// against it, and at its next start it is not gone back from
/// (工单 #239 I-L03).
#[cfg(unix)]
#[tokio::test]
async fn starting_after_time_off() {
    let (mut up, _data, dir) = updated().await;
    up.build.verify_within = Duration::from_secs(60);
    for by in [SignedDuration::from_hours(2), SignedDuration::from_hours(-2)] {
        up.starting().await;
        shift(&up, by);
        assert!(!up.starting().await, "went back after the computer was off ({by})");
        programs_are(dir.path(), "0.2.0");
        let s = up.load();
        let ran = Timestamp::now().duration_since(s.started.unwrap());
        assert!(s.pending && !ran.is_negative() && ran < SignedDuration::from_secs(60), "{s:?}");
    }
    // Seen running since, it still has verify_within to connect.
    up.build.verify_within = Duration::ZERO;
    assert!(up.starting().await, "did not go back");
    programs_are(dir.path(), "0.1.0");
}

/// While it waits to connect, the new version notes it was seen running, so
/// a crash after minutes is no time off (工单 #239 I-L03).
#[cfg(unix)]
#[tokio::test]
async fn confirm_notes_it_runs() {
    let (mut up, _data, _dir) = updated().await;
    up.build.seen_every = Duration::from_millis(10);
    up.build.verify_within = Duration::from_secs(10);
    up.starting().await;
    let first = up.load();
    assert!(!up.confirm(&CancellationToken::new(), || up.load().seen > first.seen).await, "never noted it runs");
    let s = up.load();
    assert!(s.seen > first.seen && !s.pending, "{s:?}");
    let moved = s.started.unwrap().duration_since(first.started.unwrap()).abs();
    assert!(moved < SignedDuration::from_millis(500), "its first start moved by {moved}");
}

/// The update stops being pending while confirm waits (the owner updated by
/// hand meanwhile): at verify_within it goes back from nothing, though the
/// programs before are still there to go back to (工单 #239 I-L02).
#[cfg(unix)]
#[tokio::test]
async fn confirm_reads_the_state_at_its_end() {
    let (up, _data, dir) = updated().await;
    up.starting().await;
    let edited = AtomicBool::new(false);
    let waiting = || {
        if !edited.swap(true, Ordering::SeqCst) {
            up.edit(|s| (s.from, s.to, s.pending) = ("0.2.0".into(), "0.3.0".into(), false)).unwrap();
        }
        false
    };
    assert!(!up.confirm(&CancellationToken::new(), waiting).await, "went back from an update no longer pending");
    programs_are(dir.path(), "0.2.0");
    let s = up.load();
    assert!(!s.pending && s.failed.is_empty() && s.to == "0.3.0", "{s:?}");
}

/// Asking a downloaded program its version ends within its time limit: one
/// that leaves a process holding its output after it exits, or hangs with a
/// child that does, does not keep the updater waiting (工单 #239, section
/// 7.7).
#[cfg(unix)]
#[tokio::test]
async fn version_of_bounded() {
    let d = temp();
    for (name, script) in [("background", "echo 0.2.0\nsleep 30 &\n"), ("hang", "sleep 30 &\nwait\n")] {
        let p = d.path().join(name);
        crate::state::write_synced(&p, format!("#!/bin/sh\n{script}").as_bytes(), 0o755).unwrap();
        let began = Instant::now();
        let v = version_within(&p, Duration::from_secs(1)).await;
        assert!(began.elapsed() < Duration::from_secs(10), "took {:?}", began.elapsed());
        match name {
            "background" => assert_eq!(v.unwrap(), "0.2.0"),
            _ => assert_eq!(v.unwrap_err(), "it did not end in time"),
        }
    }
}

/// A Remote on the programs in dir, and how often it had aided restart.
#[cfg(unix)]
fn remote_at(r: &TestRelease, data: &Path, dir: &Path, supervised: bool) -> (Remote, Arc<AtomicUsize>) {
    let n = Arc::new(AtomicUsize::new(0));
    let c = n.clone();
    let restart = move || {
        c.fetch_add(1, Ordering::SeqCst);
    };
    (Remote::new(Arc::new(r.at(data, dir, "0.1.0")), supervised, restart), n)
}

/// 工单 #250: an update asked from a device installs a newer signed release
/// at once when nothing runs, pending until the new version connects, and has
/// aided restart; with nothing newer it does nothing.
#[cfg(unix)]
#[tokio::test]
async fn remote_update() {
    let r = TestRelease::new().await;
    r.publish("0.1.0");
    let (data, dir) = (temp(), programs_at("0.1.0"));
    let (remote, restarts) = remote_at(&r, data.path(), dir.path(), true);
    assert_eq!(remote.status(), Status::default());
    let asked = |outcome, latest: &str, busy| Asked { outcome, version: "0.1.0".into(), latest: latest.into(), busy };
    assert_eq!(remote.update(false, Box::new(|| 0)).await.unwrap(), asked("current", "0.1.0", 0));

    r.publish("0.2.0");
    assert_eq!(remote.update(false, Box::new(|| 0)).await.unwrap(), asked("updating", "0.2.0", 0));
    programs_are(dir.path(), "0.2.0");
    let s = crate::state::load(data.path());
    assert!(s.pending && s.from == "0.1.0" && s.to == "0.2.0", "{s:?}");
    eventually("aided restarted", || restarts.load(Ordering::SeqCst) == 1).await;
}

/// With sessions running it waits for them to end, says so in its status,
/// and installs once they do; now does not wait.
#[cfg(unix)]
#[tokio::test]
async fn remote_update_waits_for_sessions() {
    let r = TestRelease::new().await;
    r.publish("0.2.0");
    let (data, dir) = (temp(), programs_at("0.1.0"));
    let (remote, restarts) = remote_at(&r, data.path(), dir.path(), true);
    let busy = Arc::new(AtomicUsize::new(2));
    let running = || -> Busy {
        let b = busy.clone();
        Box::new(move || b.load(Ordering::SeqCst))
    };
    for _ in 0..2 {
        // Asked again, one wait is left.
        let res = remote.update(false, running()).await.unwrap();
        assert!(res.outcome == "waiting" && res.busy == 2, "{res:?}");
    }
    let st = remote.status();
    assert!(st.waiting == "0.2.0" && st.available == "0.2.0", "{st:?}");
    tokio::time::sleep(Duration::from_millis(100)).await;
    programs_are(dir.path(), "0.1.0");
    assert_eq!(restarts.load(Ordering::SeqCst), 0);
    busy.store(0, Ordering::SeqCst);
    eventually("installed once the sessions ended", || restarts.load(Ordering::SeqCst) == 1).await;
    programs_are(dir.path(), "0.2.0");
    assert_eq!(remote.status().waiting, "");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(restarts.load(Ordering::SeqCst), 1, "restarted twice");

    // Now, under running sessions: at once, and the wait before it ends.
    let (data, dir) = (temp(), programs_at("0.1.0"));
    let (remote, restarts) = remote_at(&r, data.path(), dir.path(), true);
    assert_eq!(remote.update(false, Box::new(|| 1)).await.unwrap().outcome, "waiting");
    let res = remote.update(true, Box::new(|| 1)).await.unwrap();
    assert!(res.outcome == "updating" && res.busy == 1, "{res:?}");
    assert_eq!(remote.status().waiting, "");
    eventually("restarted", || restarts.load(Ordering::SeqCst) == 1).await;
    programs_are(dir.path(), "0.2.0");
}

/// Where nothing would start the new version, or the app updates aided, it
/// says why and does nothing; a release that can't be read is said, not an
/// update.
#[cfg(unix)]
#[tokio::test]
async fn remote_update_refuses() {
    let r = TestRelease::new().await;
    r.publish("0.2.0");
    let (data, dir) = (temp(), programs_at("0.1.0"));
    let (remote, _) = remote_at(&r, data.path(), dir.path(), false);
    assert_eq!(remote.status().unsupported, "manual");
    remote.update(true, Box::new(|| 0)).await.unwrap_err();

    let app = data.path().join("Aide.app/Contents/Resources");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::write(app.join("aided"), "").unwrap();
    assert_eq!(remote_at(&r, data.path(), &app, true).0.status().unsupported, "app");

    let (remote, restarts) = remote_at(&r, data.path(), dir.path(), true);
    r.files.lock().unwrap().clear();
    let e = remote.update(true, Box::new(|| 0)).await.unwrap_err();
    assert!(e.starts_with("could not look for an update: "), "{e}");
    assert_eq!(remote.status().error, e);
    programs_are(dir.path(), "0.1.0");
    assert_eq!(restarts.load(Ordering::SeqCst), 0);
}

/// What `aided update` says when there is nothing to do, and with --check.
#[cfg(unix)]
#[tokio::test]
async fn run_and_auto() {
    let r = TestRelease::new().await;
    r.publish("0.2.0");
    let (data, dir) = (temp(), programs_at("0.1.0"));
    let mut up = r.at(data.path(), dir.path(), "0.1.0");
    let mut out = Vec::new();
    up.run(&mut out, true, false).await.unwrap();
    up.current = "0.2.0".into();
    up.run(&mut out, false, false).await.unwrap();
    for arg in ["off", "on", ""] {
        up.auto(&mut out, arg).unwrap();
        assert_eq!(up.load().off, arg == "off");
    }
    assert_eq!(up.auto(&mut out, "x").unwrap_err(), "\"x\": on or off");
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "Aide 0.2.0 is available (this computer has 0.1.0).\n\
         Aide 0.2.0 is the latest.\n\
         Automatic updates are off. `aided update` still updates.\n\
         Automatic updates are on: Aide updates itself when no session is running.\n\
         Automatic updates are on: Aide updates itself when no session is running.\n"
    );
    programs_are(dir.path(), "0.1.0");
    assert_eq!(up.line(), "automatic");
    up.edit(|s| (s.off, s.available) = (true, "0.3.0".into())).unwrap();
    assert_eq!(up.line(), "off · 0.3.0 is available");
}

#[test]
fn words() {
    use crate::command::{ago, and};
    assert_eq!(and(&["aided", "aidedw", "aide"]), "aided, aidedw and aide");
    assert_eq!((and(&["aide"]), and(&[])), ("aide".into(), String::new()));
    let at = |m| ago(SignedDuration::from_mins(m));
    assert_eq!([at(1), at(2), at(120), at(48 * 60)], ["just now", "2 minutes ago", "2 hours ago", "2 days ago"]);
}

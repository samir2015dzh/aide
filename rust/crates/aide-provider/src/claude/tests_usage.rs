//! claude's usage, token cache, OSCrypt, cache, /usage, get_usage and
//! models tests.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::cacheusage::*;
use super::cliusage::*;
use super::models::*;
use super::oscrypt::{self, KEY_LEN, KeyFn, UNSUPPORTED_OS};
use super::tokencache::*;
use super::usage::*;
use super::*;
use crate::{Check, USAGE_FAILED, USAGE_NONE, UsageWindow};

fn testdata(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("testdata/claude").join(name)
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn tmp() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

/// A fixed 32-byte key stands in for the OSCrypt key the platform key
/// store would yield, so the whole desktop-cache path (seal, open, pick,
/// rewrite) runs on any OS in tests.
const TEST_KEY: [u8; KEY_LEN] = [0x24; KEY_LEN];

fn test_key_fn() -> KeyFn {
    Arc::new(|_| Ok(TEST_KEY.to_vec()))
}

fn ms(t: SystemTime) -> i64 {
    unix_milli(Some(t))
}

/// `sealCacheV2`: a config.json token-cache value: base64(OSCrypt(json)).
fn seal_cache_v2(cache: &Value) -> String {
    let sealed = oscrypt::seal(&TEST_KEY, &serde_json::to_vec(cache).unwrap()).unwrap();
    base64::engine::general_purpose::STANDARD.encode(sealed)
}

/// `desktopLayout`: a signed-in Claude Desktop layout desktop_user_data
/// finds; (home, appData, their folders kept). The token cache holds two
/// entries; only one grants user:inference.
struct Layout {
    home: tempfile::TempDir,
    app_data: tempfile::TempDir,
    local: tempfile::TempDir,
}

impl Layout {
    fn cfg_path(&self) -> PathBuf {
        self.app_data.path().join("Claude").join("config.json")
    }

    fn dirs(&self) -> Vec<String> {
        desktop::desktop_user_data(&s(self.home.path()), &s(self.app_data.path()), "")
    }

    fn reader(&self) -> UsageReader {
        let mut r = UsageReader::default();
        (r.home, r.app_data, r.local_app_data) = (s(self.home.path()), s(self.app_data.path()), s(self.local.path()));
        r.key_fn = Some(test_key_fn());
        r
    }
}

fn desktop_layout(access: &str, refresh: &str, expires_at: SystemTime) -> Layout {
    let l = Layout { home: tmp(), app_data: tmp(), local: tmp() };
    let dir = l.app_data.path().join("Claude");
    std::fs::create_dir_all(&dir).unwrap();
    let cache = json!({
        // Scopes carried in the record.
        "acct:home-1:client-xyz:profile": {
            "token": "other-token-not-inference",
            "expiresAt": ms(expires_at),
            "scopes": ["user:profile"],
            "clientId": "client-xyz",
        },
        // Scopes carried only in the MSAL-style key.
        "acct:home-1:client-xyz:https://api.anthropic.com:user:inference user:profile": {
            "token": access,
            "refreshToken": refresh,
            "expiresAt": ms(expires_at),
        },
    });
    let cfg = json!({
        "oauth:tokenCacheV2": seal_cache_v2(&cache),
        "lastKnownAccountUuid": "home-1",
        "windowSizeWasSignedIn": true,
        "someOtherSetting": "keep-me",
    });
    std::fs::write(dir.join("config.json"), serde_json::to_vec_pretty(&cfg).unwrap()).unwrap();
    l
}

/// `credentialsLayout`: a standard Claude Code credentials file.
fn credentials_layout(access: &str, refresh: &str, expires_at: SystemTime) -> Layout {
    let l = Layout { home: tmp(), app_data: tmp(), local: tmp() };
    let dir = l.home.path().join(".claude");
    std::fs::create_dir_all(&dir).unwrap();
    let cf = json!({
        "claudeAiOauth": {
            "accessToken": access,
            "refreshToken": refresh,
            "expiresAt": ms(expires_at),
            "scopes": ["user:inference", "user:profile"],
            "clientId": "client-cli",
        },
        "keepThis": 7,
    });
    std::fs::write(dir.join(".credentials.json"), serde_json::to_vec_pretty(&cf).unwrap()).unwrap();
    l
}

fn now_plus(secs: i64) -> SystemTime {
    if secs >= 0 {
        SystemTime::now() + Duration::from_secs(secs as u64)
    } else {
        SystemTime::now() - Duration::from_secs(secs.unsigned_abs())
    }
}

/// A request a test server took.
#[derive(Clone, Debug, Default)]
struct Req {
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Req {
    fn header(&self, k: &str) -> String {
        self.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(k)).map(|(_, v)| v.clone()).unwrap_or_default()
    }
}

/// What a test server answers: status, Content-Type ("" none), body.
type Handler = Arc<dyn Fn(&Req) -> (u16, String, Vec<u8>) + Send + Sync>;

/// `httptest.NewServer`: an HTTP/1.1 server on a loopback port answering
/// with h; its URL.
async fn serve(h: Handler) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut c, _)) = l.accept().await else { return };
            let h = h.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut b = [0u8; 4096];
                let head_end = loop {
                    if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break i + 4;
                    }
                    match c.read(&mut b).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&b[..n]),
                    }
                };
                let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                let mut lines = head.split("\r\n");
                lines.next(); // the request line
                let headers: Vec<(String, String)> = lines
                    .filter_map(|l| l.split_once(':').map(|(k, v)| (k.trim().to_string(), v.trim().to_string())))
                    .collect();
                let mut req = Req { headers, body: buf[head_end..].to_vec() };
                let want: usize = req.header("content-length").parse().unwrap_or(0);
                while req.body.len() < want {
                    match c.read(&mut b).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => req.body.extend_from_slice(&b[..n]),
                    }
                }
                let (status, ctype, body) = h(&req);
                let mut res = format!("HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n", body.len());
                if !ctype.is_empty() {
                    res.push_str(&format!("Content-Type: {ctype}\r\n"));
                }
                res.push_str("\r\n");
                let _ = c.write_all(res.as_bytes()).await;
                let _ = c.write_all(&body).await;
            });
        }
    });
    format!("http://{addr}")
}

/// `usageServer`: answers body to the bearer of want with the beta header,
/// 401 to anyone else.
async fn usage_server(want: &str, body: &str) -> String {
    let (want, body) = (format!("Bearer {want}"), body.to_string());
    serve(Arc::new(move |r: &Req| {
        if r.header("authorization") != want || r.header("anthropic-beta") != OAUTH_BETA_HEADER {
            return (401, String::new(), b"wrong bearer or beta header".to_vec());
        }
        (200, "application/json".into(), body.clone().into_bytes())
    }))
    .await
}

const USAGE_BODY: &str = r#"{
  "five_hour":  {"utilization": 20.0, "resets_at": "2026-11-20T20:39:59.735515+00:00"},
  "seven_day":  {"utilization": 59.0, "resets_at": "2026-11-26T06:59:59.735549+00:00"},
  "seven_day_opus": null,
  "seven_day_sonnet": {"utilization": 12.5, "resets_at": "2026-11-26T06:59:59Z"}
}"#;

fn keys(u: &Usage) -> Vec<&str> {
    u.windows.iter().map(|w| w.key.as_str()).collect()
}

/// `TestUsageReader_DesktopLayout`.
#[tokio::test]
async fn usage_reader_desktop_layout() {
    let access = "sk-ant-oat-DESKTOP-abcdefghijklmnop";
    let l = desktop_layout(access, "refresh-desktop", now_plus(48 * 3600));
    let mut r = l.reader();
    r.usage_url = usage_server(access, USAGE_BODY).await;
    let u = r.read().await;
    assert_eq!(u.unavailable, "", "{u:?}");
    assert_eq!(keys(&u), ["five_hour", "seven_day", "seven_day_sonnet"], "nulls skipped");
    assert_eq!((u.windows[0].utilization, u.windows[1].utilization), (20.0, 59.0));
}

/// `TestUsageReader_CredentialsLayout`: no desktop layout and an empty
/// appData: the credentials file is the only source.
#[tokio::test]
async fn usage_reader_credentials_layout() {
    let access = "sk-ant-oat-CLI-zyxwvutsrqponml";
    let l = credentials_layout(access, "refresh-cli", now_plus(24 * 3600));
    let mut r = l.reader();
    r.usage_url = usage_server(access, USAGE_BODY).await;
    let u = r.read().await;
    assert!(u.unavailable.is_empty() && u.windows.len() == 3, "{u:?}");
}

/// `TestUsageReader_SignedOut`.
#[tokio::test]
async fn usage_reader_signed_out() {
    let l = Layout { home: tmp(), app_data: tmp(), local: tmp() };
    assert_eq!(l.reader().read().await.unavailable, "signed_out");
}

/// `TestUsageReader_Unsupported`: a desktop cache is present but the key
/// cannot be obtained (as off Windows): "unsupported", not "signed_out".
#[tokio::test]
async fn usage_reader_unsupported() {
    let l = desktop_layout("tok", "ref", now_plus(3600));
    let mut r = l.reader();
    r.key_fn = Some(Arc::new(|_| Err(UNSUPPORTED_OS.to_string())));
    assert_eq!(r.read().await.unavailable, "unsupported");
    // The real key lookup says so off Windows.
    if !cfg!(windows) {
        r.key_fn = None;
        assert_eq!(r.read().await.unavailable, "unsupported");
    }
}

/// `TestUsageReader_APIError`.
#[tokio::test]
async fn usage_reader_api_error() {
    let l = credentials_layout("tok", "ref", now_plus(3600));
    let mut r = l.reader();
    r.usage_url = serve(Arc::new(|_: &Req| (403, String::new(), Vec::new()))).await;
    assert_eq!(r.read().await.unavailable, "api_error");
}

/// A token endpoint answering f, and how many it was asked.
async fn token_server(f: impl Fn(&Value, usize) -> (u16, Value) + Send + Sync + 'static) -> (String, Arc<AtomicUsize>) {
    let n = Arc::new(AtomicUsize::new(0));
    let asked = n.clone();
    let url = serve(Arc::new(move |r: &Req| {
        let body: Value = serde_json::from_slice(&r.body).unwrap_or(Value::Null);
        let i = asked.fetch_add(1, Ordering::SeqCst) + 1;
        let (status, v) = f(&body, i);
        (status, "application/json".into(), if v.is_null() { Vec::new() } else { serde_json::to_vec(&v).unwrap() })
    }))
    .await;
    (url, n)
}

fn cache_entries(l: &Layout) -> Vec<CacheEntry> {
    let cfg = read_config(&s(&l.cfg_path())).unwrap();
    let blob = base64::engine::general_purpose::STANDARD.decode(cfg.str("oauth:tokenCacheV2")).unwrap();
    parse_token_cache(&oscrypt::open(&TEST_KEY, &blob).unwrap()).unwrap()
}

/// `TestUsageReader_RenewWritesBackDesktop`.
#[tokio::test]
async fn usage_reader_renew_writes_back_desktop() {
    let (old_access, new_access) = ("sk-ant-oat-OLD-aaaaaaaaaaaaaaaa", "sk-ant-oat-NEW-bbbbbbbbbbbbbbbb");
    // Expired token, so a renew is due.
    let l = desktop_layout(old_access, "refresh-1", now_plus(-60));
    let bad = Arc::new(Mutex::new(String::new()));
    let seen = bad.clone();
    let (token_url, _) = token_server(move |b, _| {
        if b["grant_type"] != "refresh_token" || b["refresh_token"] != "refresh-1" {
            *seen.lock().unwrap() = b.to_string();
        }
        (200, json!({"access_token": new_access, "refresh_token": "refresh-2", "expires_in": 3600}))
    })
    .await;
    let before = std::fs::read(l.cfg_path()).unwrap();
    let mut r = l.reader();
    r.auto_renew = true;
    r.token_url = token_url;
    r.usage_url = usage_server(new_access, USAGE_BODY).await; // the NEW token must be used
    let u = r.read().await;
    assert_eq!(bad.lock().unwrap().as_str(), "", "token request body");
    assert_eq!(u.renew, "renewed");
    assert!(u.unavailable.is_empty() && u.windows.len() == 3, "{u:?}");
    // The cache now holds the new token, other config keys are kept, and
    // the untouched entry is still there.
    let after = std::fs::read(l.cfg_path()).unwrap();
    assert_ne!(before, after, "config.json unchanged after renew");
    let cfg: Value = serde_json::from_slice(&after).unwrap();
    assert_eq!(cfg["someOtherSetting"], "keep-me");
    let (tok, reason) = desktop_token(&l.dirs(), Some(test_key_fn()));
    assert!(reason.is_empty() && tok.access == new_access && tok.refresh == "refresh-2", "{reason}");
    assert_eq!(cache_entries(&l).len(), 2, "the other (profile) entry survived");
}

/// A renewed token said to live longer than a time can hold is used.
#[tokio::test]
async fn usage_reader_renew_absurd_expiry() {
    let new_access = "sk-ant-oat-NEW-dddddddddddddddd";
    let l = desktop_layout("sk-ant-oat-OLD-dddddddddddddddd", "refresh-1", now_plus(-60));
    let answer = json!({"access_token": new_access, "expires_in": i64::MAX});
    let (token_url, _) = token_server(move |_, _| (200, answer.clone())).await;
    let mut r = l.reader();
    (r.auto_renew, r.token_url) = (true, token_url);
    r.usage_url = usage_server(new_access, USAGE_BODY).await;
    assert_eq!(r.read().await.renew, "renewed");
}

/// `TestUsageReader_RenewFailRestoresCache`.
#[tokio::test]
async fn usage_reader_renew_fail_restores_cache() {
    let old_access = "sk-ant-oat-OLD-cccccccccccccccc";
    let l = desktop_layout(old_access, "refresh-1", now_plus(-60));
    let before = std::fs::read(l.cfg_path()).unwrap();
    let (token_url, _) = token_server(|_, _| (400, Value::Null)).await; // refresh refused
    let mut r = l.reader();
    (r.auto_renew, r.token_url) = (true, token_url);
    let u = r.read().await;
    assert_eq!(u.renew, "renew_failed");
    // Token was already expired and renew failed: no reading.
    assert_eq!(u.unavailable, "signed_out");
    // The cache is untouched and still opens with the old token.
    assert_eq!(before, std::fs::read(l.cfg_path()).unwrap(), "config.json changed although renew failed");
    let (tok, reason) = desktop_token(&l.dirs(), Some(test_key_fn()));
    assert!(reason.is_empty() && tok.access == old_access);
}

/// A log that keeps its lines.
fn kept_log() -> (Log, Arc<Mutex<String>>) {
    let buf = Arc::new(Mutex::new(String::new()));
    let b = buf.clone();
    (Arc::new(move |_, msg, attrs| b.lock().unwrap().push_str(&format!("{msg} {attrs:?}\n"))), buf)
}

/// `TestUsage_NoTokenLeak` (the ticket's §验收③): a token's fingerprint
/// appears nowhere in the reading or the logs, only its windows.
#[tokio::test]
async fn usage_no_token_leak() {
    let secret = "sk-ant-oat-SECRET-deadbeefdeadbeef0123";
    let l = desktop_layout(secret, "refresh-SECRET-cafebabecafebabe", now_plus(-60));
    // Renew fails, exercising the renew log path too.
    let (token_url, _) = token_server(|_, _| (502, Value::Null)).await;
    let (log, buf) = kept_log();
    let mut r = l.reader();
    (r.auto_renew, r.token_url, r.log) = (true, token_url, Some(log));
    let u = r.read().await;
    let ub = serde_json::to_string(&u).unwrap();
    for (name, hay) in [("usage", ub), ("log", buf.lock().unwrap().clone())] {
        for fp in [secret, "refresh-SECRET-cafebabecafebabe", "sk-ant-oat-SECRET", "cafebabe"] {
            assert!(!hay.contains(fp), "{name} output carries token fingerprint {fp:?}:\n{hay}");
        }
    }
}

/// `TestWindowsFromResponse_OrderAndNulls`.
#[test]
fn windows_from_response_order_and_nulls() {
    let w = |u: f64| Some(WindowJson { utilization: u, resets_at: None });
    let raw = [
        ("seven_day_zulu", w(1.0)),
        ("seven_day", w(2.0)),
        ("five_hour", w(3.0)),
        ("seven_day_alpha", w(4.0)),
        ("seven_day_nada", None),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    let got: Vec<String> = windows_from_response(&raw).into_iter().map(|w| w.key).collect();
    assert_eq!(got, ["five_hour", "seven_day", "seven_day_alpha", "seven_day_zulu"]);
}

/// `TestOSCryptRoundTrip`.
#[test]
fn oscrypt_round_trip() {
    let plain = br#"{"hello":"world","n":42}"#;
    let blob = oscrypt::seal(&TEST_KEY, plain).unwrap();
    assert_eq!(&blob[..3], b"v10");
    assert_eq!(oscrypt::open(&TEST_KEY, &blob).unwrap(), plain);
    // A wrong key fails to open.
    assert!(oscrypt::open(&[1u8; KEY_LEN], &blob).is_err(), "open with wrong key succeeded");
    // Go's errors.
    assert_eq!(oscrypt::open(&[1u8; 3], &blob).unwrap_err(), "os_crypt key is 3 bytes, want 32");
    assert_eq!(oscrypt::open(&TEST_KEY, b"v10short").unwrap_err(), "os_crypt blob too short");
    let mut other = blob.clone();
    other[..3].copy_from_slice(b"v11");
    assert_eq!(
        oscrypt::open(&TEST_KEY, &other).unwrap_err(),
        r#"os_crypt blob is not "v10" (DPAPI-only or another scheme)"#
    );
}

/// Local State's key: its DPAPI marker stripped, or why not.
#[test]
fn local_state_encrypted_key() {
    let d = tmp();
    let p = s(&d.path().join("Local State"));
    let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
    std::fs::write(&p, json!({"os_crypt": {"encrypted_key": b64(b"DPAPIwrapped")}}).to_string()).unwrap();
    assert_eq!(oscrypt::local_state_encrypted_key(&p).unwrap(), b"wrapped");
    std::fs::write(&p, json!({"os_crypt": {"encrypted_key": b64(b"plain")}}).to_string()).unwrap();
    assert_eq!(oscrypt::local_state_encrypted_key(&p).unwrap_err(), "os_crypt.encrypted_key is not DPAPI-wrapped");
    std::fs::write(&p, "{}").unwrap();
    assert_eq!(oscrypt::local_state_encrypted_key(&p).unwrap_err(), format!("{p} has no os_crypt.encrypted_key"));
}

/// `TestRedactErr`: a transport error is stripped to op + host + cause;
/// the path and any query (a token could hide there) never reach the log.
#[test]
fn redact_err() {
    let got = redact_transport(
        "Get",
        "https://api.anthropic.com/api/oauth/usage?access_token=sk-ant-SECRET",
        "connection reset",
    );
    for bad in ["SECRET", "access_token", "/api/oauth/usage"] {
        assert!(!got.contains(bad), "redact leaked {bad:?}: {got}");
    }
    assert_eq!(got, "Get api.anthropic.com: connection reset");
}

/// `TestScopesFromKey`.
#[test]
fn scopes_from_key_reads_msal_keys() {
    let (client, scopes) =
        scopes_from_key("acct:home-1:client-xyz:https://api.anthropic.com:user:inference user:profile");
    assert_eq!(client, "client-xyz");
    assert_eq!(scopes, ["user:inference", "user:profile"]);
}

/// `TestPickInferenceEntry`.
#[test]
fn pick_inference_entry_picks() {
    let e = |id: &str, scopes: &[&str]| CacheEntry {
        id: id.into(),
        scopes: scopes.iter().map(|s| s.to_string()).collect(),
        ..Default::default()
    };
    assert_eq!(
        pick_inference_entry(&[e("a", &["user:profile"]), e("b", &["user:inference", "user:profile"])]),
        Some(1)
    );
    // None scoped: the first is used.
    assert_eq!(pick_inference_entry(&[e("x", &[]), e("y", &[])]), Some(0));
    assert_eq!(pick_inference_entry(&[]), None);
}

/// `TestP04RenewKeepsRotatedTokenWhenWriteBackFails`: a renewed token
/// whose write-back fails is used, and kept for the next readings, its
/// write-back tried again: the token endpoint had rotated the refresh
/// token, so dropping the new pair left only a spent one, signed out
/// (工单 #239 P-04).
#[tokio::test]
async fn p04_renew_keeps_rotated_token_when_write_back_fails() {
    let (old_access, new_access) = ("sk-ant-oat-OLD-dddddddddddddddd", "sk-ant-oat-NEW-eeeeeeeeeeeeeeee");
    let l = desktop_layout(old_access, "refresh-1", now_plus(-60));
    let (token_url, refreshes) = token_server(move |b, i| {
        if b["refresh_token"] != "refresh-1" || i > 1 {
            return (400, Value::Null); // rotated: refresh-1 is spent
        }
        (200, json!({"access_token": new_access, "refresh_token": "refresh-2", "expires_in": 3600}))
    })
    .await;
    // The key opens the cache to read it, then fails the write-back once.
    let calls = Arc::new(AtomicUsize::new(0));
    let mut r = l.reader();
    r.key_fn = Some(Arc::new(move |_| {
        if calls.fetch_add(1, Ordering::SeqCst) + 1 == 2 {
            return Err("key store unavailable".into());
        }
        Ok(TEST_KEY.to_vec())
    }));
    (r.auto_renew, r.token_url) = (true, token_url);
    r.usage_url = usage_server(new_access, USAGE_BODY).await;
    let u = r.read().await;
    assert!(u.unavailable.is_empty() && u.windows.len() == 3 && u.renew == "renewed", "{u:?}");
    let (tok, _) = desktop_token(&l.dirs(), Some(test_key_fn()));
    assert_eq!(tok.access, old_access, "the cache took the token although its write-back failed");
    let u = r.read().await;
    assert!(u.unavailable.is_empty() && u.windows.len() == 3, "next read: {u:?}");
    let (tok, _) = desktop_token(&l.dirs(), Some(test_key_fn()));
    assert!(tok.access == new_access && tok.refresh == "refresh-2", "the cache after the write-back tried again");
    assert_eq!(refreshes.load(Ordering::SeqCst), 1, "refreshed more than once");
}

/// `TestP04CredentialsWriteBackKeepsChangesMeanwhile`: the credentials
/// write-back starts from the file as it is then, not as it was read: what
/// the CLI changed meanwhile is kept, and tokens it renewed meanwhile are
/// not overwritten (工单 #239 P-04).
#[test]
fn p04_credentials_write_back_keeps_changes_meanwhile() {
    let l = credentials_layout("access-1", "refresh-1", now_plus(60));
    let home = s(l.home.path());
    let path = credentials_path(&home);
    let read = || serde_json::from_slice::<Value>(&std::fs::read(&path).unwrap()).unwrap();
    let edit = |f: &dyn Fn(&mut Value)| {
        let mut m = read();
        f(&mut m);
        std::fs::write(&path, serde_json::to_vec(&m).unwrap()).unwrap();
    };
    let tok = credentials_token(&home).unwrap().expect("a token");
    edit(&|m| m["cliSetting"] = json!("set meanwhile"));
    tok.src.as_ref().unwrap().write("access-2", "refresh-2", Some(now_plus(3600))).unwrap();
    let m = read();
    assert!(m["cliSetting"] == "set meanwhile" && m["claudeAiOauth"]["refreshToken"] == "refresh-2", "{m}");
    assert_eq!(m["keepThis"], 7);

    let tok = credentials_token(&home).unwrap().expect("a token");
    edit(&|m| {
        m["claudeAiOauth"]["accessToken"] = json!("cli-access");
        m["claudeAiOauth"]["refreshToken"] = json!("cli-refresh");
    });
    let e = tok.src.as_ref().unwrap().write("access-3", "refresh-3", Some(now_plus(3600))).unwrap_err();
    assert_eq!(e, "the credentials were renewed or signed in again meanwhile; kept as they are");
    let o = &read()["claudeAiOauth"];
    assert!(o["accessToken"] == "cli-access" && o["refreshToken"] == "cli-refresh", "the CLI's tokens: {o}");
}

/// `TestUsageReader_DetailSaysWhy` (work order #35): an unreadable usage
/// says what lay behind it, the HTTP status and a summary of the answer,
/// in the reading and in the log, never just "api_error", and never the
/// token.
#[tokio::test]
async fn usage_reader_detail_says_why() {
    let access = "sk-ant-oat-DETAIL-0123456789abcdef";
    let echoed = format!(r#"{{"type":"error","error":{{"type":"x","message":"bad token {access}"}}}}"#);
    // name, body, Content-Type, unavailable, status, what the detail says.
    type Case<'a> = (&'a str, String, &'a str, &'a str, u16, Vec<&'a str>);
    let cases: Vec<Case<'_>> = vec![
        (
            "anthropic error JSON",
            r#"{"type":"error","error":{"type":"authentication_error","message":"OAuth token has expired."}}"#.into(),
            "application/json",
            "api_error",
            401,
            vec!["HTTP 401", "authentication_error: OAuth token has expired."],
        ),
        (
            "HTML from a proxy",
            "<html>\n<body>Bad   gateway</body></html>".into(),
            "text/html",
            "api_error",
            502,
            vec!["HTTP 502", "<html> <body>Bad gateway</body></html>"],
        ),
        ("empty body", String::new(), "", "api_error", 429, vec!["HTTP 429", "(empty body)"]),
        (
            "200 but not an object",
            "<!doctype html>login".into(),
            "text/html",
            "parse_error",
            200,
            vec!["HTTP 200 (text/html)", "not a JSON object", "<!doctype html>login"],
        ),
        ("echoed token is masked", echoed, "application/json", "api_error", 403, vec!["HTTP 403", "[redacted]"]),
    ];
    for (name, body, ctype, unavailable, status, want) in cases {
        let l = credentials_layout(access, "refresh-x", now_plus(3600));
        let (ctype, body2) = (ctype.to_string(), body.clone());
        let (log, buf) = kept_log();
        let mut r = l.reader();
        r.usage_url = serve(Arc::new(move |_: &Req| (status, ctype.clone(), body2.clone().into_bytes()))).await;
        r.log = Some(log);
        let u = r.read().await;
        assert_eq!(u.unavailable, unavailable, "{name}");
        let logged = buf.lock().unwrap().clone();
        for w in want {
            assert!(u.detail.contains(w), "{name}: detail {:?} lacks {w:?}", u.detail);
            let first = w.split_whitespace().next().unwrap();
            assert!(logged.contains(first), "{name}: log {logged:?} lacks {w:?}");
        }
        assert!(!u.detail.contains(access) && !logged.contains(access), "{name}: the token leaked");
    }
}

/// `TestUsageReader_DetailTransport`: a transport failure names the host
/// and the cause, not the path.
#[tokio::test]
async fn usage_reader_detail_transport() {
    let l = credentials_layout("sk-ant-oat-T", "r", now_plus(3600));
    let addr = {
        let ln = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        ln.local_addr().unwrap()
    }; // nothing listens now
    let mut r = l.reader();
    r.usage_url = format!("http://{addr}/api/oauth/usage");
    let u = r.read().await;
    assert!(u.unavailable == "api_error" && !u.detail.is_empty() && !u.detail.contains("/api/oauth"), "{u:?}");
    assert!(u.detail.starts_with(&format!("Get {addr}: ")), "{u:?}");
}

/// `TestClip`: a long body is cut, and a long unbroken run (what a token
/// looks like) is masked even without a known prefix.
#[test]
fn clip_cuts_and_masks() {
    let long = "word ".repeat(100);
    let got = clip(long.as_bytes());
    assert!(got.chars().count() <= SUMMARY_MAX + 1 && got.ends_with('…'), "{got}");
    let secret = "A1b2".repeat(12);
    assert!(!clip(format!("x {secret} y").as_bytes()).contains(&secret));
    // Bytes that are no UTF-8, one "?" a run; control characters dropped.
    assert_eq!(clip(b"a\xff\xfeb\x01c"), "a?bc");
}

/// The endpoint's answer once it grew keys that are no windows
/// (synthetic: the shape seen on a real account in 2026-11, figures made
/// up). Decoding every key as a window failed the whole reading.
const USAGE_BODY_GROWN: &str = r#"{
  "five_hour":  {"utilization": 16.0, "resets_at": "2026-11-21T11:39:59.735515+00:00"},
  "seven_day":  {"utilization": 75.0, "resets_at": "2026-11-26T06:59:59.735549+00:00"},
  "seven_day_opus": null,
  "seven_day_oauth_apps": {"utilization": 0.0, "resets_at": null},
  "limits": [{"kind": "five_hour", "value": 1}],
  "weekly_scoped_shares": [],
  "member_dashboard_available": false,
  "extra_usage": {"is_enabled": false, "monthly_limit": null},
  "future_window": {"utilization": 3.5, "resets_at": "not a time"}
}"#;

/// `TestUsageReader_LenientToNewKeys`.
#[tokio::test]
async fn usage_reader_lenient_to_new_keys() {
    let access = "sk-ant-oat-CLI-lenient0123456";
    let l = credentials_layout(access, "refresh-cli", now_plus(24 * 3600));
    let mut r = l.reader();
    r.usage_url = usage_server(access, USAGE_BODY_GROWN).await;
    let u = r.read().await;
    assert_eq!(u.unavailable, "");
    // The windows, five_hour and seven_day first; the arrays, the bool, the
    // object with no utilization and the null are no windows.
    assert_eq!(keys(&u), ["five_hour", "seven_day", "future_window", "seven_day_oauth_apps"]);
    assert_eq!((u.windows[0].utilization, u.windows[1].utilization), (16.0, 75.0));
    let at = jiff::Timestamp::try_from(u.windows[0].resets_at.expect("five_hour resets")).unwrap();
    assert_eq!(at.to_zoned(jiff::tz::TimeZone::UTC).hour(), 11);
    // A reset time that is null or no time: the window stays, its time
    // unknown.
    for w in &u.windows[2..] {
        assert_eq!(w.resets_at, None, "{}", w.key);
    }
}

/// `TestUsageReader_ParseError`: an answer that is no JSON object is told
/// apart from the endpoint failing: parse_error, not api_error.
#[tokio::test]
async fn usage_reader_parse_error() {
    for body in ["not json", "[]", "null", r#""five_hour""#] {
        let access = "sk-ant-oat-CLI-parse01234567";
        let l = credentials_layout(access, "refresh-cli", now_plus(24 * 3600));
        let mut r = l.reader();
        r.usage_url = usage_server(access, body).await;
        assert_eq!(r.read().await.unavailable, "parse_error", "body {body}");
    }
    // An object with no window at all is still an answer, read as none.
    assert_eq!(windows_from_body(br#"{"limits": [], "member_dashboard_available": true}"#), Ok(Vec::new()));
}

/// `TestAuditParseEpochMillisRFC3339AndArchiveRefGuard` (bug 2.22): an
/// RFC 3339 string is not read as the integer 2026; a quoted number of
/// seconds is seconds; and a ref with glob or traversal characters
/// archives nothing.
#[test]
fn audit_parse_epoch_millis_and_archive_ref_guard() {
    let v = json!("2026-12-01T12:34:56Z");
    let want: i64 = "2026-12-01T12:34:56Z".parse::<jiff::Timestamp>().unwrap().as_millisecond();
    assert_eq!(parse_epoch_millis(&[Some(&v)]), want);
    assert_eq!(parse_epoch_millis(&[Some(&json!("1700000000"))]), 1_700_000_000_000);
    assert_eq!(parse_epoch_millis(&[None, Some(&json!(1_700_000_000))]), 1_700_000_000_000);
    assert_eq!(parse_epoch_millis(&[Some(&json!(1.5e12))]), 0, "Go's int64 takes no float");

    let home = tmp();
    let dir = home.path().join("Library/Application Support/Claude/claude-code-sessions/a/b");
    std::fs::create_dir_all(&dir).unwrap();
    let rec = dir.join("local_real.json");
    std::fs::write(&rec, r#"{"isArchived":false}"#).unwrap();
    let p = Provider { user_dirs: Some(UserDirs { home: s(home.path()), ..Default::default() }), ..Default::default() };
    for bad in ["*", "?", "[a-z]", "../real", "a/b", ""] {
        archive::archive(&p.dirs(), bad, true).unwrap();
    }
    assert_eq!(std::fs::read_to_string(&rec).unwrap(), r#"{"isArchived":false}"#);
}

/// `TestCacheUsage` (工单 #104): what Claude Code here last read of the
/// plan usage and keeps in its config: the windows as the usage endpoint
/// named them, when Claude Code read them; nothing when there is no such
/// cache, it is another account's, or the file is no JSON;
/// $CLAUDE_CONFIG_DIR first, an older version's config last.
#[test]
fn cache_usage() {
    let fixture = std::fs::read_to_string(testdata("claudecache/claude.json")).unwrap();
    let write = |p: PathBuf, body: &str| {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body).unwrap();
    };
    let reader = |home: &Path, dir: PathBuf| CacheUsage { home: s(home), config_dir: s(&dir), ..Default::default() };

    let home = tmp();
    write(home.path().join(".claude.json"), &fixture);
    let u = reader(home.path(), home.path().join("none")).read();
    assert!(
        u.unavailable.is_empty() && u.fetched_at == Some(UNIX_EPOCH + Duration::from_millis(1_763_640_000_000)),
        "{u:?}"
    );
    assert_eq!(keys(&u), ["five_hour", "seven_day"]);
    assert_eq!((u.windows[0].utilization, u.windows[1].utilization), (31.0, 64.0));
    assert!(u.windows[0].resets_at.is_some());

    // $CLAUDE_CONFIG_DIR is where Claude Code looks first.
    let dir = tmp();
    write(dir.path().join(".claude.json"), r#"{"numStartups": 1}"#);
    let u = reader(home.path(), dir.path().to_path_buf()).read();
    assert!(u.unavailable == CACHE_NONE && u.detail.contains("keeps no plan usage"), "{u:?}");

    // An older version's config.
    let old = tmp();
    write(old.path().join(".claude/.config.json"), &fixture);
    let u = reader(old.path(), old.path().join("none")).read();
    assert!(u.unavailable.is_empty() && u.windows.len() == 2, "{u:?}");

    let other = tmp();
    write(
        other.path().join(".claude.json"),
        &fixture.replacen(
            r#""accountUuid": "00000000-0000-4000-8000-0000000000aa", "organizationUuid""#,
            r#""accountUuid": "00000000-0000-4000-8000-0000000000cc", "organizationUuid""#,
            1,
        ),
    );
    let u = reader(other.path(), other.path().join("none")).read();
    assert!(u.unavailable == CACHE_OTHER_ACCOUNT && u.windows.is_empty(), "{u:?}");

    let bad = tmp();
    write(bad.path().join(".claude.json"), r#"{"cachedUsageUtilization": "#);
    assert_eq!(reader(bad.path(), bad.path().join("none")).read().unavailable, CACHE_UNREADABLE);

    // A config that can't be read: said so, by the file's name, not its
    // path. Not as root, who reads it anyway.
    #[cfg(unix)]
    if unsafe { libc::getuid() } != 0 {
        use std::os::unix::fs::PermissionsExt;
        let locked = tmp();
        let f = locked.path().join(".claude.json");
        write(f.clone(), &fixture);
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o0)).unwrap();
        let u = reader(locked.path(), locked.path().join("none")).read();
        assert!(u.unavailable == CACHE_UNREADABLE && !u.detail.contains(&s(locked.path())), "{u:?}");
    }

    let empty = tmp();
    let u = reader(empty.path(), empty.path().join("none")).read();
    assert!(u.unavailable == CACHE_NONE && !u.detail.is_empty(), "{u:?}");

    // An account Aide added: its folder alone.
    let acct = tmp();
    write(acct.path().join(".claude.json"), &fixture);
    let u = CacheUsage { account: s(acct.path()), home: s(empty.path()), ..Default::default() }.read();
    assert_eq!(u.windows.len(), 2, "{u:?}");
}

fn fixture_run(name: &str) -> RunFn {
    let b = std::fs::read(testdata(&format!("cliusage/{name}"))).unwrap();
    Arc::new(move |_, _| {
        let b = b.clone();
        Box::pin(async move { Ok(b) })
    })
}

/// `TestCLIUsage` (工单 #86): the plan's rows from /usage's structured
/// twin, named as the usage endpoint names its windows, a row of a kind
/// unknown here left out, unknown fields no harm; its text read when a
/// version writes no twin; told apart from a version that took /usage as
/// a prompt, from an answer without a plan, and from not running.
#[tokio::test]
async fn cli_usage() {
    let at = "2026-11-20T12:00:00Z".parse::<jiff::Timestamp>().map(SystemTime::from).unwrap();
    let read = |run: RunFn| async move {
        CliUsage { run: Some(run), now: Some(Arc::new(move || at)) }.read("claude", &[]).await
    };

    let u = read(fixture_run("structured.jsonl")).await;
    assert!(u.unavailable.is_empty() && u.fetched_at == Some(at), "{u:?}");
    assert_eq!(keys(&u), ["five_hour", "seven_day", "seven_day_sonnet"]);
    for (w, want) in u.windows.iter().zip([20.4, 59.0, 3.0]) {
        assert!(w.utilization == want && w.resets_at.is_some(), "{w:?}");
    }
    let five = "2026-11-20T20:39:59.735515Z".parse::<jiff::Timestamp>().map(SystemTime::from).unwrap();
    assert_eq!(u.windows[0].resets_at, Some(five));

    let u = read(fixture_run("text.jsonl")).await;
    assert!(u.unavailable.is_empty(), "{u:?}");
    assert_eq!(keys(&u)[0], "five_hour");
    assert_eq!(u.windows.len(), 3);
    assert_eq!((u.windows[0].utilization, u.windows[1].utilization), (7.0, 41.0));
    assert_eq!(u.windows[2].key, "seven_day_opus");

    // Only this call's own totals (工单 #104): no reading.
    let u = read(fixture_run("noplan.jsonl")).await;
    assert!(u.unavailable == CLI_SESSION_ONLY && u.windows.is_empty() && u.detail.contains("own totals"), "{u:?}");
    // A plan's report whose rows Claude Code could not read.
    let u = read(fixture_run("planfailed.jsonl")).await;
    assert!(u.unavailable == CLI_NO_READING && u.windows.is_empty(), "{u:?}");
    // A model's answer that happens to look like a usage row is not one.
    let u = read(fixture_run("prompt.jsonl")).await;
    assert!(u.unavailable == CLI_UNSUPPORTED && u.windows.is_empty(), "{u:?}");
    let u = read(Arc::new(|_, _| Box::pin(async { Err("exit status 1".to_string()) }))).await;
    assert!(u.unavailable == CLI_FAILED && u.detail.contains("exit status 1"), "{u:?}");
}

#[cfg(unix)]
fn write_exe(p: &Path, body: &str) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    crate::conformance::write_program(p, body);
}

/// `TestCLIUsageCommand`: end to end with a stand-in Claude Code: the real
/// command is run, with the arguments that ask /usage without a terminal
/// and keep no session.
#[cfg(unix)]
#[tokio::test]
async fn cli_usage_command() {
    let dir = tmp();
    let bin = dir.path().join("claude");
    let fixture = s(&testdata("cliusage/structured.jsonl"));
    write_exe(
        &bin,
        &format!(
            "#!/bin/sh\n[ \"$*\" = \"{}\" ] || {{ echo \"unexpected: $*\" >&2; exit 2; }}\ncat '{fixture}'\n",
            CLI_USAGE_ARGS.join(" ")
        ),
    );
    let u = CliUsage::default().read(&s(&bin), &[]).await;
    assert!(u.unavailable.is_empty() && u.windows.len() == 3, "{u:?}");
}

/// `TestGetUsage` (工单 #143): asked get_usage at its check (Claude Code
/// 2.1.330, recorded), Claude Code says the plan and its usage rows as
/// /usage's twin has them, so the windows read as 工单 #86's other sources
/// read them. An API key's answer has no window; an error answer is no
/// reading either; another line is no answer.
#[test]
fn get_usage() {
    let b = std::fs::read(testdata("claude-2.1.330-get-usage.json")).unwrap();
    let u = usage_from(&b).expect("an answer");
    let at = |s: &str| s.parse::<jiff::Timestamp>().ok().map(SystemTime::from);
    let w = |k: &str, u: f64, t: &str| UsageWindow {
        key: k.into(),
        utilization: u,
        resets_at: at(t),
        ..Default::default()
    };
    assert_eq!(u.plan, "max");
    assert_eq!(u.unavailable, "");
    assert_eq!(
        u.windows,
        [
            w("five_hour", 39.0, "2026-11-24T20:40:00.035468+00:00"),
            w("seven_day", 64.0, "2026-11-29T08:00:00.035487+00:00"),
            w("seven_day_fable", 75.0, "2026-11-29T08:00:00.035630+00:00"),
        ]
    );
    // Without the rows (an older answer): the endpoint's windows.
    let u = usage_from(br#"{"type":"control_response","response":{"subtype":"success","request_id":"aide-usage","response":{"subscription_type":"pro","rate_limits_available":true,"rate_limits":{"five_hour":{"utilization":12,"resets_at":"2026-11-24T20:40:00Z"},"seven_day":null,"extra_usage":{"utilization":null}}}}}"#).unwrap();
    assert!(
        u.plan == "pro" && u.windows.len() == 1 && u.windows[0].key == "five_hour" && u.windows[0].utilization == 12.0,
        "{u:?}"
    );
    let u = usage_from(br#"{"type":"control_response","response":{"subtype":"success","request_id":"aide-usage","response":{"subscription_type":null,"rate_limits_available":false,"rate_limits":null}}}"#).unwrap();
    assert!(u.unavailable == USAGE_NONE && u.windows.is_empty(), "an API key: {u:?}");
    let u = usage_from(br#"{"type":"control_response","response":{"subtype":"error","request_id":"aide-usage","error":"unknown subtype"}}"#).unwrap();
    assert!(u.unavailable == USAGE_FAILED && u.detail == "claude get_usage: refused unknown subtype", "{u:?}");
    assert!(
        usage_from(br#"{"type":"control_response","response":{"subtype":"success","request_id":"aide-models"}}"#)
            .is_none(),
        "the models' answer taken for get_usage's"
    );
}

/// `TestListModels` (工单 #99): Claude Code lists its models when asked as
/// its SDK asks (Claude Code 2.1.330's answer, signed out): each alias
/// with the specific model it runs here and its reasoning efforts;
/// "default", what it runs unless told, is no model to pick but the
/// specific one it runs.
#[test]
fn list_models_parses() {
    let mut b = br#"{"type":"system","subtype":"ui_invalidate"}"#.to_vec();
    b.push(b'\n');
    b.extend(std::fs::read(testdata("claude-2.1.330-initialize.jsonl")).unwrap());
    let (models, own) = parse_models(&b);
    let all: Vec<String> = ["low", "medium", "high", "xhigh", "max"].iter().map(|s| s.to_string()).collect();
    let m = |id: &str, name: &str, resolved: &str| crate::Model {
        id: id.into(),
        name: name.into(),
        resolved: resolved.into(),
        efforts: Some(all.clone()),
        ..Default::default()
    };
    assert_eq!(
        models,
        [
            m("sonnet", "Sonnet", "claude-sonnet-5-5"),
            m("fable", "Fable", "claude-fable-5-2"),
            m("opus", "Opus", "claude-opus-5-5"),
            m("haiku", "Haiku", "claude-haiku-5-5"),
        ]
    );
    assert_eq!(own, "claude-sonnet-5-5");
    assert_eq!(parse_models(b"2.1.4 (Claude Code)\n"), (Vec::new(), String::new()), "an older one");
}

async fn discover(bin: &Path, check: Check) -> crate::Info {
    let p = Provider {
        binary: s(bin),
        user_dirs: Some(UserDirs { home: s(tmp().path()), ..Default::default() }),
        ..Default::default()
    };
    crate::Provider::discover(&p, check).await
}

/// `TestDiscoverListsModels`: the check asks Claude Code itself, once,
/// with nothing saved and no MCP server or hook of the owner's run; one
/// that does not answer has the aliases it takes, their specific models
/// unknown.
#[cfg(unix)]
#[tokio::test]
async fn discover_lists_models() {
    let dir = tmp();
    let args = dir.path().join("args");
    let bin = dir.path().join("claude");
    let answer = s(&testdata("claude-2.1.330-initialize.jsonl"));
    write_exe(
        &bin,
        &format!(
            r#"#!/bin/sh
case "$1" in --version) echo "2.1.330 (Claude Code)"; exit;; auth) echo '{{"loggedIn":true}}'; exit;; esac
echo "$@" > {args}
pwd >> {args}
read req
case "$req" in *'"subtype":"initialize"'*) cat {answer};; esac
"#,
            args = s(&args)
        ),
    );
    // Passive (工单 #112): Claude Code is not started for its models, and
    // says so.
    let info = discover(&bin, Check::default()).await;
    assert!(info.models_skipped && info.models == models(), "passive: {info:?}");
    assert!(!args.exists(), "passive check started Claude Code for its models");
    let info = discover(&bin, Check::default().on_purpose()).await;
    assert_eq!(info.models.len(), 4, "{info:?}");
    assert!(info.models[2].id == "opus" && info.models[2].resolved == "claude-opus-5-5");
    assert_eq!(info.own.model, "claude-sonnet-5-5");
    assert!(info.plan_usage.is_none());
    let got = std::fs::read_to_string(&args).unwrap();
    for want in
        ["--no-session-persistence", "--strict-mcp-config", r#"{"disableAllHooks":true}"#, "aide-claude-models-"]
    {
        assert!(got.contains(want), "ran with {got}, want {want}");
    }

    write_exe(&bin, "#!/bin/sh\necho '2.1.4 (Claude Code)'\n");
    let info = discover(&bin, Check::default().on_purpose()).await;
    assert!(info.models == models() && info.own.model.is_empty() && info.models[0].resolved.is_empty(), "{info:?}");
}

/// `TestDiscoverAsksUsage`: a check on purpose that may ask (ask_usage)
/// asks a signed-in Claude Code get_usage on the process that answers its
/// models, after them; a passive check, or one that may not ask, does not.
#[cfg(unix)]
#[tokio::test]
async fn discover_asks_usage() {
    let dir = tmp();
    let asked = dir.path().join("asked");
    let bin = dir.path().join("claude");
    let models_f = s(&testdata("claude-2.1.330-initialize.jsonl"));
    let usage_f = s(&testdata("claude-2.1.330-get-usage.json"));
    write_exe(
        &bin,
        &format!(
            r#"#!/bin/sh
case "$1" in --version) echo "2.1.330 (Claude Code)"; exit;; auth) echo '{{"loggedIn":true}}'; exit;; esac
while read req; do
  case "$req" in
  *'"subtype":"initialize"'*) cat {models_f};;
  *'"subtype":"get_usage"'*) echo get_usage >> {asked}; cat {usage_f}; echo;;
  esac
done
"#,
            asked = s(&asked)
        ),
    );
    let info = discover(&bin, Check::default().on_purpose()).await;
    assert!(info.plan_usage.is_none() && info.models.len() == 4, "not to ask: {info:?}");
    assert!(!asked.exists(), "asked get_usage without ask_usage");
    let info = discover(&bin, Check::default().ask_usage()).await;
    assert!(info.plan_usage.is_none(), "passive: {info:?}");
    let start = SystemTime::now();
    let info = discover(&bin, Check::default().ask_usage().on_purpose()).await;
    assert!(info.models.len() == 4 && info.own.model == "claude-sonnet-5-5", "{info:?}");
    let u = info.plan_usage.expect("usage");
    assert!(u.plan == "max" && u.windows.len() == 3 && u.windows[0].utilization == 39.0, "{u:?}");
    assert!(u.at.is_some_and(|t| t >= start), "{u:?}");
    // One that does not answer get_usage (an older version): its models
    // stand, the usage says it failed.
    write_exe(
        &bin,
        &format!(
            r#"#!/bin/sh
case "$1" in --version) echo "2.1.300 (Claude Code)"; exit;; auth) echo '{{"loggedIn":true}}'; exit;; esac
read req
cat {models_f}
"#
        ),
    );
    let info = discover(&bin, Check::default().ask_usage().on_purpose()).await;
    assert_eq!(info.models.len(), 4, "{info:?}");
    assert_eq!(info.plan_usage.map(|u| u.unavailable), Some(USAGE_FAILED.to_string()));
}

/// `TestGetUsageNotWaitedOn`: one that answers its models but not
/// get_usage, and keeps reading its input, is not waited on past the
/// usage wait: its models stand and the check goes on.
#[cfg(unix)]
#[tokio::test]
async fn get_usage_not_waited_on() {
    let dir = tmp();
    let bin = dir.path().join("claude");
    let models_f = s(&testdata("claude-2.1.330-initialize.jsonl"));
    write_exe(
        &bin,
        &format!(
            r#"#!/bin/sh
while read req; do
  case "$req" in *'"subtype":"initialize"'*) cat {models_f};; esac
done
"#
        ),
    );
    let start = Instant::now();
    let env: Vec<String> = std::env::vars().map(|(k, v)| format!("{k}={v}")).collect();
    let (ms, _, u) = list_models(&env, &s(&bin), true, (MODELS_WAIT, Duration::from_millis(300)), None).await;
    let u = u.expect("usage");
    assert!(ms.len() == 4 && u.unavailable == USAGE_FAILED, "{ms:?} {u:?}");
    assert_eq!(u.detail, "claude get_usage: no answer in 300ms");
    assert!(start.elapsed() < Duration::from_secs(3), "took {:?}", start.elapsed());
}

/// `TestListModelsNeverHangs`: a Claude Code that does not answer (stuck
/// starting, a child holding its output) is stopped with everything it
/// started once the wait is over; the check goes on without its models.
#[cfg(unix)]
#[tokio::test]
async fn list_models_never_hangs() {
    let dir = tmp();
    let pid_file = dir.path().join("child");
    let bin = dir.path().join("claude");
    write_exe(&bin, &format!("#!/bin/sh\nsleep 600 &\necho $! > {}\nwait\n", s(&pid_file)));
    let start = Instant::now();
    let env: Vec<String> = std::env::vars().map(|(k, v)| format!("{k}={v}")).collect();
    let (m, own, u) = list_models(&env, &s(&bin), false, (Duration::from_secs(1), USAGE_WAIT), None).await;
    assert!(m.is_empty() && own.is_empty() && u.is_none(), "{m:?} {own:?}");
    assert!(start.elapsed() < Duration::from_secs(5), "took {:?}", start.elapsed());
    let pid: i32 = std::fs::read_to_string(&pid_file).unwrap_or_default().trim().parse().unwrap_or(0);
    let deadline = Instant::now() + Duration::from_secs(5);
    // SAFETY: kill(2) with signal 0 only asks whether pid is there.
    while pid > 0 && unsafe { libc::kill(pid, 0) } == 0 {
        assert!(Instant::now() < deadline, "its child {pid} outlived it");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// `TestAccountFolderReachesWhatItRuns` (工单 #191): with an account's
/// folder set, Claude Code's check and its sign-in run with
/// CLAUDE_CONFIG_DIR naming it; a sign-in to another account names that
/// one; with none set, what they run is told no folder (or this process's
/// own).
#[cfg(unix)]
#[tokio::test]
async fn account_folder_reaches_what_it_runs() {
    let dir = tmp();
    let seen = dir.path().join("seen");
    let bin = dir.path().join("claude");
    write_exe(
        &bin,
        &format!(
            "#!/bin/sh\necho \"$1 ${{CLAUDE_CONFIG_DIR:-none}}\" >> {}\ncase \"$1\" in --version) echo '2.1.330 (Claude Code)';; auth) echo '{{\"loggedIn\":true}}';; esac\n",
            s(&seen)
        ),
    );
    let p = Provider {
        binary: s(&bin),
        user_dirs: Some(UserDirs { home: s(dir.path()), ..Default::default() }),
        ..Default::default()
    };
    let read = || {
        let b = std::fs::read_to_string(&seen).unwrap_or_default();
        let _ = std::fs::remove_file(&seen);
        b.trim().lines().map(str::to_string).collect::<Vec<_>>()
    };
    let none = std::env::var(HOME_VAR).ok().filter(|v| !v.is_empty()).unwrap_or_else(|| "none".into());
    crate::Provider::discover(&p, Check::default()).await;
    assert_eq!(read(), [format!("--version {none}"), format!("auth {none}")], "no account");
    let account = s(&dir.path().join("accounts/claude/0123456789abcdef"));
    crate::Homed::set_home(&p, &account);
    crate::Provider::discover(&p, Check::default()).await;
    assert_eq!(read(), [format!("--version {account}"), format!("auth {account}")], "an account");
    let env = p.login_command("").unwrap().env;
    assert_eq!(env.last().unwrap(), &format!("{HOME_VAR}={account}"), "its sign-in");
    let other = s(&dir.path().join("accounts/claude/fedcba9876543210"));
    let env = p.login_command(&other).unwrap().env;
    assert_eq!(env.last().unwrap(), &format!("{HOME_VAR}={other}"), "a sign-in to another account");
    assert!(p.signed_in(&other).await, "another account's sign-in");
    assert_eq!(read(), [format!("auth {other}")], "asked with its folder");
}

/// `TestAccountCacheReadsItsFolderAlone` (工单 #191): the usage Claude Code
/// cached is read from an account's folder alone, never from the home's,
/// which is another account's.
#[test]
fn account_cache_reads_its_folder_alone() {
    let home = tmp();
    std::fs::write(
        home.path().join(".claude.json"),
        r#"{"cachedUsageUtilization":{"fetchedAtMs":1763640000000,"utilization":{"five_hour":{"utilization":20}}}}"#,
    )
    .unwrap();
    let none = s(&home.path().join("none"));
    let u = CacheUsage { home: s(home.path()), config_dir: none.clone(), ..Default::default() }.read();
    assert_eq!(u.unavailable, "", "the home's: {u:?}");
    let acct = tmp();
    let u = CacheUsage { home: s(home.path()), config_dir: none, account: s(acct.path()) }.read();
    assert_eq!(u.unavailable, CACHE_NONE, "an account without one read the home's: {u:?}");
}

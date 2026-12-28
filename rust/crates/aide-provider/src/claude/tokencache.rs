//! `tokencache.go`: the account's OAuth access token on the machine, to
//! read Claude plan usage with. It never leaves aided's memory, never goes
//! to a log or over the wire, and is never cached to disk by us; only the
//! usage windows it buys are reported. Two sources, in order:
//!
//!  1. the standard Claude Code credentials file
//!     (~/.claude/.credentials.json), a plain JSON the CLI writes when
//!     signed in there;
//!  2. the signed-in Claude desktop app's token cache (config.json's
//!     oauth:tokenCacheV2), sealed with OSCrypt (Windows only so far).

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine;
use serde_json::{Map, Value};

use super::oscrypt::{self, KeyFn, UNSUPPORTED_OS};

/// `oauthToken`: an access token and what refreshing and writing it back
/// need. The secrets (access, refresh) live only as long as the read.
#[derive(Clone, Default)]
pub(super) struct OauthToken {
    pub access: String,
    pub refresh: String,
    pub expires_at: Option<SystemTime>,
    pub client_id: String,
    /// How to persist a refreshed token, if asked.
    pub src: Option<Arc<dyn Writeback>>,
}

/// `tokenWriteback`: persists a refreshed token to the source it came
/// from, touching only that token and leaving everything else as it was,
/// writing atomically and reading back to confirm.
pub(super) trait Writeback: Send + Sync {
    fn write(&self, access: &str, refresh: &str, expires_at: Option<SystemTime>) -> Result<(), String>;
}

/// `findToken`: the first usable token, or why none: "signed_out" (none
/// found), "no_token" (a cache is there but unreadable), "unsupported" (a
/// desktop cache is there, on an OS that can't open it).
pub(super) fn find_token(
    home: &str,
    app_data: &str,
    local_app_data: &str,
    key_fn: Option<KeyFn>,
) -> (OauthToken, String) {
    if let Ok(Some(t)) = credentials_token(home) {
        return (t, String::new());
    }
    desktop_token(&super::desktop::desktop_user_data(home, app_data, local_app_data), key_fn)
}

// ---- source 1: standard Claude Code credentials -------------------------

/// `credentialsPath`: where the Claude CLI keeps its OAuth tokens on a
/// machine signed in through it.
pub(super) fn credentials_path(home: &str) -> String {
    Path::new(home).join(".claude").join(".credentials.json").to_string_lossy().into_owned()
}

/// A string field as Go's json reads it into a string: missing or null is
/// "", anything but a string fails the whole value.
fn str_field(m: &Map<String, Value>, k: &str) -> Result<String, ()> {
    match m.get(k) {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(s)) => Ok(s.clone()),
        Some(_) => Err(()),
    }
}

/// `credentialsToken`: the token in home's credentials file; None when
/// there is none, an error when the file can't be read or parsed.
pub(super) fn credentials_token(home: &str) -> Result<Option<OauthToken>, String> {
    let path = credentials_path(home);
    let b = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(crate::Error::from(e).wrap(format!("open {path}")).to_string()),
    };
    let bad = |e: String| format!("parsing {path}: {e}");
    let v: Value = serde_json::from_slice(&b).map_err(|e| bad(e.to_string()))?;
    let o = match &v {
        Value::Null => return Ok(None),
        Value::Object(top) => match top.get("claudeAiOauth") {
            None | Some(Value::Null) => return Ok(None),
            Some(Value::Object(o)) => o.clone(),
            Some(_) => return Err(bad("claudeAiOauth is not an object".into())),
        },
        _ => return Err(bad("not an object".into())),
    };
    let field = |k: &str| str_field(&o, k).map_err(|_| bad(format!("{k} is not a string")));
    let access = field("accessToken")?;
    let refresh = field("refreshToken")?;
    let client_id = field("clientId")?;
    let expires = match o.get("expiresAt") {
        None | Some(Value::Null) => 0,
        Some(n) => n.as_i64().ok_or_else(|| bad("expiresAt is not a whole number".into()))?,
    };
    if access.is_empty() {
        return Ok(None);
    }
    Ok(Some(OauthToken {
        access,
        refresh: refresh.clone(),
        expires_at: ms_time(expires),
        client_id,
        src: Some(Arc::new(CredentialsWriteback { path, refresh })),
    }))
}

/// `credentialsWriteback`: rewrites claudeAiOauth's tokens in place,
/// keeping every other key of the JSON. refresh is the refresh token it
/// was read with.
struct CredentialsWriteback {
    path: String,
    refresh: String,
}

impl Writeback for CredentialsWriteback {
    fn write(&self, access: &str, refresh: &str, expires_at: Option<SystemTime>) -> Result<(), String> {
        // The file as it is now, not as it was read: the CLI may have
        // changed it meanwhile, and tokens it renewed meanwhile are its own
        // to keep (工单 #239 P-04).
        let raw = std::fs::read(&self.path).map_err(|e| crate::Error::from(e).to_string())?;
        let mut top = match serde_json::from_slice::<Value>(&raw).map_err(|e| e.to_string())? {
            Value::Object(m) => m,
            _ => return Err("the credentials are not a JSON object".into()),
        };
        let mut oauth = match top.get("claudeAiOauth") {
            Some(Value::Object(m)) => m.clone(),
            _ => return Err("the credentials hold no claudeAiOauth object".into()),
        };
        let now = oauth.get("refreshToken").and_then(Value::as_str).unwrap_or("");
        if now != self.refresh {
            return Err("the credentials were renewed or signed in again meanwhile; kept as they are".into());
        }
        oauth.insert("accessToken".into(), Value::from(access));
        if !refresh.is_empty() {
            oauth.insert("refreshToken".into(), Value::from(refresh));
        }
        oauth.insert("expiresAt".into(), Value::from(unix_milli(expires_at)));
        top.insert("claudeAiOauth".into(), Value::Object(oauth));
        let out = serde_json::to_vec_pretty(&Value::Object(top)).map_err(|e| e.to_string())?;
        atomic_write(&self.path, &out)?;
        // Read back and confirm the new token is there.
        let home = Path::new(&self.path).parent().and_then(Path::parent).map(|p| p.to_string_lossy().into_owned());
        match credentials_token(&home.unwrap_or_default()) {
            Ok(Some(back)) if back.access == access => Ok(()),
            _ => Err("credentials write-back did not verify".into()),
        }
    }
}

// ---- source 2: Claude desktop app token cache ---------------------------

/// `desktopToken`: the token cache of the signed-in desktop app opened, and
/// the entry picked that can call the usage endpoint. The reason is "" on
/// success, else "signed_out" (no cache), "no_token" (cache present but
/// unreadable), or "unsupported" (cache present, this OS can't open it).
/// The OS gate lives in the key function, so an injected key opens a cache
/// on any OS (tests), while the real one reports unsupported off Windows.
pub(super) fn desktop_token(dirs: &[String], key_fn: Option<KeyFn>) -> (OauthToken, String) {
    let key_fn: KeyFn = key_fn.unwrap_or_else(|| Arc::new(oscrypt::default_key));
    let (mut saw_cache, mut unsupported) = (false, false);
    for dir in dirs {
        let cfg_path = Path::new(dir).join("config.json").to_string_lossy().into_owned();
        let Ok(cfg) = read_config(&cfg_path) else { continue };
        let mut enc = cfg.str("oauth:tokenCacheV2");
        if enc.is_empty() {
            enc = cfg.str("oauth:tokenCache");
        }
        if enc.is_empty() {
            continue;
        }
        saw_cache = true;
        let key = match key_fn(dir) {
            Ok(k) => k,
            Err(e) => {
                if e == UNSUPPORTED_OS {
                    unsupported = true;
                }
                continue;
            }
        };
        let Ok(blob) = base64::engine::general_purpose::STANDARD.decode(&enc) else { continue };
        let Ok(plain) = oscrypt::open(&key, &blob) else { continue };
        let Ok(entries) = parse_token_cache(&plain) else { continue };
        let Some(e) = pick_inference_entry(&entries).map(|i| entries[i].clone()) else { continue };
        let src = DesktopWriteback {
            cfg_path,
            cfg_key: cfg.cache_key.clone(),
            key_fn: key_fn.clone(),
            user_dir: dir.clone(),
            entry_id: e.id.clone(),
        };
        return (
            OauthToken {
                access: e.token,
                refresh: e.refresh_token,
                expires_at: ms_time(e.expires_at),
                client_id: e.client_id,
                src: Some(Arc::new(src)),
            },
            String::new(),
        );
    }
    let reason = if !saw_cache {
        "signed_out"
    } else if unsupported {
        "unsupported"
    } else {
        "no_token"
    };
    (OauthToken::default(), reason.into())
}

/// `desktopConfig`: the parsed config.json, remembering which key held the
/// token cache so a write-back replaces the same one.
pub(super) struct DesktopConfig {
    pub m: Map<String, Value>,
    pub cache_key: String,
}

impl DesktopConfig {
    pub fn str(&self, k: &str) -> String {
        self.m.get(k).and_then(Value::as_str).unwrap_or("").to_string()
    }
}

pub(super) fn read_config(path: &str) -> Result<DesktopConfig, String> {
    let b = std::fs::read(path).map_err(|e| e.to_string())?;
    let m = match serde_json::from_slice::<Value>(&b).map_err(|e| e.to_string())? {
        Value::Object(m) => m,
        Value::Null => Map::new(),
        _ => return Err("config.json is not a JSON object".into()),
    };
    let mut key = "oauth:tokenCacheV2";
    if !m.contains_key(key) && m.contains_key("oauth:tokenCache") {
        key = "oauth:tokenCache";
    }
    Ok(DesktopConfig { m, cache_key: key.into() })
}

/// `cacheEntry`: one token-cache record, however the cache names its
/// fields.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct CacheEntry {
    pub id: String,
    pub token: String,
    pub refresh_token: String,
    /// Unix milliseconds.
    pub expires_at: i64,
    pub client_id: String,
    pub scopes: Vec<String>,
}

/// `parseTokenCache`: the decrypted cache read. Its exact shape is the
/// desktop app's private one and may change, so this is lenient: the cache
/// is a JSON object of id→record; a record is an object carrying a token
/// under one of a few field names. Scopes and client id come from the
/// record when it has them, else from the id string (MSAL keys them
/// acct:<account>:<clientId>:https://api.anthropic.com:<scopes>).
pub(super) fn parse_token_cache(plain: &[u8]) -> Result<Vec<CacheEntry>, String> {
    let raw = match serde_json::from_slice::<Value>(plain).map_err(|e| e.to_string())? {
        Value::Object(m) => m,
        Value::Null => Map::new(),
        _ => return Err("the token cache is not a JSON object".into()),
    };
    // A Map is sorted by key: Go's sort.Strings of the ids.
    let mut out = Vec::new();
    for (id, rec) in &raw {
        let Some(e) = cache_entry(id, rec) else { continue };
        out.push(e);
    }
    Ok(out)
}

fn cache_entry(id: &str, rec: &Value) -> Option<CacheEntry> {
    let rec = match rec {
        Value::Object(m) => m,
        _ => return None,
    };
    let s = |k: &str| str_field(rec, k).ok();
    let (token, access, secret) = (s("token")?, s("accessToken")?, s("secret")?);
    let refresh = s("refreshToken")?;
    let (c1, c2) = (s("clientId")?, s("client_id")?);
    let (scope, target) = (s("scope")?, s("target")?);
    let scopes: Vec<String> = match rec.get("scopes") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(a)) => a.iter().map(|v| v.as_str().map(str::to_string)).collect::<Option<_>>()?,
        Some(_) => return None,
    };
    let tok = first_non_empty(&[&token, &access, &secret]);
    if tok.is_empty() {
        return None;
    }
    let mut e = CacheEntry {
        id: id.into(),
        token: tok,
        refresh_token: refresh,
        expires_at: parse_epoch_millis(&[rec.get("expiresAt"), rec.get("expires_on")]),
        client_id: first_non_empty(&[&c1, &c2]),
        scopes: record_scopes(scopes, &scope, &target),
    };
    if e.client_id.is_empty() || e.scopes.is_empty() {
        let (k_client, k_scopes) = scopes_from_key(id);
        if e.client_id.is_empty() {
            e.client_id = k_client;
        }
        if e.scopes.is_empty() {
            e.scopes = k_scopes;
        }
    }
    Some(e)
}

fn first_non_empty(ss: &[&str]) -> String {
    ss.iter().find(|s| !s.is_empty()).map(|s| s.to_string()).unwrap_or_default()
}

/// `pickInferenceEntry`: the entry that can call the usage endpoint: the
/// first with user:inference in its scopes, else, if none lists scopes,
/// the first entry at all; None when there is nothing usable.
pub(super) fn pick_inference_entry(entries: &[CacheEntry]) -> Option<usize> {
    let mut any_scoped = false;
    for (i, e) in entries.iter().enumerate() {
        for s in &e.scopes {
            any_scoped = true;
            if s == "user:inference" {
                return Some(i);
            }
        }
    }
    (!any_scoped && !entries.is_empty()).then_some(0)
}

/// `desktopWriteback`: re-seals the cache with a refreshed token in the
/// chosen entry, keeping every other entry and every other config key,
/// writes config.json atomically, and reads it back to confirm.
struct DesktopWriteback {
    cfg_path: String,
    cfg_key: String,
    key_fn: KeyFn,
    user_dir: String,
    entry_id: String,
}

impl Writeback for DesktopWriteback {
    fn write(&self, access: &str, refresh: &str, expires_at: Option<SystemTime>) -> Result<(), String> {
        let key = (self.key_fn)(&self.user_dir)?;
        let mut cfg = read_config(&self.cfg_path)?;
        let enc = cfg.str(&self.cfg_key);
        let blob = base64::engine::general_purpose::STANDARD.decode(&enc).map_err(|e| e.to_string())?;
        let plain = oscrypt::open(&key, &blob)?;
        let mut cache = match serde_json::from_slice::<Value>(&plain).map_err(|e| e.to_string())? {
            Value::Object(m) => m,
            _ => return Err("the token cache is not a JSON object".into()),
        };
        let Some(rec) = cache.get(&self.entry_id) else {
            return Err(format!("token-cache entry {:?} is gone", self.entry_id));
        };
        let mut m = match rec {
            Value::Object(m) => m.clone(),
            _ => return Err(format!("token-cache entry {:?} is not an object", self.entry_id)),
        };
        let keep = cache.clone(); // to restore on a verify failure
        set_field(&mut m, &["token", "accessToken", "secret"], access);
        if !refresh.is_empty() {
            set_field(&mut m, &["refreshToken"], refresh);
        }
        set_epoch(&mut m, &["expiresAt", "expires_on"], unix_milli(expires_at));
        cache.insert(self.entry_id.clone(), Value::Object(m));
        let new_plain = serde_json::to_vec(&Value::Object(cache)).map_err(|e| e.to_string())?;
        let sealed = oscrypt::seal(&key, &new_plain)?;
        cfg.m.insert(self.cfg_key.clone(), Value::from(base64::engine::general_purpose::STANDARD.encode(sealed)));
        let out = serde_json::to_vec_pretty(&Value::Object(cfg.m.clone())).map_err(|e| e.to_string())?;
        atomic_write(&self.cfg_path, &out)?;
        if let Err(e) = self.verify(&key, access) {
            // Put the old cache back so the desktop app can still read it.
            cfg.m.insert(self.cfg_key.clone(), reseal(&key, keep, &enc));
            if let Ok(restored) = serde_json::to_vec_pretty(&Value::Object(cfg.m)) {
                let _ = atomic_write(&self.cfg_path, &restored);
            }
            return Err(e);
        }
        Ok(())
    }
}

impl DesktopWriteback {
    fn verify(&self, key: &[u8], want: &str) -> Result<(), String> {
        let cfg = read_config(&self.cfg_path)?;
        let blob =
            base64::engine::general_purpose::STANDARD.decode(cfg.str(&self.cfg_key)).map_err(|e| e.to_string())?;
        let plain = oscrypt::open(key, &blob)?;
        let entries = parse_token_cache(&plain)?;
        if entries.iter().any(|e| e.id == self.entry_id && e.token == want) {
            return Ok(());
        }
        Err("token-cache write-back did not verify".into())
    }
}

/// `reseal`: the kept cache encrypted again, or the original base64 when
/// that fails, so a restore never leaves an unreadable cache.
fn reseal(key: &[u8], cache: Map<String, Value>, original: &str) -> Value {
    if let Ok(plain) = serde_json::to_vec(&Value::Object(cache))
        && let Ok(sealed) = oscrypt::seal(key, &plain)
    {
        return Value::from(base64::engine::general_purpose::STANDARD.encode(sealed));
    }
    Value::from(original)
}

// ---- small helpers ------------------------------------------------------

/// `msTime`: Unix milliseconds as a time; 0 none.
pub(super) fn ms_time(ms: i64) -> Option<SystemTime> {
    match ms {
        0 => None,
        ms if ms > 0 => Some(UNIX_EPOCH + Duration::from_millis(ms as u64)),
        ms => UNIX_EPOCH.checked_sub(Duration::from_millis(ms.unsigned_abs())),
    }
}

/// Go's `t.UnixMilli()`; none is Go's zero time.
pub(super) fn unix_milli(t: Option<SystemTime>) -> i64 {
    const GO_ZERO_MS: i64 = -62_135_596_800_000;
    match t {
        None => GO_ZERO_MS,
        Some(t) => match t.duration_since(UNIX_EPOCH) {
            Ok(d) => d.as_millis() as i64,
            Err(e) => -(e.duration().as_millis() as i64),
        },
    }
}

fn record_scopes(scopes: Vec<String>, scope: &str, target: &str) -> Vec<String> {
    if !scopes.is_empty() {
        return scopes;
    }
    first_non_empty(&[scope, target]).split_whitespace().map(str::to_string).collect()
}

/// `scopesFromKey`: the client id and scopes of an MSAL-style cache key:
/// acct:<account>:<clientId>:https://api.anthropic.com:<space scopes>. The
/// resource URL has its own colons, so it is matched as a whole rather
/// than split blindly.
pub(super) fn scopes_from_key(id: &str) -> (String, Vec<String>) {
    let parts: Vec<&str> = id.split(':').collect();
    if parts.len() < 3 {
        return (String::new(), Vec::new());
    }
    let client = parts[2].to_string();
    let mut scopes = Vec::new();
    const SCHEME: &str = "https://";
    if let Some(i) = id.find(SCHEME) {
        let rest = &id[i + SCHEME.len()..]; // <host>:<space-separated scopes>
        if let Some(c) = rest.find(':') {
            scopes = rest[c + 1..].split_whitespace().map(str::to_string).collect();
        }
    }
    (client, scopes)
}

/// `parseEpochMillis`: the first of raws that is a time: a number (ms, or
/// seconds when it is small enough), a quoted number, or RFC 3339.
pub(super) fn parse_epoch_millis(raws: &[Option<&Value>]) -> i64 {
    for raw in raws.iter().flatten() {
        if let Some(n) = raw.as_i64()
            && n != 0
        {
            return normalize_millis(n);
        }
        if let Some(s) = raw.as_str()
            && !s.is_empty()
        {
            if let Ok(v) = s.trim().parse::<i64>() {
                return normalize_millis(v);
            }
            if let Ok(t) = s.parse::<jiff::Timestamp>() {
                return t.as_millisecond();
            }
        }
    }
    0
}

/// `normalizeMillis`: a value small enough to be seconds (10 digits) is
/// seconds, scaled to milliseconds; a 13-digit value is already ms.
fn normalize_millis(v: i64) -> i64 {
    if v > 0 && v < 1_000_000_000_000 { v * 1000 } else { v }
}

fn set_field(m: &mut Map<String, Value>, names: &[&str], value: &str) {
    let name = names.iter().find(|n| m.contains_key(**n)).unwrap_or(&names[0]);
    m.insert(name.to_string(), Value::from(value));
}

/// `setEpoch`: ms written into the first of names there, in the form it
/// had: RFC 3339, a string or a number of seconds or of milliseconds.
fn set_epoch(m: &mut Map<String, Value>, names: &[&str], ms: i64) {
    for n in names {
        let Some(raw) = m.get(*n) else { continue };
        let v = match raw {
            Value::String(s) => {
                if s.parse::<jiff::Timestamp>().is_ok() {
                    let t = jiff::Timestamp::from_millisecond(ms).unwrap_or(jiff::Timestamp::UNIX_EPOCH);
                    Value::from(t.strftime("%Y-%m-%dT%H:%M:%SZ").to_string())
                } else if s.trim().parse::<i64>().is_ok_and(|v| v > 0 && v < 1_000_000_000_000) {
                    Value::from(format!("{}", ms / 1000))
                } else {
                    Value::from(format!("{ms}"))
                }
            }
            raw if raw.as_i64().is_some_and(|v| v > 0 && v < 1_000_000_000_000) => Value::from(ms / 1000),
            _ => Value::from(ms),
        };
        m.insert(n.to_string(), v);
        return;
    }
    m.insert(names[0].to_string(), Value::from(ms));
}

/// `atomicWrite`: b written to path through a temp file in the same
/// directory and a rename, so a reader never sees a half-written file;
/// only its owner reads it.
pub(super) fn atomic_write(path: &str, b: &[u8]) -> Result<(), String> {
    let dir = Path::new(path).parent().unwrap_or(Path::new("."));
    let mut builder = tempfile::Builder::new();
    builder.prefix(".aide-").suffix(".tmp");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o600));
    }
    let tmp = builder.tempfile_in(dir).map_err(|e| e.to_string())?;
    std::fs::write(tmp.path(), b).map_err(|e| e.to_string())?;
    tmp.persist(path).map_err(|e| e.error.to_string())?;
    Ok(())
}

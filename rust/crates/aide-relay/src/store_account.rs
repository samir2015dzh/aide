//! The account's part of the store (`pkg/relay/account.go`'s store methods,
//! and `SetupCode`, `setupCode`, `SaveSetup` of `store.go`): the setup code,
//! the server's key, the account, logins and the password login from before
//! accounts. The same meta keys and rows as the Go store.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aide_identity::SoftwareKey;
use aide_identity::pb::RootChain;
use aide_proto::aide::relay::v1::{Account, JoinKind, OldPasswordLogin};
use buffa::{EnumValue, Message};
use rusqlite::params;

use crate::store::{Result, Store, StoreError, unix};

/// A device, machine or agent that logged in (`Login`): key_id is a device's
/// device key id, a machine's id or an agent's grant id.
#[derive(Clone, Debug, PartialEq)]
pub struct Login {
    pub key_id: String,
    pub kind: EnumValue<JoinKind>,
    pub label: String,
    pub platform: String,
    pub generation: u64,
    /// Unix seconds.
    pub at: i64,
}

/// `setupCodeExpired`: until is None for a code that never expires.
pub(crate) fn setup_code_expired(until: Option<SystemTime>, now: SystemTime) -> bool {
    until.is_some_and(|u| now >= u)
}

fn from_unix(sec: i64) -> SystemTime {
    if sec >= 0 {
        UNIX_EPOCH + Duration::from_secs(sec as u64)
    } else {
        UNIX_EPOCH - Duration::from_secs(sec.unsigned_abs())
    }
}

/// `parseKey`: a PKCS#8 P-256 private key.
pub(crate) fn parse_key(der: &[u8]) -> std::result::Result<SoftwareKey, String> {
    SoftwareKey::from_pkcs8_der(der).map_err(|e| e.to_string())
}

impl Store {
    /// `SetupCode`: the code to set up a new server with, and when it expires
    /// (None: never), until the server is set up. A new one is made when there
    /// is none or it expired: the expired one is then never taken again. ttl
    /// is how long a new one lasts (zero: forever). A code kept from before
    /// codes expired starts its time now.
    pub fn setup_code_at(&self, now: SystemTime, ttl: Duration) -> Result<(String, Option<SystemTime>)> {
        let (code, until, timed) = self.setup_code_kept()?;
        if !code.is_empty() && timed && !setup_code_expired(until, now) {
            return Ok((code, until));
        }
        let mut next = code.clone();
        if code.is_empty() || timed {
            // none, or expired
            let c = aide_identity::random_code(16);
            next = format!("{}-{}-{}-{}", &c[..4], &c[4..8], &c[8..12], &c[12..16]);
        }
        let until = (!ttl.is_zero()).then(|| from_unix(unix(now + ttl)));
        let sec = until.map(unix).unwrap_or(0);
        // Kept, with its time, only in place of the code read: another process
        // that made one meanwhile (aide-relay serve, aide-relay setup-code) has
        // its own kept, and that one is the answer here too (工单 #239 L-L10).
        {
            let mut db = self.db.lock().unwrap();
            let tx = db.transaction()?;
            let n = if code.is_empty() {
                tx.execute(
                    "INSERT INTO meta(key,value) VALUES('claim_code',?) ON CONFLICT(key) DO NOTHING",
                    [next.as_bytes()],
                )?
            } else {
                tx.execute(
                    "UPDATE meta SET value=? WHERE key='claim_code' AND value=?",
                    params![next.as_bytes(), code.as_bytes()],
                )?
            };
            if n > 0 {
                tx.execute(
                    "INSERT INTO meta(key,value) VALUES('claim_code_until',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                    [sec.to_string().as_bytes()],
                )?;
                tx.commit()?;
                return Ok((next, until));
            }
        }
        let (code, until, _) = self.setup_code_kept()?;
        Ok((code, until))
    }

    /// `setupCode`: the setup code kept ("" for none) and when it expires
    /// (None: never); timed is false for a code kept before codes expired.
    pub(crate) fn setup_code_kept(&self) -> Result<(String, Option<SystemTime>, bool)> {
        let Some(v) = self.get_meta("claim_code")? else { return Ok((String::new(), None, false)) };
        let code = String::from_utf8_lossy(&v).into_owned();
        let Some(u) = self.get_meta("claim_code_until")? else { return Ok((code, None, false)) };
        let sec = std::str::from_utf8(&u).ok().and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
        Ok((code, (sec > 0).then(|| from_unix(sec)), true))
    }

    /// `SaveSetup`: keeps a new owner, its root chain, the server's key and
    /// the account, and forgets the setup code. An empty key or no account
    /// is not written (a test's owner, without an account).
    pub fn save_setup(
        &self,
        owner_id: &str,
        chain: &RootChain,
        server_key: &[u8],
        account: Option<&Account>,
    ) -> Result<()> {
        let mut db = self.db.lock().unwrap();
        let tx = db.transaction()?;
        let ab = account.map(|a| a.encode_to_vec()).unwrap_or_default();
        for (k, v) in [
            ("owner_id", owner_id.as_bytes().to_vec()),
            ("root_chain", chain.encode_to_vec()),
            ("server_key", server_key.to_vec()),
            ("account", ab),
        ] {
            if v.is_empty() {
                continue;
            }
            tx.execute(
                "INSERT INTO meta(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                params![k, v],
            )?;
        }
        tx.execute("DELETE FROM meta WHERE key IN ('claim_code', 'claim_code_until')", [])?;
        tx.commit()?;
        Ok(())
    }

    /// `ServerKey`: the server's own key, None before it has one.
    pub fn server_key(&self) -> Result<Option<SoftwareKey>> {
        match self.get_meta("server_key")? {
            Some(der) => Ok(Some(parse_key(&der).map_err(StoreError)?)),
            None => Ok(None),
        }
    }

    pub(crate) fn set_server_key(&self, k: &SoftwareKey) -> Result<()> {
        self.set_meta("server_key", &k.to_pkcs8_der())
    }

    /// `Account`: the account kept, None before there is one.
    pub fn account(&self) -> Result<Option<Account>> {
        match self.get_meta("account")? {
            Some(v) if !v.is_empty() => Ok(Some(Account::decode_from_slice(&v)?)),
            _ => Ok(None),
        }
    }

    pub fn set_account(&self, a: &Account) -> Result<()> {
        self.set_meta("account", &a.encode_to_vec())
    }

    /// `LoginsOff`: whether logging in is turned off.
    pub fn logins_off(&self) -> Result<bool> {
        Ok(self.get_meta("logins_off")?.is_some_and(|v| v == b"1"))
    }

    pub(crate) fn set_logins_off(&self, off: bool) -> Result<()> {
        if !off {
            let db = self.db.lock().unwrap();
            db.execute("DELETE FROM meta WHERE key='logins_off'", [])?;
            return Ok(());
        }
        self.set_meta("logins_off", b"1")
    }

    pub fn put_login(&self, l: &Login) -> Result<()> {
        let db = self.db.lock().unwrap();
        db.execute(
            "INSERT INTO logins(key_id, kind, label, platform, generation, logged_in_at) VALUES(?,?,?,?,?,?)
ON CONFLICT(key_id) DO UPDATE SET kind=excluded.kind, label=excluded.label, platform=excluded.platform, generation=excluded.generation, logged_in_at=excluded.logged_in_at",
            params![l.key_id, l.kind.to_i32(), l.label, l.platform, l.generation as i64, l.at],
        )?;
        Ok(())
    }

    /// `Logins`, oldest first.
    pub fn logins(&self) -> Result<Vec<Login>> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare(
            "SELECT key_id, kind, label, platform, generation, logged_in_at FROM logins ORDER BY logged_in_at",
        )?;
        let rows = st.query_map([], |r| {
            Ok(Login {
                key_id: r.get(0)?,
                kind: EnumValue::from(r.get::<_, i32>(1)?),
                label: r.get(2)?,
                platform: r.get(3)?,
                generation: r.get::<_, i64>(4)? as u64,
                at: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// `oldPasswordLogin`: a password login from before accounts, None if none.
    pub fn old_password_login(&self) -> Result<Option<OldPasswordLogin>> {
        match self.get_meta("password_login")? {
            Some(v) if !v.is_empty() => Ok(Some(OldPasswordLogin::decode_from_slice(&v)?)),
            _ => Ok(None),
        }
    }

    pub(crate) fn delete_old_password_login(&self) -> Result<()> {
        let db = self.db.lock().unwrap();
        db.execute("DELETE FROM meta WHERE key='password_login'", [])?;
        Ok(())
    }

    /// Whether the store has a setup code at all (tests).
    #[cfg(test)]
    pub(crate) fn has_meta(&self, key: &str) -> bool {
        let db = self.db.lock().unwrap();
        rusqlite::OptionalExtension::optional(db.query_row("SELECT 1 FROM meta WHERE key=?", [key], |_| Ok(())))
            .unwrap()
            .is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(sec: i64) -> SystemTime {
        from_unix(sec)
    }

    // `TestSetupCodeExpires`, the store's part: a code lasts its time, then
    // a new one is made; zero is forever; a code kept from before codes
    // expired is kept, and timed from now.
    #[test]
    fn setup_code_expires() {
        let dir = tempfile::tempdir().unwrap();
        let st = Store::open(&dir.path().join("relay.db")).unwrap();
        let t0 = 1_800_000_000;
        let hour = Duration::from_secs(3600);
        let (code, until) = st.setup_code_at(at(t0), hour).unwrap();
        assert!(!code.is_empty() && until == Some(at(t0 + 3600)), "first: {code} {until:?}");
        assert_eq!(code.len(), 19);
        let (again, u) = st.setup_code_at(at(t0 + 59 * 60), hour).unwrap();
        assert!(again == code && u == until, "within its time: {again} {u:?}");
        let (next, u) = st.setup_code_at(at(t0 + 3600), hour).unwrap();
        assert!(next != code && !next.is_empty() && u == Some(at(t0 + 7200)), "after its time: {next} {u:?}");
        let (never, u) = st.setup_code_at(at(t0 + 7200), Duration::ZERO).unwrap();
        assert!(never != next && u.is_none(), "forever: {never} {u:?}");
        // A forever code stays, whatever the time.
        let (same, u) = st.setup_code_at(at(t0 + 99_999), hour).unwrap();
        assert!(same == never && u.is_none(), "forever, later: {same} {u:?}");

        st.set_meta("claim_code", b"OLDC-ODE0-0000-0000").unwrap();
        st.db.lock().unwrap().execute("DELETE FROM meta WHERE key='claim_code_until'", []).unwrap();
        let (old, u) = st.setup_code_at(at(t0), hour).unwrap();
        assert!(old == "OLDC-ODE0-0000-0000" && u == Some(at(t0 + 3600)), "a code from before: {old} {u:?}");

        // Set up: the code is gone.
        st.save_setup("o_x", &RootChain::default(), b"", None).unwrap();
        assert!(!st.has_meta("claim_code") && !st.has_meta("claim_code_until"));
        assert_eq!(st.owner_id().unwrap(), "o_x");
        assert!(!st.has_meta("server_key") && !st.has_meta("account"));
    }

    #[test]
    fn logins_and_account() {
        let dir = tempfile::tempdir().unwrap();
        let st = Store::open(&dir.path().join("relay.db")).unwrap();
        assert!(st.account().unwrap().is_none() && st.server_key().unwrap().is_none());
        assert!(!st.logins_off().unwrap());
        st.set_logins_off(true).unwrap();
        assert!(st.logins_off().unwrap());
        st.set_logins_off(false).unwrap();
        assert!(!st.logins_off().unwrap() && !st.has_meta("logins_off"));
        let l = Login {
            key_id: "k".into(),
            kind: JoinKind::JOIN_KIND_DEVICE.into(),
            label: "pc".into(),
            platform: "linux".into(),
            generation: 2,
            at: 5,
        };
        st.put_login(&l).unwrap();
        st.put_login(&Login { key_id: "g".into(), at: 3, ..l.clone() }).unwrap();
        st.put_login(&Login { label: "laptop".into(), ..l.clone() }).unwrap();
        let ls = st.logins().unwrap();
        assert_eq!(
            ls.iter().map(|l| (l.key_id.as_str(), l.label.as_str())).collect::<Vec<_>>(),
            [("g", "pc"), ("k", "laptop")]
        );
        let k = SoftwareKey::generate();
        st.set_server_key(&k).unwrap();
        assert_eq!(st.server_key().unwrap().unwrap().to_pkcs8_der(), k.to_pkcs8_der());
    }
}

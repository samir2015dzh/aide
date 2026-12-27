//! The relay's SQLite store (`pkg/relay/store.go`): one owner, the same
//! tables, pragmas and migrations, so that either relay opens the other's
//! data directory. Signed objects are kept as the bytes they came as.

use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aide_identity::pb::{Grant, RevocationList, RootChain, Signed};
use buffa::Message;
use rusqlite::{Connection, OptionalExtension, params};

use crate::migrations::MIGRATIONS;

/// How long an erased owner's order is kept (`relay.EraseRetention`).
pub const ERASE_RETENTION: Duration = Duration::from_secs(10 * 60);

/// Bounds what anyone who knows an erase id can make a relay keep.
pub(crate) const MAX_ERASE_ACKS: i64 = 1000;

#[derive(Debug)]
pub struct StoreError(pub String);

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for StoreError {}

impl From<rusqlite::Error> for StoreError {
    fn from(e: rusqlite::Error) -> Self {
        StoreError(e.to_string())
    }
}

impl From<buffa::DecodeError> for StoreError {
    fn from(e: buffa::DecodeError) -> Self {
        StoreError(format!("proto: {e}"))
    }
}

pub type Result<T> = std::result::Result<T, StoreError>;

pub(crate) fn unix(t: SystemTime) -> i64 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    }
}

pub(crate) fn now() -> i64 {
    unix(SystemTime::now())
}

/// One connection, as the Go store (`SetMaxOpenConns(1)`): its calls run one
/// at a time.
pub struct Store {
    pub(crate) db: Mutex<Connection>,
    #[cfg(test)]
    pub(crate) hooks: Mutex<Hooks>,
}

/// What `Hooks::mid` runs.
#[cfg(test)]
pub(crate) type Mid = Box<dyn FnOnce() + Send>;

/// What a test has a store call do (issue239_test.go's `midCall` and
/// `failingGrants`): the method is named as it is here ("grants",
/// "put_grant", "set_root_chain", "push_targets", "persona", "boundary",
/// "waiting_messages", "waiting_size").
#[cfg(test)]
#[derive(Default)]
pub(crate) struct Hooks {
    /// Run once, in the next call of the method it names: after its read or
    /// write, with the database free again, before the caller has the result
    /// (set_root_chain: before its write).
    pub mid: Option<(&'static str, Mid)>,
    /// The method that fails, each time.
    pub failing: Option<&'static str>,
}

impl Store {
    /// Opens (creating) the store at path and runs the migrations it lacks,
    /// as `sqlitedb.Open`.
    pub fn open(path: &Path) -> Result<Store> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| StoreError(e.to_string()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
            }
        }
        let mut db = Connection::open(path)?;
        db.busy_timeout(Duration::from_millis(5000))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "foreign_keys", 1)?;
        db.pragma_update(None, "synchronous", "NORMAL")?;
        let v: i64 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
        let total = MIGRATIONS.len();
        for (i, m) in MIGRATIONS.iter().enumerate().skip(v.max(0) as usize) {
            let tx = db.transaction()?;
            tx.execute_batch(m).map_err(|e| {
                let first = m.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
                StoreError(format!("migration {} (database at {v} of {total}; {first}): {e}", i + 1))
            })?;
            tx.pragma_update(None, "user_version", (i + 1) as i64)?;
            tx.commit()?;
        }
        Ok(Store {
            db: Mutex::new(db),
            #[cfg(test)]
            hooks: Mutex::new(Hooks::default()),
        })
    }

    /// What a test has method do (`Hooks`); nothing outside tests.
    #[inline]
    pub(crate) fn during(&self, method: &str) -> Result<()> {
        #[cfg(test)]
        {
            let mid = {
                let mut h = self.hooks.lock().unwrap();
                if h.failing == Some(method) {
                    return Err(StoreError("the disk is full".into()));
                }
                if h.mid.as_ref().is_some_and(|(on, _)| *on == method) { h.mid.take() } else { None }
            };
            if let Some((_, f)) = mid {
                f();
            }
        }
        let _ = method;
        Ok(())
    }

    pub(crate) fn get_meta(&self, key: &str) -> Result<Option<Vec<u8>>> {
        let db = self.db.lock().unwrap();
        Ok(db.query_row("SELECT value FROM meta WHERE key=?", [key], |r| r.get(0)).optional()?)
    }

    pub(crate) fn set_meta(&self, key: &str, v: &[u8]) -> Result<()> {
        let db = self.db.lock().unwrap();
        db.execute(
            "INSERT INTO meta(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![key, v],
        )?;
        Ok(())
    }

    /// The relay's random id, made on first use.
    pub fn relay_id(&self) -> Result<String> {
        if let Some(v) = self.get_meta("relay_id")? {
            return Ok(String::from_utf8_lossy(&v).into_owned());
        }
        let id = format!("r_{}", aide_identity::random_code(16).to_ascii_lowercase());
        self.set_meta("relay_id", id.as_bytes())?;
        Ok(id)
    }

    /// The owner set up ("" before).
    pub fn owner_id(&self) -> Result<String> {
        Ok(self.get_meta("owner_id")?.map(|v| String::from_utf8_lossy(&v).into_owned()).unwrap_or_default())
    }

    /// Keeps a new owner and its root chain (the account and the server's key
    /// are set up with them in `SaveSetup`, stage 3).
    pub fn save_owner(&self, owner_id: &str, chain: &RootChain) -> Result<()> {
        let mut db = self.db.lock().unwrap();
        let tx = db.transaction()?;
        for (k, v) in [("owner_id", owner_id.as_bytes().to_vec()), ("root_chain", chain.encode_to_vec())] {
            tx.execute(
                "INSERT INTO meta(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                params![k, v],
            )?;
        }
        tx.execute("DELETE FROM meta WHERE key IN ('claim_code', 'claim_code_until')", [])?;
        tx.commit()?;
        Ok(())
    }

    /// The owner's root chain; None for an owner not set up here.
    pub fn root_chain(&self, owner_id: &str) -> Result<Option<RootChain>> {
        let owner = self.owner_id()?;
        if owner.is_empty() || owner != owner_id {
            return Ok(None);
        }
        match self.get_meta("root_chain")? {
            Some(v) => Ok(Some(RootChain::decode_from_slice(&v)?)),
            None => Ok(None),
        }
    }

    pub fn set_root_chain(&self, c: &RootChain) -> Result<()> {
        self.during("set_root_chain")?;
        self.set_meta("root_chain", &c.encode_to_vec())
    }

    pub fn revocations(&self) -> Result<RevocationList> {
        match self.get_meta("revocations")? {
            Some(v) => Ok(RevocationList::decode_from_slice(&v)?),
            None => Ok(RevocationList::default()),
        }
    }

    pub fn put_machine_cert(&self, machine_id: &str, cert: &Signed) -> Result<()> {
        let db = self.db.lock().unwrap();
        db.execute(
            "INSERT INTO machine_certs(machine_id,cert,updated_at) VALUES(?,?,?)
		ON CONFLICT(machine_id) DO UPDATE SET cert=excluded.cert, updated_at=excluded.updated_at",
            params![machine_id, cert.encode_to_vec(), now()],
        )?;
        Ok(())
    }

    /// The machines' certs, by machine id.
    pub fn machine_certs(&self) -> Result<Vec<(String, Signed)>> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare("SELECT machine_id, cert FROM machine_certs")?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?)))?;
        let mut out = Vec::new();
        for row in rows {
            let (id, b) = row?;
            out.push((id, Signed::decode_from_slice(&b)?));
        }
        Ok(out)
    }

    pub fn machine_cert(&self, machine_id: &str) -> Result<Option<Signed>> {
        let db = self.db.lock().unwrap();
        let b: Option<Vec<u8>> =
            db.query_row("SELECT cert FROM machine_certs WHERE machine_id=?", [machine_id], |r| r.get(0)).optional()?;
        Ok(b.map(|b| Signed::decode_from_slice(&b)).transpose()?)
    }

    /// Keeps g if its version is newer than the one kept.
    pub fn put_grant(&self, g: &Grant, signed: &Signed) -> Result<()> {
        {
            let db = self.db.lock().unwrap();
            db.execute(
                "INSERT INTO grants(grant_id,client_id,version,grant,updated_at) VALUES(?,?,?,?,?)
		ON CONFLICT(grant_id) DO UPDATE SET client_id=excluded.client_id, version=excluded.version, grant=excluded.grant, updated_at=excluded.updated_at
		WHERE excluded.version > grants.version",
                params![g.grant_id, g.client_id, g.version as i64, signed.encode_to_vec(), now()],
            )?;
        }
        self.during("put_grant")
    }

    pub fn grant_for_client(&self, client_id: &str) -> Result<Option<Signed>> {
        let db = self.db.lock().unwrap();
        let b: Option<Vec<u8>> = db
            .query_row(
                "SELECT grant FROM grants WHERE client_id=? ORDER BY version DESC, updated_at DESC LIMIT 1",
                [client_id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(b.map(|b| Signed::decode_from_slice(&b)).transpose()?)
    }

    pub fn log_connection(&self, role: i32, subject_id: &str, remote: &str, event: &str) {
        let db = self.db.lock().unwrap();
        let t = now();
        let _ = db.execute(
            "INSERT INTO connection_log(ts,role,subject_id,remote,event) VALUES(?,?,?,?,?)",
            params![t, role, subject_id, remote, event],
        );
        let _ = db.execute("DELETE FROM connection_log WHERE ts < ?", [t - 30 * 24 * 3600]);
    }

    /// The owner's erase order, its root chain and the key ids that acked it;
    /// None past `ERASE_RETENTION`, or for none.
    pub fn erase_order(&self, owner_id: &str, at: SystemTime) -> Result<Option<(Signed, RootChain, Vec<String>)>> {
        let db = self.db.lock().unwrap();
        let row: Option<(String, Vec<u8>, Vec<u8>, i64)> = db
            .query_row(
                "SELECT erase_id, erase_order, root_chain, erased_at FROM erase_orders WHERE owner_id=?",
                [owner_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((erase_id, ob, cb, erased_at)) = row else { return Ok(None) };
        if unix(at) - erased_at > ERASE_RETENTION.as_secs() as i64 {
            return Ok(None);
        }
        let mut st = db.prepare("SELECT key_id FROM erase_acks WHERE erase_id=? ORDER BY acked_at")?;
        let acks = st.query_map([erase_id], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(Some((Signed::decode_from_slice(&ob)?, RootChain::decode_from_slice(&cb)?, acks)))
    }

    /// Deletes the orders (and their acks) past `ERASE_RETENTION`.
    pub fn purge_erases(&self, at: SystemTime) -> Result<()> {
        let db = self.db.lock().unwrap();
        let before = unix(at) - ERASE_RETENTION.as_secs() as i64;
        db.execute(
            "DELETE FROM erase_acks WHERE erase_id IN (SELECT erase_id FROM erase_orders WHERE erased_at < ?)",
            [before],
        )?;
        db.execute("DELETE FROM erase_orders WHERE erased_at < ?", [before])?;
        Ok(())
    }

    /// The names the machines last reported, by machine id.
    pub fn machine_names(&self) -> Result<Vec<(String, String)>> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare("SELECT machine_id, name FROM machine_certs WHERE name != ''")?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn set_revocations(&self, r: &RevocationList) -> Result<()> {
        self.set_meta("revocations", &r.encode_to_vec())
    }

    /// Keeps the name a machine reported, with its cert (gone with it).
    pub fn put_machine_name(&self, machine_id: &str, name: &str) -> Result<()> {
        let db = self.db.lock().unwrap();
        db.execute("UPDATE machine_certs SET name=? WHERE machine_id=?", params![name, machine_id])?;
        Ok(())
    }

    pub fn delete_machine_cert(&self, machine_id: &str) -> Result<()> {
        let db = self.db.lock().unwrap();
        db.execute("DELETE FROM machine_certs WHERE machine_id=?", [machine_id])?;
        Ok(())
    }

    pub fn delete_grant(&self, grant_id: &str) -> Result<()> {
        let db = self.db.lock().unwrap();
        db.execute("DELETE FROM grants WHERE grant_id=?", [grant_id])?;
        Ok(())
    }

    /// The grants, oldest change first.
    pub fn grants(&self) -> Result<Vec<Signed>> {
        let out = {
            let db = self.db.lock().unwrap();
            let mut st = db.prepare("SELECT grant FROM grants ORDER BY updated_at")?;
            let rows = st.query_map([], |r| r.get::<_, Vec<u8>>(0))?;
            let mut out = Vec::new();
            for b in rows {
                out.push(Signed::decode_from_slice(&b?)?);
            }
            out
        };
        self.during("grants")?;
        Ok(out)
    }

    /// Forgets the record of a login (by its key id, or an agent's grant id).
    pub fn delete_login(&self, key_id: &str) -> Result<()> {
        let db = self.db.lock().unwrap();
        db.execute("DELETE FROM logins WHERE key_id=?", [key_id])?;
        Ok(())
    }

    /// Keeps the erase order and leaves the server as it was before its first
    /// owner: a new setup code is made when one is asked for.
    pub fn erase_owner(
        &self,
        owner_id: &str,
        erase_id: &str,
        order: &Signed,
        chain: &RootChain,
        at: SystemTime,
    ) -> Result<()> {
        let mut db = self.db.lock().unwrap();
        let tx = db.transaction()?;
        tx.execute(
            "INSERT INTO erase_orders(owner_id, erase_id, erase_order, root_chain, erased_at) VALUES(?,?,?,?,?)
ON CONFLICT(owner_id) DO UPDATE SET erase_id=excluded.erase_id, erase_order=excluded.erase_order, root_chain=excluded.root_chain, erased_at=excluded.erased_at",
            params![owner_id, erase_id, order.encode_to_vec(), chain.encode_to_vec(), unix(at)],
        )?;
        for q in [
            "DELETE FROM meta WHERE key IN ('owner_id', 'root_chain', 'device_cert', 'revocations', 'claim_code', 'claim_code_until', 'server_key', 'account', 'password_login', 'logins_off')",
            "DELETE FROM machine_certs",
            "DELETE FROM grants",
            "DELETE FROM logins",
            "DELETE FROM push_targets",
            "DELETE FROM messages",
            "DELETE FROM inbox_registrations",
            "DELETE FROM contact_cards",
            "DELETE FROM connection_log",
            "DELETE FROM personas",
            "DELETE FROM boundary_policy",
        ] {
            tx.execute(q, [])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Records that a key is erasing; unknown erase ids are ignored, and at
    /// most `MAX_ERASE_ACKS` are kept for one.
    pub fn ack_erase(&self, erase_id: &str, key_id: &str, at: SystemTime) -> Result<()> {
        let db = self.db.lock().unwrap();
        db.execute(
            "INSERT INTO erase_acks(erase_id, key_id, acked_at) SELECT ?, ?, ?
WHERE EXISTS (SELECT 1 FROM erase_orders WHERE erase_id=?) AND (SELECT COUNT(*) FROM erase_acks WHERE erase_id=?) < ?
ON CONFLICT(erase_id, key_id) DO NOTHING",
            params![erase_id, key_id, unix(at), erase_id, erase_id, MAX_ERASE_ACKS],
        )?;
        Ok(())
    }
}

//! `store.go`: the profile's `owner.db`, a key-value table and the grants
//! the owner signed, opened through aide-sqlite with the Go code's
//! migrations, so a database either side made is one the other opens.

use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use aide_identity::pb::{Grant, Signed};
use aide_sqlite::rusqlite::{Connection, OptionalExtension, params};
use buffa::Message as _;

use crate::{Result, plain};

/// What Go's `proto.Unmarshal` says of bytes that are not the message.
pub(crate) const PROTO_INVALID: &str = "proto: cannot parse invalid wire-format data";

/// The first migration, as released (`migrations[0]`).
const FIRST: &str = r#"
CREATE TABLE kv (key TEXT PRIMARY KEY, value BLOB NOT NULL);
CREATE TABLE grants (
  grant_id TEXT PRIMARY KEY,
  client_id TEXT NOT NULL,
  version INTEGER NOT NULL,
  signed BLOB NOT NULL,
  revoked INTEGER NOT NULL DEFAULT 0,
  updated_at INTEGER NOT NULL
);
"#;

/// The migrations, in their released order: a database's user_version
/// counts them, so one is only ever appended (工单 #198).
pub(crate) const MIGRATIONS: [&str; 5] = [
    FIRST,
    crate::work::MIGRATIONS,
    crate::herlegacy::MIGRATIONS,
    crate::herlegacy::KEPT_MIGRATIONS,
    crate::herlegacy::DELIVERIES_MIGRATIONS,
];

/// The profile's database. Closed by [`Store::close`] (`db.Close`): what
/// is asked of it after that fails as Go's does.
pub(crate) struct Store {
    db: Mutex<Option<Connection>>,
}

/// A grant the owner signed, with whether it was revoked (`grantRow`).
#[derive(Debug, Clone)]
pub(crate) struct GrantRow {
    pub grant: Grant,
    pub signed: Signed,
    pub revoked: bool,
}

fn sql(e: aide_sqlite::rusqlite::Error) -> crate::Error {
    plain(e)
}

fn now_unix() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

impl Store {
    /// `openStore`.
    pub(crate) fn open(path: &Path) -> Result<Store> {
        let db = aide_sqlite::open(path, &MIGRATIONS).map_err(plain)?;
        Ok(Store { db: Mutex::new(Some(db)) })
    }

    /// Runs f on the database, open.
    pub(crate) fn with<T>(&self, f: impl FnOnce(&mut Connection) -> Result<T>) -> Result<T> {
        let mut g = self.db.lock().unwrap();
        match g.as_mut() {
            Some(db) => f(db),
            None => Err(plain("sql: database is closed")),
        }
    }

    /// `db.Close`.
    pub(crate) fn close(&self) {
        self.db.lock().unwrap().take();
    }

    /// `get`: the value at key, None when there is none. An empty value
    /// is None too, as Go's driver scans a zero-length blob (nil).
    pub(crate) fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
        self.with(|db| {
            db.query_row("SELECT value FROM kv WHERE key=?", [key], |r| r.get::<_, Vec<u8>>(0)).optional().map_err(sql)
        })
        .map(|b| b.filter(|b| !b.is_empty()))
    }

    /// `get`, as Go's callers mostly read it: the value, empty when there
    /// is none or it could not be read.
    pub(crate) fn get_or_empty(&self, key: &str) -> Vec<u8> {
        self.get(key).ok().flatten().unwrap_or_default()
    }

    pub(crate) fn set(&self, key: &str, v: &[u8]) -> Result<()> {
        self.with(|db| {
            db.execute(
                "INSERT INTO kv(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                params![key, v],
            )
            .map(|_| ())
            .map_err(sql)
        })
    }

    /// `del`: forgets the keys; one not there is no error.
    pub(crate) fn del(&self, keys: &[&str]) -> Result<()> {
        self.with(|db| {
            for k in keys {
                db.execute("DELETE FROM kv WHERE key=?", [k]).map_err(sql)?;
            }
            Ok(())
        })
    }

    /// `setAll`: sets the keys in one transaction: all of them, or none.
    pub(crate) fn set_all(&self, kv: &[(&str, &[u8])]) -> Result<()> {
        self.with(|db| {
            let tx = db.transaction().map_err(sql)?;
            for (k, v) in kv {
                tx.execute(
                    "INSERT INTO kv(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                    params![k, v],
                )
                .map_err(sql)?;
            }
            tx.commit().map_err(sql)
        })
    }

    /// `getSigned`: the signed envelope at key, None when there is none.
    pub(crate) fn get_signed(&self, key: &str) -> Result<Option<Signed>> {
        let Some(b) = self.get(key)? else { return Ok(None) };
        Signed::decode_from_slice(&b).map(Some).map_err(|_| plain(PROTO_INVALID))
    }

    /// `putGrant`: keeps a grant the owner signed, unless a newer version
    /// of it is kept.
    pub(crate) fn put_grant(&self, signed: &Signed, revoked: bool) -> Result<()> {
        let g: Grant = aide_identity::unverified(signed).map_err(|e| plain(e.to_string()))?;
        let b = signed.encode_to_vec();
        self.with(|db| {
            db.execute(
                "INSERT INTO grants(grant_id,client_id,version,signed,revoked,updated_at) VALUES(?,?,?,?,?,?)
		ON CONFLICT(grant_id) DO UPDATE SET version=excluded.version, signed=excluded.signed, revoked=excluded.revoked, updated_at=excluded.updated_at
		WHERE excluded.version >= grants.version",
                params![g.grant_id, g.client_id, g.version as i64, b, revoked as i64, now_unix()],
            )
            .map(|_| ())
            .map_err(sql)
        })
    }

    /// `clearGrants`: forgets the grants of an owner this device left.
    pub(crate) fn clear_grants(&self) -> Result<()> {
        self.with(|db| db.execute("DELETE FROM grants", []).map(|_| ()).map_err(sql))
    }

    pub(crate) fn set_revoked(&self, grant_id: &str) -> Result<()> {
        self.with(|db| {
            db.execute("UPDATE grants SET revoked=1, updated_at=? WHERE grant_id=?", params![now_unix(), grant_id])
                .map(|_| ())
                .map_err(sql)
        })
    }

    /// `grants`: the grants kept, the latest changed first; one that does
    /// not parse is left out.
    pub(crate) fn grants(&self) -> Result<Vec<GrantRow>> {
        self.with(|db| {
            let mut q = db.prepare("SELECT signed, revoked FROM grants ORDER BY updated_at DESC").map_err(sql)?;
            let rows = q.query_map([], |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, i64>(1)?))).map_err(sql)?;
            let mut out = Vec::new();
            for row in rows {
                let (b, rv) = row.map_err(sql)?;
                let Ok(signed) = Signed::decode_from_slice(&b) else { continue };
                let Ok(grant) = aide_identity::unverified::<Grant>(&signed) else { continue };
                out.push(GrantRow { grant, signed, revoked: rv == 1 });
            }
            Ok(out)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sum8(s: &str) -> String {
        use sha2::Digest as _;
        sha2::Sha256::digest(s.as_bytes())[..8].iter().map(|b| format!("{b:02x}")).collect()
    }

    /// `releasedMigrations`: the migrations as released, by hash. A
    /// database's user_version counts them, so one is never changed, put
    /// before another or taken out; a new one is appended (工单 #198).
    const RELEASED: [&str; 5] =
        ["690b1aeaf24608a7", "538d0d125c980b74", "878bb1c9ea0793cb", "156aa20af7786f7e", "73eb0532082fdb6a"];

    #[test]
    fn migrations_only_appended() {
        assert!(MIGRATIONS.len() >= RELEASED.len(), "a migration was taken out");
        for (i, h) in RELEASED.iter().enumerate() {
            assert_eq!(sum8(MIGRATIONS[i]), *h, "migration {} is not the one released", i + 1);
        }
    }
}

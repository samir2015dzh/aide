//! The gateway's store (`store.go`, and the `SQLBackend` parts of
//! `inbox.go`, `doorbells.go` and `hooks.go`): `mcp.db`, beside the
//! relay's own database. The same tables, statements and encodings as the
//! Go gateway's, so either relay opens what the other wrote:
//!
//! - times are Unix milliseconds, 0 for none (Go's zero time);
//! - booleans are 0 or 1;
//! - a client's redirect URIs and a wake link's problems are JSON, written
//!   as Go's encoding/json writes them;
//! - a byte column Go leaves nil is NULL (`Option` here), one it never does
//!   is a `Vec`.
//!
//! The memory backends Go has for other stores, and PostgreSQL (the hosted
//! center), are not here: a relay keeps its gateway in SQLite.

use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use rusqlite::{Connection as Db, OptionalExtension, Row, params, params_from_iter};
use serde::{Deserialize, Serialize};

use crate::schema::{ENSURED, MIGRATIONS};

#[derive(Debug, Clone, PartialEq, Eq)]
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

pub type Result<T> = std::result::Result<T, StoreError>;

const HOUR_MS: i64 = 3_600_000;
const DAY_MS: i64 = 24 * HOUR_MS;

/// An OAuth client: an agent product, known by its Client ID Metadata
/// Document (its id is that document's URL, source "cimd") or registered
/// dynamically ("dcr").
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Client {
    pub id: String,
    pub source: String,
    pub name: String,
    pub uri: String,
    pub redirect_uris: Vec<String>,
    pub verified: bool,
    /// When a CIMD document is fetched again.
    pub cache_until: i64,
    pub created_at: i64,
    pub last_used: i64,
}

/// One run of the authorization endpoint, from the agent product's request
/// to the code it gets back.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Authorization {
    /// The hash of the id the browser holds.
    pub id_hash: Vec<u8>,
    pub client_id: String,
    pub redirect_uri: String,
    pub state: String,
    pub code_challenge: String,
    pub resource: String,
    pub account_id: String,
    pub connection_id: String,
    pub created_at: i64,
    pub expires_at: i64,
}

/// Connection states. (Connections from before accounts may still be
/// stored as "awaiting_setup" or "awaiting_approval": they are not live.)
pub const STATE_ACTIVE: &str = "active";
pub const STATE_REVOKED: &str = "revoked";
pub const STATE_EXPIRED: &str = "expired";

/// One (account, agent product) pair: an Aide client identity whose key
/// the gateway holds, and its grant.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Connection {
    pub id: String,
    pub account_id: String,
    /// Names the account, masked, in what the app is told.
    pub account_hint: String,
    pub owner_id: String,
    pub client_id: String,
    /// The connection's label: the app's name.
    pub client_name: String,
    pub state: String,
    /// The client's private key, sealed by the vault; none once the
    /// connection ended.
    pub sealed_key: Option<Vec<u8>>,
    pub grant_id: String,
    /// A Signed Grant.
    pub grant: Option<Vec<u8>>,
    pub root_chain: Option<Vec<u8>>,
    // The columns pairing_code, pairing_expires, requests_day and requests
    // are no longer used (they served approvals): written empty.
    pub consent_ua: String,
    pub created_at: i64,
    pub approved_at: i64,
    pub last_used: i64,
    pub ended_at: i64,
    pub end_reason: String,
}

impl Connection {
    /// `Live`: the connection has not ended.
    pub fn live(&self) -> bool {
        self.state == STATE_ACTIVE
    }
}

/// `ConnectionFilter`: empty fields match all.
#[derive(Debug, Clone, Default)]
pub struct ConnectionFilter {
    pub account_id: String,
    pub owner_id: String,
    pub states: Vec<String>,
}

/// An authorization code.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Code {
    pub hash: Vec<u8>,
    pub connection_id: String,
    pub client_id: String,
    pub redirect_uri: String,
    pub code_challenge: String,
    pub resource: String,
    pub expires_at: i64,
    pub used_at: i64,
}

pub const KIND_ACCESS: &str = "access";
pub const KIND_REFRESH: &str = "refresh";

/// An access or refresh token, known by its hash.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Token {
    pub hash: Vec<u8>,
    pub kind: String,
    pub connection_id: String,
    pub client_id: String,
    /// Groups the tokens issued from one authorization code.
    pub family_id: String,
    pub created_at: i64,
    pub expires_at: i64,
    pub rotated_at: i64,
    pub revoked_at: i64,
}

/// A connection's inbox at the gateway.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Inbox {
    pub connection_id: String,
    /// The inbox's X25519 private key, sealed by the vault.
    pub sealed_key: Vec<u8>,
    /// How the post office was last told it takes messages; "" before.
    pub registered: String,
    pub updated_at: i64,
}

/// One address's webhook.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Doorbell {
    pub owner_id: String,
    pub inbox: String,
    /// The name under the agent; "" for the agent itself.
    pub name: String,
    pub url: String,
    /// The Authorization header the webhook expects, sealed; none for none.
    pub sealed_auth: Option<Vec<u8>>,
    /// Signs each ring (Standard Webhooks), sealed.
    pub sealed_secret: Vec<u8>,
    /// Why it stopped ringing; "" while it works.
    pub broken: String,
    pub last_ring_at: i64,
    /// The webhook's last answer, 0 before it rang.
    pub last_status: i64,
    pub updated_at: i64,
    /// Why its last rings didn't get through while it still rings,
    /// `failures` how many in a row, `fail_step` where; none once one does.
    pub failing: String,
    pub fail_step: String,
    pub failures: i64,
}

impl Doorbell {
    fn healthy(&self) -> bool {
        self.failures == 0 && self.failing.is_empty() && self.fail_step.is_empty()
    }
}

/// One time a doorbell rang, for the owner to see.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WakeRing {
    pub at: i64,
    /// A try the owner asked for; else messages waited.
    pub check: bool,
    /// The name the waiting messages were for.
    pub as_name: String,
    /// The webhook's answer, 0 when it couldn't be reached.
    pub status: i64,
}

/// How many of its last rings a doorbell keeps.
pub const KEPT_RINGS: i64 = 5;

/// How long a wake link lives (`wakeLinkTTL`).
pub const WAKE_LINK_TTL_MS: i64 = 30 * 60 * 1000;

/// A problem the gateway found with what an agent gave with its wake link
/// (`relayv1.WakeProblem`, as kept: field, code, message).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WakeProblem {
    pub field: String,
    pub code: String,
    pub message: String,
}

/// A one-time link an agent asked for, for the owner to set up a doorbell.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WakeLink {
    pub code_hash: String,
    pub owner_id: String,
    pub inbox: String,
    pub name: String,
    pub expires_at: i64,
    /// What the agent gave with it: the webhook, and its Authorization
    /// value sealed (`auth_hint` is how the owner sees it).
    pub url: String,
    pub auth_hint: String,
    pub sealed_auth: Option<Vec<u8>>,
    /// The signing secret its endpoint checks rings with, sealed.
    pub sealed_secret: Option<Vec<u8>>,
    /// Problems other than the URL's, kept to warn the owner.
    pub problems: Vec<WakeProblem>,
}

/// One machine's inbound webhook.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Hook {
    pub id: String,
    pub owner_id: String,
    pub machine_id: String,
    /// "generic" or "github".
    pub kind: String,
    pub name: String,
    /// The SHA-256 of what a request shows as its Bearer token.
    pub token_hash: Vec<u8>,
    /// A GitHub hook's secret, sealed (none for generic).
    pub sealed_secret: Option<Vec<u8>>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// A request a hook let in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HookReceipt {
    pub hook_id: String,
    pub receipt_id: String,
    /// What tells the same event delivered again ("" for none).
    pub key: String,
    pub received_at: i64,
    pub source: String,
    pub event: String,
    pub summary: String,
    pub duplicates: i64,
    pub test: bool,
}

/// The store: one connection, as Go's (`SetMaxOpenConns(1)`).
pub struct Store {
    db: Mutex<Db>,
}

const CONNECTION_COLUMNS: &str = "id, account_id, account_hint, owner_id, client_id, client_name, state, sealed_key, grant_id, grant_signed, root_chain, pairing_code, pairing_expires,
requests_day, requests, consent_ua, created_at, approved_at, last_used, ended_at, end_reason";

const DOORBELL_COLS: &str =
    "owner_id, inbox, name, url, sealed_auth, sealed_secret, broken, last_ring_at, last_status, updated_at";

const WAKE_LINK_COLS: &str = "l.code_hash, l.owner_id, l.inbox, l.name, l.expires_at, COALESCE(r.url, ''), r.sealed_auth, COALESCE(r.auth_hint, ''), r.sealed_secret, COALESCE(p.problems, '')";

const WAKE_LINK_FROM: &str = " FROM mcp_wake_links l LEFT JOIN mcp_wake_requests r ON r.code_hash = l.code_hash LEFT JOIN mcp_wake_problems p ON p.code_hash = l.code_hash";

const HOOK_RECEIPT_COLS: &str =
    "hook_id, receipt_id, dedupe_key, received_at, source, event, summary, duplicates, test";

fn scan_connection(r: &Row) -> rusqlite::Result<Connection> {
    Ok(Connection {
        id: r.get(0)?,
        account_id: r.get(1)?,
        account_hint: r.get(2)?,
        owner_id: r.get(3)?,
        client_id: r.get(4)?,
        client_name: r.get(5)?,
        state: r.get(6)?,
        sealed_key: r.get(7)?,
        grant_id: r.get(8)?,
        grant: r.get(9)?,
        root_chain: r.get(10)?,
        consent_ua: r.get(15)?,
        created_at: r.get(16)?,
        approved_at: r.get(17)?,
        last_used: r.get(18)?,
        ended_at: r.get(19)?,
        end_reason: r.get(20)?,
    })
}

fn scan_doorbell(r: &Row) -> rusqlite::Result<Doorbell> {
    Ok(Doorbell {
        owner_id: r.get(0)?,
        inbox: r.get(1)?,
        name: r.get(2)?,
        url: r.get(3)?,
        sealed_auth: r.get(4)?,
        sealed_secret: r.get(5)?,
        broken: r.get(6)?,
        last_ring_at: r.get(7)?,
        last_status: r.get(8)?,
        updated_at: r.get(9)?,
        ..Default::default()
    })
}

fn scan_wake_link(r: &Row) -> rusqlite::Result<WakeLink> {
    let raw: String = r.get(9)?;
    Ok(WakeLink {
        code_hash: r.get(0)?,
        owner_id: r.get(1)?,
        inbox: r.get(2)?,
        name: r.get(3)?,
        expires_at: r.get(4)?,
        url: r.get(5)?,
        sealed_auth: r.get(6)?,
        auth_hint: r.get(7)?,
        sealed_secret: r.get(8)?,
        problems: decode_wake_problems(&raw),
    })
}

fn scan_hook_receipt(r: &Row) -> rusqlite::Result<HookReceipt> {
    Ok(HookReceipt {
        hook_id: r.get(0)?,
        receipt_id: r.get(1)?,
        key: r.get(2)?,
        received_at: r.get(3)?,
        source: r.get(4)?,
        event: r.get(5)?,
        summary: r.get(6)?,
        duplicates: r.get(7)?,
        test: r.get(8)?,
    })
}

/// `encodeWakeProblems`: the problems but the URL's, as JSON; "" for none.
fn encode_wake_problems(ps: &[WakeProblem]) -> String {
    let out: Vec<&WakeProblem> = ps.iter().filter(|p| p.field != "url").collect();
    if out.is_empty() {
        return String::new();
    }
    crate::gojson::marshal(&out)
}

/// `decodeWakeProblems`: none for "" or what doesn't read.
fn decode_wake_problems(raw: &str) -> Vec<WakeProblem> {
    if raw.is_empty() {
        return Vec::new();
    }
    serde_json::from_str::<Option<Vec<WakeProblem>>>(raw).ok().flatten().unwrap_or_default()
}

/// `PutDoorbell`'s and `UpdateDoorbellHealth`'s end: the health row, gone
/// while the doorbell rings well.
fn put_health(db: &Db, d: &Doorbell) -> Result<()> {
    if d.healthy() {
        db.execute(
            "DELETE FROM mcp_doorbell_health WHERE owner_id=? AND inbox=? AND name=?",
            params![d.owner_id, d.inbox, d.name],
        )?;
        return Ok(());
    }
    db.execute(
        "INSERT INTO mcp_doorbell_health(owner_id, inbox, name, failing, step, failures) VALUES(?,?,?,?,?,?)
ON CONFLICT(owner_id, inbox, name) DO UPDATE SET failing=excluded.failing, step=excluded.step, failures=excluded.failures",
        params![d.owner_id, d.inbox, d.name, d.failing, d.fail_step, d.failures],
    )?;
    Ok(())
}

/// `health`: a doorbell's failing rings, read into it.
fn read_health(db: &Db, d: &mut Doorbell) -> Result<()> {
    let h = db
        .query_row(
            "SELECT failing, step, failures FROM mcp_doorbell_health WHERE owner_id=? AND inbox=? AND name=?",
            params![d.owner_id, d.inbox, d.name],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?)),
        )
        .optional()?;
    if let Some((failing, step, failures)) = h {
        (d.failing, d.fail_step, d.failures) = (failing, step, failures);
    }
    Ok(())
}

fn create_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
    }
}

impl Store {
    /// Opens (creating) `mcp.db` at path as the Go relay does: its one
    /// migration by user_version (`sqlitedb.Open`), then the tables the
    /// gateway makes when it starts (`ensureInboxes`).
    pub fn open(path: &Path) -> Result<Store> {
        if let Some(dir) = path.parent() {
            create_dir(dir).map_err(|e| StoreError(e.to_string()))?;
        }
        let mut db = Db::open(path)?;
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
        for s in ENSURED {
            db.execute_batch(s).map_err(|e| StoreError(format!("mcpgw: inbox tables: {e}")))?;
        }
        Ok(Store { db: Mutex::new(db) })
    }

    fn db(&self) -> std::sync::MutexGuard<'_, Db> {
        self.db.lock().unwrap_or_else(|e| e.into_inner())
    }

    // -----------------------------------------------------------------------
    // Clients, authorizations, connections, codes and tokens (store.go).

    pub fn get_client(&self, id: &str) -> Result<Option<Client>> {
        let db = self.db();
        let row = db
            .query_row(
                "SELECT client_id, source, name, uri, redirect_uris, verified, cache_until, created_at, last_used FROM mcp_clients WHERE client_id=?",
                [id],
                |r| {
                    Ok((
                        Client {
                            id: r.get(0)?,
                            source: r.get(1)?,
                            name: r.get(2)?,
                            uri: r.get(3)?,
                            verified: r.get(5)?,
                            cache_until: r.get(6)?,
                            created_at: r.get(7)?,
                            last_used: r.get(8)?,
                            ..Default::default()
                        },
                        r.get::<_, String>(4)?,
                    ))
                },
            )
            .optional()?;
        let Some((mut c, uris)) = row else { return Ok(None) };
        c.redirect_uris = serde_json::from_str::<Option<Vec<String>>>(&uris)
            .map_err(|e| StoreError(e.to_string()))?
            .unwrap_or_default();
        Ok(Some(c))
    }

    pub fn put_client(&self, c: &Client) -> Result<()> {
        // (Go never keeps a client without one, so its nil list, null, isn't
        // written here.)
        let uris = crate::gojson::marshal(&c.redirect_uris);
        self.db().execute(
            "INSERT INTO mcp_clients(client_id, source, name, uri, redirect_uris, verified, cache_until, created_at, last_used)
VALUES(?,?,?,?,?,?,?,?,?) ON CONFLICT(client_id) DO UPDATE SET source=excluded.source, name=excluded.name, uri=excluded.uri,
redirect_uris=excluded.redirect_uris, verified=excluded.verified, cache_until=excluded.cache_until, last_used=excluded.last_used",
            params![c.id, c.source, c.name, c.uri, uris, c.verified, c.cache_until, c.created_at, c.last_used],
        )?;
        Ok(())
    }

    pub fn get_authorization(&self, id_hash: &[u8]) -> Result<Option<Authorization>> {
        Ok(self
            .db()
            .query_row(
                "SELECT id_hash, client_id, redirect_uri, state, code_challenge, resource, account_id, connection_id, created_at, expires_at
FROM mcp_authorizations WHERE id_hash=?",
                [id_hash],
                |r| {
                    Ok(Authorization {
                        id_hash: r.get(0)?,
                        client_id: r.get(1)?,
                        redirect_uri: r.get(2)?,
                        state: r.get(3)?,
                        code_challenge: r.get(4)?,
                        resource: r.get(5)?,
                        account_id: r.get(6)?,
                        connection_id: r.get(7)?,
                        created_at: r.get(8)?,
                        expires_at: r.get(9)?,
                    })
                },
            )
            .optional()?)
    }

    pub fn put_authorization(&self, a: &Authorization) -> Result<()> {
        self.db().execute(
            "INSERT INTO mcp_authorizations(id_hash, client_id, redirect_uri, state, code_challenge, resource, account_id, connection_id, created_at, expires_at)
VALUES(?,?,?,?,?,?,?,?,?,?) ON CONFLICT(id_hash) DO UPDATE SET account_id=excluded.account_id, connection_id=excluded.connection_id, expires_at=excluded.expires_at",
            params![
                a.id_hash,
                a.client_id,
                a.redirect_uri,
                a.state,
                a.code_challenge,
                a.resource,
                a.account_id,
                a.connection_id,
                a.created_at,
                a.expires_at
            ],
        )?;
        Ok(())
    }

    pub fn get_connection(&self, id: &str) -> Result<Option<Connection>> {
        let q = format!("SELECT {CONNECTION_COLUMNS} FROM mcp_connections WHERE id=?");
        Ok(self.db().query_row(&q, [id], scan_connection).optional()?)
    }

    pub fn put_connection(&self, c: &Connection) -> Result<()> {
        let q = format!(
            "INSERT INTO mcp_connections({CONNECTION_COLUMNS})
VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?) ON CONFLICT(id) DO UPDATE SET owner_id=excluded.owner_id, client_name=excluded.client_name,
state=excluded.state, sealed_key=excluded.sealed_key, grant_id=excluded.grant_id, grant_signed=excluded.grant_signed, root_chain=excluded.root_chain,
pairing_code=excluded.pairing_code, pairing_expires=excluded.pairing_expires, requests_day=excluded.requests_day, requests=excluded.requests,
approved_at=excluded.approved_at, last_used=excluded.last_used, ended_at=excluded.ended_at, end_reason=excluded.end_reason"
        );
        self.db().execute(
            &q,
            params![
                c.id,
                c.account_id,
                c.account_hint,
                c.owner_id,
                c.client_id,
                c.client_name,
                c.state,
                c.sealed_key,
                c.grant_id,
                c.grant,
                c.root_chain,
                "",
                0,
                "",
                0,
                c.consent_ua,
                c.created_at,
                c.approved_at,
                c.last_used,
                c.ended_at,
                c.end_reason
            ],
        )?;
        Ok(())
    }

    pub fn list_connections(&self, f: &ConnectionFilter) -> Result<Vec<Connection>> {
        let mut q = format!("SELECT {CONNECTION_COLUMNS} FROM mcp_connections WHERE 1=1");
        let mut args: Vec<&str> = Vec::new();
        if !f.account_id.is_empty() {
            q.push_str(" AND account_id=?");
            args.push(&f.account_id);
        }
        if !f.owner_id.is_empty() {
            q.push_str(" AND owner_id=?");
            args.push(&f.owner_id);
        }
        if !f.states.is_empty() {
            q.push_str(&format!(" AND state IN ({})", vec!["?"; f.states.len()].join(",")));
            args.extend(f.states.iter().map(String::as_str));
        }
        q.push_str(" ORDER BY created_at");
        let db = self.db();
        let mut st = db.prepare(&q)?;
        let rows = st.query_map(params_from_iter(args), scan_connection)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn put_code(&self, c: &Code) -> Result<()> {
        self.db().execute(
            "INSERT INTO mcp_codes(hash, connection_id, client_id, redirect_uri, code_challenge, resource, expires_at, used_at)
VALUES(?,?,?,?,?,?,?,?)",
            params![c.hash, c.connection_id, c.client_id, c.redirect_uri, c.code_challenge, c.resource, c.expires_at, c.used_at],
        )?;
        Ok(())
    }

    /// `UseCode`: marks a code used and returns it; first is false when it
    /// was used before (none, false: no such code).
    pub fn use_code(&self, hash: &[u8], now: i64) -> Result<(Option<Code>, bool)> {
        let db = self.db();
        let n = db.execute("UPDATE mcp_codes SET used_at=? WHERE hash=? AND used_at=0", params![now, hash])?;
        let c = db
            .query_row(
                "SELECT hash, connection_id, client_id, redirect_uri, code_challenge, resource, expires_at, used_at FROM mcp_codes WHERE hash=?",
                [hash],
                |r| {
                    Ok(Code {
                        hash: r.get(0)?,
                        connection_id: r.get(1)?,
                        client_id: r.get(2)?,
                        redirect_uri: r.get(3)?,
                        code_challenge: r.get(4)?,
                        resource: r.get(5)?,
                        expires_at: r.get(6)?,
                        used_at: r.get(7)?,
                    })
                },
            )
            .optional()?;
        Ok(match c {
            None => (None, false),
            Some(c) => (Some(c), n == 1),
        })
    }

    pub fn get_token(&self, hash: &[u8]) -> Result<Option<Token>> {
        Ok(self
            .db()
            .query_row(
                "SELECT hash, kind, connection_id, client_id, family_id, created_at, expires_at, rotated_at, revoked_at FROM mcp_tokens WHERE hash=?",
                [hash],
                |r| {
                    Ok(Token {
                        hash: r.get(0)?,
                        kind: r.get(1)?,
                        connection_id: r.get(2)?,
                        client_id: r.get(3)?,
                        family_id: r.get(4)?,
                        created_at: r.get(5)?,
                        expires_at: r.get(6)?,
                        rotated_at: r.get(7)?,
                        revoked_at: r.get(8)?,
                    })
                },
            )
            .optional()?)
    }

    pub fn put_token(&self, t: &Token) -> Result<()> {
        self.db().execute(
            "INSERT INTO mcp_tokens(hash, kind, connection_id, client_id, family_id, created_at, expires_at, rotated_at, revoked_at)
VALUES(?,?,?,?,?,?,?,?,?)",
            params![
                t.hash,
                t.kind,
                t.connection_id,
                t.client_id,
                t.family_id,
                t.created_at,
                t.expires_at,
                t.rotated_at,
                t.revoked_at
            ],
        )?;
        Ok(())
    }

    /// `RotateToken`: marks a refresh token rotated; false when it already
    /// was.
    pub fn rotate_token(&self, hash: &[u8], now: i64) -> Result<bool> {
        let n = self
            .db()
            .execute("UPDATE mcp_tokens SET rotated_at=? WHERE hash=? AND rotated_at=0", params![now, hash])?;
        Ok(n == 1)
    }

    /// `RevokeTokens`: every token of a connection (family "") or of one
    /// family.
    pub fn revoke_tokens(&self, connection_id: &str, family_id: &str, now: i64) -> Result<()> {
        let db = self.db();
        if !family_id.is_empty() {
            db.execute(
                "UPDATE mcp_tokens SET revoked_at=? WHERE family_id=? AND revoked_at=0",
                params![now, family_id],
            )?;
        } else {
            db.execute(
                "UPDATE mcp_tokens SET revoked_at=? WHERE connection_id=? AND revoked_at=0",
                params![now, connection_id],
            )?;
        }
        Ok(())
    }

    /// `tokenlessConnections`: the live connections made before
    /// made_before that hold no refresh token working at now.
    pub fn tokenless_connections(&self, made_before: i64, now: i64) -> Result<Vec<String>> {
        let db = self.db();
        let mut st = db.prepare(
            "SELECT id FROM mcp_connections c WHERE state=? AND created_at < ? AND NOT EXISTS (
SELECT 1 FROM mcp_tokens t WHERE t.connection_id=c.id AND t.kind=? AND t.revoked_at=0 AND t.expires_at > ?)",
        )?;
        let rows = st.query_map(params![STATE_ACTIVE, made_before, KIND_REFRESH, now], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<String>>>()?)
    }

    /// `Sweep`: deletes what is no longer needed.
    pub fn sweep(&self, now: i64) -> Result<()> {
        let n = now;
        let db = self.db();
        db.execute("DELETE FROM mcp_authorizations WHERE expires_at < ?", [n])?;
        db.execute("DELETE FROM mcp_codes WHERE expires_at < ?", [n - HOUR_MS])?;
        db.execute("DELETE FROM mcp_tokens WHERE expires_at < ?", [n])?;
        // Ended connections are kept a while for the owner's list.
        db.execute("DELETE FROM mcp_connections WHERE ended_at > 0 AND ended_at < ?", [n - 30 * DAY_MS])?;
        // Registered clients and fetched metadata documents never used for
        // a connection (工单 #239 G-06).
        db.execute(
            "DELETE FROM mcp_clients WHERE source IN ('dcr', 'cimd') AND ((last_used=0 AND created_at < ?) OR (last_used > 0 AND last_used < ?))
AND client_id NOT IN (SELECT client_id FROM mcp_connections)",
            [n - 7 * DAY_MS, n - 90 * DAY_MS],
        )?;
        // Inboxes of connections that ended (工单 #239 G-L03).
        db.execute(
            "DELETE FROM mcp_inboxes WHERE connection_id NOT IN (SELECT id FROM mcp_connections WHERE state=?)",
            [STATE_ACTIVE],
        )?;
        db.execute(
            "DELETE FROM mcp_wake_problems WHERE code_hash IN (SELECT code_hash FROM mcp_wake_links WHERE expires_at < ?)",
            [n],
        )?;
        db.execute(
            "DELETE FROM mcp_wake_requests WHERE code_hash IN (SELECT code_hash FROM mcp_wake_links WHERE expires_at < ?)",
            [n],
        )?;
        db.execute("DELETE FROM mcp_wake_links WHERE expires_at < ?", [n])?;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Inboxes (inbox.go).

    pub fn get_inbox(&self, id: &str) -> Result<Option<Inbox>> {
        Ok(self
            .db()
            .query_row(
                "SELECT connection_id, sealed_key, registered, updated_at FROM mcp_inboxes WHERE connection_id=?",
                [id],
                |r| {
                    Ok(Inbox {
                        connection_id: r.get(0)?,
                        sealed_key: r.get(1)?,
                        registered: r.get(2)?,
                        updated_at: r.get(3)?,
                    })
                },
            )
            .optional()?)
    }

    pub fn put_inbox(&self, i: &Inbox) -> Result<()> {
        self.db().execute(
            "INSERT INTO mcp_inboxes(connection_id, sealed_key, registered, updated_at)
VALUES(?,?,?,?) ON CONFLICT(connection_id) DO UPDATE SET sealed_key=excluded.sealed_key, registered=excluded.registered, updated_at=excluded.updated_at",
            params![i.connection_id, i.sealed_key, i.registered, i.updated_at],
        )?;
        Ok(())
    }

    pub fn delete_inbox(&self, id: &str) -> Result<()> {
        self.db().execute("DELETE FROM mcp_inboxes WHERE connection_id=?", [id])?;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Doorbells, their rings and wake links (doorbells.go).

    pub fn get_doorbell(&self, owner_id: &str, inbox: &str, name: &str) -> Result<Option<Doorbell>> {
        let db = self.db();
        let q = format!("SELECT {DOORBELL_COLS} FROM mcp_doorbells WHERE owner_id=? AND inbox=? AND name=?");
        let Some(mut d) = db.query_row(&q, [owner_id, inbox, name], scan_doorbell).optional()? else { return Ok(None) };
        read_health(&db, &mut d)?;
        Ok(Some(d))
    }

    /// `ringingDoorbells`: the working doorbells that rang after since
    /// (their health not read).
    pub fn ringing_doorbells(&self, since: i64) -> Result<Vec<Doorbell>> {
        let db = self.db();
        let q = format!("SELECT {DOORBELL_COLS} FROM mcp_doorbells WHERE broken='' AND last_ring_at > ?");
        let mut st = db.prepare(&q)?;
        let rows = st.query_map([since], scan_doorbell)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// `ListDoorbells`: an agent's doorbells, or all the owner's for "".
    pub fn list_doorbells(&self, owner_id: &str, inbox: &str) -> Result<Vec<Doorbell>> {
        let db = self.db();
        let mut q = format!("SELECT {DOORBELL_COLS} FROM mcp_doorbells WHERE owner_id=?");
        let mut args = vec![owner_id];
        if !inbox.is_empty() {
            q.push_str(" AND inbox=?");
            args.push(inbox);
        }
        q.push_str(" ORDER BY inbox, name");
        let mut out = {
            let mut st = db.prepare(&q)?;
            let rows = st.query_map(params_from_iter(args), scan_doorbell)?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        for d in &mut out {
            read_health(&db, d)?;
        }
        Ok(out)
    }

    pub fn put_doorbell(&self, d: &Doorbell) -> Result<()> {
        let db = self.db();
        let q = format!(
            "INSERT INTO mcp_doorbells({DOORBELL_COLS}) VALUES(?,?,?,?,?,?,?,?,?,?)
ON CONFLICT(owner_id, inbox, name) DO UPDATE SET url=excluded.url, sealed_auth=excluded.sealed_auth, sealed_secret=excluded.sealed_secret,
broken=excluded.broken, last_ring_at=excluded.last_ring_at, last_status=excluded.last_status, updated_at=excluded.updated_at"
        );
        db.execute(
            &q,
            params![
                d.owner_id,
                d.inbox,
                d.name,
                d.url,
                d.sealed_auth,
                d.sealed_secret,
                d.broken,
                d.last_ring_at,
                d.last_status,
                d.updated_at
            ],
        )?;
        put_health(&db, d)
    }

    /// `UpdateDoorbellHealth`: a doorbell's delivery health alone, when its
    /// row is still the one at prev_updated, so an in-flight ring never
    /// brings back a deleted doorbell or an older URL or secret.
    pub fn update_doorbell_health(&self, d: &Doorbell, prev_updated: i64) -> Result<()> {
        let db = self.db();
        let n = db.execute(
            "UPDATE mcp_doorbells SET broken=?, last_ring_at=?, last_status=?, updated_at=? WHERE owner_id=? AND inbox=? AND name=? AND updated_at=?",
            params![d.broken, d.last_ring_at, d.last_status, d.updated_at, d.owner_id, d.inbox, d.name, prev_updated],
        )?;
        if n == 0 {
            return Ok(());
        }
        put_health(&db, d)
    }

    /// `DeleteDoorbell`: a doorbell and its rings.
    pub fn delete_doorbell(&self, owner_id: &str, inbox: &str, name: &str) -> Result<()> {
        let db = self.db();
        for table in ["mcp_doorbell_rings", "mcp_doorbell_health", "mcp_doorbells"] {
            db.execute(
                &format!("DELETE FROM {table} WHERE owner_id=? AND inbox=? AND name=?"),
                [owner_id, inbox, name],
            )?;
        }
        Ok(())
    }

    /// `AddRing`: records a ring of a doorbell, keeping its last KEPT_RINGS.
    pub fn add_ring(&self, d: &Doorbell, r: &WakeRing) -> Result<()> {
        let db = self.db();
        db.execute(
            "INSERT INTO mcp_doorbell_rings(owner_id, inbox, name, at, is_check, as_name, status) VALUES(?,?,?,?,?,?,?)
ON CONFLICT(owner_id, inbox, name, at) DO NOTHING",
            params![d.owner_id, d.inbox, d.name, r.at, r.check as i64, r.as_name, r.status],
        )?;
        db.execute(
            "DELETE FROM mcp_doorbell_rings WHERE owner_id=? AND inbox=? AND name=? AND at < (
SELECT at FROM mcp_doorbell_rings WHERE owner_id=? AND inbox=? AND name=? ORDER BY at DESC LIMIT 1 OFFSET ?)",
            params![d.owner_id, d.inbox, d.name, d.owner_id, d.inbox, d.name, KEPT_RINGS - 1],
        )?;
        Ok(())
    }

    /// `ListRings`: a doorbell's last rings, newest first.
    pub fn list_rings(&self, owner_id: &str, inbox: &str, name: &str) -> Result<Vec<WakeRing>> {
        let db = self.db();
        let mut st = db.prepare(
            "SELECT at, is_check, as_name, status FROM mcp_doorbell_rings WHERE owner_id=? AND inbox=? AND name=? ORDER BY at DESC LIMIT ?",
        )?;
        let rows = st.query_map(params![owner_id, inbox, name, KEPT_RINGS], |r| {
            Ok(WakeRing { at: r.get(0)?, check: r.get::<_, i64>(1)? != 0, as_name: r.get(2)?, status: r.get(3)? })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn put_wake_link(&self, l: &WakeLink) -> Result<()> {
        let db = self.db();
        db.execute(
            "INSERT INTO mcp_wake_links(code_hash, owner_id, inbox, name, expires_at) VALUES(?,?,?,?,?)",
            params![l.code_hash, l.owner_id, l.inbox, l.name, l.expires_at],
        )?;
        if !l.url.is_empty() || l.sealed_auth.is_some() || l.sealed_secret.is_some() {
            db.execute(
                "INSERT INTO mcp_wake_requests(code_hash, url, sealed_auth, auth_hint, sealed_secret) VALUES(?,?,?,?,?)",
                params![l.code_hash, l.url, l.sealed_auth, l.auth_hint, l.sealed_secret],
            )?;
        }
        let enc = encode_wake_problems(&l.problems);
        if !enc.is_empty() {
            db.execute("INSERT INTO mcp_wake_problems(code_hash, problems) VALUES(?,?)", params![l.code_hash, enc])?;
        }
        Ok(())
    }

    pub fn get_wake_link(&self, code_hash: &str) -> Result<Option<WakeLink>> {
        let q = format!("SELECT {WAKE_LINK_COLS}{WAKE_LINK_FROM} WHERE l.code_hash=?");
        Ok(self.db().query_row(&q, [code_hash], scan_wake_link).optional()?)
    }

    /// `ListWakeLinks`: the owner's wake links live at now (all for 0).
    pub fn list_wake_links(&self, owner_id: &str, now: i64) -> Result<Vec<WakeLink>> {
        let db = self.db();
        let rows = if now == 0 {
            let q = format!("SELECT {WAKE_LINK_COLS}{WAKE_LINK_FROM} WHERE l.owner_id=? ORDER BY l.expires_at");
            let mut st = db.prepare(&q)?;
            st.query_map(params![owner_id], scan_wake_link)?.collect::<rusqlite::Result<Vec<_>>>()?
        } else {
            let q = format!(
                "SELECT {WAKE_LINK_COLS}{WAKE_LINK_FROM} WHERE l.owner_id=? AND l.expires_at>? ORDER BY l.expires_at"
            );
            let mut st = db.prepare(&q)?;
            st.query_map(params![owner_id, now], scan_wake_link)?.collect::<rusqlite::Result<Vec<_>>>()?
        };
        Ok(rows)
    }

    /// `DeleteWakeLink`: a wake link, and with it those that expired a
    /// wake link's life before wall_now.
    pub fn delete_wake_link(&self, code_hash: &str, wall_now: i64) -> Result<()> {
        let old = wall_now - WAKE_LINK_TTL_MS;
        let db = self.db();
        db.execute(
            "DELETE FROM mcp_wake_problems WHERE code_hash=? OR code_hash IN (SELECT code_hash FROM mcp_wake_links WHERE expires_at<?)",
            params![code_hash, old],
        )?;
        db.execute(
            "DELETE FROM mcp_wake_requests WHERE code_hash=? OR code_hash IN (SELECT code_hash FROM mcp_wake_links WHERE expires_at<?)",
            params![code_hash, old],
        )?;
        db.execute("DELETE FROM mcp_wake_links WHERE code_hash=? OR expires_at<?", params![code_hash, old])?;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Hooks and their receipts (hooks.go).

    pub fn get_hook(&self, id: &str) -> Result<Option<Hook>> {
        Ok(self
            .db()
            .query_row(
                "SELECT hook_id, owner_id, machine_id, kind, name, token_hash, sealed_secret, created_at, updated_at FROM mcp_hooks WHERE hook_id=?",
                [id],
                |r| {
                    Ok(Hook {
                        id: r.get(0)?,
                        owner_id: r.get(1)?,
                        machine_id: r.get(2)?,
                        kind: r.get(3)?,
                        name: r.get(4)?,
                        token_hash: r.get(5)?,
                        sealed_secret: r.get(6)?,
                        created_at: r.get(7)?,
                        updated_at: r.get(8)?,
                    })
                },
            )
            .optional()?)
    }

    pub fn put_hook(&self, h: &Hook) -> Result<()> {
        self.db().execute(
            "INSERT INTO mcp_hooks(hook_id, owner_id, machine_id, kind, name, token_hash, sealed_secret, created_at, updated_at)
VALUES(?,?,?,?,?,?,?,?,?) ON CONFLICT(hook_id) DO UPDATE SET kind=excluded.kind, name=excluded.name, token_hash=excluded.token_hash, sealed_secret=excluded.sealed_secret, updated_at=excluded.updated_at",
            params![
                h.id,
                h.owner_id,
                h.machine_id,
                h.kind,
                h.name,
                h.token_hash,
                h.sealed_secret,
                h.created_at,
                h.updated_at
            ],
        )?;
        Ok(())
    }

    /// `DeleteHook`: a hook and its receipts.
    pub fn delete_hook(&self, id: &str) -> Result<()> {
        let db = self.db();
        db.execute("DELETE FROM mcp_hook_receipts WHERE hook_id=?", [id])?;
        db.execute("DELETE FROM mcp_hooks WHERE hook_id=?", [id])?;
        Ok(())
    }

    pub fn list_owner_hooks(&self, owner_id: &str) -> Result<Vec<Hook>> {
        let ids = {
            let db = self.db();
            let mut st = db.prepare("SELECT hook_id FROM mcp_hooks WHERE owner_id=?")?;
            st.query_map([owner_id], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let mut out = Vec::new();
        for id in ids {
            if let Some(h) = self.get_hook(&id)? {
                out.push(h);
            }
        }
        Ok(out)
    }

    fn hook_receipts(&self, q: &str, args: &[&dyn rusqlite::ToSql]) -> Result<Vec<HookReceipt>> {
        let db = self.db();
        let mut st = db.prepare(q)?;
        let rows = st.query_map(args, scan_hook_receipt)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// `FindHookReceipt`: the hook's receipt for key received from since.
    pub fn find_hook_receipt(&self, hook_id: &str, key: &str, since: i64) -> Result<Option<HookReceipt>> {
        let q = format!(
            "SELECT {HOOK_RECEIPT_COLS} FROM mcp_hook_receipts WHERE hook_id=? AND dedupe_key=? AND received_at>=? ORDER BY received_at LIMIT 1"
        );
        Ok(self.hook_receipts(&q, &[&hook_id, &key, &since])?.into_iter().next())
    }

    pub fn get_hook_receipt(&self, hook_id: &str, receipt_id: &str) -> Result<Option<HookReceipt>> {
        let q = format!("SELECT {HOOK_RECEIPT_COLS} FROM mcp_hook_receipts WHERE hook_id=? AND receipt_id=?");
        Ok(self.hook_receipts(&q, &[&hook_id, &receipt_id])?.into_iter().next())
    }

    pub fn add_hook_receipt(&self, r: &HookReceipt) -> Result<()> {
        self.db().execute(
            &format!("INSERT INTO mcp_hook_receipts({HOOK_RECEIPT_COLS}) VALUES(?,?,?,?,?,?,?,?,?)"),
            params![r.hook_id, r.receipt_id, r.key, r.received_at, r.source, r.event, r.summary, r.duplicates, r.test],
        )?;
        Ok(())
    }

    pub fn count_hook_duplicate(&self, hook_id: &str, receipt_id: &str) -> Result<()> {
        self.db().execute(
            "UPDATE mcp_hook_receipts SET duplicates=duplicates+1 WHERE hook_id=? AND receipt_id=?",
            [hook_id, receipt_id],
        )?;
        Ok(())
    }

    /// `ListHookReceipts`: the hook's last receipts, newest first.
    pub fn list_hook_receipts(&self, hook_id: &str, limit: i64) -> Result<Vec<HookReceipt>> {
        let q = format!(
            "SELECT {HOOK_RECEIPT_COLS} FROM mcp_hook_receipts WHERE hook_id=? ORDER BY received_at DESC, receipt_id DESC LIMIT ?"
        );
        self.hook_receipts(&q, &[&hook_id, &limit])
    }

    pub fn prune_hook_receipts(&self, hook_id: &str, before: i64) -> Result<()> {
        self.db()
            .execute("DELETE FROM mcp_hook_receipts WHERE hook_id=? AND received_at<?", params![hook_id, before])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reopens() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("data/mcp.db");
        let s = Store::open(&p).unwrap();
        s.put_client(&Client { id: "c".into(), source: "dcr".into(), ..Default::default() }).unwrap();
        drop(s);
        let s = Store::open(&p).unwrap();
        assert_eq!(s.get_client("c").unwrap().unwrap().source, "dcr");
        assert_eq!(s.get_client("d").unwrap(), None);
        let v: i64 = s.db().pragma_query_value(None, "user_version", |r| r.get(0)).unwrap();
        assert_eq!(v, 1);
    }

    #[test]
    fn tokenless_and_ringing() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(&dir.path().join("mcp.db")).unwrap();
        for (id, created) in [("a", 10), ("b", 20), ("c", 30)] {
            s.put_connection(&Connection {
                id: id.into(),
                state: STATE_ACTIVE.into(),
                created_at: created,
                ..Default::default()
            })
            .unwrap();
        }
        let refresh = |hash: &[u8], conn: &str, expires, revoked| Token {
            hash: hash.to_vec(),
            kind: KIND_REFRESH.into(),
            connection_id: conn.into(),
            expires_at: expires,
            revoked_at: revoked,
            ..Default::default()
        };
        s.put_token(&refresh(b"1", "a", 1000, 0)).unwrap();
        s.put_token(&refresh(b"2", "b", 1000, 5)).unwrap();
        s.put_token(&Token { kind: KIND_ACCESS.into(), ..refresh(b"3", "b", 1000, 0) }).unwrap();
        assert_eq!(s.tokenless_connections(25, 100).unwrap(), ["b"]);
        assert_eq!(s.tokenless_connections(25, 2000).unwrap(), ["a", "b"]);

        let d = |name: &str, broken: &str, rang| Doorbell {
            owner_id: "o".into(),
            inbox: "i".into(),
            name: name.into(),
            broken: broken.into(),
            last_ring_at: rang,
            failures: 2,
            ..Default::default()
        };
        s.put_doorbell(&d("x", "", 50)).unwrap();
        s.put_doorbell(&d("y", "gone", 50)).unwrap();
        s.put_doorbell(&d("z", "", 5)).unwrap();
        let r = s.ringing_doorbells(10).unwrap();
        assert_eq!(r.len(), 1);
        assert_eq!((r[0].name.as_str(), r[0].failures), ("x", 0));
        assert_eq!(s.get_doorbell("o", "i", "x").unwrap().unwrap().failures, 2);
    }

    #[test]
    fn wake_problems() {
        let ps = vec![
            WakeProblem { field: "url".into(), code: "a".into(), message: "m".into() },
            WakeProblem { field: "authorization".into(), code: "b".into(), message: "x & y".into() },
        ];
        let enc = encode_wake_problems(&ps);
        assert_eq!(enc, r#"[{"field":"authorization","code":"b","message":"x \u0026 y"}]"#);
        assert_eq!(decode_wake_problems(&enc), ps[1..]);
        assert_eq!(encode_wake_problems(&ps[..1]), "");
        assert!(decode_wake_problems("{").is_empty());
        assert!(decode_wake_problems("null").is_empty());
    }
}

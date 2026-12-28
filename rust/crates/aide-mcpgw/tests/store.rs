//! The store against the Go gateway's (testdata/mcpdb): each side fills
//! mcp.db from the same fixture, and reads back and changes the databases
//! either side made; what they print must be the same, and so must the
//! tables they make.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use aide_mcpgw::store::{STATE_ACTIVE, STATE_EXPIRED, STATE_REVOKED};
use aide_mcpgw::*;
use serde_json::{Value, json};

fn mcpdb() -> PathBuf {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let bin = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("aide-mcpgw-mcpdb");
        let st = Command::new("go")
            .current_dir(&repo)
            .args(["build", "-o"])
            .arg(&bin)
            .arg("./rust/crates/aide-mcpgw/tests/testdata/mcpdb")
            .status()
            .expect("go is needed for these tests");
        assert!(st.success(), "go build of mcpdb failed");
        bin
    })
    .clone()
}

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/testdata/fixture.json")
}

fn go(args: &[&str], dir: &Path) -> Value {
    let mut c = Command::new(mcpdb());
    c.arg(args[0]);
    if args[0] != "schema" {
        c.arg(fixture_path());
    }
    let out = c.arg(dir).output().unwrap();
    assert!(out.status.success(), "mcpdb {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    if out.stdout.is_empty() { Value::Null } else { serde_json::from_slice(&out.stdout).unwrap() }
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn hex_of(b: &Option<Vec<u8>>) -> Value {
    b.as_ref().map_or(Value::Null, |b| Value::String(hex(b)))
}

fn s(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

fn i(v: &Value) -> i64 {
    v.as_i64().unwrap_or_default()
}

fn aad(what: &str, id: &str) -> Vec<u8> {
    format!("aide-mcpdb\0{what}\0{id}").into_bytes()
}

struct World {
    fx: Value,
    store: Store,
    vault: Vault,
}

impl World {
    fn load(dir: &Path) -> World {
        let fx: Value = serde_json::from_slice(&std::fs::read(fixture_path()).unwrap()).unwrap();
        let store = Store::open(&dir.join("mcp.db")).unwrap();
        let vault = Vault::key_file(&dir.join("mcp-vault.key"), true).unwrap();
        World { fx, store, vault }
    }

    fn owner(&self) -> String {
        s(&self.fx["owner"])
    }

    fn base(&self) -> i64 {
        i(&self.fx["base"])
    }

    fn list(&self, k: &str) -> Vec<Value> {
        self.fx[k].as_array().cloned().unwrap_or_default()
    }

    fn seal(&self, v: &Value, what: &str, id: &str) -> Option<Vec<u8>> {
        v.as_str().map(|p| self.vault.seal(p.as_bytes(), &aad(what, id)).unwrap())
    }

    fn open(&self, b: &Option<Vec<u8>>, what: &str, id: &str) -> Value {
        match b {
            None => Value::Null,
            Some(b) => match self.vault.open(b, &aad(what, id)) {
                Ok(p) => json!({"opened": String::from_utf8(p).unwrap()}),
                Err(e) => json!({"error": e.0}),
            },
        }
    }

    fn doorbell(&self, d: &Value) -> Doorbell {
        let id = format!("{}/{}", s(&d["inbox"]), s(&d["name"]));
        Doorbell {
            owner_id: self.owner(),
            inbox: s(&d["inbox"]),
            name: s(&d["name"]),
            url: s(&d["url"]),
            sealed_auth: self.seal(&d["auth"], "auth", &id),
            sealed_secret: self.seal(&d["secret"], "secret", &id).unwrap(),
            broken: s(&d["broken"]),
            last_ring_at: i(&d["last_ring_at"]),
            last_status: i(&d["last_status"]),
            updated_at: i(&d["updated_at"]),
            failing: s(&d["failing"]),
            fail_step: s(&d["fail_step"]),
            failures: i(&d["failures"]),
        }
    }

    fn receipt(r: &Value) -> HookReceipt {
        HookReceipt {
            hook_id: s(&r["hook_id"]),
            receipt_id: s(&r["receipt_id"]),
            key: s(&r["key"]),
            received_at: i(&r["received_at"]),
            source: s(&r["source"]),
            event: s(&r["event"]),
            summary: s(&r["summary"]),
            duplicates: i(&r["duplicates"]),
            test: r["test"].as_bool().unwrap(),
        }
    }

    fn fill(&self) {
        let st = &self.store;
        for c in self.list("clients") {
            st.put_client(&Client {
                id: s(&c["id"]),
                source: s(&c["source"]),
                name: s(&c["name"]),
                uri: s(&c["uri"]),
                redirect_uris: c["redirect_uris"].as_array().unwrap().iter().map(s).collect(),
                verified: c["verified"].as_bool().unwrap(),
                cache_until: i(&c["cache_until"]),
                created_at: i(&c["created_at"]),
                last_used: i(&c["last_used"]),
            })
            .unwrap();
        }
        for a in self.list("authorizations") {
            st.put_authorization(&Authorization {
                id_hash: unhex(&s(&a["id_hash"])),
                client_id: s(&a["client_id"]),
                redirect_uri: s(&a["redirect_uri"]),
                state: s(&a["state"]),
                code_challenge: s(&a["code_challenge"]),
                resource: s(&a["resource"]),
                account_id: s(&a["account_id"]),
                connection_id: s(&a["connection_id"]),
                created_at: i(&a["created_at"]),
                expires_at: i(&a["expires_at"]),
            })
            .unwrap();
        }
        for c in self.list("connections") {
            let id = s(&c["id"]);
            st.put_connection(&Connection {
                account_id: s(&c["account_id"]),
                account_hint: s(&c["account_hint"]),
                owner_id: s(&c["owner_id"]),
                client_id: s(&c["client_id"]),
                client_name: s(&c["client_name"]),
                state: s(&c["state"]),
                sealed_key: self.seal(&c["sealed_key"], "key", &id),
                grant_id: s(&c["grant_id"]),
                grant: c["grant"].as_str().map(unhex),
                root_chain: c["root_chain"].as_str().map(unhex),
                consent_ua: s(&c["consent_ua"]),
                created_at: i(&c["created_at"]),
                approved_at: i(&c["approved_at"]),
                last_used: i(&c["last_used"]),
                ended_at: i(&c["ended_at"]),
                end_reason: s(&c["end_reason"]),
                id,
            })
            .unwrap();
        }
        for c in self.list("codes") {
            st.put_code(&Code {
                hash: unhex(&s(&c["hash"])),
                connection_id: s(&c["connection_id"]),
                client_id: s(&c["client_id"]),
                redirect_uri: s(&c["redirect_uri"]),
                code_challenge: s(&c["code_challenge"]),
                resource: s(&c["resource"]),
                expires_at: i(&c["expires_at"]),
                used_at: i(&c["used_at"]),
            })
            .unwrap();
        }
        for k in self.list("tokens") {
            st.put_token(&Token {
                hash: unhex(&s(&k["hash"])),
                kind: s(&k["kind"]),
                connection_id: s(&k["connection_id"]),
                client_id: s(&k["client_id"]),
                family_id: s(&k["family_id"]),
                created_at: i(&k["created_at"]),
                expires_at: i(&k["expires_at"]),
                rotated_at: i(&k["rotated_at"]),
                revoked_at: i(&k["revoked_at"]),
            })
            .unwrap();
        }
        for x in self.list("inboxes") {
            let id = s(&x["connection_id"]);
            st.put_inbox(&Inbox {
                sealed_key: self.seal(&x["key"], "inbox", &id).unwrap(),
                registered: s(&x["registered"]),
                updated_at: i(&x["updated_at"]),
                connection_id: id,
            })
            .unwrap();
        }
        for d in self.list("doorbells") {
            st.put_doorbell(&self.doorbell(&d)).unwrap();
        }
        for r in self.list("rings") {
            let d =
                Doorbell { owner_id: self.owner(), inbox: s(&r["inbox"]), name: s(&r["name"]), ..Default::default() };
            let ring = WakeRing {
                at: i(&r["at"]),
                check: r["check"].as_bool().unwrap(),
                as_name: s(&r["as_name"]),
                status: i(&r["status"]),
            };
            st.add_ring(&d, &ring).unwrap();
        }
        for l in self.list("wake_links") {
            let code = s(&l["code_hash"]);
            st.put_wake_link(&WakeLink {
                owner_id: self.owner(),
                inbox: s(&l["inbox"]),
                name: s(&l["name"]),
                expires_at: i(&l["expires_at"]),
                url: s(&l["url"]),
                auth_hint: s(&l["auth_hint"]),
                sealed_auth: self.seal(&l["auth"], "wake-auth", &code),
                sealed_secret: self.seal(&l["secret"], "wake-secret", &code),
                problems: serde_json::from_value(l["problems"].clone()).unwrap(),
                code_hash: code,
            })
            .unwrap();
        }
        for h in self.list("hooks") {
            let id = s(&h["id"]);
            st.put_hook(&Hook {
                owner_id: self.owner(),
                machine_id: s(&h["machine_id"]),
                kind: s(&h["kind"]),
                name: s(&h["name"]),
                token_hash: unhex(&s(&h["token_hash"])),
                sealed_secret: self.seal(&h["secret"], "hook", &id),
                created_at: i(&h["created_at"]),
                updated_at: i(&h["updated_at"]),
                id,
            })
            .unwrap();
        }
        for r in self.list("receipts") {
            st.add_hook_receipt(&Self::receipt(&r)).unwrap();
        }
    }

    // -----------------------------------------------------------------------
    // The dump, as mcpdb prints it.

    fn client(c: Option<Client>) -> Value {
        let Some(c) = c else { return Value::Null };
        json!({"id": c.id, "source": c.source, "name": c.name, "uri": c.uri, "redirect_uris": c.redirect_uris,
            "verified": c.verified, "cache_until": c.cache_until, "created_at": c.created_at, "last_used": c.last_used})
    }

    fn connection(&self, c: Option<Connection>) -> Value {
        let Some(c) = c else { return Value::Null };
        json!({"id": c.id, "account_id": c.account_id, "account_hint": c.account_hint, "owner_id": c.owner_id,
            "client_id": c.client_id, "client_name": c.client_name, "state": c.state, "live": c.live(),
            "sealed_key": self.open(&c.sealed_key, "key", &c.id), "grant_id": c.grant_id, "grant": hex_of(&c.grant),
            "root_chain": hex_of(&c.root_chain), "consent_ua": c.consent_ua, "created_at": c.created_at,
            "approved_at": c.approved_at, "last_used": c.last_used, "ended_at": c.ended_at, "end_reason": c.end_reason})
    }

    fn connections(&self, cs: Vec<Connection>) -> Value {
        Value::Array(cs.into_iter().map(|c| self.connection(Some(c))).collect())
    }

    fn code(c: Option<Code>) -> Value {
        let Some(c) = c else { return Value::Null };
        json!({"hash": hex(&c.hash), "connection_id": c.connection_id, "client_id": c.client_id,
            "redirect_uri": c.redirect_uri, "code_challenge": c.code_challenge, "resource": c.resource,
            "expires_at": c.expires_at, "used_at": c.used_at})
    }

    fn token(k: Option<Token>) -> Value {
        let Some(k) = k else { return Value::Null };
        json!({"hash": hex(&k.hash), "kind": k.kind, "connection_id": k.connection_id, "client_id": k.client_id,
            "family_id": k.family_id, "created_at": k.created_at, "expires_at": k.expires_at,
            "rotated_at": k.rotated_at, "revoked_at": k.revoked_at})
    }

    fn doorbell_view(&self, d: Option<Doorbell>) -> Value {
        let Some(d) = d else { return Value::Null };
        let id = format!("{}/{}", d.inbox, d.name);
        json!({"owner_id": d.owner_id, "inbox": d.inbox, "name": d.name, "url": d.url,
            "auth": self.open(&d.sealed_auth, "auth", &id), "secret": self.open(&Some(d.sealed_secret.clone()), "secret", &id),
            "broken": d.broken, "last_ring_at": d.last_ring_at, "last_status": d.last_status, "updated_at": d.updated_at,
            "failing": d.failing, "fail_step": d.fail_step, "failures": d.failures})
    }

    fn doorbells(&self, ds: Vec<Doorbell>) -> Value {
        Value::Array(ds.into_iter().map(|d| self.doorbell_view(Some(d))).collect())
    }

    fn wake_link(&self, l: Option<WakeLink>) -> Value {
        let Some(l) = l else { return Value::Null };
        json!({"code_hash": l.code_hash, "owner_id": l.owner_id, "inbox": l.inbox, "name": l.name,
            "expires_at": l.expires_at, "url": l.url, "auth_hint": l.auth_hint,
            "auth": self.open(&l.sealed_auth, "wake-auth", &l.code_hash),
            "secret": self.open(&l.sealed_secret, "wake-secret", &l.code_hash), "problems": l.problems
                .iter().map(|p| json!({"field": p.field, "code": p.code, "message": p.message})).collect::<Vec<_>>()})
    }

    fn wake_links(&self, ls: Vec<WakeLink>) -> Value {
        Value::Array(ls.into_iter().map(|l| self.wake_link(Some(l))).collect())
    }

    fn hook(&self, h: Option<Hook>) -> Value {
        let Some(h) = h else { return Value::Null };
        json!({"id": h.id, "owner_id": h.owner_id, "machine_id": h.machine_id, "kind": h.kind, "name": h.name,
            "token_hash": hex(&h.token_hash), "secret": self.open(&h.sealed_secret, "hook", &h.id),
            "created_at": h.created_at, "updated_at": h.updated_at})
    }

    fn receipt_view(r: Option<HookReceipt>) -> Value {
        let Some(r) = r else { return Value::Null };
        json!({"hook_id": r.hook_id, "receipt_id": r.receipt_id, "key": r.key, "received_at": r.received_at,
            "source": r.source, "event": r.event, "summary": r.summary, "duplicates": r.duplicates, "test": r.test})
    }

    fn receipts(rs: Vec<HookReceipt>) -> Value {
        Value::Array(rs.into_iter().map(|r| Self::receipt_view(Some(r))).collect())
    }

    fn dump(&self) -> Value {
        let (st, o, b) = (&self.store, self.owner(), self.base());
        let mut out = serde_json::Map::new();
        let clients = self.list("clients").iter().map(|c| Self::client(st.get_client(&s(&c["id"])).unwrap())).collect();
        out.insert("clients".into(), Value::Array(clients));
        let auths = self
            .list("authorizations")
            .iter()
            .map(|a| match st.get_authorization(&unhex(&s(&a["id_hash"]))).unwrap() {
                None => Value::Null,
                Some(x) => json!({"id_hash": hex(&x.id_hash), "client_id": x.client_id, "redirect_uri": x.redirect_uri,
                    "state": x.state, "code_challenge": x.code_challenge, "resource": x.resource,
                    "account_id": x.account_id, "connection_id": x.connection_id, "created_at": x.created_at,
                    "expires_at": x.expires_at}),
            })
            .collect();
        out.insert("authorizations".into(), Value::Array(auths));
        let conns = self
            .list("connections")
            .iter()
            .map(|c| self.connection(st.get_connection(&s(&c["id"])).unwrap()))
            .collect();
        out.insert("connection_get".into(), Value::Array(conns));
        out.insert(
            "connections_all".into(),
            self.connections(st.list_connections(&ConnectionFilter::default()).unwrap()),
        );
        let live = ConnectionFilter { owner_id: o.clone(), states: vec![STATE_ACTIVE.into()], ..Default::default() };
        out.insert("connections_owner_live".into(), self.connections(st.list_connections(&live).unwrap()));
        let ended = ConnectionFilter {
            account_id: "owner".into(),
            states: vec![STATE_REVOKED.into(), STATE_EXPIRED.into()],
            ..Default::default()
        };
        out.insert("connections_account_ended".into(), self.connections(st.list_connections(&ended).unwrap()));
        let tokens =
            self.list("tokens").iter().map(|k| Self::token(st.get_token(&unhex(&s(&k["hash"]))).unwrap())).collect();
        out.insert("tokens".into(), Value::Array(tokens));
        let inboxes = self
            .list("inboxes")
            .iter()
            .map(|x| match st.get_inbox(&s(&x["connection_id"])).unwrap() {
                None => Value::Null,
                Some(x) => json!({"connection_id": x.connection_id,
                    "key": self.open(&Some(x.sealed_key.clone()), "inbox", &x.connection_id),
                    "registered": x.registered, "updated_at": x.updated_at}),
            })
            .collect();
        out.insert("inboxes".into(), Value::Array(inboxes));
        out.insert("doorbells_owner".into(), self.doorbells(st.list_doorbells(&o, "").unwrap()));
        out.insert("doorbells_cl_1".into(), self.doorbells(st.list_doorbells(&o, "cl_1").unwrap()));
        let mut gets = Vec::new();
        let mut rings = serde_json::Map::new();
        for d in self.list("doorbells") {
            let (inbox, name) = (s(&d["inbox"]), s(&d["name"]));
            gets.push(self.doorbell_view(st.get_doorbell(&o, &inbox, &name).unwrap()));
            let rs = st
                .list_rings(&o, &inbox, &name)
                .unwrap()
                .into_iter()
                .map(|r| json!({"at": r.at, "check": r.check, "as_name": r.as_name, "status": r.status}))
                .collect();
            rings.insert(format!("{inbox}/{name}"), Value::Array(rs));
        }
        out.insert("doorbell_get".into(), Value::Array(gets));
        out.insert("rings".into(), Value::Object(rings));
        out.insert("wake_links_all".into(), self.wake_links(st.list_wake_links(&o, 0).unwrap()));
        out.insert("wake_links_live".into(), self.wake_links(st.list_wake_links(&o, b).unwrap()));
        let links = self
            .list("wake_links")
            .iter()
            .map(|l| self.wake_link(st.get_wake_link(&s(&l["code_hash"])).unwrap()))
            .collect();
        out.insert("wake_link_get".into(), Value::Array(links));
        let hooks = st.list_owner_hooks(&o).unwrap().into_iter().map(|h| self.hook(Some(h))).collect();
        out.insert("hooks_owner".into(), Value::Array(hooks));
        let mut gets = Vec::new();
        let mut rcpts = serde_json::Map::new();
        for h in self.list("hooks") {
            let id = s(&h["id"]);
            gets.push(self.hook(st.get_hook(&id).unwrap()));
            rcpts.insert(id.clone(), Self::receipts(st.list_hook_receipts(&id, 100).unwrap()));
        }
        out.insert("hook_get".into(), Value::Array(gets));
        out.insert("receipts".into(), Value::Object(rcpts));
        out.insert("receipts_hk_1_last".into(), Self::receipts(st.list_hook_receipts("hk_1", 1).unwrap()));
        out.insert("find_receipt".into(), Self::receipt_view(st.find_hook_receipt("hk_1", "d-1", b - 1000).unwrap()));
        out.insert("find_receipt_late".into(), Self::receipt_view(st.find_hook_receipt("hk_1", "d-1", b).unwrap()));
        out.insert("get_receipt".into(), Self::receipt_view(st.get_hook_receipt("hk_1", "r_2").unwrap()));
        out.insert("get_receipt_none".into(), Self::receipt_view(st.get_hook_receipt("hk_2", "r_1").unwrap()));
        Value::Object(out)
    }

    /// mcpdb's ops, change for change.
    fn ops(&self) -> Value {
        let (st, o, b) = (&self.store, self.owner(), self.base());
        let mut out = serde_json::Map::new();
        let use_code = |h: &str, at| {
            let (c, first) = st.use_code(&unhex(h), at).unwrap();
            json!({"code": Self::code(c), "first": first})
        };
        out.insert("use_1".into(), use_code("c0de", b));
        out.insert("use_2".into(), use_code("c0de", b + 5));
        out.insert("use_old".into(), use_code("01d0", b));
        out.insert("use_none".into(), use_code("ffff", b));
        out.insert("rotate_1".into(), json!(st.rotate_token(&unhex("bb01"), b).unwrap()));
        out.insert("rotate_2".into(), json!(st.rotate_token(&unhex("bb01"), b + 1).unwrap()));
        st.revoke_tokens("", "f2", b + 2).unwrap();
        st.revoke_tokens("c1", "", b + 3).unwrap();
        st.revoke_tokens("c1", "", b + 4).unwrap();
        let cl1 = Doorbell { owner_id: o.clone(), inbox: "cl_1".into(), ..Default::default() };
        for n in 1..=7 {
            let r = WakeRing { at: b + n, check: n % 2 == 0, as_name: "ops".into(), status: 200 + n };
            st.add_ring(&cl1, &r).unwrap();
        }
        st.add_ring(&cl1, &WakeRing { at: b + 7, status: 1, ..Default::default() }).unwrap();
        let d1 = st.get_doorbell(&o, "cl_1", "ops").unwrap().unwrap();
        let stale = Doorbell { broken: "stale".into(), failures: 0, updated_at: b, ..d1.clone() };
        st.update_doorbell_health(&stale, b - 999).unwrap();
        let fresh = Doorbell {
            broken: "stopped".into(),
            failing: String::new(),
            fail_step: String::new(),
            failures: 0,
            last_ring_at: b,
            last_status: 403,
            updated_at: b + 1,
            ..d1
        };
        st.update_doorbell_health(&fresh, b - 20).unwrap();
        let d0 = Doorbell {
            failing: "429".into(),
            fail_step: "post".into(),
            failures: 1,
            updated_at: b + 2,
            ..self.doorbell(&self.list("doorbells")[0])
        };
        st.put_doorbell(&d0).unwrap();
        st.delete_doorbell(&o, "cl_2", "").unwrap();
        st.add_hook_receipt(&HookReceipt {
            hook_id: "hk_1".into(),
            receipt_id: "r_9".into(),
            key: "d-9".into(),
            received_at: b + 1,
            source: "github".into(),
            event: "issues".into(),
            summary: "opened".into(),
            ..Default::default()
        })
        .unwrap();
        st.count_hook_duplicate("hk_1", "r_1").unwrap();
        st.count_hook_duplicate("hk_1", "r_1").unwrap();
        st.prune_hook_receipts("hk_1", b - 60).unwrap();
        let c0 = &self.list("clients")[0];
        st.put_client(&Client {
            id: s(&c0["id"]),
            source: "cimd".into(),
            name: "Claude 2".into(),
            uri: s(&c0["uri"]),
            redirect_uris: vec!["https://claude.ai/new".into()],
            verified: false,
            cache_until: b + 2000,
            created_at: 1,
            last_used: b,
        })
        .unwrap();
        let a0 = &self.list("authorizations")[0];
        st.put_authorization(&Authorization {
            id_hash: unhex(&s(&a0["id_hash"])),
            client_id: "ignored".into(),
            account_id: "owner".into(),
            connection_id: "c1".into(),
            created_at: 1,
            expires_at: b + 900_000,
            ..Default::default()
        })
        .unwrap();
        let c3 = st.get_connection("c3").unwrap().unwrap();
        let c3 = Connection { client_name: "Renamed".into(), last_used: b, account_id: "not-changed".into(), ..c3 };
        st.put_connection(&c3).unwrap();
        let inbox = st.get_inbox("c1").unwrap().unwrap();
        st.put_inbox(&Inbox { registered: String::new(), updated_at: b, ..inbox }).unwrap();
        let wall = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
        st.delete_wake_link("w1", wall).unwrap();
        st.sweep(b).unwrap();
        st.delete_hook("hk_2").unwrap();
        st.delete_inbox("nothing").unwrap();
        out.insert("dump".into(), self.dump());
        Value::Object(out)
    }
}

fn schema(dir: &Path) -> Value {
    let db =
        rusqlite::Connection::open_with_flags(dir.join("mcp.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let v: i64 = db.pragma_query_value(None, "user_version", |r| r.get(0)).unwrap();
    let mut st = db.prepare("SELECT type, name, tbl_name, COALESCE(sql, '') FROM sqlite_master ORDER BY name").unwrap();
    let objs: Vec<Value> = st
        .query_map([], |r| {
            Ok(json!({"type": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?,
                "tbl_name": r.get::<_, String>(2)?, "sql": r.get::<_, String>(3)?}))
        })
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    json!({"user_version": v, "objects": objs})
}

/// The JSON the store keeps in columns, as text: Go's encoding/json's.
fn raw_json(dir: &Path) -> Vec<String> {
    let db =
        rusqlite::Connection::open_with_flags(dir.join("mcp.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let mut out = Vec::new();
    for q in [
        "SELECT client_id || ' ' || redirect_uris FROM mcp_clients ORDER BY client_id",
        "SELECT code_hash || ' ' || problems FROM mcp_wake_problems ORDER BY code_hash",
    ] {
        let mut st = db.prepare(q).unwrap();
        out.extend(st.query_map([], |r| r.get::<_, String>(0)).unwrap().map(Result::unwrap));
    }
    out
}

/// The first place two documents differ, for a readable failure.
fn diff(a: &Value, b: &Value, path: &str) -> Option<String> {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            for k in x.keys().chain(y.keys()) {
                let (p, q) = (x.get(k).unwrap_or(&Value::Null), y.get(k).unwrap_or(&Value::Null));
                if let Some(d) = diff(p, q, &format!("{path}.{k}")) {
                    return Some(d);
                }
            }
            None
        }
        (Value::Array(x), Value::Array(y)) if x.len() == y.len() => {
            x.iter().zip(y).enumerate().find_map(|(n, (p, q))| diff(p, q, &format!("{path}[{n}]")))
        }
        _ if a == b => None,
        _ => Some(format!("{path}: {a} vs {b}")),
    }
}

fn same(what: &str, a: &Value, b: &Value) {
    if let Some(d) = diff(a, b, "") {
        panic!("{what}: {d}");
    }
}

#[test]
fn same_as_go() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = |n: &str| tmp.path().join(n);

    // Made and filled by each.
    go(&["fill"], &dir("go"));
    World::load(&dir("rust")).fill();
    let tables = schema(&dir("go"));
    assert_eq!(tables["user_version"], 1);
    assert_eq!(tables["objects"].as_array().unwrap().len(), 33, "{tables}");
    same("tables", &tables, &schema(&dir("rust")));
    let raw = raw_json(&dir("go"));
    assert!(raw.iter().any(|r| r.contains(r#"a=1\u0026b=\u003c2\u003e"#)), "{raw:?}");
    assert_eq!(raw, raw_json(&dir("rust")));

    // Read back by each.
    let want = go(&["dump"], &dir("go"));
    same("rust reading go's", &want, &World::load(&dir("go")).dump());
    same("go reading rust's", &want, &go(&["dump"], &dir("rust")));
    same("rust reading its own", &want, &World::load(&dir("rust")).dump());
    // What the fixture says comes back (sealed and opened, the URI's &).
    assert_eq!(want["connection_get"][0]["sealed_key"], json!({"opened": "client-key-1"}));
    assert_eq!(want["clients"][0]["redirect_uris"][0], "https://claude.ai/api/mcp/auth_callback?a=1&b=<2>");
    assert_eq!(want["clients"][3]["redirect_uris"], json!([]));
    assert_eq!(want["wake_link_get"][0]["problems"].as_array().unwrap().len(), 1);

    // Changed by each, on databases either made.
    for (a, b) in [("go", "go2"), ("rust", "rust2")] {
        std::fs::create_dir_all(dir(b)).unwrap();
        for f in ["mcp.db", "mcp-vault.key"] {
            std::fs::copy(dir(a).join(f), dir(b).join(f)).unwrap();
        }
    }
    let want = go(&["ops"], &dir("go"));
    same("rust changing its own", &want, &World::load(&dir("rust")).ops());
    same("rust changing go's", &want, &World::load(&dir("go2")).ops());
    same("go changing rust's", &want, &go(&["ops"], &dir("rust2")));
    let d = &want["dump"];
    assert_eq!(want["use_1"]["first"], true);
    assert_eq!(want["use_2"]["first"], false);
    assert_eq!(want["use_none"]["code"], Value::Null);
    assert_eq!((&want["rotate_1"], &want["rotate_2"]), (&json!(true), &json!(false)));
    assert_eq!(d["rings"]["cl_1/"].as_array().unwrap().len(), 5);
    assert_eq!(d["doorbell_get"][2], Value::Null);
    assert_eq!(d["doorbell_get"][1]["broken"], "stopped");
    assert_eq!(d["doorbell_get"][0]["failing"], "429");
    assert_eq!(d["clients"][1], Value::Null, "an unused registration is swept");
    assert_eq!(d["connection_get"][1], Value::Null, "a connection ended long ago is swept");
    assert_eq!(d["wake_link_get"][0], Value::Null);
    assert_eq!(d["wake_link_get"][2], Value::Null);
    assert_eq!(d["receipts"]["hk_1"][1]["duplicates"], 2);
}

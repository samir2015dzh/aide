//! aide-owner's data directories: the profiles in one, the words for a broken
//! one, a device's owner from before profiles moved into one, owner.db's
//! tables, and boundary.json, as Go had them (tests/golden).

use std::path::{Path, PathBuf};

use aide_fakes::golden::{Golden, replay};
use aide_identity::{Signer, SoftwareKey, marshal_public_key, owner_id, pb, sign};
use aide_owner::{Config, Device};
use aide_proto::aide::local::v1::{ListMachinesResponse, Machine};
use aide_sqlite::rusqlite;
use buffa::Message;
use serde_json::{Value, json};

/// A directory under the target's, removed after.
fn scratch() -> tempfile::TempDir {
    tempfile::Builder::new().prefix("profiles").tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap()
}

/// The profiles in dir, or why it can't be opened.
fn open(dir: &Path) -> Value {
    let d = match Device::open(Config::new(dir)) {
        Ok(d) => d,
        Err(e) => return json!({"err": aide_owner::text(&e)}),
    };
    let profiles: Vec<Value> = d
        .list_profiles()
        .into_iter()
        .map(|p| {
            json!({"id": p.id, "ownerId": p.owner_id, "relayUrl": p.relay_url, "account": p.account,
                "current": p.current, "signedOut": p.signed_out, "machineOnly": p.machine_only})
        })
        .collect();
    d.close();
    let cur = std::fs::read_to_string(dir.join("current")).unwrap_or_default();
    json!({"err": "", "profiles": profiles, "current": cur.trim()})
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// The tables of the database at path, and its keys and values.
fn tables(path: &Path) -> Value {
    let db = rusqlite::Connection::open(path).unwrap();
    let mut q = db.prepare("SELECT type, name, tbl_name, COALESCE(sql, '') FROM sqlite_master").unwrap();
    let mut master: Vec<(String, Value)> = q
        .query_map([], |r| {
            let (t, n): (String, String) = (r.get(0)?, r.get(1)?);
            Ok((
                format!("{t} {n}"),
                json!({"type": t, "name": n, "tbl": r.get::<_, String>(2)?, "sql": r.get::<_, String>(3)?}),
            ))
        })
        .unwrap()
        .map(Result::unwrap)
        .collect();
    master.sort_by(|a, b| a.0.cmp(&b.0));
    let v: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
    let mut q = db.prepare("SELECT key, value FROM kv").unwrap();
    let kv: serde_json::Map<String, Value> = q
        .query_map([], |r| Ok((r.get::<_, String>(0)?, Value::from(hex(&r.get::<_, Vec<u8>>(1)?)))))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    json!({"master": master.into_iter().map(|m| m.1).collect::<Vec<_>>(), "userVersion": v, "kv": kv})
}

/// A profile to set up, in dir (its owner.db made already).
struct Setup<'a> {
    dir: PathBuf,
    account: &'a str,
    signed_out: bool,
    machine_only: bool,
    brk: &'a str,
}

/// Sets the profile up as an owner's device, breaking `brk`; the owner's id.
fn setup(p: &Setup) -> String {
    let db = rusqlite::Connection::open(p.dir.join("owner.db")).unwrap();
    let set = |k: &str, v: &[u8]| {
        db.execute(
            "INSERT INTO kv(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            rusqlite::params![k, v],
        )
        .unwrap();
    };
    let machines = ListMachinesResponse {
        machines: vec![Machine { machine_id: "m_studio".into(), machine_name: "studio".into(), ..Default::default() }],
        ..Default::default()
    };
    set("account", p.account.as_bytes());
    set("last_machines", &machines.encode_to_vec());
    set("direct_addrs", b"kept before #252");
    set("workflows_v1", b"[]");
    if p.machine_only {
        set("machine_only", b"1");
        return String::new();
    }
    let root = SoftwareKey::generate();
    let spki = marshal_public_key(&root.public());
    let id = owner_id(&spki);
    let rc = pb::RootCert {
        owner_id: id.clone(),
        version: 1,
        root_keys: vec![pb::RootKey {
            public_key: spki.clone(),
            label: "server".into(),
            platform: "server".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let chain = pb::RootChain { certs: vec![sign(&rc, &root).unwrap()], ..Default::default() };
    let dev = SoftwareKey::generate();
    let dc = pb::OwnerDeviceCert {
        owner_id: id.clone(),
        label: "phone".into(),
        device_public_key: marshal_public_key(&dev.public()),
        ..Default::default()
    };
    set("owner_id", id.as_bytes());
    set("relay_url", b"https://relay.example");
    set("root_public_key", if p.brk == "root_key" { b"not a key".as_slice() } else { &spki });
    match p.brk {
        "root_chain" => {}
        "chain_empty" => set("root_chain", b""),
        _ => set("root_chain", &chain.encode_to_vec()),
    }
    set("device_cert", &sign(&dc, &root).unwrap().encode_to_vec());
    if p.signed_out {
        set("signed_out", b"1");
    }
    if p.brk != "device_key" {
        dev.save(&p.dir.join("keys").join("device.key")).unwrap();
    }
    id
}

/// Makes a data directory of profiles ids, the first current.
fn make(dir: &Path, ids: &[&str]) {
    for id in ids {
        std::fs::create_dir_all(dir.join("profiles").join(id)).unwrap();
    }
    std::fs::write(dir.join("current"), ids[0]).unwrap();
    assert_eq!(open(dir)["err"], "");
}

#[test]
fn a_fresh_directory() {
    let tmp = scratch();
    let made = open(tmp.path());
    let id = made["current"].as_str().unwrap().to_string();
    assert_eq!(id.len(), 26, "a ULID: {made}");
    let want = json!({"err": "", "current": id, "profiles": [{"id": id, "ownerId": "", "relayUrl": "", "account": "",
        "current": true, "signedOut": false, "machineOnly": false}]});
    assert_eq!(made, want);
    assert_eq!(open(tmp.path()), made, "opened again, the same");
    // The tables Go made: those of every device from before Rust.
    let db = tables(&tmp.path().join("profiles").join(&id).join("owner.db"));
    assert_eq!(db["userVersion"], 5);
    let mut kept = Golden::open(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/owner_db.jsonl"));
    db["master"].as_array().unwrap().iter().for_each(|m| kept.check(&m["name"], m));
    kept.done();
}

#[test]
fn profiles_set_up() {
    let tmp = scratch();
    let dir = tmp.path().join("data");
    let ids = [
        "01j00000000000000000000001",
        "01j00000000000000000000002",
        "01j00000000000000000000003",
        "01j00000000000000000000004",
    ];
    make(&dir, &ids);
    let p = |i: usize, account, signed_out, machine_only| {
        setup(&Setup { dir: dir.join("profiles").join(ids[i]), account, signed_out, machine_only, brk: "" })
    };
    let (a, b) = (p(0, "Yi", false, false), p(1, "Yi at work", true, false));
    p(2, "studio", false, true);
    let want = json!({"err": "", "current": ids[0], "profiles": [
        {"id": ids[0], "ownerId": a, "relayUrl": "https://relay.example", "account": "Yi", "current": true, "signedOut": false, "machineOnly": false},
        {"id": ids[1], "ownerId": b, "relayUrl": "https://relay.example", "account": "Yi at work", "current": false, "signedOut": true, "machineOnly": false},
        {"id": ids[2], "ownerId": "", "relayUrl": "", "account": "studio", "current": false, "signedOut": false, "machineOnly": true},
    ]});
    assert_eq!(open(&dir), want);
    // load forgets what was retired, and clears the old direct addresses.
    let kv = tables(&dir.join("profiles").join(ids[0]).join("owner.db"));
    assert_eq!(kv["kv"].get("workflows_v1"), None, "{kv}");
    assert_eq!(kv["kv"]["direct_addrs"], "");
    assert_eq!(kv["kv"]["account"], hex(b"Yi"));
    // The empty profile is listed once it is current.
    std::fs::write(dir.join("current"), ids[3]).unwrap();
    let r = open(&dir);
    assert_eq!(r["profiles"].as_array().unwrap().len(), 4, "{r}");
}

#[test]
fn broken_profiles_fail() {
    for brk in ["root_chain", "chain_empty", "root_key", "device_key"] {
        let tmp = scratch();
        let dir = tmp.path().join("data");
        make(&dir, &["01j00000000000000000000001"]);
        let p = Setup {
            dir: dir.join("profiles/01j00000000000000000000001"),
            account: "Yi",
            signed_out: false,
            machine_only: false,
            brk,
        };
        setup(&p);
        let err = open(&dir)["err"].as_str().unwrap().to_string();
        match brk {
            // Bytes that are no key at all: encoding/asn1's words, which
            // aide-identity's gox509 gives too.
            "root_key" => assert!(err.starts_with("asn1: structure error: "), "{err}"),
            "device_key" => {
                assert_eq!(err, format!("open {}: no such file or directory", p.dir.join("keys/device.key").display()))
            }
            // An empty chain is none, as Go read it.
            _ => assert_eq!(err, "owner root chain missing: <nil>", "{brk}"),
        }
    }
}

/// Moves dir's only profile back to where a device kept its owner before
/// profiles, with its machine beside the data directory.
fn unprofile(dir: &Path, id: &str) {
    let p = dir.join("profiles").join(id);
    for name in ["keys", "owner.db", "owner.db-wal", "owner.db-shm"] {
        if p.join(name).exists() {
            std::fs::rename(p.join(name), dir.join(name)).unwrap();
        }
    }
    std::fs::remove_dir_all(dir.join("profiles")).unwrap();
    std::fs::remove_file(dir.join("current")).unwrap();
    std::fs::create_dir(dir.parent().unwrap().join("machine")).unwrap();
}

#[test]
fn owner_from_before_profiles_moves() {
    let tmp = scratch();
    let dir = tmp.path().join("data");
    let id = "01j00000000000000000000001";
    make(&dir, &[id]);
    let owner = setup(&Setup {
        dir: dir.join("profiles").join(id),
        account: "Yi",
        signed_out: false,
        machine_only: false,
        brk: "",
    });
    unprofile(&dir, id);
    let r = open(&dir);
    let id = r["current"].as_str().unwrap();
    let want = json!({"err": "", "current": id, "profiles": [{"id": id, "ownerId": owner, "relayUrl": "https://relay.example",
        "account": "Yi", "current": true, "signedOut": false, "machineOnly": false}]});
    assert_eq!(r, want);
    assert!(!dir.join("owner.db").exists() && !dir.join("keys").exists());
    let p = dir.join("profiles").join(id);
    assert!(p.join("keys/device.key").exists());
    let machine = tmp.path().join("machine");
    assert_eq!(tables(&p.join("owner.db"))["kv"]["machine_dir"], hex(machine.to_string_lossy().as_bytes()));
}

#[test]
fn grant_icons() {
    // Pictures Go's encoders made; the PNG and the JPEG hold a place.
    let png = aide_owner::grant_image(include_bytes!("golden/png128")).unwrap();
    assert!(png.starts_with(b"\x89PNG") && !png.windows(3).any(|w| w == b"GPS"));
    assert!(aide_owner::grant_image(include_bytes!("golden/jpeg96")).unwrap().starts_with(&[0xff, 0xd8]));
    for wrong in [&include_bytes!("golden/png300")[..], include_bytes!("golden/png8")] {
        let e = aide_owner::grant_image(wrong).unwrap_err();
        assert_eq!(aide_owner::text(&e), "the picture must be square, 16 to 256 px");
    }
}

/// boundary.json read as Go read it (encoding/json into its boundaryFile):
/// the rules, or the type error, and identity's check of the rules. The
/// words for what is no JSON at all are the parser's own.
#[test]
fn boundary_files() {
    replay(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/boundary.jsonl"), &[], |case| {
        match aide_owner::parse_boundary(case.as_str().unwrap().as_bytes()) {
            Ok(rules) => {
                let check =
                    aide_identity::check_boundary_rules(&rules).err().map(|e| e.to_string()).unwrap_or_default();
                let rules: Vec<Value> = rules
                    .iter()
                    .map(|x| json!({"category": x.category, "patterns": x.patterns, "recipient_kinds": x.recipient_kinds}))
                    .collect();
                json!({"rules": rules, "check": check})
            }
            Err(e) if e.starts_with("json: cannot unmarshal") || e == "unexpected end of JSON input" => {
                json!({"err": e})
            }
            Err(_) => json!({"err": "not JSON"}),
        }
    });
}

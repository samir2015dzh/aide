//! aide-owner against Go: data directories one side makes, the other reads
//! (the Go helper, `testdata/goowner`, is built from the repository's own
//! internal/owner). Both must list the same profiles, fail on the same
//! broken ones with the same words, move a device's owner from before
//! profiles alike, and leave owner.db with the same schema.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::OnceLock;

use aide_identity::{Signer, SoftwareKey, marshal_public_key, owner_id, pb, sign};
use aide_owner::{Config, Device};
use aide_proto::aide::local::v1::{ListMachinesResponse, Machine};
use aide_sqlite::rusqlite;
use buffa::Message;
use serde_json::{Value, json};

fn helper() -> &'static Path {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let bin = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("aide-owner-goowner");
        let st = Command::new("go")
            .current_dir(&repo)
            .args(["build", "-o"])
            .arg(&bin)
            .arg("./rust/crates/aide-owner/tests/testdata/goowner")
            .status()
            .expect("go build");
        assert!(st.success(), "go build of goowner failed");
        bin
    })
}

/// The Go helper, asked one case at a time.
struct Go {
    child: Child,
    stdin: Option<ChildStdin>,
    out: BufReader<ChildStdout>,
}

impl Go {
    fn new() -> Go {
        let mut child = Command::new(helper()).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("goowner");
        let stdin = child.stdin.take();
        let out = BufReader::new(child.stdout.take().unwrap());
        Go { child, stdin, out }
    }

    fn ask(&mut self, c: Value) -> Value {
        writeln!(self.stdin.as_mut().unwrap(), "{c}").unwrap();
        let mut line = String::new();
        self.out.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line:?}"))
    }

    fn open(&mut self, dir: &Path) -> Value {
        self.ask(json!({"op": "open", "dir": dir}))
    }

    fn db(&mut self, path: &Path) -> Value {
        self.ask(json!({"op": "db", "path": path}))
    }

    fn setup(&mut self, p: &Setup) -> String {
        let a = self.ask(json!({"op": "setup", "path": p.dir.join("owner.db"), "keys": p.dir.join("keys"),
            "account": p.account, "signedOut": p.signed_out, "machineOnly": p.machine_only, "break": p.brk}));
        assert_eq!(a.get("err"), None, "{a}");
        a["ownerId"].as_str().unwrap().to_string()
    }
}

impl Drop for Go {
    fn drop(&mut self) {
        drop(self.stdin.take());
        let _ = self.child.wait();
    }
}

/// A directory under the target's, removed after.
fn scratch() -> tempfile::TempDir {
    tempfile::Builder::new().prefix("goowner").tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap()
}

/// What Go's helper answers for open, as the Rust side reads dir.
fn rust_open(dir: &Path) -> Value {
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

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

/// What Go's helper answers for db, as rusqlite reads path.
fn rust_db(path: &Path) -> Value {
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

/// The Go helper's setup, done by the Rust side.
fn rust_setup(p: &Setup) -> String {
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

#[derive(Clone, Copy, Debug)]
enum Side {
    Rust,
    Go,
}

/// Makes a data directory of profiles ids, the first current, with each
/// owner.db made by the side that opens it first.
fn make(maker: Side, go: &mut Go, dir: &Path, ids: &[&str]) -> Value {
    for id in ids {
        std::fs::create_dir_all(dir.join("profiles").join(id)).unwrap();
    }
    std::fs::write(dir.join("current"), ids[0]).unwrap();
    match maker {
        Side::Rust => rust_open(dir),
        Side::Go => go.open(dir),
    }
}

fn setup(maker: Side, go: &mut Go, p: &Setup) -> String {
    match maker {
        Side::Rust => rust_setup(p),
        Side::Go => go.setup(p),
    }
}

#[test]
fn fresh_directories_read_alike() {
    let mut go = Go::new();
    let tmp = scratch();
    let (d1, d2) = (tmp.path().join("rust"), tmp.path().join("go"));
    let made = rust_open(&d1);
    assert_eq!(made["err"], "");
    let id = made["current"].as_str().unwrap().to_string();
    assert_eq!(id.len(), 26, "a ULID: {made}");
    assert_eq!(
        made["profiles"],
        json!([{"id": id, "ownerId": "", "relayUrl": "", "account": "",
        "current": true, "signedOut": false, "machineOnly": false}])
    );
    assert_eq!(go.open(&d1), made, "Go reading what Rust made");
    assert_eq!(rust_open(&d1), made, "opened again, the same");
    let made = go.open(&d2);
    assert_eq!(rust_open(&d2), made, "Rust reading what Go made");
    let gid = made["current"].as_str().unwrap();

    let (rdb, gdb) = (d1.join("profiles").join(&id).join("owner.db"), d2.join("profiles").join(gid).join("owner.db"));
    let (r, g) = (go.db(&rdb), go.db(&gdb));
    assert_eq!(r["userVersion"], 5);
    assert_eq!((&r["master"], &r["userVersion"]), (&g["master"], &g["userVersion"]), "owner.db's schema");
    assert!(r["master"].as_array().unwrap().len() > 10, "{r}");
    assert_eq!(rust_db(&rdb), r);
    assert_eq!(rust_db(&gdb), g);
}

#[test]
fn profiles_set_up_read_alike() {
    let mut go = Go::new();
    for maker in [Side::Rust, Side::Go] {
        let tmp = scratch();
        let dir = tmp.path().join("data");
        let ids = [
            "01j00000000000000000000001",
            "01j00000000000000000000002",
            "01j00000000000000000000003",
            "01j00000000000000000000004",
        ];
        assert_eq!(make(maker, &mut go, &dir, &ids)["err"], "", "{maker:?}");
        let p = |i: usize, account, signed_out, machine_only| Setup {
            dir: dir.join("profiles").join(ids[i]),
            account,
            signed_out,
            machine_only,
            brk: "",
        };
        let a = setup(maker, &mut go, &p(0, "Yi", false, false));
        let b = setup(maker, &mut go, &p(1, "Yi at work", true, false));
        setup(maker, &mut go, &p(2, "studio", false, true));
        let want = json!({"err": "", "current": ids[0], "profiles": [
            {"id": ids[0], "ownerId": a, "relayUrl": "https://relay.example", "account": "Yi", "current": true, "signedOut": false, "machineOnly": false},
            {"id": ids[1], "ownerId": b, "relayUrl": "https://relay.example", "account": "Yi at work", "current": false, "signedOut": true, "machineOnly": false},
            {"id": ids[2], "ownerId": "", "relayUrl": "", "account": "studio", "current": false, "signedOut": false, "machineOnly": true},
        ]});
        assert_eq!(go.open(&dir), want, "Go, made by {maker:?}");
        assert_eq!(rust_open(&dir), want, "Rust, made by {maker:?}");
        // load forgets what was retired, and clears the old direct
        // addresses, on both sides.
        let db = dir.join("profiles").join(ids[0]).join("owner.db");
        let kv = go.db(&db);
        assert_eq!(rust_db(&db), kv);
        assert_eq!(kv["kv"].get("workflows_v1"), None, "{kv}");
        assert_eq!(kv["kv"]["direct_addrs"], "");
        assert_eq!(kv["kv"]["account"], hex(b"Yi"));
        // The empty profile is listed once it is current.
        std::fs::write(dir.join("current"), ids[3]).unwrap();
        let (g, r) = (go.open(&dir), rust_open(&dir));
        assert_eq!(g, r);
        assert_eq!(g["profiles"].as_array().unwrap().len(), 4, "{g}");
    }
}

#[test]
fn broken_profiles_fail_alike() {
    let mut go = Go::new();
    for maker in [Side::Rust, Side::Go] {
        for brk in ["root_chain", "chain_empty", "root_key", "device_key"] {
            let tmp = scratch();
            let dir = tmp.path().join("data");
            let id = "01j00000000000000000000001";
            assert_eq!(make(maker, &mut go, &dir, &[id])["err"], "");
            let p = Setup {
                dir: dir.join("profiles").join(id),
                account: "Yi",
                signed_out: false,
                machine_only: false,
                brk,
            };
            setup(maker, &mut go, &p);
            let g = go.open(&dir);
            assert_ne!(g["err"], "", "{brk} made by {maker:?}: {g}");
            assert_eq!(rust_open(&dir), g, "{brk} made by {maker:?}");
            if brk == "root_key" {
                // Bytes that are no key at all: encoding/asn1's words,
                // which aide-identity's gox509 gives too.
                assert!(g["err"].as_str().unwrap().starts_with("asn1: structure error: "), "{g}");
                continue;
            }
            let want = match brk {
                "root_chain" => "owner root chain missing: <nil>".to_string(),
                // Go reads an empty value as none.
                "chain_empty" => "owner root chain missing: <nil>".to_string(),
                _ => format!("open {}: no such file or directory", p.dir.join("keys/device.key").display()),
            };
            assert_eq!(g["err"], want);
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

/// A listing with its ids blanked, to compare two that moved alike.
fn shape(v: &Value) -> Value {
    let mut v = v.clone();
    v["current"] = json!("");
    for p in v["profiles"].as_array_mut().unwrap() {
        p["id"] = json!("");
        p["ownerId"] = json!(p["ownerId"].as_str().unwrap().len());
    }
    v
}

#[test]
fn owner_from_before_profiles_moves_alike() {
    let mut go = Go::new();
    for maker in [Side::Rust, Side::Go] {
        let tmp = scratch();
        let mut dirs = Vec::new();
        for side in ["go", "rust"] {
            let dir = tmp.path().join(side).join("data");
            let id = "01j00000000000000000000001";
            make(maker, &mut go, &dir, &[id]);
            setup(
                maker,
                &mut go,
                &Setup {
                    dir: dir.join("profiles").join(id),
                    account: "Yi",
                    signed_out: false,
                    machine_only: false,
                    brk: "",
                },
            );
            unprofile(&dir, id);
            dirs.push(dir);
        }
        let (g, r) = (go.open(&dirs[0]), rust_open(&dirs[1]));
        assert_eq!(g["err"], "", "{g}");
        assert_eq!(shape(&g), shape(&r), "moved by each side, made by {maker:?}");
        assert_eq!(g["profiles"].as_array().unwrap().len(), 1, "{g}");
        assert_eq!(g["profiles"][0]["account"], "Yi");
        // Each reads what the other moved.
        assert_eq!(rust_open(&dirs[0]), g);
        assert_eq!(go.open(&dirs[1]), r);
        for (dir, v) in [(&dirs[0], &g), (&dirs[1], &r)] {
            let p = dir.join("profiles").join(v["current"].as_str().unwrap());
            assert!(!dir.join("owner.db").exists() && !dir.join("keys").exists(), "{}", dir.display());
            assert!(p.join("keys/device.key").exists());
            let kv = go.db(&p.join("owner.db"));
            assert_eq!(rust_db(&p.join("owner.db")), kv);
            let machine = dir.parent().unwrap().join("machine");
            assert_eq!(kv["kv"]["machine_dir"], hex(machine.to_string_lossy().as_bytes()));
        }
    }
}

#[test]
fn grant_icons_of_go_pictures() {
    let mut go = Go::new();
    let pics = go.ask(json!({"op": "images"}));
    let png = unhex(pics["png128"].as_str().unwrap());
    let out = aide_owner::grant_image(&png).unwrap();
    assert!(out.starts_with(b"\x89PNG") && !out.windows(3).any(|w| w == b"GPS"));
    let out = aide_owner::grant_image(&unhex(pics["jpeg96"].as_str().unwrap())).unwrap();
    assert!(out.starts_with(&[0xff, 0xd8]));
    for name in ["png300", "png8"] {
        let e = aide_owner::grant_image(&unhex(pics[name].as_str().unwrap())).unwrap_err();
        assert_eq!(aide_owner::text(&e), "the picture must be square, 16 to 256 px", "{name}");
    }
}

/// boundary.json read as Go's internal/owner reads it (encoding/json into
/// its boundaryFile): the same rules, or the same type error; JSON that is
/// not JSON fails on both (the words of the two parsers' syntax errors
/// differ but at the end, and only reach the log). And identity's check of
/// the rules.
#[test]
fn boundary_files_read_alike() {
    let mut go = Go::new();
    let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
    for case in [
        r#"{"rules":[{"category":"health","patterns":["(?i)diagnos"],"recipient_kinds":["external"]}]}"#,
        r#"{"rules":[]}"#,
        r#"{}"#,
        r#"null"#,
        r#"{"rules":null}"#,
        r#"{"rules":[null]}"#,
        r#"{"RULES":[{"Category":"x","PATTERNS":["a"],"Recipient_Kinds":["agent"]}],"other":1}"#,
        r#"{"rules":[{"category":"x","patterns":["a",null]}]}"#,
        r#"{"rules":[{"category":"x","patterns":["("]}]}"#,
        r#"{"rules":[{"category":"","patterns":["a"]}]}"#,
        r#"{"rules":[{"category":"x","patterns":[]}]}"#,
        r#"{"rules":[{"category":"x","patterns":["a"],"recipient_kinds":["nobody"]}]}"#,
        r#"[]"#,
        r#""rules""#,
        r#"{"rules":{}}"#,
        r#"{"rules":"x"}"#,
        r#"{"rules":[1]}"#,
        r#"{"rules":[{"category":1}]}"#,
        r#"{"rules":[{"category":"x","patterns":"a"}]}"#,
        r#"{"rules":[{"category":"x","patterns":[true]}]}"#,
        r#"{"rules":[{"category":"x","recipient_kinds":{}}]}"#,
        r#"{"rules":[{"category":"x","patterns":["a"]}],"rules":[]}"#,
        r#"{"rules":[{"category":1,"patterns":3}]}"#,
        r#"{"rules":[{"patterns":3,"category":1}]}"#,
        r#"{"rules":[{"category":"x"},{"category":2}]}"#,
        r#"{"RULES":[{"Category":2}]}"#,
        r#"{"rules":[{"category":"x","Category":"y"}]}"#,
        r#"{"rules":[{"Category":"y","category":"x"}]}"#,
        r#"{"rules":[{"category":"x","category":null,"patterns":["a"],"patterns":null}]}"#,
        r#"{"rules":[{"category":"x","patterns":["a",2]}]}"#,
        r#"{"rules":[{"category":"x","patterns":["a"]}],"Rules":[1]}"#,
        "",
        "{",
        "{\"rules\":[}",
        "{\"rules\":[]} x",
    ] {
        let g = go.ask(json!({"op": "boundary", "data": hex(case.as_bytes())}));
        let r = aide_owner::parse_boundary(case.as_bytes());
        if let Some(rules) = g.get("rules") {
            let r = r.unwrap_or_else(|e| panic!("{case}: Go read it, Rust: {e}"));
            let mine: Vec<Value> = r
                .iter()
                .map(|x| json!({"category": x.category, "patterns": x.patterns, "recipient_kinds": x.recipient_kinds}))
                .collect();
            assert_eq!(&Value::from(mine), rules, "{case}");
            let check = aide_identity::check_boundary_rules(&r).err().map(|e| e.to_string()).unwrap_or_default();
            assert_eq!(check, g["check"].as_str().unwrap(), "{case}");
            continue;
        }
        let gerr = g["err"].as_str().unwrap();
        let rerr = r.err().unwrap_or_else(|| panic!("{case}: Go refused it ({gerr}), Rust read it"));
        if gerr.starts_with("json: cannot unmarshal") || gerr == "unexpected end of JSON input" {
            assert_eq!(rerr, gerr, "{case}");
        }
    }
}

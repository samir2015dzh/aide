//! The golden samples shared with pkg/identity (rustgolden_test.go):
//! go.json, made by the Go code, must check here exactly as it did there;
//! rust.json, made here (AIDE_UPDATE_GOLDEN=1), is checked by the Go tests.

use std::path::PathBuf;
use std::time::SystemTime;

use aide_identity::pb::__buffa::oneof::credentials::Subject as CredSubject;
use aide_identity::pb::*;
use aide_identity::*;
use base64::Engine as _;
use buffa::{Message, MessageField};
use buffa_types::google::protobuf::Timestamp;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

mod b64 {
    use super::*;
    pub fn serialize<S: Serializer>(v: &Option<Vec<u8>>, s: S) -> Result<S::Ok, S::Error> {
        match v {
            Some(b) => s.serialize_str(&base64::engine::general_purpose::STANDARD.encode(b)),
            None => s.serialize_none(),
        }
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Vec<u8>>, D::Error> {
        let s: Option<String> = Option::deserialize(d)?;
        s.map(|s| base64::engine::general_purpose::STANDARD.decode(s).map_err(serde::de::Error::custom)).transpose()
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct GKey {
    #[serde(with = "b64")]
    pkcs8: Option<Vec<u8>>,
    #[serde(with = "b64")]
    spki: Option<Vec<u8>>,
    key_id: String,
    owner_id: String,
    machine_id: String,
    client_id: String,
    short: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
struct GCase {
    name: String,
    kind: String,
    #[serde(with = "b64")]
    input: Option<Vec<u8>>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    now: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    arg: String,
    err: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    want: String,
    #[serde(default, with = "b64", skip_serializing_if = "Option::is_none")]
    want_body: Option<Vec<u8>>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
struct GSeal {
    #[serde(with = "b64")]
    private: Option<Vec<u8>>,
    #[serde(with = "b64")]
    public: Option<Vec<u8>>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    inbox: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    id: String,
    #[serde(with = "b64")]
    sealed: Option<Vec<u8>>,
    #[serde(with = "b64")]
    plain: Option<Vec<u8>>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
struct GSigningInput {
    #[serde(rename = "type")]
    typ: String,
    #[serde(with = "b64")]
    body: Option<Vec<u8>>,
    #[serde(with = "b64")]
    input: Option<Vec<u8>>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
struct Golden {
    keys: Vec<GKey>,
    signed_types: std::collections::BTreeMap<String, String>,
    signing_input: GSigningInput,
    owner_id: String,
    #[serde(with = "b64")]
    chain: Option<Vec<u8>>,
    cases: Vec<GCase>,
    message: GSeal,
    notice: GSeal,
}

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden")
}

fn bytes(b: &Option<Vec<u8>>) -> &[u8] {
    b.as_deref().unwrap_or(&[])
}

fn key_of(k: &SoftwareKey) -> GKey {
    let spki = marshal_public_key(&k.public());
    GKey {
        pkcs8: Some(k.to_pkcs8_der()),
        key_id: key_id(&k.public()),
        owner_id: owner_id(&spki),
        machine_id: machine_id(&spki),
        client_id: client_id(&spki),
        short: short_fingerprint(&spki),
        spki: Some(spki),
    }
}

/// An RFC 3339 time as the Go samples write it (`2026-12-01T12:00:00Z`).
fn time(s: &str) -> SystemTime {
    let n = |r: std::ops::Range<usize>| s[r].parse::<i64>().unwrap();
    assert!(s.len() == 20 && s.ends_with('Z'), "time {s:?}");
    let (y, m, d) = (n(0..4), n(5..7), n(8..10));
    // Days since 1970-01-01 (Howard Hinnant's days_from_civil).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let days = era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468;
    let secs = days * 86400 + n(11..13) * 3600 + n(14..16) * 60 + n(17..19);
    SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(secs as u64)
}

/// Runs a case's check as the relay would: (subject id, parsed body, error).
fn check_case(trust: &Trust, c: &GCase) -> (String, Option<Vec<u8>>, String) {
    let now = if c.now.is_empty() { SystemTime::UNIX_EPOCH } else { time(&c.now) };
    let input = bytes(&c.input);
    let err = |e: Error| (String::new(), None, e.to_string());
    if c.kind == "credentials" {
        let cr = Credentials::decode_from_slice(input).unwrap();
        return match trust.clone().verify_credentials(&cr, now) {
            Ok(sub) => (sub.id, None, String::new()),
            Err(e) => err(e),
        };
    }
    if c.kind == "root_chain" {
        let rc = RootChain::decode_from_slice(input).unwrap();
        return match verify_root_chain(&rc, &c.arg) {
            Ok(r) => (String::new(), Some(r.encode_to_vec()), String::new()),
            Err(e) => err(e),
        };
    }
    let s = Signed::decode_from_slice(input).unwrap();
    let body = match c.kind.as_str() {
        "machine_cert" => trust.verify_machine_cert(&s).map(|(m, _)| m.encode_to_vec()),
        "grant" => trust.verify_grant(&s, now).map(|(m, _)| m.encode_to_vec()),
        "device_cert" => trust.verify_device_cert(&s).map(|(m, _)| m.encode_to_vec()),
        "admin_command" => trust.verify_admin_command(&s, &c.arg, now).map(|m| m.encode_to_vec()),
        "erase_order" => trust.verify_erase_order(&s).map(|m| m.encode_to_vec()),
        "erase_ack" => verify_erase_ack(&s, Some(trust)).map(|m| m.encode_to_vec()),
        k => panic!("case {}: unknown kind {k}", c.name),
    };
    match body {
        Ok(b) => (String::new(), Some(b), String::new()),
        Err(e) => err(e),
    }
}

/// Bodies are compared as messages: the two encodings may order fields
/// differently (they don't today, but they may).
fn same_body(kind: &str, a: &[u8], b: &[u8]) -> bool {
    fn eq<M: Message + PartialEq>(a: &[u8], b: &[u8]) -> bool {
        M::decode_from_slice(a).unwrap() == M::decode_from_slice(b).unwrap()
    }
    match kind {
        "root_chain" => eq::<RootCert>(a, b),
        "machine_cert" => eq::<MachineCert>(a, b),
        "grant" => eq::<Grant>(a, b),
        "device_cert" => eq::<OwnerDeviceCert>(a, b),
        "admin_command" => eq::<AdminCommand>(a, b),
        "erase_order" => eq::<EraseOrder>(a, b),
        "erase_ack" => eq::<EraseAck>(a, b),
        _ => a == b,
    }
}

fn check(g: &Golden) {
    for (i, k) in g.keys.iter().enumerate() {
        let key = SoftwareKey::from_pkcs8_der(bytes(&k.pkcs8)).unwrap();
        assert_eq!(&key_of(&key).spki, &k.spki, "key {i}: spki");
        let got = key_of(&key);
        assert_eq!(
            (&got.key_id, &got.owner_id, &got.machine_id, &got.client_id, &got.short),
            (&k.key_id, &k.owner_id, &k.machine_id, &k.client_id, &k.short),
            "key {i}: ids"
        );
        assert_eq!(parse_public_key(bytes(&k.spki)).unwrap(), key.public(), "key {i}: parse");
    }
    for (full, typ) in &g.signed_types {
        assert_eq!(&legacy::signed_type(full), typ, "signed type of {full}");
    }
    assert_eq!(signing_input(&g.signing_input.typ, bytes(&g.signing_input.body)), bytes(&g.signing_input.input));
    let chain = RootChain::decode_from_slice(bytes(&g.chain)).unwrap();
    let trust = Trust::new(g.owner_id.clone());
    assert!(trust.accept_root_chain(&chain).unwrap());
    assert!(!trust.accept_root_chain(&chain).unwrap(), "the same chain again changes nothing");
    let mut failed = Vec::new();
    for c in &g.cases {
        let (want, body, e) = check_case(&trust, c);
        if e != c.err || want != c.want {
            failed.push(format!("case {:?}: got ({want:?}, err {e:?}), want ({:?}, err {:?})", c.name, c.want, c.err));
        } else if let (Some(w), Some(b)) = (&c.want_body, &body)
            && !same_body(&c.kind, w, b)
        {
            failed.push(format!("case {:?}: body differs", c.name));
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
    let m: EraseOrder =
        open_message(bytes(&g.message.private), &g.message.inbox, &g.message.id, bytes(&g.message.sealed)).unwrap();
    assert_eq!(m.encode_to_vec(), bytes(&g.message.plain));
    assert_eq!(inbox_public_key(bytes(&g.message.private)).unwrap(), bytes(&g.message.public));
    assert!(
        open_message::<EraseOrder>(bytes(&g.message.private), &g.message.inbox, "msg-2", bytes(&g.message.sealed))
            .is_err()
    );
    let n: EraseOrder = open_notice(bytes(&g.notice.private), bytes(&g.notice.sealed)).unwrap();
    assert_eq!(n.encode_to_vec(), bytes(&g.notice.plain));
}

#[test]
fn go_golden() {
    let g: Golden = serde_json::from_slice(&std::fs::read(dir().join("go.json")).unwrap()).unwrap();
    check(&g);
}

fn ts(s: &str) -> MessageField<Timestamp, buffa::Inline<Timestamp>> {
    MessageField::some(Timestamp::from(time(s)))
}

fn signed_bytes(s: &Signed) -> Option<Vec<u8>> {
    Some(s.encode_to_vec())
}

/// Makes rust.json: the Go sample's shape, every key, signature and seal
/// this crate's own.
fn make() -> Golden {
    let keys: Vec<SoftwareKey> = (0..5).map(|_| SoftwareKey::generate()).collect();
    let (root1, root2, machine, client, device) = (&keys[0], &keys[1], &keys[2], &keys[3], &keys[4]);
    let spki = |k: &SoftwareKey| marshal_public_key(&k.public());
    let mut g = Golden { keys: keys.iter().map(key_of).collect(), ..Default::default() };
    for full in ["aide.identity.v1.Grant", "aide.identity.v1.RootCert", "google.protobuf.Timestamp"] {
        g.signed_types.insert(full.to_string(), legacy::signed_type(full));
    }
    g.signing_input = GSigningInput {
        typ: message_type::<Grant>(),
        body: Some(vec![0x0a, 0x01, b'o']),
        input: Some(signing_input(&message_type::<Grant>(), &[0x0a, 0x01, b'o'])),
    };
    let owner = owner_id(&spki(root1));
    g.owner_id = owner.clone();
    let at = ts("2026-12-01T08:00:00Z");
    let rk = |k: &SoftwareKey, label: &str| RootKey { public_key: spki(k), label: label.into(), ..Default::default() };
    let cert = |v: u64, ks: Vec<RootKey>| RootCert {
        owner_id: owner.clone(),
        version: v,
        root_keys: ks,
        issued_at: at.clone(),
        ..Default::default()
    };
    let v1 = sign(&cert(1, vec![rk(root1, "first")]), root1).unwrap();
    let v2 = sign(&cert(2, vec![rk(root1, "first"), rk(root2, "second")]), root1).unwrap();
    let v3 = sign(&cert(3, vec![rk(root2, "second")]), root2).unwrap();
    let chain = RootChain { certs: vec![v1.clone(), v2, v3], ..Default::default() };
    g.chain = Some(chain.encode_to_vec());

    let mid = machine_id(&spki(machine));
    let mc = sign(
        &MachineCert {
            owner_id: owner.clone(),
            machine_id: mid.clone(),
            machine_public_key: spki(machine),
            issued_at: at.clone(),
            ..Default::default()
        },
        root2,
    )
    .unwrap();
    let mc_old = sign(
        &MachineCert {
            owner_id: owner.clone(),
            machine_id: mid.clone(),
            machine_public_key: spki(machine),
            ..Default::default()
        },
        root1,
    )
    .unwrap();
    let mut bad = mc.clone();
    *bad.signature.last_mut().unwrap() ^= 1;
    let grant_msg = Grant {
        owner_id: owner.clone(),
        grant_id: "g_1".into(),
        version: 1,
        client_id: client_id(&spki(client)),
        client_public_key: spki(client),
        machine_ids: vec![mid.clone()],
        not_before: ts("2026-12-01T00:00:00Z"),
        expires_at: ts("2026-12-31T00:00:00Z"),
        ..Default::default()
    };
    let grant = sign(&grant_msg, root2).unwrap();
    let dc = sign(
        &OwnerDeviceCert {
            owner_id: owner.clone(),
            device_public_key: spki(device),
            label: "phone".into(),
            ..Default::default()
        },
        root2,
    )
    .unwrap();
    let cmd = sign(
        &AdminCommand {
            owner_id: owner.clone(),
            command_id: "c".into(),
            target_machine_id: mid.clone(),
            expires_at: ts("2026-12-02T00:00:00Z"),
            ..Default::default()
        },
        root2,
    )
    .unwrap();
    let order =
        sign(&EraseOrder { owner_id: owner.clone(), erase_id: "e1".into(), ..Default::default() }, root2).unwrap();
    let ack_m = sign_erase_ack("e1", &mid, None, machine).unwrap();
    let ack_d = sign_erase_ack("e1", &fingerprint(&spki(device)), Some(dc.clone()), device).unwrap();
    let creds = |s: CredSubject| {
        Some(
            Credentials { root_chain: MessageField::some(chain.clone()), subject: Some(s), ..Default::default() }
                .encode_to_vec(),
        )
    };
    let case = |name: &str, kind: &str, input: Option<Vec<u8>>, now: &str, arg: &str| GCase {
        name: name.into(),
        kind: kind.into(),
        input,
        now: now.into(),
        arg: arg.into(),
        ..Default::default()
    };
    let during = "2026-12-15T00:00:00Z";
    g.cases = vec![
        case("chain", "root_chain", g.chain.clone(), "", &owner),
        case("chain other owner", "root_chain", g.chain.clone(), "", "o_x"),
        case("machine cert", "machine_cert", signed_bytes(&mc), "", ""),
        case("machine cert by removed root", "machine_cert", signed_bytes(&mc_old), "", ""),
        case("machine cert bad signature", "machine_cert", signed_bytes(&bad), "", ""),
        case("machine cert as grant", "grant", signed_bytes(&mc), during, ""),
        case("grant", "grant", signed_bytes(&grant), during, ""),
        case("grant expired", "grant", signed_bytes(&grant), "2026-12-31T00:06:00Z", ""),
        case("device cert", "device_cert", signed_bytes(&dc), "", ""),
        case("admin command", "admin_command", signed_bytes(&cmd), "2026-12-01T12:00:00Z", &mid),
        case("erase order", "erase_order", signed_bytes(&order), "", ""),
        case("erase ack machine", "erase_ack", signed_bytes(&ack_m), "", ""),
        case("erase ack device", "erase_ack", signed_bytes(&ack_d), "", ""),
        case("credentials machine", "credentials", creds(CredSubject::MachineCert(Box::new(mc.clone()))), during, ""),
        case("credentials grant", "credentials", creds(CredSubject::Grant(Box::new(grant.clone()))), during, ""),
        case("credentials device", "credentials", creds(CredSubject::DeviceCert(Box::new(dc.clone()))), during, ""),
    ];
    let trust = Trust::new(owner.clone());
    trust.accept_root_chain(&chain).unwrap();
    for c in &mut g.cases {
        let (want, body, e) = check_case(&trust, c);
        (c.want, c.want_body, c.err) = (want, body, e);
    }
    let plain = EraseOrder { owner_id: owner.clone(), erase_id: "sealed".into(), ..Default::default() };
    let (private, public) = new_inbox_key();
    g.message = GSeal {
        sealed: Some(seal_message(&public, &mid, "msg-1", &plain).unwrap()),
        private: Some(private),
        public: Some(public),
        inbox: mid.clone(),
        id: "msg-1".into(),
        plain: Some(plain.encode_to_vec()),
    };
    let (private, public) = new_inbox_key();
    g.notice = GSeal {
        sealed: Some(seal_notice(&public, &plain).unwrap()),
        private: Some(private),
        public: Some(public),
        plain: Some(plain.encode_to_vec()),
        ..Default::default()
    };
    g
}

#[test]
fn rust_golden() {
    let g = make();
    check(&g); // what it made checks here first
    if std::env::var_os("AIDE_UPDATE_GOLDEN").is_some() {
        let mut out = serde_json::to_vec_pretty(&g).unwrap();
        out.push(b'\n');
        std::fs::write(dir().join("rust.json"), out).unwrap();
    }
    if let Ok(b) = std::fs::read(dir().join("rust.json")) {
        check(&serde_json::from_slice(&b).unwrap());
    }
}

#[test]
fn random_codes() {
    let c = random_code(26);
    assert_eq!(c.len(), 26);
    assert!(c.chars().all(|ch| "0123456789ABCDEFGHJKMNPQRSTVWXYZ".contains(ch)), "{c}");
    assert_ne!(random_code(16), random_code(16));
}

#[test]
fn saved_keys_load() {
    let d = std::env::temp_dir().join(format!("aide-identity-{}", random_code(8)));
    let p = d.join("k.pem");
    let k = SoftwareKey::load_or_create(&p).unwrap();
    assert_eq!(SoftwareKey::load_or_create(&p).unwrap().public(), k.public());
    std::fs::remove_dir_all(d).unwrap();
}

//! The post office's golden samples shared with pkg/identity
//! (rustgolden_messages_test.go): go_messages.json, made by the Go code,
//! must check here exactly as it did there; rust_messages.json, made here
//! (AIDE_UPDATE_GOLDEN=1), is checked by the Go tests.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::SystemTime;

use aide_identity::pb::*;
use aide_identity::*;
use base64::Engine as _;
use buffa::{Message, MessageField};
use buffa_types::google::protobuf::Timestamp;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};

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

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
struct GCase {
    name: String,
    kind: String,
    #[serde(with = "b64")]
    input: Option<Vec<u8>>,
    #[serde(default, with = "b64", skip_serializing_if = "Option::is_none")]
    device_cert: Option<Vec<u8>>,
    err: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    want: String,
    #[serde(default, with = "b64", skip_serializing_if = "Option::is_none")]
    want_body: Option<Vec<u8>>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
struct GName {
    #[serde(rename = "in")]
    input: String,
    want: String,
    err: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
struct GPattern {
    pattern: String,
    err: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
struct GBotKey {
    #[serde(rename = "in")]
    input: String,
    want: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
struct GAllowed {
    #[serde(default, with = "b64", skip_serializing_if = "Option::is_none")]
    policy: Option<Vec<u8>>,
    from: String,
    to: String,
    want: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
struct GSame {
    #[serde(with = "b64")]
    a: Option<Vec<u8>>,
    #[serde(with = "b64")]
    b: Option<Vec<u8>>,
    want: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
struct Golden {
    owner_id: String,
    #[serde(with = "b64")]
    chain: Option<Vec<u8>>,
    cases: Vec<GCase>,
    names: Vec<GName>,
    name_blocks: Vec<String>,
    patterns: Vec<GPattern>,
    tiers: BTreeMap<String, String>,
    bot_keys: Vec<GBotKey>,
    bot_allowed: Vec<GAllowed>,
    same_cards: Vec<GSame>,
    quoted: BTreeMap<String, String>,
}

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden")
}

fn bytes(b: &Option<Vec<u8>>) -> &[u8] {
    b.as_deref().unwrap_or(&[])
}

fn summary(c: &ContactInfo) -> String {
    let hex: String = c.inbox_key.iter().map(|b| format!("{b:02x}")).collect();
    [
        c.inbox.as_str(),
        &c.name,
        &c.kind,
        &key_id(&c.key),
        &hex,
        &c.takes_messages,
        &c.tier,
        &c.category,
        &c.category_machine_id,
    ]
    .join("|")
}

/// Runs a case's check as the relay would: (what it gives, body, error).
fn check_case(trust: &Trust, c: &GCase) -> (String, Option<Vec<u8>>, String) {
    let input = bytes(&c.input);
    let err = |e: Error| (String::new(), None, e.to_string());
    match c.kind.as_str() {
        "contact" => {
            return match trust.verify_contact(&Contact::decode_from_slice(input).unwrap()) {
                Ok(info) => (summary(&info), None, String::new()),
                Err(e) => err(e),
            };
        }
        "rules" => {
            let p = BoundaryPolicy::decode_from_slice(input).unwrap();
            let e = check_boundary_rules(&p.rules).err().map(|e| e.to_string()).unwrap_or_default();
            return (String::new(), None, e);
        }
        _ => {}
    }
    let s = Signed::decode_from_slice(input).unwrap();
    let dc = Signed::decode_from_slice(bytes(&c.device_cert)).unwrap();
    let r = match c.kind.as_str() {
        "card" => trust.verify_card(&s, &dc).map(|(m, k)| (key_id(&k), m.encode_to_vec())),
        "boundary" => trust.verify_boundary(&s, &dc).map(|m| (String::new(), m.encode_to_vec())),
        "room_charter" => trust.verify_room_charter(&s, &dc).map(|m| (String::new(), m.encode_to_vec())),
        "bot_directions" => trust.verify_bot_directions(&s, &dc).map(|m| (String::new(), m.encode_to_vec())),
        k => panic!("case {}: unknown kind {k}", c.name),
    };
    match r {
        Ok((want, body)) => (want, Some(body), String::new()),
        Err(e) => err(e),
    }
}

fn same_body(kind: &str, a: &[u8], b: &[u8]) -> bool {
    fn eq<M: Message + PartialEq>(a: &[u8], b: &[u8]) -> bool {
        M::decode_from_slice(a).unwrap() == M::decode_from_slice(b).unwrap()
    }
    match kind {
        "card" => eq::<ContactCard>(a, b),
        "boundary" => eq::<BoundaryPolicy>(a, b),
        "room_charter" => eq::<RoomCharter>(a, b),
        "bot_directions" => eq::<BotDirectionPolicy>(a, b),
        _ => a == b,
    }
}

fn normalized_or_err(s: &str) -> String {
    match normalize_name(s) {
        Ok(n) => n,
        Err(e) => format!("!{e}"),
    }
}

/// For each 4096 runes, the SHA-256 of what normalize_name makes of each
/// alone and after an "e" (surrogates skipped), as Go's nameBlocks.
fn name_blocks() -> Vec<String> {
    (0..=0x10FFFFu32)
        .step_by(4096)
        .map(|start| {
            let mut h = Sha256::new();
            for r in (start..start + 4096).filter_map(char::from_u32) {
                h.update(format!("{}\n{}\n", normalized_or_err(&r.to_string()), normalized_or_err(&format!("e{r}"))));
            }
            h.finalize().iter().map(|b| format!("{b:02x}")).collect()
        })
        .collect()
}

/// Go's `%q`, as the golden quotes it: through a rule's error.
fn quoted(s: &str) -> String {
    let rule = BoundaryRule { category: s.into(), ..Default::default() };
    let e = check_boundary_rules(&[rule]).unwrap_err().to_string();
    let q = e.strip_prefix("rule ").unwrap();
    q[..q.len() - ": a category (at most 100 bytes), 1 to 200 patterns, at most 20 kinds".len()].to_string()
}

fn check(g: &Golden) {
    let chain = RootChain::decode_from_slice(bytes(&g.chain)).unwrap();
    let trust = Trust::new(g.owner_id.clone());
    trust.accept_root_chain(&chain).unwrap();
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
    for n in &g.names {
        let (got, e) = match normalize_name(&n.input) {
            Ok(v) => (v, String::new()),
            Err(e) => (String::new(), e.to_string()),
        };
        if got != n.want || e != n.err {
            failed.push(format!("normalize_name({:?}) = {got:?}, {e:?}; want {:?}, {:?}", n.input, n.want, n.err));
        }
    }
    let blocks = name_blocks();
    for (i, (got, want)) in blocks.iter().zip(&g.name_blocks).enumerate() {
        if got != want {
            failed.push(format!("names of runes {:#x} to {:#x} differ", i * 4096, i * 4096 + 4095));
        }
    }
    assert_eq!(blocks.len(), g.name_blocks.len());
    for p in &g.patterns {
        let e = check_go_regexp(&p.pattern).err().unwrap_or_default();
        if e != p.err {
            failed.push(format!("regexp {:?}: {e:?}, want {:?}", p.pattern, p.err));
        }
    }
    for (takes, want) in &g.tiers {
        if tier_of(takes) != want {
            failed.push(format!("tier_of({takes:?}) = {:?}, want {want:?}", tier_of(takes)));
        }
    }
    for k in &g.bot_keys {
        if normalize_bot_key(&k.input) != k.want {
            failed.push(format!(
                "normalize_bot_key({:?}) = {:?}, want {:?}",
                k.input,
                normalize_bot_key(&k.input),
                k.want
            ));
        }
    }
    for a in &g.bot_allowed {
        let p = a.policy.as_ref().map(|b| BotDirectionPolicy::decode_from_slice(b).unwrap());
        if is_bot_direction_allowed(p.as_ref(), &a.from, &a.to) != a.want {
            failed.push(format!("is_bot_direction_allowed({:?}, {:?}) != {}", a.from, a.to, a.want));
        }
    }
    for (i, s) in g.same_cards.iter().enumerate() {
        let (a, b) = (
            ContactCard::decode_from_slice(bytes(&s.a)).unwrap(),
            ContactCard::decode_from_slice(bytes(&s.b)).unwrap(),
        );
        if same_card(&a, &b) != s.want {
            failed.push(format!("same card {i}: want {}", s.want));
        }
    }
    for (s, want) in &g.quoted {
        if &quoted(s) != want {
            failed.push(format!("%q of {s:?}: {}, want {want}", quoted(s)));
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

#[test]
fn go_messages_golden() {
    let g: Golden = serde_json::from_slice(&std::fs::read(dir().join("go_messages.json")).unwrap()).unwrap();
    check(&g);
}

fn spki(k: &SoftwareKey) -> Vec<u8> {
    marshal_public_key(&k.public())
}

/// Makes rust_messages.json: the Go sample's shape, its keys and
/// signatures this crate's own, its answers what this crate says.
fn make() -> Golden {
    let (root, device, client, machine, stranger) = (
        SoftwareKey::generate(),
        SoftwareKey::generate(),
        SoftwareKey::generate(),
        SoftwareKey::generate(),
        SoftwareKey::generate(),
    );
    let owner = owner_id(&spki(&root));
    let at: MessageField<Timestamp, buffa::Inline<Timestamp>> =
        MessageField::some(Timestamp::from(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_796_112_000)));
    let rc = RootCert {
        owner_id: owner.clone(),
        version: 1,
        issued_at: at.clone(),
        root_keys: vec![RootKey { public_key: spki(&root), label: "first".into(), ..Default::default() }],
        ..Default::default()
    };
    let chain = RootChain { certs: vec![sign(&rc, &root).unwrap()], ..Default::default() };
    let dc = sign(
        &OwnerDeviceCert {
            owner_id: owner.clone(),
            device_public_key: spki(&device),
            label: "phone".into(),
            issued_at: at.clone(),
            ..Default::default()
        },
        &root,
    )
    .unwrap();
    let cid = client_id(&spki(&client));
    let card_msg = ContactCard {
        owner_id: owner.clone(),
        client_id: cid.clone(),
        client_public_key: spki(&client),
        name: "周报 bot".into(),
        kind: "mcp".into(),
        issued_at: at.clone(),
        category: "personal".into(),
        ..Default::default()
    };
    let card = sign(&card_msg, &device).unwrap();
    let forged = sign(&card_msg, &stranger).unwrap();
    let mid = machine_id(&spki(&machine));
    let mc = sign(
        &MachineCert {
            owner_id: owner.clone(),
            machine_id: mid.clone(),
            machine_public_key: spki(&machine),
            ..Default::default()
        },
        &root,
    )
    .unwrap();
    let (_, inbox_pub) = new_inbox_key();
    let enc = |s: &Signed| Some(s.encode_to_vec());
    let contact = |c: Contact| Some(c.encode_to_vec());
    let dcb = enc(&dc);
    let case = |name: &str, kind: &str, input: Option<Vec<u8>>, dc: Option<Vec<u8>>| GCase {
        name: name.into(),
        kind: kind.into(),
        input,
        device_cert: dc,
        ..Default::default()
    };
    let boundary = |rules: Vec<BoundaryRule>, owner: &str| {
        enc(&sign(
            &BoundaryPolicy { owner_id: owner.into(), rules, issued_at: at.clone(), ..Default::default() },
            &device,
        )
        .unwrap())
    };
    let rule = |cat: &str, pats: &[&str]| BoundaryRule {
        category: cat.into(),
        patterns: pats.iter().map(|p| p.to_string()).collect(),
        ..Default::default()
    };
    let dirs = |from: &str, to: &str| BotDirectionPolicy {
        owner_id: owner.clone(),
        issued_at: at.clone(),
        disabled: vec![BotDirection { from_bot_key: from.into(), to_bot_key: to.into(), ..Default::default() }],
        ..Default::default()
    };
    let rules_of = |rules: Vec<BoundaryRule>| Some(BoundaryPolicy { rules, ..Default::default() }.encode_to_vec());
    let mut g = Golden { owner_id: owner.clone(), chain: Some(chain.encode_to_vec()), ..Default::default() };
    g.cases = vec![
        case("card", "card", enc(&card), dcb.clone()),
        case("card forged", "card", enc(&forged), dcb.clone()),
        case(
            "contact card",
            "contact",
            contact(Contact {
                card: MessageField::some(card.clone()),
                device_cert: MessageField::some(dc.clone()),
                registration: MessageField::some(sign_registration(&client, &owner, &cid, &inbox_pub, "wait").unwrap()),
                ..Default::default()
            }),
            None,
        ),
        case(
            "contact machine",
            "contact",
            contact(Contact {
                machine_cert: MessageField::some(mc.clone()),
                registration: MessageField::some(
                    sign_registration(&machine, &owner, &mid, &inbox_pub, "session").unwrap(),
                ),
                ..Default::default()
            }),
            None,
        ),
        case(
            "contact registration by another key",
            "contact",
            contact(Contact {
                machine_cert: MessageField::some(mc.clone()),
                registration: MessageField::some(
                    sign_registration(&stranger, &owner, &mid, &inbox_pub, "session").unwrap(),
                ),
                ..Default::default()
            }),
            None,
        ),
        case("contact empty", "contact", contact(Contact::default()), None),
        case("boundary", "boundary", boundary(vec![rule("秘密", &[r"(?i)\bkey\b", "密码"])], &owner), dcb.clone()),
        case("boundary wrong owner", "boundary", boundary(vec![], "o_x"), dcb.clone()),
        case("boundary bad pattern", "boundary", boundary(vec![rule("a\u{0}b", &["x{2}{3}"])], &owner), dcb.clone()),
        case("rules bad class", "rules", rules_of(vec![rule("c", &[r"[[:nope:]]"])]), None),
        case("rules no category", "rules", rules_of(vec![rule("", &["x"])]), None),
        case(
            "room charter",
            "room_charter",
            enc(&sign(
                &RoomCharter {
                    owner_id: owner.clone(),
                    room_id: "room_9".into(),
                    host_machine_id: mid.clone(),
                    ..Default::default()
                },
                &device,
            )
            .unwrap()),
            dcb.clone(),
        ),
        case(
            "room charter no host",
            "room_charter",
            enc(&sign(
                &RoomCharter { owner_id: owner.clone(), room_id: "room_9".into(), ..Default::default() },
                &device,
            )
            .unwrap()),
            dcb.clone(),
        ),
        case("bot directions", "bot_directions", enc(&sign(&dirs("c_a", "m:m/x"), &device).unwrap()), dcb.clone()),
        case("bot directions empty key", "bot_directions", enc(&sign(&dirs("c_a", "\u{3000}"), &device).unwrap()), dcb),
        case("bot directions by root", "bot_directions", enc(&sign(&dirs("c_a", "c_b"), &root).unwrap()), enc(&dc)),
    ];
    let trust = Trust::new(owner.clone());
    trust.accept_root_chain(&chain).unwrap();
    for c in &mut g.cases {
        (c.want, c.want_body, c.err) = check_case(&trust, c);
    }
    for input in ["Bot Ⅳ", "ﬀ_Ｔeam", "Ǆ", "", "x".repeat(41).as_str(), "\u{1F600}"] {
        let (want, err) = match normalize_name(input) {
            Ok(v) => (v, String::new()),
            Err(e) => (String::new(), e.to_string()),
        };
        g.names.push(GName { input: input.into(), want, err });
    }
    g.name_blocks = name_blocks();
    for p in
        [r"a+b", r"(?i:x)|y{2,3}", r"\p{Cyrillic}", r"[\d-]", r"x{3}{4}", r"(?P<1>x)", r"\k", r"(?:(?:x{5}){5}){41}"]
    {
        g.patterns.push(GPattern { pattern: p.into(), err: check_go_regexp(p).err().unwrap_or_default() });
    }
    for takes in ["session", "hook", "poll", "x"] {
        g.tiers.insert(takes.into(), tier_of(takes).into());
    }
    for k in ["c_q", "c_q/n", "m:m/a", " ", "z"] {
        g.bot_keys.push(GBotKey { input: k.into(), want: normalize_bot_key(k) });
    }
    let pol = dirs("c_a/x", "c_b").encode_to_vec();
    for (from, to) in [("c_a/x", "c_b/y"), ("c_a/y", "c_b"), ("c_a", "c_b")] {
        let p = BotDirectionPolicy::decode_from_slice(&pol).unwrap();
        g.bot_allowed.push(GAllowed {
            policy: Some(pol.clone()),
            from: from.into(),
            to: to.into(),
            want: is_bot_direction_allowed(Some(&p), from, to),
        });
    }
    let mut renamed = card_msg.clone();
    renamed.name = "x".into();
    let mut later = card_msg.clone();
    later.issued_at = MessageField::some(Timestamp::from(SystemTime::now()));
    for b in [&card_msg, &renamed, &later] {
        g.same_cards.push(GSame {
            a: Some(card_msg.encode_to_vec()),
            b: Some(b.encode_to_vec()),
            want: same_card(&card_msg, b),
        });
    }
    for s in ["plain", "\u{2029}\u{ad}é", "\u{1b}\u{7f}"] {
        g.quoted.insert(s.into(), quoted(s));
    }
    g
}

#[test]
fn rust_messages_golden() {
    let g = make();
    check(&g);
    if std::env::var_os("AIDE_UPDATE_GOLDEN").is_some() {
        let mut out = serde_json::to_vec_pretty(&g).unwrap();
        out.push(b'\n');
        std::fs::write(dir().join("rust_messages.json"), out).unwrap();
    }
    if let Ok(b) = std::fs::read(dir().join("rust_messages.json")) {
        check(&serde_json::from_slice(&b).unwrap());
    }
}

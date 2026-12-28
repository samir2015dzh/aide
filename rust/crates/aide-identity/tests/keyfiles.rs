//! Key files as Go reads and writes them: each case goes to the Go helper
//! (`testdata/gokeys`, built from the repository's pkg/identity) and to
//! the Rust port. PEM blocks, PKCS#8 documents (valid ones of each kind Go
//! reads, and broken ones) and key files on disk, written by either side
//! and read by the other, must give the same keys and the same errors.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::OnceLock;

use aide_identity::gox509::{Pkcs8Key, parse_pkcs8_private_key};
use aide_identity::{Signer, SoftwareKey, gopem, marshal_public_key, random_code};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use serde_json::{Value, json};

struct Go {
    _child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Go {
    fn start() -> Go {
        // Built once for all the tests, which run at once: on Windows a
        // program running cannot be written over.
        static BIN: OnceLock<PathBuf> = OnceLock::new();
        let bin = BIN.get_or_init(|| {
            let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
            let bin = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
                .join(format!("aide-identity-gokeys{}", std::env::consts::EXE_SUFFIX));
            let st = Command::new("go")
                .current_dir(&repo)
                .args(["build", "-o"])
                .arg(&bin)
                .arg("./rust/crates/aide-identity/tests/testdata/gokeys")
                .status()
                .expect("go build");
            assert!(st.success(), "go build of gokeys failed");
            bin
        });
        let mut child = Command::new(bin).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("gokeys");
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Go { _child: child, stdin, stdout }
    }

    fn ask(&mut self, c: Value) -> Value {
        writeln!(self.stdin, "{c}").unwrap();
        self.stdin.flush().unwrap();
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    fn make(&mut self, alg: &str) -> Vec<u8> {
        B64.decode(self.ask(json!({"fn": "gen", "alg": alg})).as_str().unwrap()).unwrap()
    }
}

fn b64(b: &[u8]) -> String {
    B64.encode(b)
}

/// A DER element.
fn der(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    let n = content.len();
    if n < 0x80 {
        out.push(n as u8);
    } else {
        let len: Vec<u8> = n.to_be_bytes().iter().copied().skip_while(|&b| b == 0).collect();
        out.push(0x80 | len.len() as u8);
        out.extend(len);
    }
    out.extend_from_slice(content);
    out
}

fn cat(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

const OID_EC: &[u8] = &[0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
const OID_P256: &[u8] = &[0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
const OID_P384: &[u8] = &[0x06, 0x05, 0x2b, 0x81, 0x04, 0x00, 0x22];

/// A PKCS#8 EC document: the algorithm's parameters and the SEC1 inside.
fn pkcs8_ec(params: &[u8], sec1: &[u8]) -> Vec<u8> {
    der(0x30, &cat(&[&[2, 1, 0], &der(0x30, &cat(&[OID_EC, params])), &der(0x04, sec1)]))
}

/// A SEC1 ECPrivateKey with version, scalar and optional fields.
fn sec1(version: &[u8], d: &[u8], extra: &[u8]) -> Vec<u8> {
    der(0x30, &cat(&[&der(0x02, version), &der(0x04, d), extra]))
}

fn rust_pkcs8(d: &[u8]) -> Value {
    match parse_pkcs8_private_key(d) {
        Err(e) => json!({"err": e}),
        Ok(Pkcs8Key::Other) => json!({"other": true}),
        Ok(Pkcs8Key::P256(s)) => json!({"scalar": b64(&s)}),
    }
}

#[test]
fn pkcs8_as_go() {
    let mut go = Go::start();
    let p256 = go.make("p256");
    let k = SoftwareKey::from_pkcs8_der(&p256).unwrap();
    // The scalar Go put in the document: 30 81 87, the version, the
    // algorithm, 04 6d, then the SEC1 30 6b 02 01 01 04 20 <d>.
    assert_eq!(p256[29..36], [0x30, 0x6b, 2, 1, 1, 4, 0x20]);
    let d: Vec<u8> = p256[36..68].to_vec();
    let n: Vec<u8> = hex("ffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551");
    let mut cases: Vec<Vec<u8>> = vec![
        p256.clone(),
        k.to_pkcs8_der(),
        go.make("p384"),
        go.make("p224"),
        go.make("rsa"),
        go.make("ed25519"),
        go.make("x25519"),
        go.make("sec1"),
        go.make("pkcs1"),
        // P-256 in ways Go reads too, or refuses.
        pkcs8_ec(OID_P256, &sec1(&[1], &d, &[])),
        pkcs8_ec(&[], &sec1(&[1], &d, &der(0xa0, OID_P256))),
        pkcs8_ec(&[0x05, 0x00], &sec1(&[1], &d, &der(0xa0, OID_P256))),
        pkcs8_ec(&[], &sec1(&[1], &d, &[])),
        pkcs8_ec(OID_P384, &sec1(&[1], &d, &[])),
        pkcs8_ec(&[0x06, 0x03, 0x2b, 0x06, 0x01], &sec1(&[1], &d, &[])),
        pkcs8_ec(OID_P256, &sec1(&[2], &d, &[])),
        pkcs8_ec(OID_P256, &sec1(&[0], &d, &[])),
        pkcs8_ec(OID_P256, &sec1(&[1], &cat(&[&[0, 0], &d]), &[])),
        pkcs8_ec(OID_P256, &sec1(&[1], &cat(&[&[1], &d]), &[])),
        pkcs8_ec(OID_P256, &sec1(&[1], &d[1..], &[])),
        pkcs8_ec(OID_P256, &sec1(&[1], &[], &[])),
        pkcs8_ec(OID_P256, &sec1(&[1], &[0; 32], &[])),
        pkcs8_ec(OID_P256, &sec1(&[1], &n, &[])),
        pkcs8_ec(OID_P256, &sec1(&[1], &[0xff; 32], &[])),
        pkcs8_ec(OID_P256, &sec1(&[1], &d, &der(0xa1, &der(0x03, &[0, 4, 1, 2])))),
        pkcs8_ec(OID_P256, &sec1(&[1], &d, &der(0xa1, &der(0x03, &[9, 1])))),
        pkcs8_ec(OID_P256, &sec1(&[1], &d, &der(0xa0, &der(0x02, &[1])))),
        pkcs8_ec(OID_P256, &der(0x30, &[2, 1, 1])),
        pkcs8_ec(OID_P256, &p256),
        pkcs8_ec(OID_P256, b"junk"),
        // Trailing bytes, extra elements, attributes.
        cat(&[&p256, &[0, 0]]),
        der(0x30, &cat(&[&p256[3..], &der(0xa0, &[])])),
        // Other algorithms, as Go names or refuses them.
        der(
            0x30,
            &cat(&[
                &[2, 1, 0],
                &der(0x30, &[0x06, 0x03, 0x2b, 0x65, 0x70, 0x05, 0x00]),
                &der(0x04, &der(0x04, &[0; 32])),
            ]),
        ),
        der(0x30, &cat(&[&[2, 1, 0], &der(0x30, &[0x06, 0x03, 0x2b, 0x65, 0x70]), &der(0x04, &der(0x04, &[0; 31]))])),
        der(0x30, &cat(&[&[2, 1, 0], &der(0x30, &[0x06, 0x03, 0x2b, 0x65, 0x70]), &der(0x04, b"\x02\x01")])),
        der(0x30, &cat(&[&[2, 1, 0], &der(0x30, &[0x06, 0x03, 0x2b, 0x65, 0x6e]), &der(0x04, &der(0x04, &[0; 16]))])),
        der(
            0x30,
            &cat(&[
                &[2, 1, 0],
                &der(0x30, &[0x06, 0x09, 0x60, 0x86, 0x48, 1, 0x65, 3, 4, 3, 0x11]),
                &der(0x04, &cat(&[&[0x80, 32], &[7; 32]])),
            ]),
        ),
        der(
            0x30,
            &cat(&[
                &[2, 1, 0],
                &der(0x30, &[0x06, 0x09, 0x60, 0x86, 0x48, 1, 0x65, 3, 4, 3, 0x12]),
                &der(0x04, &[0x04, 1, 1]),
            ]),
        ),
        der(
            0x30,
            &cat(&[
                &[2, 1, 0],
                &der(0x30, &[0x06, 0x09, 0x60, 0x86, 0x48, 1, 0x65, 3, 4, 3, 0x13]),
                &der(0x04, &[0x30, 0]),
            ]),
        ),
        der(
            0x30,
            &cat(&[
                &[2, 1, 0],
                &der(0x30, &[0x06, 0x09, 0x60, 0x86, 0x48, 1, 0x65, 3, 4, 3, 0x11]),
                &der(0x04, &[0x81]),
            ]),
        ),
        der(
            0x30,
            &cat(&[
                &[2, 1, 0],
                &der(0x30, &[0x06, 0x09, 0x60, 0x86, 0x48, 1, 0x65, 3, 4, 3, 0x11]),
                &der(0x04, &[0x80, 31, 0]),
            ]),
        ),
        der(
            0x30,
            &cat(&[&[2, 1, 0], &der(0x30, &[0x06, 0x09, 0x60, 0x86, 0x48, 1, 0x65, 3, 4, 3, 0x11]), &der(0x04, &[])]),
        ),
        der(0x30, &cat(&[&[2, 1, 0], &der(0x30, &[0x06, 0x03, 0x2a, 0x03, 0x04]), &der(0x04, &[])])),
        der(
            0x30,
            &cat(&[
                &[2, 1, 0],
                &der(0x30, &[0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 1]),
                &der(0x04, b"no"),
            ]),
        ),
        der(
            0x30,
            &cat(&[
                &[2, 1, 0],
                &der(0x30, &[0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 1]),
                &der(0x04, &der(0x30, &[2, 1, 2, 2, 1, 1, 2, 1, 3, 2, 1, 1, 2, 1, 1, 2, 1, 1])),
            ]),
        ),
        der(
            0x30,
            &cat(&[
                &[2, 1, 0],
                &der(0x30, &[0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 1]),
                &der(0x04, &der(0x30, &[2, 1, 0, 2, 1, 0, 2, 1, 3, 2, 1, 1, 2, 1, 1, 2, 1, 1])),
            ]),
        ),
        der(
            0x30,
            &cat(&[
                &[2, 1, 0],
                &der(0x30, &[0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 1]),
                &der(0x04, &cat(&[&der(0x30, &[2, 1, 0, 2, 1, 1, 2, 1, 3, 2, 1, 1, 2, 1, 1, 2, 1, 1]), &[0]])),
            ]),
        ),
    ];
    for h in [
        "",
        "00",
        "30",
        "3000",
        "300100",
        "3003020100",
        "30030201",
        "3080",
        "308100",
        "30820001",
        "0201",
        "04020000",
        "300602010004010000",
        "3006020100300100",
        "30050201000400",
        "3007020100300004",
        "300a02010030050603550403",
        "300d020100300806062a8648ce3d02010400",
        "3005020100040000",
        "30060201000400ff",
        "30090202000130000400",
        "3009020180300004000000",
        "300b02090100000000000000003000",
        "3008020100300306018004",
        "300802010030030600",
        "300c020100300706058fffffff7f0400",
        "300e02010030090607ffffffffff7f010400",
        "3f1f00",
        "1f0100",
        "bf8101",
        "300902010030040602290004000102",
        "300a020100300406022900040030",
    ] {
        cases.push(hex(h));
    }
    let mut bad = Vec::new();
    for c in &cases {
        let want = go.ask(json!({"fn": "pkcs8", "data": b64(c)}));
        let got = rust_pkcs8(c);
        if got != want {
            bad.push(format!("{}\n  go:   {want}\n  rust: {got}", hex_of(c)));
        }
    }
    assert!(bad.is_empty(), "{} of {} differ:\n{}", bad.len(), cases.len(), bad.join("\n"));
    // What Rust writes is what Go writes, for the same key.
    assert_eq!(SoftwareKey::from_pkcs8_der(&p256).unwrap().to_pkcs8_der(), p256);
}

fn rust_pkix(d: &[u8]) -> Value {
    match aide_identity::parse_public_key(d) {
        Err(e) => json!({"err": e.to_string()}),
        Ok(k) => json!({"pub": b64(&marshal_public_key(&k))}),
    }
}

/// A PKIX SubjectPublicKeyInfo: the algorithm and the key's bit string.
fn spki(algo: &[u8], bits: &[u8]) -> Vec<u8> {
    der(0x30, &cat(&[&der(0x30, algo), &der(0x03, bits)]))
}

#[test]
fn pkix_as_go() {
    let mut go = Go::start();
    let pubs: Vec<Vec<u8>> = ["p256", "p384", "p224", "rsa", "ed25519", "x25519"]
        .iter()
        .map(|alg| {
            let k = go.make(alg);
            B64.decode(go.ask(json!({"fn": "pubOf", "data": b64(&k)})).as_str().unwrap()).unwrap()
        })
        .collect();
    let p256 = &pubs[0];
    // The P-256 key's point, and the curve's prime as a coordinate.
    let point = &p256[p256.len() - 65..];
    let prime = hex("ffffffff00000001000000000000000000000000ffffffffffffffffffffffff");
    let ec = cat(&[OID_EC, OID_P256]);
    let mut cases: Vec<Vec<u8>> = pubs.clone();
    cases.extend([
        Vec::new(),
        b"junk".to_vec(),
        cat(&[p256, &[0]]),
        p256[..p256.len() - 1].to_vec(),
        spki(&ec, &cat(&[&[0], point])),
        spki(&ec, &cat(&[&[1], point])),
        spki(&ec, &cat(&[&[0], &point[..64]])),
        spki(&ec, &cat(&[&[0, 2], &point[1..33]])),
        spki(&ec, &cat(&[&[0, 4], &prime, &point[33..]])),
        spki(&ec, &cat(&[&[0, 4], &point[1..33], &[0; 32]])),
        spki(&ec, &[0]),
        spki(&ec, &[]),
        spki(OID_EC, &cat(&[&[0], point])),
        spki(&cat(&[OID_EC, &[0x05, 0x00]]), &cat(&[&[0], point])),
        spki(&cat(&[OID_EC, OID_P384]), &cat(&[&[0], point])),
        spki(&cat(&[OID_EC, &[0x06, 0x03, 0x2b, 0x06, 0x01]]), &cat(&[&[0], point])),
        spki(&[0x06, 0x03, 0x2b, 0x06, 0x01], &cat(&[&[0], point])),
        spki(&[0x06, 0x03, 0x2b, 0x65, 0x70], &[0, 1, 2]),
        spki(&cat(&[&[0x06, 0x03, 0x2b, 0x65, 0x70], &[0x05, 0x00]]), &[0; 33]),
        spki(&[0x06, 0x03, 0x2b, 0x65, 0x6e], &[0; 5]),
        spki(&[0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01], &[0; 5]),
        spki(&[0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01, 0x05, 0x00], &[0, 0x30, 0]),
        spki(&[0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01, 0x05, 0x00], &[0, 0x30, 3, 2, 1, 0]),
        spki(
            &[0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01, 0x05, 0x00],
            &[0, 0x30, 6, 2, 1, 5, 2, 1, 0],
        ),
        spki(&[0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x03, 0x11], &[0; 9]),
        spki(&[0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x38, 0x04, 0x01], &[0, 2, 1, 1]),
        spki(
            &[0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x38, 0x04, 0x01, 0x30, 9, 2, 1, 1, 2, 1, 1, 2, 1, 0],
            &[0, 2, 1, 1],
        ),
        der(0x30, &cat(&[&der(0x02, &[5]), &der(0x02, &[3])])),
        der(0x30, &cat(&[&der(0x30, &ec), &der(0x03, &[9, 1])])),
        der(0x30, &cat(&[&der(0x30, &ec), &der(0x04, point)])),
        der(0x31, &[]),
    ]);
    let mut bad = Vec::new();
    for c in &cases {
        let want = go.ask(json!({"fn": "pkix", "data": b64(c)}));
        let got = rust_pkix(c);
        if got != want {
            bad.push(format!("{}\n  go:   {want}\n  rust: {got}", hex_of(c)));
        }
    }
    assert!(bad.is_empty(), "{} of {} differ:\n{}", bad.len(), cases.len(), bad.join("\n"));
}

fn hex(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

fn hex_of(b: &[u8]) -> String {
    b.iter().map(|c| format!("{c:02x}")).collect()
}

fn rust_pem(data: &[u8]) -> Value {
    match gopem::decode(data) {
        None => json!({"found": false}),
        Some((b, rest)) => {
            json!({"found": true, "type": b.typ, "headers": b.headers, "bytes": b64(&b.bytes), "rest": b64(rest)})
        }
    }
}

#[test]
fn pem_as_go() {
    let mut go = Go::start();
    let body = "MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQg";
    let cases: Vec<String> = vec![
        format!("-----BEGIN PRIVATE KEY-----\n{body}\n-----END PRIVATE KEY-----\n"),
        format!("junk\n-----BEGIN PRIVATE KEY-----\n{body}\n-----END PRIVATE KEY-----\nmore"),
        format!("junk -----BEGIN PRIVATE KEY-----\n{body}\n-----END PRIVATE KEY-----\n"),
        format!("-----BEGIN PRIVATE KEY-----\r\n{body}\r\n-----END PRIVATE KEY-----\r\n"),
        format!("-----BEGIN X-----  \n {body} \t\n-----END X-----   \nrest"),
        format!("-----BEGIN X-----\nProc-Type: 4,ENCRYPTED\nDEK-Info: AES\n\n{body}\n-----END X-----\n"),
        "-----BEGIN X-----\nA: b\n-----END X-----\n".into(),
        format!("-----BEGIN X-----\n{body}\n-----END Y-----\n"),
        format!("-----BEGIN X-----\n{body}\n-----END X-----junk\n"),
        format!("-----BEGIN X-----\n{body}\n-----END X----\n"),
        format!("-----BEGIN X-----\n{body}\n"),
        format!("-----BEGIN X\n{body}\n-----END X-----\n"),
        "-----BEGIN X-----\n-----END X-----\n".into(),
        "-----BEGIN X-----\n\n-----END X-----\n".into(),
        "-----BEGIN X-----\nAAA\n-----END X-----\n".into(),
        "-----BEGIN X-----\nAA==\n-----END X-----\n".into(),
        "-----BEGIN X-----\nAA=\n=\n-----END X-----\n".into(),
        "-----BEGIN X-----\nAA==AA==\n-----END X-----\n".into(),
        "-----BEGIN X-----\nAAB=\n-----END X-----\n".into(),
        "-----BEGIN X-----\nA===\n-----END X-----\n".into(),
        "-----BEGIN X-----\nAB\rCD\n-----END X-----\n".into(),
        "-----BEGIN X-----\n!!!!\n-----END X-----\n-----BEGIN Y-----\nAAAA\n-----END Y-----\n".into(),
        "-----BEGIN X-----\nAAAA\n-----END X-----\n-----BEGIN Y-----\nBBBB\n-----END Y-----\n".into(),
        "-----BEGIN X-----".into(),
        "-----BEGIN X-----\n-----END X-----".into(),
        "-----BEGIN -----\nAAAA\n-----END -----\n".into(),
        "".into(),
        "no pem here".into(),
        "\n-----END X-----\n".into(),
    ];
    let mut bad = Vec::new();
    for c in &cases {
        let want = go.ask(json!({"fn": "pem", "data": b64(c.as_bytes())}));
        let got = rust_pem(c.as_bytes());
        if got != want {
            bad.push(format!("{c:?}\n  go:   {want}\n  rust: {got}"));
        }
    }
    assert!(bad.is_empty(), "{} of {} differ:\n{}", bad.len(), cases.len(), bad.join("\n"));
    let k = SoftwareKey::generate();
    let pem = gopem::encode("PRIVATE KEY", &k.to_pkcs8_der());
    assert_eq!(gopem::decode(&pem).unwrap().0.bytes, k.to_pkcs8_der());
}

fn pub_hex(k: &SoftwareKey) -> String {
    b64(&marshal_public_key(&k.public()))
}

fn rust_load(p: &Path, create: bool) -> Value {
    let r = if create { SoftwareKey::load_or_create(p) } else { SoftwareKey::load(p) };
    match r {
        Ok(k) => json!({"err": "", "pub": pub_hex(&k)}),
        Err(e) => json!({"err": e.to_string(), "pub": null}),
    }
}

#[cfg(unix)]
fn mode(p: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).unwrap().permissions().mode() & 0o777
}

#[test]
fn key_files_cross() {
    let mut go = Go::start();
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("keyfiles-{}", random_code(8)));
    std::fs::create_dir_all(&root).unwrap();
    let s = |p: &Path| p.to_string_lossy().into_owned();

    // The same key saved by each, in folders each makes.
    let der = go.make("p256");
    let k = SoftwareKey::from_pkcs8_der(&der).unwrap();
    let (gp, rp) = (root.join("go/a/b/key.pem"), root.join("rust/a/b/key.pem"));
    assert_eq!(go.ask(json!({"fn": "save", "path": s(&gp), "data": b64(&der)})), json!({"err": ""}));
    k.save(&rp).unwrap();
    assert_eq!(std::fs::read(&gp).unwrap(), std::fs::read(&rp).unwrap());
    #[cfg(unix)]
    {
        assert_eq!(mode(&rp), mode(&gp));
        assert_eq!(mode(&rp), 0o600);
        for d in ["a", "a/b"] {
            assert_eq!(mode(&root.join("rust").join(d)), mode(&root.join("go").join(d)), "{d}");
        }
    }
    assert!(!root.join("rust/a/b/key.pem.tmp").exists());
    // Each reads the other's.
    assert_eq!(rust_load(&gp, false)["pub"], json!(pub_hex(&k)));
    assert_eq!(go.ask(json!({"fn": "load", "path": s(&rp)}))["pub"], json!(pub_hex(&k)));

    // Made where there is none, then read by the other.
    let (gc, rc) = (root.join("go/new/key.pem"), root.join("rust/new/key.pem"));
    let g = go.ask(json!({"fn": "loadOrCreate", "path": s(&gc)}));
    assert_eq!(rust_load(&gc, true)["pub"], g["pub"]);
    let r = rust_load(&rc, true);
    assert_eq!(go.ask(json!({"fn": "loadOrCreate", "path": s(&rc)}))["pub"], r["pub"]);

    // Files Go and Rust refuse alike.
    let write = |name: &str, data: &[u8]| {
        let p = root.join(name);
        std::fs::write(&p, data).unwrap();
        p
    };
    let other = |alg: &str, go: &mut Go| String::from_utf8(gopem::encode("PRIVATE KEY", &go.make(alg))).unwrap();
    let rsa = other("rsa", &mut go);
    let p384 = other("p384", &mut go);
    let sec1 = String::from_utf8(gopem::encode("EC PRIVATE KEY", &go.make("sec1"))).unwrap();
    let other_type = String::from_utf8(gopem::encode("CERTIFICATE", &der)).unwrap();
    let paths = vec![
        root.join("missing.pem"),
        root.join("nodir/missing.pem"),
        root.join("go"),
        write("empty.pem", b""),
        write("garbage.pem", b"not a key"),
        write("rsa.pem", rsa.as_bytes()),
        write("p384.pem", p384.as_bytes()),
        write("sec1.pem", sec1.as_bytes()),
        write("type.pem", other_type.as_bytes()),
        write("junk.pem", b"-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n"),
        root.join("empty.pem/key.pem"),
    ];
    let mut bad = Vec::new();
    for p in &paths {
        for create in [false, true] {
            let mut want = go.ask(json!({"fn": if create { "loadOrCreate" } else { "load" }, "path": s(p)}));
            // LoadOrCreateKey gives the key it made with the error saving it
            // (on Windows, a file where a folder should be is "not found",
            // so one is made), and every caller drops it: only the error is
            // seen, as Rust's Result gives it.
            if want["err"] != "" {
                want["pub"] = Value::Null;
            }
            let got = rust_load(p, create);
            if got != want {
                bad.push(format!("{} create={create}\n  go:   {want}\n  rust: {got}", s(p)));
            }
        }
    }
    // Saving where it can't be.
    std::fs::create_dir_all(root.join("go/dir.pem")).unwrap();
    std::fs::create_dir_all(root.join("dir.pem")).unwrap();
    for p in [root.join("empty.pem/key.pem"), root.join("empty.pem/x/key.pem"), root.join("dir.pem")] {
        let want = go.ask(json!({"fn": "save", "path": s(&p), "data": b64(&der)}));
        let got = json!({"err": k.save(&p).err().map(|e| e.to_string()).unwrap_or_default()});
        if got != want {
            bad.push(format!("save {}\n  go:   {want}\n  rust: {got}", s(&p)));
        }
    }
    std::fs::remove_dir_all(&root).unwrap();
    assert!(bad.is_empty(), "{} differ:\n{}", bad.len(), bad.join("\n"));
}

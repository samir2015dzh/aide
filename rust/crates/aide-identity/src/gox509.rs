//! Go's `x509.ParsePKCS8PrivateKey` (crypto/x509, Go 1.27), with what it
//! needs of encoding/asn1's `Unmarshal`: which keys Go reads from a PKCS#8
//! file, and its error texts word for word. What it gives back is all Aide
//! asks of a key: a P-256 scalar, or that the key is another one.
//!
//! Not ported: the RSA checks after the parse (`rsa.PrivateKey.Validate`),
//! and the scalar checks of P-224, P-384 and P-521 keys; such keys are
//! "another key" here where Go may refuse them.

/// What a PKCS#8 file held, as Go read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pkcs8Key {
    /// A P-256 key: its scalar.
    P256([u8; 32]),
    /// A key Go reads but Aide does not take (RSA, Ed25519, X25519, ML-DSA,
    /// another curve).
    Other,
}

// ---- encoding/asn1, as far as these structures go ----

fn structural(msg: impl std::fmt::Display) -> String {
    format!("asn1: structure error: {msg}")
}

fn syntax(msg: impl std::fmt::Display) -> String {
    format!("asn1: syntax error: {msg}")
}

/// `tagAndLength`.
#[derive(Clone, Copy)]
struct TagLen {
    class: u8,
    tag: i64,
    length: i64,
    compound: bool,
}

impl std::fmt::Display for TagLen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{{class:{} tag:{} length:{} isCompound:{}}}", self.class, self.tag, self.length, self.compound)
    }
}

/// `parseBase128Int`.
fn base128(b: &[u8], mut off: usize) -> Result<(i64, usize), String> {
    let mut ret: i64 = 0;
    let mut shifted = 0;
    while off < b.len() {
        if shifted == 5 {
            return Err(structural("base 128 integer too large"));
        }
        ret <<= 7;
        let c = b[off];
        if shifted == 0 && c == 0x80 {
            return Err(syntax("integer is not minimally encoded"));
        }
        ret |= (c & 0x7f) as i64;
        off += 1;
        if c & 0x80 == 0 {
            if ret > i32::MAX as i64 {
                return Err(structural("base 128 integer too large"));
            }
            return Ok((ret, off));
        }
        shifted += 1;
    }
    Err(syntax("truncated base 128 integer"))
}

/// `parseTagAndLength`.
fn tag_len(b: &[u8], mut off: usize) -> Result<(TagLen, usize), String> {
    if off >= b.len() {
        return Err("asn1: internal error in parseTagAndLength".into());
    }
    let c = b[off];
    off += 1;
    let mut t = TagLen { class: c >> 6, compound: c & 0x20 == 0x20, tag: (c & 0x1f) as i64, length: 0 };
    if t.tag == 0x1f {
        (t.tag, off) = base128(b, off)?;
        if t.tag < 0x1f {
            return Err(syntax("non-minimal tag"));
        }
    }
    if off >= b.len() {
        return Err(syntax("truncated tag or length"));
    }
    let c = b[off];
    off += 1;
    if c & 0x80 == 0 {
        t.length = (c & 0x7f) as i64;
    } else {
        let n = (c & 0x7f) as usize;
        if n == 0 {
            return Err(syntax("indefinite length found (not DER)"));
        }
        for _ in 0..n {
            if off >= b.len() {
                return Err(syntax("truncated tag or length"));
            }
            let c = b[off];
            off += 1;
            if t.length >= 1 << 23 {
                return Err(structural("length too large"));
            }
            t.length = t.length << 8 | c as i64;
            if t.length == 0 {
                return Err(structural("superfluous leading zeros in length"));
            }
        }
        if t.length < 0x80 {
            return Err(structural("non-minimal length"));
        }
    }
    Ok((t, off))
}

/// `checkInteger`.
fn check_integer(b: &[u8]) -> Result<(), String> {
    if b.is_empty() {
        return Err(structural("empty integer"));
    }
    if b.len() > 1 && (b[0] == 0 && b[1] & 0x80 == 0 || b[0] == 0xff && b[1] & 0x80 == 0x80) {
        return Err(structural("integer not minimally-encoded"));
    }
    Ok(())
}

/// `parseInt64`.
fn parse_int64(b: &[u8]) -> Result<i64, String> {
    check_integer(b)?;
    if b.len() > 8 {
        return Err(structural("integer too large"));
    }
    let mut r: i64 = 0;
    for &c in b {
        r = r << 8 | c as i64;
    }
    let sh = 64 - 8 * b.len() as u32;
    Ok(if sh == 64 { r } else { (r << sh) >> sh })
}

/// `parseObjectIdentifier`.
fn parse_oid(b: &[u8]) -> Result<Vec<i64>, String> {
    if b.is_empty() {
        return Err(syntax("zero length OBJECT IDENTIFIER"));
    }
    let (v, mut off) = base128(b, 0)?;
    let mut s = if v < 80 { vec![v / 40, v % 40] } else { vec![2, v - 80] };
    while off < b.len() {
        let (v, o) = base128(b, off)?;
        s.push(v);
        off = o;
    }
    Ok(s)
}

/// `parseBitString`, and `BitString.RightAlign` of what it read.
fn check_bit_string(b: &[u8]) -> Result<Vec<u8>, String> {
    if b.is_empty() {
        return Err(syntax("zero length BIT STRING"));
    }
    let pad = b[0];
    if pad > 7 || b.len() == 1 && pad > 0 || b[b.len() - 1] & ((1u16 << pad) - 1) as u8 != 0 {
        return Err(syntax("invalid padding bits in BIT STRING"));
    }
    let data = &b[1..];
    if pad == 0 || data.is_empty() {
        return Ok(data.to_vec());
    }
    let mut out = vec![0u8; data.len()];
    out[0] = data[0] >> pad;
    for i in 1..data.len() {
        out[i] = data[i - 1] << (8 - pad) | data[i] >> pad;
    }
    Ok(out)
}

/// The Go types of the structures read.
#[derive(Clone, Copy)]
enum Ty {
    Int,
    BigInt,
    Bytes,
    Oid,
    BitString,
    RawValue,
    Struct(&'static str, &'static [Field]),
    SliceOf(&'static Ty),
}

impl Ty {
    /// `reflect.Type.Name()`.
    fn name(&self) -> &'static str {
        match self {
            Ty::Int => "int",
            Ty::Oid => "ObjectIdentifier",
            Ty::BitString => "BitString",
            Ty::RawValue => "RawValue",
            Ty::Struct(n, _) => n,
            Ty::BigInt | Ty::Bytes | Ty::SliceOf(_) => "",
        }
    }

    /// `getUniversalType`: (matchAny, tag, compound).
    fn universal(&self) -> (bool, i64, bool) {
        match self {
            Ty::Int | Ty::BigInt => (false, 2, false),
            Ty::Bytes => (false, 4, false),
            Ty::Oid => (false, 6, false),
            Ty::BitString => (false, 3, false),
            Ty::RawValue => (true, 0, false),
            Ty::Struct(..) | Ty::SliceOf(_) => (false, 16, true),
        }
    }
}

/// `fieldParameters`, as far as these structures set them.
#[derive(Clone, Copy, Default)]
struct Params {
    optional: bool,
    explicit: bool,
    tag: Option<i64>,
    omit_empty: bool,
}

impl std::fmt::Display for Params {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Go prints the tag's pointer, never the same; a tagged field is
        // optional here, so a mismatch never prints it.
        let tag = if self.tag.is_some() { "0xc000000000" } else { "<nil>" };
        write!(
            f,
            "{{optional:{} explicit:{} application:false private:false defaultValue:<nil> tag:{tag} stringType:0 timeType:0 set:false omitEmpty:{}}}",
            self.optional, self.explicit, self.omit_empty
        )
    }
}

#[derive(Clone, Copy)]
struct Field(Ty, Params);

const NONE: Params = Params { optional: false, explicit: false, tag: None, omit_empty: false };
const OPT: Params = Params { optional: true, ..NONE };

/// What a field held.
#[derive(Debug, Clone)]
enum Val {
    Absent,
    Int(i64),
    /// A big integer's sign (-1, 0, 1).
    BigSign(i8),
    Bytes(Vec<u8>),
    Oid(Vec<i64>),
    /// A bit string, right-aligned.
    Bits(Vec<u8>),
    /// A RawValue's FullBytes.
    Raw(Vec<u8>),
    Seq(Vec<Val>),
}

/// `parseField`.
fn parse_field(ty: &Ty, b: &[u8], init: usize, p: Params) -> Result<(usize, Val), String> {
    let mut off = init;
    if off == b.len() {
        return if p.optional { Ok((off, Val::Absent)) } else { Err(syntax("sequence truncated")) };
    }
    let (mut t, o) = tag_len(b, off)?;
    off = o;
    if p.explicit {
        if off == b.len() {
            return Err(structural("explicit tag has no child"));
        }
        if t.class == 2 && Some(t.tag) == p.tag && (t.length == 0 || t.compound) {
            if t.length > 0 {
                (t, off) = tag_len(b, off)?;
            } else {
                return Err(structural("zero length explicit tag was not an asn1.Flag"));
            }
        } else if p.optional {
            return Ok((init, Val::Absent));
        } else {
            return Err(structural("explicitly tagged member didn't match"));
        }
    }
    let (match_any, universal, compound) = ty.universal();
    let (mut want_class, mut want_tag, mut match_any_class_and_tag) = (0u8, universal, match_any);
    if !p.explicit
        && let Some(tag) = p.tag
    {
        want_class = 2;
        want_tag = tag;
        match_any_class_and_tag = false;
    }
    if !match_any_class_and_tag && (t.class != want_class || t.tag != want_tag) || !match_any && t.compound != compound
    {
        if p.optional {
            return Ok((init, Val::Absent));
        }
        return Err(structural(format!("tags don't match ({want_tag} vs {t}) {p} {} @{off}", ty.name())));
    }
    let end = off as i64 + t.length;
    if end < off as i64 || end > b.len() as i64 {
        return Err(syntax("data truncated"));
    }
    let inner = &b[off..end as usize];
    off = end as usize;
    let v = match ty {
        Ty::RawValue => Val::Raw(b[init..off].to_vec()),
        Ty::Oid => Val::Oid(parse_oid(inner)?),
        Ty::BitString => Val::Bits(check_bit_string(inner)?),
        Ty::BigInt => {
            check_integer(inner)?;
            Val::BigSign(if inner[0] & 0x80 != 0 {
                -1
            } else if inner.iter().all(|&c| c == 0) {
                0
            } else {
                1
            })
        }
        Ty::Int => Val::Int(parse_int64(inner)?),
        Ty::Bytes => Val::Bytes(inner.to_vec()),
        Ty::Struct(_, fields) => {
            let mut vals = Vec::with_capacity(fields.len());
            let mut io = 0;
            for Field(fty, fp) in fields.iter() {
                let (o, v) = parse_field(fty, inner, io, *fp)?;
                io = o;
                vals.push(v);
            }
            Val::Seq(vals)
        }
        Ty::SliceOf(elem) => Val::Seq(parse_sequence_of(inner, elem)?),
    };
    Ok((off, v))
}

/// `parseSequenceOf`.
fn parse_sequence_of(b: &[u8], elem: &Ty) -> Result<Vec<Val>, String> {
    let (match_any, want_tag, compound) = elem.universal();
    let mut n = 0;
    let mut off = 0;
    while off < b.len() {
        let (mut t, o) = tag_len(b, off)?;
        off = o;
        match t.tag {
            22 | 27 | 20 | 12 | 18 | 30 => t.tag = 19,
            24 | 23 => t.tag = 23,
            _ => {}
        }
        if !match_any && (t.class != 0 || t.compound != compound || t.tag != want_tag) {
            return Err(structural("sequence tag mismatch"));
        }
        let end = off as i64 + t.length;
        if end < off as i64 || end > b.len() as i64 {
            return Err(syntax("truncated sequence"));
        }
        off = end as usize;
        n += 1;
    }
    let mut out = Vec::with_capacity(n);
    let mut off = 0;
    for _ in 0..n {
        let (o, v) = parse_field(elem, b, off, NONE)?;
        off = o;
        out.push(v);
    }
    Ok(out)
}

/// `asn1.Unmarshal`: what it read, and the rest.
fn unmarshal<'a>(b: &'a [u8], ty: &Ty) -> Result<(Val, &'a [u8]), String> {
    let (off, v) = parse_field(ty, b, 0, NONE)?;
    Ok((v, &b[off..]))
}

// ---- the structures ----

const ALGORITHM_IDENTIFIER: Ty = Ty::Struct("AlgorithmIdentifier", &[Field(Ty::Oid, NONE), Field(Ty::RawValue, OPT)]);
const PKCS8: Ty =
    Ty::Struct("pkcs8", &[Field(Ty::Int, NONE), Field(ALGORITHM_IDENTIFIER, NONE), Field(Ty::Bytes, NONE)]);
const EC_PRIVATE_KEY: Ty = Ty::Struct(
    "ecPrivateKey",
    &[
        Field(Ty::Int, NONE),
        Field(Ty::Bytes, NONE),
        Field(Ty::Oid, Params { optional: true, explicit: true, tag: Some(0), omit_empty: false }),
        Field(Ty::BitString, Params { optional: true, explicit: true, tag: Some(1), omit_empty: false }),
    ],
);
const ADDITIONAL_PRIME: Ty =
    Ty::Struct("pkcs1AdditionalRSAPrime", &[Field(Ty::BigInt, NONE), Field(Ty::BigInt, NONE), Field(Ty::BigInt, NONE)]);
const PKCS1: Ty = Ty::Struct(
    "pkcs1PrivateKey",
    &[
        Field(Ty::Int, NONE),
        Field(Ty::BigInt, NONE),
        Field(Ty::Int, NONE),
        Field(Ty::BigInt, NONE),
        Field(Ty::BigInt, NONE),
        Field(Ty::BigInt, NONE),
        Field(Ty::BigInt, OPT),
        Field(Ty::BigInt, OPT),
        Field(Ty::BigInt, OPT),
        Field(Ty::SliceOf(&ADDITIONAL_PRIME), Params { optional: true, explicit: false, tag: None, omit_empty: true }),
    ],
);

const OID_RSA: &[i64] = &[1, 2, 840, 113549, 1, 1, 1];
const OID_ECDSA: &[i64] = &[1, 2, 840, 10045, 2, 1];
const OID_ED25519: &[i64] = &[1, 3, 101, 112];
const OID_X25519: &[i64] = &[1, 3, 101, 110];
const OID_MLDSA: [&[i64]; 3] =
    [&[2, 16, 840, 1, 101, 3, 4, 3, 17], &[2, 16, 840, 1, 101, 3, 4, 3, 18], &[2, 16, 840, 1, 101, 3, 4, 3, 19]];
const OID_P224: &[i64] = &[1, 3, 132, 0, 33];
const OID_P256: &[i64] = &[1, 2, 840, 10045, 3, 1, 7];
const OID_P384: &[i64] = &[1, 3, 132, 0, 34];
const OID_P521: &[i64] = &[1, 3, 132, 0, 35];

/// P-256's order.
const P256_N: [u8; 32] = [
    0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xbc, 0xe6, 0xfa,
    0xad, 0xa7, 0x17, 0x9e, 0x84, 0xf3, 0xb9, 0xca, 0xc2, 0xfc, 0x63, 0x25, 0x51,
];

const USE_EC: &str = "x509: failed to parse private key (use ParseECPrivateKey instead for this key format)";
const USE_PKCS1: &str = "x509: failed to parse private key (use ParsePKCS1PrivateKey instead for this key format)";
const USE_PKCS8: &str = "x509: failed to parse private key (use ParsePKCS8PrivateKey instead for this key format)";

fn oid_string(oid: &[i64]) -> String {
    oid.iter().map(i64::to_string).collect::<Vec<_>>().join(".")
}

fn seq(v: Val) -> Vec<Val> {
    match v {
        Val::Seq(s) => s,
        _ => unreachable!("a structure reads as a sequence"),
    }
}

fn raw_full(v: &Val) -> &[u8] {
    match v {
        Val::Raw(b) => b,
        _ => &[],
    }
}

fn bytes(v: &Val) -> &[u8] {
    match v {
        Val::Bytes(b) => b,
        _ => &[],
    }
}

/// `x509.ParsePKCS8PrivateKey`.
pub fn parse_pkcs8_private_key(der: &[u8]) -> Result<Pkcs8Key, String> {
    let pk = match unmarshal(der, &PKCS8) {
        Ok((v, _)) => seq(v),
        Err(e) => {
            if unmarshal(der, &EC_PRIVATE_KEY).is_ok() {
                return Err(USE_EC.into());
            }
            if unmarshal(der, &PKCS1).is_ok() {
                return Err(USE_PKCS1.into());
            }
            return Err(e);
        }
    };
    let algo = match &pk[1] {
        Val::Seq(a) => a.clone(),
        _ => unreachable!(),
    };
    let oid = match &algo[0] {
        Val::Oid(o) => o.clone(),
        _ => unreachable!(),
    };
    let params = raw_full(&algo[1]);
    let inner = bytes(&pk[2]);
    if oid == OID_RSA {
        return parse_pkcs1(inner)
            .map_err(|e| format!("x509: failed to parse RSA private key embedded in PKCS#8: {e}"));
    }
    if oid == OID_ECDSA {
        let named = match unmarshal(params, &Ty::Oid) {
            Ok((Val::Oid(o), _)) => Some(o),
            _ => None,
        };
        return parse_ec_private_key(named, inner)
            .map_err(|e| format!("x509: failed to parse EC private key embedded in PKCS#8: {e}"));
    }
    if oid == OID_ED25519 {
        if !params.is_empty() {
            return Err("x509: invalid Ed25519 private key parameters".into());
        }
        let key = match unmarshal(inner, &Ty::Bytes) {
            Ok((v, _)) => bytes(&v).to_vec(),
            Err(e) => return Err(format!("x509: invalid Ed25519 private key: {e}")),
        };
        if key.len() != 32 {
            return Err(format!("x509: invalid Ed25519 private key length: {}", key.len()));
        }
        return Ok(Pkcs8Key::Other);
    }
    if OID_MLDSA.contains(&oid.as_slice()) {
        if !params.is_empty() {
            return Err("x509: invalid ML-DSA private key parameters".into());
        }
        if inner.is_empty() {
            return Err("x509: invalid ML-DSA private key length: 0".into());
        }
        match inner[0] {
            0x80 => {}
            0x04 => return Err("x509: semi-expanded ML-DSA private keys without seed are not supported".into()),
            0x30 => return Err(r#"x509: ML-DSA private keys with both seed and expanded key are not supported, use e.g. "openssl pkey -provparam ml-dsa.output_formats=seed-only" to convert to a seed-only key"#.into()),
            t => return Err(format!("x509: invalid ML-DSA private key: invalid ASN.1 tag {t:02x}")),
        }
        if inner.len() != 2 + 32 {
            return Err(format!("x509: invalid ML-DSA private key length: {}", inner.len()));
        }
        if inner[1] != 32 {
            return Err("x509: invalid ML-DSA private key ASN.1 encoding".into());
        }
        return Ok(Pkcs8Key::Other);
    }
    if oid == OID_X25519 {
        if !params.is_empty() {
            return Err("x509: invalid X25519 private key parameters".into());
        }
        let key = match unmarshal(inner, &Ty::Bytes) {
            Ok((v, _)) => bytes(&v).to_vec(),
            Err(e) => return Err(format!("x509: invalid X25519 private key: {e}")),
        };
        if key.len() != 32 {
            return Err("crypto/ecdh: invalid private key size".into());
        }
        return Ok(Pkcs8Key::Other);
    }
    Err(format!("x509: PKCS#8 wrapping contained private key with unknown algorithm: {}", oid_string(&oid)))
}

/// `parseECPrivateKey`.
fn parse_ec_private_key(named: Option<Vec<i64>>, der: &[u8]) -> Result<Pkcs8Key, String> {
    let k = match unmarshal(der, &EC_PRIVATE_KEY) {
        Ok((v, _)) => seq(v),
        Err(e) => {
            if unmarshal(der, &PKCS8).is_ok() {
                return Err(USE_PKCS8.into());
            }
            if unmarshal(der, &PKCS1).is_ok() {
                return Err(USE_PKCS1.into());
            }
            return Err(format!("x509: failed to parse EC private key: {e}"));
        }
    };
    let version = match k[0] {
        Val::Int(v) => v,
        _ => unreachable!(),
    };
    if version != 1 {
        return Err(format!("x509: unknown EC private key version {version}"));
    }
    let curve = match named {
        Some(o) => o,
        None => match &k[2] {
            Val::Oid(o) => o.clone(),
            _ => Vec::new(),
        },
    };
    let size = match curve.as_slice() {
        c if c == OID_P224 => 28,
        c if c == OID_P256 => 32,
        c if c == OID_P384 => 48,
        c if c == OID_P521 => 66,
        _ => return Err("x509: unknown elliptic curve".into()),
    };
    let mut d = bytes(&k[1]);
    while d.len() > size {
        if d[0] != 0 {
            return Err("x509: invalid private key length".into());
        }
        d = &d[1..];
    }
    if size != 32 {
        return Ok(Pkcs8Key::Other);
    }
    let mut scalar = [0u8; 32];
    scalar[32 - d.len()..].copy_from_slice(d);
    // ecdsa.ParseRawPrivateKey: d·G must not be the point at infinity (d
    // is 0 or n), and d must be below n.
    if scalar == [0u8; 32] || scalar == P256_N {
        return Err("ecdsa: invalid public key encoding".into());
    }
    if scalar > P256_N {
        return Err("input overflows the modulus".into());
    }
    Ok(Pkcs8Key::P256(scalar))
}

/// `ParsePKCS1PrivateKey`, up to the RSA checks after the parse.
fn parse_pkcs1(der: &[u8]) -> Result<Pkcs8Key, String> {
    let k = match unmarshal(der, &PKCS1) {
        Ok((_, rest)) if !rest.is_empty() => return Err(syntax("trailing data")),
        Ok((v, _)) => seq(v),
        Err(e) => {
            if unmarshal(der, &EC_PRIVATE_KEY).is_ok() {
                return Err(USE_EC.into());
            }
            if unmarshal(der, &PKCS8).is_ok() {
                return Err(USE_PKCS8.into());
            }
            return Err(e);
        }
    };
    if matches!(k[0], Val::Int(v) if v > 1) {
        return Err("x509: unsupported private key version".into());
    }
    let positive = |v: &Val| !matches!(v, Val::BigSign(s) if *s <= 0);
    if ![1, 3, 4, 5, 6, 7, 8].iter().all(|&i| positive(&k[i])) {
        return Err("x509: private key contains zero or negative value".into());
    }
    if let Val::Seq(primes) = &k[9] {
        for p in primes {
            if let Val::Seq(f) = p
                && !positive(&f[0])
            {
                return Err("x509: private key contains zero or negative prime".into());
            }
        }
    }
    Ok(Pkcs8Key::Other)
}

// ---- x509.ParsePKIXPublicKey ----

/// What a PKIX public key held, as Go read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PkixKey {
    /// A P-256 key: its uncompressed point, on the curve.
    P256(Vec<u8>),
    /// A key Go reads but Aide does not take.
    Other,
}

const PUBLIC_KEY_INFO: Ty =
    Ty::Struct("publicKeyInfo", &[Field(ALGORITHM_IDENTIFIER, NONE), Field(Ty::BitString, NONE)]);
const PKCS1_PUBLIC: Ty = Ty::Struct("pkcs1PublicKey", &[Field(Ty::BigInt, NONE), Field(Ty::Int, NONE)]);
const OID_DSA: &[i64] = &[1, 2, 840, 10040, 4, 1];

/// P-256's field prime.
const P256_P: [u8; 32] = [
    0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
];

/// cryptobyte's `String.ReadASN1`: the contents of the element of tag
/// `tag` at the start of s, and the rest; None where cryptobyte fails.
fn cb_read(s: &[u8], tag: u8) -> Option<(&[u8], &[u8])> {
    if s.len() < 2 || s[0] & 0x1f == 0x1f || s[0] != tag {
        return None;
    }
    let lb = s[1];
    let (len, hdr) = if lb & 0x80 == 0 {
        (lb as usize, 2)
    } else {
        let n = (lb & 0x7f) as usize;
        if n == 0 || n > 4 || s.len() < 2 + n {
            return None;
        }
        let mut l: u32 = 0;
        for &c in &s[2..2 + n] {
            l = l << 8 | c as u32;
        }
        if l < 128 || l >> ((n - 1) * 8) == 0 {
            return None;
        }
        (l as usize, 2 + n)
    };
    let end = hdr.checked_add(len)?;
    if end > s.len() {
        return None;
    }
    Some((&s[hdr..end], &s[end..]))
}

/// cryptobyte's `checkASN1Integer`.
fn cb_integer(b: &[u8]) -> bool {
    !b.is_empty() && !(b.len() > 1 && (b[0] == 0 && b[1] & 0x80 == 0 || b[0] == 0xff && b[1] & 0x80 == 0x80))
}

/// `ReadASN1Integer` into a big.Int: its sign, and the rest.
fn cb_big(s: &[u8]) -> Option<(i8, &[u8])> {
    let (b, rest) = cb_read(s, 0x02)?;
    if !cb_integer(b) {
        return None;
    }
    let sign = if b[0] & 0x80 != 0 {
        -1
    } else if b.iter().all(|&c| c == 0) {
        0
    } else {
        1
    };
    Some((sign, rest))
}

/// `x509.ParsePKIXPublicKey`, with its error texts. Not ported: the
/// point checks of P-224, P-384 and P-521 keys past their length, and of
/// ML-DSA keys past theirs; such keys are "another key" here where Go may
/// refuse them.
pub fn parse_pkix_public_key(der: &[u8]) -> Result<PkixKey, String> {
    let pki = match unmarshal(der, &PUBLIC_KEY_INFO) {
        Ok((_, rest)) if !rest.is_empty() => return Err("x509: trailing data after ASN.1 of public-key".into()),
        Ok((v, _)) => seq(v),
        Err(e) => {
            if unmarshal(der, &PKCS1_PUBLIC).is_ok() {
                return Err(
                    "x509: failed to parse public key (use ParsePKCS1PublicKey instead for this key format)".into()
                );
            }
            return Err(e);
        }
    };
    let algo = seq(pki[0].clone());
    let oid = match &algo[0] {
        Val::Oid(o) => o.clone(),
        _ => unreachable!("an AlgorithmIdentifier starts with its OID"),
    };
    let params = raw_full(&algo[1]);
    let data = match &pki[1] {
        Val::Bits(b) => b.as_slice(),
        _ => unreachable!("a publicKeyInfo ends with a bit string"),
    };
    if oid == OID_RSA {
        if params != [0x05, 0x00] {
            return Err("x509: RSA key missing NULL parameters".into());
        }
        let Some((der, _)) = cb_read(data, 0x30) else {
            return Err("x509: invalid RSA public key".into());
        };
        let Some((n, der)) = cb_big(der) else {
            return Err("x509: invalid RSA modulus".into());
        };
        let e = match cb_read(der, 0x02) {
            Some((b, _)) if cb_integer(b) && b.len() <= 8 => {
                let mut r: i64 = 0;
                for &c in b {
                    r = r << 8 | c as i64;
                }
                let sh = 64 - 8 * b.len() as u32;
                if sh == 64 { r } else { (r << sh) >> sh }
            }
            _ => return Err("x509: invalid RSA public exponent".into()),
        };
        if n <= 0 {
            return Err("x509: RSA modulus is not a positive number".into());
        }
        if e <= 0 {
            return Err("x509: RSA public exponent is not a positive number".into());
        }
        return Ok(PkixKey::Other);
    }
    if oid == OID_ECDSA {
        let curve = match cb_read(params, 0x06) {
            Some((b, _)) if !b.is_empty() => parse_oid(b).ok(),
            _ => None,
        };
        let Some(curve) = curve else {
            return Err("x509: invalid ECDSA parameters".into());
        };
        let size = match curve.as_slice() {
            c if c == OID_P224 => 28,
            c if c == OID_P256 => 32,
            c if c == OID_P384 => 48,
            c if c == OID_P521 => 66,
            _ => return Err("x509: unsupported elliptic curve".into()),
        };
        // ecdsa.ParseUncompressedPublicKey.
        if data.first() != Some(&4) {
            return Err("ecdsa: invalid uncompressed public key".into());
        }
        if data.len() != 1 + 2 * size {
            let bits = if size == 66 { 521 } else { size * 8 };
            return Err(format!("invalid P{bits} point encoding"));
        }
        if size != 32 {
            return Ok(PkixKey::Other);
        }
        if data[1..33] >= P256_P[..] || data[33..65] >= P256_P[..] {
            return Err("invalid P256 element encoding".into());
        }
        if p256::PublicKey::from_sec1_bytes(data).is_err() {
            return Err("P256 point not on curve".into());
        }
        return Ok(PkixKey::P256(data.to_vec()));
    }
    if oid == OID_ED25519 {
        if !params.is_empty() {
            return Err("x509: Ed25519 key encoded with illegal parameters".into());
        }
        if data.len() != 32 {
            return Err("x509: wrong Ed25519 public key size".into());
        }
        return Ok(PkixKey::Other);
    }
    if let Some(i) = OID_MLDSA.iter().position(|o| *o == oid.as_slice()) {
        if !params.is_empty() {
            return Err("x509: ML-DSA key encoded with illegal parameters".into());
        }
        if data.len() != [1312, 1952, 2592][i] {
            return Err("mldsa: invalid public key length".into());
        }
        return Ok(PkixKey::Other);
    }
    if oid == OID_X25519 {
        if !params.is_empty() {
            return Err("x509: X25519 key encoded with illegal parameters".into());
        }
        if data.len() != 32 {
            return Err("crypto/ecdh: invalid public key".into());
        }
        return Ok(PkixKey::Other);
    }
    if oid == OID_DSA {
        let Some((y, _)) = cb_big(data) else {
            return Err("x509: invalid DSA public key".into());
        };
        let pqg = (|| {
            let (p, _) = cb_read(params, 0x30)?;
            let (a, p) = cb_big(p)?;
            let (b, p) = cb_big(p)?;
            let (c, _) = cb_big(p)?;
            Some([a, b, c])
        })();
        let Some(pqg) = pqg else {
            return Err("x509: invalid DSA parameters".into());
        };
        if y <= 0 || pqg.iter().any(|&s| s <= 0) {
            return Err("x509: zero or negative DSA parameter".into());
        }
        return Ok(PkixKey::Other);
    }
    Err("x509: unknown public key algorithm".into())
}

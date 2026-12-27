use crate::error::go_quote;
use crate::keys::{key_id, parse_public_key, verify_der};
use crate::pb::{SignatureAlgorithm, Signed};
use crate::{Error, PublicKey, Signer, legacy};
use buffa::{Message, MessageName};

/// The name M is signed under, its signing domain: its full name with the
/// packages' name from before the rename.
pub fn message_type<M: MessageName>() -> String {
    legacy::signed_type(M::FULL_NAME)
}

/// The exact byte string a signer signs.
pub fn signing_input(typ: &str, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(legacy::SIGN_PREFIX.len() + typ.len() + 1 + body.len());
    out.extend_from_slice(legacy::SIGN_PREFIX.as_bytes());
    out.extend_from_slice(typ.as_bytes());
    out.push(0);
    out.extend_from_slice(body);
    out
}

/// Serializes m and signs it.
pub fn sign<M: Message + MessageName>(m: &M, s: &impl Signer) -> Result<Signed, Error> {
    let body = m.encode_to_vec();
    let typ = message_type::<M>();
    let signature = s.sign_message(&signing_input(&typ, &body))?;
    Ok(Signed {
        r#type: typ,
        body,
        signer_key_id: key_id(&s.public()),
        alg: SignatureAlgorithm::SIGNATURE_ALGORITHM_ECDSA_P256_SHA256.into(),
        signature,
        ..Default::default()
    })
}

fn check_type<M: MessageName>(s: &Signed) -> Result<(), Error> {
    let want = message_type::<M>();
    if s.r#type != want {
        return Err(Error::new(format!("signed type {}, want {}", go_quote(&s.r#type), go_quote(&want))));
    }
    Ok(())
}

/// Checks s against pub_key and parses its body, which must be of type M.
pub fn verify_with<M: Message + MessageName>(s: &Signed, pub_key: &PublicKey) -> Result<M, Error> {
    check_type::<M>(s)?;
    if s.alg != SignatureAlgorithm::SIGNATURE_ALGORITHM_ECDSA_P256_SHA256 {
        let name = match s.alg.as_known() {
            Some(a) => buffa::Enumeration::proto_name(&a).to_string(),
            None => s.alg.to_i32().to_string(),
        };
        return Err(Error::new(format!("unsupported signature algorithm {name}")));
    }
    if s.signer_key_id != key_id(pub_key) {
        return Err(Error::bad_signature(Some("signer key mismatch")));
    }
    if !verify_der(pub_key, &signing_input(&s.r#type, &s.body), &s.signature) {
        return Err(Error::bad_signature(None));
    }
    Ok(M::decode_from_slice(&s.body)?)
}

/// Verifies a message signed by the key it carries; pub_of picks that key
/// out of the parsed message.
pub fn self_signed<M: Message + MessageName>(
    s: &Signed,
    pub_of: impl Fn(&M) -> &[u8],
) -> Result<(M, PublicKey), Error> {
    let m = M::decode_from_slice(&s.body)?;
    let pub_key = parse_public_key(pub_of(&m))?;
    let m = verify_with::<M>(s, &pub_key)?;
    Ok((m, pub_key))
}

/// Checks a signature over an arbitrary domain-separated message.
pub fn verify_raw(pub_key: &PublicKey, message: &[u8], sig: &[u8]) -> Result<(), Error> {
    if verify_der(pub_key, message, sig) { Ok(()) } else { Err(Error::bad_signature(None)) }
}

/// Parses a signed body without checking the signature: only to read what
/// finds the key to verify it with, or to show what was verified elsewhere.
pub fn unverified<M: Message + MessageName>(s: &Signed) -> Result<M, Error> {
    check_type::<M>(s)?;
    Ok(M::decode_from_slice(&s.body)?)
}

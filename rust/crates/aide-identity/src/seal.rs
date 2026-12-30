//! Messages between the owner's inboxes and notices to its phones: HPKE
//! (DHKEM X25519, HKDF-SHA256, AES-128-GCM), base mode, one shot; the
//! encapsulated key followed by the ciphertext, as Go's crypto/hpke.

use buffa::Message;
use hpke::aead::AesGcm128;
use hpke::kdf::HkdfSha256;
use hpke::kem::X25519HkdfSha256;
use hpke::{Deserializable, Kem as _, OpModeR, OpModeS, Serializable};
use rand_core_09::{OsRng, UnwrapErr};

use crate::{Error, legacy};

type Kem = X25519HkdfSha256;
const ENC_LEN: usize = 32;

fn message_info(inbox: &str, id: &str) -> Vec<u8> {
    format!("{}{inbox}\x00{id}", legacy::MESSAGE).into_bytes()
}

fn seal(public: &[u8], info: &[u8], body: &[u8]) -> Result<Vec<u8>, Error> {
    let pk = <Kem as hpke::Kem>::PublicKey::from_bytes(public).map_err(|e| Error::new(format!("hpke: {e}")))?;
    let (enc, ct) = hpke::single_shot_seal::<AesGcm128, HkdfSha256, Kem, _>(
        &OpModeS::Base,
        &pk,
        info,
        body,
        &[],
        &mut UnwrapErr(OsRng),
    )
    .map_err(|e| Error::new(format!("hpke: {e}")))?;
    let mut out = enc.to_bytes().to_vec();
    out.extend_from_slice(&ct);
    Ok(out)
}

fn open(private: &[u8], info: &[u8], sealed: &[u8]) -> Result<Vec<u8>, Error> {
    let sk = <Kem as hpke::Kem>::PrivateKey::from_bytes(private).map_err(|e| Error::new(format!("hpke: {e}")))?;
    if sealed.len() < ENC_LEN {
        return Err(Error::new("hpke: ciphertext too short"));
    }
    let enc = <Kem as hpke::Kem>::EncappedKey::from_bytes(&sealed[..ENC_LEN])
        .map_err(|e| Error::new(format!("hpke: {e}")))?;
    hpke::single_shot_open::<AesGcm128, HkdfSha256, Kem>(&OpModeR::Base, &sk, &enc, info, &sealed[ENC_LEN..], &[])
        .map_err(|_| Error::new("hpke: message authentication failed"))
}

/// An inbox's X25519 key pair: (private, public).
pub fn new_inbox_key() -> (Vec<u8>, Vec<u8>) {
    let (sk, pk) = Kem::gen_keypair(&mut UnwrapErr(OsRng));
    (sk.to_bytes().to_vec(), pk.to_bytes().to_vec())
}

/// The public half of an inbox's private key.
pub fn inbox_public_key(private: &[u8]) -> Result<Vec<u8>, Error> {
    let sk = <Kem as hpke::Kem>::PrivateKey::from_bytes(private).map_err(|e| Error::new(format!("hpke: {e}")))?;
    Ok(Kem::sk_to_pk(&sk).to_bytes().to_vec())
}

/// Encrypts m to an inbox key, for that inbox and message id.
pub fn seal_message(inbox_key: &[u8], inbox: &str, id: &str, m: &impl Message) -> Result<Vec<u8>, Error> {
    if inbox_key.len() != 32 {
        return Err(Error::new("an inbox key is 32 bytes (X25519)"));
    }
    seal(inbox_key, &message_info(inbox, id), &m.encode_to_vec())
}

/// Decrypts what seal_message made, with the inbox's private key.
pub fn open_message<M: Message>(private: &[u8], inbox: &str, id: &str, sealed: &[u8]) -> Result<M, Error> {
    Ok(M::decode_from_slice(&open(private, &message_info(inbox, id), sealed)?)?)
}

/// Encrypts n to an X25519 notice key.
pub fn seal_notice(notice_key: &[u8], n: &impl Message) -> Result<Vec<u8>, Error> {
    if notice_key.len() != 32 {
        return Err(Error::new("a notice key is 32 bytes (X25519)"));
    }
    seal(notice_key, legacy::NOTICE.as_bytes(), &n.encode_to_vec())
}

/// Decrypts what seal_notice made, with the notice key's private half.
pub fn open_notice<M: Message>(private: &[u8], sealed: &[u8]) -> Result<M, Error> {
    Ok(M::decode_from_slice(&open(private, legacy::NOTICE.as_bytes(), sealed)?)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pb::ContactCard;

    #[test]
    fn a_message_opens_only_for_its_inbox_id_and_key() {
        let ((key, public), (other, _)) = (new_inbox_key(), new_inbox_key());
        assert_eq!(inbox_public_key(&key).unwrap(), public);
        let m = ContactCard { name: "hello".into(), ..Default::default() };
        let sealed = seal_message(&public, "c_a", "msg_1", &m).unwrap();
        let open = |key: &[u8], inbox, id| open_message::<ContactCard>(key, inbox, id, &sealed);
        assert_eq!(open(&key, "c_a", "msg_1").unwrap(), m);
        for (key, inbox, id) in [(&key, "c_b", "msg_1"), (&key, "c_a", "msg_2"), (&other, "c_a", "msg_1")] {
            assert!(open(key, inbox, id).is_err(), "{inbox} {id}");
        }
    }
}

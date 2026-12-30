//! The samples the HarmonyOS app's owner role checks itself against
//! (packages/owner-ts/testdata/identity.json) are right by this code: both
//! sides read the same keys, chains and certificates.

use aide_identity::pb::{RootChain, Signed};
use aide_identity::{SoftwareKey, Trust, key_id, machine_id, marshal_public_key, owner_id, signing_input};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use buffa::Message;

#[test]
fn owner_ts_samples() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../packages/owner-ts/testdata/identity.json");
    let fx: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let bytes = |v: &serde_json::Value| STANDARD.decode(v.as_str().unwrap()).unwrap();
    let signed = |name: &str| Signed::decode_from_slice(&bytes(&fx[name])).unwrap();
    let chain = |name: &str| RootChain::decode_from_slice(&bytes(&fx[name])).unwrap();

    for (name, k) in fx["keys"].as_object().unwrap() {
        let public = aide_identity::parse_public_key(&bytes(&k["spki"])).unwrap();
        assert_eq!(key_id(&public), k["keyId"], "{name}");
    }
    let device = SoftwareKey::from_pkcs8_der(&bytes(&fx["keys"]["device"]["pkcs8"])).unwrap();
    assert_eq!(marshal_public_key(&aide_identity::Signer::public(&device)), bytes(&fx["keys"]["device"]["spki"]));
    assert_eq!(owner_id(&bytes(&fx["keys"]["root"]["spki"])), fx["ownerId"]);
    assert_eq!(machine_id(&bytes(&fx["keys"]["machine"]["spki"])), fx["machineId"]);

    let trust = Trust::new(fx["ownerId"].as_str().unwrap());
    assert!(trust.accept_root_chain(&chain("chainV1")).unwrap());
    assert!(trust.accept_root_chain(&chain("chainV2")).unwrap());
    assert!(trust.accept_root_chain(&chain("forked")).is_err());
    let cert = signed("deviceCert");
    assert_eq!(signing_input(&cert.r#type, &cert.body), bytes(&fx["inputs"]["deviceCert"]));
    assert_eq!(trust.verify_device_cert(&cert).unwrap().0.label, "phone");
    assert_eq!(trust.verify_machine_cert(&signed("machineCert")).unwrap().0.machine_id, fx["machineId"]);
    assert!(trust.verify_machine_cert(&signed("badMachine")).is_err());
    assert!(trust.verify_device_cert(&signed("strangers")).is_err());
}

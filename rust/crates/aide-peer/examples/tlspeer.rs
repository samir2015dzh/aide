//! A machine's end of the tunnel for the TypeScript TLS tests
//! (packages/owner-ts/test/tls.test.ts, 工单 #232 P4 R1): an owner with a
//! root chain, a machine and a device it signed, and a TCP port where the
//! machine shakes hands as aided does and then serves HTTP/2, answering
//! "path|body". It prints what the test needs as one JSON line, and serves
//! until killed.

use std::sync::Arc;
use std::time::Duration;

use aide_identity::pb::{
    Credentials, MachineCert, OwnerDeviceCert, RootCert, RootChain, RootKey, credentials::Subject,
};
use aide_identity::{Signer as _, SoftwareKey, SubjectKind, Trust, machine_id, marshal_public_key, owner_id, sign};
use aide_peer::Error;
use aide_peer::e2e::{Accept, server_handshake};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use buffa::Message as _;
use http_body_util::{BodyExt as _, Full};

type Request = http::Request<hyper::body::Incoming>;

async fn answer(device: String, r: Request) -> Result<http::Response<Full<bytes::Bytes>>, hyper::Error> {
    let path = r.uri().path().to_string();
    let body = r.into_body().collect().await?.to_bytes();
    let said = [path.as_bytes(), b"|", &body].concat();
    Ok(http::Response::builder().header("x-device", device).body(Full::new(said.into())).expect("a label"))
}

#[tokio::main]
async fn main() {
    let [root, machine, device] = [(); 3].map(|()| SoftwareKey::generate());
    let spki = |k: &SoftwareKey| marshal_public_key(&k.public());
    let owner = owner_id(&spki(&root));
    let machine_id = machine_id(&spki(&machine));
    let root_key = RootKey { public_key: spki(&root), ..Default::default() };
    let first = RootCert { owner_id: owner.clone(), version: 1, root_keys: vec![root_key], ..Default::default() };
    let chain = RootChain { certs: vec![sign(&first, &root).unwrap()], ..Default::default() };
    let machine_cert = MachineCert {
        owner_id: owner.clone(),
        machine_id: machine_id.clone(),
        machine_public_key: spki(&machine),
        ..Default::default()
    };
    let device_cert = OwnerDeviceCert {
        owner_id: owner.clone(),
        device_public_key: spki(&device),
        label: "harmony".into(),
        ..Default::default()
    };
    let device_cert = sign(&device_cert, &root).unwrap();
    let trust = Trust::new(owner.clone());
    trust.accept_root_chain(&chain).unwrap();
    let creds = Credentials {
        root_chain: chain.clone().into(),
        machine_name: "tlspeer".into(),
        subject: Some(Subject::MachineCert(Box::new(sign(&machine_cert, &root).unwrap()))),
        ..Default::default()
    };
    let end = Arc::new((machine, creds, Arc::new(trust)));
    let ln = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let info = serde_json::json!({
        "addr": ln.local_addr().unwrap().to_string(),
        "ownerId": owner,
        "machineId": machine_id,
        "chain": STANDARD.encode(chain.encode_to_vec()),
        "deviceCert": STANDARD.encode(device_cert.encode_to_vec()),
        "devicePkcs8": STANDARD.encode(device.to_pkcs8_der()),
    });
    println!("{info}");
    loop {
        let (raw, _) = ln.accept().await.unwrap();
        let end = end.clone();
        tokio::spawn(async move {
            let (machine, creds, trust) = &*end;
            let devices: Accept = Arc::new(|s| match s.kind {
                SubjectKind::OwnerDevice => Ok(()),
                _ => Err(Error::other("not a device")),
            });
            match server_handshake(raw, machine, creds, trust, devices, Duration::from_secs(15)).await {
                Ok((tls, who)) => {
                    let label = who.device.expect("a device's certificate").label;
                    let service = hyper::service::service_fn(move |r| answer(label.clone(), r));
                    aide_peer::h2::serve_h2(tls, service).await;
                }
                Err(e) => eprintln!("handshake: {e}"),
            }
        });
    }
}

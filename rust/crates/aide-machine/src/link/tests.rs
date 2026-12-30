//! The tunnels end to end: an agent's and an owner device's handshake with
//! the machine, their calls checked on each, and what revoking them ends.

use std::sync::Arc;
use std::time::Duration;

use aide_identity::pb::__buffa::oneof::credentials::Subject as CredSubject;
use aide_identity::pb::{Credentials, RevocationList};
use aide_identity::{SoftwareKey, Trust};
use aide_proto::aide::machine::v1::{ExecRequest, MachineOpsServiceClient};
#[cfg(unix)]
use aide_proto::aide::machine::v1::{ListExecLogRequest, MachineAdminServiceClient};
use buffa::MessageField;
use connectrpc::ErrorCode;
use connectrpc::client::ClientConfig;
use tokio_util::sync::CancellationToken;

use crate::Machine;
use crate::open::tests::{TestOwner, paired};
#[cfg(unix)]
use crate::ops::EXEC_NOT_GRANTED;
use crate::text;

/// A peer's connection to n over an in-memory tunnel: the handshake as
/// creds' holder, then HTTP/2.
async fn connect(
    n: &Arc<Machine>,
    o: &TestOwner,
    key: &SoftwareKey,
    creds: Credentials,
) -> Result<aide_peer::h2::H2Client, aide_peer::Error> {
    let (a, b) = tokio::io::duplex(1 << 16);
    tokio::spawn(n.clone().serve_tunnel(CancellationToken::new(), b, String::new()));
    let trust = Arc::new(Trust::new(o.owner_id.clone()));
    trust.accept_root_chain(&o.chain).unwrap();
    let (tc, _) =
        aide_peer::e2e::client_handshake(a, key, &creds, &trust, n.machine_id(), Duration::from_secs(10)).await?;
    aide_peer::h2::H2Client::tunnel(tc).await
}

fn creds(o: &TestOwner, subject: CredSubject) -> Credentials {
    Credentials { root_chain: MessageField::some(o.chain.clone()), subject: Some(subject), ..Default::default() }
}

fn config() -> ClientConfig {
    ClientConfig::new("http://machine".parse().unwrap())
}

fn exec_req(dir: &std::path::Path) -> ExecRequest {
    ExecRequest { command: "echo hi".into(), workdir: dir.to_string_lossy().into_owned(), ..Default::default() }
}

/// Waits for n to serve k tunnels.
async fn tunnels(n: &Machine, k: usize) {
    for _ in 0..500 {
        if n.mu.lock().unwrap().tunnels.len() == k {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("{} tunnels served, not {k}", n.mu.lock().unwrap().tunnels.len());
}

async fn no_tunnels(n: &Machine) {
    tunnels(n, 0).await
}

/// The machine turns the peer away: at the handshake or, TLS 1.3 having
/// the client done first, at its first call (which a peer let in would
/// have answered, if only with a refusal of its own).
async fn turned_away(n: &Arc<Machine>, o: &TestOwner, key: &SoftwareKey, creds: Credentials) -> bool {
    let Ok(h) = connect(n, o, key, creds).await else { return true };
    let dir = std::env::temp_dir();
    match MachineOpsServiceClient::new(h, config()).exec(exec_req(&dir)).await {
        Ok(_) => false,
        Err(e) => e.code != ErrorCode::PermissionDenied,
    }
}

// An agent whose grant lets it run commands does over its tunnel; the
// owner's calls are its, not an agent's; the admin calls are the owner's
// only.
#[cfg(unix)]
#[tokio::test]
async fn tunnel_calls_are_checked() {
    let dir = tempfile::tempdir().unwrap();
    let (n, o) = paired(dir.path());
    let mid = n.machine_id().to_string();
    let client = SoftwareKey::generate();
    let g = o.grant(&client, "g_1", 1, &[&mid], true);
    let h = connect(&n, &o, &client, creds(&o, CredSubject::Grant(Box::new(g)))).await.unwrap();
    let ops = MachineOpsServiceClient::new(h.clone(), config());
    let res = ops.exec(exec_req(dir.path())).await.unwrap().into_owned();
    assert_eq!((res.stdout.as_str(), res.exit_code), ("hi\n", 0));
    let admin = MachineAdminServiceClient::new(h.clone(), config());
    let e = admin.list_exec_log(ListExecLogRequest::default()).await.unwrap_err();
    assert_eq!((e.code, text(&e)), (ErrorCode::PermissionDenied, "owner only".to_string()));
    // The agent is known by its grant's name.
    let known = n.known_clients();
    let c = known.get(&aide_identity::client_id(&crate::open::tests::spki(&client))).unwrap();
    assert_eq!((c.label.as_str(), c.grant_id.as_str()), ("bot", "g_1"));

    let device = SoftwareKey::generate();
    let h =
        connect(&n, &o, &device, creds(&o, CredSubject::DeviceCert(Box::new(o.device_cert(&device))))).await.unwrap();
    let e = MachineOpsServiceClient::new(h, config()).exec(exec_req(dir.path())).await.unwrap_err();
    assert_eq!((e.code, text(&e)), (ErrorCode::PermissionDenied, EXEC_NOT_GRANTED.to_string()));
    n.close();
}

// Revoking an agent's grant ends its tunnel and turns it away at the next
// handshake; signing an owner device out does the same to the device's; a
// grant that does not cover the machine is refused at the handshake.
#[tokio::test]
async fn revoked_peers_are_turned_away() {
    let dir = tempfile::tempdir().unwrap();
    let (n, o) = paired(dir.path());
    let mid = n.machine_id().to_string();
    let client = SoftwareKey::generate();
    let g = o.grant(&client, "g_1", 1, &[&mid], true);
    let agent = creds(&o, CredSubject::Grant(Box::new(g)));
    let h = connect(&n, &o, &client, agent.clone()).await.unwrap();
    tunnels(&n, 1).await;
    n.apply_revocations(&RevocationList { revoked_grant_ids: vec!["g_1".into()], ..Default::default() });
    no_tunnels(&n).await;
    assert!(MachineOpsServiceClient::new(h, config()).exec(exec_req(dir.path())).await.is_err());
    assert!(turned_away(&n, &o, &client, agent).await, "a revoked grant let in");

    let other = o.grant(&client, "g_2", 1, &["m_other"], true);
    assert!(turned_away(&n, &o, &client, creds(&o, CredSubject::Grant(Box::new(other)))).await);

    let device = SoftwareKey::generate();
    let dc = creds(&o, CredSubject::DeviceCert(Box::new(o.device_cert(&device))));
    let _h = connect(&n, &o, &device, dc.clone()).await.unwrap();
    tunnels(&n, 1).await;
    let key = aide_identity::key_id(&aide_identity::Signer::public(&device));
    n.apply_revocations(&RevocationList { revoked_device_keys: vec![key], ..Default::default() });
    no_tunnels(&n).await;
    assert!(turned_away(&n, &o, &device, dc).await, "a signed-out device let in");
    n.close();
}

// A rename closes the agents' tunnels: they hold the machine to the name
// it presented.
#[tokio::test]
async fn rename_closes_agents_tunnels() {
    let dir = tempfile::tempdir().unwrap();
    let (n, o) = paired(dir.path());
    let mid = n.machine_id().to_string();
    let client = SoftwareKey::generate();
    let g = o.grant(&client, "g_1", 1, &[&mid], false);
    let _h = connect(&n, &o, &client, creds(&o, CredSubject::Grant(Box::new(g)))).await.unwrap();
    tunnels(&n, 1).await;
    n.set_name("renamed").unwrap();
    no_tunnels(&n).await;
    n.close();
}

// Not logged in, the machine does not run.
#[tokio::test]
async fn run_needs_an_owner() {
    let dir = tempfile::tempdir().unwrap();
    let n = Machine::open(crate::open::tests::quiet(dir.path())).unwrap();
    let e = n.run(CancellationToken::new()).await.unwrap_err();
    assert_eq!(text(&e), "this machine is not logged in yet; run `aided login <server>`");
    n.close();
}

// The machine's status: its name, platform and version, and Claude Code
// and Codex listed whatever a check found.
#[tokio::test]
async fn status_lists_the_agents() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = crate::open::tests::quiet(dir.path());
    cfg.providers.insert("fake".into(), Arc::new(aide_provider::fake::Provider));
    let n = Machine::open(cfg).unwrap();
    n.set_name("box").unwrap();
    crate::wait_checked(n.check_agents(true, Duration::ZERO)).await;
    let st = n.status();
    assert_eq!(st.name, "box");
    assert_eq!(st.version, aide_cli::VERSION);
    assert!(st.platform.contains('/'), "{}", st.platform);
    let fake = st.agents.iter().find(|a| a.name == "fake").expect("the fake agent");
    assert!(fake.available && fake.checked_at.is_set(), "{fake:?}");
    assert_eq!(st.self_update.unsupported, "manual");
    // A check within max_age is not run again.
    let at = n.mu.lock().unwrap().checked;
    crate::wait_checked(n.check_agents(false, crate::AGENTS_FRESH)).await;
    assert_eq!(n.mu.lock().unwrap().checked, at);
    n.close();
}

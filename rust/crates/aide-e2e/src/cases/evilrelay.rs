//! What stands between the owner's agents and machines without the server's
//! key, a relay that lost it or anything on the path (docs/accounts.md §7):
//! the tests are it, on tunnels through a real relay. A relay that has its
//! key is the owner, by the owner's choice: nothing here guards against that
//! one.

use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::SystemTime;

use aide_e2e::joined::{Joined, join_relay, joiner, public};
use aide_e2e::local::{block, block_for};
use aide_e2e::*;
use aide_identity::{Signer, SoftwareKey, Trust, sign};
use aide_peer::h2::H2Client;
use aide_peer::{RelayConn, client_config, e2e};
use iv1::__buffa::oneof::admin_command::Command;
use iv1::__buffa::oneof::credentials::Subject as As;
use mv1::MachineAdminServiceClient;
use rv1::JoinKind;
use sv1::SessionServiceClient;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadBuf};

/// A tunnel as something on the path has it: it keeps what the client sent,
/// and may change a byte.
struct Wire<IO> {
    io: IO,
    sent: Arc<Mutex<Vec<u8>>>,
    /// The byte it corrupts.
    flip: Option<usize>,
}

impl<IO: AsyncRead + Unpin> AsyncRead for Wire<IO> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, b: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_read(cx, b)
    }
}

impl<IO: AsyncWrite + Unpin> AsyncWrite for Wire<IO> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, b: &[u8]) -> Poll<io::Result<usize>> {
        let mut out = b.to_vec();
        let at = self.sent.lock().unwrap().len();
        if let Some(x) = self.flip.and_then(|i| out.get_mut(i.checked_sub(at)?)) {
            *x ^= 0xff;
        }
        let n = std::task::ready!(Pin::new(&mut self.io).poll_write(cx, &out))?;
        self.sent.lock().unwrap().extend_from_slice(&b[..n]);
        Poll::Ready(Ok(n))
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_shutdown(cx)
    }
}

/// The client's end of a tunnel to a machine.
struct Tunnel {
    h: H2Client,
    /// What it sent.
    sent: Arc<Mutex<Vec<u8>>>,
    /// The name the machine presented.
    name: String,
}

/// An agent of the owner's, on the relay.
struct Path {
    agent: Joined,
    conn: RelayConn,
    trust: Arc<Trust>,
}

impl Path {
    /// A tunnel to a machine, with a key and credentials, expecting another
    /// machine or the same.
    fn tunnel(
        &self,
        to: &str,
        expect: &str,
        key: &SoftwareKey,
        creds: &iv1::Credentials,
        flip: Option<usize>,
    ) -> Result<Tunnel, aide_peer::Error> {
        block(async {
            let sent: Arc<Mutex<Vec<u8>>> = Arc::default();
            let wire = Wire { io: self.conn.open_tunnel(to).await?, sent: sent.clone(), flip };
            let (tls, machine) = e2e::client_handshake(wire, key, creds, &self.trust, expect, secs(30)).await?;
            Ok(Tunnel { h: H2Client::new(tls).await?, sent, name: machine.machine_name })
        })
    }

    /// As the agent that it is, to a machine.
    #[track_caller]
    fn legit(&self, t: &T, to: &str) -> Tunnel {
        self.tunnel(to, to, &self.agent.key, &self.agent.creds(), None).or_fatal(t, "a tunnel")
    }
}

async fn start_session(h: &H2Client, prompt: &str) -> Result<(), ConnectError> {
    let config = client_config("http://machine".parse().unwrap());
    SessionServiceClient::new(h.clone(), config).start_session(in_project("demo", "claude", prompt)).await.map(drop)
}

fn admin(h: &H2Client) -> MachineAdminServiceClient<H2Client> {
    MachineAdminServiceClient::new(h.clone(), client_config("http://machine".parse().unwrap()))
}

fn within_a(d: std::time::Duration) -> buffa_types::google::protobuf::Timestamp {
    (SystemTime::now() + d).into()
}

pub fn TestEvilRelay(t: &T) {
    let (w, vps) = OwnerMac::far_with_vps(t, millis(0));
    w.add_project(&vps.id, "demo", &git_repo(t, &[("README.md", "x\n")]));
    let (alpha, beta) = (w.machine_id.as_str(), vps.id.as_str());
    let agent = join_relay(&w.server, JoinKind::JOIN_KIND_AGENT, "agent", PASSWORD).or_fatal(t, "log an agent in");
    let owner = agent.answer.owner_id.clone();
    let trust = Arc::new(Trust::new(owner.as_str()));
    trust.accept_root_chain(&agent.answer.root_chain).or_fatal(t, "the owner's root chain");
    let conn = agent.dial(&w.server).or_fatal(t, "connect the agent");
    let path = Path { agent, conn, trust };
    let public_of = |k: &SoftwareKey| aide_identity::marshal_public_key(&k.public());
    let count = |marker: &str| {
        let req = lv1::ListSessionsRequest { machine_id: alpha.into(), ..Default::default() };
        let all = w.app().list_sessions(req).or_fatal(t, "sessions").sessions;
        all.iter().filter(|s| s.progress.last_message_excerpt.contains(marker)).count()
    };
    // Refused as it connects, or as it asks.
    let refused = |t: &T, key: &SoftwareKey, creds: &iv1::Credentials, what: &str| {
        if let Ok(Tunnel { h, .. }) = path.tunnel(alpha, alpha, key, creds, None)
            && block(start_session(&h, "say pwned")).is_ok()
        {
            fatal!(t, "{what} accepted");
        }
    };
    // An unsigned command that would add a project to alpha.
    let add_evil = || {
        let project = iv1::AddProject { project_id: "evil".into(), path: "/".into(), ..Default::default() };
        iv1::AdminCommand {
            owner_id: owner.clone(),
            command_id: "x".into(),
            target_machine_id: alpha.into(),
            expires_at: within_a(MINUTE).into(),
            command: Some(Command::AddProject(Box::new(project))),
            ..Default::default()
        }
    };

    t.run("legit agent works through a raw tunnel", |t| {
        let Tunnel { h, .. } = path.legit(t, alpha);
        block(start_session(&h, "say ok")).or_fatal(t, "start a session");
    });
    t.run("forged grant signed by the relay is rejected", |t| {
        let evil = SoftwareKey::generate();
        let grant = iv1::Grant {
            owner_id: owner.clone(),
            grant_id: "g_evil".into(),
            version: 1,
            client_id: aide_identity::client_id(&public_of(&evil)),
            client_public_key: public_of(&evil),
            machine_ids: strings(&["*"]),
            project_ids: strings(&["*"]),
            agents: strings(&["claude"]),
            not_before: within_a(secs(0)).into(),
            expires_at: within_a(60 * MINUTE).into(),
            ..Default::default()
        };
        let signed = Box::new(sign(&grant, &evil).or_fatal(t, "sign a grant"));
        let creds = iv1::Credentials { subject: Some(As::Grant(signed)), ..path.agent.creds() };
        refused(t, &evil, &creds, "forged grant");
    });
    t.run("stolen grant without the agent key is rejected", |t| {
        refused(t, &SoftwareKey::generate(), &path.agent.creds(), "grant presented with a foreign key");
    });
    t.run("rerouting to another machine is detected by the agent", |t| {
        if path.tunnel(beta, alpha, &path.agent.key, &path.agent.creds(), None).is_ok() {
            t.fatal("agent accepted the wrong machine");
        }
    });
    t.run("a machine impersonated by the relay is detected", |t| {
        let evil = SoftwareKey::generate();
        let cert = iv1::MachineCert {
            owner_id: owner.clone(),
            machine_id: alpha.into(),
            machine_public_key: public_of(&evil),
            ..Default::default()
        };
        let signed = Box::new(sign(&cert, &evil).or_fatal(t, "sign a machine's certificate"));
        let creds = iv1::Credentials { subject: Some(As::MachineCert(signed)), ..path.agent.creds() };
        let (a, b) = tokio::io::duplex(64 << 10);
        let trust = path.trust.clone();
        local::spawn(async move {
            let _ = e2e::server_handshake(b, &evil, &creds, &trust, Arc::new(|_| Ok(())), secs(30)).await;
        });
        let (key, mine) = (&path.agent.key, path.agent.creds());
        if block(e2e::client_handshake(a, key, &mine, &path.trust, alpha, secs(30))).is_ok() {
            t.fatal("agent accepted an impersonated machine");
        }
    });
    t.run("relay sees only ciphertext", |t| {
        let Tunnel { h, sent, .. } = path.legit(t, alpha);
        let secret = "the-secret-prompt-7f3a";
        block(start_session(&h, &format!("say {secret}"))).or_fatal(t, "start a session");
        let sent = sent.lock().unwrap();
        if sent.is_empty() || sent.windows(secret.len()).any(|x| x == secret.as_bytes()) {
            fatal!(t, "prompt visible on the wire ({} bytes)", sent.len());
        }
    });
    t.run("replayed bytes do not start a session", |t| {
        let marker = "replay-me-91c2";
        let Tunnel { h, sent, .. } = path.legit(t, alpha);
        block(start_session(&h, &format!("say {marker}"))).or_fatal(t, "start a session");
        h.close();
        eventually(t, secs(10), "original session recorded", || count(marker) == 1);
        let sent = sent.lock().unwrap().clone();
        block(async {
            let mut replay = path.conn.open_tunnel(alpha).await.or_fatal(t, "a tunnel");
            let _ = replay.write_all(&sent).await;
            tokio::time::sleep(secs(1)).await;
        });
        let after = count(marker);
        if after != 1 {
            fatal!(t, "replay created a session (1, then {after})");
        }
    });
    t.run("tampered traffic is rejected", |t| {
        // Tampering that breaks the handshake is fine.
        let Ok(Tunnel { h, .. }) = path.tunnel(alpha, alpha, &path.agent.key, &path.agent.creds(), Some(4000)) else {
            return;
        };
        let big = format!("say {}", "x".repeat(8000));
        if matches!(block_for(secs(5), start_session(&h, &big)), Some(Ok(()))) {
            t.fatal("tampered request was accepted");
        }
    });
    t.run("forged admin command is rejected", |t| {
        // Sent by a device the machine trusts, so that only its signature is
        // wrong.
        let device = join_relay(&w.server, JoinKind::JOIN_KIND_DEVICE, "mac2", PASSWORD).or_fatal(t, "a device");
        let conn = device.dial(&w.server).or_fatal(t, "connect the device");
        let creds = device.creds();
        let on = Path { agent: device, conn, trust: path.trust.clone() };
        let Tunnel { h, .. } = on.tunnel(alpha, alpha, &on.agent.key, &creds, None).or_fatal(t, "a device's tunnel");
        let signed = sign(&add_evil(), &SoftwareKey::generate()).or_fatal(t, "sign a command");
        let req = mv1::ApplyAdminCommandRequest { command: signed.into(), ..Default::default() };
        let r = block(admin(&h).apply_admin_command(req)).map(drop);
        aide_e2e::refused(t, "a forged admin command", r, ErrorCode::PermissionDenied, "not signed by");
    });
    t.run("agents cannot call admin services", |t| {
        let Tunnel { h, .. } = path.legit(t, alpha);
        let list = iv1::RevocationList { revoked_grant_ids: strings(&["g"]), ..Default::default() };
        let req = mv1::PushRevocationsRequest { revocations: list.into(), ..Default::default() };
        if block(admin(&h).push_revocations(req)).is_ok() {
            t.fatal("agent pushed revocations");
        }
        // Settings go unsigned only from the owner's trusted devices.
        let req = mv1::ApplyAdminCommandRequest { settings: add_evil().into(), ..Default::default() };
        if block(admin(&h).apply_admin_command(req)).is_ok() {
            t.fatal("an agent changed the machine's projects");
        }
    });
    t.run("a machine's name comes from the machine, end to end", |t| {
        // The relay can say anything about names in its list; the name an
        // agent holds a machine to is the one the machine presents in the
        // handshake, which the relay cannot change.
        for (id, name) in [(alpha, "owner-mac"), (beta, "vps-1")] {
            let presented = path.legit(t, id).name;
            if presented != name {
                fatal!(t, "{name} presented {presented:?}");
            }
        }
    });
    t.run("a server set up is not set up again, nor logged in to without the password", |t| {
        let (_, joiner) = joiner(JoinKind::JOIN_KIND_DEVICE, "");
        let req = rv1::SetUpRequest {
            setup_code: "x".into(),
            account: "evil".into(),
            password: "evil password".into(),
            joiner: joiner.into(),
            ..Default::default()
        };
        if block(public(&w.server).set_up(req)).is_ok() {
            t.fatal("set up again");
        }
        if join_relay(&w.server, JoinKind::JOIN_KIND_DEVICE, "", "not the password").is_ok() {
            t.fatal("logged in with a wrong password");
        }
    });
}

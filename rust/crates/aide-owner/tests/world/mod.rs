//! A relay of an owner's and their machines, in the test's own process
//! (aide-owner's and aide-cli's tests).

#![allow(dead_code)]

use std::sync::Arc;
use std::time::Duration;

use aide_machine::Machine;
use tokio_util::sync::CancellationToken;

pub const ACCOUNT: &str = "owner";
pub const PASSWORD: &str = "correct horse battery";

pub struct World {
    pub relay: Arc<aide_relay::Server>,
    pub url: String,
    /// The relay's setup code, not used yet.
    pub code: String,
    /// The relay's folder, "relay", and one for each machine.
    pub dir: tempfile::TempDir,
}

/// A machine that runs until it is stopped.
pub struct Running {
    pub machine: Arc<Machine>,
    stop: CancellationToken,
    ran: tokio::task::JoinHandle<()>,
}

impl World {
    pub async fn start() -> World {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("relay");
        let relay = aide_relay::Server::open(aide_relay::Config { data_dir, ..Default::default() }).unwrap();
        let ln = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", ln.local_addr().unwrap());
        tokio::spawn(relay.clone().serve(ln));
        let code = relay.setup_code().unwrap();
        World { relay, url, code, dir }
    }

    /// The owner's machine `name`, with the scripted agent as its Claude Code
    /// and as its Codex or only the first, connected to the relay.
    pub async fn machine(&self, name: &str, agents: &[&str]) -> Running {
        let fake = || Arc::new(aide_provider::fake::Provider) as Arc<dyn aide_provider::Provider>;
        let machine = Machine::open(aide_machine::Config {
            data_dir: self.dir.path().join(name),
            log: Some(Arc::new(|_, _, _| {})),
            providers: agents.iter().map(|a| (a.to_string(), fake())).collect(),
            ..Default::default()
        })
        .unwrap();
        machine.log_in(&self.url, ACCOUNT, PASSWORD, name, &mut std::io::sink()).await.unwrap();
        let stop = CancellationToken::new();
        let (m, s) = (machine.clone(), stop.clone());
        let ran = tokio::spawn(async move { m.run(s).await.unwrap() });
        eventually("the machine connected", async || machine.connected()).await;
        Running { machine, stop, ran }
    }
}

impl Running {
    pub fn id(&self) -> String {
        self.machine.machine_id().to_string()
    }

    pub async fn stop(self) {
        self.stop.cancel();
        self.ran.await.unwrap();
        self.machine.close();
    }
}

/// Waits up to 60 s for f to hold.
pub async fn eventually(what: &str, mut f: impl AsyncFnMut() -> bool) {
    for _ in 0..1200 {
        if f().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("not within 60 s: {what}");
}

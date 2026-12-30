//! LocalService over HTTP, as the phone app reaches it, in the phone core
//! (aide-mobile-core): the token, the diagnostics and what the calls refuse,
//! answered byte for byte as Go's core (internal/mobile) answered the same
//! with a machine of the owner's (tests/golden/localapi.jsonl). A change made
//! is seen there at once. What else the core does is TestMobileNetwork's and
//! TestAndroidCore's (aide-e2e).

mod world;

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use world::{ACCOUNT, PASSWORD, World, eventually};

struct Core {
    port: String,
    token: String,
}

impl Core {
    /// The core's answer to a call in JSON.
    fn call(&self, method: &str, token: &str, body: &Value) -> Value {
        let body = body.to_string();
        let mut s = std::net::TcpStream::connect(format!("127.0.0.1:{}", self.port)).unwrap();
        let head = format!("POST /aide.local.v1.LocalService/{method} HTTP/1.0\r\nHost: 127.0.0.1");
        let len = body.len();
        write!(s, "{head}\r\nContent-Type: application/json\r\nConnect-Protocol-Version: 1\r\n").unwrap();
        write!(s, "Authorization: Bearer {token}\r\nContent-Length: {len}\r\n\r\n{body}").unwrap();
        let mut got = String::new();
        s.read_to_string(&mut got).unwrap();
        let (head, body) = got.split_once("\r\n\r\n").unwrap();
        let mut head = head.lines();
        let status: u16 = head.next().unwrap().split(' ').nth(1).unwrap().parse().unwrap();
        let ctype = head.find_map(|l| l.to_lowercase().strip_prefix("content-type: ").map(String::from));
        json!({"status": status, "type": ctype, "body": body})
    }

    fn ok(&self, method: &str, body: Value) -> Value {
        let got = self.call(method, &self.token, &body);
        assert_eq!(got["status"], 200, "{method}: {got}");
        serde_json::from_str(got["body"].as_str().unwrap()).unwrap()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn answers_as_gos_core() {
    let w = World::start().await;
    let dir = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_aide-mobile-core"))
        .arg(dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let mut said = line.split_whitespace().skip(1).map(String::from);
    let core = Core { port: said.next().unwrap(), token: said.next().unwrap() };

    // Before it is set up, and after, with a machine.
    let golden = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/");
    let ask = |file: &str, names: &[(&str, &'static str)]| {
        aide_fakes::golden::replay(&format!("{golden}{file}"), names, |case| {
            let token = case["token"].as_str().unwrap_or(&core.token);
            core.call(case["method"].as_str().unwrap(), token, &case["body"])
        });
    };
    ask("localapi_empty.jsonl", &[]);
    let set_up = json!({"relayUrl": w.url, "setupCode": w.code, "account": ACCOUNT, "password": PASSWORD,
        "label": "phone", "platform": "ios"});
    let owner = core.ok("Setup", set_up)["ownerId"].as_str().unwrap().to_string();
    let m = w.machine("build-box", &["claude"]).await;
    let machines = || core.ok("ListMachines", json!({}))["machines"].clone();
    eventually("the machine is listed online", async || machines()[0]["online"] == true).await;
    ask("localapi.jsonl", &[(&owner, "<owner>"), (&m.id(), "<machine>")]);

    // The last of them renamed the machine: seen there at once (the local API
    // brings its lists up to date after a change), and by the machine.
    assert_eq!(machines()[0]["machineName"], "build-box-2");
    assert_eq!(m.machine.name(), "build-box-2");
    m.stop().await;
    drop(child.stdin.take()); // it ends
    child.wait().unwrap();
}

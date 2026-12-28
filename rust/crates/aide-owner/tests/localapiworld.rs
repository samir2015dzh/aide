//! LocalService over HTTP, as the phone app reaches it: the Rust phone core
//! (aide-mobile-core) and Go's (internal/mobile, testdata/gomobile), side
//! by side on the Go relay with a Go machine (testdata/goworld), asked the
//! same and answering alike: the token refused the same way, the status,
//! the devices, machines, agents and projects, the diagnostics, what the
//! calls refuse and with which words, a change made from the Rust core
//! (seen at once there, by the machine and by the Go core), the screens'
//! first message (Watch) and the session changes' (WatchSessions), and the
//! core paused, resumed and told its network changed.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::OnceLock;
use std::time::Duration;

use aide_proto::aide::local::v1 as lv1;
use buffa::Message;
use bytes::{Buf, Bytes};
use http_body_util::{BodyExt, Full};
use serde_json::{Value, json};

const ACCOUNT: &str = "owner";
const PASSWORD: &str = "correct horse battery";

fn go_build(pkg: &str, name: &str) -> PathBuf {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let bin = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let st = Command::new("go").current_dir(&repo).args(["build", "-o"]).arg(&bin).arg(pkg).status().expect("go build");
    assert!(st.success(), "go build of {pkg} failed");
    bin
}

fn goworld() -> &'static Path {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| go_build("./rust/crates/aide-owner/tests/testdata/goworld", "aide-owner-goworld-localapi"))
}

fn gomobile() -> &'static Path {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| go_build("./rust/crates/aide-owner/tests/testdata/gomobile", "aide-owner-gomobile"))
}

fn rust_core() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_aide-mobile-core"))
}

/// The Go relay, and the owner's Go machines (testdata/goworld).
struct GoWorld {
    child: Child,
    stdin: Option<ChildStdin>,
    out: BufReader<ChildStdout>,
    url: String,
    code: String,
}

impl GoWorld {
    fn start() -> GoWorld {
        let mut child = Command::new(goworld()).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("goworld");
        let stdin = child.stdin.take();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        let v: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line:?}"));
        GoWorld { child, stdin, out, url: v["url"].as_str().unwrap().into(), code: v["code"].as_str().unwrap().into() }
    }

    async fn ask(&mut self, c: Value) -> Value {
        tokio::task::block_in_place(|| {
            writeln!(self.stdin.as_mut().unwrap(), "{c}").unwrap();
            let mut line = String::new();
            self.out.read_line(&mut line).unwrap();
            serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line:?}"))
        })
    }

    async fn machine(&mut self, name: &str) -> String {
        let got = self.ask(json!({"op": "machine", "account": ACCOUNT, "password": PASSWORD, "name": name})).await;
        assert_eq!(got["err"], "", "{got}");
        got["machineId"].as_str().unwrap().to_string()
    }

    async fn state(&mut self, id: &str) -> Value {
        let got = self.ask(json!({"op": "machineState", "machineId": id})).await;
        assert!(got["err"].is_null(), "{got}");
        got
    }
}

impl Drop for GoWorld {
    fn drop(&mut self) {
        drop(self.stdin.take());
        let _ = self.child.wait();
    }
}

/// A phone core in a process of its own, as e2e's TestMobileCoreProcess.
struct Core {
    name: &'static str,
    child: Child,
    stdin: Option<ChildStdin>,
    out: BufReader<ChildStdout>,
    port: u16,
    token: String,
}

impl Core {
    fn start(name: &'static str, bin: &Path, dir: &Path) -> Core {
        let mut child = Command::new(bin)
            .arg(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("core");
        let stdin = child.stdin.take();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        let f: Vec<&str> = line.split_whitespace().collect();
        assert!(f.len() == 3 && f[0] == "core", "{name} core: {line:?}");
        let (port, token) = (f[1].parse().unwrap(), f[2].to_string());
        Core { name, child, stdin, out, port, token }
    }

    /// Has the core do cmd (pause, resume, network), as the app does.
    async fn order(&mut self, cmd: &str) {
        tokio::task::block_in_place(|| {
            writeln!(self.stdin.as_mut().unwrap(), "{cmd}").unwrap();
            let mut line = String::new();
            self.out.read_line(&mut line).unwrap();
            assert_eq!(line.trim_end(), format!("did {cmd}"), "{}", self.name);
        })
    }

    /// One HTTP call to the core: its status, content type and body.
    async fn post(&self, path: &str, ctype: &str, token: &str, body: Vec<u8>) -> (u16, String, Bytes) {
        let tcp = tokio::net::TcpStream::connect(("127.0.0.1", self.port)).await.unwrap();
        let (mut send, conn) =
            hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(tcp)).await.expect("handshake");
        tokio::spawn(conn);
        let req = http::Request::post(path)
            .header("host", "127.0.0.1")
            .header("content-type", ctype)
            .header("connect-protocol-version", "1")
            .header("authorization", format!("Bearer {token}"))
            .body(Full::new(Bytes::from(body)))
            .unwrap();
        let res = send.send_request(req).await.expect("send");
        let status = res.status().as_u16();
        let ct = res.headers().get("content-type").map(|v| v.to_str().unwrap().to_string()).unwrap_or_default();
        let body = res.into_body().collect().await.map(|b| b.to_bytes()).unwrap_or_default();
        (status, ct, body)
    }

    /// A unary call: its answer, or its error's code and message.
    async fn call<Req: Message, Resp: Message + Default>(
        &self,
        method: &str,
        req: &Req,
    ) -> Result<Resp, (String, String)> {
        let path = format!("/aide.local.v1.LocalService/{method}");
        let (status, _, body) = self.post(&path, "application/proto", &self.token, req.encode_to_vec()).await;
        if status == 200 {
            return Ok(Resp::decode_from_slice(&body).unwrap_or_else(|e| panic!("{} {method}: {e}", self.name)));
        }
        let v: Value =
            serde_json::from_slice(&body).unwrap_or_else(|e| panic!("{} {method}: {e}: {body:?}", self.name));
        Err((v["code"].as_str().unwrap_or("").into(), v["message"].as_str().unwrap_or("").into()))
    }

    async fn ok<Req: Message, Resp: Message + Default>(&self, method: &str, req: &Req) -> Resp {
        self.call(method, req).await.unwrap_or_else(|e| panic!("{} {method}: {e:?}", self.name))
    }

    /// The first n messages of a streaming call.
    async fn first<Req: Message, Resp: Message + Default>(&self, method: &str, req: &Req, n: usize) -> Vec<Resp> {
        let tcp = tokio::net::TcpStream::connect(("127.0.0.1", self.port)).await.unwrap();
        let (mut send, conn) = hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(tcp)).await.unwrap();
        tokio::spawn(conn);
        let msg = req.encode_to_vec();
        let mut env = vec![0u8];
        env.extend_from_slice(&(msg.len() as u32).to_be_bytes());
        env.extend_from_slice(&msg);
        let req = http::Request::post(format!("/aide.local.v1.LocalService/{method}"))
            .header("host", "127.0.0.1")
            .header("content-type", "application/connect+proto")
            .header("connect-protocol-version", "1")
            .header("authorization", format!("Bearer {}", self.token))
            .body(Full::new(Bytes::from(env)))
            .unwrap();
        let res = send.send_request(req).await.unwrap();
        assert_eq!(res.status().as_u16(), 200, "{} {method}", self.name);
        let mut body = res.into_body();
        let mut buf = bytes::BytesMut::new();
        let mut out = Vec::new();
        let read = async {
            while out.len() < n {
                while buf.len() >= 5 {
                    let len = u32::from_be_bytes(buf[1..5].try_into().unwrap()) as usize;
                    if buf.len() < 5 + len {
                        break;
                    }
                    let flags = buf[0];
                    buf.advance(5);
                    let m = buf.split_to(len);
                    assert_eq!(flags & 2, 0, "{} {method} ended: {}", self.name, String::from_utf8_lossy(&m));
                    out.push(Resp::decode_from_slice(&m).unwrap());
                    if out.len() == n {
                        return;
                    }
                }
                match body.frame().await {
                    Some(Ok(f)) => {
                        if let Ok(d) = f.into_data() {
                            buf.extend_from_slice(&d);
                        }
                    }
                    _ => panic!("{} {method}: the stream ended", self.name),
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(30), read).await.unwrap_or_else(|_| panic!("{} {method}", self.name));
        out
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        drop(self.stdin.take());
        let _ = self.child.wait();
    }
}

/// Waits up to 30 s for f to hold.
async fn eventually<F, Fut>(what: &str, mut f: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    for _ in 0..600 {
        if f().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("not within 30 s: {what}");
}

/// The machines a core lists: id, name, online, this device's own.
async fn machines(c: &Core) -> Vec<(String, String, bool, bool)> {
    let res: lv1::ListMachinesResponse = c.ok("ListMachines", &lv1::ListMachinesRequest::default()).await;
    let mut v: Vec<_> =
        res.machines.iter().map(|m| (m.machine_id.clone(), m.machine_name.clone(), m.online, m.local)).collect();
    v.sort();
    v
}

/// The devices a core lists: label, platform, and whether it is the one
/// asking.
async fn devices(c: &Core) -> Vec<(String, String, bool)> {
    let res: lv1::ListDevicesResponse = c.ok("ListDevices", &lv1::ListDevicesRequest::default()).await;
    let mut v: Vec<_> = res.devices.iter().map(|d| (d.label.clone(), d.platform.clone(), d.this_device)).collect();
    v.sort();
    v
}

async fn status(c: &Core) -> lv1::GetStatusResponse {
    c.ok("GetStatus", &lv1::GetStatusRequest::default()).await
}

/// What both cores answer a call they refuse: the same code and words.
async fn refused_alike<Req: Message, Resp: Message + Default + std::fmt::Debug>(
    g: &Core,
    r: &Core,
    method: &str,
    req: Req,
) -> (String, String) {
    let go = g.call::<Req, Resp>(method, &req).await.expect_err(method);
    let rust = r.call::<Req, Resp>(method, &req).await.expect_err(method);
    assert_eq!(rust, go, "{method}");
    go
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn local_api_beside_go() {
    let mut w = GoWorld::start();
    let (da, dg, dr) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());

    // The first device, a Rust core, sets the owner up.
    let a = Core::start("rust a", rust_core(), da.path());
    let setup = lv1::SetupRequest {
        relay_url: w.url.clone(),
        setup_code: w.code.clone(),
        account: ACCOUNT.into(),
        password: PASSWORD.into(),
        label: "phone a".into(),
        platform: "ios".into(),
        ..Default::default()
    };
    let _: lv1::SetupResponse = a.ok("Setup", &setup).await;

    // Then a Go core and a Rust core log in, as the app does.
    let g = Core::start("go", gomobile(), dg.path());
    let mut r = Core::start("rust", rust_core(), dr.path());

    // A call without the token, or with another, is refused alike.
    for c in [&g, &r] {
        for bad in ["", "nope"] {
            let (status, ct, body) =
                c.post("/aide.local.v1.LocalService/GetStatus", "application/proto", bad, Vec::new()).await;
            assert_eq!(status, 401, "{}", c.name);
            assert_eq!(ct, "application/json", "{}", c.name);
            assert_eq!(&body[..], br#"{"code":"unauthenticated","message":"missing or wrong token"}"#, "{}", c.name);
        }
    }
    let before_go: lv1::GetStatusResponse = g.ok("GetStatus", &lv1::GetStatusRequest::default()).await;
    let before_rust: lv1::GetStatusResponse = r.ok("GetStatus", &lv1::GetStatusRequest::default()).await;
    assert_eq!(
        (before_rust.initialized, before_rust.machine_only, before_rust.signed_out),
        (before_go.initialized, before_go.machine_only, before_go.signed_out)
    );
    let dg0: lv1::GetDiagnosticsResponse = g.ok("GetDiagnostics", &lv1::GetDiagnosticsRequest::default()).await;
    let dr0: lv1::GetDiagnosticsResponse = r.ok("GetDiagnostics", &lv1::GetDiagnosticsRequest::default()).await;
    assert_eq!(dr0.text, dg0.text);
    assert_eq!(dr0.text, "this device  not set up, owner \nits machine  none: it shares no coding agents\n");
    for (c, label) in [(&g, "go phone"), (&r, "rust phone")] {
        let login = lv1::LogInRequest {
            relay_url: w.url.clone(),
            account: ACCOUNT.into(),
            password: PASSWORD.into(),
            label: label.into(),
            platform: "ios".into(),
            ..Default::default()
        };
        let _: lv1::LogInResponse = c.ok("LogIn", &login).await;
    }

    // The status: the same owner, relay and account, connected.
    eventually("both cores connected", || async {
        status(&g).await.relay_connected && status(&r).await.relay_connected
    })
    .await;
    let (sg, sr) = (status(&g).await, status(&r).await);
    let key = |s: &lv1::GetStatusResponse| {
        (
            s.initialized,
            s.owner_id.clone(),
            s.relay_url.clone(),
            s.machine_only,
            s.signed_out,
            s.account.clone(),
            s.local_machine_enabled,
            s.removed,
            s.hosted,
        )
    };
    assert_eq!(key(&sr), key(&sg));
    assert!(!sr.device_key_id.is_empty() && sr.device_key_id != sg.device_key_id);

    // The diagnostics: alike, word for word.
    let dg1: lv1::GetDiagnosticsResponse = g.ok("GetDiagnostics", &lv1::GetDiagnosticsRequest::default()).await;
    let dr1: lv1::GetDiagnosticsResponse = r.ok("GetDiagnostics", &lv1::GetDiagnosticsRequest::default()).await;
    assert_eq!(dr1.text, dg1.text);
    assert_eq!(
        dr1.text,
        format!("this device  device, owner {}\nits machine  none: it shares no coding agents\n", sg.owner_id)
    );

    // The devices: the three, each core marking itself.
    let want = |me: &str| {
        let mut v: Vec<_> = ["go phone", "phone a", "rust phone"]
            .iter()
            .map(|l| (l.to_string(), "ios".to_string(), *l == me))
            .collect();
        v.sort();
        v
    };
    eventually("both list the three devices", || async {
        devices(&g).await == want("go phone") && devices(&r).await == want("rust phone")
    })
    .await;

    // A Go machine: listed alike, online.
    let build = w.machine("build-box").await;
    let listed = vec![(build.clone(), "build-box".to_string(), true, false)];
    eventually("both list the machine online", || async {
        machines(&g).await == listed && machines(&r).await == listed
    })
    .await;

    // The agents and the projects: alike.
    let cg: lv1::ListClientsResponse = g.ok("ListClients", &lv1::ListClientsRequest::default()).await;
    let cr: lv1::ListClientsResponse = r.ok("ListClients", &lv1::ListClientsRequest::default()).await;
    let ids = |c: &lv1::ListClientsResponse| {
        let mut v: Vec<_> = c.clients.iter().map(|c| (c.grant_id.clone(), c.label.clone())).collect();
        v.sort();
        v
    };
    assert_eq!(ids(&cr), ids(&cg));
    let pg: lv1::ListProjectsResponse = g.ok("ListProjects", &lv1::ListProjectsRequest::default()).await;
    let pr: lv1::ListProjectsResponse = r.ok("ListProjects", &lv1::ListProjectsRequest::default()).await;
    let projects = |p: &lv1::ListProjectsResponse| {
        let mut v: Vec<_> =
            p.projects.iter().map(|p| (p.machine_id.clone(), p.project_id.clone(), p.name.clone())).collect();
        v.sort();
        (v, p.unreachable.len())
    };
    assert_eq!(projects(&pr), projects(&pg));

    // What the calls refuse, and with which words: alike.
    let code = |c: &str, m: &str| (c.to_string(), m.to_string());
    assert_eq!(
        refused_alike::<_, lv1::SetAgentCategoryResponse>(
            &g,
            &r,
            "SetAgentCategory",
            lv1::SetAgentCategoryRequest { machine_id: build.clone(), ..Default::default() }
        )
        .await,
        code("invalid_argument", "which coding agent?")
    );
    assert_eq!(
        refused_alike::<_, lv1::SetAgentDefaultsResponse>(
            &g,
            &r,
            "SetAgentDefaults",
            lv1::SetAgentDefaultsRequest { machine_id: build.clone(), ..Default::default() }
        )
        .await,
        code("invalid_argument", "no defaults")
    );
    assert_eq!(
        refused_alike::<_, lv1::SetAgentPausedResponse>(
            &g,
            &r,
            "SetAgentPaused",
            lv1::SetAgentPausedRequest {
                machine_id: build.clone(),
                agent: "fake".into(),
                resume_at: buffa::MessageField::some(Default::default()),
                ..Default::default()
            }
        )
        .await,
        code("invalid_argument", "resume_at goes with paused")
    );
    refused_alike::<_, aide_proto::aide::machine::v1::ChangeAgentAccountResponse>(
        &g,
        &r,
        "ChangeMachineAgentAccount",
        lv1::ChangeMachineAgentAccountRequest { machine_id: build.clone(), ..Default::default() },
    )
    .await;
    assert_eq!(
        refused_alike::<_, lv1::RenameProjectResponse>(&g, &r, "RenameProject", lv1::RenameProjectRequest::default())
            .await,
        code("invalid_argument", "which project?")
    );
    assert_eq!(
        refused_alike::<_, lv1::MergeProjectsResponse>(
            &g,
            &r,
            "MergeProjects",
            lv1::MergeProjectsRequest { keep_project_id: "p".into(), ..Default::default() }
        )
        .await,
        code("invalid_argument", "which projects?")
    );
    assert_eq!(
        refused_alike::<_, lv1::UpdateClientResponse>(&g, &r, "UpdateClient", lv1::UpdateClientRequest::default())
            .await,
        code("invalid_argument", "missing spec")
    );
    assert_eq!(
        refused_alike::<_, lv1::SessionResponse>(&g, &r, "StartSession", lv1::StartSessionRequest::default()).await,
        code("invalid_argument", "no session to start")
    );
    assert_eq!(
        refused_alike::<_, lv1::StopScreenResponse>(&g, &r, "StopScreen", lv1::StopScreenRequest::default()).await,
        code("unimplemented", "remote desktop was removed")
    );
    assert_eq!(
        refused_alike::<_, lv1::ListWorkflowsResponse>(&g, &r, "ListWorkflows", lv1::ListWorkflowsRequest::default())
            .await,
        code("unimplemented", "ListWorkflows was retired by #270")
    );
    assert_eq!(
        refused_alike::<_, lv1::RenameMachineResponse>(
            &g,
            &r,
            "RenameMachine",
            lv1::RenameMachineRequest { machine_id: "nope".into(), machine_name: "x".into(), ..Default::default() }
        )
        .await,
        code("not_found", "no machine \"nope\"")
    );
    assert_eq!(
        refused_alike::<_, lv1::CheckAgentsResponse>(&g, &r, "CheckAgents", lv1::CheckAgentsRequest::default()).await,
        code("failed_precondition", "this computer shares no coding agents")
    );
    refused_alike::<_, lv1::SessionResponse>(
        &g,
        &r,
        "InterruptSession",
        lv1::InterruptSessionRequest { session_id: "nope".into(), ..Default::default() },
    )
    .await;

    // A change from the Rust core: seen there at once (the local API brings
    // its lists up to date after it), by the machine, and by the Go core.
    let _: lv1::RenameMachineResponse = r
        .ok(
            "RenameMachine",
            &lv1::RenameMachineRequest {
                machine_id: build.clone(),
                machine_name: "Build Box 2".into(),
                ..Default::default()
            },
        )
        .await;
    let renamed = vec![(build.clone(), "build-box-2".to_string(), true, false)];
    assert_eq!(machines(&r).await, renamed);
    assert_eq!(w.state(&build).await["name"], "build-box-2");
    eventually("the Go core lists the new name", || async { machines(&g).await == renamed }).await;

    // The screens' first message: everything, alike.
    let wg: Vec<lv1::WatchResponse> = g.first("Watch", &lv1::WatchRequest::default(), 1).await;
    let wr: Vec<lv1::WatchResponse> = r.first("Watch", &lv1::WatchRequest::default(), 1).await;
    let screen = |m: &lv1::WatchResponse| {
        let mut ms: Vec<_> =
            m.machines.iter().map(|m| (m.machine_id.clone(), m.machine_name.clone(), m.online)).collect();
        ms.sort();
        let mut ds: Vec<_> = m.devices.iter().map(|d| d.label.clone()).collect();
        ds.sort();
        let st = m.status.as_option().map(|s| (s.initialized, s.owner_id.clone(), s.relay_url.clone()));
        (m.reset, st, ms, ds, m.clients.len(), m.projects.len(), m.sessions.len())
    };
    assert_eq!(screen(&wr[0]), screen(&wg[0]));
    assert!(wr[0].reset);

    // The session changes' first message: the machines to look at again.
    let sg: Vec<lv1::WatchSessionsResponse> = g.first("WatchSessions", &lv1::WatchSessionsRequest::default(), 1).await;
    let sr: Vec<lv1::WatchSessionsResponse> = r.first("WatchSessions", &lv1::WatchSessionsRequest::default(), 1).await;
    assert_eq!(sr[0].machines_changed, sg[0].machines_changed);
    assert_eq!(sr[0].sessions.len(), sg[0].sessions.len());

    // Paused, resumed and told the network changed, as the app does: the
    // Rust core answers again after.
    r.order("pause").await;
    r.order("resume").await;
    r.order("network").await;
    eventually("the Rust core connected again", || async {
        r.call::<_, lv1::GetStatusResponse>("GetStatus", &lv1::GetStatusRequest::default())
            .await
            .is_ok_and(|s| s.relay_connected)
    })
    .await;
    drop((a, g, r));
}

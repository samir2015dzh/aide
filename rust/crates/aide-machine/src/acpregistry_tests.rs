use std::io::{BufRead as _, BufReader, Write as _};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use aide_catalog::acpregistry::current_platform;
use aide_provider::{Check, Decision, EventKind, Gate, Input, Mode, Model, ModelCatalog, StartSpec, Started};
use serde_json::{Value, json};
use sha2::Digest as _;

use super::*;
use crate::customagents::tests::{agent, fake_acp, open_with, var, wait_agent};
use crate::machine::Providers;
use crate::sessions::tests_m16::{Recorder, harness_with, wait_for};
use crate::sessions::{Limits, Principal, PrincipalKind};

/// `httptest.NewServer`: answers GET path with what handler gives it, else
/// 404; its address.
fn serve(handler: impl Fn(&str, &str) -> Option<Vec<u8>> + Send + 'static) -> String {
    let ln = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", ln.local_addr().unwrap());
    let base = url.clone();
    std::thread::spawn(move || {
        for s in ln.incoming().flatten() {
            let mut r = BufReader::new(&s);
            let mut first = String::new();
            let _ = r.read_line(&mut first);
            let mut line = String::new();
            while r.read_line(&mut line).is_ok_and(|n| n > 2) {
                line.clear();
            }
            let path = first.split(' ').nth(1).unwrap_or_default();
            let (code, body) = handler(path, &base).map_or(("404 Not Found", Vec::new()), |b| ("200 OK", b));
            let mut w = &s;
            let _ = write!(w, "HTTP/1.1 {code}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            let _ = w.write_all(&body);
        }
    });
    url
}

/// A zip of these files, and its SHA-256.
fn zip_of(files: &[(&str, &[u8])]) -> (Vec<u8>, String) {
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, data) in files {
        w.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
        w.write_all(data).unwrap();
    }
    let b = w.finish().unwrap().into_inner();
    let sum = sha2::Sha256::digest(&b).iter().map(|x| format!("{x:02x}")).collect();
    (b, sum)
}

fn registry(data_dir: &Path, url: &str) -> Arc<Registry> {
    Arc::new(Registry::new(Options {
        data_dir: Some(data_dir.to_path_buf()),
        url: format!("{url}/registry.json"),
        ..Default::default()
    }))
}

fn install(id: &str, name: &str) -> mv1::InstallACPRegistryAgentRequest {
    mv1::InstallACPRegistryAgentRequest { registry_id: id.into(), name: name.into(), ..Default::default() }
}

/// TestNativeAgentsClaimNoModelSwitchInSession: Pi, oh-my-pi and ZCode run
/// the model they were started with: they claim no model switch within a
/// session (工单 #297 条目 32).
#[test]
fn native_agents_claim_no_model_switch_in_session() {
    for name in ["pi", "omp", "zcode"] {
        let c = default_capabilities_for(name, false);
        assert!(!c.switch_model_in_session && !c.steer && !c.fork && !c.images, "{name} claims more than it does");
    }
}

/// A side chat is offered only where the agent can be held to changing
/// nothing.
#[test]
fn side_chat_only_where_read_only_is_held() {
    for (name, want) in [("claude", true), ("codex", true), ("antigravity", false), ("gemini", false), ("pi", false)] {
        let c = capabilities_proto(&default_capabilities_for(name, true));
        assert_eq!(c.side_chat, want, "{name}");
    }
}

/// A real turn on the agent: a prompt, a tool call, its approval, the file
/// written, and the end; its models as the session told them.
async fn real_turn(m: &Arc<Machine>, name: &str, work_dir: &Path, want: &[&str]) {
    let p = m.provider(name).expect("its provider");
    let gated = Arc::new(Mutex::new(Vec::new()));
    let g = gated.clone();
    let file = format!("{name}.txt");
    let spec = StartSpec {
        work_dir: work_dir.to_string_lossy().into_owned(),
        prompt: format!("write {file} hello-from-{name}"),
        gate: Some(Gate::new(move |a| {
            g.lock().unwrap().push(a.name.clone());
            Decision::allow()
        })),
        ..Default::default()
    };
    let Started { session, mut events } = p.start(spec).await.unwrap();
    let (mut call, mut result, mut done, mut models) = (false, false, false, Vec::new());
    let turn = async {
        while let Some(ev) = events.recv().await {
            match ev.kind {
                EventKind::Ref => {
                    models.extend(ev.offers.iter().flat_map(|o| o.models.iter().map(|m| m.id.clone())));
                }
                EventKind::ToolCall => call = true,
                EventKind::ToolResult => result = true,
                EventKind::TurnCompleted => {
                    done = true;
                    return;
                }
                EventKind::Error => panic!("{name} failed: {}", ev.text),
                _ => {}
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(20), turn).await.expect("a turn");
    assert!(call && result && done, "{name} incomplete turn: {call} {result} {done}");
    assert_eq!(models, want, "{name}'s live models");
    let b = std::fs::read_to_string(work_dir.join(&file)).unwrap();
    assert_eq!(b.trim(), format!("hello-from-{name}"));
    assert!(!gated.lock().unwrap().is_empty(), "{name}: no approval asked");
    assert!(session.steer(Input { text: "nudge".into(), ..Default::default() }).await.is_err(), "{name} steered");
    // An ACP agent rolls back as any other: worktree reset, fresh
    // conversation (审计 F).
    assert!(p.as_rollbacker().expect("a rollbacker").can_rollback_conversation().0, "{name} must roll back");
    let _ = session.close().await;
}

/// TestGenericACPRegistryAndLocalEndToEnd (工单 #110): no ACP entries on a
/// machine without them; an official Registry agent installed, its SHA-256
/// checked, and a local command registered with its arguments; both speak
/// ACP version 1, run a real turn, list the models they report and declare
/// their capabilities truthfully; removing the Registry's cleans up its
/// folder.
#[tokio::test(flavor = "multi_thread")]
async fn registry_and_local_agents_end_to_end() {
    let bin = fake_acp();
    let entry = format!("bin/regacp{}", std::env::consts::EXE_SUFFIX);
    let (archive, sha) = zip_of(&[(&entry, &std::fs::read(&bin).unwrap())]);
    let want = sha.clone();
    let state = tempfile::tempdir().unwrap();
    let kept = state.path().to_string_lossy().into_owned();
    let local_state = var("FAKE_ACP_STATE", &kept);
    let url = serve(move |path, base| match path {
        "/registry.json" => {
            let target = json!({"archive": format!("{base}/regacp.zip"), "cmd": "./bin/regacp", "args": ["--registry-flag"],
                "env": {"FAKE_ACP_CONFIG": "1", "FAKE_ACP_MODELS": "reg-fast,reg-pro", "FAKE_ACP_STATE": kept}, "sha256": sha});
            let mut binary = serde_json::Map::new();
            binary.insert(current_platform(), target);
            let e = json!({"id": "reg-demo-acp", "name": "Registry Demo ACP", "version": "1.2.3", "license": "Apache-2.0",
                "description": "Mock official ACP Registry agent for #110 E2E", "distribution": {"binary": Value::Object(binary)}});
            Some(json!({"version": "1.0.0", "agents": [e]}).to_string().into_bytes())
        }
        "/regacp.zip" => Some(archive.clone()),
        _ => None,
    });
    let (data, work) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let m = open_with(data.path(), Providers::new());
    m.set_acp_registry(registry(data.path(), &url));

    // 1. No ACP agents here: none shown.
    let shown = m.status().agents;
    assert!(shown.iter().all(|a| !a.custom && a.name != "reg-demo-acp" && a.name != "local-acp"), "{shown:?}");
    // 2. The Registry's list: supported, verified, not installed.
    let l = m.list_acp_registry(true).await;
    assert!(l.source == "remote" && l.entries.len() == 1, "{l:?}");
    let e = &l.entries[0];
    assert!(e.supported && e.sha256_verified && !e.installed, "{e:?}");
    // 3. Installed into a folder of its own.
    let inst = m.install_acp_registry_agent(&install("reg-demo-acp", "")).await.unwrap();
    assert!(
        inst.sha256 == want && inst.agent.source == "registry" && inst.agent.registry_id == "reg-demo-acp",
        "{inst:?}"
    );
    // 4. A local command with explicit arguments.
    let local = mv1::CustomAgent {
        name: "local-acp".into(),
        command: bin,
        args: vec!["--local-arg".into(), "hello world".into()],
        env: vec![
            local_state,
            var("FAKE_ACP_CONFIG", "1"),
            var("FAKE_ACP_FORK", "1"),
            var("FAKE_ACP_IMAGES", "1"),
            var("FAKE_ACP_MODELS", "local-alpha,local-beta"),
        ],
        ..Default::default()
    };
    m.save_custom_agent(Some(&local)).unwrap();
    // 审计 D: installing under the name of an existing custom agent is
    // refused, not a silent overwrite of it (and its secrets).
    let e = m.install_acp_registry_agent(&install("reg-demo-acp", "local-acp")).await.unwrap_err();
    assert!(crate::text(&e).contains("already used"), "install over local-acp: {}", crate::text(&e));
    // Again under its own name: upgraded.
    m.install_acp_registry_agent(&install("reg-demo-acp", "reg-demo-acp")).await.unwrap();

    // Both tested: version 1, their capabilities and models.
    let ids = |ms: &[mv1::AgentModel]| ms.iter().map(|m| m.id.clone()).collect::<Vec<_>>();
    let r = m.test_custom_agent(inst.agent.as_option()).await.unwrap();
    assert!(r.ok && r.protocol_version == 1, "{r:?}");
    let c = &r.capabilities; // its session offers a mode, no efforts
    assert!(
        !c.fork && c.rollback && !c.steer && !c.login_in_aide && !c.usage && !c.select_effort && c.select_mode,
        "registry agent capabilities not truthful: {c:?}"
    );
    assert_eq!(ids(&r.models), ["reg-fast", "reg-pro"]);
    let r = m.test_custom_agent(Some(&local)).await.unwrap();
    assert!(r.ok && r.protocol_version == 1, "{r:?}");
    let c = &r.capabilities;
    assert!(c.fork && c.images && c.rollback && !c.steer, "local agent capabilities not truthful: {c:?}");
    assert_eq!(ids(&r.models), ["local-alpha", "local-beta"]);

    // The status shows both once checked.
    let ready = |a: &mv1::AgentStatus| a.available && !a.checking;
    let a = wait_agent(&m, "reg-demo-acp", ready).await;
    assert!(
        a.source == "registry" && a.registry_id == "reg-demo-acp" && a.protocol_version == 1 && a.login_unconfirmed,
        "{a:?}"
    );
    let a = wait_agent(&m, "local-acp", ready).await;
    assert!(a.source == "local" && a.protocol_version == 1 && a.capabilities.fork && a.capabilities.rollback, "{a:?}");

    // 5. A real turn on both.
    real_turn(&m, "reg-demo-acp", work.path(), &["reg-fast", "reg-pro"]).await;
    real_turn(&m, "local-acp", work.path(), &["local-alpha", "local-beta"]).await;
    let l = m.list_acp_registry(false).await;
    assert!(l.entries[0].installed && l.entries[0].installed_as == "reg-demo-acp", "{l:?}");

    // 6. Removed: its folder goes.
    assert!(Path::new(&inst.install_dir).exists());
    m.remove_custom_agent("reg-demo-acp").unwrap();
    assert!(!Path::new(&inst.install_dir).exists(), "its folder stayed");
    assert!(agent(&m, "reg-demo-acp").is_none());
    m.close();
}

const OWN_HOME: &str = "AIDE_TEST_OWN_HOME";

/// TestInstallAntigravityProgram, in a process of its own: HOME is the
/// process's.
#[test]
fn install_antigravity_program() {
    let home = tempfile::tempdir().unwrap();
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "acpregistry::tests::install_antigravity_program_at_home", "--ignored", "--nocapture"])
        .env(OWN_HOME, fake_acp())
        .env("HOME", home.path())
        .env("FAKE_ACP_STATE", home.path().join("state"))
        .env("USERPROFILE", home.path())
        .output()
        .unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success() && text.contains("1 passed"), "{text}");
}

/// TestInstallAntigravityProgram (工单 #133): on a computer with no
/// Antigravity ACP server, installing the registry's antigravity-acp puts
/// Google's archive, its SHA-256 checked, where the built-in antigravity
/// agent looks for it — not as a custom agent beside it — and it is done
/// once the agent is found there. A download that is not the one the
/// registry names is refused, and nothing is left for the agent to find.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "run by install_antigravity_program, with a HOME of its own"]
async fn install_antigravity_program_at_home() {
    let Ok(bin) = std::env::var(OWN_HOME) else { return };
    let home = crate::roots::home_dir().unwrap();
    let cmd = if cfg!(windows) { "agy_acp_server.exe" } else { "agy_acp_server.par" };
    let (archive, good) =
        zip_of(&[(cmd, &std::fs::read(bin).unwrap()), ("localharness_external/README", b"kept beside the server\n")]);
    let want = Arc::new(Mutex::new(good.clone()));
    let w = want.clone();
    let url = serve(move |path, base| match path {
        "/registry.json" => {
            let mut binary = serde_json::Map::new();
            let sha = w.lock().unwrap().clone();
            let target = json!({"archive": format!("{base}/agy.zip"), "cmd": format!("./{cmd}"), "sha256": sha});
            binary.insert(current_platform(), target);
            let e = json!({"id": "antigravity-acp", "name": "Google Antigravity", "version": "1.5.2",
                "distribution": {"binary": Value::Object(binary)}});
            Some(json!({"version": "1.0.0", "agents": [e]}).to_string().into_bytes())
        }
        "/agy.zip" => Some(archive.clone()),
        _ => None,
    });
    let mut ps = Providers::new();
    for p in acp::providers("") {
        if p.name() == "antigravity" {
            ps.insert("antigravity".into(), Arc::new(p));
        }
    }
    let data = tempfile::tempdir().unwrap();
    let m = open_with(data.path(), ps);
    m.set_acp_registry(registry(data.path(), &url));
    crate::wait_checked(m.check_agents(true, Duration::ZERO)).await;
    assert!(!m.provider_info("antigravity").await.available, "found before its server was installed");
    // Listed as the built-in agent's, not as one to install as a custom
    // agent.
    let l = m.list_acp_registry(true).await.entries;
    assert!(l.len() == 1 && !l[0].supported && !l[0].installed, "listed before: {l:?}");

    // Not the download the registry names: refused, nothing installed.
    *want.lock().unwrap() = "0".repeat(64);
    m.set_acp_registry(registry(data.path(), &url));
    let e = m.install_acp_registry_agent(&install("antigravity-acp", "")).await.unwrap_err();
    assert!(crate::text(&e).contains("SHA-256"), "a download not the registry's: {}", crate::text(&e));
    let dir = PathBuf::from(acp::antigravity_dir(&home, std::env::consts::OS));
    assert!(!dir.join(cmd).exists(), "a refused download was installed");

    *want.lock().unwrap() = good.clone();
    m.set_acp_registry(registry(data.path(), &url));
    let r = m.install_acp_registry_agent(&install("antigravity-acp", "")).await.unwrap();
    assert!(
        r.agent.name == "antigravity"
            && r.agent.source == "builtin"
            && Path::new(&r.install_dir) == dir
            && r.sha256 == good,
        "installed: {r:?}"
    );
    assert!(dir.join("localharness_external/README").exists(), "what the archive keeps beside the server");
    let i = m.provider_info("antigravity").await;
    assert!(i.available && Path::new(&i.binary) == dir.join(cmd), "after the install: {i:?}");
    assert!(m.status().agents.iter().all(|a| !a.custom), "installed as a custom agent too");
    let l = m.list_acp_registry(false).await.entries;
    assert!(l.len() == 1 && l[0].installed && l[0].installed_as == "antigravity", "listed after: {l:?}");
    m.close();
}

/// `modesRecorder`: an agent that advertises permission modes and a
/// default; and `catalogRecorder`'s model catalogs.
#[derive(Default)]
struct Agy {
    rec: Recorder,
    modes: bool,
    catalogs: Mutex<Vec<ModelCatalog>>,
}

#[async_trait::async_trait]
impl Provider for Agy {
    fn name(&self) -> String {
        "antigravity".into()
    }
    async fn discover(&self, c: Check) -> Info {
        let mut i = self.rec.discover(c).await;
        if self.modes {
            i.name = "antigravity".into();
            let mode = |id: &str| Mode { id: id.into(), ..Default::default() };
            i.modes = vec![mode("read-only"), mode("workspace-write"), mode("danger-full-access")];
            i.own.mode = "workspace-write".into();
        }
        i
    }
    async fn start(&self, spec: StartSpec) -> std::result::Result<Started, aide_provider::Error> {
        self.rec.start(spec).await
    }
    fn model_catalogs(&self) -> Vec<ModelCatalog> {
        self.catalogs.lock().unwrap().clone()
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// TestAntigravityStartWithoutModeTakesAdvertisedDefault and
/// TestAntigravityProjectPresetOnlyWhereItHasTheMode: a session started
/// without a mode runs with the default the agent advertises, not an empty
/// pass-through one (审计 C); a project's DSH preset is its mode where
/// Antigravity has one of that name (工单 #111), and one of DSH's own does
/// not refuse its sessions.
#[tokio::test]
async fn antigravity_mode_at_start() {
    for (preset, want) in [("read-only", "read-only"), ("plan", "workspace-write"), ("", "workspace-write")] {
        let r = Arc::new(Agy { modes: true, ..Default::default() });
        let h = harness_with(Limits::default_limits(), vec![("antigravity", r.clone())]);
        h.n.st.set_project_dsh_preset("demo", preset).unwrap();
        let id = h.start_agent("antigravity", "say ok").await;
        idle(&h.n, &h.p, &id).await;
        assert_eq!(r.rec.spec(0).mode, want, "preset {preset:?}");
    }
}

async fn idle(n: &Machine, p: &Principal, id: &str) {
    wait_for("session idle", || {
        n.sessions
            .get(p, id)
            .is_ok_and(|s| s.status == aide_proto::aide::session::v1::SessionStatus::SESSION_STATUS_IDLE)
    })
    .await;
}

/// TestModelCatalogVisibility.
#[tokio::test]
async fn model_catalog_visibility() {
    use aide_identity::pb::{Grant, TaskVisibility};
    let r = Arc::new(Agy::default());
    let h = harness_with(Limits::default_limits(), vec![("antigravity", r.clone())]);
    let one = h.start_agent("antigravity", "say ok").await;
    idle(&h.n, &h.p, &one).await;
    let other = Principal::client("other", h.p.grant.clone().unwrap());
    let req = aide_proto::aide::session::v1::StartSessionRequest {
        project_id: "demo".into(),
        agent: "antigravity".into(),
        prompt: "say ok".into(),
        ..Default::default()
    };
    let two = h.n.sessions.start(&other, &req).await.unwrap().session_id;
    idle(&h.n, &other, &two).await;
    assert_eq!(r.rec.spec(0).model_scope, format!("demo/{one}"), "scope not passed");
    let model = |id: &str| Model { id: id.into(), ..Default::default() };
    let cat = |scope: String, state: &str, source: &str| ModelCatalog {
        scope,
        state: state.into(),
        source: source.into(),
        ..Default::default()
    };
    *r.catalogs.lock().unwrap() = vec![
        cat("isolated".into(), "session_required", "acp_initialize"),
        ModelCatalog {
            models: vec![model("one")],
            default_model: "one".into(),
            observed_at: Some(SystemTime::now()),
            expires_at: Some(SystemTime::now() + Duration::from_secs(60)),
            ..cat(format!("demo/{one}"), "known", "acp_session")
        },
        ModelCatalog { models: vec![model("two")], ..cat(format!("demo/{two}"), "known", "acp_session") },
    ];
    let third = |agent: &str, project: &str| {
        let g = Grant {
            agents: vec![agent.into()],
            project_ids: vec![project.into()],
            task_visibility: TaskVisibility::TASK_VISIBILITY_ALL.into(),
            ..Default::default()
        };
        Principal::client("third", g)
    };
    for (name, p, want) in [
        ("owner", Some(Principal::owner()), 3),
        ("own", Some(h.p.clone()), 2),
        ("all", Some(third("antigravity", "demo")), 3),
        ("other-project", Some(third("antigravity", "elsewhere")), 1),
        ("other-agent", Some(third("codex", "*")), 0),
        ("anonymous", None, 0),
    ] {
        assert!(p.as_ref().is_none_or(|p| (p.kind == PrincipalKind::Owner) == (name == "owner")));
        let st = h.n.status_for(p.as_ref());
        let a = st.agents.iter().find(|a| a.name == "antigravity").expect("antigravity");
        assert_eq!(a.model_catalogs.len(), want, "{name}: {:?}", a.model_catalogs);
        assert!(a.models.is_empty() && a.own.is_unset(), "a session's observation became machine-wide");
    }
}

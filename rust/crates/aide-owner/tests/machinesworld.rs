//! aide-owner with Go machines on the Go relay (testdata/goworld): the
//! machines listed, renamed (and the names refused as Go refuses them),
//! paused, projects added as one folder one project and merged (Go's
//! TestLocalAPIOneFolderOneProject, end to end), the owner's agents listed,
//! their grants changed, renamed, filed and revoked, which every machine
//! that answers applies at once, the devices listed and one signed out, a
//! machine removed,
//! and one gone offline said so.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use aide_owner::{Config, Device, Owner};
use aide_proto::aide::local::v1::{AddProjectRequest, GrantSpec, MergeProjectsRequest, Project, SetupRequest};
use connectrpc::ErrorCode;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

const ACCOUNT: &str = "owner";
const PASSWORD: &str = "correct horse battery";

fn helper() -> &'static Path {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let bin = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("aide-owner-goworld-machines");
        let st = Command::new("go")
            .current_dir(&repo)
            .args(["build", "-o"])
            .arg(&bin)
            .arg("./rust/crates/aide-owner/tests/testdata/goworld")
            .status()
            .expect("go build");
        assert!(st.success(), "go build of goworld failed");
        bin
    })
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
        let mut child = Command::new(helper()).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("goworld");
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

/// Waits up to 20 s for f to hold.
async fn eventually<F, Fut>(what: &str, mut f: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    for _ in 0..400 {
        if f().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("not within 20 s: {what}");
}

fn err_of<T: std::fmt::Debug>(r: aide_owner::Result<T>) -> (ErrorCode, String) {
    let e = r.unwrap_err();
    (e.code, aide_owner::text(&e))
}

/// The owner's agents, once the replica took in the change before (the
/// local API has it do so after each change).
async fn clients(o: &Arc<Owner>) -> Vec<aide_proto::aide::local::v1::Client> {
    o.wrote(true, true, &[]).await;
    o.list_clients().await.unwrap()
}

/// The owner's devices, likewise.
async fn devices(o: &Arc<Owner>) -> Vec<aide_proto::aide::local::v1::Device> {
    o.wrote(true, true, &[]).await;
    o.list_devices().await.unwrap()
}

/// The machine's projects, once the replica took in the change before
/// (the local API has it do so after each change).
async fn projects(o: &Arc<Owner>, machine_id: &str) -> std::collections::HashMap<String, Project> {
    o.wrote(true, false, &[machine_id.to_string()]).await;
    let res = o.list_projects(machine_id).await.unwrap();
    assert!(res.unreachable.is_empty(), "{:?}", res.unreachable);
    res.projects.into_iter().map(|p| (p.project_id.clone(), p)).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn owner_with_go_machines() {
    let mut w = GoWorld::start();
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = Config::new(dir.path());
    cfg.log = Arc::new(|_, _, _| {});
    let dev = Device::open(cfg).unwrap();
    let stop = CancellationToken::new();
    let (d, s) = (dev.clone(), stop.clone());
    let running = tokio::spawn(async move { d.run(s).await });
    let o = dev.owner();
    o.setup(&SetupRequest {
        relay_url: w.url.clone(),
        setup_code: w.code.clone(),
        account: ACCOUNT.into(),
        password: PASSWORD.into(),
        label: "rust pc".into(),
        platform: "linux".into(),
        ..Default::default()
    })
    .await
    .unwrap();

    // Two Go machines: listed by the names they asked for, online.
    let build = w.machine("build-box").await;
    let lab = w.machine("lab-pc").await;
    let ms = o.list_machines().await.unwrap();
    let names: Vec<_> = ms.iter().map(|m| (m.machine_name.as_str(), m.online, m.local)).collect();
    assert_eq!(names, vec![("build-box", true, false), ("lab-pc", true, false)], "{ms:?}");
    assert!(ms.iter().all(|m| !m.version.is_empty()), "{ms:?}");

    // Renamed: as a machine name goes; refused as Go refuses it.
    o.rename_machine(&build, "Build Box 2").await.unwrap();
    eventually("the machine takes its new name", || {
        let (o, id) = (o.clone(), build.clone());
        async move { o.list_machines().await.unwrap().iter().any(|m| m.machine_id == id && m.machine_name == "build-box-2") }
    })
    .await;
    o.wrote(true, true, &[]).await; // as the local API does after a change
    assert_eq!(w.state(&build).await["name"], "build-box-2");
    assert_eq!(err_of(o.rename_machine("nope", "x").await), (ErrorCode::NotFound, "no machine \"nope\"".into()));
    assert_eq!(
        err_of(o.rename_machine(&lab, "build-box-2").await),
        (ErrorCode::AlreadyExists, "a machine named \"build-box-2\" already exists".into())
    );
    assert_eq!(err_of(o.rename_machine(&lab, "我的电脑").await).0, ErrorCode::InvalidArgument);
    // By its name too.
    o.rename_machine("lab-pc", "lab").await.unwrap();
    assert_eq!(w.state(&lab).await["name"], "lab");

    // Paused, and resumed.
    o.set_machine_paused(&build, true).await.unwrap();
    assert_eq!(w.state(&build).await["paused"], true);
    o.set_machine_paused(&build, false).await.unwrap();
    assert_eq!(w.state(&build).await["paused"], false);
    o.recheck_agents(&build, false, "").await.unwrap();

    // One folder, one project (工单 #297): a folder added for one agent,
    // then for another under another id, is one project for both, and
    // AddProject says which; two projects made one folder are listed as
    // such, and MergeProjects folds them.
    let (folder, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let path = folder.path().to_str().unwrap().to_string();
    let add = |id: &str, path: &str, agent: &str| AddProjectRequest {
        machine_id: build.clone(),
        project_id: id.into(),
        path: path.into(),
        agents: vec![agent.into()],
        ..Default::default()
    };
    assert_eq!(o.add_project(&add("acme", &path, "claude")).await.unwrap(), "acme");
    assert_eq!(o.add_project(&add("acme-2", &format!("{path}/"), "codex")).await.unwrap(), "acme");
    let ps = projects(&o, &build).await;
    assert_eq!(ps.len(), 1, "{ps:?}");
    assert_eq!(ps["acme"].agents, vec!["claude".to_string(), "codex".to_string()]);
    assert_eq!(ps["acme"].machine_id, build);
    o.add_project(&add("other", other.path().to_str().unwrap(), "codex")).await.unwrap();
    assert_eq!(o.add_project(&add("other", &path, "codex")).await.unwrap(), "acme");
    let ps = projects(&o, &build).await;
    assert_eq!((ps["other"].duplicate_of.as_str(), ps["acme"].duplicate_of.as_str()), ("acme", ""), "{ps:?}");
    let merge = |drops: Vec<String>| MergeProjectsRequest {
        machine_id: build.clone(),
        keep_project_id: "acme".into(),
        drop_project_ids: drops,
        ..Default::default()
    };
    assert!(o.merge_projects(&merge(vec![])).await.is_err(), "merged nothing");
    o.merge_projects(&merge(vec!["other".into()])).await.unwrap();
    // The machine's watch tells of the merge too, maybe after the
    // replica read its projects again.
    eventually("the merge is listed", || {
        let (o, id) = (o.clone(), build.clone());
        async move { projects(&o, &id).await.len() == 1 }
    })
    .await;
    let ps = projects(&o, &build).await;
    assert_eq!(ps.len(), 1, "{ps:?}");
    assert!(ps.contains_key("acme"));
    // Every machine's projects: the lab has none.
    let all = o.list_projects("").await.unwrap();
    assert!(all.unreachable.is_empty() && all.projects.iter().all(|p| p.machine_id == build), "{all:?}");

    // An agent: listed, its grant changed (every machine told), renamed,
    // filed, revoked.
    let cli = aide_identity::SoftwareKey::generate();
    let cli_pub = aide_identity::marshal_public_key(&aide_identity::Signer::public(&cli));
    o.issue_local_client(&cli_pub, "my cli").await.unwrap();
    let cs = clients(&o).await;
    assert_eq!(cs.len(), 1, "{cs:?}");
    let c = &cs[0];
    let grant = c.grant_id.clone();
    assert_eq!((c.label.as_str(), c.grant_version, c.revoked), ("my cli", 1, false));
    assert_eq!(c.client_id, aide_identity::client_id(&cli_pub));
    assert_eq!(c.spec.ttl_days, 0, "the CLI's grant does not expire");

    let (v, acks) = o
        .update_client(
            &grant,
            &GrantSpec { label: "my cli".into(), project_ids: vec!["acme".into()], ttl_days: 7, ..Default::default() },
        )
        .await
        .unwrap();
    assert_eq!(v, 2);
    let mut told: Vec<_> = acks.iter().map(|a| (a.machine_id.clone(), a.ok, a.error.clone())).collect();
    told.sort();
    let mut want = vec![(build.clone(), true, String::new()), (lab.clone(), true, String::new())];
    want.sort();
    assert_eq!(told, want);
    let c = clients(&o).await.remove(0);
    assert_eq!((c.grant_version, c.spec.project_ids.clone(), c.spec.ttl_days), (2, vec!["acme".to_string()], 7));

    assert_eq!(o.rename_client(&grant, " renamed \t cli ", Some("letter"), &[]).await.unwrap(), 3);
    let c = clients(&o).await.remove(0);
    assert_eq!((c.label.as_str(), c.icon.as_str(), c.spec.ttl_days), ("renamed cli", "letter", 7));
    assert_eq!(
        err_of(o.rename_client(&grant, " \t ", None, &[]).await),
        (ErrorCode::InvalidArgument, "a name is 1 to 64 bytes".into())
    );
    assert_eq!(
        err_of(o.rename_client(&grant, "x", Some("nope"), &[]).await),
        (ErrorCode::InvalidArgument, "unknown icon \"nope\"".into())
    );
    assert_eq!(
        err_of(o.rename_client(&grant, "x", Some("image"), &[]).await),
        (ErrorCode::InvalidArgument, "the icon \"image\" needs a picture".into())
    );

    assert_eq!(o.set_client_category(&grant, "local", &build).await.unwrap(), 4);
    assert_eq!(o.set_client_category(&grant, "local", &build).await.unwrap(), 4, "unchanged: no new version");
    let c = clients(&o).await.remove(0);
    assert_eq!((c.category.as_str(), c.category_machine_id.as_str()), ("local", build.as_str()));
    assert_eq!(o.set_client_category(&grant, "personal", &build).await.unwrap(), 5);
    let c = clients(&o).await.remove(0);
    assert_eq!((c.category.as_str(), c.category_machine_id.as_str()), ("personal", ""));
    assert_eq!(
        err_of(o.set_client_category(&grant, "robot", "").await),
        (ErrorCode::InvalidArgument, "unknown kind \"robot\": personal, local or none".into())
    );
    assert_eq!(
        err_of(o.update_client("g_nope", &GrantSpec::default()).await),
        (ErrorCode::NotFound, "no agent with grant g_nope".into())
    );

    let acks = o.revoke_client(&grant).await.unwrap();
    assert_eq!(acks.len(), 2, "{acks:?}");
    assert!(acks.iter().all(|a| a.ok), "{acks:?}");
    // The relay lists it no more (or, had it kept it, revoked).
    let cs = clients(&o).await;
    assert!(cs.iter().all(|c| c.grant_id != grant || c.revoked), "{cs:?}");
    for id in [&build, &lab] {
        let st = w.state(id).await;
        assert!(st["revoked"].as_array().unwrap().iter().any(|g| g == grant.as_str()), "{st}");
    }

    // Nothing held; every machine answered.
    let held = o.list_held_messages().await.unwrap();
    assert!(held.messages.is_empty() && held.unreachable.is_empty(), "{held:?}");

    // The devices: this one, which signs itself out from no other.
    let devs = devices(&o).await;
    assert_eq!(devs.len(), 1, "{devs:?}");
    assert!(devs[0].this_device && devs[0].label == "rust pc" && devs[0].machine_id.is_empty(), "{devs:?}");
    assert_eq!(
        err_of(o.remove_device(&devs[0].key_id, false).await),
        (ErrorCode::InvalidArgument, "sign this device out from another of your devices".into())
    );

    // Another device logs in: listed after this one; signed out from here.
    let got = w.ask(json!({"op": "login", "account": ACCOUNT, "password": PASSWORD})).await;
    assert_eq!(got["err"], "", "{got}");
    let devs = devices(&o).await;
    let labels: Vec<_> = devs.iter().map(|d| (d.label.as_str(), d.this_device, d.platform.as_str())).collect();
    assert_eq!(labels, vec![("rust pc", true, "linux"), ("go phone", false, "ios")], "{devs:?}");
    let res = o.remove_device(&devs[1].key_id, false).await.unwrap();
    assert_eq!((res.reissued_machines, res.reissued_grants), (0, 0));
    let devs = devices(&o).await;
    assert_eq!(devs.len(), 1, "{devs:?}");
    assert_eq!(
        err_of(o.remove_device("nope", true).await),
        (ErrorCode::InvalidArgument, "that device has no machine of its own, where Her's data would be".into())
    );

    // A machine removed: no longer listed.
    o.remove_machine(&lab, false).await.unwrap();
    o.wrote(true, true, &[]).await; // as the local API does after a change
    let ms = o.list_machines().await.unwrap();
    assert_eq!(ms.iter().map(|m| m.machine_id.as_str()).collect::<Vec<_>>(), vec![build.as_str()]);

    // One gone offline: listed so, unreachable, told when it comes back.
    let got = w.ask(json!({"op": "stopMachine", "machineId": build})).await;
    assert_eq!(got["err"], "", "{got}");
    let ms = o.list_machines().await.unwrap();
    assert!(!ms[0].online && ms[0].last_seen.is_set(), "{ms:?}");
    o.wrote(true, true, &[]).await; // the replica as the relay lists it now
    let res = o.list_projects("").await.unwrap();
    assert!(res.projects.is_empty(), "{res:?}");
    assert_eq!(res.unreachable.len(), 1);
    assert_eq!(
        (res.unreachable[0].machine_name.as_str(), res.unreachable[0].error.as_str()),
        ("build-box-2", "offline")
    );
    let cli2 = aide_identity::SoftwareKey::generate();
    let pub2 = aide_identity::marshal_public_key(&aide_identity::Signer::public(&cli2));
    let issued = o.issue_local_client(&pub2, "second").await.unwrap();
    let g2 = aide_identity::unverified::<aide_identity::pb::Grant>(&issued.grant).unwrap().grant_id;
    let acks = o.revoke_client(&g2).await.unwrap();
    assert_eq!(acks.len(), 1);
    assert_eq!((acks[0].ok, acks[0].error.as_str()), (false, "offline; it will apply the change when it reconnects"));

    stop.cancel();
    let _ = running.await;
    dev.close();
}

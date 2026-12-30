use aide_e2e::dsh::{DshHost, bridge_file, dsh_home, dsh_session, old_dsh_bridge};
use aide_e2e::*;
use mv1::DSHBridgeState::DSH_BRIDGE_STATE_RUNNING as RUNNING;

/// 工单 #283, end to end with the real bridge plugin at an older version in
/// a stand-in DSH Desktop: aided finds it out of date (as the owner's apps
/// compare), notes when, once, and keeps that over a restart; the install it
/// hands DSH works in the project aide-dsh-bridge, which the owner's project
/// list never shows and which is let go once the install ended (its folder
/// and its session kept), and registered again by the next install.
pub fn TestDSHBridgeOutdatedAndInstallProject(t: &T) {
    let home = dsh_home(t);
    let log = dsh_session(t, &home);
    let env = deepseek_env(t, &home);
    let all = lv1::GrantSpec { task_visibility: iv1::TaskVisibility::TASK_VISIBILITY_ALL.into(), ..Default::default() };
    let w = OwnerMac::with(t, Setup { env, grant: Some(all), ..Setup::default() });
    let plugin = old_dsh_bridge(t, "0.3.0");
    let _host = DshHost::with(t, "dsh-bridge-host.mjs", &home, &log, &plugin);

    let mut b = mv1::DSHBridge::default();
    eventually(t, MINUTE, "the bridge found out of date", || {
        b = checked_bridge(&w);
        b.state == RUNNING && b.outdated && b.outdated_since.is_set()
    });
    if b.version != "0.3.0" || b.latest_version.is_empty() || b.latest_version == "0.3.0" {
        fatal!(t, "the bridge: {b:?}");
    }
    let since = b.outdated_since.clone();
    let as_noted = |what: &str, b: mv1::DSHBridge| {
        if !b.outdated || b.outdated_since != since {
            fatal!(t, "{what}: {b:?}, out of date since {since:?}");
        }
    };
    t.log(format_args!("out of date: {}, latest {}, since {since:?}", b.version, b.latest_version));
    // Checked again, and over a restart of aided: the same moment, noted once.
    std::thread::sleep(millis(1100));
    as_noted("checked again", checked_bridge(&w));
    w.restart_owner(false);
    eventually(t, MINUTE, "the bridge seen again after the restart", || {
        b = checked_bridge(&w);
        b.state == RUNNING
    });
    as_noted("after a restart", b);
    let owner = join(&[&w.tmp, "owner-mac", "owner"]);
    let audit = |kind: &str, detail: &str| {
        let profile = read(t, &join(&[&owner, "current"]));
        let dir = join(&[&owner, "profiles", &profile, "machine", "audit"]);
        let files = std::fs::read_dir(&dir).or_fatal(t, &dir).flatten().map(|f| f.path());
        let logs = files.filter(|p| p.extension().is_some_and(|e| e == "jsonl"));
        let text: String = logs.map(|p| std::fs::read_to_string(p).unwrap_or_default()).collect();
        let kind = format!(r#""kind":"{kind}""#);
        text.lines().filter(|l| l.contains(&kind) && l.contains(detail)).count()
    };
    let audited = |kind: &str, detail: &str, want: usize| {
        let n = audit(kind, detail);
        if n != want {
            fatal!(t, "{kind} {detail:?} audited {n} times, want {want}");
        }
    };
    audited("dsh.bridge.outdated", "outdated version=0.3.0", 1);

    let project = "aide-dsh-bridge";
    let session = |id: &str| w.app().session(id).or_fatal(t, format_args!("session {id} not listed"));
    let idle = |s: &sv1::Session| s.status == sv1::SessionStatus::SESSION_STATUS_IDLE;
    let not_listed = |what: &str, round: usize| {
        let ps = w.app().list_projects(Default::default()).or_fatal(t, "projects").projects;
        if ps.iter().any(|p| p.project_id == project) {
            fatal!(t, "install {round}: {project} in the owner's projects {what}");
        }
    };
    // The install: in aide-dsh-bridge, never in the owner's list, let go once it ended.
    let install = |round: usize| {
        let req = lv1::InstallDSHBridgeRequest { machine_id: w.machine_id.clone(), ..Default::default() };
        let id = w.app().install_dsh_bridge(req).or_fatal(t, "install").session_id;
        not_listed("as it goes", round);
        let s = session(&id);
        if s.project_id != project {
            fatal!(t, "install {round} works in {:?}", s.project_id);
        }
        eventually(t, MINUTE, "the install's turn done", || idle(&session(&id)));
        let done = std::time::Instant::now();
        eventually(t, MINUTE, "the install's project let go", || audit("dsh.bridge.project", "unregistered") == round);
        t.log(format_args!("install {round}: project let go {:.0?} after its turn ended", done.elapsed()));
        not_listed("after", round);
        id
    };
    let first = install(1);
    // Its folder and its session are kept.
    if !exists(&bridge_file(&home)) {
        fatal!(t, "the bridge's folder is gone");
    }
    let s = session(&first);
    if s.project_id != project || !idle(&s) {
        fatal!(t, "the install's session after: {s:?}");
    }
    if install(2) == first {
        fatal!(t, "the second install reused the first's session");
    }
    audited("dsh.bridge.install", "package=", 2);
    // Still out of date (the stand-in installs nothing), still noted once.
    as_noted("after the installs", checked_bridge(&w));
    audited("dsh.bridge.outdated", "outdated version=", 1);
}

/// The environment of a machine whose DeepSeek Harness is the scripted
/// agent, with its home.
#[track_caller]
pub fn deepseek_env(t: &T, home: &str) -> Vec<String> {
    let state = t.temp_dir();
    strings(&[
        format!("DSH_HOME={home}"),
        format!("AIDE_DEEPSEEK_BIN={}", fake(t, "fakeacp")),
        format!("FAKE_ACP_STATE={state}"),
    ])
}

/// The Aide plugin in DSH Desktop as the machine's page has it.
pub fn bridge(w: &OwnerMac) -> mv1::DSHBridge {
    w.agent("deepseek").dsh_bridge.into_option().unwrap_or_default()
}

/// `bridge`, once the machine looked again.
#[track_caller]
pub fn checked_bridge(w: &OwnerMac) -> mv1::DSHBridge {
    let req = lv1::CheckAgentsRequest { machine_id: w.machine_id.clone(), ..Default::default() };
    w.app().check_agents(req).or_fatal(&w.t, "check the agents");
    bridge(w)
}

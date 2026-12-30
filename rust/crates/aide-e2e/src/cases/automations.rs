use aide_e2e::*;
use connectrpc::ErrorCode;

/// The owner makes an automation with the CLI, through the app on this
/// computer (工单 #189); it is made turned off, and running it once starts
/// its session with the fake agent, as the owner's, titled for it. Turned on
/// it has its next run; off, none. One on another machine is made and run
/// through the relay, and the list has both, with each machine's time zone.
pub fn TestAutomations(t: &T) {
    let w = OwnerMac::fake(t);
    let app = concat(&[format!("AIDE_APP_SOCKET={}", w.sock)], &w.cli_env);
    let cli = |args: &[&str]| w.cli_as(&app, secs(120), &[&["automation"], args, &["-o", "json"]].concat());
    // The document of a command that goes well, and whose automation ok
    // agrees with.
    let good = |args: &[&str], ok: &dyn Fn(&Value) -> bool| {
        let r = cli(args);
        let doc = r.json();
        if r.code != 0 || !ok(&doc["automation"]) {
            fatal!(t, "{args:?}: {r:?}");
        }
        doc
    };
    let made = good(
        &[
            &["create", "--project", "owner-mac/demo", "--agent", "claude", "--name", "早报"][..],
            &["--prompt", "say 早上好", "--schedule", "weekdays", "--at", "09:00"],
        ]
        .concat(),
        &|a| {
            let named = |field: &str| a[field].as_str().is_some_and(|x| !x.is_empty());
            named("automation_id")
                && named("time_zone")
                && a["enabled"] != true
                && a["next_run_at"].is_null()
                && a["schedule"]["kind"] == "weekdays"
                && a["schedule"]["text"] == "weekdays at 09:00"
                && a["machine"] == "owner-mac"
        },
    );
    let id = made["automation"]["automation_id"].as_str().unwrap();
    let ran = good(&["run", "早报"], &|a| a["last_run"]["outcome"] == "started" && a["last_run"]["manual"] == true);
    let session = SessionJson::of(&ran["session"]);
    if session.session_id.is_empty() || session.title != "定时：早报" {
        fatal!(t, "run: {ran}");
    }
    let s = w.app_idle(MINUTE, &session.session_id, 1);
    if s.created_by != "owner" || s.project_id != "demo" || s.agent != "claude" || !s.result.contains("早上好") {
        fatal!(t, "session: {s:?}");
    }

    good(&["enable", id], &|a| a["enabled"] == true && !a["next_run_at"].is_null());
    good(&["disable", id], &|a| a["enabled"] != true && a["next_run_at"].is_null());
    let weekly = |more: &[&str], text: &str| {
        let args = [&["update", id, "--schedule", "weekly"], more].concat();
        good(&args, &|a| a["schedule"]["text"] == text);
    };
    weekly(&["--day", "fri", "--at", "17:30"], "Fridays at 17:30");
    // Weekly again without --day keeps its day.
    weekly(&["--at", "18:00"], "Fridays at 18:00");
    // What each run's start would refuse is refused as it is saved.
    let refused = |args: &[&str], says: &[&str]| {
        let r = cli(args);
        if r.code != 2 || !says.iter().all(|x| r.stdout.contains(x)) {
            fatal!(t, "{args:?}: {r:?}");
        }
    };
    refused(&["update", id, "--prompt", "!nosuch say x"], &["unknown macro"]);
    refused(&["update", id, "--mode", "no-such-mode"], &["mode", r#""kind": "usage""#]);
    for (project, at) in [("owner-mac/demo", "25:00"), ("owner-mac/nope", "09:00")] {
        let args = ["--name", "x", "--prompt", "say x", "--schedule", "daily", "--at", at];
        refused(&[&["create", "--project", project], &args[..]].concat(), &[]);
    }

    // Another Mac, a machine only: through the relay.
    let home = w.app().get_status(Default::default()).or_fatal(t, "status");
    let (work, _) = w.other_mac("work-pc", &["AIDE_FAKE_PROVIDERS=1"]);
    let there = w.log_in_machine_only(&work, &home, "work-pc").local_machine_id;
    let site = lv1::AddProjectRequest {
        machine_id: there.clone(),
        project_id: "site".into(),
        path: git_repo(t, &[("README.md", "# site\n")]),
        ..Default::default()
    };
    work.add_project(site).or_fatal(t, "add site on work-pc");
    let hourly = mv1::AutomationSchedule {
        kind: mv1::automation_schedule::Kind::KIND_HOURLY.into(),
        minute: 15,
        ..Default::default()
    };
    let patrol = mv1::Automation {
        name: "巡检".into(),
        project_id: "site".into(),
        agent: "codex".into(),
        prompt: "say 一切正常".into(),
        enabled: true,
        schedule: hourly.into(),
        ..Default::default()
    };
    let mut made = mv1::Automation::default();
    eventually(t, MINUTE, "an automation on work-pc", || {
        let req = lv1::SaveAutomationRequest {
            machine_id: "work-pc".into(),
            automation: patrol.clone().into(),
            ..Default::default()
        };
        w.app().save_automation(req).map(|r| made = r.automation.into_option().unwrap_or_default()).is_ok()
    });
    if made.enabled {
        fatal!(t, "made on: {made:?}");
    }
    let run = |machine: &str, id: &str| {
        w.app().run_automation(lv1::RunAutomationRequest {
            machine_id: machine.into(),
            automation_id: id.into(),
            ..Default::default()
        })
    };
    let ran = run("work-pc", &made.automation_id).or_fatal(t, "run it there");
    if ran.session.title != "定时：巡检" || ran.session.machine_id != there {
        fatal!(t, "run there: {ran:?}");
    }
    let list = w.app().list_automations(Default::default()).or_fatal(t, "the automations");
    let of: Vec<_> = list.automations.iter().map(|a| a.machine_name.as_str()).collect();
    if of != ["owner-mac", "work-pc"]
        || list.automations[1].automation.last_session_id != ran.session.session_id
        || list.zones.len() != 2
        || !list.unreachable.is_empty()
    {
        fatal!(t, "list: {list:?}");
    }

    let delete = lv1::DeleteAutomationRequest {
        machine_id: "work-pc".into(),
        automation_id: made.automation_id.clone(),
        ..Default::default()
    };
    w.app().delete_automation(delete).or_fatal(t, "delete it there");
    good(&["delete", "早报"], &|_| true);
    let left = good(&["list"], &|_| true);
    if left["automations"].as_array().is_some_and(|l| !l.is_empty()) {
        fatal!(t, "list after deleting: {left}");
    }
    let r = run("owner-mac", id);
    if !r.as_ref().is_err_and(|e| e.code == ErrorCode::NotFound) {
        fatal!(t, "run a deleted one: {r:?}");
    }
}

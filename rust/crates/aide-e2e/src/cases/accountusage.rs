use aide_e2e::phone::app_json;
use aide_e2e::worlds::{busy_endpoint, claude_cache, claude_of_accounts, usage_totals};
use aide_e2e::*;
use mv1::AgentAccountSignIn::AGENT_ACCOUNT_SIGN_IN_SIGNED_IN as SIGNED_IN;
use mv1::change_agent_account_request::Change;

/// Claude Code with two accounts added in Aide (工单 #294), each signed in as
/// its own address and keeping its own plan usage in its folder, as Claude
/// Code does (its cache, docs/claude-usage.md): the machine's entry lists
/// both, each with the address Claude Code names and its own reading, the one
/// in use and the other alike; the system default, signed out, names none.
/// The phone (the Android app's own core) reads the same; what it read is
/// recorded for the app's AccountUsageUiTest (AIDE_ANDROID_ACCOUNTS_RECORD
/// names the file;
/// apps/android/app/src/test/resources/accounts294-recorded.json holds one).
pub fn TestAccountUsageEachAccount(t: &T) {
    t.unix_only("its fake Claude Code is a shell script");
    let claude = join(&[&t.temp_dir(), "claude"]);
    let usage = format!("\"-p /usage\") printf '%s\\n' '{}';;", usage_totals());
    write_script(t, &claude, &claude_of_accounts(&usage));
    let machine = [
        format!("AIDE_CLAUDE_BIN={claude}"),
        // The system default's: signed out, nothing kept.
        format!("HOME={}", t.temp_dir()),
        "CLAUDE_CONFIG_DIR=".into(),
        format!("AIDE_CLAUDE_USAGE_URL={}", busy_endpoint(t)),
    ];
    let w = OwnerMac::new(t, &machine);
    let change = |change: Change| {
        let change =
            mv1::ChangeAgentAccountRequest { agent: "claude".into(), change: Some(change), ..Default::default() };
        let req = lv1::ChangeMachineAgentAccountRequest {
            machine_id: w.machine_id.clone(),
            change: change.into(),
            ..Default::default()
        };
        let r = w.app().change_machine_agent_account(req).or_fatal(t, "change the account");
        r.account.into_option().unwrap_or_default()
    };
    // Each signed in as Claude Code would be: its address, and the plan usage
    // it last read (a minute ago), in the account's own folder.
    let accounts = [
        ("工作号", "work@example.com", "00000000-0000-4000-8000-0000000000a1", 31., 64.),
        ("副号", "side@example.com", "00000000-0000-4000-8000-0000000000a2", 77., 12.),
    ];
    let ids = accounts.map(|(label, email, uuid, five_hour, week)| {
        let a = change(Change::Add(label.into()));
        write(t, &join(&[&a.dir, ".claude.json"]), claude_cache(uuid, five_hour, week));
        write(t, &join(&[&a.dir, "email"]), email);
        a.id
    });
    change(Change::Select(ids[0].clone()));

    let row = |a: &mv1::AgentStatus, id: &str| a.accounts.iter().find(|x| x.id == id).cloned().unwrap_or_default();
    let both = |a: &mv1::AgentStatus| {
        ids.iter().zip(accounts).all(|(id, (_, email, _, five_hour, week))| {
            let x = row(a, id);
            let pct = |key: &str| x.usage.windows.iter().find(|w| w.key == key).map(|w| w.utilization);
            x.signed_in_as == email && pct("five_hour") == Some(five_hour) && pct("seven_day") == Some(week)
        })
    };
    let a = w.wait_agent(secs(120), "both accounts with their own address and reading", "claude", both);
    if a.active_account != ids[0] || a.signed_in_as != "work@example.com" {
        fatal!(t, "the one in use: {:?} as {:?}", a.active_account, a.signed_in_as);
    }
    for id in &ids {
        let x = row(&a, id);
        if x.usage.source != "claude_code_cache" || x.usage.stale || x.no_usage || x.sign_in != SIGNED_IN {
            fatal!(t, "{}: {x:?}", x.label);
        }
    }
    let d = row(&a, "");
    if !d.signed_in_as.is_empty() || d.sign_in == SIGNED_IN || !d.usage.windows.is_empty() {
        fatal!(t, "the system default, signed out: {d:?}");
    }

    // The phone reads the same.
    let (phone, _) = Phone::pixel(&w);
    let mut a = mv1::AgentStatus::default();
    eventually(t, MINUTE, "the phone reads both accounts", || {
        let ms = phone.app.list_machines(Default::default()).unwrap_or_default().machines;
        let mut agents = ms.into_iter().filter_map(|m| m.status.into_option()).flat_map(|s| s.agents);
        a = agents.find(|a| a.name == "claude").unwrap_or_default();
        both(&a)
    });
    if let Some(out) = env("AIDE_ANDROID_ACCOUNTS_RECORD") {
        // No path of this machine in what is kept.
        a.binary.clear();
        a.detail.clear();
        for x in a.accounts.iter_mut().filter(|x| !x.dir.is_empty()) {
            x.dir = format!("/work/demo/aide/accounts/claude/{}", x.id);
        }
        let claude: Value = serde_json::from_str(&app_json(&a)).unwrap();
        write(t, &out, format!("{}\n", serde_json::to_string_pretty(&json!({"claude": claude})).unwrap()));
    }
}

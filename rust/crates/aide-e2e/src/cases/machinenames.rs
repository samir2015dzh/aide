use aide_e2e::*;

/// 工单 #84: an agent reads a machine by the name the apps show, from the
/// relay's list, even while the machine is off and the relay restarted since
/// it last reported; a machine the relay never heard a name from is called so
/// in plain words with the end of its id, never by its whole id.
pub fn TestMachineNamesKept(t: &T) {
    let env = ["AIDE_FAKE_PROVIDERS=1"];
    let w = OwnerMac::new(t, &env);
    // far-pc runs, reports its name, and goes off; never-pc never runs.
    let far = join(&[&w.tmp, "far-pc"]);
    let far_id = w.login_machine("far-pc", &far, &env, &[]);
    let p = w.run_machine("far-pc", &far, &env);
    eventually(t, secs(30), "far-pc online", || w.app().online("far-pc"));
    p.stop();
    let never_id = w.login_machine("never-pc", &join(&[&w.tmp, "never-pc"]), &env, &[]);
    w.restart_relay();

    let chinese = concat(&w.cli_env, &["AIDE_LANG=zh-CN"]);
    let mut got = vec![];
    eventually(t, secs(30), "both listed offline", || {
        let r = w.cli_as(&chinese, secs(30), &["project", "list", "-o", "json"]).json();
        got = r["offline"].as_array().cloned().unwrap_or_default();
        got.len() == 2
    });
    let never = format!("未命名的机器 · {}", &never_id[never_id.len() - 4..]);
    for (id, want) in [(&far_id, "far-pc"), (&never_id, &never)] {
        let m = got.iter().find(|m| m["machine_id"] == **id);
        if !m.is_some_and(|m| m["machine"] == want) {
            error!(t, "{id} is to be called {want:?}: {got:?}");
        }
    }
}

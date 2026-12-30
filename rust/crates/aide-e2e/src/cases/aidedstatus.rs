use aide_e2e::*;

/// Work order #36: on the app's PC the machine in use lives in the owner
/// profile (owner/profiles/<id>/machine), and the record at the top of the
/// data folder is from before it, never logged in. aided status and doctor,
/// pointed at that data folder, report the machine in use: logged in, as the
/// running app says, both while it runs (they ask it) and after it stopped
/// (they open the profile's record, not the top one).
pub fn TestAidedStatusOnTheAppsDataFolder(t: &T) {
    let w = OwnerMac::fake(t);
    let data = join(&[&w.tmp, "owner-mac"]);
    let env = w.daemon_env.lock().unwrap().clone();
    let aided = |what: &str| run(t, &env, MINUTE, &w.program("aided"), &["--data-dir", &data, what]);
    let logged_in = r#"logged in as "owner-mac""#;
    let r = aided("status");
    if !r.stdout.contains(logged_in) {
        fatal!(t, "status while the app runs: {r:?}");
    }
    w.owner().stop();
    let r = aided("status");
    if !r.stdout.contains(logged_in) || r.stdout.contains("not logged in") {
        fatal!(t, "status once the app stopped: {r:?}");
    }
    let r = aided("doctor");
    if !r.stdout.contains(r#"logged in    yes, as "owner-mac""#) {
        fatal!(t, "doctor once the app stopped: {r:?}");
    }
}

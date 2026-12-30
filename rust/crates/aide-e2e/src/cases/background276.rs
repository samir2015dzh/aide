use aide_e2e::*;

/// A local coding session whose agent leaves work running in the background
/// when its turn ends shows that work (工单 #276), and goes on by itself in a
/// turn of its own when the work ends: running, then idle, its result the
/// session's, and the turn said to be woken by what ended.
pub fn TestBackgroundWorkWakesTheSession(t: &T) {
    let w = OwnerMac::fake(t);
    let s = w.run_session(MINUTE, &["--prompt", "say set the check up\nbackground 4s verify at 21:00"]);
    let id = &s.session_id;
    let s = w.get(id);
    if s.status != "idle" || s.all["background_tasks"] != json!(["verify at 21:00"]) {
        fatal!(t, "after its turn, with work in the background: {s:?}");
    }

    let mut s = SessionJson::default();
    eventually(t, secs(30), "the turn it began by itself", || {
        s = w.get(id);
        s.status == "idle" && s.all["turns"] == 2
    });
    let left = s.all["background_tasks"].as_array().map_or(0, Vec::len);
    if s.result != "woke: verify at 21:00" || left != 0 {
        fatal!(t, "after the woken turn: {s:?}");
    }

    let events = w.events(id);
    let has =
        |kind: &str, ok: &dyn Fn(&Value) -> bool| events.iter().any(|e| e["type"] == kind && e["turn"] == 2 && ok(e));
    let woken = has("turn_started", &|e| {
        e["woken"] == true
            && e["woken_by"] == "verify at 21:00 completed"
            && e["asker"].as_str().unwrap_or("").is_empty()
    });
    if !woken || !has("status", &|e| e["status"] == "running") {
        fatal!(t, "turn 2 not running, or not woken by the work's end: {events:#?}");
    }
}

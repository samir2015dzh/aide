use std::sync::atomic::{AtomicUsize, Ordering};

use aide_e2e::http::post_json;
use aide_e2e::*;

/// 工单 #297 #26, with real binaries: hooks made all at once stop at the
/// limit (50), and a hook whose token is renewed while it is deleted is gone
/// at the relay too, not left there.
pub fn TestHooks297(t: &T) {
    let w = OwnerMac::fake(t);
    w.serve_mcp(&[]);
    w.wait_online();
    let app = w.app();
    let claude = mv1::CreateRoomMember { name: "Claude Code".into(), ..w.room_member("claude") };
    let r = lv1::CreateRoomRequest { name: "hooks".into(), members: vec![claude], ..Default::default() };
    let r = app.create_room(r).or_fatal(t, "create a room");
    let host = &r.host_machine_id;
    let create = || {
        let hook = mv1::CreateHookRequest { room_id: r.room_id.clone(), kind: "generic".into(), ..Default::default() };
        app.create_hook(lv1::CreateHookRequest { machine_id: host.clone(), hook: hook.into(), ..Default::default() })
    };

    // Renewed while deleted: nothing stays at the relay.
    for _ in 0..5 {
        let made = create().or_fatal(t, "create a hook").hook;
        let hook = lv1::HookRef { machine_id: host.clone(), hook_id: made.hook_id.clone(), ..Default::default() };
        std::thread::scope(|s| {
            s.spawn(|| app.renew_hook_secret(hook.clone()));
            s.spawn(|| app.delete_hook(hook.clone()));
        });
        // The relay knows a hook: a request without its token is
        // unauthorized, not "no such hook".
        if post_json(t, &made.url, &json!({"message": "x"})).status != 404 {
            fatal!(t, "hook {}, deleted while renewed, is still at the relay", made.hook_id);
        }
    }

    // Made all at once: no more than the limit.
    let (ok, full) = (AtomicUsize::new(0), AtomicUsize::new(0));
    std::thread::scope(|s| {
        for _ in 0..60 {
            s.spawn(|| match create() {
                Ok(_) => _ = ok.fetch_add(1, Ordering::SeqCst),
                Err(e) if e.to_string().contains("at most 50 hooks") => _ = full.fetch_add(1, Ordering::SeqCst),
                Err(e) => t.error(e),
            });
        }
    });
    let req = lv1::ListHooksRequest { machine_id: host.clone(), ..Default::default() };
    let listed = app.list_hooks(req).or_fatal(t, "list hooks").hooks.len();
    let got = (ok.into_inner(), full.into_inner(), listed);
    if got != (50, 10, 50) {
        fatal!(t, "made, refused, listed: {got:?}");
    }
}

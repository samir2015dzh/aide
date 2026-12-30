use aide_e2e::phone::{app_value, record};
use aide_e2e::*;
use connectrpc::ErrorCode;
use sv1::{Session, SessionStatus};

/// 工单 #295 条目 2 and #296 条目 2, on real binaries: a web page a reply
/// handed over is read back through ReadAttachment for its preview, by the
/// desktop's owner and by the phone's own core (mobile.Start); and a
/// session's draft written on one of the owner's devices reaches the other
/// through the session's machine, the later write winning, until it is sent
/// ("" then, on both).
pub fn TestShareDraftsAndPagePreview(t: &T) {
    let w = OwnerMac::fake(t);
    let desktop = &w.app();
    let (phone, st) = Phone::pixel(&w);
    let phone = &phone.app;

    // The owner's session, started from the desktop: its reply hands over a
    // page.
    let page = "<!doctype html><title>周报</title><h1>本周周报</h1><script>document.body.append('script ran')</script>";
    let prompt = format!(
        "write out/report.html {page}\nwrite out/other.html <p>not handed over</p>\n\
         say 好了：[周报](out/report.html)，另见 [源码](main.go)。"
    );
    let session = sv1::StartSessionRequest {
        idempotency_key: "周报".into(),
        project_id: "demo".into(),
        agent: "claude".into(),
        title: "周报".into(),
        prompt,
        ..Default::default()
    };
    let machine_id = st.local_machine_id.clone();
    let req = lv1::StartSessionRequest { machine_id, session: session.into(), ..Default::default() };
    let id = &desktop.start_session(req).or_fatal(t, "start").session.session_id.clone();
    // The session as one device's list has it, once ok says yes to it.
    let listed = |on: &Local, what: &str, ok: &dyn Fn(&Session) -> bool| on.wait_session(t, id, what, ok);
    let idle = |s: &Session| s.status == SessionStatus::SESSION_STATUS_IDLE;
    listed(desktop, "the session idle on the desktop", &idle);
    listed(phone, "the session on the phone", &idle);

    // ① The page's preview: its content as it is, on both devices; never a
    // page no reply handed over.
    let read = |on: &Local, path: &str| {
        let (session_id, path) = (id.clone(), path.into());
        on.read_attachment(sv1::ReadAttachmentRequest { session_id, path, ..Default::default() })
    };
    for (name, on) in [("desktop", desktop), ("phone", phone)] {
        let got = read(on, "out/report.html").or_fatal(t, format_args!("{name} reads the page"));
        if String::from_utf8_lossy(&got.data).trim() != page
            || got.media_type != "text/html"
            || got.name != "report.html"
        {
            fatal!(t, "{name} reads the page: {got:?}");
        }
        let other = read(on, "out/other.html");
        if !other.as_ref().is_err_and(|e| e.code == ErrorCode::NotFound) {
            fatal!(t, "{name} reads a page no reply handed over: {other:?}");
        }
    }

    // ② Written half on the phone: the desktop has it, with no reload of the
    // session.
    let before = listed(desktop, "no draft yet", &|s| !s.draft.is_set());
    let set = |on: &Local, text: &str| {
        let (session_id, text) = (id.clone(), text.to_string());
        let req = sv1::SetSessionDraftRequest { session_id, text: text.clone(), ..Default::default() };
        let s = on.set_session_draft(req).or_fatal(t, format_args!("set {text:?}")).session;
        if s.draft.text != text {
            fatal!(t, "set {text:?}: {:?}", s.draft);
        }
        s.draft.updated_at.clone()
    };
    let half = "手机上写到一半";
    let from_phone = set(phone, half);
    let on_desktop = listed(desktop, "the phone's draft on the desktop", &|s| s.draft.text == half);
    if on_desktop.updated_at != before.updated_at {
        fatal!(t, "a draft moved the session in lists: {:?}, was {:?}", on_desktop.updated_at, before.updated_at);
    }

    // ③ Written on at the desktop: the phone has it, a later write.
    let more = "手机上写到一半，桌面接着写";
    let from_desktop = set(desktop, more);
    let on_phone = listed(phone, "the desktop's draft on the phone", &|s| s.draft.text == more);
    let at = &on_phone.draft.updated_at;
    if time_of(at) <= time_of(&from_phone) || *at != from_desktop {
        fatal!(t, "the later write: phone {from_phone:?}, desktop {at:?}");
    }

    // ④ Sent from the phone: the words leave the desktop's copy too.
    set(phone, "");
    let cleared = listed(desktop, "the draft gone on the desktop", &|s| s.draft.is_set() && s.draft.text.is_empty());

    if env("AIDE_ANDROID_DRAFT_RECORD").is_some() {
        // As the app reads them (api/Models.kt: Session.draft,
        // ReadAttachmentResponse), and its conversation.
        let doc = json!({
            "fromDesktop": app_value(&on_phone),
            "cleared": app_value(&cleared),
            "page": app_value(&read(phone, "out/report.html").unwrap_or_default()),
            "events": app_value(&phone.page_events(t, id)),
        });
        record(t, "AIDE_ANDROID_DRAFT_RECORD", &doc);
    }
}

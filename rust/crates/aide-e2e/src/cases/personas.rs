use aide_e2e::*;
use connectrpc::ErrorCode;

/// The owner adds a contact in the app (docs/personas.md) and talks to it as
/// the desktop does, and from the phone's core: the first message starts a
/// session with the contact's machine, project, agent, model, effort and
/// mode; the next goes on in that session; once it is archived, the next
/// starts a new one. Renaming keeps the session, a new mode starts another. A
/// contact whose machine is offline sends nothing and starts nothing.
/// Deleting a contact keeps its sessions.
pub fn TestPersonas(t: &T) {
    let own = [format!("AIDE_DEEPSEEK_BIN={}", fake(t, "fakeacp")), format!("FAKE_ACP_STATE={}", t.temp_dir())];
    let acp = [
        "FAKE_ACP_RESUME=resume",
        "FAKE_ACP_CONFIG=1",
        "FAKE_ACP_MODELS=magpie/v4-pro,magpie/v4-flash",
        "FAKE_ACP_EFFORTS=magpie/v4-pro=low|high;magpie/v4-flash=max",
        "FAKE_ACP_MODES=ask,code",
    ];
    let w = OwnerMac::with_agents(t, &concat(&own, &acp), &["deepseek"]);
    let app = w.app();
    let home = app.get_status(Default::default()).or_fatal(t, "status");
    let here = &home.local_machine_id;
    // The agent tells its modes once a session ran it.
    eventually(t, MINUTE, "a first session", || {
        let session = sv1::StartSessionRequest {
            project_id: "demo".into(),
            agent: "deepseek".into(),
            prompt: "config".into(),
            ..Default::default()
        };
        let req = lv1::StartSessionRequest { machine_id: here.clone(), session: session.into(), ..Default::default() };
        app.start_session(req).is_ok()
    });
    w.wait_agent(MINUTE, "deepseek's modes", "deepseek", |a| a.modes.len() == 2);

    // A contact.
    let save = |p: &iv1::Persona| {
        let req = lv1::SavePersonaRequest { persona: p.clone().into(), ..Default::default() };
        app.save_persona(req).map(|r| r.persona.into_option().unwrap_or_default())
    };
    let reviewer = iv1::Persona {
        icon: "robot".into(),
        color: "#3366cc".into(),
        machine_id: here.clone(),
        project_id: "demo".into(),
        agent: "deepseek".into(),
        model: "magpie/v4-pro".into(),
        effort: "high".into(),
        mode: "code".into(),
        ..Default::default()
    };
    let r = save(&reviewer);
    if !r.as_ref().is_err_and(|e| e.code == ErrorCode::InvalidArgument) {
        fatal!(t, "a contact without a name: {r:?}");
    }
    let mut p = save(&iv1::Persona { name: "Reviewer".into(), ..reviewer }).or_fatal(t, "save the contact");
    if p.persona_id.is_empty() || !p.session_id.is_empty() {
        fatal!(t, "saved: {p:?}");
    }
    let message = |persona: &str, text: &str| lv1::TalkToPersonaRequest {
        persona_id: persona.into(),
        text: text.into(),
        ..Default::default()
    };
    let to_reviewer = message(&p.persona_id, "config");
    let talk = || app.talk_to_persona(to_reviewer.clone()).or_fatal(t, "talk to the contact");
    // The message went on in session id, whose turn n it is.
    let goes_on = |what: &str, r: &lv1::TalkToPersonaResponse, id: &str, n: u32| {
        if r.started || r.session.session_id != id {
            fatal!(t, "{what}: {r:?}");
        }
        w.app_idle(MINUTE, id, n);
    };
    let ran = |id: &str, mode: &str| {
        let s = w.app_idle(MINUTE, id, 1);
        if s.result != format!("config: magpie/v4-pro high {mode}") {
            fatal!(t, "session {id} ran with {:?}, want {mode}", s.result);
        }
    };

    // The first message starts a session with the contact's presets.
    let first = talk();
    let s1 = &first.session;
    if !first.started
        || first.reason != "first"
        || first.persona.session_id != s1.session_id
        || s1.created_by != "owner"
        || s1.machine_id != *here
        || s1.project_id != "demo"
        || s1.agent != "deepseek"
    {
        fatal!(t, "first: {first:?}");
    }
    let s1 = &s1.session_id;
    ran(s1, "code");
    // The next goes on in it.
    goes_on("again", &talk(), s1, 2);

    // The phone (the core the Android app runs) has the same contact, and
    // its message goes on in the same session.
    let phone = Phone::join(&w, &home.relay_url, &t.temp_dir(), "Test Phone", "android");
    let ps = phone.app.list_personas(Default::default()).or_fatal(t, "the phone's contacts").personas;
    if ps.len() != 1 || ps[0].name != "Reviewer" || ps[0].session_id != *s1 {
        fatal!(t, "the phone's contacts: {ps:?}");
    }
    let mut from_phone = lv1::TalkToPersonaResponse::default();
    eventually(t, MINUTE, "the phone reaching the session", || {
        phone.app.talk_to_persona(to_reviewer.clone()).map(|r| from_phone = r).is_ok()
    });
    goes_on("from the phone", &from_phone, s1, 3);

    // A new name keeps it; every device lists the contact as kept.
    p.name = "Code reviewer".into();
    let renamed = save(&p).or_fatal(t, "rename the contact");
    if renamed.session_id != *s1 {
        fatal!(t, "renamed: {renamed:?}");
    }
    goes_on("after renaming", &talk(), s1, 4);

    // Archived, the session takes no more: the next message starts another.
    let archive = lv1::ArchiveSessionRequest { session_id: s1.clone(), ..Default::default() };
    app.archive_session(archive).or_fatal(t, "archive the session");
    let after = talk();
    let s2 = &after.session.session_id;
    if !after.started || after.reason != "archived" || s2 == s1 || after.persona.session_id != *s2 {
        fatal!(t, "after archiving: {after:?}");
    }
    ran(s2, "code");

    // Another mode: its sessions start another way, so a new one.
    p.mode = "ask".into();
    let changed = save(&p).or_fatal(t, "the new mode");
    if !changed.session_id.is_empty() {
        fatal!(t, "new mode: {changed:?}");
    }
    let after = talk();
    let s3 = &after.session.session_id;
    if !after.started || s3 == s2 {
        fatal!(t, "after the new mode: {after:?}");
    }
    ran(s3, "ask");

    // A contact on a machine that went offline: nothing sent, nothing
    // started.
    let (other, _) = w.other_mac("work-mac", &["AIDE_FAKE_PROVIDERS=1"]);
    let other_proc = w.logged().pop().unwrap();
    let there = w.log_in_machine_only(&other, &home, "work-mac").local_machine_id;
    let billing = lv1::AddProjectRequest {
        machine_id: there.clone(),
        project_id: "billing".into(),
        path: git_repo(t, &[("README.md", "# billing\n")]),
        ..Default::default()
    };
    other.add_project(billing).or_fatal(t, "add billing on work-mac");
    let far = iv1::Persona {
        name: "Billing".into(),
        machine_id: there.clone(),
        project_id: "billing".into(),
        agent: "claude".into(),
        ..Default::default()
    };
    let far = save(&far).or_fatal(t, "a contact on work-mac");
    let mut far_session = String::new();
    eventually(t, MINUTE, "a session on work-mac", || {
        let msg =
            lv1::TalkToPersonaRequest { idempotency_key: "billing-1".into(), ..message(&far.persona_id, "say hello") };
        app.talk_to_persona(msg).map(|r| far_session = r.session.session_id.clone()).is_ok()
    });
    w.app_idle(MINUTE, &far_session, 1);
    other_proc.kill();
    eventually(t, MINUTE, "work-mac offline", || {
        w.machines().unwrap_or_default().iter().any(|m| m.machine_id == there && !m.online)
    });
    let sessions = || app.list_sessions(Default::default()).or_fatal(t, "the sessions").sessions;
    let before = sessions().len();
    let r = app.talk_to_persona(message(&far.persona_id, "say lost"));
    if !r.as_ref().is_err_and(|e| e.code == ErrorCode::Unavailable) {
        fatal!(t, "to an offline machine: {r:?}");
    }
    let contacts = || app.list_personas(Default::default()).or_fatal(t, "the contacts").personas;
    let (ps, now) = (contacts(), sessions().len());
    if ps.len() != 2 || ps[1].session_id != far_session || now != before {
        fatal!(t, "after the offline message: {ps:?}, {before} sessions and then {now}");
    }

    // Deleting a contact keeps its sessions.
    let delete = lv1::DeletePersonaRequest { persona_id: p.persona_id.clone(), ..Default::default() };
    app.delete_persona(delete).or_fatal(t, "delete the contact");
    let ps = contacts();
    if ps.len() != 1 || ps[0].persona_id != far.persona_id {
        fatal!(t, "after deleting: {ps:?}");
    }
    let all = sessions();
    for id in [s1, s2, s3] {
        if !all.iter().any(|s| s.session_id == *id) {
            fatal!(t, "session {id} went with its contact");
        }
    }
    let r = app.talk_to_persona(message(&p.persona_id, "hi"));
    if !r.as_ref().is_err_and(|e| e.code == ErrorCode::NotFound) {
        fatal!(t, "to a deleted contact: {r:?}");
    }
}

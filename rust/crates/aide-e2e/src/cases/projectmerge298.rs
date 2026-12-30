use aide_e2e::*;

/// 工单 #298: two projects that are one folder are merged; the agent that may
/// use only the merged one may then use the kept one, a contact that talked
/// in the merged one goes on in the same session, now in the kept project,
/// and a session asked for by the old id starts in the kept project.
pub fn TestMergeRepointsGrantsAndContacts(t: &T) {
    let w = OwnerMac::fake(t);
    let app = w.app();
    let machine_id = app.status(t).local_machine_id;

    // A second project made the same folder, the way a machine before #297 could.
    for path in [&t.temp_dir(), &w.repo] {
        let req = lv1::AddProjectRequest {
            machine_id: machine_id.clone(),
            project_id: "demo-copy".into(),
            path: path.clone(),
            agents: strings(&["claude"]),
            ..Default::default()
        };
        app.add_project(req).or_fatal(t, "add the copy");
    }
    let projects = || {
        let req = lv1::ListProjectsRequest { machine_id: machine_id.clone(), ..Default::default() };
        app.list_projects(req).map(|r| r.projects)
    };
    eventually(t, secs(30), "the copy listed as a duplicate", || {
        projects().is_ok_and(|ps| ps.iter().any(|p| p.project_id == "demo-copy" && p.duplicate_of == "demo"))
    });

    // The agent may use only the copy, and a contact talks in it.
    let clients = || app.list_clients(Default::default()).unwrap_or_default().clients;
    let all = clients();
    let [bot] = &all[..] else { fatal!(t, "clients: {all:?}") };
    let spec =
        lv1::GrantSpec { label: "bot".into(), project_ids: strings(&["demo-copy", "notes"]), ..Default::default() };
    let req = lv1::UpdateClientRequest { grant_id: bot.grant_id.clone(), spec: spec.into(), ..Default::default() };
    app.update_client(req).or_fatal(t, "the agent's scope");
    let persona = iv1::Persona {
        name: "Helper".into(),
        machine_id: machine_id.clone(),
        project_id: "demo-copy".into(),
        agent: "claude".into(),
        ..Default::default()
    };
    let saved = app.save_persona(lv1::SavePersonaRequest { persona: persona.into(), ..Default::default() });
    let persona_id = saved.or_fatal(t, "save the contact").persona.persona_id.clone();
    let talk = |text: &str| {
        let req = lv1::TalkToPersonaRequest { persona_id: persona_id.clone(), text: text.into(), ..Default::default() };
        app.talk_to_persona(req).or_fatal(t, format_args!("say {text} to the contact"))
    };
    let first = talk("hello");
    if !first.started || first.session.project_id != "demo-copy" {
        fatal!(t, "first: {first:?}");
    }
    let session = &first.session.session_id;
    eventually(t, MINUTE, "turn done", || {
        app.session(session)
            .is_some_and(|s| s.status == sv1::SessionStatus::SESSION_STATUS_IDLE && s.progress.turn_count >= 1)
    });

    let merge = lv1::MergeProjectsRequest {
        machine_id: machine_id.clone(),
        keep_project_id: "demo".into(),
        drop_project_ids: strings(&["demo-copy"]),
        ..Default::default()
    };
    app.merge_projects(merge).or_fatal(t, "merge");

    // The grant names the kept project, and no longer the merged one.
    eventually(t, secs(30), "the grant on the kept project", || {
        let cs = clients();
        cs.len() == 1 && cs[0].grant_version > bot.grant_version + 1 && {
            let mut ids = cs[0].spec.project_ids.clone();
            ids.sort();
            ids == ["demo", "notes"]
        }
    });
    // The contact starts in the kept project, and goes on in its session.
    let ps = app.list_personas(Default::default()).or_fatal(t, "contacts").personas;
    if ps.len() != 1 || ps[0].project_id != "demo" || ps[0].session_id != *session {
        fatal!(t, "contact after the merge: {ps:?}");
    }
    let again = talk("again");
    if again.started || again.session.session_id != *session || again.session.project_id != "demo" {
        fatal!(t, "again: {again:?}");
    }
    // The project list says what was merged into the kept one.
    let ps = projects().or_fatal(t, "projects");
    if ps.len() != 1 || ps[0].merged_project_ids != ["demo-copy"] {
        fatal!(t, "projects: {ps:?}");
    }
    // A session asked for by the old id starts in the kept project.
    let s = app.start(&machine_id, in_project("demo-copy", "claude", "hi")).or_fatal(t, "start by the old id");
    if s.project_id != "demo" {
        fatal!(t, "started by the old id: {s:?}");
    }
}

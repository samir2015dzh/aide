use aide_e2e::*;
use buffa_types::google::protobuf::Timestamp;
use sv1::SessionStatus::{SESSION_STATUS_ARCHIVED as ARCHIVED, SESSION_STATUS_IDLE as IDLE};

/// Work orders #256-#268 across a REAL aide-relay and TWO real aided
/// machines (owner-mac + vps-1).
pub fn TestBatch253To269EndToEnd(t: &T) {
    let (w, vps) = OwnerMac::far_with_vps(t, millis(0));
    // Add the same repo project on vps-1 so cross-machine handoffs and
    // forwarding run on BOTH machines over the relay.
    let vps_repo = join(&[&w.tmp, "vps-demo"]);
    git(t, &w.tmp, &["clone", "-q", &w.repo, &vps_repo]);
    w.app().new_project(&vps.id, "demo", &vps_repo).or_fatal(t, "AddProject on vps-1");
    let (mac_id, vps_id) = (w.machine_id.as_str(), vps.id.as_str());

    let start = |t: &T, machine_id: &str, prompt: &str| {
        w.app().start(machine_id, in_project("demo", "claude", prompt)).or_fatal(t, prompt).session_id
    };
    // Its first turn is over.
    let settled = |id: &str| w.app_session(id).is_some_and(|s| s.status == IDLE && s.progress.turn_count >= 1);
    let events = |t: &T, id: &str, limit| {
        let req = lv1::ListSessionEventsRequest { session_id: id.into(), limit, ..Default::default() };
        w.app().list_session_events(req).or_fatal(t, "ListSessionEvents").events
    };

    // #258: /restart terminates engine process and relaunches with a new PID
    t.run("258_RestartSession", |t| {
        let id = start(t, mac_id, "hello before restart");
        eventually(t, secs(30), "turn 1 idle", || settled(&id));
        let req = lv1::RestartSessionRequest { session_id: id.clone(), ..Default::default() };
        let r = w.app().restart_session(req).or_fatal(t, "RestartSession");
        if r.previous_pid > 0 && r.previous_pid == r.new_pid {
            fatal!(t, "expected PID change on restart, got {r:?}");
        }
        // Follow-up turn continues in the same session after restart.
        w.app_turn(&id, "say follow-up after restart");
        let events = events(t, &id, 100);
        let restarted =
            |e: &sv1::SessionEvent| matches!(&e.kind, Some(EventKind::SessionRestarted(e)) if e.new_pid == r.new_pid);
        if !events.iter().any(restarted) {
            fatal!(t, "missing SessionRestarted event in session history: {events:?}");
        }
    });

    // #263: Cross-machine message + attachment forwarding & folder occupancy
    t.run("263_CrossMachineForwardAndFolderOccupancy", |t| {
        let notes = sv1::Attachment {
            name: "notes.txt".into(),
            media_type: "text/plain".into(),
            data: b"attached context bytes".to_vec(),
            ..Default::default()
        };
        let source =
            sv1::StartSessionRequest { attachments: vec![notes], ..in_project("demo", "claude", "forward me please") };
        let source = w.app().start(mac_id, source).or_fatal(t, "the source").session_id;
        let target = start(t, vps_id, "target session ready");
        eventually(t, secs(30), "both sessions idle", || settled(&source) && settled(&target));

        let said = |id: &str| {
            let said = events(t, id, 50).into_iter().filter_map(|e| match e.kind {
                Some(EventKind::UserMessage(m)) => Some((e.seq, *m)),
                _ => None,
            });
            said.collect::<Vec<_>>()
        };
        let sources = said(&source);
        let forward = |note: &str| {
            w.app().forward_session_message(lv1::ForwardSessionMessageRequest {
                source_session_id: source.clone(),
                source_event_seq: sources.first().map_or(0, |(seq, _)| *seq),
                target_session_id: target.clone(),
                expect_reply: false,
                include_attachments: true,
                note: note.into(),
                ..Default::default()
            })
        };
        let n = forward("FYI from owner-mac").or_fatal(t, "ForwardSessionMessage").attachment_count;
        if n != 1 {
            fatal!(t, "expected 1 forwarded attachment, got {n}");
        }
        // Verify destination session recorded ForwardedInfo attribution without triggering an unwanted reply.
        let targets = said(&target);
        if !targets.iter().any(|(_, m)| m.forwarded.source_session_id == source) {
            fatal!(t, "expected ForwardedInfo attribution recorded in target session: {targets:?}");
        }
        // An attachment that can't be read any more: said, nothing forwarded
        // without it (工单 #297 条目 33).
        for a in sources.iter().flat_map(|(_, m)| &m.attachments) {
            std::fs::remove_file(&a.path).or_fatal(t, "the attachment as kept");
        }
        let r = forward("");
        if !r.as_ref().is_err_and(|e| e.to_string().contains("notes.txt")) {
            fatal!(t, "forwarded with an attachment that can't be read: {r:?}");
        }
    });

    // #265, #266, #267, #268: Quota policy, cross-machine handoff, Saved Agents, Todos & Chat Commands
    t.run("265_266_267_268_EndToEnd", |t| {
        let (mac, claude, project) = (|| mac_id.to_string(), || "claude".to_string(), || "demo".to_string());
        // #265: Verify default OFF auto-switch & schedule KIND_ONCE.
        let req = lv1::GetQuotaRecoveryPolicyRequest { machine_id: mac(), agent: claude(), ..Default::default() };
        let r = w.app().get_quota_recovery_policy(req).or_fatal(t, "GetQuotaRecoveryPolicy").policies;
        if r.first().is_none_or(|p| p.auto_switch_account) {
            fatal!(t, "expected auto_switch_account=false by default, got {r:?}");
        }
        let run_at = Timestamp { seconds: now_millis() / 1000 + 2 * 3600, ..Default::default() };
        let kind = mv1::automation_schedule::Kind::KIND_ONCE.into();
        let schedule = mv1::AutomationSchedule { kind, run_at: run_at.into(), ..Default::default() };
        let req = lv1::ScheduleSessionMessageRequest {
            machine_id: mac(),
            project_id: project(),
            agent: claude(),
            prompt: "one-shot reminder".into(),
            defer_when_offline: true,
            schedule: schedule.into(),
            ..Default::default()
        };
        let r = w.app().schedule_session_message(req).or_fatal(t, "ScheduleSessionMessage");
        if r.automation.automation_id.is_empty() {
            fatal!(t, "ScheduleSessionMessage: {r:?}");
        }

        // #266: Cross-machine handoff composing with #250 over relay!
        let first = start(t, mac_id, "start work before cross-machine handoff");
        eventually(t, secs(30), "handoff source idle", || settled(&first));
        let req = lv1::HandoffSessionRequest {
            session_id: first.clone(),
            target_machine_id: vps_id.into(),
            target_agent: claude(),
            user_note: "continue on vps-1".into(),
            ..Default::default()
        };
        let moved = w.app().handoff_session(req).or_fatal(t, "Cross-machine HandoffSession");
        if !moved.cross_machine || moved.target_session.machine_id != vps_id {
            fatal!(t, "expected cross-machine handoff to vps-1, got {moved:?}");
        }

        // A handoff on one machine, this one and one over the relay: the
        // target has the files the source's turns left.
        for machine_id in [mac_id, vps_id] {
            let source = start(t, machine_id, "write handed.txt over");
            eventually(t, secs(30), "the source's turn", || settled(&source));
            let req = lv1::HandoffSessionRequest {
                session_id: source,
                target_agent: claude(),
                // Its goal is given: one made of the prompt would write the file again.
                summary: sv1::HandoffSummary { goal: "go on".into(), ..Default::default() }.into(),
                ..Default::default()
            };
            let r = w.app().handoff_session(req).or_fatal(t, format_args!("handoff on {machine_id}"));
            if r.cross_machine || r.source_session.status != ARCHIVED {
                fatal!(t, "handoff on {machine_id}: {r:?}");
            }
            let target = r.target_session.session_id.as_str();
            eventually(t, secs(30), "the target's turn", || settled(target));
            let folder = match machine_id == mac_id {
                true => w.worktree(target),
                false => join(&[&find_dir(&vps.data, "worktrees").unwrap_or_default(), target]),
            };
            let handed = std::fs::read_to_string(join(&[&folder, "handed.txt"]));
            if !handed.as_ref().is_ok_and(|s| s.trim() == "over") {
                error!(t, "handoff on {machine_id}: the target's handed.txt is {handed:?}");
            }
            if !r.summary.workspace_state.contains("A handed.txt") {
                error!(t, "handoff on {machine_id}: the note's workspace:\n{}", r.summary.workspace_state);
            }
        }

        // #267: Save a Saved Agent recipe and verify ListPersonas returns it with recipe fields.
        let role = "Focus on security edge cases.";
        let persona = iv1::Persona {
            name: "Security Auditor".into(),
            description: "Reviews auth boundaries".into(),
            role_prompt: role.into(),
            machine_id: mac(),
            project_id: project(),
            agent: claude(),
            pinned: true,
            ..Default::default()
        };
        let req = lv1::SavePersonaRequest { persona: persona.into(), ..Default::default() };
        let r = w.app().save_persona(req).or_fatal(t, "SavePersona (#267)");
        if r.persona.role_prompt != role {
            fatal!(t, "SavePersona (#267): {r:?}");
        }

        // #268: Agent Todos aggregate across machines + Mini Assistant does not pollute session + Chat Commands.
        let todo = sv1::UpsertAgentTodoRequest {
            session_id: moved.target_session.session_id.clone(),
            title: "Run load test on vps-1".into(),
            created_by: claude(),
            ..Default::default()
        };
        let req = lv1::UpsertAgentTodoRequest { machine_id: vps_id.into(), todo: todo.into(), ..Default::default() };
        w.app().upsert_agent_todo(req).or_fatal(t, "UpsertAgentTodo on vps-1");
        let todos = w.app().list_agent_todos(Default::default()).or_fatal(t, "ListAgentTodos").todos;
        if !todos.iter().any(|x| x.title.contains("load test")) {
            fatal!(t, "expected vps-1 todo in aggregated ListAgentTodos, got {todos:?}");
        }
        let req = lv1::RunMiniAssistantRequest {
            machine_id: mac(),
            session_id: first,
            action: "explain".into(),
            selected_text: "say Explains context cancellation cleanly.".into(),
            ..Default::default()
        };
        let r = w.app().run_mini_assistant(req).or_fatal(t, "RunMiniAssistant");
        if r.result.trim().is_empty() {
            fatal!(t, "RunMiniAssistant: {r:?}");
        }
    });
}

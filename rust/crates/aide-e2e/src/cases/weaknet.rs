use aide_e2e::*;
use sv1::SessionStatus;

/// The app's outbox (工单 #115), through the relay to another machine: a
/// message sent with a client_message_id and a file, then sent again with the
/// same id (its answer was lost on a weak network), is taken once, and what
/// the session records of it names the id although its text has the file
/// listed after it; a message sent while the agent waits answers its question,
/// and the answer names its id too. That is what the outbox takes a message
/// for delivered by.
pub fn TestOutboxResendThroughRelay(t: &T) {
    let env = ["AIDE_FAKE_PROVIDERS=1"];
    let w = OwnerMac::new(t, &env);
    let app = w.app();
    let (other, _) = w.other_mac("work-mac", &env);
    let far = w.log_in_machine_only(&other, &app.status(t), "work-mac").local_machine_id;
    other.new_project(&far, "billing", &git_repo(t, &[("README.md", "# billing\n")])).or_fatal(t, "add a project");
    let mut id = String::new();
    eventually(t, MINUTE, "a session on work-mac", || {
        let s = app.start(&far, in_project("billing", "claude", "say first"));
        id = s.map(|s| s.session_id).unwrap_or_default();
        !id.is_empty()
    });
    let idle = |turns| {
        eventually(t, MINUTE, "turn done", || {
            app.session(&id)
                .is_some_and(|s| s.status == SessionStatus::SESSION_STATUS_IDLE && s.progress.turn_count >= turns)
        });
    };
    let send = |text: &str, message_id: &str, client_seq, attachments| {
        app.send_message(lv1::SendMessageRequest {
            session_id: id.clone(),
            text: text.into(),
            client_message_id: message_id.into(),
            client_seq,
            attachments,
            ..Default::default()
        })
        .or_fatal(t, format_args!("send {text:?}"));
    };
    idle(1);

    for _ in 0..2 {
        let notes = sv1::Attachment { name: "notes.txt".into(), data: b"some notes\n".to_vec(), ..Default::default() };
        send("say second", "cmid-e2e-1", 1, vec![notes]);
    }
    idle(2);
    let events = app.session_events(&id);
    let echoed: Vec<_> = events
        .iter()
        .filter_map(|e| match &e.kind {
            Some(EventKind::UserMessage(u)) if u.client_message_ids.iter().any(|x| x == "cmid-e2e-1") => Some(u),
            _ => None,
        })
        .collect();
    if echoed.len() != 1 || !echoed[0].text.starts_with("say second\n\n[Aide] Attached files") {
        fatal!(t, "user messages echoing the id: {echoed:?}");
    }

    app.send(&id, "ask Pick|Which one?|red,blue").or_fatal(t, "send the question");
    eventually(t, secs(30), "the question", || app.session(&id).is_some_and(|s| s.progress.pending_question.is_set()));
    send("blue", "cmid-e2e-2", 2, vec![]);
    idle(3);
    let answered = app
        .session_events(&id)
        .iter()
        .any(|e| matches!(&e.kind, Some(EventKind::QuestionResolved(r)) if r.client_message_ids == ["cmid-e2e-2"]));
    if !answered {
        t.fatal("no QuestionResolved names the answer's id");
    }
}

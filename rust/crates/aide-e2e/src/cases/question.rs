use aide_e2e::*;

/// The question the owner's session waits with, as the app shows it.
fn pending(w: &OwnerMac, id: &str) -> sv1::Question {
    let mut q = None;
    eventually(&w.t, MINUTE, "the question", || {
        q = w.app_session(id).and_then(|s| s.progress.pending_question.as_option().cloned());
        q.is_some()
    });
    q.unwrap()
}

/// The owner answers, in the app, a question's first field.
fn answer(w: &OwnerMac, id: &str, q: &sv1::Question, selected: &[&str], text: &str) {
    let answer = sv1::Answer {
        item_id: q.items[0].id.clone(),
        selected: strings(selected),
        text: text.into(),
        ..Default::default()
    };
    let req = lv1::AnswerQuestionRequest {
        session_id: id.into(),
        question_id: q.question_id.clone(),
        answers: vec![answer],
        ..Default::default()
    };
    w.app().answer_question(req).or_fatal(&w.t, "answer the question");
}

/// An agent's form question with a field it does not require (ACP
/// elicitation) can be answered without that field, from the owner's app as
/// from the desktop app's question panel.
pub fn TestOptionalQuestionItem(t: &T) {
    let env = [format!("AIDE_GEMINI_BIN={}", fake(t, "fakeacp")), format!("FAKE_ACP_STATE={}", t.temp_dir())];
    let w = OwnerMac::with_agents(t, &env, &["gemini"]);
    let (s, r) = w.start_session(secs(120), &["--agent", "gemini", "--wait", "--prompt", "ask 选哪个颜色|红,蓝"]);
    let id = &s.session_id;
    if id.is_empty() {
        fatal!(t, "start: {r:?}");
    }
    let q = pending(&w, id);
    if q.items.len() != 2 || q.items[0].optional || !q.items[1].optional {
        fatal!(t, "items: {:?}", q.items);
    }
    answer(&w, id, &q, &["红"], "");
    eventually(t, MINUTE, "the turn finishes with the answer", || {
        let g = w.get(id);
        g.status == "idle" && g.result.contains("answer: v-红")
    });
}

/// A multiple-choice question with typed text besides (工单 #179) is answered
/// the same whichever way the owner answers it: from the app (the desktop's
/// and the phone's question panels send what was chosen and typed), as a
/// reply typed in the conversation, or with the CLI's --item; and the agent
/// is told exactly what was chosen, in order, and what was typed: with labels
/// that begin one another, a label that holds ", ", and choices and typed
/// text together.
pub fn TestMultiSelectAnswer(t: &T) {
    let w = OwnerMac::fake(t);
    let cases: [(&str, &str, &[&str], &str); 4] = [
        ("labels begin one another", "A;A, B;A, B, C;B", &["A, B", "B"], ""),
        (
            "a label holds a comma",
            "Delete both;Delete both, fix code;Email the user",
            &["Delete both, fix code", "Email the user"],
            "",
        ),
        (
            "chosen and typed",
            "Delete both;Delete both, fix code;Email the user",
            &["Email the user", "Delete both"],
            "also check the logs, then report",
        ),
        ("typed only", "Delete both;Email the user", &[], "only this"),
    ];
    for (name, labels, selected, text) in cases {
        let told = if selected.is_empty() { Value::Null } else { json!(selected) };
        let want = format!("picked: {}", json!({"selected": told, "text": text}));
        let own = aide_provider::Answer { selected: strings(selected), text: text.into(), ..Default::default() };
        let value = own.value();
        for way in ["app", "reply", "cli"] {
            t.run(&format!("{name}/{way}"), |t| {
                let prompt = format!("ask-multi Tidy|What to do|{labels}");
                let (s, r) = w.start_session(MINUTE, &["--wait", "--prompt", &prompt]);
                let id = &s.session_id;
                if id.is_empty() {
                    fatal!(t, "start: {r:?}");
                }
                let q = pending(&w, id);
                if q.items.len() != 1 || !q.items[0].multi_select {
                    fatal!(t, "question: {q:?}");
                }
                match way {
                    "app" => answer(&w, id, &q, selected, text),
                    "reply" => drop(w.turn(id, &value)),
                    _ => {
                        let item = format!("Tidy={value}");
                        w.cli_ok(MINUTE, &["session", "answer", id, "--item", &item, "-o", "json"]);
                    }
                }
                let mut g = SessionJson::default();
                eventually(t, MINUTE, "the agent told", || {
                    g = w.get(id);
                    g.status == "idle" && g.result.contains("picked: ")
                });
                if g.result != want {
                    fatal!(t, "the agent was told {}, want {want}", g.result);
                }
            });
        }
    }
}

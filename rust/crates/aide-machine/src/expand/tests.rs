//! expand_test.go, through a lookup in place of the harness's sessions.

use aide_proto::aide::session::v1::DiffStat;
use connectrpc::ErrorCode;

use super::*;

fn session(id: &str, result: &str) -> SessionRow {
    SessionRow {
        id: id.into(),
        title: "say the answer is 42".into(),
        agent: "fake".into(),
        project_id: "demo".into(),
        status: EnumValue::from(SessionStatus::SESSION_STATUS_IDLE),
        result: result.into(),
        branch: format!("aide/{id}"),
        ..Default::default()
    }
}

fn find(rows: Vec<SessionRow>) -> impl Fn(&str) -> Option<SessionRow> {
    move |id| rows.iter().find(|r| r.id == id).cloned()
}

/// TestSessionReferenceInjectsContext and TestSessionReferenceNeedsAccess.
#[test]
fn session_reference_injects_context() {
    let old = session("s_old", "the answer is 42");
    let got = expand_prompt(false, "go on from #s_old please", find(vec![old.clone()])).unwrap();
    for want in [
        "go on from #s_old please",
        "[Aide] Referenced session #s_old",
        "Title: say the answer is 42",
        "Agent: fake, project: demo, status: idle\n",
        "Final result:\nthe answer is 42",
        "[Aide] End of session #s_old",
    ] {
        assert!(got.contains(want), "prompt lacks {want:?}:\n{got}");
    }
    assert!(!got.contains("Changes:"));
    let mut changed = old.clone();
    changed.progress.diff_stat =
        buffa::MessageField::some(DiffStat { files_changed: 1, insertions: 1, ..Default::default() });
    let got = expand_prompt(false, "#s_old", find(vec![changed])).unwrap();
    assert!(got.contains("Changes: branch aide/s_old, 1 files changed, +1 −0\n"), "{got}");
    let none = expand_prompt(false, "(#s_old)", find(vec![session("s_old", "")])).unwrap();
    assert!(none.contains("Final result: (none yet)\n"), "{none}");

    for r in ["#s_old", "#s_nosuch_session"] {
        let e = expand_prompt(false, &format!("look at {r}"), find(vec![])).unwrap_err();
        assert_eq!(e.code, ErrorCode::NotFound);
        assert!(crate::text(&e).contains(&format!("referenced session {r}")), "{e:?}");
    }
    // A literal caller's text is as written.
    assert_eq!(expand_prompt(true, "!plan #s_old", find(vec![])).unwrap(), "!plan #s_old");
}

/// TestSessionReferenceTruncates.
#[test]
fn session_reference_truncates() {
    let long = "x".repeat(MAX_REF_RESULT_CHARS + 100);
    let got = expand_prompt(false, "#s_old", find(vec![session("s_old", &long)])).unwrap();
    assert!(got.contains("[truncated: 4000 of 4100 characters shown]"));
    assert!(!got.contains(&"x".repeat(MAX_REF_RESULT_CHARS + 1)));
}

/// TestMacros.
#[test]
fn macros() {
    for (name, body) in MACROS {
        let got = expand_prompt(false, &format!("  !{name} fix the login bug"), find(vec![])).unwrap();
        assert_eq!(got, format!("{body}\n\nfix the login bug"));
        assert_eq!(expand_prompt(false, &format!("!{name}"), find(vec![])).unwrap(), body);
    }
    let e = expand_prompt(false, "!nope do it", find(vec![])).unwrap_err();
    assert_eq!(e.code, ErrorCode::InvalidArgument);
    assert!(crate::text(&e).contains("!implement, !plan"), "{e:?}");
    // Not a macro or a reference: left as written.
    for s in ["run it! now", "write to @alice", "see issue#s_x", "!!", "! plan"] {
        assert_eq!(expand_prompt(false, s, find(vec![])).unwrap(), s);
    }
}

/// TestSessionReferenceLimitAndChanges, its limit.
#[test]
fn session_reference_limit() {
    let rows: Vec<SessionRow> = (0..6).map(|i| session(&format!("s_{i}"), "ok")).collect();
    let text: Vec<String> = (0..6).map(|i| format!("#s_{i}")).collect();
    let e = expand_prompt(false, &text.join(" "), find(rows.clone())).unwrap_err();
    assert_eq!(crate::text(&e), "6 sessions referenced; at most 5 per message");
    // The same one twice is one.
    let got = expand_prompt(false, "#s_1 and #s_1", find(rows)).unwrap();
    assert_eq!(got.matches("[Aide] Referenced session #s_1").count(), 1);
}

#[test]
fn phases() {
    assert_eq!(phase_of(EnumValue::from(SessionStatus::SESSION_STATUS_WAITING_INPUT)), "waiting_input");
    assert_eq!(phase_of(EnumValue::from(99)), "99");
}

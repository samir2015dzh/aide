use std::time::{Duration, SystemTime};

use aide_e2e::phone::{app_value, record};
use aide_e2e::*;
use sv1::{FailureKind, ResetSource, Session, SessionStatus};

/// 工单 #293: a session that stops on its agent's quota, as the owner's phone
/// reads it from a real machine (the Android app's core, protojson): its
/// failure carries when the quota is back, an exact time when the agent said
/// it (the scripted agent's `quota 2h`) and an estimate, marked as one, when
/// it did not; the session carries when the machine resumes it by itself,
/// with the owner's policy on, and none with it off, the machine's agent
/// saying which; a message drops the resume. A turn waiting to retry after a
/// rate limit says when it retries (#4). What the phone read is recorded for
/// the app's QuotaResetUiTest (AIDE_ANDROID_QUOTA_RECORD names the file;
/// apps/android/app/src/test/resources/quota293-recorded.json holds one).
pub fn TestQuotaResetShown(t: &T) {
    let (env, args) = (strings(&["AIDE_FAKE_PROVIDERS=1"]), strings(&["--retry-delay", "10m"]));
    let w = OwnerMac::with(t, Setup { env, args, ..Setup::default() });
    let (phone, st) = Phone::pixel(&w);
    let phone = &phone.app;
    let machine_id = &st.local_machine_id;
    let start = |title: &str, prompt: &str| phone.start_titled(t, (machine_id, "demo"), "claude", title, prompt);
    // A session's events once its turn's failure, with its reset, is among
    // them: the list can say so a moment before.
    let failed_events = |id: &str, f: &sv1::Failure| {
        let mut out = vec![];
        eventually(t, secs(30), "the turn's failure with its reset", || {
            out = phone.page_events(t, id);
            out.iter()
                .any(|e| matches!(&e.kind, Some(EventKind::TurnCompleted(c)) if c.failure.resets_at == f.resets_at))
        });
        out
    };
    // The machine once its Claude Code resumes by itself, or doesn't.
    let machine = |auto_resume: bool| {
        let mut m = None;
        eventually(t, MINUTE, &format!("Claude Code's auto-resume {auto_resume}"), || {
            let ms = phone.list_machines(Default::default()).unwrap_or_default().machines;
            m = ms.into_iter().find(|m| {
                let its =
                    |a: &mv1::AgentStatus| a.name == "claude" && a.quota_recovery.auto_resume_on_reset == auto_resume;
                m.machine_id == *machine_id && m.status.agents.iter().any(its)
            });
            m.is_some()
        });
        m.unwrap()
    };
    let idle = |s: &Session| s.status == SessionStatus::SESSION_STATUS_IDLE && s.progress.last_failure.is_set();
    let near = |what: &str, got: SystemTime, want: SystemTime| {
        let off = got.duration_since(want).unwrap_or_else(|e| e.duration());
        if off > MINUTE {
            fatal!(t, "{what}: {got:?}, want about {want:?}");
        }
    };
    let quota = |f: &sv1::Failure, source: ResetSource| {
        if f.kind != FailureKind::FAILURE_KIND_QUOTA || f.reset_source != source {
            fatal!(t, "the failure, want a quota's, {source:?}: {f:?}");
        }
    };
    let hours = |n: u64| Duration::from_secs(n * 3600);

    // The agent says when (in two hours); the owner's policy is off.
    let off_machine = machine(false);
    let before = SystemTime::now();
    let exact = &start("额度用完（确切）", "quota 2h");
    let exact_s = phone.wait_session(t, exact, "the exact session failed on its quota", idle);
    let f = &exact_s.progress.last_failure;
    quota(f, ResetSource::RESET_SOURCE_AGENT);
    near("the exact reset", time_of(&f.resets_at), before + hours(2));
    if exact_s.quota_resume_at.is_set() {
        fatal!(t, "a resume scheduled with the policy off: {:?}", exact_s.quota_resume_at);
    }
    let exact_events = failed_events(exact, f);

    // The owner's policy on; the agent says nothing of when: an estimate,
    // and the resume scheduled.
    let policy = mv1::QuotaRecoveryPolicy { agent: "claude".into(), auto_resume_on_reset: true, ..Default::default() };
    let req = lv1::SetQuotaRecoveryPolicyRequest {
        machine_id: machine_id.clone(),
        policy: policy.into(),
        ..Default::default()
    };
    phone.set_quota_recovery_policy(req).or_fatal(t, "turn the policy on");
    let on_machine = machine(true);
    // Turned on after it stopped (所有者 2026-12-18 裁定，工单 #293 跟进): the
    // session the quota stopped before resumes too, when the agent said.
    let what = "the session stopped before the policy was on, its resume scheduled";
    let resumed = phone.wait_session(t, exact, what, |s| s.quota_resume_at.is_set());
    near("the resume of the session stopped before", time_of(&resumed.quota_resume_at), time_of(&f.resets_at));
    let before = SystemTime::now();
    let guess = &start("额度用完（估算）", "fail you've hit your limit");
    let what = "the estimated session failed, its resume scheduled";
    let guess_s = phone.wait_session(t, guess, what, |s| idle(s) && s.quota_resume_at.is_set());
    let g = &guess_s.progress.last_failure;
    quota(g, ResetSource::RESET_SOURCE_ESTIMATE);
    near("the estimated reset", time_of(&g.resets_at), before + 15 * MINUTE);
    near("the scheduled resume", time_of(&guess_s.quota_resume_at), time_of(&g.resets_at));
    let guess_events = failed_events(guess, g);

    // A rate limit the machine retries in ten minutes: the note says when.
    let before = SystemTime::now();
    let limited = "fail-times 1 Selected model is at capacity. Please try a different model.\nsay done";
    let retry = &start("限流重试", limited);
    let (mut retry_events, mut note) = (vec![], None);
    eventually(t, MINUTE, "the retry note", || {
        retry_events = phone.page_events(t, retry);
        note = retry_events.iter().rev().find_map(|e| match &e.kind {
            Some(EventKind::Error(x)) if x.message.contains("retrying in") => x.failure.clone().into_option(),
            _ => None,
        });
        note.is_some()
    });
    let note = note.unwrap();
    if note.reset_source != ResetSource::RESET_SOURCE_RETRY {
        fatal!(t, "retry note: {note:?}");
    }
    near("the retry", time_of(&note.resets_at), before + 10 * MINUTE);
    let retry_s =
        phone.wait_session(t, retry, "the retrying session", |s| s.status == SessionStatus::SESSION_STATUS_RUNNING);

    // A message drops the scheduled resume.
    let req = lv1::SendMessageRequest { session_id: guess.clone(), text: "say by hand".into(), ..Default::default() };
    phone.send_message(req).or_fatal(t, "a message by hand");
    phone.wait_session(t, guess, "the resume dropped by a message", |s| !s.quota_resume_at.is_set());
    let req = lv1::InterruptSessionRequest { session_id: retry.clone(), ..Default::default() };
    phone.interrupt_session(req).or_fatal(t, "stop the retrying one");

    // As the app reads them (api/Models.kt: Failure.resetsAt and
    // resetSource, Session.quotaResumeAt, AgentStatus.quotaRecovery).
    let doc = json!({
        "exact": app_value(&exact_s),
        "exactEvents": app_value(&exact_events),
        "offMachine": app_value(&off_machine),
        "guess": app_value(&guess_s),
        "guessEvents": app_value(&guess_events),
        "onMachine": app_value(&on_machine),
        "retry": app_value(&retry_s),
        "retryEvents": app_value(&retry_events),
    });
    let source = |key: &str| &doc[key]["progress"]["lastFailure"]["resetSource"];
    let on = json!({"agent": "claude", "autoResumeOnReset": true});
    for (key, ok) in [
        ("exact", source("exact") == "RESET_SOURCE_AGENT" && doc["exact"]["quotaResumeAt"].is_null()),
        ("guess", source("guess") == "RESET_SOURCE_ESTIMATE" && doc["guess"]["quotaResumeAt"].is_string()),
        (
            "retryEvents",
            list(&doc["retryEvents"]).iter().any(|e| e["error"]["failure"]["resetSource"] == "RESET_SOURCE_RETRY"),
        ),
        ("onMachine", list(&doc["onMachine"]["status"]["agents"]).iter().any(|a| a["quotaRecovery"] == on)),
    ] {
        if !ok {
            fatal!(t, "what the app reads in {key}: {}", doc[key]);
        }
    }
    record(t, "AIDE_ANDROID_QUOTA_RECORD", &doc);
}

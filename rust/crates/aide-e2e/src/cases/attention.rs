use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use aide_e2e::*;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use sv1::{MarkSessionSeenRequest, Question, Session, SessionStatus};

/// Whether a session's last turn ended well and, unseen, no device of the
/// owner opened it since (StateOf's done_unseen), or one did (its done).
fn done(s: &Session, unseen: bool) -> bool {
    s.status == SessionStatus::SESSION_STATUS_IDLE
        && !s.progress.last_failure.is_set()
        && (s.seen.is_set() && s.progress.turn_count > s.seen.turns) == unseen
}

/// The states of a session (docs/session-states.md §2, §7), as the owner
/// lives them, with the owner's Mac (its aided, as the desktop app talks to
/// it) and a phone (a mobile core, as the phone apps run it) both following
/// the owner's world:
///
///   - an agent's finished turn is done_unseen everywhere, the agent's CLI
///     included, until a device of the owner opens it; opened on the phone,
///     the Mac's screen has it done, and the other way round: the machine
///     keeps what the owner saw, and every device reads it from there;
///   - a question goes to the desktop first: phones are told only once no
///     desktop said it told the owner within the grace; when one did, the
///     owner away, once it is still unanswered at the escalation; never
///     once it is answered meanwhile, or the owner was at the desktop.
///
/// The grace and the escalation are 5 s and 15 s here (10 s and 3 min as
/// shipped).
pub fn TestAttentionTriage(t: &T) {
    let (grace, escalate) = (secs(5), secs(15));
    let env = [
        format!("AIDE_GEMINI_BIN={}", program(&bin_dir(t), "fakeacp")),
        format!("FAKE_ACP_STATE={}", join(&[&t.temp_dir(), "fakeacp"])),
        format!("AIDE_QUESTION_DESKTOP_GRACE={}s", grace.as_secs()),
        format!("AIDE_QUESTION_ESCALATE_AFTER={}s", escalate.as_secs()),
    ];
    let grant = Some(lv1::GrantSpec { agents: vec!["gemini".into()], ..Default::default() });
    let w = OwnerMac::with(t, Setup { env: env.into(), grant, ..Setup::default() });
    let spool = join(&[&t.temp_dir(), "push"]);
    w.relay_args.lock().unwrap().extend(strings(&["--push-spool", &spool]));
    w.restart_relay();
    eventually(t, secs(30), "the machine is back on the relay", || {
        let r = w.cli(secs(30), &["project", "list"]);
        r.code == 0 && r.stdout.contains("owner-mac/demo")
    });
    let desk = &w.app();
    let st = desk.get_status(Default::default()).or_fatal(t, "status");
    let phone = Phone::join(&w, &st.relay_url, &t.temp_dir(), "test-iphone", "ios");
    let phone = &phone.app;
    let (desk_screen, phone_screen) = (Screen::watch(t, desk), Screen::watch(t, phone));
    // A phone registered for questions: what the machine hands the relay for
    // it is spooled.
    let (key, public) = aide_identity::new_inbox_key();
    eventually(t, secs(30), "the phone registered for notices", || {
        let req = lv1::RegisterPushRequest {
            token: "abc123".into(),
            environment: "development".into(),
            notice_public_key: public.clone(),
            kinds: vec!["question".into()],
            ..Default::default()
        };
        phone.register_push(req).is_ok()
    });
    // The machine hears of the registration over its update stream.
    std::thread::sleep(secs(1));

    let reads = |id: &str, unseen: bool| {
        for scr in [&desk_screen, &phone_screen] {
            eventually(t, secs(30), &format!("{id} reads done, unseen {unseen}"), || {
                scr.has(|s| s.sessions.get(id).is_some_and(|s| done(s, unseen)))
            });
        }
    };
    let mark = |on: &Local, what: MarkSessionSeenRequest| {
        on.mark_session_seen(what).or_fatal(t, "mark the session seen").session.into_option().unwrap_or_default()
    };
    let opened = |id: &str| MarkSessionSeenRequest { session_id: id.into(), opened: true, ..Default::default() };

    // An agent's turn ends: a new result, on both screens and to the CLI.
    let args = ["--agent", "gemini", "--title", "写 hello", "--prompt", "say 好了", "--wait"];
    let (s, r) = w.start_session(MINUTE, &args);
    let id = &s.session_id;
    if id.is_empty() {
        fatal!(t, "start: {r:?}");
    }
    reads(id, true);
    let got = w.get(id);
    if got.state != "done_unseen" {
        fatal!(t, "the CLI: {got:?}");
    }
    // Opened on the phone: done on the Mac too.
    mark(phone, opened(id));
    reads(id, false);
    // Another turn: new again; opened on the Mac, done on the phone.
    let (_, r) = w.send(MINUTE, id, "say 又好了");
    if r.code != 0 {
        fatal!(t, "send: {r:?}");
    }
    reads(id, true);
    let first = mark(desk, opened(id));
    if first.seen.turns != 2 {
        fatal!(t, "opened on the Mac: {first:?}");
    }
    reads(id, false);
    // Opened again: nothing new, nothing written (the store keeps whole
    // seconds).
    let again = mark(desk, opened(id));
    if again.updated_at.seconds != first.updated_at.seconds {
        fatal!(t, "opened again: {again:?}");
    }

    // Questions. When the phone was told of one, by session.
    let pushed = RefCell::new((HashMap::<String, Instant>::new(), HashSet::new()));
    let told = |id: &str| {
        let (when, read_already) = &mut *pushed.borrow_mut();
        let files = std::fs::read_dir(&spool).into_iter().flatten().flatten().map(|f| f.path());
        for f in files.filter(|f| f.extension().is_some_and(|e| e == "json")) {
            if !read_already.insert(f.clone()) {
                continue;
            }
            let said = std::fs::read(&f).or_fatal(t, "a spooled notice");
            let said: Value = serde_json::from_slice(&said).or_fatal(t, format_args!("{f:?}"));
            let sealed = STANDARD.decode(text(&said["payload"]["aide"]["n"])).or_fatal(t, format_args!("{said}"));
            let n: sv1::Notice = aide_identity::open_notice(&key, &sealed).or_fatal(t, "open notice");
            if n.kind == "question" {
                when.entry(n.session_id).or_insert_with(Instant::now);
            }
        }
        when.get(id).copied()
    };
    let ask = |title: &str| {
        let at = Instant::now();
        let prompt = "ask 选哪个|红,蓝\nsay 好";
        let args = ["--agent", "gemini", "--title", title, "--prompt", prompt, "--wait"];
        let (s, r) = w.start_session(MINUTE, &args);
        if s.session_id.is_empty() {
            fatal!(t, "start: {r:?}");
        }
        let q = desk.session(&s.session_id).and_then(|s| s.progress.pending_question.clone().into_option());
        (s.session_id, q.or_fatal(t, format_args!("no question on {title}")), at)
    };
    // The desktop tells the machine it told the owner of it (the app's main
    // process: questionAcks).
    let tell = |id: &str, q: &Question, present: bool| {
        let (session_id, question_id) = (id.into(), q.question_id.clone());
        mark(desk, MarkSessionSeenRequest { session_id, question_id, present, ..Default::default() });
    };
    // What the phone app decides on (LiveNotices.questionDue): what the
    // machine keeps, as its Watch brings it.
    let phone_has = |id: &str, q: &Question, present: bool| {
        eventually(t, secs(30), &format!("the phone's view of {id}"), || {
            phone_screen.has(|s| {
                let seen = s.sessions.get(id).map(|s| &s.seen);
                seen.is_some_and(|s| s.question_id == q.question_id && s.question_present == present)
            })
        });
    };
    // Waits until the phone was told of it, which must not be before `after`.
    let told_after = |id: &str, asked: Instant, after: Duration, what: &str| {
        eventually(t, secs(30), what, || told(id).is_some());
        let took = told(id).unwrap() - asked;
        if took < after {
            fatal!(t, "{what}: after {took:?}, before {after:?}");
        }
    };
    let not_told = |ids: &[&String], when: &str| {
        for id in ids {
            if told(id).is_some() {
                fatal!(t, "{id} told to the phone {when}");
            }
        }
    };

    // No desktop told of it: the phone, once the grace is over (not before).
    let (alone, _, at) = ask("没人告诉");
    told_after(&alone, at, grace, "the phone told of a question no desktop took");

    // Told by the desktop, the owner away; told, then answered; told with
    // the owner there.
    let (away, away_q, away_at) = ask("人不在");
    tell(&away, &away_q, false);
    let (answered, answered_q, _) = ask("答了");
    tell(&answered, &answered_q, false);
    let (there, there_q, _) = ask("人在");
    tell(&there, &there_q, true);
    phone_has(&away, &away_q, false);
    phone_has(&there, &there_q, true);
    let red =
        sv1::Answer { item_id: answered_q.items[0].id.clone(), selected: vec!["红".into()], ..Default::default() };
    let req = lv1::AnswerQuestionRequest {
        session_id: answered.clone(),
        question_id: answered_q.question_id.clone(),
        answers: vec![red],
        ..Default::default()
    };
    desk.answer_question(req).or_fatal(t, "answer");
    // Past the grace: none of them yet.
    std::thread::sleep((away_at + grace + secs(2)).saturating_duration_since(Instant::now()));
    not_told(&[&away, &answered, &there], "within the grace though the desktop had it");
    // The one still waiting, the owner away: at the escalation.
    told_after(&away, away_at, escalate, "the unanswered question escalated to the phone");
    // The answered one, and the one the owner was there for: never.
    std::thread::sleep(secs(3));
    not_told(&[&answered, &there], "after all");
}

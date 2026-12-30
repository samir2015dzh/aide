use std::cell::RefCell;
use std::collections::BTreeSet;

use aide_e2e::*;
use base64::prelude::{BASE64_STANDARD, Engine};

/// What the relay hands to the push service (its --push-spool folder) for the
/// owner's iPhone, whose key opens the notices.
pub struct Spool {
    dir: String,
    private: Vec<u8>,
    public: Vec<u8>,
    seen: RefCell<BTreeSet<String>>,
}

impl Spool {
    /// Has w's relay fill one, from a restart on; its machine is back on it.
    #[track_caller]
    pub fn new(t: &T, w: &OwnerMac) -> Spool {
        let dir = join(&[&t.temp_dir(), "push"]);
        w.relay_args.lock().unwrap().extend(strings(&["--push-spool", &dir]));
        w.restart_relay();
        eventually(t, secs(30), "the machine is back on the relay", || {
            let r = w.cli(secs(30), &["project", "list"]);
            r.code == 0 && r.stdout.contains("owner-mac/demo") && !r.stdout.contains("offline")
        });
        let (private, public) = aide_identity::new_inbox_key();
        Spool { dir, private, public, seen: RefCell::default() }
    }

    /// Registers the iPhone for these kinds of notices, once the owner is on
    /// the relay; the machine has heard of it when this returns.
    #[track_caller]
    pub fn register(&self, t: &T, w: &OwnerMac, within: std::time::Duration, kinds: &[&str]) {
        eventually(t, within, "the iPhone registered", || {
            let req = lv1::RegisterPushRequest {
                token: "abc123".into(),
                environment: "development".into(),
                notice_public_key: self.public.clone(),
                kinds: strings(kinds),
                ..Default::default()
            };
            w.app().register_push(req).is_ok()
        });
        // The machine hears of the registration over its update stream.
        std::thread::sleep(secs(1));
    }

    /// The names of all it was handed, oldest first.
    pub fn files(&self) -> BTreeSet<String> {
        let all = std::fs::read_dir(&self.dir).into_iter().flatten().flatten();
        all.map(|f| f.path().display().to_string()).filter(|f| f.ends_with(".json")).collect()
    }

    /// The notices not read yet, oldest first, opened.
    #[track_caller]
    pub fn read(&self, t: &T) -> Vec<sv1::Notice> {
        let new: Vec<String> = self.files().difference(&self.seen.borrow()).cloned().collect();
        self.seen.borrow_mut().extend(new.iter().cloned());
        let open = |f: &String| {
            let s: Value = serde_json::from_str(&read(t, f)).or_fatal(t, f);
            let (aps, n) = (&s["payload"]["aps"], s["payload"]["aide"]["n"].as_str().unwrap_or_default());
            if s["token"] != "abc123"
                || s["environment"] != "development"
                || aps["mutable-content"] != 1
                || aps["alert"]["loc-key"] != "notice.body"
            {
                fatal!(t, "payload: {s}");
            }
            let sealed = BASE64_STANDARD.decode(n).or_fatal(t, "the notice");
            aide_identity::open_notice(&self.private, &sealed).or_fatal(t, "open the notice")
        };
        new.iter().map(open).collect()
    }
}

/// A trusted device registers for notifications; the machine seals a notice
/// to its key when a session asks something or fails, or when an agent starts
/// one (with its title, which a long prompt cuts short), the relay announces
/// requests to connect, and the push service gets only ciphertext and a
/// generic alert. Kinds the device did not ask for are not sent.
pub fn TestPushNotices(t: &T) {
    // --retry-delay: its rate limit fails at once.
    let grant = lv1::GrantSpec { agents: strings(&["gemini"]), ..Default::default() };
    let args = strings(&["--retry-delay", "0"]);
    let w = OwnerMac::with(t, Setup { env: gemini_env(t), args, grant: Some(grant), ..Setup::default() });
    // A push service the relay doesn't know (Mi Push, given up) is refused.
    let req = lv1::RegisterPushRequest {
        token: "regid".into(),
        environment: "production".into(),
        notice_public_key: vec![0; 32],
        service: "mipush".into(),
        ..Default::default()
    };
    refused(t, "another push service", w.app().register_push(req), ErrorCode::InvalidArgument, "");

    let spool = Spool::new(t, &w);
    let register = |kinds: &[&str]| spool.register(t, &w, secs(10), kinds);
    register(&["question", "failure"]);
    let wait_for = |kind: &str| {
        let mut got = None;
        eventually(t, secs(30), &format!("a {kind} notice"), || {
            got = spool.read(t).into_iter().find(|n| n.kind == kind);
            got.is_some()
        });
        got.unwrap()
    };
    let start = |title: &str, prompt: &str| {
        w.start_session(MINUTE, &["--agent", "gemini", "--title", title, "--prompt", prompt, "--wait"])
    };
    // The payloads carry no session content in the clear.
    let sealed = |secrets: &[&str]| {
        for f in spool.files() {
            let raw = read(t, &f);
            if secrets.iter().any(|s| raw.contains(s)) {
                fatal!(t, "plaintext in the push payload: {raw}");
            }
        }
    };

    let (q, r) = start("选颜色", "ask 选哪个颜色|红,蓝");
    if q.session_id.is_empty() {
        fatal!(t, "start: {r:?}");
    }
    let n = wait_for("question");
    let items = &n.question.items;
    if (&n.session_id, n.title.as_str(), n.grant.as_str(), n.machine.as_str())
        != (&q.session_id, "选颜色", "bot", "owner-mac")
        || !items.first().is_some_and(|i| i.text == "选哪个颜色" && i.options.len() == 2)
    {
        fatal!(t, "question notice: {n:?}");
    }
    sealed(&["选哪个颜色", &q.session_id]);

    start("限流", "fail rate limited");
    let n = wait_for("failure");
    if n.title != "限流" || n.failure == sv1::FailureKind::FAILURE_KIND_UNSPECIFIED {
        fatal!(t, "failure notice: {n:?}");
    }

    // A finished turn and a new session were not asked for: nothing is sent
    // for them.
    start("写 hello", "say 好了");
    std::thread::sleep(secs(2));
    let unasked = spool.read(t).into_iter().find(|n| n.kind == "turn_done" || n.kind == "session_started");
    if let Some(n) = unasked {
        fatal!(t, "a notice nobody asked for: {n:?}");
    }

    // A new session, once asked for: its title is the long prompt's start.
    register(&["question", "failure", "session_started"]);
    let prompt = format!("say {}", "长".repeat(300));
    let (ns, r) = w.start_session(MINUTE, &["--agent", "gemini", "--prompt", &prompt]);
    if ns.session_id.is_empty() {
        fatal!(t, "start: {r:?}");
    }
    let n = wait_for("session_started");
    if n.session_id != ns.session_id
        || n.title != format!("say {}…", "长".repeat(36))
        || [&n.grant, &n.machine, &n.project, &n.agent] != ["bot", "owner-mac", "demo", "gemini"]
    {
        fatal!(t, "session_started notice: {n:?}");
    }
    sealed(&["长长"]);

    // Stopping: an empty token. Nothing more is sent (once what was under way
    // is delivered).
    std::thread::sleep(secs(1));
    spool.read(t);
    w.app().register_push(Default::default()).or_fatal(t, "unregister");
    std::thread::sleep(secs(1));
    start("又问", "ask 还要吗|要,不要");
    std::thread::sleep(secs(2));
    let got = spool.read(t);
    if !got.is_empty() {
        fatal!(t, "notices after unregistering: {got:?}");
    }
}

/// A session asks its question while the machine has no connection to the
/// relay. The notice is not lost: it goes out once the machine is connected
/// again. A question answered meanwhile (on the Mac itself, which needs no
/// relay) is not announced any more.
pub fn TestPushNoticeWaitsForRelay(t: &T) {
    let w = OwnerMac::for_agents(t, &gemini_env(t), &["gemini"]);
    let spool = Spool::new(t, &w);
    spool.register(t, &w, secs(15), &["question"]);
    // Two sessions that ask after a while; the relay goes away before they do
    // (it has stopped before either asks: checked below).
    let start = |title: &str, ask: &str| {
        let prompt = format!("sleep 10s\nask {ask}");
        let (s, r) = w.start_session(MINUTE, &["--agent", "gemini", "--title", title, "--prompt", &prompt]);
        if s.session_id.is_empty() {
            fatal!(t, "start: {r:?}");
        }
        s.session_id
    };
    let (kept, answered) = (start("留着问", "选哪个|红,蓝"), start("已回答", "要吗|要,不要"));
    w.relay().stop();
    let app = w.app();
    let asked = |id: &str| app.session(id).and_then(|s| s.progress.pending_question.clone().into_option());
    if asked(&kept).is_some() || asked(&answered).is_some() {
        t.fatal("a session asked before the relay stopped: give them longer");
    }
    eventually(t, secs(30), "both sessions ask", || asked(&kept).is_some() && asked(&answered).is_some());
    app.answer(&answered, &asked(&answered).unwrap(), "要").or_fatal(t, "answer");
    std::thread::sleep(secs(1));
    let early = spool.files();
    if !early.is_empty() {
        fatal!(t, "{} notices reached the push service with the relay stopped", early.len());
    }

    w.start_relay();
    let mut got = vec![];
    eventually(t, MINUTE, "the question's notice, once the machine is connected again", || {
        got.extend(spool.read(t));
        !got.is_empty()
    });
    std::thread::sleep(secs(3)); // what else would come has come
    got.extend(spool.read(t));
    if got.len() != 1 || got[0].kind != "question" || got[0].session_id != kept || got[0].title != "留着问" {
        fatal!(t, "notices after the relay came back: {got:?}");
    }
}

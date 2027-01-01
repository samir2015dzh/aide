use std::path::Path;
use std::time::Instant;

use aide_e2e::*;

/// Stand-ins for systemd-inhibit and gnome-session-inhibit, first on aided's
/// PATH: each notes its arguments and pid, then runs until its stdin closes,
/// as what the real ones are given to run does.
struct Inhibitors {
    dir: String,
}

const NAMES: [&str; 2] = ["systemd-inhibit", "gnome-session-inhibit"];

impl Inhibitors {
    fn new(t: &T) -> Inhibitors {
        let dir = t.temp_dir();
        for name in NAMES {
            let text = format!("#!/bin/sh\necho \"$$ $*\" >> '{dir}/{name}.log'\nexec cat\n");
            write_script(t, &join(&[&dir, name]), &text);
        }
        Inhibitors { dir }
    }

    /// Each time name ran: its pid and arguments.
    fn runs(&self, name: &str) -> Vec<(u32, String)> {
        let log = std::fs::read_to_string(join(&[&self.dir, &format!("{name}.log")])).unwrap_or_default();
        log.lines().filter_map(|l| l.split_once(' ').map(|(pid, args)| (pid.parse().unwrap(), args.into()))).collect()
    }

    /// Whether both run now (Some(true)) or neither (Some(false)).
    fn held(&self) -> Option<bool> {
        let alive = |pid: u32| {
            let stat = std::fs::read_to_string(Path::new("/proc").join(pid.to_string()).join("stat"));
            stat.is_ok_and(|s| !s.contains(") Z "))
        };
        let n = NAMES.iter().filter(|name| self.runs(name).iter().any(|(pid, _)| alive(*pid))).count();
        [Some(false), None, Some(true)][n]
    }
}

/// The computer is kept awake while an agent is in the middle of a turn, and
/// for a moment after the last one: one hold for turns that follow one
/// another; none while a session waits for an answer or is idle; let go at
/// once when the owner turns it off; and gone with aided, killed too.
pub fn TestKeepAwakeWhileAgentsWork(t: &T) {
    let settle = secs(3);
    let inh = Inhibitors::new(t);
    let w = OwnerMac::new(
        t,
        &[
            "AIDE_FAKE_PROVIDERS=1".to_string(),
            format!("AIDE_TEST_AWAKE_SETTLE={}", settle.as_secs()),
            format!("PATH={}:{}", inh.dir, std::env::var("PATH").unwrap_or_default()),
        ],
    );
    let held = |want: bool, why: &str| eventually(t, secs(20), why, || inh.held() == Some(want));
    let setting = || w.app().machine(&w.machine_id).and_then(|m| m.status.keep_awake);
    let set = |enabled: bool| {
        let req = lv1::SetMachineKeepAwakeRequest { machine_id: w.machine_id.clone(), enabled, ..Default::default() };
        w.app().set_machine_keep_awake(req).or_fatal(t, "set keep awake");
        eventually(t, secs(10), "the setting shown", || setting() == Some(enabled));
    };
    let start = |prompt: &str| {
        let s = w.app().start(&w.machine_id, in_project("demo", "claude", prompt)).or_fatal(t, "start");
        s.session_id
    };
    let status = |id: &str, want: sv1::SessionStatus| {
        eventually(t, MINUTE, &format!("{want:?}"), || w.app_session(id).is_some_and(|s| s.status == want))
    };
    const IDLE: sv1::SessionStatus = sv1::SessionStatus::SESSION_STATUS_IDLE;

    if setting() != Some(true) || inh.held() != Some(false) {
        fatal!(t, "before any turn: on {:?}, held {:?}", setting(), inh.held());
    }

    // A turn, and another soon after it: one hold, outlasting them.
    let id = start("sleep 2s\nsay one");
    held(true, "held in a turn");
    for (name, want) in [(NAMES[0], "--what=idle "), (NAMES[1], "--inhibit suspend ")] {
        if !inh.runs(name)[0].1.contains(want) {
            error!(t, "{name} was given {:?}", inh.runs(name)[0].1);
        }
    }
    status(&id, IDLE);
    w.app().send(&id, "sleep 2s\nsay two").or_fatal(t, "send");
    std::thread::sleep(secs(1));
    status(&id, IDLE);
    let ended = Instant::now();
    if inh.held() != Some(true) {
        error!(t, "let go as the turn ended");
    }
    held(false, "let go after the last turn");
    if ended.elapsed() < settle - secs(1) || inh.runs(NAMES[0]).len() != 1 {
        error!(t, "let go after {:?}; holds: {:?}", ended.elapsed(), inh.runs(NAMES[0]));
    }

    // Waiting for the owner's answer holds nothing; answered, the turn does.
    let id = start("ask 颜色|选哪个颜色|红,蓝\nsleep 5s\nsay done");
    status(&id, sv1::SessionStatus::SESSION_STATUS_WAITING_INPUT);
    held(false, "let go while it waits for an answer");
    let q = w.app_session(&id).and_then(|s| s.progress.pending_question.clone().into_option());
    w.app().answer(&id, &q.or_fatal(t, "no question"), "红").or_fatal(t, "answer");
    held(true, "held once answered");
    status(&id, IDLE);

    // Turned off in a turn, it lets go at once; on again, it holds.
    let id = start("sleep 30s\nsay long");
    status(&id, sv1::SessionStatus::SESSION_STATUS_RUNNING); // the last turn's hold may still be there
    held(true, "held in the long turn");
    set(false);
    held(false, "let go when turned off");
    set(true);
    held(true, "held when turned on again");

    // aided killed in the middle of a turn leaves no hold behind.
    if w.app_session(&id).is_none_or(|s| s.status != sv1::SessionStatus::SESSION_STATUS_RUNNING) {
        t.fatal("the long turn ended too soon");
    }
    w.owner().kill();
    held(false, "gone with aided");
}

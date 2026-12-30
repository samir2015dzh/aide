use aide_e2e::*;

/// 工单 #198: what an earlier release left on disk (the relay's, the owner's
/// and the machine's databases and files, the agent CLI's) is taken up by
/// this build. The earlier release's relay, aided and aide
/// (AIDE_E2E_UPGRADE_FROM, a folder of them as the e2e build makes them; CI
/// builds the latest releases') set up an owner with its machine, a session
/// with turns and an archived one; then this build's start on the same
/// folders, and every one of them goes on: the machine opens (0.2.20 failed
/// there: "migration 25: table sent_messages already exists"), the sessions
/// are listed, the old one takes a new turn in its own conversation, the
/// archived one comes back, and a new session runs. Once with the relay
/// upgraded too, once with the earlier one kept (a server not updated yet).
/// Without AIDE_E2E_UPGRADE_FROM it is skipped.
pub fn TestUpgradeFromRelease(t: &T) {
    let Some(from) = env("AIDE_E2E_UPGRADE_FROM") else {
        t.skip("AIDE_E2E_UPGRADE_FROM names no earlier release's binaries");
    };
    let aided = program(&from, "aided");
    if !exists(&aided) {
        fatal!(t, "AIDE_E2E_UPGRADE_FROM={from:?}: no {aided}");
    }
    for (name, upgrade_relay) in [("relay upgraded", true), ("relay kept", false)] {
        t.run(name, |t| upgrade_from(t, &from, upgrade_relay));
    }
}

fn upgrade_from(t: &T, from: &str, upgrade_relay: bool) {
    let how = Setup { bin: Some(from.into()), env: strings(&["AIDE_FAKE_PROVIDERS=1"]), ..Setup::default() };
    let mut w = OwnerMac::with(t, how);
    let start = |w: &OwnerMac, prompt: &str| {
        let (s, r) = w.start_session(MINUTE, &["--wait", "--prompt", prompt]);
        if r.code != 0 {
            fatal!(t, "start {prompt:?}: {r:?}");
        }
        s.session_id
    };

    // The earlier release: a session with two turns, and an archived one.
    let kept = start(&w, "write one.txt first\nsay one");
    let earlier = |args: &[&str]| w.cli(MINUTE, args).must(t, format_args!("{args:?}, earlier release"), 0, &[]);
    earlier(&["session", "send", &kept, "--wait", "--message", "say two"]);
    let archived = start(&w, "say archived");
    earlier(&["session", "archive", &archived]);

    // This build, on the same folders.
    w.bin = bin_dir(t);
    if upgrade_relay {
        w.restart_relay();
    }
    w.restart_owner(false);
    eventually(t, secs(30), "machine online", || w.machines().is_some_and(|ms| ms.len() == 1 && ms[0].online));

    let works = |args: &[&str], shows: &[&str]| {
        w.cli(MINUTE, args).must(t, format_args!("{args:?} after the upgrade"), 0, shows);
    };
    works(&["session", "list", "-o", "json"], &[&kept]);
    works(&["session", "list", "--archived", "-o", "json"], &[&archived]);
    works(&["session", "get", &kept, "-o", "json"], &[r#""idle""#]);
    works(&["session", "send", &kept, "--wait", "--message", "say three"], &["three"]);
    works(&["session", "unarchive", &archived], &[]);
    works(&["session", "send", &archived, "--wait", "--message", "say back"], &["back"]);
    start(&w, "say fresh");
    for args in [["project", "list"], ["agent", "list"], ["auth", "status"]] {
        works(&args, &[]);
    }
    // Nothing it keeps failed to open: the machine starts even when its
    // database does not, saying so.
    let out = w.owner().output();
    if out.contains("did not start") || out.contains("migration ") {
        fatal!(t, "the owner's aided after the upgrade:\n{out}");
    }
}

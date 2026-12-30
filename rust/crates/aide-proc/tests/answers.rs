//! aide-proc's words for how a program ended (wait statuses, errors and
//! signals) and what it takes from the login shell, as Go had them
//! (tests/golden). The login-shell cases change this process's environment,
//! so all cases are one test. Linux: the numbers are its own.
#![cfg(target_os = "linux")]

use std::process::{Command, Stdio};

use aide_fakes::golden::Golden;
use aide_proc::spawn::{WaitStatus, exit_err};
use aide_proc::{gosys, shellenv};
use serde_json::{Value, json};

fn rust_answer(c: &Value) -> Value {
    let n = c["n"].as_i64().unwrap_or(0) as i32;
    let strs = |k: &str| -> Vec<String> {
        c[k].as_array().map(|a| a.iter().map(|v| v.as_str().unwrap().to_string()).collect()).unwrap_or_default()
    };
    match c["fn"].as_str().unwrap() {
        "exiterr" => {
            let ws = WaitStatus(c["ws"].as_u64().unwrap() as u32);
            let (err, code) = match exit_err(ws) {
                Ok(()) => (String::new(), Value::Null),
                Err(e) => (e.to_string(), e.exit_code().map_or(Value::Null, |c| json!(c))),
            };
            json!({"exited": ws.exited(), "signaled": ws.signaled(), "exitStatus": ws.exit_status(),
                "signal": ws.signal(), "err": err, "code": code})
        }
        "errno" => json!(gosys::errno_text(n)),
        "signal" => json!(gosys::signal_text(n)),
        "without" => {
            let names = strs("names");
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            json!(shellenv::without(&strs("env"), &names))
        }
        f => panic!("{f} is answered where its case is made"),
    }
}

fn set(vars: &[(&str, Option<&str>)]) {
    for (k, v) in vars {
        // SAFETY: this is the binary's only test, and no other thread
        // reads the environment meanwhile.
        unsafe {
            match v {
                Some(v) => std::env::set_var(k, v),
                None => std::env::remove_var(k),
            }
        }
    }
}

#[test]
fn answers_as_go() {
    let base = tempfile::tempdir().unwrap();
    let mut kept = Golden::open(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/answers.jsonl"));
    kept.hide(base.path().to_str().unwrap(), "$DIR");
    let mut push = |c: Value| kept.check(&c, &rust_answer(&c));

    // Wait statuses: exits, signals (with a core and without), stops, a
    // continue, the unknown one, and some that are none of these.
    let mut ws: Vec<u32> = [0, 1, 2, 3, 126, 127, 128, 255].iter().map(|n| n << 8).collect();
    for sig in 1..=34u32 {
        ws.extend([sig, sig | 0x80, (sig << 8) | 0x7f]);
    }
    ws.extend([0xffff, 0xffff_ffff, 0xffff_fffe, 0x80, 0x1234_5600, 0x7e00, 0x10000, 0xff00_0100]);
    for w in ws {
        push(json!({"fn": "exiterr", "ws": w}));
    }
    for n in 0..=140 {
        push(json!({"fn": "errno", "n": n}));
    }
    for n in 0..=40 {
        push(json!({"fn": "signal", "n": n}));
    }
    let env = json!(["PATH=/a", "Path=/b", "HOME=/h", "PATHX=/c", "TMPDIR=/t", "X", "=Y", "PATH=/d"]);
    for names in [json!(["PATH"]), json!(["PATH", "TMPDIR"]), json!([]), json!(["X", ""]), json!(["path"])] {
        push(json!({"fn": "without", "env": env, "names": names}));
    }

    // The login shell: HOME with a .profile, SHELL, and what the daemon's
    // environment has.
    let exports =
        "export AIDE_T_LOGIN=from-profile\nexport AIDE_T_BOTH=from-profile\nexport AIDE_T_LINES='a\nb'\necho noise\n";
    let mut shell_cases: Vec<(String, Option<String>, String)> = Vec::new();
    for (profile, sh) in [
        (exports, "/bin/sh"),
        (exports, "/bin/bash"),
        ("exit 3\n", "/bin/sh"),
        ("echo bad >&2\necho worse >&2\nexit 4\n", "/bin/sh"),
        ("\n  \necho '  spaced  ' >&2\nexit 5\n", "/bin/sh"),
        ("exec true\n", "/bin/sh"),
        ("kill -9 $$\n", "/bin/sh"),
        ("export PATH=/opt/login/bin:/usr/bin:/opt/login/bin\n", "/bin/sh"),
        ("export PATH=\nexport AIDE_T_EMPTY=\n", "/bin/sh"),
        (exports, "/nonexistent/sh"),
        (exports, "nosuchshell-aide"),
        (exports, "sh"),
        (exports, ""),
    ] {
        shell_cases.push((sh.into(), Some(profile.into()), String::new()));
    }
    // No HOME; a PATH with repeats and gaps; a temp folder of the session's.
    shell_cases.push(("/bin/sh".into(), None, String::new()));
    shell_cases.push(("/bin/sh".into(), Some(exports.into()), "/usr/bin::/bin:/usr/bin:".into()));
    let path0 = "/usr/bin:/bin".to_string();
    let path1 = std::env::var("PATH").unwrap_or_default();
    let home0 = std::env::var("HOME").ok();
    let shell0 = std::env::var("SHELL").ok();
    let env0 = std::env::var("ENV").ok();
    for (i, (sh, profile, path)) in shell_cases.iter().enumerate() {
        let home = base.path().join(format!("home{i}"));
        std::fs::create_dir_all(&home).unwrap();
        let its_profile = home.join(".profile");
        let home = home.to_string_lossy().into_owned();
        let path = if path.is_empty() { path0.clone() } else { format!("{path}:{path0}") };
        set(&[
            ("HOME", profile.as_ref().map(|_| home.as_str())),
            ("SHELL", Some(sh.as_str())),
            ("ENV", Some("")),
            ("PATH", Some(path.as_str())),
            ("AIDE_T_BOTH", Some("from-daemon")),
        ]);
        // The folders this computer's own profiles add are no answer.
        let bare = if sh.is_empty() { "/bin/sh" } else { sh };
        let bare = Command::new(bare).args(["-lic", r#"printf %s "$PATH""#]).stdin(Stdio::null()).output();
        let theirs = bare.map(|o| String::from_utf8(o.stdout).unwrap()).unwrap_or_default();
        let theirs: Vec<&str> = theirs.split(':').filter(|d| !path.split(':').any(|p| p == *d)).collect();
        let ours_of = |path: &str| path.split(':').filter(|d| !theirs.contains(d)).collect::<Vec<_>>().join(":");
        if let Some(p) = profile {
            std::fs::write(its_profile, p).unwrap();
        }
        shellenv::forget();
        let tmp = if i % 2 == 0 { "/tmp/session" } else { "" };
        let p = ours_of(&shellenv::path());
        let mut ours: Vec<String> = shellenv::environ();
        ours.retain(|kv| kv.starts_with("AIDE_T_") || kv.starts_with("PATH="));
        for kv in ours.iter_mut().filter(|kv| kv.starts_with("PATH=")) {
            *kv = format!("PATH={}", ours_of(&kv[5..]));
        }
        let temps: Vec<_> = shellenv::env(tmp).into_iter().filter(|kv| kv.starts_with("TMPDIR=")).collect();
        let got = json!({"path": p, "problem": shellenv::last_problem(), "environ": ours, "tmpdir": temps,
            "source": shellenv::source()});
        kept.check(&json!({"shell": sh, "profile": profile, "path": path, "tmp": tmp}), &got);
    }
    set(&[
        ("PATH", Some(path1.as_str())),
        ("HOME", home0.as_deref()),
        ("SHELL", shell0.as_deref()),
        ("ENV", env0.as_deref()),
        ("AIDE_T_BOTH", None),
    ]);
    shellenv::forget();
    kept.done();
}

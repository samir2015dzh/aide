//! aide-proc against Go: each case goes to the Go helper
//! (`testdata/goproc`, built once from the repository's own packages) and
//! to the Rust port, and the answers must be the same. The login-shell
//! cases change this process's environment, so all cases are one test.
#![cfg(unix)]

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};

use aide_proc::spawn::{WaitStatus, exit_err};
use aide_proc::{gosys, rlimit, shellenv};
use serde_json::{Value, json};

fn go_answers(cases: &[Value]) -> Vec<Value> {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let bin = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("aide-proc-goproc");
    let st = Command::new("go")
        .current_dir(&repo)
        .args(["build", "-o"])
        .arg(&bin)
        .arg("./rust/crates/aide-proc/tests/testdata/goproc")
        .status()
        .expect("go build");
    assert!(st.success(), "go build of goproc failed");
    let mut child = Command::new(&bin).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("goproc");
    // Written from a thread of its own: the answers are large, and Go
    // stops reading while its own writes wait.
    let mut stdin = child.stdin.take().unwrap();
    let lines: Vec<String> = cases.iter().map(|c| c.to_string()).collect();
    let writer = std::thread::spawn(move || {
        for l in lines {
            writeln!(stdin, "{l}").unwrap();
        }
    });
    let out = BufReader::new(child.stdout.take().unwrap());
    let answers = out.lines().map(|l| serde_json::from_str(&l.unwrap()).unwrap()).collect();
    writer.join().unwrap();
    assert!(child.wait().unwrap().success());
    answers
}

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

/// This process's environment, as Go's `os.Environ` gives it.
fn environ() -> Vec<String> {
    std::env::vars_os().map(|(k, v)| format!("{}={}", k.to_string_lossy(), v.to_string_lossy())).collect()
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
    let mut cases: Vec<Value> = Vec::new();
    let mut want: Vec<Option<Value>> = Vec::new();
    let mut push = |c: Value, rust: Option<Value>| {
        cases.push(c);
        want.push(rust);
        cases.len() - 1
    };

    // Wait statuses: exits, signals (with a core and without), stops, a
    // continue, the unknown one, and some that are none of these.
    let mut ws: Vec<u32> = [0, 1, 2, 3, 126, 127, 128, 255].iter().map(|n| n << 8).collect();
    for sig in 1..=34u32 {
        ws.extend([sig, sig | 0x80, (sig << 8) | 0x7f]);
    }
    ws.extend([0xffff, 0xffff_ffff, 0xffff_fffe, 0x80, 0x1234_5600, 0x7e00, 0x10000, 0xff00_0100]);
    for w in ws {
        push(json!({"fn": "exiterr", "ws": w}), None);
    }
    for n in 0..=140 {
        push(json!({"fn": "errno", "n": n}), None);
    }
    for n in 0..=40 {
        push(json!({"fn": "signal", "n": n}), None);
    }
    let env = json!(["PATH=/a", "Path=/b", "HOME=/h", "PATHX=/c", "TMPDIR=/t", "X", "=Y", "PATH=/d"]);
    for names in [json!(["PATH"]), json!(["PATH", "TMPDIR"]), json!([]), json!(["X", ""]), json!(["path"])] {
        push(json!({"fn": "without", "env": env, "names": names}), None);
    }

    // Go first: the Rust side raises the limit this process's children
    // inherit.
    let rlimit_at = push(json!({"fn": "rlimit", "env": environ()}), None);

    // The login shell: HOME with a .profile, SHELL, and what the daemon's
    // environment has; each case answered by Rust here and by Go in a
    // process of its own with this environment.
    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("aide-proc-goproc-{}", std::process::id()));
    let exports =
        "export AIDE_T_LOGIN=from-profile\nexport AIDE_T_BOTH=from-profile\nexport AIDE_T_LINES='a\nb'\necho noise\n";
    let shells: Vec<&str> =
        ["/bin/sh", "/bin/bash", "/bin/dash"].into_iter().filter(|s| std::path::Path::new(s).exists()).collect();
    let mut shell_cases: Vec<(String, Option<String>, String)> = Vec::new();
    for sh in &shells {
        shell_cases.push((sh.to_string(), Some(exports.into()), String::new()));
    }
    for (profile, sh) in [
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
    let path0 = std::env::var("PATH").unwrap_or_default();
    let home0 = std::env::var("HOME").ok();
    let shell0 = std::env::var("SHELL").ok();
    let env0 = std::env::var("ENV").ok();
    for (i, (sh, profile, path)) in shell_cases.iter().enumerate() {
        let home = base.join(format!("home{i}"));
        std::fs::create_dir_all(&home).unwrap();
        if let Some(p) = profile {
            std::fs::write(home.join(".profile"), p).unwrap();
        }
        let home = home.to_string_lossy().into_owned();
        let path = if path.is_empty() { path0.clone() } else { format!("{path}:{path0}") };
        set(&[
            ("HOME", profile.as_ref().map(|_| home.as_str())),
            ("SHELL", Some(sh.as_str())),
            ("ENV", Some("")),
            ("PATH", Some(path.as_str())),
            ("AIDE_T_BOTH", Some("from-daemon")),
        ]);
        shellenv::forget();
        let tmp = if i % 2 == 0 { "/tmp/session" } else { "" };
        let p = shellenv::path();
        let rust = json!({"path": p, "problem": shellenv::last_problem(), "environ": shellenv::environ(),
            "env": shellenv::env(tmp), "source": shellenv::source()});
        push(json!({"fn": "shellenv", "env": environ(), "tmp": tmp}), Some(rust));
    }
    set(&[
        ("PATH", Some(path0.as_str())),
        ("HOME", home0.as_deref()),
        ("SHELL", shell0.as_deref()),
        ("ENV", env0.as_deref()),
        ("AIDE_T_BOTH", None),
    ]);
    shellenv::forget();

    let go = go_answers(&cases);
    let _ = std::fs::remove_dir_all(&base);
    assert_eq!(go.len(), cases.len());
    want[rlimit_at] = Some(json!(rlimit::raise_nofile()));
    let mut bad = 0;
    for ((c, g), w) in cases.iter().zip(&go).zip(want) {
        let r = w.unwrap_or_else(|| rust_answer(c));
        if &r != g {
            bad += 1;
            let mut c = c.clone();
            if c["fn"] == "shellenv" {
                c["env"] = json!("…");
            }
            eprintln!("case {c}\n  go:   {g}\n  rust: {r}");
        }
    }
    assert_eq!(bad, 0, "{bad} of {} cases differ from Go", cases.len());
}

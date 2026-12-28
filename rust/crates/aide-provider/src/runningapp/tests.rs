use std::time::{Duration, SystemTime};

use super::*;

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn is_app_itself_as_go() {
    let names = ["DSH Desktop", "DeepSeek Harness"];
    for (args, want) in [
        (s(&[]), false),
        (s(&["/Applications/DSH Desktop.app/Contents/MacOS/DSH Desktop"]), true),
        (s(&["deepseek harness.EXE", "--updated"]), true),
        (s(&["DeepSeek Harness.exe", "--type=renderer", "--lang=zh-CN"]), false),
        (s(&["DeepSeek Harness.exe", "/app/resources/app.asar/dsh/lib/bin.js", "--profile", "acp"]), false), // Aide's own dsh
        (
            s(&[
                "/Applications/DSH Desktop.app/Contents/Frameworks/DSH Desktop Helper.app/Contents/MacOS/DSH Desktop Helper",
            ]),
            false,
        ),
        (s(&["/usr/bin/vim", "DSH Desktop"]), false),
    ] {
        assert_eq!(is_app_itself(&args, &names), want, "is_app_itself({args:?})");
    }
}

/// What the copied test binary runs as the app: it waits to be killed.
#[test]
#[ignore]
fn app_sleep() {
    if std::env::var_os("AIDE_TEST_APP").is_some() {
        std::thread::sleep(Duration::from_secs(60));
    }
}

struct Kill(std::process::Child);

impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// running_app finds an app by its program's name, with when it started;
/// run as Node on a script, or gone, it is not the app.
#[test]
fn running_app_as_go() {
    let dir = tempfile::tempdir().unwrap();
    const NAME: &str = "Aide Test App";
    let app = dir.path().join(if cfg!(windows) { format!("{NAME}.exe") } else { NAME.to_string() });
    std::fs::copy(std::env::current_exe().unwrap(), &app).unwrap();
    let start = |extra: &[&str]| {
        let mut args: Vec<&str> = extra.to_vec();
        args.extend(["runningapp::tests::app_sleep", "--exact", "--ignored", "-q"]);
        Kill(std::process::Command::new(&app).args(args).env("AIDE_TEST_APP", "1").spawn().unwrap())
    };
    let sure = cfg!(windows) || cfg!(target_os = "macos");
    let none = |when: &str| {
        let (at, known) = running_app(&[NAME]);
        assert!(at.is_none() && known == sure, "{when}: started {at:?}, known {known}");
    };
    none("not started");
    let _node = start(&["lib/bin.js"]);
    std::thread::sleep(Duration::from_millis(200)); // past its exec
    none("run as Node on a script");
    if !cfg!(any(target_os = "linux", target_os = "macos", windows)) {
        return; // no process table read here
    }
    let began = SystemTime::now();
    let c = start(&[]);
    std::thread::sleep(Duration::from_millis(200));
    let (at, known) = running_app(&[NAME]);
    let at = at.expect("found");
    let off = at.duration_since(began).or_else(|e| Ok::<_, ()>(e.duration())).unwrap();
    assert!(known && off < Duration::from_secs(2), "started {at:?}, known {known}; it was started at {began:?}");
    drop(c);
    none("ended");
}

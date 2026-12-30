//! erase_test.go and uninstall_test.go.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use super::*;

/// The tests set the process's environment: one at a time.
static ENV: Mutex<()> = Mutex::new(());

fn set(k: &str, v: impl AsRef<std::ffi::OsStr>) {
    // SAFETY: the tests that change the environment hold ENV.
    unsafe { std::env::set_var(k, v) };
}

struct Install {
    _dirs: Vec<tempfile::TempDir>,
    data: PathBuf,
    real: PathBuf,
    cli: PathBuf,
    bin: PathBuf,
}

/// `fakeInstall`: what the install script leaves for a user, with the
/// data directory linked to another disk.
fn fake_install() -> Install {
    let home = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    set("HOME", home.path());
    set("XDG_CONFIG_HOME", home.path().join(".config"));
    set("AIDE_HOME", "");
    let mut real = other.path().join("@aide-1000");
    let data = home.path().join(".local").join("share").join("aide");
    let cli = home.path().join(".config").join("aide");
    let bin = home.path().join(".local").join("bin").join("aided");
    for d in [real.join("logs"), data.parent().unwrap().to_path_buf(), cli.clone(), bin.parent().unwrap().to_path_buf()]
    {
        std::fs::create_dir_all(d).unwrap();
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(&real, &data).unwrap();
    real = aide_base::paths::real(&real).unwrap();
    for f in
        [real.join("logs").join("aided.log"), cli.join("client.key"), bin.clone(), bin.parent().unwrap().join("aide")]
    {
        std::fs::write(f, "x").unwrap();
    }
    Install { _dirs: vec![home, other], data, real, cli, bin }
}

/// `herWasOn`: the machine in data where Her was on and is off now, her
/// data kept in a home of the test's.
fn her_was_on(data: &Path, home_dir: &Path) -> PathBuf {
    let home = home_dir.join("her");
    set("HER_HOME", &home);
    set("HER_CREDENTIAL_STORE", "file");
    std::fs::create_dir_all(home.join("bots").join("b1")).unwrap();
    std::fs::write(home.join(".her-home"), "").unwrap();
    let n = Machine::open(bare(data.join("machine"))).unwrap();
    n.store().set("her", b"0").unwrap(); // as SetHer off leaves it
    n.close();
    home
}

#[test]
fn uninstall_and_erase_ask_about_her_data() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    for name in ["uninstall", "erase"] {
        // (flags, answer to the question about Her's data ("-": not
        // asked), erase_her, yes, deleted)
        for (flags, answer, erase_her, yes, deleted) in [
            ("", "y", false, false, true),
            ("", "", false, false, false),
            ("", "n", false, false, false),
            ("--erase-her", "-", true, false, true),
            ("--yes --erase-her", "-", true, true, true),
            ("--yes", "-", false, true, false),
        ] {
            let what = format!("{name} {flags} answering {answer:?}");
            let i = fake_install();
            let hd = tempfile::tempdir().unwrap();
            let home = her_was_on(&i.data, hd.path());
            let mut out: Vec<u8> = Vec::new();
            let asked = Mutex::new(Vec::<String>::new());
            let f = |p: &str| -> Result<String, String> {
                asked.lock().unwrap().push(p.to_string());
                if p.starts_with("Also delete Her's data") { Ok(answer.to_string()) } else { Ok("y".into()) }
            };
            let ask: Ask = if yes { None } else { Some(&f) };
            let r = if name == "uninstall" {
                uninstall(&mut out, ask, &i.data, &i.bin, erase_her)
            } else {
                erase(&mut out, ask, &i.data, erase_her)
            };
            let text = String::from_utf8_lossy(&out).into_owned();
            r.unwrap_or_else(|e| panic!("{what}: {e}\n{text}"));
            let asked = asked.into_inner().unwrap();
            let her_question = format!("Also delete Her's data in {}? [y/N] ", home.display());
            assert_eq!(asked.contains(&her_question), answer != "-", "{what}: asked {asked:?}");
            if asked.len() == 2 {
                assert_eq!(asked[1], her_question, "{what}: asked about Her's data first");
            }
            assert_eq!(!home.exists(), deleted, "{what}: her home deleted\n{text}");
            let stays = format!(
                "Stays too: Her's assistants, conversations and settings, in {}; delete it yourself to remove them.",
                home.display()
            );
            assert_eq!(text.contains(&stays), !deleted, "{what}: says it stays\n{text}");
            assert!(!exists(&i.real.join("machine").join("aided.db")), "{what}: the machine is still there");
        }
    }
}

/// her and its console go with the programs; Her's data stays, and it
/// says so.
#[test]
fn uninstall_removes_her_and_keeps_her_data() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let i = fake_install();
    let dir = i.bin.parent().unwrap();
    let (her, console) = (dir.join("her"), dir.join("her-console"));
    let her_home = PathBuf::from(std::env::var("HOME").unwrap()).join(".her");
    std::fs::write(&her, "#!/bin/sh\n").unwrap();
    std::fs::create_dir_all(console.join("assets")).unwrap();
    std::fs::write(console.join("index.html"), "x").unwrap();
    std::fs::create_dir_all(&her_home).unwrap();
    std::fs::write(her_home.join("config.toml"), "x").unwrap();
    set("AIDE_HER_BIN", "x"); // never run the her of the test
    let mut out = Vec::new();
    let r = uninstall(&mut out, None, &i.data, &i.bin, false);
    set("AIDE_HER_BIN", "");
    r.unwrap();
    let text = String::from_utf8_lossy(&out);
    for want in [
        format!("{}, {}, {}", i.bin.display(), her.display(), console.display()),
        format!("Her's assistants, conversations and settings, in {}", her_home.display()),
    ] {
        assert!(text.contains(&want), "lacks {want:?}:\n{text}");
    }
    assert!(!exists(&her) && !exists(&console), "her or its console is still there");
    assert!(exists(&her_home.join("config.toml")), "Her's data removed");
}

#[test]
fn uninstall_removes_everything_after_asking() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let i = fake_install();
    let asked = Mutex::new(String::new());
    let f = |p: &str| -> Result<String, String> {
        *asked.lock().unwrap() = p.to_string();
        Ok("y".into())
    };
    let mut out = Vec::new();
    uninstall(&mut out, Some(&f), &i.data, &i.bin, false).unwrap();
    assert!(asked.lock().unwrap().contains("Uninstall? [y/N]"));
    let text = String::from_utf8_lossy(&out);
    for want in [
        format!("its data: {} → {}", i.data.display(), i.real.display()),
        format!("CLI key and settings: {}", i.cli.display()),
        format!("{}, {}", i.bin.parent().unwrap().join("aide").display(), i.bin.display()),
        "✓ Aide is uninstalled".to_string(),
    ] {
        assert!(text.contains(&want), "lacks {want:?}:\n{text}");
    }
    for p in [&i.data, &i.real, &i.cli, &i.bin, &i.bin.parent().unwrap().join("aide")] {
        assert!(!exists(p), "{} is still there", p.display());
    }
}

#[test]
fn uninstall_removes_nothing_unless_yes() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let i = fake_install();
    let f = |_: &str| -> Result<String, String> { Ok(String::new()) };
    let r = uninstall(&mut Vec::new(), Some(&f), &i.data, &i.bin, false);
    assert_eq!(r.unwrap_err(), "not uninstalled");
    for p in [i.real.join("logs").join("aided.log"), i.cli.clone(), i.bin.clone()] {
        assert!(exists(&p), "{} was removed", p.display());
    }
}

#[test]
fn uninstall_refuses() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let never = |_: &str| -> Result<String, String> { panic!("asked") };
    // The data directory holding the home folder.
    let i = fake_install();
    let home = PathBuf::from(std::env::var("HOME").unwrap());
    let e = uninstall(&mut Vec::new(), Some(&never), &home, &i.bin, false).unwrap_err();
    assert!(e.contains("not removing it"), "{e}");
    // Worktrees kept by an earlier erase.
    let i = fake_install();
    std::fs::create_dir_all(i.real.join("kept-worktrees").join("s_1")).unwrap();
    let e = uninstall(&mut Vec::new(), Some(&never), &i.data, &i.bin, false).unwrap_err();
    assert!(e.contains("uncommitted changes"), "{e}");
    assert!(exists(&i.real.join("kept-worktrees").join("s_1")));
    // AIDE_HOME pointing at home.
    let i = fake_install();
    set("AIDE_HOME", std::env::var("HOME").unwrap());
    let e = uninstall(&mut Vec::new(), Some(&never), &i.data, &i.bin, false).unwrap_err();
    set("AIDE_HOME", "");
    assert!(e.contains("not removing it"), "{e}");
}

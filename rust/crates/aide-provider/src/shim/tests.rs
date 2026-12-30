//! shim_windows_test.go's TestStartable, run anywhere: the shims are read
//! as files, and Volta and node are found as the test says.

use super::*;

/// npm's shims give way to the program they start, Volta's to Volta
/// itself; other batch files are refused.
#[test]
fn startable_follows_npm_and_volta_shims() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_string_lossy().into_owned();
    let write = |name: &str, text: &str| {
        let p = aide_base::paths::join(&[&dir, name]);
        std::fs::write(&p, text).unwrap();
        p
    };
    let native = write(
        "claude.cmd",
        "@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n:start\r\nSETLOCAL\r\nCALL :find_dp0\r\n\"%dp0%\\node_modules\\@anthropic-ai\\claude-code\\bin\\claude.exe\"   %*\r\n",
    );
    let script = write(
        "codex.cmd",
        "@ECHO off\r\n:start\r\nSETLOCAL\r\nCALL :find_dp0\r\n\r\nIF EXIST \"%dp0%\\node.exe\" (\r\n  SET \"_prog=%dp0%\\node.exe\"\r\n) ELSE (\r\n  SET \"_prog=node\"\r\n)\r\n\r\nendLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \"%dp0%\\node_modules\\@openai\\codex\\bin\\codex.js\" %*\r\n",
    );
    let node = write("node.exe", "");
    let volta = write("gemini.cmd", "@echo off\r\nvolta run %~n0 %*\r\n");
    let volta_self = write("volta.exe", "");
    let other = write("tool.bat", "@echo %*\r\n");
    let s = |v: &[&str]| v.iter().map(|a| a.to_string()).collect::<Vec<_>>();
    let none = String::new;

    let (bin, args) = follow(&native, &s(&["-p"]), none, none).unwrap();
    let want = aide_base::paths::join(&[&dir, r"node_modules\@anthropic-ai\claude-code\bin\claude.exe"]);
    assert_eq!((bin, args), (want, s(&["-p"])), "native");

    let (bin, args) = follow(&script, &s(&["app-server"]), none, none).unwrap();
    let target = aide_base::paths::join(&[&dir, r"node_modules\@openai\codex\bin\codex.js"]);
    assert_eq!((bin, args), (node.clone(), vec![target, "app-server".into()]), "script");

    let (bin, args) = follow(&volta, &s(&["-p"]), || volta_self.clone(), none).unwrap();
    assert_eq!((bin, args), (volta_self.clone(), s(&["run", "gemini", "-p"])), "volta");
    assert!(follow(&volta, &[], none, none).is_err(), "ran a Volta shim without Volta");
    assert!(follow(&other, &[], none, none).is_err(), "ran a batch file");
    assert_eq!(executable(&aide_base::paths::join(&[&dir, "claude"])), native, "executable");

    // A node script with no node.exe beside it takes node from the PATH.
    std::fs::remove_file(&node).unwrap();
    let (bin, _) = follow(&script, &[], none, || "C:/node/node.exe".into()).unwrap();
    assert_eq!(bin, "C:/node/node.exe");
    assert!(follow(&script, &[], none, none).is_err(), "ran a node script without node");
}

#[test]
fn ext_and_dir_as_filepath_says() {
    assert_eq!(ext("a/b.CMD"), ".CMD");
    assert_eq!(ext("a.d/b"), "");
    assert_eq!(dir("a/b/c.cmd"), if cfg!(windows) { r"a\b" } else { "a/b" });
    assert_eq!(dir("c.cmd"), ".");
    assert_eq!(base("a/gemini.cmd"), "gemini.cmd");
}

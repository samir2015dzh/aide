//! `TestLoginStateIsTheCLIs`: it changes this process's ANTHROPIC_API_KEY,
//! so it is the one test of its binary.
#![cfg(all(unix, feature = "claude"))]

use std::path::Path;

use aide_provider::claude::{Provider, UserDirs};
use aide_provider::{Check, Provider as _};

fn fake(dir: &Path, script: &str) -> String {
    use std::os::unix::fs::PermissionsExt;
    let bin = dir.join("claude");
    std::fs::write(&bin, script).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    bin.to_string_lossy().into_owned()
}

/// Its sign-in is the command line's own, as `claude auth status` says it
/// (工单 #108): signed in, signed out, or, when it gives no clear answer,
/// unconfirmed. The Claude desktop app signed in here stands in for none.
#[tokio::test]
async fn login_state_is_the_clis() {
    let home = tempfile::tempdir().unwrap();
    let app = home.path().join("Library/Application Support/Claude");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::write(
        app.join("config.json"),
        r#"{"oauth:tokenCacheV2":"opaque","lastKnownAccountUuid":"00000000-0000-4000-8000-000000000000","windowSizeWasSignedIn":true}"#,
    )
    .unwrap();
    let bins = tempfile::tempdir().unwrap();
    for (name, auth, signed_in, unconfirmed, key) in [
        ("signed in", r#"echo '{"loggedIn":true}'"#, true, false, false),
        ("signed out", r#"echo '{"loggedIn":false}'"#, false, false, false),
        ("no clear answer", "echo 'unknown command'; exit 1", false, true, false),
        ("not JSON", "echo 'Logged in'", false, true, false),
        ("API key", "exit 1", true, false, true),
    ] {
        // SAFETY: this binary's one test, and nothing else runs meanwhile.
        unsafe { std::env::set_var("ANTHROPIC_API_KEY", if key { "sk-test" } else { "" }) };
        let bin = fake(
            bins.path(),
            &format!("#!/bin/sh\ncase \"$1\" in --version) echo '2.1.330 (Claude Code)';; auth) {auth};; esac\n"),
        );
        let p = Provider {
            binary: bin,
            user_dirs: Some(UserDirs { home: home.path().to_string_lossy().into_owned(), ..Default::default() }),
            ..Default::default()
        };
        let info = p.discover(Check::default()).await;
        assert!(info.available && info.desktop_signed_in && info.desktop_installed, "{name}: {info:?}");
        assert_eq!((info.logged_in, info.login_unconfirmed), (signed_in, unconfirmed), "{name}");
    }
}

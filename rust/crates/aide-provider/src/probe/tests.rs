#[cfg(unix)]
use std::time::{Duration, Instant};

use super::*;
use crate::Error;

#[cfg(unix)]
fn environ() -> Vec<String> {
    std::env::vars().map(|(k, v)| format!("{k}={v}")).collect()
}

#[cfg(unix)]
fn script(dir: &std::path::Path, name: &str, body: &str) -> String {
    use std::os::unix::fs::PermissionsExt;
    let p = dir.join(name);
    std::fs::write(&p, body).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p.to_str().unwrap().to_string()
}

/// Each way an agent's check can fail is told apart, with what to show.
#[cfg(unix)]
#[tokio::test]
async fn probe_tells_why_an_agent_cannot_run() {
    let dir = tempfile::tempdir().unwrap();
    let forks = format!("{}: fork: Resource temporarily unavailable", dir.path().join("forks").display());
    let cases = [
        ("ok", "#!/bin/sh\necho 1.2.3\n", Problem::None, ""),
        ("fails", "#!/bin/sh\necho 'config.toml: bad value' >&2\nexit 1\n", Problem::Failed, "config.toml: bad value"),
        ("silent", "#!/bin/sh\nexit 3\n", Problem::Failed, "exit status 3"),
        (
            "forks",
            "#!/bin/sh\necho \"$0: fork: Resource temporarily unavailable\" >&2\nexit 128\n",
            Problem::NoProcesses,
            forks.as_str(),
        ),
        ("node", "#!/usr/bin/env aide-no-such-runtime\n", Problem::MissingRuntime, "aide-no-such-runtime"),
        ("interpreter", "#!/aide/no/such/node\n", Problem::MissingRuntime, "node"),
    ];
    for (name, body, problem, detail) in cases {
        let bin = script(dir.path(), name, body);
        let (out, p, d) = probe(&environ(), &bin, &["--version".to_string()], None).await;
        assert!(
            p == problem && d == detail,
            "{name}: got {p:?} {d:?} (printed {:?}), want {problem:?} {detail:?}",
            String::from_utf8_lossy(&out)
        );
    }
    let bin = script(dir.path(), "hangs", "#!/bin/sh\nexec sleep 10\n");
    let started = Instant::now();
    let (_, p, _) = probe(&environ(), &bin, &[], Some(Instant::now() + Duration::from_millis(200))).await;
    assert_eq!(p, Problem::TimedOut);
    assert!(started.elapsed() < Duration::from_secs(5), "took {:?}", started.elapsed());
}

/// A script finds its interpreter on the PATH it was found on, as Node CLIs
/// installed by npm need.
#[cfg(unix)]
#[tokio::test]
async fn probe_env_carries_the_path() {
    let dir = tempfile::tempdir().unwrap();
    script(dir.path(), "aide-runtime", "#!/bin/sh\necho ran\n");
    let agent = script(dir.path(), "agent", "#!/usr/bin/env aide-runtime\n");
    let env = probe_env(&format!("{}:/usr/bin:/bin", dir.path().display()));
    let (out, p, d) = probe(&env, &agent, &["--version".to_string()], None).await;
    assert!(p == Problem::None && out == b"ran\n", "got {p:?} {d:?} {out:?}");
}

/// A launcher with no agent behind it (VS Code's copilot shim, the agent
/// uninstalled) is no agent here: not found, as when nothing is, so the app
/// lists it as not installed rather than as one that is here and fails.
/// Anything else that fails is still a failure.
#[test]
fn why_failed_tells_a_launcher_with_no_agent() {
    let exit = Error::new("exit status 1");
    for (name, printed, want) in [
        (
            "copilot shim",
            "GitHub Copilot CLI was not found. Run copilot in a terminal to install it, or see\nhttps://docs.github.com/copilot/how-tos/copilot-cli/set-up-copilot-cli/install-copilot-cli\n",
            Problem::NotFound,
        ),
        ("not installed", "The Foo CLI is not installed. To install it, run: npm i -g foo\n", Problem::NotFound),
        ("a real failure", "config.toml: bad value\n", Problem::Failed),
        ("a file not found while running", "error: config file was not found at ~/.foo/config.toml\n", Problem::Failed),
        ("nothing printed", "", Problem::Failed),
    ] {
        let (p, d) = why_failed("", &exit, printed);
        assert_eq!(p, want, "{name}: {d:?}");
    }
}

#[test]
fn first_line_clips() {
    let long = "é".repeat(300);
    let (_, d) = why_failed("", &Error::new("exit status 1"), &format!("\n  \n{long}\nmore"));
    assert_eq!(d.chars().count(), 201);
    assert!(d.ends_with('…'));
    assert!(!exists("") && !exists("/aide/no/such/file"));
}

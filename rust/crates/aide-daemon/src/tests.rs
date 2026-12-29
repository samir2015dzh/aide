//! cmd/aided's main tests: help_test.go and machinedirs_test.go.

use super::*;

/// Every command a person can run says what it does, and no flag's help
/// turns a backquoted word into its value's name.
#[test]
fn every_command_has_help() {
    let root = root_command();
    let mut missing = Vec::new();
    cobra::walk(&root, "", &mut |path, c| {
        if c.short.trim().is_empty() {
            missing.push(format!("{path:?} has no description"));
        }
        for f in &c.flags {
            if f.usage.contains('`') {
                missing.push(format!("{path} --{}: a backquote in its help becomes its value's name", f.name));
            }
        }
    });
    assert!(missing.is_empty(), "{missing:#?}");
}

/// status asks the machine that runs, as doctor does: aided login's own,
/// or the app's in its owner profile, the current one before the others.
#[test]
fn machine_dirs_current_profile_second() {
    let d = tempfile::tempdir().unwrap();
    let data = d.path();
    let own = data.join("machine");
    assert_eq!(machine_dirs(data), vec![own.clone()]);
    for p in ["01aaa", "01bbb", "01ccc"] {
        std::fs::create_dir_all(data.join("owner").join("profiles").join(p).join("machine")).unwrap();
    }
    let prof = |p: &str| data.join("owner").join("profiles").join(p).join("machine");
    std::fs::write(data.join("owner").join("current"), "01bbb\n").unwrap();
    assert_eq!(machine_dirs(data), vec![own.clone(), prof("01bbb"), prof("01aaa"), prof("01ccc")]);
    // A current that names a path, not a profile: left out; the profiles there follow, in order.
    std::fs::write(data.join("owner").join("current"), "../../etc").unwrap();
    assert_eq!(machine_dirs(data), vec![own, prof("01aaa"), prof("01bbb"), prof("01ccc")]);
}

/// The fake providers replace the coding agents (AIDE_FAKE_PROVIDERS=1),
/// and every agent is there otherwise.
#[test]
fn providers_of_every_agent() {
    let ps = providers(None, logger(false));
    for name in ["claude", "codex", "pi", "omp", "zcode"] {
        assert!(ps.contains_key(name), "{name}");
    }
    for a in aide_provider::acp::AGENTS.iter() {
        assert!(ps.contains_key(&a.name), "{}", a.name);
    }
}

/// `run`'s limits: only the flags given change them.
#[test]
fn run_flags_set_the_limits_given() {
    let ctx = Ctx::with(&[("data-dir", "/d"), ("idle-timeout", "0s"), ("max-sessions", "3")]);
    let cfg = machine_config(&ctx);
    let def = aide_machine::Limits::default_limits();
    assert_eq!(cfg.limits.idle_timeout, Duration::ZERO);
    assert_eq!(cfg.limits.tool_timeout, def.tool_timeout);
    assert_eq!(cfg.limits.max_concurrent, 3);
    assert_eq!(cfg.data_dir, PathBuf::from("/d/machine"));
    assert_eq!(cfg.workspace_mode, "git");
}

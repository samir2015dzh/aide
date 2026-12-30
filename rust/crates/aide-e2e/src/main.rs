//! Aide's end-to-end tests: `aide-e2e [-run re] [-skip re] [-list re]
//! [-timeout 45m] [-parallel n]`, as go test takes them. `aide-e2e
//! -build-releases dir` makes what the tests of updates install.

// The tests are named as they always were: their times and the shards of CI
// go by the name.
#![allow(non_snake_case)]

mod cases;

use aide_e2e::testing::{self, Test};

include!(concat!(env!("OUT_DIR"), "/tests.rs"));

fn main() {
    // What a test leaves running on Windows must not hold the pipe a CI step
    // reads to its end.
    aide_base::stdio::own();
    std::env::set_current_dir(aide_e2e::program::repo_root()).expect("the repository's folder");
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [what, dir] = args.as_slice()
        && what == "-build-releases"
    {
        let dir = std::path::absolute(dir).expect("the releases' folder");
        std::process::exit(aide_e2e::releases::build(&dir).map_err(|e| eprintln!("{e}")).is_err() as i32);
    }
    std::process::exit(testing::main(TESTS, isolate));
}

/// Keeps the programs under test off this computer's own state; the folders
/// it made go when the tests are over.
fn isolate() -> Vec<tempfile::TempDir> {
    let temp = |prefix: &str| tempfile::Builder::new().prefix(prefix).tempdir().expect("a temp folder");
    // Real Codex runs (AIDE_REAL_CLI, AIDE_CHAOS) must not write threads or
    // trusted projects into the user's own Codex state; its sign-in stays.
    let codex = temp("aide-codex-home-");
    let user = std::env::var_os("CODEX_HOME").filter(|h| !h.is_empty()).map(std::path::PathBuf::from);
    let user = user.or_else(|| std::env::home_dir().map(|h| h.join(".codex")));
    if let Some(user) = user {
        let _ = aide_e2e::program::link(&user.join("auth.json"), &codex.path().join("auth.json"));
    }
    std::fs::write(codex.path().join("config.toml"), "").expect("Codex's configuration");
    let dsh = temp("aide-dsh-home-");
    let mut env = vec![
        ("CODEX_HOME", codex.path().as_os_str().to_owned()),
        // These tests' agents stand for agents on other computers, though
        // they run on this one beside the machines: they reach them through
        // the relay. TestLocalAgent turns the local way on for its own.
        ("AIDE_LOCAL", "off".into()),
        // Every agent here was let in a moment before: none is new, but in
        // TestHeldForTheOwner, which holds a new one's messages as the owner
        // ruled (docs/agent-messages.md §15.5).
        ("AIDE_TEST_NEW_AGENT_DAYS", "0".into()),
        // The CLI's words are read in English here, whatever this computer's
        // language (work order #38); TestCLIInChinese asks for Chinese.
        ("AIDE_LANG", "en".into()),
        // The machines started here keep to the built-in model catalog
        // snapshot rather than download models.dev and LiteLLM (#114).
        ("AIDE_NO_MODEL_CATALOG_SYNC", "1".into()),
    ];
    // Nor may a machine here run its DSH sessions in the user's own DSH
    // Desktop (工单 #303): a test names its DSH home.
    if std::env::var_os("AIDE_REAL_DSH").is_none_or(|v| v.is_empty()) {
        env.push(("DSH_HOME", dsh.path().as_os_str().to_owned()));
    }
    for (name, value) in env {
        // SAFETY: no other thread runs yet.
        unsafe { std::env::set_var(name, value) };
    }
    vec![codex, dsh]
}

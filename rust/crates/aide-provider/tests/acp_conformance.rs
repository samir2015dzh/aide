//! The conformance suite (M1.2's `aide_provider::conformance`) run against
//! the acp provider, Go's fakeacp the agent, built into a temporary folder.
//!
//! An ACP check cannot confirm a sign-in (工单 #112), and the suite runs a
//! provider whose check says it is signed in: the subject below says so
//! for fakeacp, which needs none; everything else is the acp provider's.
//! attached_files is not run: its scripted answer is the in-process
//! fake's ("images: shot.png"); fakeacp names the media types it was
//! sent, which the acp module's own image and file tests check.

#![cfg(all(feature = "acp", unix))]

use std::path::Path;
use std::sync::{Arc, OnceLock};

use aide_provider::conformance::{self, Subject, Verdict};
use aide_provider::{Check, Error, Info, StartSpec, Started, acp};
use async_trait::async_trait;

fn fake_bin() -> String {
    static BIN: OnceLock<String> = OnceLock::new();
    BIN.get_or_init(|| {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        // One copy in the temporary folder, each test process building
        // its own and moving it into place.
        let dir = std::env::temp_dir().join("aide-fakeacp");
        std::fs::create_dir_all(&dir).expect("a folder for fakeacp");
        let built = dir.join(format!("fakeacp-{}", std::process::id()));
        let out = std::process::Command::new("go")
            .args(["build", "-o"])
            .arg(&built)
            .arg("./internal/provider/acp/fakeacp")
            .current_dir(&root)
            .output()
            .expect("run go build");
        assert!(out.status.success(), "build fakeacp: {}", String::from_utf8_lossy(&out.stderr));
        let bin = dir.join("fakeacp");
        std::fs::rename(&built, &bin).expect("move fakeacp into place");
        bin.to_string_lossy().into_owned()
    })
    .clone()
}

/// The acp provider of fakeacp, its state in a folder of its own.
struct FakeAcp {
    p: acp::Provider,
    _state: tempfile::TempDir,
}

#[async_trait]
impl aide_provider::Provider for FakeAcp {
    fn name(&self) -> String {
        aide_provider::Provider::name(&self.p)
    }

    async fn discover(&self, check: Check) -> Info {
        let mut info = self.p.discover(check).await;
        // fakeacp needs no sign-in; ACP's check never confirms one.
        info.logged_in = info.available && info.login_unconfirmed;
        info
    }

    async fn start(&self, spec: StartSpec) -> Result<Started, Error> {
        self.p.start(spec).await
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

fn subject() -> Subject {
    let state = tempfile::tempdir().expect("a state folder");
    let mut p = acp::Provider::new(
        acp::Agent { name: "fake".into(), command: "fakeacp".into(), args: vec!["acp".into()], ..Default::default() },
        "",
    );
    p.binary = fake_bin();
    p.agent.env = vec![format!("FAKE_ACP_STATE={}", state.path().display())];
    let mut s = Subject::new(Arc::new(FakeAcp { p, _state: state }), true);
    // ACP agents refuse mid-turn input; fakeacp's say streams a reply in
    // two pieces; questions are its elicitation test's (as Go's suite has
    // them).
    s.steers = false;
    s.asks = false;
    s
}

#[tokio::test]
async fn two_turns() {
    conformance::two_turns(&subject()).await.expect_ran();
}

#[tokio::test]
async fn drafts_add_up_to_messages() {
    conformance::drafts_add_up_to_messages(&subject()).await.expect_ran();
}

#[tokio::test]
async fn real_failure_kinds_skip_a_scripted_agent() {
    assert!(matches!(conformance::real_failure_kinds(&subject()).await, Verdict::Skipped(_)));
}

#[tokio::test]
async fn steer_mid_turn_is_refused() {
    conformance::steer_mid_turn(&subject()).await.expect_ran();
}

#[tokio::test]
async fn questions_are_the_elicitation_tests() {
    assert!(matches!(conformance::questions(&subject(), false).await, Verdict::Skipped(_)));
}

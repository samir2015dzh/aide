//! The conformance suite (Go's providertest) against omp, pi and zcode,
//! with testdata/scriptpi, a Go stand-in for all three that runs the
//! suite's scripts over each one's protocol. Go's suite does not run these
//! agents; of its checks, what they can take runs here: drafts, and
//! steering refused (none of them steers). two_turns asks that Aide's gate
//! saw the tool calls, which none of them asks it, and attached_files that
//! the images reach the agent, which none of them is sent; a turn, a second
//! one and a resume are checked below without the gate. Questions are not
//! theirs, and real_failure_kinds is a real agent's.
#![cfg(all(unix, feature = "omp", feature = "pi", feature = "zcode"))]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use aide_proto::aide::session::v1::FailureKind;
use aide_provider::conformance::{self, Subject, TempDir, Verdict, environ, git_repo};
use aide_provider::{EventKind, Failure, Input, Provider, StartSpec, failure_of, omp, pi, zcode};

fn scriptpi() -> &'static Path {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let out = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("scriptpi");
        let st = Command::new("go")
            .current_dir(&repo)
            .args(["build", "-o"])
            .arg(&out)
            .arg("./rust/crates/aide-provider/tests/testdata/scriptpi")
            .status()
            .expect("go is needed for the omp, pi and zcode conformance tests");
        assert!(st.success(), "go build scriptpi failed");
        out
    })
}

fn bin() -> String {
    scriptpi().to_string_lossy().into_owned()
}

/// A home folder where ZCode is signed in.
fn zcode_home() -> &'static TempDir {
    static HOME: OnceLock<TempDir> = OnceLock::new();
    HOME.get_or_init(|| {
        let h = TempDir::new();
        std::fs::create_dir_all(h.path().join(".zcode/v2")).unwrap();
        std::fs::write(h.path().join(".zcode/v2/credentials.json"), "{}").unwrap();
        h
    })
}

fn providers() -> Vec<Arc<dyn Provider>> {
    vec![
        Arc::new(omp::Provider::with_binary(bin())),
        Arc::new(pi::Provider::with_binary(bin())),
        Arc::new(zcode::Provider { binary: bin(), home: zcode_home().str(), ..Default::default() }),
    ]
}

fn subject(p: Arc<dyn Provider>) -> Subject {
    let mut s = Subject::new(p, true);
    s.steers = false;
    s.asks = false;
    s
}

#[tokio::test]
async fn drafts_add_up_to_messages() {
    for p in providers() {
        conformance::drafts_add_up_to_messages(&subject(p)).await.expect_ran();
    }
}

#[tokio::test]
async fn steering_refused_mid_turn() {
    for p in providers() {
        conformance::steer_mid_turn(&subject(p)).await.expect_ran();
    }
}

#[tokio::test]
async fn questions_and_real_failure_kinds_skip() {
    for p in providers() {
        let s = subject(p);
        assert!(matches!(conformance::questions(&s, false).await, Verdict::Skipped(_)));
        assert!(matches!(conformance::real_failure_kinds(&s).await, Verdict::Skipped(_)));
    }
}

/// TestTwoTurns without the gate: a session writes a file, a second turn
/// follows, and a new process resumes the agent's session.
#[tokio::test]
async fn two_turns_and_resume() {
    for p in providers() {
        let (_repo, dir) = git_repo();
        let tmp = TempDir::new();
        let spec = |prompt: &str| StartSpec {
            work_dir: dir.clone(),
            temp_dir: tmp.str(),
            env: environ(),
            prompt: prompt.into(),
            ..Default::default()
        };
        let st = p
            .start(StartSpec {
                new_ref: "6f1a3c1e-6c2a-4c55-9a51-1b2f3c4d5e6f".into(),
                ..spec("write hello.txt aide\nsay done")
            })
            .await
            .unwrap_or_else(|e| panic!("{}: start: {e}", p.name()));
        let mut r = conformance::Running { session: st.session, events: st.events };
        let tr = r.collect(Duration::from_secs(60)).await;
        assert!(!tr.result.is_error && tr.result.text == "done", "{}: turn: {:?}", p.name(), tr.result);
        assert!(tr.events.iter().any(|e| e.kind == EventKind::ToolCall), "{}: no tool call", p.name());
        let b = std::fs::read_to_string(Path::new(&dir).join("hello.txt")).unwrap_or_default();
        assert_eq!(b, "aide\n", "{}", p.name());
        assert!(!tr.r#ref.is_empty(), "{}: no ref", p.name());
        r.session.send(Input { text: "say second".into(), ..Default::default() }).await.unwrap();
        let tr2 = r.collect(Duration::from_secs(60)).await;
        assert!(!tr2.result.is_error && tr2.result.text == "second", "{}: turn 2: {:?}", p.name(), tr2.result);
        r.session.close().await.unwrap();
        r.session.done().wait().await;

        let st = p
            .start(StartSpec { resume_ref: tr.r#ref.clone(), ..spec("say third") })
            .await
            .unwrap_or_else(|e| panic!("{}: resume: {e}", p.name()));
        let mut r = conformance::Running { session: st.session, events: st.events };
        let tr3 = r.collect(Duration::from_secs(60)).await;
        assert!(!tr3.result.is_error && tr3.result.text == "third", "{}: turn 3: {:?}", p.name(), tr3.result);
        assert_eq!(tr3.r#ref, tr.r#ref, "{}: resumed another session", p.name());
        r.session.close().await.unwrap();
        r.session.done().wait().await;
    }
}

/// A failed turn reports its failure, classified; an interrupt ends the
/// running turn.
#[tokio::test]
async fn failed_and_interrupted_turns() {
    for p in providers() {
        let (_repo, dir) = git_repo();
        let st = p
            .start(StartSpec {
                work_dir: dir.clone(),
                env: environ(),
                prompt: "fail rate limit exceeded".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        let mut r = conformance::Running { session: st.session, events: st.events };
        let tr = r.collect(Duration::from_secs(60)).await;
        assert!(tr.result.is_error && tr.result.text == "rate limit exceeded", "{}: {:?}", p.name(), tr.result);
        assert_eq!(Failure::kind_of(tr.result.failure.as_ref()), FailureKind::FAILURE_KIND_RATE_LIMIT, "{}", p.name());

        r.session.send(Input { text: "tool-sleep 1s\nsay never".into(), ..Default::default() }).await.unwrap();
        r.until(EventKind::ToolCall).await;
        r.session.interrupt().await.unwrap();
        let tr = r.collect(Duration::from_secs(60)).await;
        assert!(!tr.result.is_error && tr.result.text.is_empty(), "{}: interrupted: {:?}", p.name(), tr.result);
        r.session.close().await.unwrap();
        r.session.done().wait().await;
    }
}

/// ZCode's resume of a thread it does not have is RESUME_REJECTED.
#[tokio::test]
async fn zcode_resume_rejected() {
    let p = zcode::Provider { binary: bin(), home: zcode_home().str(), ..Default::default() };
    let (_repo, dir) = git_repo();
    let e = match p
        .start(StartSpec { work_dir: dir, env: environ(), resume_ref: "gone".into(), ..Default::default() })
        .await
    {
        Ok(_) => panic!("resumed a thread that does not exist"),
        Err(e) => e,
    };
    assert_eq!(failure_of(&e, FailureKind::FAILURE_KIND_UNKNOWN).kind, FailureKind::FAILURE_KIND_RESUME_REJECTED);
    assert_eq!(e.to_string(), "thread not found: gone");
}

/// The model and the session file reach pi's and omp's command line; pi
/// lists the models --list-models does.
#[tokio::test]
async fn model_and_session_on_the_command_line() {
    for (p, mode) in [
        (Arc::new(omp::Provider::with_binary(bin())) as Arc<dyn Provider>, "rpc-ui"),
        (Arc::new(pi::Provider::with_binary(bin())), "rpc"),
    ] {
        let tmp = TempDir::new();
        let st = p
            .start(StartSpec {
                work_dir: tmp.str(),
                temp_dir: tmp.str(),
                new_ref: "n1".into(),
                model: "script/two".into(),
                env: environ(),
                prompt: "args".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        let mut r = conformance::Running { session: st.session, events: st.events };
        let tr = r.collect(Duration::from_secs(60)).await;
        let file = tmp.path().join("n1.jsonl").to_string_lossy().into_owned();
        assert_eq!(tr.result.text, format!("--mode {mode} --session {file} --model script/two"));
        assert_eq!(tr.r#ref, file);
        assert!(tr.events.iter().any(|e| e.kind == EventKind::Ref && e.model == "script/two"));
        r.session.close().await.unwrap();
    }
    let info = pi::Provider::with_binary(bin()).discover(Default::default()).await;
    let ids: Vec<&str> = info.models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["script/one", "script/two"]);
    assert_eq!(info.version, "scriptpi 1.0.0");
}

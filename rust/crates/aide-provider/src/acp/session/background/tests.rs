//! background_test.go: Antigravity's background tasks against Go's
//! fakeacp, and the files Aide reads of them.

use std::sync::Arc;
use std::time::{Duration, Instant};

use super::*;
use crate::acp::agents::antigravity_agent;
use crate::acp::tests::{Fixture, Run, fake_bin, fixture, of, real, start_with, tmp};
use crate::{Event, EventKind, Session, StartSpec};

type Match = Box<dyn Fn(&[Event], &Event) -> bool>;

/// `events`: a session's events as a test waits on them.
struct Events<'a> {
    run: &'a mut Run,
    all: Vec<Event>,
}

impl Events<'_> {
    /// `until`: the first event, read or to come, that matches.
    async fn until(&mut self, what: &str, m: Match) -> Event {
        if let Some(e) = self.all.iter().find(|e| m(&self.all, e)) {
            return e.clone();
        }
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            match tokio::time::timeout_at(deadline.into(), self.run.ev.recv()).await {
                Ok(Some(e)) => {
                    self.all.push(e.clone());
                    if m(&self.all, &e) {
                        return e;
                    }
                }
                Ok(None) => panic!("events closed waiting for {what}: {:?}", self.run.s.err()),
                Err(_) => panic!("timed out waiting for {what}; events: {:?}", self.all),
            }
        }
    }

    /// `quiet`: reads events for d, failing on one that matches.
    async fn quiet(&mut self, what: &str, d: Duration, bad: Match) {
        let deadline = Instant::now() + d;
        while let Ok(Some(e)) = tokio::time::timeout_at(deadline.into(), self.run.ev.recv()).await {
            self.all.push(e.clone());
            assert!(!bad(&self.all, &e), "{what}: {e:?}");
        }
    }
}

/// `call`: the id of the call that launched task ("" before it is seen).
fn call(all: &[Event], task: &str) -> String {
    let marker = format!("(Antigravity task conv/{task}).");
    all.iter()
        .find(|e| e.kind == EventKind::ToolResult && e.summary.contains(&marker))
        .map(|e| e.call_id.clone())
        .unwrap_or_default()
}

/// `result`: a Background result of the call that launched task whose
/// text has all of has.
fn result(task: &'static str, has: &'static [&'static str]) -> Match {
    Box::new(move |all, e| {
        e.kind == EventKind::ToolResult
            && e.background
            && e.call_id == call(all, task)
            && has.iter().all(|h| e.summary.contains(h))
    })
}

fn said(text: &'static str) -> Match {
    Box::new(move |_, e| e.kind == EventKind::AgentMessage && e.text == text)
}

fn turn() -> Match {
    Box::new(|_, e| e.kind == EventKind::TurnCompleted)
}

/// `fastBackground`.
fn fast() -> Timing {
    Timing {
        bg_poll: Duration::from_millis(30),
        wake_quiet: Duration::from_millis(100),
        bg_linger: Duration::from_millis(300),
    }
}

/// `startAntigravity`: the fake as Antigravity, in danger-full-access
/// (its commands go to the test's gate).
async fn start_antigravity(f: &mut Fixture, prompt: &str, t: &tempfile::TempDir) -> Run {
    f.p.agent = antigravity_agent("darwin");
    f.p.binary = fake_bin();
    f.p.timing = fast();
    let spec = StartSpec {
        work_dir: f.dir.clone(),
        temp_dir: real(t),
        prompt: prompt.into(),
        env: f.env.clone(),
        gate: Some(f.rec.gate()),
        mode: crate::PRESET_FULL_ACCESS.into(),
        ..Default::default()
    };
    start_with(&f.p, spec).await.expect("start")
}

fn background(r: &Run) -> bool {
    r.s.as_backgrounder().expect("a backgrounder").background()
}

/// `TestAntigravityBackgroundTasks` (工单 #158): Antigravity's
/// auto-backgrounded commands show as running, their logs as they grow, and
/// their ends as Antigravity records them, through wakes that only say a
/// task still runs, kill one or launch the next; never inferred from a
/// wake.
#[tokio::test(flavor = "multi_thread")]
async fn antigravity_background_tasks() {
    let mut f = fixture(&[]);
    let state = f.state.clone();
    let gate = |name: &str| std::fs::write(format!("{state}/{name}"), "").unwrap();
    let t = tmp();
    let prompt = [
        "shell echo instant",
        "bg t10 go test -race ./...",
        "bg daemon pnpm dev",
        "say Tests running in the background.",
        "wake w1 still t10 ;; say Still waiting on the race suite.",
        "wake w2 done t10 1 --- FAIL: TestRace ;; kill daemon ;; bg t11 go test -race ./x/... ;; say Fixed and re-running.",
        "wake w3 done t11 0 --- PASS: TestRaceFixed ;; say All passed.",
    ]
    .join("\n");
    let mut run = start_antigravity(&mut f, &prompt, &t).await;
    let mut r = Events { run: &mut run, all: Vec::new() };
    r.until("the first turn", turn()).await;
    let (mut sync, mut launched) = (0, 0);
    for e in of(&r.all, EventKind::ToolResult) {
        if !e.background && e.summary.contains("instant") {
            sync += 1;
        } else if e.background {
            launched += 1;
            assert!(
                e.summary.starts_with("[Aide] Running in the background (Antigravity task conv/")
                    && !e.summary.contains("YOU MUST")
                    && !e.is_error,
                "launch: {e:?}"
            );
        }
    }
    assert!(
        sync == 1 && launched == 2 && background(r.run),
        "a command that ended is no background task; two were launched: {:?}",
        r.all
    );

    // Its log, as it grows.
    let log10 = format!("{state}/brain/.system_generated/tasks/t10.log");
    std::fs::write(&log10, "started t10\n正在执行并发压测 50/100...\n").unwrap();
    r.until("the log as it grows", result("t10", &["Running in the background", "50/100"])).await;

    // A wake that says it still runs ends nothing.
    gate("w1");
    r.until("the wake's reply", said("Still waiting on the race suite.")).await;
    r.quiet("still running is no end", Duration::from_millis(300), result("t10", &["finished"])).await;

    // A wake that ends t10 (exit code 1), kills the daemon and launches t11:
    // t11 runs on.
    gate("w2");
    let failed = r.until("t10's end", result("t10", &["finished with exit code 1", "--- FAIL: TestRace"])).await;
    assert!(failed.is_error, "exit code 1 is an error: {failed:?}");
    r.until("the daemon stopped", result("daemon", &["The agent stopped this background task"])).await;
    r.until("t11 launched", result("t11", &["Running in the background"])).await;
    r.until("the wake's reply", said("Fixed and re-running.")).await;
    r.quiet("t11 launched by the wake still runs", Duration::from_millis(300), result("t11", &["finished"])).await;

    gate("w3");
    let passed = r.until("t11's end", result("t11", &["finished with exit code 0", "--- PASS: TestRaceFixed"])).await;
    assert!(!passed.is_error, "exit code 0: {passed:?}");
    r.until("the wake's reply", said("All passed.")).await;
    assert!(background(r.run), "the agent was at work by itself a moment ago");
    let deadline = Instant::now() + Duration::from_secs(5);
    while background(r.run) {
        assert!(Instant::now() < deadline, "nothing runs in the background now");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        failed.call_id != passed.call_id && call(&r.all, "t10") != call(&r.all, "daemon"),
        "each task is its own call: {:?}",
        r.all
    );

    // The next turn: wakes are not turns.
    r.all.clear();
    r.run.send("history").await;
    let done = r.until("the next turn", turn()).await;
    assert!(!done.is_error && done.text == "history: 2 turns", "{done:?}");
    run.close().await;
}

/// `TestAntigravityBackgroundTaskOutlivedByProcess`: a task still running
/// when the agent's process goes is said to be no longer followed, not left
/// shown running.
#[tokio::test(flavor = "multi_thread")]
async fn antigravity_background_task_outlived_by_process() {
    let mut f = fixture(&[]);
    let t = tmp();
    let mut run = start_antigravity(&mut f, "bg dev pnpm dev", &t).await;
    let s: Arc<dyn Session> = run.s.clone();
    let mut r = Events { run: &mut run, all: Vec::new() };
    r.until("the turn", turn()).await;
    tokio::spawn(async move { s.close().await });
    let e = r.until("the task's end", result("dev", &["no longer followed"])).await;
    assert!(e.is_error, "{e:?}");
}

/// `TestBackgroundTextFromAnotherAgent`: other agents' output that reads
/// like Antigravity's is only output.
#[tokio::test(flavor = "multi_thread")]
async fn background_text_from_another_agent() {
    let f = fixture(&[]);
    let mut s = f.start("bg t1 make", "", "").await.unwrap();
    let (evs, _) = s.collect().await;
    let rs = of(&evs, EventKind::ToolResult);
    assert!(
        rs.len() == 1 && !rs[0].background && rs[0].summary.starts_with("Tool is running as a background task"),
        "{rs:?}"
    );
    s.close().await;
}

/// `TestBackgroundFilesStayAntigravitys`: Aide reads only Antigravity's own
/// task files: a log path the agent names elsewhere, or a symlink out of its
/// folders, is not read.
#[test]
fn background_files_stay_antigravitys() {
    let d = tmp();
    let dir = real(&d);
    let tasks = format!("{dir}/.system_generated/tasks");
    std::fs::create_dir_all(&tasks).unwrap();
    let log = format!("{tasks}/a.log");
    std::fs::write(&log, "ok\n").unwrap();
    assert_eq!(system_file(&crate::acp::file_uri(&log), "tasks", ".log"), log, "its log");
    for p in [format!("{dir}/a.log"), format!("{dir}/.system_generated/a.log"), format!("{tasks}/a.txt")] {
        assert_eq!(system_file(&crate::acp::file_uri(&p), "tasks", ".log"), "", "{p}");
    }
    assert_eq!(system_file("https://example.com/.system_generated/tasks/a.log", "tasks", ".log"), "");
    assert_eq!(read_tail(&log, 2).unwrap(), "k\n");
    let secret = format!("{dir}/secret.txt");
    std::fs::write(&secret, "secret").unwrap();
    let link = format!("{tasks}/link.log");
    std::os::unix::fs::symlink(&secret, &link).unwrap();
    assert!(read_tail(&link, 100).is_err(), "read through a symlink out of the task folder");
}

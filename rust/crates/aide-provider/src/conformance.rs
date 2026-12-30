//! `providertest`: the conformance suite every provider runs (feature
//! `testkit`). Go's suite loops over the fake and, with AIDE_REAL_CLI=1,
//! the real agents; here each check takes a [`Subject`], the provider and
//! what the suite must know of it, so each provider's crate runs the suite
//! from its own tests:
//!
//! ```ignore
//! #[tokio::test]
//! async fn two_turns() {
//!     conformance::two_turns(&Subject::fake()).await.expect_ran();
//! }
//! ```
//!
//! A check panics when the provider fails it, and gives
//! [`Verdict::Skipped`] when the provider is not available or signed in
//! here. A scripted subject (the fake) is given its script language; any
//! other is given the natural-language prompts that cost tokens, so run
//! those only on purpose (AIDE_REAL_CLI=1, as Go's).
//!
//! TestClaudeInboxShut is Claude Code's own and comes with it (M2.1).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aide_proto::aide::session::v1::FailureKind;

use crate::{
    Answer, Check, Decision, Event, EventKind, Events, Failure, Gate, Image, Input, Provider, Reply, Session,
    StartSpec, ToolAction, failure_of,
};

/// A provider under test, and what the suite must know of it.
#[derive(Clone)]
pub struct Subject {
    pub provider: Arc<dyn Provider>,
    /// The model to start it with ("" its own).
    pub model: String,
    /// Prompts are the fake's scripts, not natural language.
    pub scripted: bool,
    /// It takes messages steered into a running turn (ACP agents refuse).
    pub steers: bool,
    /// The fewest draft pieces a reply comes in (an ACP agent may send it
    /// in one).
    pub least_drafts: usize,
    /// The questions check applies (ACP agents' is the fake ACP agent's
    /// elicitation test).
    pub asks: bool,
}

impl Subject {
    /// The fake provider.
    #[cfg(feature = "fake")]
    pub fn fake() -> Subject {
        Subject::new(Arc::new(crate::fake::Provider), true)
    }

    /// A provider with the defaults of a CLI agent (Claude Code, Codex).
    pub fn new(provider: Arc<dyn Provider>, scripted: bool) -> Subject {
        Subject { provider, model: String::new(), scripted, steers: true, least_drafts: 2, asks: true }
    }

    fn prompt(&self, script: &str, natural: &str) -> String {
        if self.scripted { script } else { natural }.to_string()
    }

    fn name(&self) -> String {
        self.provider.name()
    }
}

/// How a check ended, when the provider did not fail it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[must_use]
pub enum Verdict {
    Passed,
    /// Not run: why.
    Skipped(String),
}

impl Verdict {
    /// Panics unless the check ran.
    pub fn expect_ran(self) {
        if let Verdict::Skipped(why) = self {
            panic!("skipped: {why}");
        }
    }
}

/// This process's environment, as Go's os.Environ.
pub fn environ() -> Vec<String> {
    std::env::vars().map(|(k, v)| format!("{k}={v}")).collect()
}

/// Writes a program a test runs, a shell script mostly, over what is there.
/// Another process writes it: while this one had it open, a child another
/// test starts meanwhile would hold it open too, and running it would fail
/// ("text file busy").
#[cfg(unix)]
pub fn write_program(path: impl AsRef<Path>, body: &str) {
    use std::io::Write as _;
    let mut sh = std::process::Command::new("/bin/sh")
        .args(["-c", r#"cat > "$0" && chmod 755 "$0""#])
        .arg(path.as_ref())
        .stdin(std::process::Stdio::piped())
        .spawn()
        .expect("run sh");
    sh.stdin.take().unwrap().write_all(body.as_bytes()).expect("write the program");
    assert!(sh.wait().expect("wait for sh").success(), "write {}", path.as_ref().display());
}

/// A temporary folder, removed when dropped.
pub struct TempDir(tempfile::TempDir);

impl TempDir {
    pub fn new() -> TempDir {
        TempDir(tempfile::tempdir().expect("a temporary folder"))
    }

    pub fn path(&self) -> &Path {
        self.0.path()
    }

    pub fn str(&self) -> String {
        self.path().to_string_lossy().into_owned()
    }
}

impl Default for TempDir {
    fn default() -> Self {
        TempDir::new()
    }
}

/// `gitRepo`: a git repository with one empty commit, its links resolved.
pub fn git_repo() -> (TempDir, String) {
    let t = TempDir::new();
    let dir = aide_base::paths::real(t.path()).expect("canonical").to_string_lossy().into_owned();
    for args in [&["init", "-q"][..], &["commit", "-q", "--allow-empty", "-m", "init"][..]] {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(&dir)
            .envs([
                ("GIT_AUTHOR_NAME", "t"),
                ("GIT_AUTHOR_EMAIL", "t@t"),
                ("GIT_COMMITTER_NAME", "t"),
                ("GIT_COMMITTER_EMAIL", "t@t"),
            ])
            .output()
            .expect("git");
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }
    (t, dir)
}

/// `newRef`: a random version 4 UUID.
pub fn new_ref() -> String {
    let b: [u8; 16] = std::array::from_fn(|_| rand_byte());
    let mut b = b;
    b[6] = b[6] & 0x0f | 0x40;
    b[8] = b[8] & 0x3f | 0x80;
    let h = |r: std::ops::Range<usize>| b[r].iter().map(|x| format!("{x:02x}")).collect::<String>();
    format!("{}-{}-{}-{}-{}", h(0..4), h(4..6), h(6..8), h(8..10), h(10..16))
}

fn rand_byte() -> u8 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos());
    h.finish() as u8
}

/// A gate that allows all and records what it saw.
fn recording_gate() -> (Gate, Arc<Mutex<Vec<ToolAction>>>) {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let c = calls.clone();
    (
        Gate::new(move |a| {
            c.lock().unwrap().push(a.clone());
            Decision::allow()
        }),
        calls,
    )
}

/// One turn's events, its TurnCompleted, and the ref seen.
#[derive(Debug, Default)]
pub struct Turn {
    pub events: Vec<Event>,
    pub result: Event,
    pub r#ref: String,
}

/// A started session and its events.
pub struct Running {
    pub session: Arc<dyn Session>,
    pub events: Events,
}

impl Running {
    /// `collect`: events up to the turn's TurnCompleted, within timeout.
    pub async fn collect(&mut self, timeout: Duration) -> Turn {
        let mut tr = Turn::default();
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            match tokio::time::timeout_at(deadline, self.events.recv()).await {
                Err(_) => panic!("timed out waiting for turn"),
                Ok(None) => panic!("events closed before turn completed: {:?}", self.session.err()),
                Ok(Some(e)) => {
                    if e.kind == EventKind::Ref {
                        tr.r#ref = e.r#ref.clone();
                    }
                    let done = e.kind == EventKind::TurnCompleted;
                    if done {
                        tr.result = e.clone();
                    }
                    tr.events.push(e);
                    if done {
                        return tr;
                    }
                }
            }
        }
    }

    /// `until`: events up to one of kind (a TurnCompleted before it fails
    /// the check); the ref seen, when one was.
    pub async fn until(&mut self, kind: EventKind) -> Option<String> {
        let mut r = None;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(180);
        loop {
            match tokio::time::timeout_at(deadline, self.events.recv()).await {
                Err(_) => panic!("timed out waiting for event {kind:?}"),
                Ok(None) => panic!("events closed: {:?}", self.session.err()),
                Ok(Some(e)) => {
                    if e.kind == EventKind::Ref {
                        r = Some(e.r#ref.clone());
                    }
                    if e.kind == EventKind::TurnCompleted && kind != EventKind::TurnCompleted {
                        panic!("turn completed early: {e:?}");
                    }
                    if e.kind == kind {
                        return r;
                    }
                }
            }
        }
    }

    async fn close(&self) {
        let _ = self.session.close().await;
        self.session.done().wait().await;
    }
}

async fn start(s: &Subject, spec: StartSpec) -> Running {
    let st = s.provider.start(spec).await.unwrap_or_else(|e| panic!("start: {e}"));
    Running { session: st.session, events: st.events }
}

async fn available(s: &Subject) -> Option<Verdict> {
    let info = s.provider.discover(Check::default()).await;
    if !info.available || !info.logged_in {
        return Some(Verdict::Skipped(format!("{} not available: {info:?}", s.name())));
    }
    None
}

const MINUTE: Duration = Duration::from_secs(60);

/// `TestTwoTurns`: a session writes a file, then a second turn recalls the
/// first, and a new process resumes the provider session (as after an
/// idle stop or a daemon restart).
pub async fn two_turns(s: &Subject) -> Verdict {
    if let Some(v) = available(s).await {
        return v;
    }
    let (_repo, dir) = git_repo();
    let tmp = TempDir::new();
    let (gate, calls) = recording_gate();
    let mut r = start(
        s,
        StartSpec {
            work_dir: dir.clone(),
            temp_dir: tmp.str(),
            new_ref: "6f1a3c1e-6c2a-4c55-9a51-1b2f3c4d5e6f".into(),
            env: environ(),
            model: s.model.clone(),
            prompt: s.prompt(
                "write hello.txt aide\nsay done",
                "Create a file named hello.txt containing exactly the word aide. Then reply with just: done",
            ),
            gate: Some(gate),
            ..Default::default()
        },
    )
    .await;
    let tr = r.collect(3 * MINUTE).await;
    assert!(!tr.result.is_error, "turn failed: {}", tr.result.text);
    let b = std::fs::read_to_string(Path::new(&dir).join("hello.txt"));
    assert!(b.as_deref().is_ok_and(|b| b.contains("aide")), "hello.txt: {b:?}");
    assert!(!tr.r#ref.is_empty(), "no provider session ref");
    assert!(!calls.lock().unwrap().is_empty(), "gate saw no tool calls");
    r.session
        .send(Input {
            text: s.prompt("say second", "What file did you just create? Reply with only the file name."),
            ..Default::default()
        })
        .await
        .unwrap_or_else(|e| panic!("send: {e}"));
    let tr2 = r.collect(3 * MINUTE).await;
    assert!(!tr2.result.is_error, "turn 2 failed: {}", tr2.result.text);
    assert!(s.scripted || tr2.result.text.contains("hello.txt"), "turn 2 lost context: {:?}", tr2.result.text);

    r.close().await;
    let tmp2 = TempDir::new();
    let mut r = start(
        s,
        StartSpec {
            work_dir: dir,
            temp_dir: tmp2.str(),
            resume_ref: tr.r#ref.clone(),
            env: environ(),
            model: s.model.clone(),
            prompt: s.prompt(
                "say third",
                "Which file did you create earlier in this conversation? Reply with only the file name.",
            ),
            gate: Some(Gate::allow_all()),
            ..Default::default()
        },
    )
    .await;
    let tr3 = r.collect(3 * MINUTE).await;
    r.close().await;
    assert!(!tr3.result.is_error, "turn 3 failed: {}", tr3.result.text);
    assert!(s.scripted || tr3.result.text.contains("hello.txt"), "resumed session lost context: {:?}", tr3.result.text);
    Verdict::Passed
}

/// `TestDraftsAddUpToMessages`: the reply streams as drafts, and the drafts
/// before each agent message add up to it (docs/reply-streaming.md).
pub async fn drafts_add_up_to_messages(s: &Subject) -> Verdict {
    if let Some(v) = available(s).await {
        return v;
    }
    let (_repo, dir) = git_repo();
    let tmp = TempDir::new();
    let mut r = start(
        s,
        StartSpec {
            work_dir: dir,
            temp_dir: tmp.str(),
            new_ref: new_ref(),
            env: environ(),
            model: s.model.clone(),
            prompt: s.prompt(
                "draft one |two |three\nsay one two three",
                "Count from one to thirty in English words, separated by spaces. Reply with the words only, no tools.",
            ),
            gate: Some(Gate::allow_all()),
            ..Default::default()
        },
    )
    .await;
    let tr = r.collect(3 * MINUTE).await;
    r.close().await;
    assert!(!tr.result.is_error, "turn failed: {}", tr.result.text);
    let mut draft = String::new();
    let (mut pieces, mut messages) = (0, 0);
    for e in &tr.events {
        match e.kind {
            EventKind::AgentDraft => {
                draft += &e.text;
                pieces += 1;
            }
            EventKind::AgentMessage => {
                messages += 1;
                assert_eq!(draft, e.text, "drafts add up to something else than the message");
                draft.clear();
            }
            _ => {}
        }
    }
    assert!(
        messages > 0 && pieces >= s.least_drafts && draft.is_empty(),
        "{messages} messages from {pieces} draft pieces, {draft:?} left over"
    );
    Verdict::Passed
}

/// `failureOf`: the failure of a session's first turn, or of its start.
async fn first_failure(s: &Subject, spec: StartSpec) -> Option<Failure> {
    let st = match s.provider.start(spec).await {
        Err(e) => return Some(failure_of(&e, FailureKind::FAILURE_KIND_START_FAILED)),
        Ok(st) => st,
    };
    let mut r = Running { session: st.session, events: st.events };
    let tr = r.collect(3 * MINUTE).await;
    r.close().await;
    assert!(tr.result.is_error, "turn succeeded: {:?}", tr.result);
    tr.result.failure
}

/// `TestRealFailureKinds`: what a real agent reports for an unknown model
/// and a resume of a session that does not exist is classified correctly
/// (neither reaches a model). Not for a scripted subject.
pub async fn real_failure_kinds(s: &Subject) -> Verdict {
    if s.scripted {
        return Verdict::Skipped("a real agent's check".into());
    }
    if let Some(v) = available(s).await {
        return v;
    }
    let (_repo, dir) = git_repo();
    let tmp = TempDir::new();
    let base = StartSpec {
        work_dir: dir,
        temp_dir: tmp.str(),
        env: environ(),
        prompt: "Reply with exactly: ok".into(),
        gate: Some(Gate::allow_all()),
        ..Default::default()
    };
    let spec = StartSpec {
        model: "no-such-model-aide".into(),
        new_ref: "8f1a3c1e-6c2a-4c55-9a51-1b2f3c4d5e6f".into(),
        ..base.clone()
    };
    let f = first_failure(s, spec).await;
    assert_eq!(Failure::kind_of(f.as_ref()), FailureKind::FAILURE_KIND_MODEL_UNAVAILABLE, "unknown model: {f:?}");
    let spec = StartSpec { model: s.model.clone(), resume_ref: "019a0000-0000-7000-8000-000000000000".into(), ..base };
    let f = first_failure(s, spec).await;
    assert_eq!(Failure::kind_of(f.as_ref()), FailureKind::FAILURE_KIND_RESUME_REJECTED, "missing session: {f:?}");
    Verdict::Passed
}

/// `TestSteerMidTurn`: a message steered into a running turn is handled in
/// that turn, whether it arrives while a tool runs or after the agent's
/// last tool call (Claude Code then runs it as a turn of its own, which
/// the adapter folds into this one). A subject that does not steer must
/// refuse mid-turn input.
pub async fn steer_mid_turn(s: &Subject) -> Verdict {
    if let Some(v) = available(s).await {
        return v;
    }
    let (_repo, dir) = git_repo();
    let tmps = (TempDir::new(), TempDir::new());
    let spec = |tmp: &TempDir, r#ref: &str, text: String| {
        let mut spec = StartSpec {
            work_dir: dir.clone(),
            temp_dir: tmp.str(),
            env: environ(),
            model: s.model.clone(),
            prompt: text,
            gate: Some(Gate::allow_all()),
            ..Default::default()
        };
        if r#ref.is_empty() {
            spec.new_ref = "7a2b4c6d-1e3f-4a5b-8c7d-9e0f1a2b3c4d".into();
        } else {
            spec.resume_ref = r#ref.into();
        }
        spec
    };
    // done checks the turn handled the steered message, then that no other
    // turn result follows.
    async fn done(s: &Subject, r: &mut Running, what: &str) {
        let tr = r.collect(4 * MINUTE).await;
        assert!(
            !tr.result.is_error && (s.scripted || tr.result.text.contains("BANANA")),
            "{what}: turn {:?}",
            tr.result
        );
        let quiet = tokio::time::Instant::now() + Duration::from_secs(8);
        loop {
            match tokio::time::timeout_at(quiet, r.events.recv()).await {
                Err(_) => break,
                Ok(None) => panic!("{what}: process exited: {:?}", r.session.err()),
                Ok(Some(e)) => assert!(e.kind != EventKind::TurnCompleted, "{what}: a second turn result: {e:?}"),
            }
        }
        assert!(
            r.session.steer(Input { text: "late".into(), ..Default::default() }).await.is_err(),
            "{what}: steering between turns must fail"
        );
    }

    // 1. While a tool runs.
    let mut r = start(
        s,
        spec(&tmps.0, "", s.prompt("tool-sleep 2s\nsay first", "Run the shell command `sleep 15`, then reply: first")),
    )
    .await;
    let r#ref = r.until(EventKind::ToolCall).await.unwrap_or_default();
    let steered = r
        .session
        .steer(Input {
            text: s.prompt(
                "write steer.txt steered\nsay BANANA",
                "Additional instruction: also create a file steer.txt containing exactly: steered. End your final reply with the word BANANA.",
            ),
            ..Default::default()
        })
        .await;
    if !s.steers {
        r.close().await;
        assert!(steered.is_err(), "an agent that does not steer took mid-turn input");
        return Verdict::Passed;
    }
    steered.unwrap_or_else(|e| panic!("steer: {e}"));
    done(s, &mut r, "during a tool").await;
    let b = std::fs::read_to_string(Path::new(&dir).join("steer.txt"));
    assert!(b.as_deref().is_ok_and(|b| b.contains("steered")), "steer.txt: {b:?}");

    // 2. In a resumed process, after the agent's last tool call: it is
    // writing its answer when the message arrives.
    r.close().await;
    let mut r = start(
        s,
        spec(
            &tmps.1,
            &r#ref,
            s.prompt(
                "shell echo ready\nsleep 1s\nsay story",
                "Run the shell command `echo ready`. After it finishes, without running anything else, write a 250-word story about a lighthouse.",
            ),
        ),
    )
    .await;
    r.until(EventKind::ToolResult).await;
    r.session
        .steer(Input {
            text: s.prompt("say BANANA", "Additional instruction: end your final reply with the word BANANA."),
            ..Default::default()
        })
        .await
        .unwrap_or_else(|e| panic!("steer: {e}"));
    done(s, &mut r, "after the last tool").await;
    r.close().await;
    Verdict::Passed
}

/// `TestAttachedFiles`: the agent sees an attached image and reads an
/// attached file kept outside its worktree.
pub async fn attached_files(s: &Subject) -> Verdict {
    if let Some(v) = available(s).await {
        return v;
    }
    let files = TempDir::new(); // like the session's attachments directory
    let img: PathBuf = files.path().join("shot.png");
    std::fs::write(&img, green_png(64)).expect("write the image");
    let notes = files.path().join("notes.txt");
    std::fs::write(&notes, "The secret number is 4217.\n").expect("write the notes");
    let (img, notes) = (img.to_string_lossy().into_owned(), notes.to_string_lossy().into_owned());
    let (_repo, dir) = git_repo();
    let tmp = TempDir::new();
    let mut r = start(
        s,
        StartSpec {
            work_dir: dir,
            temp_dir: tmp.str(),
            env: environ(),
            model: s.model.clone(),
            new_ref: "8b3c5d7e-2f4a-4b6c-9d8e-0f1a2b3c4d5e".into(),
            prompt: s.prompt(
                "images",
                &format!(
                    "What single color fills the attached image? Also read the file {notes}. Reply with only: <color> <secret number>\n\n[Aide] Attached files, saved on this machine outside the worktree:\n- {img} (image/png, shown as an image)\n- {notes} (text/plain)"
                ),
            ),
            images: vec![Image { path: img, media_type: "image/png".into() }],
            read_dirs: vec![files.str()],
            gate: Some(Gate::allow_all()),
            ..Default::default()
        },
    )
    .await;
    let tr = r.collect(4 * MINUTE).await;
    r.close().await;
    let got = tr.result.text.to_lowercase();
    assert!(
        !tr.result.is_error
            && (if s.scripted { got == "images: shot.png" } else { got.contains("green") && got.contains("4217") }),
        "turn: {:?}",
        tr.result
    );
    Verdict::Passed
}

/// `TestQuestions`: the agent can ask the user, gets the answer, and goes
/// on; declined, it goes on without one (never hangs).
pub async fn questions(s: &Subject, decline: bool) -> Verdict {
    if !s.asks {
        return Verdict::Skipped("questions are not this agent's".into());
    }
    if let Some(v) = available(s).await {
        return v;
    }
    let (_repo, dir) = git_repo();
    let tmp = TempDir::new();
    let mut r = start(
        s,
        StartSpec {
            work_dir: dir,
            temp_dir: tmp.str(),
            env: environ(),
            model: s.model.clone(),
            new_ref: new_ref(),
            prompt: s.prompt(
                "ask Color|Which color do you prefer?|Red,Blue\nsay done",
                "Ask me which color I prefer, Red or Blue, with your tool for asking the user a question, and wait for my answer. Then reply with only the chosen color, or with the word NONE if I gave no answer.",
            ),
            gate: Some(Gate::allow_all()),
            ..Default::default()
        },
    )
    .await;
    let mut asked = false;
    let deadline = tokio::time::Instant::now() + 4 * MINUTE;
    loop {
        let e = match tokio::time::timeout_at(deadline, r.events.recv()).await {
            Err(_) => panic!("timed out (asked {asked})"),
            Ok(None) => panic!("events closed: {:?}", r.session.err()),
            Ok(Some(e)) => e,
        };
        match e.kind {
            EventKind::Question => {
                asked = true;
                let q = e.question.expect("a question event has its question");
                let item = &q.items[0];
                let mut reply = Reply {
                    answers: vec![Answer {
                        item_id: item.id.clone(),
                        selected: vec!["Blue".into()],
                        ..Default::default()
                    }],
                    ..Default::default()
                };
                if item.options.is_empty() {
                    reply.answers[0] = Answer { item_id: item.id.clone(), text: "Blue".into(), ..Default::default() };
                }
                if decline {
                    reply = Reply {
                        declined: true,
                        message: "No one answered within 1m. Do not wait for an answer; continue with your best judgment and state the assumption you made.".into(),
                        ..Default::default()
                    };
                }
                r.session.answer(&q.id, reply).await.unwrap_or_else(|e| panic!("answer: {e}"));
            }
            EventKind::TurnCompleted => {
                let got = e.text.to_lowercase();
                r.close().await;
                assert!(
                    asked && !e.is_error && (s.scripted || decline || got.contains("blue")),
                    "asked {asked}, turn {e:?}"
                );
                return Verdict::Passed;
            }
            _ => {}
        }
    }
}

/// A size×size PNG filled with green (0, 0x80, 0), as Go's image/png
/// writes one: 8-bit RGBA, stored (uncompressed) deflate blocks.
pub fn green_png(size: u32) -> Vec<u8> {
    let row: Vec<u8> = std::iter::once(0) // filter: none
        .chain(std::iter::repeat_n([0, 0x80, 0, 0xff], size as usize).flatten())
        .collect();
    let raw = row.repeat(size as usize);
    let mut z = vec![0x78, 0x01];
    let chunks: Vec<&[u8]> = raw.chunks(65_535).collect();
    for (i, c) in chunks.iter().enumerate() {
        z.push(u8::from(i == chunks.len() - 1));
        let n = c.len() as u16;
        z.extend_from_slice(&n.to_le_bytes());
        z.extend_from_slice(&(!n).to_le_bytes());
        z.extend_from_slice(c);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &x in &raw {
        a = (a + x as u32) % 65_521;
        b = (b + a) % 65_521;
    }
    z.extend_from_slice(&((b << 16) | a).to_be_bytes());
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&size.to_be_bytes());
    ihdr.extend_from_slice(&size.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    for (kind, data) in [(&b"IHDR"[..], &ihdr[..]), (b"IDAT", &z[..]), (b"IEND", &[][..])] {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut c = kind.to_vec();
        c.extend_from_slice(data);
        out.extend_from_slice(&c);
        out.extend_from_slice(&crc32(&c).to_be_bytes());
    }
    out
}

fn crc32(b: &[u8]) -> u32 {
    let mut c = 0xffff_ffffu32;
    for &x in b {
        c ^= x as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
        }
    }
    !c
}

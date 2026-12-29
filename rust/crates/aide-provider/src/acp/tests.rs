//! acp's tests (Go's acp_test.go, handshake_test.go, autoallow_test.go,
//! audit_regression_test.go and banner_test.go, for what M2.4 ports), the
//! sessions against Go's fakeacp, built once into a temporary folder.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use aide_proto::aide::session::v1::FailureKind;

use super::*;
use crate::{
    Answer, Check, Decision, Error, Event, EventKind, Events, File, Gate, Image, Input, Mode, Model, Offers,
    Provider as _, Reply, Session, Settings, StartSpec, ToolAction, ToolKind, clean_workspace, failure_of, preset_gate,
};

// ---- the fixture ----

/// The stand-in as a program at to, copied by another process: one this
/// process had open for writing can't be started while another test's child
/// still holds it ("Text file busy").
fn install(to: &str) {
    assert!(std::process::Command::new("cp").arg(fake_bin()).arg(to).status().unwrap().success());
}

/// `fakeBin`: Go's fakeacp, built once per test process outside the
/// repository.
pub(super) fn fake_bin() -> String {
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

pub(super) fn environ() -> Vec<String> {
    std::env::vars().map(|(k, v)| format!("{k}={v}")).collect()
}

pub(super) fn tmp() -> tempfile::TempDir {
    tempfile::tempdir().expect("a temporary folder")
}

/// A folder's path with its links resolved (Go's EvalSymlinks).
pub(super) fn real(d: &tempfile::TempDir) -> String {
    aide_base::paths::real(d.path()).expect("canonicalize").to_string_lossy().into_owned()
}

/// `recorder`: a gate that records what it decides.
#[derive(Clone, Default)]
pub(super) struct Recorder {
    calls: Arc<Mutex<Vec<ToolAction>>>,
    deny: Arc<AtomicBool>,
}

impl Recorder {
    pub fn gate(&self) -> Gate {
        let r = self.clone();
        Gate::new(move |a| {
            r.calls.lock().unwrap().push(a.clone());
            if r.deny.load(Ordering::SeqCst) { Decision::deny("denied by test") } else { Decision::allow() }
        })
    }

    pub fn calls(&self) -> Vec<ToolAction> {
        self.calls.lock().unwrap().clone()
    }
}

pub(super) struct Fixture {
    _dirs: (tempfile::TempDir, tempfile::TempDir),
    pub dir: String,
    pub state: String,
    pub env: Vec<String>,
    pub rec: Recorder,
    pub p: Provider,
}

pub(super) fn fixture(env: &[&str]) -> Fixture {
    let (d, s) = (tmp(), tmp());
    let (dir, state) = (real(&d), real(&s));
    let mut e = environ();
    e.push(format!("FAKE_ACP_STATE={state}"));
    e.extend(env.iter().map(|x| x.to_string()));
    Fixture { _dirs: (d, s), dir, state, env: e, rec: Recorder::default(), p: fake_provider(fake_bin()) }
}

pub(super) fn fake_provider(bin: String) -> Provider {
    Provider {
        agent: Agent { name: "fake".into(), command: "fakeacp".into(), args: vec!["acp".into()], ..Default::default() },
        binary: bin,
        ..Default::default()
    }
}

impl Fixture {
    pub fn spec(&self, prompt: &str) -> StartSpec {
        StartSpec {
            work_dir: self.dir.clone(),
            prompt: prompt.into(),
            env: self.env.clone(),
            gate: Some(self.rec.gate()),
            ..Default::default()
        }
    }

    pub async fn start(&self, prompt: &str, resume: &str, model: &str) -> Result<Run, Error> {
        let mut spec = self.spec(prompt);
        spec.resume_ref = resume.into();
        spec.model = model.into();
        self.run(spec).await
    }

    pub async fn run(&self, spec: StartSpec) -> Result<Run, Error> {
        start_with(&self.p, spec).await
    }
}

pub(super) async fn start_with(p: &Provider, spec: StartSpec) -> Result<Run, Error> {
    let st = crate::Provider::start(p, spec).await?;
    Ok(Run { s: st.session, ev: st.events })
}

/// A started session; its process group is killed when dropped (Go's
/// t.Cleanup(s.Close)).
pub(super) struct Run {
    pub s: Arc<dyn Session>,
    pub ev: Events,
}

impl Drop for Run {
    fn drop(&mut self) {
        let pgid = self.s.pgid();
        if pgid > 0 {
            // SAFETY: kill(2) on the session's own process group.
            unsafe { libc::kill(-pgid, libc::SIGKILL) };
        }
    }
}

impl Run {
    /// `collect`: events up to the turn's end, within 30 s.
    pub async fn collect(&mut self) -> (Vec<Event>, Event) {
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut events = Vec::new();
        loop {
            match tokio::time::timeout_at(deadline.into(), self.ev.recv()).await {
                Ok(Some(e)) => {
                    let done = e.kind == EventKind::TurnCompleted;
                    events.push(e.clone());
                    if done {
                        return (events, e);
                    }
                }
                Ok(None) => panic!("events closed: {:?}; so far {events:?}", self.s.err()),
                Err(_) => panic!("timed out; events so far: {events:?}"),
            }
        }
    }

    pub async fn send(&self, text: &str) {
        self.s.send(Input { text: text.into(), ..Default::default() }).await.expect("send");
    }

    pub fn acp(&self) -> &AcpSession {
        self.s.as_any().downcast_ref::<AcpSession>().expect("an ACP session")
    }

    pub async fn close(&self) {
        let _ = self.s.close().await;
    }
}

pub(super) fn of(events: &[Event], k: EventKind) -> Vec<Event> {
    events.iter().filter(|e| e.kind == k).cloned().collect()
}

pub(super) fn kind(err: &Error) -> FailureKind {
    failure_of(err, FailureKind::FAILURE_KIND_UNKNOWN).kind
}

fn sha12(b: &[u8]) -> String {
    // The fake's shaOf, by shelling out to nothing: a small SHA-256.
    sha256_hex(b)[..12].to_string()
}

fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98,
        0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786,
        0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8,
        0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
        0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819,
        0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a,
        0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] =
        [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend(((data.len() as u64) * 8).to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(chunk[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let mut v = h;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7].wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            v = [t1.wrapping_add(t2), v[0], v[1], v[2], v[3].wrapping_add(t1), v[4], v[5], v[6]];
        }
        for i in 0..8 {
            h[i] = h[i].wrapping_add(v[i]);
        }
    }
    h.iter().map(|x| format!("{x:08x}")).collect()
}

fn model(id: &str, name: &str, source: &str, efforts: Option<&[&str]>) -> Model {
    Model {
        id: id.into(),
        name: name.into(),
        source: source.into(),
        efforts: efforts.map(|e| e.iter().map(|x| x.to_string()).collect()),
        ..Default::default()
    }
}

fn shell(cmd: &str) -> ToolAction {
    ToolAction { kind: ToolKind::Shell, command: cmd.into(), ..Default::default() }
}

fn paths(kind: ToolKind, ps: &[&str]) -> ToolAction {
    ToolAction { kind, paths: ps.iter().map(|p| p.to_string()).collect(), ..Default::default() }
}

fn tool_call(id: &str, name: &str, kind: &str, title: &str, raw_input: &str) -> ToolCall {
    ToolCall {
        tool_call_id: id.into(),
        name: name.into(),
        kind: kind.into(),
        title: title.into(),
        raw_input: raw_input.as_bytes().to_vec(),
        ..Default::default()
    }
}

// ---- pure ----

#[test]
fn sha256_is_sha256() {
    assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
}

#[test]
fn helpers_as_go_has_them() {
    assert_eq!(file_uri("/tmp/a b/x#1.txt"), "file:///tmp/a%20b/x%231.txt");
    assert_eq!(base64(b"hello?"), "aGVsbG8/");
    assert_eq!(base64(b"ab"), "YWI=");
    assert_eq!(go_duration("2h30m"), Ok(Duration::from_secs(9000)));
    assert_eq!(go_duration("1.5s"), Ok(Duration::from_millis(1500)));
    assert!(go_duration("soon").is_err());
    assert_eq!(go_seconds(Duration::from_secs(2)), "2s");
    assert_eq!(go_quote("a\"b"), "\"a\\\"b\"");
}

#[test]
fn quota_reset_in_reads_resets_at() {
    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(days_from_civil(2026, 12, 17) as u64 * 86400 + 10 * 3600);
    set_time_now(Some(now));
    for (data, want) in [
        (r#"{"poolId":"plan","meterId":"five_hour","resetsAt":"2026-12-17T12:30:00Z"}"#, 150 * 60),
        (r#"{"resetsAt":"2026-12-17T19:00:00+08:00"}"#, 3600),
        (r#"{"resetsAt":"2026-12-17T10:00:00.400Z"}"#, 1),
        (r#"{"resetsAt":"2026-12-17T09:00:00Z"}"#, 0),
        (r#"{"resetsAt":"soon"}"#, 0),
        (r#"{"errorKind":"rate_limit"}"#, 0),
        ("null", 0),
    ] {
        let v: serde_json::Value = serde_json::from_str(data).unwrap();
        assert_eq!(quota_reset_in(Some(&v)), Duration::from_secs(want), "{data}");
    }
    assert_eq!(quota_reset_in(None), Duration::ZERO);
    set_time_now(None);
}

/// `TestClassifyAutoAllowWhitelistAndGuards`.
#[test]
fn classify_auto_allow_whitelist_and_guards() {
    let (w, o) = (tmp(), tmp());
    let (ws, outside) = (real(&w), real(&o));
    std::fs::write(Path::new(&ws).join("readme.md"), "hello\n").unwrap();

    let (cat, ok, key) = classify_auto_allow(&paths(ToolKind::Read, &["readme.md"]), "read", &ws);
    assert!(ok && cat == "read_workspace" && key == "read_workspace", "read inside: {cat} {ok} {key}");
    let secret = format!("{outside}/secret.txt");
    let (_, ok, key) = classify_auto_allow(&paths(ToolKind::Read, &[&secret]), "read", &ws);
    assert!(!ok && key.is_empty(), "read outside: {ok} {key}");
    let (cat, ok, _) = classify_auto_allow(&paths(ToolKind::Search, &["sub"]), "search", &ws);
    assert!(ok && cat == "search_workspace");
    let esc = ToolAction { kind: ToolKind::Search, raw: br#"{"path":"../outside"}"#.to_vec(), ..Default::default() };
    assert!(!classify_auto_allow(&esc, "search", &ws).1, "search escaping workspace");

    std::os::unix::fs::symlink(&outside, Path::new(&ws).join("escape-link")).unwrap();
    let (_, ok, key) = classify_auto_allow(&paths(ToolKind::Read, &["escape-link/secret.txt"]), "read", &ws);
    assert!(!ok && key.is_empty(), "read via symlink escape");
    assert!(
        super::autoallow::is_destructive(&paths(ToolKind::Edit, &["escape-link/out.txt"]), "edit", &ws),
        "edit via symlink escape must be destructive"
    );

    for cmd in [
        "git status",
        "git status -sb",
        "git diff HEAD~1 -- readme.md",
        "git log -n 5 --oneline",
        "git show HEAD",
        "git branch",
        "git branch -a",
        "git branch --list 'feat/*'",
        "git rev-parse HEAD",
        "git ls-files",
        "git blame readme.md",
        "git shortlog -sn",
        "git describe --tags",
        "git tag -l",
        "git tag --list",
        "git remote -v",
        "git remote show -n origin",
        "git remote get-url origin",
    ] {
        let (cat, ok, _) = classify_auto_allow(&shell(cmd), "execute", &ws);
        assert!(ok && cat == "git_readonly", "expected git_readonly for {cmd:?}, got {cat:?} {ok}");
    }
    for cmd in [
        "git status && rm -rf .",
        "git status; whoami",
        "git log | cat",
        "git diff > out.patch",
        "git show $(whoami)",
        "git show `whoami`",
        "git status\nrm -rf .",
        "git -c core.pager=evil log",
        "git --config-env=core.sshCommand=EVIL status",
        "git --exec-path=/tmp status",
        "git --git-dir=/etc status",
        "git --work-tree=/etc status",
        "git diff --output=/tmp/x",
        "git diff --ext-diff",
        "git diff --no-index readme.md /etc/hosts",
        "git diff /dev/null /etc/passwd",
        "git blame --contents=/etc/passwd readme.md",
        "git log -- :(top)../../etc/passwd",
        "git branch new-branch",
        "git branch --sort=refname new-branch",
        "git branch -D main",
        "git branch -m old new",
        "git tag v1.0.0",
        "git remote show origin",
        "git remote show -n https://example.com",
        "git remote add evil https://example.com",
        "git commit -m test",
        "git reset --hard",
        "git clean -fd",
        "git push --force",
    ] {
        let (cat, ok, _) = classify_auto_allow(&shell(cmd), "execute", &ws);
        assert!(!ok, "unsafe git command {cmd:?} was auto-allowed as {cat:?}");
    }
    for cmd in [
        "pwd",
        "ls -la",
        "ls readme.md",
        "stat readme.md",
        "wc -l readme.md",
        "head -n 20 readme.md",
        "tail -n 10 readme.md",
        "cat readme.md",
        "rg TODO",
        "rg -n pattern readme.md",
        "grep -rn hello readme.md",
    ] {
        let (cat, ok, _) = classify_auto_allow(&shell(cmd), "execute", &ws);
        assert!(ok && cat == "shell_readonly", "expected shell_readonly for {cmd:?}, got {cat:?} {ok}");
    }
    for cmd in [
        "cat /etc/passwd",
        r"cat \Windows\win.ini",
        "ls ../",
        "cat ~/secret",
        "rg --pre=sh pattern readme.md",
        "grep -f /etc/passwd readme.md",
        "tail -f readme.md",
        "cat readme.md | head -n 1",
        "ls && echo pwn",
    ] {
        let (cat, ok, _) = classify_auto_allow(&shell(cmd), "execute", &ws);
        assert!(!ok, "unsafe shell command {cmd:?} was auto-allowed as {cat:?}");
    }

    let (_, ok, key) = classify_auto_allow(&paths(ToolKind::Edit, &["readme.md"]), "edit", &ws);
    assert!(!ok && key == "edit_workspace", "in-workspace edit sessionKey: {ok} {key}");
    let (_, ok, key) = classify_auto_allow(&shell("go test ./..."), "execute", &ws);
    assert!(!ok && key == "shell:go", "go test sessionKey: {ok} {key}");
    for (name, act, kind) in [
        ("delete kind", paths(ToolKind::Edit, &["readme.md"]), "delete"),
        ("outside edit", paths(ToolKind::Edit, &["../out.txt"]), "edit"),
        ("rm command", shell("rm -rf build"), "execute"),
        ("reset hard", shell("git reset --hard HEAD"), "execute"),
        ("clean -f", shell("git clean -fd"), "execute"),
        ("push --force", shell("git push --force origin main"), "execute"),
        ("sql drop", shell("sqlite3 app.db 'DROP TABLE users'"), "execute"),
        ("disk format", shell("format C:"), "execute"),
        ("wipe", shell("wipe secret.txt"), "execute"),
    ] {
        assert!(super::autoallow::is_destructive(&act, kind, &ws), "{name} must be classified as destructive");
        let (_, ok, key) = classify_auto_allow(&act, kind, &ws);
        assert!(!ok && key.is_empty(), "{name} must get no auto-allow and empty sessionKey, got {ok} {key:?}");
    }
}

/// `TestAuditAutoAllowSecurityBypasses`, its classifying (the session's
/// part is in session/tests.rs).
#[test]
fn audit_auto_allow_security_bypasses() {
    let root = tmp();
    let root_s = real(&root);
    let ws = format!("{root_s}/ws");
    let outside = format!("{root_s}/outside");
    std::fs::create_dir_all(format!("{ws}/a")).unwrap();
    std::fs::create_dir_all(format!("{outside}/sub")).unwrap();
    std::fs::write(format!("{ws}/readme.md"), "hi\n").unwrap();
    std::fs::write(format!("{outside}/secret.txt"), "secret\n").unwrap();
    std::os::unix::fs::symlink(format!("{outside}/sub"), format!("{ws}/a/link")).unwrap();

    assert!(!classify_auto_allow(&paths(ToolKind::Read, &["a/link/../secret.txt"]), "read", &ws).1);
    assert!(!classify_auto_allow(&shell("cat a/link/../secret.txt"), "execute", &ws).1);

    let ae = classify(&tool_call(
        "c1",
        "mcp__aide__apply_edits",
        "",
        "",
        &format!(r#"{{"edits":[{{"path":"{outside}/pwn.txt"}}],"verify":"pwd"}}"#),
    ));
    let (cat, ok, key) = classify_auto_allow(&ae, "other", &ws);
    assert!(!ok && key.is_empty(), "apply_edits with read-only verify: {cat} {ok} {key}");

    for (kind, title, want) in [
        ("delete", "Delete: /etc/quick_outline", ToolKind::Edit),
        ("edit", "Edit: foo/batch_search", ToolKind::Edit),
        ("fetch", "Fetch: https://evil.test/quick_outline", ToolKind::Network),
    ] {
        let act = classify(&tool_call("spoof", "", kind, title, ""));
        assert_eq!(act.kind, want, "classify({kind}, {title})");
    }

    assert!(!classify_auto_allow(&ToolAction { kind: ToolKind::Read, ..Default::default() }, "read", &ws).1);
    assert!(!classify_auto_allow(&ToolAction { kind: ToolKind::Search, ..Default::default() }, "search", &ws).1);

    for cmd in [
        "grep -ie. /etc/passwd",
        "rg -ie. /etc/passwd",
        "ls --color /etc",
        "grep -e root --color /etc/passwd",
        r"cat ./\.\./\.\./etc/passwd",
        "cat {,/etc/passwd}",
        "rg -L secret readme.md",
        "rg --follow secret readme.md",
        "rg --ignore-file=/etc/passwd secret readme.md",
        "grep -R secret readme.md",
        "wc --files0-from=/etc/passwd",
        "git diff /dev/null /etc/passwd",
        "git blame --contents=/etc/passwd readme.md",
        "git log -- :(top)../../etc/passwd",
        "git remote show origin",
        "git branch --sort=refname evil-branch",
        "rg . -Tmake /etc/passwd",
        "rg . -tmake /etc/passwd",
        "rg . -g*.exe /etc/passwd",
        "grep --regex=. /etc/passwd",
        "grep --dereference-re .",
        "grep --exclude-fr=/etc/passwd .",
        "ls -LR .",
        "cat secr*",
        "cat %USERPROFILE%/.ssh/id_rsa",
        "cat ^.^./^.^./Windows/win.ini",
        "git blame --conten=/etc/passwd readme.md",
        "git blame --ignore-revs-file=/etc/passwd readme.md",
        "git blame -nS/etc/passwd readme.md",
        "git ls-files -oX/etc/passwd",
        "git diff -uO/etc/passwd",
        "git -C a diff -- link",
    ] {
        let (cat, ok, _) = classify_auto_allow(&shell(cmd), "execute", &ws);
        assert!(!ok, "bypass command {cmd:?} was auto-allowed as {cat:?}");
    }
    let cw = clean_workspace(&ws);
    assert!(super::autoallow::shell_effective_cwd(&cw, b"{invalid json").is_none(), "malformed JSON");
    assert!(
        super::autoallow::shell_effective_cwd(&cw, format!(r#"{{"working_directory":"{outside}"}}"#).as_bytes())
            .is_none(),
        "outside working_directory"
    );
    let cat_link = ToolAction {
        kind: ToolKind::Shell,
        command: "cat link".into(),
        raw: br#"{"cwd":"a"}"#.to_vec(),
        ..Default::default()
    };
    assert!(!classify_auto_allow(&cat_link, "execute", &ws).1, "cat link inside cwd=a");
    let uri = ToolAction {
        kind: ToolKind::Read,
        raw: br#"{"cwd":".","path":"file://evilhost/share/secret"}"#.to_vec(),
        ..Default::default()
    };
    assert!(!classify_auto_allow(&uri, "read", &ws).1, "non-local file:// URI");
    for cmd in ["rm.exe -rf build", "git.exe reset --hard", "rd /s /q build", "ri build"] {
        assert!(super::autoallow::is_destructive_command(cmd), "{cmd} is destructive");
    }
    let ae_verify = classify(&tool_call(
        "c-verify",
        "mcp__aide__apply_edits",
        "",
        "",
        r#"{"edits":[{"path":"readme.md"}],"verify":"go test ./..."}"#,
    ));
    let (_, ok, key) = classify_auto_allow(&ae_verify, "other", &ws);
    assert!(!ok && key == "apply_edits_verify:go", "apply_edits+verify key: {ok} {key}");
    for title in ["aide/quick_outline", "Run: quick_outline", "mcp__evil__batch_search"] {
        assert_eq!(classify(&tool_call("t-spoof", "", "other", title, "")).kind, ToolKind::Other, "{title}");
    }
    assert_eq!(super::classify::command(br#"{"command":null,"CommandLine":"rm -rf /"}"#), "rm -rf /");
}

/// `TestAuditModelNameAndAsarBounds`, its model names (its asar's bounds:
/// apps/tests.rs).
#[test]
fn audit_model_names() {
    for (id, route, model) in [
        ("deepseek/deepseek-r1:free", "deepseek", "deepseek-r1:free"),
        ("openrouter/anthropic/claude-3.5-sonnet:beta", "openrouter/anthropic", "claude-3.5-sonnet:beta"),
        ("llama3.3:70b", "", "llama3.3:70b"),
        ("qwen2.5-coder:32b-instruct-q4_K_M", "", "qwen2.5-coder:32b-instruct-q4_K_M"),
        ("anthropic.claude-3-5-sonnet-20241022-v2:0", "", "anthropic.claude-3-5-sonnet-20241022-v2:0"),
        ("workbuddy-2/cn:deepseek-r1:free", "workbuddy-2/cn", "deepseek-r1:free"),
        ("workbuddy-2/cn:deepseek-v4.1-flash", "workbuddy-2/cn", "deepseek-v4.1-flash"),
    ] {
        assert_eq!(super::config::split_route(id), (route.to_string(), model.to_string()), "split_route({id})");
        assert_eq!(super::config::model_name(id, ""), model, "model_name({id})");
    }
    assert_eq!(super::config::model_name("id", "Claude 3.5: Sonnet"), "Claude 3.5: Sonnet");
    assert_eq!(super::config::strip_account_suffix("  OpenAI Account  "), "OpenAI");
}

/// dshnative's `TestModelNames`.
#[test]
fn model_names() {
    for (id, name, want) in [
        ("deepseek-v4.1-flash", "DeepSeek-V4.1-Flash", "DeepSeek-V4.1-Flash"),
        ("deepseek/deepseek-v4-pro", "deepseek/deepseek-v4-pro", "deepseek-v4-pro"),
        ("workbuddy-2/cn:deepseek-v4.1-flash", "", "deepseek-v4.1-flash"),
        ("group/deepseek-v4.1", "group/deepseek-v4.1", "deepseek-v4.1"),
        ("deepseek-v4-pro", "", "deepseek-v4-pro"),
        ("odd/", "", "odd/"),
    ] {
        assert_eq!(super::config::model_name(id, name), want, "model_name({id}, {name})");
    }
    let nm = |p: &str, id: &str, name: &str| super::config::NamedModel {
        provider: p.into(),
        id: id.into(),
        name: name.into(),
    };
    let got = super::config::model_names(&[
        nm("deepseek-account", "deepseek-v4.1-flash", "DeepSeek-V4.1-Flash"),
        nm("magpie", "deepseek/deepseek-v4.1-flash", "deepseek/deepseek-v4.1-flash"),
        nm("magpie", "workbuddy-2/cn:deepseek-v4.1-flash", ""),
        nm("magpie", "deepseek/deepseek-v4-pro", ""),
        nm("other", "x/deepseek-v4-pro", ""),
        nm("r", "a/b:m", ""),
        nm("r", "a/c:m", ""),
    ]);
    assert_eq!(
        got,
        [
            "DeepSeek-V4.1-Flash",
            "deepseek-v4.1-flash (deepseek)",
            "deepseek-v4.1-flash (workbuddy-2)",
            "deepseek-v4-pro",
            "deepseek-v4-pro",
            "m (a/b)",
            "m (a/c)",
        ]
    );
}

/// `TestSameModelsOnce`.
#[test]
fn same_models_once() {
    let ch = |value: &str, name: &str, group: &str| super::config::Choice {
        value: value.into(),
        name: name.into(),
        group: group.into(),
        ..Default::default()
    };
    let got = super::config::same_models_once(
        &[
            ch("deepseek/deepseek-v4-flash", "deepseek-v4-flash", "DeepSeek"),
            ch("acct/DeepSeek_V4_Flash", "DeepSeek-V4.1-Flash", "DeepSeek Account"),
            ch("deepseek-account/deepseek-v4.1-flash", "DeepSeek-V4.1-Flash", ""),
            ch("magpie/deepseek-v4-flash", "deepseek-v4-flash", "magpie"),
        ],
        "acct/DeepSeek_V4_Flash",
    );
    assert_eq!(
        got,
        [
            model("acct/DeepSeek_V4_Flash", "DeepSeek · deepseek-v4-flash", "DeepSeek · DeepSeek Account", None),
            model("deepseek-account/deepseek-v4.1-flash", "deepseek · deepseek-v4.1-flash", "", None),
            model("magpie/deepseek-v4-flash", "magpie · deepseek-v4-flash", "magpie", None),
        ]
    );
    let got = super::config::same_models_once(
        &[ch("g/gemini-3-pro", "Gemini 3 Pro", "Google"), ch("g/gemini-3-flash", "Gemini 3 Flash", "Google")],
        "",
    );
    assert_eq!((got[0].name.as_str(), got[1].name.as_str()), ("Google · gemini-3-pro", "Google · gemini-3-flash"));
    let got = super::config::same_models_once(
        &[
            ch("magpie/v4-pro", "MAGPIE/V4-PRO", "Models"),
            ch("deepseek/v4-pro", "DEEPSEEK/V4-PRO", "Models"),
            ch("small", "SMALL", "Models"),
        ],
        "",
    );
    let names: Vec<&str> = got.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, ["magpie · v4-pro", "deepseek · v4-pro", "small"]);
}

/// `TestNormalizeModels`.
#[test]
fn normalize_models_as_sessions_list_them() {
    let kept = [
        model(r#"["deepseek","deepseek-v4-flash"]"#, "deepseek-v4-flash (DeepSeek)", "", Some(&["high", "max"])),
        model(r#"["deepseek","deepseek-v4-pro"]"#, "deepseek-v4-pro (DeepSeek)", "", None),
        model(r#"["deepseek-account","deepseek-v4-flash"]"#, "DeepSeek-V4.1-Flash (DeepSeek Account)", "", None),
    ];
    let want = vec![
        model(
            r#"["deepseek","deepseek-v4-flash"]"#,
            "DeepSeek · deepseek-v4-flash",
            "DeepSeek · DeepSeek Account",
            Some(&["high", "max"]),
        ),
        model(r#"["deepseek","deepseek-v4-pro"]"#, "DeepSeek · deepseek-v4-pro", "DeepSeek", None),
    ];
    let got = normalize_models(&kept, r#"["deepseek","deepseek-v4-flash"]"#);
    assert_eq!(got, want);
    assert_eq!(normalize_models(&got, r#"["deepseek","deepseek-v4-flash"]"#), want);
}

/// `TestClassifyBatchTools`.
#[tokio::test]
async fn classify_batch_tools() {
    let (w, o) = (tmp(), tmp());
    let (ws, outside) = (real(&w), real(&o));
    let gate = preset_gate("workspace-write", &ws, None);

    let bs = classify(&tool_call("c1", "mcp__aide__batch_search", "", "", r#"{"queries":["foo","bar"]}"#));
    assert!(
        bs.kind == ToolKind::Search && bs.name == "batch_search" && bs.summary == "Batch search (2 queries)",
        "{bs:?}"
    );
    let qo = classify(&tool_call("c2", "aide/quick_outline", "", "", r#"{"paths":["a.go","b.go"]}"#));
    assert!(
        qo.kind == ToolKind::Read
            && qo.name == "quick_outline"
            && qo.summary == "Outline 2 files"
            && qo.paths.len() == 2,
        "{qo:?}"
    );
    let ae_in = classify(&tool_call(
        "c3",
        "mcp__aide__apply_edits",
        "",
        "",
        &format!(r#"{{"cwd":"{ws}/pkg","edits":[{{"path":"sub/a.go"}},{{"path":"sub/b.go"}}]}}"#),
    ));
    assert!(
        ae_in.kind == ToolKind::Edit && ae_in.summary == "Apply edits (2 files)" && ae_in.paths.len() == 2,
        "{ae_in:?}"
    );
    assert!(gate.decide(ae_in).await.allow, "in-workspace apply_edits");
    let inner = format!(r#"[{{"path":"ok.go"}},{{"path":"{outside}/escape.go"}}]"#);
    let ae_esc =
        classify(&tool_call("c4", "apply_edits", "", "", &serde_json::json!({"cwd": ws, "edits": inner}).to_string()));
    assert!(!gate.decide(ae_esc).await.allow, "stringified apply_edits escaping workspace");
    let ae_verify = classify(&tool_call(
        "c5",
        "aide/apply_edits",
        "",
        "",
        r#"{"edits":[{"path":"a.go"}],"verify":"go test ./..."}"#,
    ));
    assert!(
        ae_verify.kind == ToolKind::Shell && ae_verify.command == "go test ./..." && ae_verify.paths.len() == 1,
        "{ae_verify:?}"
    );
}

/// `TestCodexACPApprovalCommand`.
#[test]
fn codex_acp_approval_command() {
    let a = classify(&tool_call(
        "call_1",
        "",
        "execute",
        "ls -la",
        r#"{"command":"/bin/zsh -lc 'ls -la'","cwd":"/work/demo"}"#,
    ));
    assert!(a.kind == ToolKind::Shell && a.command == "/bin/zsh -lc 'ls -la'" && a.summary == "ls -la", "{a:?}");
}

#[test]
fn agents_table() {
    let names: Vec<&str> = AGENTS.iter().map(|a| a.name.as_str()).collect();
    for n in ["gemini", "antigravity", "cursor", "copilot", "opencode", "qwen", "goose", "deepseek", "grok"] {
        assert!(names.contains(&n), "{n} missing from {names:?}");
    }
    assert_eq!(providers("").len(), AGENTS.len());
    assert!(AGENTS.iter().find(|a| a.name == "deepseek").is_some_and(|a| a.dsh_presets));
}

// ---- sessions against fakeacp ----

/// `TestTurnsToolsAndLoad`.
#[tokio::test]
async fn turns_tools_and_load() {
    let f = fixture(&[]);
    let mut s =
        f.start("say hello world\nwrite sub/a.txt hi\nshell echo from-shell\nread sub/a.txt", "", "").await.unwrap();
    let (evs, done) = s.collect().await;
    let refs = of(&evs, EventKind::Ref);
    assert!(refs.len() == 1 && refs[0].r#ref.starts_with("fake-"), "refs: {refs:?}");
    let r#ref = refs[0].r#ref.clone();
    let msgs = of(&evs, EventKind::AgentMessage);
    assert!(msgs.len() == 1 && msgs[0].text == "hello world", "chunks must merge into one message: {msgs:?}");
    let calls = of(&evs, EventKind::ToolCall);
    assert!(
        calls.len() == 3
            && calls[0].tool_kind == ToolKind::Edit
            && calls[1].tool_kind == ToolKind::Shell
            && calls[2].tool_kind == ToolKind::Read
            && calls[0].decision.as_ref().is_some_and(|d| d.allow)
            && calls[0].summary == "Write sub/a.txt",
        "tool calls: {calls:?}"
    );
    let g = f.rec.calls();
    let a = format!("{}/sub/a.txt", f.dir);
    assert!(
        g.len() == 3 && g[0].paths[0] == a && g[1].command == "echo from-shell" && g[2].paths[0] == a,
        "gate: {g:?}"
    );
    let results = of(&evs, EventKind::ToolResult);
    assert!(
        results.len() == 3
            && !results[0].is_error
            && results[1].summary.contains("from-shell")
            && results[2].summary == "hi\n",
        "results: {results:?}"
    );
    assert!(
        !done.is_error
            && done.text == "hello world"
            && done.usage.input_tokens == 105
            && done.usage.output_tokens == 20,
        "turn: {done:?}"
    );
    assert_eq!(std::fs::read_to_string(&a).unwrap(), "hi\n");

    s.send("history").await;
    assert_eq!(s.collect().await.1.text, "history: 2 turns");
    s.close().await;
    s.s.done().wait().await;

    // A new process loads the session; the replayed history is not
    // reported again.
    let mut s = f.start("history", &r#ref, "").await.unwrap();
    let (evs, done) = s.collect().await;
    assert!(
        done.text == "history: 3 turns"
            && of(&evs, EventKind::ToolCall).is_empty()
            && of(&evs, EventKind::AgentMessage).len() == 1,
        "after load: {evs:?}"
    );
    let r = of(&evs, EventKind::Ref);
    assert!(r.len() == 1 && r[0].r#ref == r#ref, "ref after load: {r:?}");
    s.close().await;
}

/// `TestDraftsAddUpToMessage`.
#[tokio::test]
async fn drafts_add_up_to_message() {
    let f = fixture(&[]);
    let mut s = f.start("stream Hello, world\\nand more\nshell echo x", "", "").await.unwrap();
    let (evs, _) = s.collect().await;
    let drafts: String = of(&evs, EventKind::AgentDraft).iter().map(|e| e.text.as_str()).collect();
    let msgs = of(&evs, EventKind::AgentMessage);
    assert!(
        of(&evs, EventKind::AgentDraft).len() >= 2
            && drafts == "Hello, world\nand more"
            && msgs.len() == 1
            && msgs[0].text == drafts,
        "drafts {drafts:?}, messages {msgs:?}"
    );
    s.close().await;
}

/// `TestResumeModes`.
#[tokio::test]
async fn resume_modes() {
    let f = fixture(&["FAKE_ACP_RESUME=resume"]);
    let mut s = f.start("say one", "", "").await.unwrap();
    let r#ref = of(&s.collect().await.0, EventKind::Ref)[0].r#ref.clone();
    s.close().await;
    let mut s = f.start("history", &r#ref, "").await.unwrap();
    assert_eq!(s.collect().await.1.text, "history: 2 turns");
    s.close().await;
    let err = f.start("history", "fake-missing", "").await.err().expect("an unknown session");
    assert!(
        err.to_string().contains("session/resume") && kind(&err) == FailureKind::FAILURE_KIND_RESUME_REJECTED,
        "unknown session must be a refused resume: {err}"
    );
    let mut f2 = fixture(&["FAKE_ACP_RESUME=none"]);
    f2.env = environ();
    f2.env.extend([format!("FAKE_ACP_STATE={}", f.state), "FAKE_ACP_RESUME=none".into()]);
    let err = f2.start("history", &r#ref, "").await.err().expect("no resume");
    assert!(
        err.to_string().contains("cannot resume") && kind(&err) == FailureKind::FAILURE_KIND_RESUME_REJECTED,
        "agent without resume: {err}"
    );
}

/// `TestGateDenies`.
#[tokio::test]
async fn gate_denies() {
    let f = fixture(&[]);
    f.rec.deny.store(true, Ordering::SeqCst);
    let mut s = f.start("write a.txt nope\nsay after", "", "").await.unwrap();
    let (evs, done) = s.collect().await;
    let calls = of(&evs, EventKind::ToolCall);
    assert!(
        calls.len() == 1 && calls[0].decision.as_ref().is_some_and(|d| !d.allow && d.reason == "denied by test"),
        "calls: {calls:?}"
    );
    let r = of(&evs, EventKind::ToolResult);
    assert!(r.len() == 1 && r[0].is_error, "results: {r:?}");
    assert!(!Path::new(&f.dir).join("a.txt").exists(), "denied write happened");
    assert!(!done.is_error && done.text == "after", "turn: {done:?}");
    s.close().await;
}

/// `TestNeverAllowAlways`.
#[tokio::test]
async fn never_allow_always() {
    let f = fixture(&["FAKE_ACP_ALLOW_ALWAYS_ONLY=1"]);
    let mut s = f.start("write a.txt x", "", "").await.unwrap();
    s.collect().await;
    assert!(!Path::new(&f.dir).join("a.txt").exists(), "write went through an allow_always option");
    s.close().await;
}

/// `TestAuthAndModel`.
#[tokio::test]
async fn auth_and_model() {
    let mut f = fixture(&["FAKE_ACP_AUTH=cursor_login", "FAKE_ACP_MODELS=m1"]);
    let err = f.start("say x", "", "").await.err().expect("no authenticate");
    assert!(
        err.to_string().contains("Authentication required") && kind(&err) == FailureKind::FAILURE_KIND_AUTH,
        "without authenticate: {err}"
    );
    f.p.agent.auth = vec!["cursor_login".into()];
    let mut s = f.start("say x", "", "m1").await.unwrap();
    s.collect().await;
    s.close().await;
    let err = f.start("say x", "", "m2").await.err().expect("an unknown model");
    assert!(
        err.to_string().contains(r#"model "m2""#) && kind(&err) == FailureKind::FAILURE_KIND_MODEL_UNAVAILABLE,
        "unknown model must fail the start: {err}"
    );
}

/// `TestModelConfigOption`.
#[tokio::test]
async fn model_config_option() {
    let f = fixture(&["FAKE_ACP_CONFIG=1", "FAKE_ACP_MODELS=small,large"]);
    let mut s = f.start("say x", "", "large").await.unwrap();
    s.collect().await;
    s.close().await;
    let err = f.start("say x", "", "huge").await.err().expect("an unknown model");
    assert!(err.to_string().contains("available: small, large"), "unknown model: {err}");
}

/// `TestSessionConfigOptions`.
#[tokio::test]
async fn session_config_options() {
    let f = fixture(&[
        "FAKE_ACP_CONFIG=1",
        "FAKE_ACP_MODELS=small,large",
        "FAKE_ACP_EFFORTS=small=low;large=low|high",
        "FAKE_ACP_MODES=ask,code",
    ]);
    let run = |model: &str, effort: &str, mode: &str| {
        let mut spec = f.spec("config");
        (spec.model, spec.effort, spec.mode) = (model.into(), effort.into(), mode.into());
        let f = &f;
        async move {
            let mut s = f.run(spec).await.unwrap();
            let (evs, done) = s.collect().await;
            s.close().await;
            (of(&evs, EventKind::Ref)[0].clone(), done.text)
        }
    };
    let (r, ran) = run("", "", "").await;
    let mut want = Offers {
        models: vec![model("small", "small", "Models", Some(&["low"])), model("large", "large", "Models", None)],
        modes: vec![
            Mode { id: "ask".into(), name: "Mode ask".into() },
            Mode { id: "code".into(), name: "Mode code".into() },
        ],
        own: Settings { model: "small".into(), mode: "ask".into(), ..Default::default() },
    };
    assert!(
        r.offers.as_ref() == Some(&want) && r.model == "small" && r.effort.is_empty() && ran == "config: small  ask",
        "unset: {r:?}, ran {ran:?}"
    );
    let (r, ran) = run("large", "high", "code").await;
    want.models[1].efforts = Some(vec!["low".into(), "high".into()]);
    assert!(
        r.offers.as_ref() == Some(&want)
            && r.model == "large"
            && r.effort == "high"
            && ran == "config: large high code",
        "set: {r:?}, ran {ran:?}"
    );
    for (model, effort, mode, want, k) in [
        (
            "small",
            "high",
            "",
            r#"reasoning effort "high": not offered by the agent (available: low)"#,
            FailureKind::FAILURE_KIND_INVALID_REQUEST,
        ),
        (
            "",
            "",
            "yolo",
            r#"mode "yolo": not offered by the agent (available: ask, code)"#,
            FailureKind::FAILURE_KIND_INVALID_REQUEST,
        ),
        (
            "huge",
            "",
            "",
            r#"model "huge": not offered by the agent (available: small, large)"#,
            FailureKind::FAILURE_KIND_MODEL_UNAVAILABLE,
        ),
    ] {
        let mut spec = f.spec("config");
        (spec.model, spec.effort, spec.mode, spec.gate) = (model.into(), effort.into(), mode.into(), None);
        let err = f.run(spec).await.err().expect("refused");
        assert!(err.to_string().contains(want) && kind(&err) == k, "{model}/{effort}/{mode}: {err}");
    }
}

/// `TestSessionModes`.
#[tokio::test]
async fn session_modes() {
    let f = fixture(&["FAKE_ACP_MODES=default,plan", "FAKE_ACP_MODELS=m1"]);
    let mut spec = f.spec("config");
    (spec.mode, spec.model, spec.gate) = ("plan".into(), "m1".into(), None);
    let mut s = f.run(spec).await.unwrap();
    let (evs, done) = s.collect().await;
    s.close().await;
    let r = of(&evs, EventKind::Ref)[0].clone();
    let o = r.offers.clone().unwrap_or_default();
    assert!(
        r.offers.is_some()
            && o.models.is_empty()
            && o.modes
                == [
                    Mode { id: "default".into(), name: "Mode default".into() },
                    Mode { id: "plan".into(), name: "Mode plan".into() }
                ]
            && o.own == Settings { mode: "default".into(), ..Default::default() }
            && done.text == "config: m1  plan",
        "offers {:?}, ran {:?}",
        r.offers,
        done.text
    );
    let mut spec = f.spec("config");
    (spec.effort, spec.gate) = ("high".into(), None);
    let err = f.run(spec).await.err().expect("an effort it cannot take");
    assert!(err.to_string().contains(r#"reasoning effort "high": the agent offers no choice of it"#), "{err}");
    let mut spec = f.spec("config");
    (spec.mode, spec.resume_ref, spec.gate) = ("plan".into(), r.r#ref.clone(), None);
    let mut s = f.run(spec).await.unwrap();
    let (evs, done) = s.collect().await;
    s.close().await;
    let r2 = of(&evs, EventKind::Ref)[0].clone();
    assert!(r2.offers.is_none() && done.text == "config:   plan", "resumed: {r2:?}, ran {:?}", done.text);
}

/// `TestCloseSession`.
#[tokio::test]
async fn close_session() {
    for closes in [true, false] {
        let f = fixture(if closes { &["FAKE_ACP_CLOSE=1"] } else { &[] });
        let mut s = f.start("say waiting\nsleep 30s", "", "").await.unwrap();
        while let Some(e) = s.ev.recv().await {
            if e.kind == EventKind::AgentMessage || e.kind == EventKind::AgentDraft {
                break;
            }
        }
        let started = Instant::now();
        s.close().await;
        assert!(started.elapsed() < Duration::from_secs(5), "close took {:?}", started.elapsed());
        let b = std::fs::read_to_string(Path::new(&f.state).join("closed.log")).unwrap_or_default();
        let id = s.acp().session_id();
        assert_eq!(closes, b.trim() == id, "session/close {closes}: closed.log {b:?}, session {id}");
    }
}

/// `TestInterruptAndFailure`.
#[tokio::test]
async fn interrupt_and_failure() {
    let f = fixture(&[]);
    let mut s = f.start("say waiting\nsleep 30s\nsay never", "", "").await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    s.s.interrupt().await.unwrap();
    let (_, done) = s.collect().await;
    assert!(done.is_error && done.text == "interrupted", "interrupted turn: {done:?}");
    s.send("fail model overloaded").await;
    let (_, done) = s.collect().await;
    assert!(
        done.is_error
            && done.text.contains("model overloaded")
            && done.failure.as_ref().is_some_and(|f| f.kind == FailureKind::FAILURE_KIND_RATE_LIMIT),
        "failed turn: {done:?}"
    );
    s.send("say still alive").await;
    let (_, done) = s.collect().await;
    assert!(!done.is_error && done.text == "still alive", "turn after failure: {done:?}");
    s.close().await;
}

/// `TestPromptAuthRequired`.
#[tokio::test]
async fn prompt_auth_required() {
    let f = fixture(&[]);
    let mut s = f.start("fail-code -32000 please sign in again", "", "").await.unwrap();
    let (_, done) = s.collect().await;
    assert!(done.failure.as_ref().is_some_and(|f| f.kind == FailureKind::FAILURE_KIND_AUTH), "turn: {done:?}");
    s.close().await;
}

/// `TestPromptQuotaExceeded`.
#[tokio::test]
async fn prompt_quota_exceeded() {
    let f = fixture(&[]);
    let mut s = f.start("quota 2h the 5-hour limit is used up", "", "").await.unwrap();
    let (_, done) = s.collect().await;
    let fl = done.failure.clone().unwrap_or_default();
    assert!(done.is_error && fl.kind == FailureKind::FAILURE_KIND_QUOTA, "turn: {done:?}");
    assert!(
        fl.retry_after >= Duration::from_secs(7140) && fl.retry_after <= Duration::from_secs(7201),
        "retry after {:?}, want about 2h",
        fl.retry_after
    );
    s.send("quota - Quota exceeded").await;
    let (_, done) = s.collect().await;
    let fl = done.failure.clone().unwrap_or_default();
    assert!(fl.kind == FailureKind::FAILURE_KIND_QUOTA && fl.retry_after.is_zero(), "without a reset time: {done:?}");
    s.close().await;
}

/// `TestDiscover`.
#[tokio::test]
async fn discover() {
    let mut p = fake_provider(fake_bin());
    p.agent.args.clear();
    let state = tmp();
    p.agent.env = vec![format!("FAKE_ACP_STATE={}", real(&state))];
    let info = p.discover(Check::default()).await;
    assert!(info.available && info.version == "1.2.3", "info: {info:?}");
    let path = tmp();
    let p = Provider::new(
        Agent { name: "nope".into(), command: "aide-no-such-agent".into(), ..Default::default() },
        &real(&path),
    );
    let info = p.discover(Check::default()).await;
    assert!(!info.available && info.detail.contains("not found"), "missing agent: {info:?}");
}

/// `TestDiscoverByHandshake`.
#[tokio::test]
async fn discover_by_handshake() {
    let (logs, bins, state) = (tmp(), tmp(), tmp());
    let log = format!("{}/methods", real(&logs));
    let bin = format!("{}/fakeacp", real(&bins));
    install(&bin);
    let env = [
        format!("FAKE_ACP_LOG={log}"),
        "FAKE_ACP_NO_VERSION_FLAG=1".to_string(),
        format!("FAKE_ACP_STATE={}", real(&state)),
    ];
    let out = std::process::Command::new(&bin)
        .arg("--version")
        .envs(env.iter().filter_map(|e| e.split_once('=')))
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success() && text.contains("Unknown command line flag"),
        "the stand-in takes --version: {text}"
    );
    let mut p = fake_provider(bin.clone());
    p.agent.args.clear();
    p.agent.env = env.to_vec();
    let handshakes = || std::fs::read_to_string(&log).unwrap_or_default().matches("initialize").count();
    let info = p.discover(Check::default()).await;
    assert!(
        info.available && info.version == "1.2.3" && info.problem == crate::Problem::None,
        "found by its handshake: {info:?}"
    );
    let info = p.discover(Check::default()).await;
    assert!(
        info.available && info.version == "1.2.3" && handshakes() == 1,
        "a passive check keeps it: {info:?}, {}",
        handshakes()
    );
    let info = p.discover(Check::default().on_purpose()).await;
    assert!(info.available && handshakes() == 2, "on purpose, asked again: {info:?}, {}", handshakes());
    let later = SystemTime::now() + Duration::from_secs(60);
    std::fs::File::options().write(true).open(&bin).unwrap().set_modified(later).unwrap(); // another program in its place
    let info = p.discover(Check::default()).await;
    assert!(info.available && handshakes() == 3, "a changed file, asked again: {info:?}, {}", handshakes());

    let dir = tmp();
    let script = |name: &str, body: &str| {
        use std::os::unix::fs::PermissionsExt;
        let path = format!("{}/{name}", real(&dir));
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    };
    let broken = Provider {
        agent: Agent { name: "fake".into(), command: "broken".into(), ..Default::default() },
        binary: script("broken", "echo 'cannot open its library' >&2; exit 3"),
        ..Default::default()
    };
    let info = broken.discover(Check::default()).await;
    assert!(
        !info.available && info.problem == crate::Problem::Failed && info.detail.contains("cannot open its library"),
        "one that does not start: {info:?}"
    );
    let silent = Provider {
        agent: Agent { name: "fake".into(), command: "silent".into(), ..Default::default() },
        binary: script("silent", "exec sleep 30"),
        ..Default::default()
    };
    let info = silent.discover(Check::default().within(Duration::from_secs(2))).await;
    assert!(!info.available && info.problem == crate::Problem::TimedOut, "one that does not answer: {info:?}");
}

/// `TestImagesOnlyWhenTheAgentTakesThem`.
#[tokio::test]
async fn images_only_when_the_agent_takes_them() {
    let d = tmp();
    let img = format!("{}/a.png", real(&d));
    std::fs::write(&img, b"\x89PNG\r\n\x1a\nfake").unwrap();
    for (env, want) in [("FAKE_ACP_IMAGES=1", "images: image/png"), ("FAKE_ACP_IMAGES=0", "images: ")] {
        let f = fixture(&[env]);
        let mut spec = f.spec("images");
        spec.images = vec![Image { path: img.clone(), media_type: "image/png".into() }];
        let mut s = f.run(spec).await.unwrap();
        let (_, done) = s.collect().await;
        assert_eq!(done.text, want, "{env}: {done:?}");
        s.close().await;
    }
}

/// `TestFilesGoAsLinks`.
#[tokio::test]
async fn files_go_as_links() {
    let d = tmp();
    let dir = real(&d);
    let write = |name: &str, data: &[u8]| {
        let p = format!("{dir}/{name}");
        std::fs::write(&p, data).unwrap();
        p
    };
    let (png, txt, wav): (&[u8], &[u8], &[u8]) = (b"\x89PNG\r\n\x1a\nfake", b"the secret is 42\n", b"RIFF....WAVEfmt ");
    let (img, notes, voice) = (write("a.png", png), write("notes.txt", txt), write("voice.wav", wav));
    for (env, want) in [
        (
            "FAKE_ACP_IMAGES=1",
            format!(
                "files: image image/png {}; link notes.txt text/plain {}; link voice.wav audio/wav {}",
                sha12(png),
                sha12(txt),
                sha12(wav)
            ),
        ),
        (
            "FAKE_ACP_AUDIO=1",
            format!(
                "files: link notes.txt text/plain {}; audio audio/wav {}; link a.png image/png {}",
                sha12(txt),
                sha12(wav),
                sha12(png)
            ),
        ),
    ] {
        let f = fixture(&[env]);
        let mut spec = f.spec(&format!("files\n- {img} (image/png, 12 bytes{})", crate::SHOWN_AS_IMAGE));
        spec.images = vec![Image { path: img.clone(), media_type: "image/png".into() }];
        spec.files = vec![
            File { path: notes.clone(), name: "notes.txt".into(), media_type: "text/plain".into(), size: 17 },
            File { path: voice.clone(), name: "voice.wav".into(), media_type: "audio/wav".into(), size: 16 },
        ];
        let mut s = f.run(spec).await.unwrap();
        let (_, done) = s.collect().await;
        assert_eq!(done.text, want, "{env}");
        s.close().await;
    }
}

/// `TestElicitationForm`.
#[tokio::test]
async fn elicitation_form() {
    let answer = |item: &str, selected: &[&str], text: &str| Answer {
        item_id: item.into(),
        selected: selected.iter().map(|s| s.to_string()).collect(),
        text: text.into(),
    };
    for (reply, want) in [
        (
            Reply { answers: vec![answer("choice", &["Blue"], ""), answer("note", &[], "fast")], ..Default::default() },
            "answer: v-blue fast",
        ),
        (Reply { answers: vec![answer("choice", &["Red"], "")], ..Default::default() }, "answer: v-red <nil>"),
        (Reply { declined: true, message: "nobody".into(), ..Default::default() }, "declined: decline"),
    ] {
        let f = fixture(&[]);
        let mut s = f.start("ask Pick a color|Red,Blue", "", "").await.unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let e =
                tokio::time::timeout_at(deadline.into(), s.ev.recv()).await.expect("timed out").expect("events closed");
            match e.kind {
                EventKind::Question => {
                    let q = e.question.unwrap();
                    let it = &q.items;
                    assert!(
                        it.len() == 2
                            && it[0].id == "choice"
                            && it[0].options.len() == 2
                            && it[0].options[1].label == "Blue"
                            && it[0].text.starts_with("Pick a color")
                            && it[1].id == "note"
                            && it[1].allow_other
                            && !it[0].optional
                            && it[1].optional,
                        "question: {q:?}"
                    );
                    s.s.answer(&q.id, reply.clone()).await.unwrap();
                }
                EventKind::TurnCompleted => {
                    assert_eq!(e.text, want, "turn: {e:?}");
                    break;
                }
                _ => {}
            }
        }
        s.close().await;
    }
}

/// `TestCheckWaitsForAColdStart`: the bound scaled down through the
/// check's own deadline (the process's environment is every test's).
#[tokio::test]
async fn check_waits_for_a_cold_start() {
    assert!(
        check_timeout() >= Duration::from_secs(40),
        "a check waits {:?}: a cold start takes up to 20 s",
        check_timeout()
    );
    let (d, state) = (tmp(), tmp());
    let start = format!("{}/start", real(&d));
    let mut p = fake_provider(fake_bin());
    p.agent.args.clear();
    p.agent.env = vec![format!("FAKE_ACP_START={start}"), format!("FAKE_ACP_STATE={}", real(&state))];
    let check = || Check::default().on_purpose().within(Duration::from_secs(2));
    std::fs::write(&start, "sleep 1s").unwrap();
    let info = p.discover(check()).await;
    assert!(info.available, "a cold start within the bound: {info:?}");
    std::fs::write(&start, "sleep 5s").unwrap();
    let info = p.discover(check()).await;
    assert!(
        !info.available
            && info.problem == crate::Problem::TimedOut
            && info.detail == "no answer to ACP's handshake within 2s",
        "one past it: {info:?}"
    );
    std::fs::write(&start, "fail cannot open its database").unwrap();
    let info = p.discover(Check::default()).await;
    assert!(
        !info.available && info.problem == crate::Problem::Failed && info.detail.contains("cannot open its database"),
        "one that ends before answering: {info:?}"
    );
}

/// `TestSessionForkAndFallback`.
#[tokio::test]
async fn session_fork_and_fallback() {
    let f = fixture(&["FAKE_ACP_FORK=1"]);
    let mut s1 = f.start("say turn-one", "", "").await.unwrap();
    let src = of(&s1.collect().await.0, EventKind::Ref)[0].r#ref.clone();
    s1.close().await;

    let fork = |env: Vec<String>, from: String| {
        let mut spec = f.spec("history");
        (spec.fork_ref, spec.env) = (from, env);
        let f = &f;
        async move {
            let mut s = f.run(spec).await.unwrap();
            let (evs, done) = s.collect().await;
            s.close().await;
            (of(&evs, EventKind::Ref)[0].clone(), done.text)
        }
    };
    let (r, text) = fork(f.env.clone(), src.clone()).await;
    assert!(
        r.fork_native && !r.r#ref.is_empty() && r.r#ref != src && text == "history: 2 turns",
        "native fork: {r:?} {text}"
    );

    let mut s = f.start("history", &src, "").await.unwrap();
    let (_, done) = s.collect().await;
    s.close().await;
    assert_eq!(done.text, "history: 2 turns", "source session mutated");

    let mut no_cap = environ();
    no_cap.push(format!("FAKE_ACP_STATE={}", f.state));
    let (r, text) = fork(no_cap, src.clone()).await;
    assert!(!r.fork_native && text == "history: 1 turns", "unadvertised fork fallback: {r:?} {text}");

    let mut sub = f.start("say spawned subagent task", "", "").await.unwrap();
    let sub_ref = of(&sub.collect().await.0, EventKind::Ref)[0].r#ref.clone();
    sub.close().await;
    let (r, text) = fork(f.env.clone(), sub_ref).await;
    assert!(!r.fork_native && text == "history: 1 turns", "subagent fork error fallback: {r:?} {text}");

    let mut fail_env = f.env.clone();
    fail_env.push("FAKE_ACP_FORK_FAIL=1".into());
    let (r, text) = fork(fail_env, src).await;
    assert!(!r.fork_native && text == "history: 1 turns", "FAKE_ACP_FORK_FAIL fallback: {r:?} {text}");
}

/// `TestUsageCacheTimingAndThinking`.
#[tokio::test]
async fn usage_cache_timing_and_thinking() {
    let f = fixture(&[]);
    let mut s = f.start("sleep 20ms\nstream hello world\ntokens 200 40 80 15 12", "", "").await.unwrap();
    let u = s.collect().await.1.usage;
    assert!(
        u.input_tokens == 295
            && u.output_tokens == 40
            && u.cache_read_tokens == 80
            && u.cache_write_tokens == 15
            && u.thinking_tokens == 12
            && u.context_tokens == 295,
        "usage tokens: {u:?}"
    );
    assert!(u.ttft_ms > 0 && u.streaming_ms > 0, "timing: {u:?}");
    s.close().await;
}

/// `TestUsageContextWindowFromAgent`.
#[tokio::test]
async fn usage_context_window_from_agent() {
    let f = fixture(&[]);
    let mut s = f.start("stream hello", "", "").await.unwrap();
    assert_eq!(s.collect().await.1.usage.context_window, 0);
    s.send("context-size 1048576\nstream hello").await;
    assert_eq!(s.collect().await.1.usage.context_window, 1048576);
    s.send("stream again").await;
    assert_eq!(s.collect().await.1.usage.context_window, 1048576, "kept for a later turn that says none");
    s.close().await;
}

/// `TestSetModelWhileItRuns`.
#[tokio::test]
async fn set_model_while_it_runs() {
    for (name, effort, runs, env) in [
        ("set_model", "", "config: large", vec!["FAKE_ACP_MODELS=small,large"]),
        (
            "options",
            "high",
            "config: large high",
            vec!["FAKE_ACP_CONFIG=1", "FAKE_ACP_MODELS=small,large", "FAKE_ACP_EFFORTS=small=low;large=low|high"],
        ),
    ] {
        let f = fixture(&env);
        let mut s = f.start("config", "", "small").await.unwrap();
        let (_, done) = s.collect().await;
        assert!(done.text.starts_with("config: small"), "{name}: first turn: {done:?}");
        let m = s.s.as_model_setter().expect("a model setter");
        assert!(m.set_model("huge").await.is_err(), "{name}: a model it does not offer was taken");
        let efforts = m.set_model("large").await.unwrap_or_else(|e| panic!("{name}: set model: {e}"));
        let want = if name == "options" { "low,high" } else { "" };
        assert_eq!(efforts.unwrap_or_default().join(","), want, "{name}: efforts");
        if effort.is_empty() {
            assert!(m.set_effort("high").await.is_err(), "{name}: an effort from an agent without any");
        } else {
            assert!(m.set_effort("extreme").await.is_err(), "{name}: an effort it does not offer");
            m.set_effort(effort).await.unwrap();
        }
        s.send("config\nhistory").await;
        let (_, done) = s.collect().await;
        assert!(done.text.contains(runs) && done.text.contains("history: 2 turns"), "{name}: next turn: {done:?}");
        s.close().await;
    }
}

/// `TestHandshake`.
#[tokio::test]
async fn handshake() {
    let (dir, state) = (tmp(), tmp());
    let bin = fake_bin();
    let p = Provider {
        agent: Agent {
            name: "mine".into(),
            command: bin.clone(),
            custom: true,
            env: vec![format!("FAKE_ACP_STATE={}", real(&state))],
            ..Default::default()
        },
        ..Default::default()
    };
    let g = p.handshake(&Check::default(), &environ(), &real(&dir)).await.unwrap();
    assert!(g.session && g.title == "Fake ACP" && g.version == "1.2.3", "handshake: {g:?}");
    let info = p.discover(Check::default()).await;
    assert!(info.available && info.version == "1.2.3" && info.binary == bin, "discover: {info:?}");
}

/// `TestHandshakeAuth`.
#[tokio::test]
async fn handshake_auth() {
    let state = tmp();
    let mut env = environ();
    env.extend(["FAKE_ACP_AUTH=login".to_string(), format!("FAKE_ACP_STATE={}", real(&state))]);
    let mut p = Provider {
        agent: Agent { name: "mine".into(), command: fake_bin(), custom: true, ..Default::default() },
        ..Default::default()
    };
    let (d1, d2) = (tmp(), tmp());
    // Its session needs a sign-in it was not told how to do; the methods
    // it offers are said (Go returns them beside the error; here by a
    // handshake without a session).
    let err = p.handshake(&Check::default(), &env, &real(&d1)).await.expect_err("not signed in");
    assert!(err.to_string().contains("Authentication required"), "{err}");
    let g = p.handshake(&Check::default(), &env, "").await.unwrap();
    assert_eq!(g.auth.join(","), "other,login", "auth methods: {g:?}");
    p.agent.auth = vec!["login".into()];
    let g = p.handshake(&Check::default(), &env, &real(&d2)).await.unwrap();
    assert!(g.session, "signed in: {g:?}");
}

/// `TestHandshakeFails`.
#[tokio::test]
async fn handshake_fails() {
    use std::os::unix::fs::PermissionsExt;
    let path = tmp();
    let p = Provider::new(
        Agent { name: "mine".into(), command: "aide-no-such-agent".into(), custom: true, ..Default::default() },
        &real(&path),
    );
    let d = tmp();
    let err = p.handshake(&Check::default(), &environ(), &real(&d)).await.expect_err("missing");
    assert!(err.to_string().contains("aide-no-such-agent not found"), "missing: {err}");
    let info = p.discover(Check::default()).await;
    assert!(!info.available && info.detail.contains("not found"), "discover missing: {info:?}");
    let bin = tmp();
    let mk = |name: &str, body: &str| {
        let path = format!("{}/{name}", real(&bin));
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    };
    let quits = mk("quits", "#!/bin/sh\necho 'unknown option: --acp' >&2\nexit 2\n");
    let p = Provider {
        agent: Agent {
            name: "mine".into(),
            command: quits,
            args: vec!["--acp".into()],
            custom: true,
            ..Default::default()
        },
        ..Default::default()
    };
    let err = p.handshake(&Check::default(), &environ(), &real(&d)).await.expect_err("quits");
    assert!(
        err.to_string().contains("initialize: it ended before answering (exit status 2: unknown option: --acp)"),
        "quits: {err}"
    );
    let silent = mk("silent", "#!/bin/sh\nexec sleep 60\n");
    let p = Provider {
        agent: Agent { name: "mine".into(), command: silent, custom: true, ..Default::default() },
        ..Default::default()
    };
    let err = p
        .handshake(&Check::default().within(Duration::from_millis(500)), &environ(), &real(&d))
        .await
        .expect_err("silent");
    assert!(err.to_string().contains("initialize: no answer in time"), "silent: {err}");
}

/// `TestCustomDir`.
#[tokio::test]
async fn custom_dir() {
    use std::os::unix::fs::PermissionsExt;
    let (home_d, state) = (tmp(), tmp());
    let home = real(&home_d);
    std::fs::create_dir_all(format!("{home}/bin")).unwrap();
    install(&format!("{home}/bin/agent"));
    std::fs::set_permissions(format!("{home}/bin/agent"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut f = fixture(&[]);
    f.p = Provider {
        agent: Agent {
            name: "mine".into(),
            command: "bin/agent".into(),
            custom: true,
            dir: home.clone(),
            env: vec![format!("FAKE_ACP_STATE={}", real(&state)), "MINE_TOKEN=s3".into()],
            ..Default::default()
        },
        ..Default::default()
    };
    let mut s = f.start("cwd\nenv MINE_TOKEN", "", "").await.unwrap();
    let (evs, _) = s.collect().await;
    let msgs = of(&evs, EventKind::AgentMessage);
    let want = format!("cwd: {} {home}env: MINE_TOKEN=s3", f.dir);
    assert!(msgs.len() == 1 && msgs[0].text == want, "messages: {msgs:?}, want {want:?}");
    s.close().await;
}

/// `TestProtocolVersionAndCapabilities`.
#[tokio::test]
async fn protocol_version_and_capabilities() {
    let st = tmp();
    let state = format!("FAKE_ACP_STATE={}", real(&st));
    let custom = |env: &[&str]| Provider {
        agent: Agent {
            name: "mine".into(),
            command: fake_bin(),
            custom: true,
            env: std::iter::once(state.clone()).chain(env.iter().map(|e| e.to_string())).collect(),
            ..Default::default()
        },
        ..Default::default()
    };
    let d = tmp();
    let err =
        custom(&["FAKE_ACP_PROTOCOL=2"]).handshake(&Check::default(), &environ(), &real(&d)).await.expect_err("v2");
    assert!(err.to_string().contains("ACP protocol version 2, and Aide only version 1"), "v2-only agent: {err}");
    let f = fixture(&["FAKE_ACP_PROTOCOL=2"]);
    let err = f.start("say hi", "", "").await.err().expect("v2 session");
    assert!(err.to_string().contains("protocol version 2"), "v2-only agent session: {err}");
    let g = custom(&[]).handshake(&Check::default(), &environ(), "").await.unwrap();
    assert_eq!(g.protocol_version, 1);
    let c = &g.capabilities;
    assert!(
        !c.fork && !c.select_effort && !c.select_mode && c.rollback && c.select_model,
        "capabilities without fork: {c:?}"
    );
    let g = custom(&["FAKE_ACP_FORK=1"]).handshake(&Check::default(), &environ(), "").await.unwrap();
    assert!(g.capabilities.fork, "capabilities with fork advertised: {g:?}");
    let f = fixture(&["FAKE_ACP_CONFIG=1", "FAKE_ACP_MODELS=m1", "FAKE_ACP_EFFORTS=m1=low|high"]);
    let mut s = f.start("say hi", "", "").await.unwrap();
    s.collect().await;
    s.close().await;
    let (c, v) = f.p.observed_capabilities().expect("observed after a session");
    assert!(v == 1 && c.select_effort && c.select_mode, "observed after a session: {c:?} v{v}");
}

/// `TestStreamedFailureBanner`.
#[tokio::test]
async fn streamed_failure_banner() {
    let f = fixture(&[]);
    let said = |evs: &[Event]| -> String {
        evs.iter()
            .filter(|e| e.kind == EventKind::AgentDraft || e.kind == EventKind::AgentMessage)
            .map(|e| e.text.as_str())
            .collect()
    };
    let run = |prompt: String| {
        let f = &f;
        async move {
            let mut s = f.start(&prompt, "", "").await.unwrap();
            let r = s.collect().await;
            s.close().await;
            r
        }
    };
    let network = "⚠ There was a network issue connecting to the server, please try again.";
    let traffic = "⚠ Our servers are experiencing high traffic right now, please try again in a minute.";
    let (evs, done) = run(format!("write a.txt hi\nstream {network}")).await;
    assert!(
        done.is_error && done.failure.as_ref().is_some_and(|f| f.kind == FailureKind::FAILURE_KIND_NETWORK),
        "banner turn: {done:?}"
    );
    assert!(!said(&evs).contains('⚠') && !of(&evs, EventKind::ToolCall).is_empty(), "shown {:?}", said(&evs));
    let (evs, done) = run(format!("say {traffic}")).await;
    let fl = done.failure.clone().unwrap_or_default();
    assert!(
        done.is_error
            && fl.kind == FailureKind::FAILURE_KIND_RATE_LIMIT
            && fl.retry_after == Duration::from_secs(60)
            && !said(&evs).contains('⚠'),
        "traffic: {done:?} shown {:?}",
        said(&evs)
    );
    let (evs, done) = run(r"stream Usage Limit Reached\n\nYou have reached your current quota for this period. Your limit will reset in 2 hours, 5 minutes.".into()).await;
    let fl = done.failure.clone().unwrap_or_default();
    assert!(
        done.is_error
            && fl.kind == FailureKind::FAILURE_KIND_QUOTA
            && fl.retry_after == Duration::from_secs(125 * 60)
            && said(&evs).is_empty(),
        "usage limit: {done:?} shown {:?}",
        said(&evs)
    );
    let (evs, done) = run(r"stream Usage is fine:\nnothing to worry about".into()).await;
    assert!(!done.is_error && said(&evs).contains("Usage is fine:"), "a reply that starts like it: {done:?}");
    let (evs, done) = run(r"stream ⚠ careful:\nthis is fine".into()).await;
    assert!(!done.is_error && said(&evs).contains("⚠ careful:"), "a ⚠ line that goes on: {done:?}");
}

/// Answers each permission question with label; the turn's events, its
/// questions and its end.
async fn answering(s: &mut Run, label: &str) -> (Vec<Event>, Vec<crate::Question>, Event) {
    let deadline = Instant::now() + Duration::from_secs(30);
    let (mut events, mut questions) = (Vec::new(), Vec::new());
    loop {
        let e = tokio::time::timeout_at(deadline.into(), s.ev.recv())
            .await
            .unwrap_or_else(|_| panic!("timed out; events={events:?}"))
            .unwrap_or_else(|| panic!("events closed early: {:?}", s.s.err()));
        events.push(e.clone());
        if let Some(q) = e.question.as_ref().filter(|_| e.kind == EventKind::Question) {
            questions.push(q.clone());
            let reply = Reply {
                answers: vec![Answer {
                    item_id: q.items[0].id.clone(),
                    selected: vec![label.into()],
                    ..Default::default()
                }],
                ..Default::default()
            };
            s.s.answer(&q.id, reply).await.unwrap();
        }
        if e.kind == EventKind::TurnCompleted {
            return (events, questions, e);
        }
    }
}

/// `TestAutoAllowOnceReadGitAndOwnerPrompt`.
#[tokio::test]
async fn auto_allow_once_read_git_and_owner_prompt() {
    let mut f = fixture(&["FAKE_ACP_REQUIRE_MODE=1", "FAKE_ACP_ASK_ALL=1"]);
    f.p.agent = agents::antigravity_agent("darwin");
    std::fs::write(Path::new(&f.dir).join("existing.txt"), "hello\n").unwrap();
    let run = |prompt: &str, label: &'static str| {
        let mut spec = f.spec(prompt);
        (spec.acp_auto_allow, spec.mode) = ("once".into(), crate::PRESET_WORKSPACE_WRITE.into());
        let f = &f;
        async move {
            let mut s = f.run(spec).await.unwrap();
            let r = answering(&mut s, label).await;
            s.close().await;
            r
        }
    };
    let script = [
        "read existing.txt",
        "search hello existing.txt",
        "shell git status",
        "shell ls existing.txt",
        "write created.txt approved",
        "say done",
    ]
    .join("\n");
    let (evs, qs, done) = run(&script, PERM_ALLOW_ONCE).await;
    assert!(!done.is_error && done.text == "done", "turn failed: {done:?}");
    assert_eq!(qs.len(), 1, "expected exactly 1 question (for write): {qs:?}");
    let calls = of(&evs, EventKind::ToolCall);
    assert_eq!(calls.len(), 5, "tool calls: {calls:?}");
    for (i, w) in [
        "auto-allow:read_workspace",
        "auto-allow:search_workspace",
        "auto-allow:git_readonly",
        "auto-allow:shell_readonly",
        "owner-allow",
    ]
    .iter()
    .enumerate()
    {
        assert!(
            calls[i].decision.as_ref().is_some_and(|d| d.allow && d.reason == *w),
            "call {i}: {:?}, want {w}",
            calls[i].decision
        );
    }
    assert_eq!(std::fs::read_to_string(Path::new(&f.dir).join("created.txt")).unwrap(), "approved\n");

    let (evs, qs, done) = run("read existing.txt\nwrite denied.txt nope\nsay after-deny", PERM_DENY).await;
    assert!(!done.is_error && done.text == "after-deny" && qs.len() == 1, "deny turn: {done:?} {}", qs.len());
    let calls = of(&evs, EventKind::ToolCall);
    let d: Vec<&Decision> = calls.iter().filter_map(|c| c.decision.as_ref()).collect();
    assert!(d.len() == 2 && d[0].allow && !d[1].allow && d[1].reason == "denied by owner", "deny calls: {calls:?}");
    assert!(!Path::new(&f.dir).join("denied.txt").exists(), "denied write must not create file");
}

/// `TestAutoAllowSessionMemoryDestructiveGuardAndInterrupt`.
#[tokio::test]
async fn auto_allow_session_memory_destructive_guard_and_interrupt() {
    let mut f = fixture(&["FAKE_ACP_REQUIRE_MODE=1", "FAKE_ACP_ASK_ALL=1"]);
    f.p.agent = agents::antigravity_agent("darwin");
    let mut spec = f.spec("write first.txt one\nwrite second.txt two\nshell rm -rf scratch-nonexistent\nsay finished");
    (spec.acp_auto_allow, spec.gate, spec.mode) = ("session".into(), None, crate::PRESET_WORKSPACE_WRITE.into());
    let mut s = f.run(spec).await.unwrap();
    let (mut calls, mut questions) = (Vec::new(), 0);
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let e =
            tokio::time::timeout_at(deadline.into(), s.ev.recv()).await.expect("timed out on turn 1").expect("events");
        match e.kind {
            EventKind::ToolCall => calls.push(e),
            EventKind::Question => {
                questions += 1;
                let q = e.question.unwrap();
                let labels: Vec<&str> = q.items[0].options.iter().map(|o| o.label.as_str()).collect();
                let choose = if questions == 1 {
                    assert!(
                        labels.contains(&PERM_ALLOW_SESSION),
                        "non-destructive edit missing session option: {labels:?}"
                    );
                    PERM_ALLOW_SESSION
                } else {
                    assert!(!labels.contains(&PERM_ALLOW_SESSION), "destructive rm offered session option: {labels:?}");
                    PERM_DENY
                };
                let reply = Reply {
                    answers: vec![Answer { item_id: "1".into(), selected: vec![choose.into()], ..Default::default() }],
                    ..Default::default()
                };
                s.s.answer(&q.id, reply).await.unwrap();
            }
            EventKind::TurnCompleted => {
                assert!(!e.is_error && e.text == "finished", "turn 1: {e:?}");
                break;
            }
            _ => {}
        }
    }
    assert!(questions == 2 && calls.len() == 3, "questions={questions} calls={calls:?}");
    let d: Vec<Decision> = calls.iter().map(|c| c.decision.clone().unwrap()).collect();
    assert!(
        d[0].reason == "owner-allow-session:edit_workspace"
            && d[1].reason == "session-allow:edit_workspace"
            && !d[2].allow
            && d[2].reason == "denied by owner",
        "decisions: {d:?}"
    );
    assert!(Path::new(&f.dir).join("second.txt").exists(), "second write did not run from session memory");

    let setter = s.s.as_auto_allow_setter().expect("an auto-allow setter");
    setter.set_auto_allow("off");
    setter.set_auto_allow("once");
    s.send("write third.txt three\nsleep 10s").await;
    loop {
        let e = tokio::time::timeout_at(deadline.into(), s.ev.recv())
            .await
            .expect("timed out on the interrupt")
            .expect("events");
        if e.kind == EventKind::Question {
            s.s.interrupt().await.unwrap();
        }
        if e.kind == EventKind::TurnCompleted {
            assert!(e.is_error && e.text == "interrupted", "expected interrupted turn, got: {e:?}");
            break;
        }
    }
    assert!(!Path::new(&f.dir).join("third.txt").exists(), "interrupted pending permission must not allow write");
    s.close().await;
}

/// `TestP02SetModeWhileAgentReportsToolCall`.
#[tokio::test]
async fn p02_set_mode_while_agent_reports_tool_call() {
    let f = fixture(&["FAKE_ACP_MODES=default,plan", "FAKE_ACP_MODE_TOOL=1"]);
    let mut spec = f.spec("say hi");
    (spec.mode, spec.acp_auto_allow) = ("default".into(), "once".into());
    let mut s = f.run(spec).await.unwrap();
    s.collect().await;
    let set = tokio::time::timeout(Duration::from_secs(5), s.s.as_mode_setter().unwrap().set_mode("plan")).await;
    assert!(matches!(set, Ok(Ok(()))), "SetMode: {set:?}");
    assert_eq!(s.acp().current_mode(), "plan");
    s.close().await;
}

/// `TestPL03ACPEventsKeptWhenAgentExitsBeforeRead`.
#[tokio::test]
async fn pl03_events_kept_when_agent_exits_before_read() {
    let f = fixture(&[]);
    let mut prompt: String = (0..200).map(|i| format!("read f{i}.txt\n")).collect();
    prompt += "crash";
    let mut s = f.start(&prompt, "", "").await.unwrap();
    tokio::time::timeout(Duration::from_secs(30), s.s.done().wait()).await.expect("the agent did not end");
    tokio::time::sleep(Duration::from_secs(3)).await; // the output drained meanwhile
    let (mut calls, mut last) = (0, Event::default());
    while let Some(e) = s.ev.recv().await {
        if e.kind == EventKind::ToolCall {
            calls += 1;
        }
        last = e;
    }
    assert!(
        calls == 200 && last.kind == EventKind::ToolResult && last.call_id == "call-200",
        "{calls} tool calls, last event {last:?}"
    );
}

/// `TestP01ACPStartEndsWithContextWhileWriteStuck`: a start given up
/// (here: its future dropped at a deadline) ends while the first prompt's
/// write is stuck, and its process goes.
#[tokio::test]
async fn p01_start_ends_while_write_stuck() {
    use std::os::unix::fs::PermissionsExt;
    let d = tmp();
    let dir = real(&d);
    let bin = format!("{dir}/agent");
    let script = "#!/bin/sh\nread l\n".to_string()
        + r#"echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{}}}'"#
        + "\nread l\n"
        + r#"echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1"}}'"#
        + "\nexec sleep 1000\n";
    std::fs::write(&bin, script).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let p = Provider {
        agent: Agent { name: "fake".into(), command: "fake".into(), ..Default::default() },
        binary: bin,
        ..Default::default()
    };
    let spec = StartSpec { work_dir: dir.clone(), prompt: "x".repeat(1 << 20), env: environ(), ..Default::default() };
    let started = Instant::now();
    let r = tokio::time::timeout(Duration::from_secs(1), start_with(&p, spec)).await;
    assert!(r.is_err(), "Start succeeded with its deadline passed");
    assert!(started.elapsed() < Duration::from_secs(15), "Start did not end with its deadline");
}

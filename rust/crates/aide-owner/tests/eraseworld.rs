//! Erasing everything from a Rust device (erase.go), cf. e2e
//! TestEraseEverything: on the Go relay, with a Go machine on its own and
//! a second Rust device of the owner's. What the erase would reach is
//! shown first; the order is signed and handed over; the machine acks and
//! erases itself, the second device erases itself when the relay refuses
//! it; the relay refuses the first with Go's words; FinishErase leaves it
//! an empty profile saying what was done. Also the contacts and the bot
//! directions, through the relay, before.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use aide_identity::pb::{BotDirection, Persona};
use aide_owner::{Config, Device};
use aide_proto::aide::local::v1::{
    DeletePersonaRequest, ListBotCommsRequest, LogInRequest, SavePersonaRequest, SetBotDirectionsRequest, SetupRequest,
    TalkToPersonaRequest,
};
use buffa::MessageField;
use connectrpc::ErrorCode;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

const ACCOUNT: &str = "owner";
const PASSWORD: &str = "correct horse battery";

/// What the Go relay says to a device of an owner who erased everything.
const ERASED: &str = "this relay no longer serves this device's owner (the owner erased everything)";

fn quiet(dir: &Path) -> Config {
    let mut cfg = Config::new(dir);
    cfg.log = Arc::new(|_, _, _| {});
    cfg
}

fn helper() -> &'static Path {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let bin = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("aide-owner-goerase");
        let st = Command::new("go")
            .current_dir(&repo)
            .args(["build", "-o"])
            .arg(&bin)
            .arg("./rust/crates/aide-owner/tests/testdata/goerase")
            .status()
            .expect("go build");
        assert!(st.success(), "go build of goerase failed");
        bin
    })
}

/// The Go relay, machine and device (testdata/goerase).
struct GoErase {
    child: Child,
    stdin: Option<ChildStdin>,
    out: BufReader<ChildStdout>,
    url: String,
    code: String,
}

impl GoErase {
    fn start() -> GoErase {
        let mut child = Command::new(helper()).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("goerase");
        let stdin = child.stdin.take();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        let v: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line:?}"));
        GoErase { child, stdin, out, url: v["url"].as_str().unwrap().into(), code: v["code"].as_str().unwrap().into() }
    }

    /// Asks off the async threads (the helper's answers can wait on the
    /// Rust owner, which runs on them).
    async fn ask(&mut self, c: Value) -> Value {
        tokio::task::block_in_place(|| {
            writeln!(self.stdin.as_mut().unwrap(), "{c}").unwrap();
            let mut line = String::new();
            self.out.read_line(&mut line).unwrap();
            serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line:?}"))
        })
    }
}

impl Drop for GoErase {
    fn drop(&mut self) {
        drop(self.stdin.take());
        let _ = self.child.wait();
    }
}

/// Waits up to 60 s for f to hold.
async fn eventually<F, Fut>(what: &str, mut f: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    for _ in 0..1200 {
        if f().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("not within 60 s: {what}");
}

/// A Rust device running, in a temporary directory.
struct Running {
    dev: Arc<Device>,
    stop: CancellationToken,
    done: tokio::task::JoinHandle<()>,
    dir: tempfile::TempDir,
}

impl Running {
    fn start() -> Running {
        let dir = tempfile::tempdir().unwrap();
        let dev = Device::open(quiet(dir.path())).unwrap();
        let stop = CancellationToken::new();
        let (d, s) = (dev.clone(), stop.clone());
        let done = tokio::spawn(async move { d.run(s).await });
        Running { dev, stop, done, dir }
    }

    fn profile_dir(&self, id: &str) -> PathBuf {
        self.dir.path().join("profiles").join(id)
    }

    async fn connected(&self) {
        let o = self.dev.owner();
        eventually("connected as the owner", || {
            let o = o.clone();
            async move { o.status().relay_connected }
        })
        .await;
    }

    async fn end(self) {
        self.stop.cancel();
        let _ = self.done.await;
        self.dev.close();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn erase_everything_on_the_go_relay() {
    let mut w = GoErase::start();
    let r = Running::start();
    let o = r.dev.owner();
    o.setup(&SetupRequest {
        relay_url: w.url.clone(),
        setup_code: w.code.clone(),
        account: ACCOUNT.into(),
        password: PASSWORD.into(),
        label: "rust pc".into(),
        platform: "linux".into(),
        ..Default::default()
    })
    .await
    .unwrap();
    r.connected().await;

    // Contacts, kept on the relay.
    let saved = o
        .save_persona(&SavePersonaRequest {
            persona: MessageField::some(Persona {
                name: "Reviewer".into(),
                machine_id: "m_x".into(),
                project_id: "p_x".into(),
                agent: "claude".into(),
                ..Default::default()
            }),
            ..Default::default()
        })
        .await
        .unwrap();
    let p = saved.persona.as_option().unwrap().clone();
    assert!(!p.persona_id.is_empty() && p.name == "Reviewer", "{p:?}");
    let list = o.list_personas().await.unwrap();
    assert_eq!(list.personas.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Reviewer"]);
    let e = o
        .talk_to_persona(&TalkToPersonaRequest { persona_id: "nobody".into(), text: "hi".into(), ..Default::default() })
        .await
        .unwrap_err();
    assert_eq!((e.code, e.message.as_deref()), (ErrorCode::NotFound, Some("no such contact")));
    o.delete_persona(&DeletePersonaRequest { persona_id: p.persona_id.clone(), ..Default::default() }).await.unwrap();
    assert!(o.list_personas().await.unwrap().personas.is_empty());

    // Bot directions: signed by this device, published, read back as the
    // relay holds them.
    let dir = |f: &str, t: &str| BotDirection { from_bot_key: f.into(), to_bot_key: t.into(), ..Default::default() };
    let set = o
        .set_bot_directions(&SetBotDirectionsRequest {
            disable: vec![dir("m:m_b/codex", "m:m_a/claude"), dir(" c_x ", "m:m_a/claude"), dir("", "m:m_a/x")],
            ..Default::default()
        })
        .await
        .unwrap();
    let keys =
        |d: &[BotDirection]| d.iter().map(|d| format!("{}->{}", d.from_bot_key, d.to_bot_key)).collect::<Vec<_>>();
    assert_eq!(keys(&set.disabled), ["c:c_x->m:m_a/claude", "m:m_b/codex->m:m_a/claude"]);
    let got = o.get_bot_directions().await.unwrap();
    assert_eq!(keys(&got.disabled), keys(&set.disabled));
    let set = o
        .set_bot_directions(&SetBotDirectionsRequest {
            enable: vec![dir("c:c_x", "m:m_a/claude")],
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(keys(&set.disabled), ["m:m_b/codex->m:m_a/claude"]);
    assert!(o.list_bot_comms(&ListBotCommsRequest::default()).await.unwrap().entries.is_empty());

    // A Go device and a Go machine of the owner's; a second Rust device.
    let got = w.ask(json!({"op": "login", "account": ACCOUNT, "password": PASSWORD})).await;
    assert_eq!(got["err"], "", "{got}");
    let got = w.ask(json!({"op": "machine", "account": ACCOUNT, "password": PASSWORD, "name": "vps"})).await;
    assert_eq!(got["err"], "", "{got}");
    let r2 = Running::start();
    let o2 = r2.dev.owner();
    o2.log_in(&LogInRequest {
        relay_url: w.url.clone(),
        account: ACCOUNT.into(),
        password: PASSWORD.into(),
        label: "rust laptop".into(),
        ..Default::default()
    })
    .await
    .unwrap();
    r2.connected().await;
    let id2 = r2.dev.current();

    // What it would erase, shown before asking: each device and machine
    // once, with who is online.
    let shown = |items: &[aide_proto::aide::local::v1::EraseItem]| {
        items
            .iter()
            .map(|it| format!("{}/{} this={} online={} done={}", it.kind, it.name, it.this_device, it.online, it.done))
            .collect::<Vec<_>>()
    };
    let want = [
        "device/rust pc this=true online=false done=false",
        "device/go phone this=false online=false done=false",
        "device/rust laptop this=false online=false done=false",
        "machine/vps this=false online=true done=false",
    ];
    let mut last = Vec::new();
    for _ in 0..600 {
        last = shown(&o.erase_status("").await.unwrap().items);
        if last == want {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(last, want);

    // Erase everything, from this device; asked again meanwhile, refused.
    let erase_id = r.dev.erase_everything().await.unwrap();
    assert_eq!(erase_id.len(), 32, "{erase_id}");
    let e = r.dev.erase_everything().await.unwrap_err();
    assert_eq!(
        (e.code, e.message.as_deref()),
        (ErrorCode::FailedPrecondition, Some("this device is already erasing everything"))
    );
    let e = o.erase_status("not-this-one").await.unwrap_err();
    assert_eq!((e.code, e.message.as_deref()), (ErrorCode::NotFound, Some("no erase in progress with this id")));

    // The machine acks and erases itself, as aided does.
    let got = w.ask(json!({"op": "machineEnd"})).await;
    assert_eq!(got["ended"], true, "{got}");
    assert_eq!(got["erased"], true, "{got}");
    assert_eq!(got["eraseErr"], "", "{got}");
    assert_eq!(got["left"], json!([]), "{got}");

    // The second Rust device, refused, erases itself: an empty profile
    // says who erased everything.
    eventually("the second device erased itself", || {
        let o2 = r2.dev.owner();
        async move {
            let st = o2.status();
            !st.initialized && st.erased.is_set()
        }
    })
    .await;
    let st2 = r2.dev.owner().status();
    let er2 = st2.erased.as_option().unwrap();
    assert_eq!((er2.erase_id.as_str(), er2.by.as_str()), (erase_id.as_str(), "rust pc"));
    assert!(er2.pending.is_empty() && er2.kept_worktrees.is_empty());
    assert_ne!(r2.dev.current(), id2);
    assert!(!r2.profile_dir(&id2).exists(), "the second device kept its profile");

    // This device sees the machine and the second device done; the Go
    // device, which never erases itself here, stays to do.
    let status = || async { shown(&o.erase_status(&erase_id).await.unwrap().items) };
    let want = [
        "device/rust pc this=true online=false done=false",
        "device/go phone this=false online=false done=false",
        "device/rust laptop this=false online=false done=true",
        "machine/vps this=false online=true done=true",
    ];
    let mut last = Vec::new();
    for _ in 0..600 {
        last = status().await;
        if last == want {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(last, want);

    // The relay refuses this device now, with Go's words, as it refuses
    // the Go device (calls made before the refusal is known fail with the
    // connection, as Go's do).
    let got = w.ask(json!({"op": "refused"})).await;
    let go_says = got["err"].as_str().unwrap().to_string();
    assert!(go_says.contains(ERASED), "{go_says}");
    let mut said = String::new();
    for _ in 0..600 {
        match o.get_login().await {
            Err(e) => {
                said = aide_owner::text(&e);
                if said == go_says {
                    break;
                }
            }
            Ok(_) => said = "answered".into(),
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(said, go_says);

    // This device erases itself last, and opens empty, saying what was
    // done: the Go device is still to do.
    let id = r.dev.current();
    r.dev.finish_erase().await.unwrap();
    assert!(!r.profile_dir(&id).exists(), "this device kept its profile");
    assert_ne!(r.dev.current(), id);
    let st = r.dev.owner().status();
    assert!(!st.initialized && st.owner_id.is_empty(), "{st:?}");
    let er = st.erased.as_option().unwrap();
    assert_eq!(er.erase_id, erase_id);
    assert_eq!(er.pending, ["go phone"]);
    assert!(er.by.is_empty() && er.kept_worktrees.is_empty());
    // The empty profile is the current one, on disk too.
    let current = std::fs::read_to_string(r.dir.path().join("current")).unwrap();
    assert_eq!(current, r.dev.current());
    let e = r.dev.finish_erase().await.unwrap_err();
    assert_eq!((e.code, e.message.as_deref()), (ErrorCode::FailedPrecondition, Some("no erase in progress")));

    r2.end().await;
    r.end().await;
}

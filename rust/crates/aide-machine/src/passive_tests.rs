use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::*;
use crate::customagents::tests::open_with;
use crate::machine::Providers;

type StartResult = std::result::Result<aide_provider::Started, aide_provider::Error>;

fn open(dir: &Path, name: &str, p: Arc<dyn Provider>) -> Arc<Machine> {
    let mut ps = Providers::new();
    ps.insert(name.into(), p);
    open_with(dir, ps)
}

async fn check(n: &Arc<Machine>) {
    crate::wait_checked(n.check_agents(true, Duration::ZERO)).await;
}

fn found(n: &Machine, name: &str) -> Info {
    n.mu.lock().unwrap().infos.get(name).cloned().unwrap_or_default()
}

/// `lister`: a coding agent that, like Claude Code and Codex, tells its
/// models only when started for them: asked counts how often it was.
struct Lister {
    version: Mutex<String>,
    asked: AtomicUsize,
    /// The model it lists when asked.
    model: Mutex<String>,
}

#[async_trait::async_trait]
impl Provider for Lister {
    fn name(&self) -> String {
        "lister".into()
    }
    async fn discover(&self, c: Check) -> Info {
        let mut i = Info {
            name: "lister".into(),
            available: true,
            version: self.version.lock().unwrap().clone(),
            logged_in: true,
            ..Default::default()
        };
        if c.on_purpose {
            self.asked.fetch_add(1, Ordering::SeqCst);
            i.models = vec![Model { id: self.model.lock().unwrap().clone(), ..Default::default() }];
            i.all_models = true;
            i.own.speed = aide_proto::aide::identity::v1::AgentSpeed::AGENT_SPEED_STANDARD.into();
        } else {
            i.models_skipped = true;
        }
        i
    }
    async fn start(&self, _: aide_provider::StartSpec) -> StartResult {
        panic!("not started in these tests")
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// TestPassiveChecks (工单 #112): an agent is started for its models once —
/// its first check — and then only on the owner's Check Again or for a new
/// version of it; every other check (a page opening, a poll, a session
/// about to start) starts nothing and shows what that found, also after
/// aided starts again.
#[tokio::test]
async fn passive_checks() {
    let l = Arc::new(Lister {
        version: Mutex::new("1.0.0".into()),
        asked: AtomicUsize::new(0),
        model: Mutex::new("m-1".into()),
    });
    let dir = tempfile::tempdir().unwrap();
    let seen = |n: &Machine| {
        let Info { models: ms, own, .. } = found(n, "lister");
        // Its own settings are told with its models, and stand as they do.
        assert_eq!(own.speed.to_i32(), 1, "its own speed");
        (l.asked.load(Ordering::SeqCst), if ms.len() == 1 { ms[0].id.clone() } else { String::new() })
    };
    let n = open(dir.path(), "lister", l.clone());
    check(&n).await;
    assert_eq!(seen(&n), (1, "m-1".into()), "first check");
    *l.model.lock().unwrap() = "m-2".into(); // what it would list now
    for _ in 0..3 {
        check(&n).await;
        crate::wait_checked(n.check_agents(false, crate::checks::AGENTS_ONCE)).await;
        assert!(n.provider_info("lister").await.available);
    }
    assert_eq!(seen(&n), (1, "m-1".into()), "passive checks started it");
    crate::wait_checked(n.check_agents_on_purpose()).await;
    assert_eq!(seen(&n), (2, "m-2".into()), "Check Again");
    // One agent alone, on purpose too.
    *l.model.lock().unwrap() = "m-2b".into();
    n.check_single_agent_on_purpose("lister").await.unwrap();
    assert_eq!(seen(&n), (3, "m-2b".into()), "Check Again, that agent alone");
    let e = n.check_single_agent_on_purpose("nobody").await.unwrap_err();
    assert_eq!(e.code, connectrpc::ErrorCode::InvalidArgument);
    n.close();

    // Kept across a restart: the next aided starts nothing for it either.
    let n = open(dir.path(), "lister", l.clone());
    check(&n).await;
    assert_eq!(seen(&n), (3, "m-2b".into()), "after a restart");
    // A new version: asked once, then passive again.
    *l.version.lock().unwrap() = "1.1.0".into();
    *l.model.lock().unwrap() = "m-3".into();
    check(&n).await;
    check(&n).await;
    assert_eq!(seen(&n), (4, "m-3".into()), "a new version");
    n.close();
}

/// What is kept is written as Go writes it, and Go's is read.
#[test]
fn kept_models_as_go_writes_them() {
    let go = r#"{"Version":"1.0.0","Models":[{"ID":"m-1","Name":"M 1","Efforts":["low","high"],"Resolved":"","Source":""}],"Own":{"Model":"m-1","Effort":"high","Speed":0,"Mode":""},"AllModels":true}"#;
    let k = KeptModels::from_json(go.as_bytes()).unwrap();
    assert!(k.version == "1.0.0" && k.all_models && k.own.model == "m-1" && k.own.effort == "high", "{k:?}");
    assert_eq!(k.models[0].efforts.as_deref(), Some(&["low".to_string(), "high".into()][..]));
    assert_eq!(KeptModels::from_json(k.to_json().as_bytes()).unwrap(), k);
    assert_eq!(KeptModels::from_json(br#"{"Version":"2","Models":null}"#).unwrap().version, "2");
}

/// `acpLike`: an agent whose check cannot tell whether it is signed in, as
/// an ACP agent's cannot.
struct AcpLike;

#[async_trait::async_trait]
impl Provider for AcpLike {
    fn name(&self) -> String {
        "acplike".into()
    }
    async fn discover(&self, _: Check) -> Info {
        Info {
            name: "acplike".into(),
            available: true,
            version: "1.0.0".into(),
            login_unconfirmed: true,
            ..Default::default()
        }
    }
    async fn start(&self, _: aide_provider::StartSpec) -> StartResult {
        panic!("not started in these tests")
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// TestSignInShownBySessions (工单 #112): an agent whose check cannot tell
/// is unconfirmed, never signed in on a guess; a session that ran a turn
/// makes it signed in, one that failed "not logged in" signed out, and that
/// stands through later checks and a restart of aided.
#[tokio::test]
async fn sign_in_shown_by_sessions() {
    let dir = tempfile::tempdir().unwrap();
    let state = async |n: &Arc<Machine>| {
        check(n).await;
        let i = found(n, "acplike");
        (i.logged_in, i.login_unconfirmed)
    };
    let n = open(dir.path(), "acplike", Arc::new(AcpLike));
    assert_eq!(state(&n).await, (false, true), "before any session");
    n.session_signed_in("acplike", "", true, "");
    assert_eq!(state(&n).await, (true, false), "after a turn ran");
    n.close();
    let n = open(dir.path(), "acplike", Arc::new(AcpLike));
    assert_eq!(state(&n).await, (true, false), "after a restart");
    n.session_signed_in("acplike", "", false, "Not logged in · Please run /login");
    assert_eq!(state(&n).await, (false, false), "after a turn failed not logged in");
    // What it rests on is shown (工单 #180): when, and what the run said;
    // also after a restart.
    n.close();
    let n = open(dir.path(), "acplike", Arc::new(AcpLike));
    state(&n).await;
    let seen = found(&n, "acplike").sign_in_seen.expect("its evidence");
    assert!(!seen.signed_in && seen.why == "Not logged in · Please run /login" && seen.at.is_some(), "{seen:?}");
    n.close();
}

/// TestBareSignOutIsNoEvidence (工单 #180): a bare "out" an earlier version
/// kept says neither when nor why: it no longer keeps the agent signed out
/// (and its test run unoffered); a bare "in" still stands.
#[tokio::test]
async fn bare_sign_out_is_no_evidence() {
    let dir = tempfile::tempdir().unwrap();
    for (kept, logged_in, unconfirmed) in [("out", false, true), ("in", true, false)] {
        let n = open(dir.path(), "acplike", Arc::new(AcpLike));
        n.st.set(&format!("{K_AGENT_SIGN_IN}acplike"), kept.as_bytes()).unwrap();
        check(&n).await;
        let i = found(&n, "acplike");
        n.close();
        assert_eq!((i.logged_in, i.login_unconfirmed), (logged_in, unconfirmed), "kept {kept:?}");
    }
}

/// An agent that says it is signed in, or nothing clear.
struct Vague(AtomicBool);

#[async_trait::async_trait]
impl Provider for Vague {
    fn name(&self) -> String {
        "vague".into()
    }
    async fn discover(&self, _: Check) -> Info {
        let told = self.0.load(Ordering::SeqCst);
        Info { name: "vague".into(), available: true, logged_in: told, login_unconfirmed: !told, ..Default::default() }
    }
    async fn start(&self, _: aide_provider::StartSpec) -> StartResult {
        panic!("not started in these tests")
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// A session failed as not signed in, then the agent itself said it was: the
/// failure is over, and a later check that cannot tell does not bring it back.
#[tokio::test]
async fn signed_in_since_is_not_signed_out_by_an_unclear_check() {
    let dir = tempfile::tempdir().unwrap();
    let p = Arc::new(Vague(AtomicBool::new(false)));
    let n = open(dir.path(), "vague", p.clone());
    n.session_signed_in("vague", "", false, "Not logged in · Please run /login");
    check(&n).await;
    let i = found(&n, "vague");
    assert!(!i.logged_in && !i.login_unconfirmed, "a session's failure: {i:?}");
    p.0.store(true, Ordering::SeqCst);
    check(&n).await;
    assert!(found(&n, "vague").logged_in);
    p.0.store(false, Ordering::SeqCst);
    check(&n).await;
    let i = found(&n, "vague");
    assert!(!i.logged_in && i.login_unconfirmed, "an unclear check: {i:?}");
    n.close();
}

struct Toggle(AtomicBool);

#[async_trait::async_trait]
impl Provider for Toggle {
    fn name(&self) -> String {
        "antigravity".into()
    }
    async fn discover(&self, _: Check) -> Info {
        Info {
            name: "antigravity".into(),
            available: true,
            version: "1.0.0".into(),
            logged_in: self.0.load(Ordering::SeqCst),
            ..Default::default()
        }
    }
    async fn start(&self, _: aide_provider::StartSpec) -> StartResult {
        panic!("not started in these tests")
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// TestConfirmedSignOutNotResurrectedByCache (工单 #111): when a provider's
/// own check confirms the user signed out, a stale agent_signin/ from an
/// earlier session must not resurrect it.
#[tokio::test]
async fn confirmed_sign_out_stands() {
    let dir = tempfile::tempdir().unwrap();
    let p = Arc::new(Toggle(AtomicBool::new(true)));
    let n = open(dir.path(), "antigravity", p.clone());
    check(&n).await;
    n.session_signed_in("antigravity", "", true, "");
    p.0.store(false, Ordering::SeqCst);
    check(&n).await;
    let i = found(&n, "antigravity");
    assert!(!i.logged_in && !i.login_unconfirmed, "confirmed sign-out resurrected by cache: {i:?}");
    n.close();
}

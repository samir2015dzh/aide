//! What the commands answer: each file of tests/golden is what agents of
//! an owner's asked, one command after the other ("$ who [args]"), and the
//! exit code and document that came, which were the Go CLI's (cli.Exec) on
//! a Go relay and machine.

#[path = "../../aide-owner/tests/world/mod.rs"]
mod world;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::SystemTime;

use aide_cli::public::{log_in_to, public_client};
use aide_cli::{ExecOptions, Identity};
use aide_identity::pb::{self, admin_command::Command, credentials::Subject};
use aide_identity::{Signer, SoftwareKey, marshal_public_key, sign};
use aide_peer::Connector;
use aide_proto::aide::relay::v1 as rv1;
use buffa::MessageField;
use regex::{Captures, Regex};
use world::{ACCOUNT, PASSWORD, World};

/// A world with the machine m1 (its projects: demo, worked on in place, and
/// wt, in worktrees) and three agents: "", without an inbox, "a" ("claude
/// bot") and "b" ("codex helper"), who can write to each other and may not
/// write a password.
struct Scene {
    world: World,
    _m1: world::Running,
    agents: HashMap<&'static str, ExecOptions>,
}

fn joiner(kind: rv1::JoinKind, key: &SoftwareKey, label: &str) -> rv1::Joiner {
    let public_key = marshal_public_key(&key.public());
    rv1::Joiner { kind: kind.into(), public_key, label: label.into(), ..Default::default() }
}

async fn scene() -> Scene {
    let world = World::start().await;
    let public = public_client(&Connector::Network, &world.url);
    let device = SoftwareKey::generate();
    let set_up = rv1::SetUpRequest {
        setup_code: world.code.clone(),
        account: ACCOUNT.into(),
        password: PASSWORD.into(),
        joiner: MessageField::some(joiner(rv1::JoinKind::JOIN_KIND_DEVICE, &device, "pc")),
        ..Default::default()
    };
    let owner = public.set_up(set_up).await.unwrap().into_owned();

    let m1 = world.machine("m1", &["claude"]).await;
    let (in_place, worktree) = (pb::Workspace::WORKSPACE_IN_PLACE, pb::Workspace::WORKSPACE_WORKTREE);
    for (id, folder, workspace) in [("demo", "repo", in_place), ("wt", "wt", worktree)] {
        let path = world.dir.path().join(folder);
        git_repo(&path);
        let add = pb::AddProject {
            project_id: id.into(),
            path: path.to_str().unwrap().into(),
            workspace: workspace.into(),
            ..Default::default()
        };
        let add = Some(Command::AddProject(Box::new(add)));
        m1.machine.apply_local(pb::AdminCommand { command: add, ..Default::default() }).await.unwrap();
    }

    let now = || MessageField::some(SystemTime::now().into());
    let (mut agents, mut cards) = (HashMap::new(), vec![]);
    for (who, name) in [("", "rust test"), ("a", "claude bot"), ("b", "codex helper")] {
        let key = SoftwareKey::generate();
        let j = joiner(rv1::JoinKind::JOIN_KIND_AGENT, &key, name);
        let res = log_in_to(&public, ACCOUNT, PASSWORD, &j).await.unwrap();
        let card = pb::ContactCard {
            owner_id: owner.owner_id.clone(),
            client_id: aide_identity::client_id(&j.public_key),
            client_public_key: j.public_key,
            name: name.into(),
            kind: "cli".into(),
            issued_at: now(),
            ..Default::default()
        };
        cards.push(sign(&card, &device).unwrap());
        let inbox = !who.is_empty();
        let identity = Identity {
            relay_url: world.url.clone(),
            owner_id: owner.owner_id.clone(),
            key,
            root_chain: res.root_chain.into_option().unwrap(),
            grant: res.credential.into_option(),
            inbox_key: if inbox { aide_identity::new_inbox_key().0 } else { vec![] },
            takes_messages: if inbox { "poll".into() } else { String::new() },
            inbox_registered: String::new(),
        };
        let peer = Some(Arc::new(aide_cli::Peer::new()));
        let connector = Connector::Network;
        agents.insert(who, ExecOptions { identity, connector, peer, adopted: None, inbox_registered: None });
    }

    // What the owner's app does for its agents: their cards, and an
    // information boundary.
    let cert = owner.credential.into_option().unwrap();
    let subject = Some(Subject::DeviceCert(Box::new(cert.clone())));
    let creds = pb::Credentials { root_chain: owner.root_chain, subject, ..Default::default() };
    let dialer = aide_peer::Dialer {
        relay_url: world.url.clone(),
        role: rv1::Role::ROLE_OWNER,
        key: device.clone(),
        credentials: Arc::new(move || creds.clone()),
        connector: Connector::Network,
        pipeline: false,
        local: None,
        link: None,
    };
    let conn = dialer.dial().await.unwrap();
    let relay = aide_peer::client_config("http://relay".parse().unwrap());
    let relay = rv1::OwnerControlServiceClient::new(conn.control().await.unwrap(), relay);
    relay.publish_cards(rv1::PublishCardsRequest { cards, ..Default::default() }).await.unwrap();
    let secrets = pb::BoundaryRule {
        category: "secrets".into(),
        patterns: vec![r"(?i)password\s*=\s*\S+".into()],
        ..Default::default()
    };
    let policy =
        pb::BoundaryPolicy { owner_id: owner.owner_id, issued_at: now(), rules: vec![secrets], ..Default::default() };
    let policy = MessageField::some(sign(&policy, &device).unwrap());
    let boundary = rv1::Boundary { policy, device_cert: MessageField::some(cert), ..Default::default() };
    let boundary = MessageField::some(boundary);
    relay.publish_boundary_policy(rv1::PublishBoundaryPolicyRequest { boundary, ..Default::default() }).await.unwrap();
    conn.close();
    Scene { world, _m1: m1, agents }
}

fn git_repo(dir: &std::path::Path) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("README.md"), "x\n").unwrap();
    let name = ["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"];
    for args in [&["init", "-q", "-b", "main"][..], &["add", "-A"], &["commit", "-q", "-m", "init"]] {
        let st = std::process::Command::new("git").current_dir(dir).args(name).args(args).status().unwrap();
        assert!(st.success(), "git {args:?}");
    }
}

/// Makes this run's documents alike: ids numbered as they come, times and
/// what else differs from run to run by their names.
struct Names {
    ids: HashMap<String, String>,
    dir: String,
    url: String,
}

impl Names {
    /// The document so, without the keys in `without` and a turn's receipt:
    /// how far that got depends on when the session was read.
    fn hide(&mut self, doc: &str, without: &[&str]) -> String {
        let doc = by_name(doc).replace(&self.dir, "/<world>").replace(&self.url, "<relay>");
        let doc =
            doc.replace(env!("CARGO_TARGET_TMPDIR"), "<tmp>").replace(&aide_cli::public::platform(), "<platform>");
        let mut doc = drop_keys(&doc, &[without, &["receipt"]].concat());
        for (what, name) in [
            (r#""\d{4}-\d\d-\d\dT[0-9:.]+Z""#, r#""<time>""#),
            (r#""(agent_session_id|markdown|version|\w*commit)": "(?:[^"\\]|\\.)+""#, r#""$1": "<$1>""#),
            (
                r#""(heartbeat_age_seconds|last_event_age_seconds|stalled_seconds|duration_ms|busy_ms)": \d+"#,
                r#""$1": 0"#,
            ),
            (r#" · \d+ ms""#, r#" · N ms""#),
            (r"/attachments/[0-9a-z]{26}/", "/attachments/<id>/"),
        ] {
            doc = Regex::new(what).unwrap().replace_all(&doc, name).into_owned();
        }
        let id = Regex::new(r"\b(msg|s|m|o|c)_[0-9a-z][0-9a-z_]{7,}").unwrap();
        let named = id.replace_all(&doc, |c: &Captures| {
            let n = self.ids.values().filter(|v| v.starts_with(&format!("<{}#", &c[1]))).count() + 1;
            self.ids.entry(c[0].into()).or_insert_with(|| format!("<{}#{n}>", &c[1])).clone()
        });
        named.into_owned()
    }
}

/// The roster by the agents' names: the relay lists them in no order.
fn by_name(doc: &str) -> String {
    let Some((head, rest)) = doc.split_once("\"endpoints\": [\n") else { return doc.into() };
    let Some((all, tail)) = rest.split_once("\n    }\n  ]") else { return doc.into() };
    let mut all: Vec<&str> = all.split("\n    },\n").collect();
    all.sort_by_key(|e| e.lines().find(|l| l.starts_with("      \"name\"")));
    format!("{head}\"endpoints\": [\n{}\n    }}\n  ]{tail}", all.join("\n    },\n"))
}

/// The document without these keys and what they hold.
fn drop_keys(doc: &str, keys: &[&str]) -> String {
    let (mut out, mut inside) = (String::new(), usize::MAX);
    for line in doc.lines() {
        let t = line.trim_start();
        let depth = line.len() - t.len();
        // What a key holds is deeper, and ends at its depth with a bracket.
        if depth > inside || (depth == inside && t.starts_with(['}', ']'])) {
            continue;
        }
        inside = usize::MAX;
        if keys.iter().any(|k| t.starts_with(&format!("\"{k}\": "))) {
            inside = depth;
            continue;
        }
        out += &format!("{line}\n");
    }
    // One dropped at the end leaves a comma before it.
    Regex::new(r",\n(\s*[}\]])").unwrap().replace_all(&out, "\n$1").into_owned()
}

/// Runs the commands of golden/name.txt again: the same answers. In them
/// {s1} is the first session started here, {m1} the first message sent, and
/// {note} a file.
async fn replay(name: &str) {
    let path = format!("{}/tests/golden/{name}.txt", env!("CARGO_MANIFEST_DIR"));
    let kept = std::fs::read_to_string(&path).unwrap();
    let s = scene().await;
    let note = format!("{}/aide-cli-note.txt", env!("CARGO_TARGET_TMPDIR"));
    std::fs::write(&note, "a note\n").unwrap();
    let mut made = vec![("{note}".to_string(), note)];
    let (mut sessions, mut messages) = (0, 0);
    let dir = s.world.dir.path().to_str().unwrap().to_string();
    let mut names = Names { ids: HashMap::new(), dir, url: s.world.url.clone() };
    let mut got = String::new();
    for line in kept.lines().filter(|l| l.starts_with(['$', '#'])) {
        got += &format!("{line}\n");
        let Some((who, args)) = line.strip_prefix("$ ").and_then(|l| l.split_once('[')) else { continue };
        let args = made.iter().fold(format!("[{args}"), |a, (name, is)| a.replace(name, is));
        let args: Vec<String> = serde_json::from_str(&args).unwrap();
        let (doc, code) = aide_cli::exec(s.agents[who.trim()].clone(), &args).await;
        let v: serde_json::Value = serde_json::from_str(&doc).unwrap();
        let verb = args.get(1).map_or("", String::as_str);
        if let ("start" | "fork", Some(id)) = (verb, v["session"]["session_id"].as_str()) {
            sessions += 1;
            made.push((format!("{{s{sessions}}}"), id.into()));
        }
        if let ("send", Some(id)) = (verb, v["message"]["id"].as_str()) {
            messages += 1;
            made.push((format!("{{m{messages}}}"), id.into()));
        }
        // What a turn that still runs has done by now; and once there is a
        // session, the notices of its turns come to who started it.
        let mut without = match verb {
            "interrupt" => vec![
                "last_event_seq",
                "last_failure",
                "last_message",
                "result",
                "state",
                "state_text",
                "status",
                "turns",
            ],
            "start" | "fork" | "send" if !args.contains(&"--wait".into()) => vec!["session"],
            _ => vec![],
        };
        if sessions > 0 {
            without.push("inbox");
        }
        got += &format!("exit {code}\n{}\n", names.hide(&doc, &without));
    }
    aide_fakes::golden::text(&path, &got);
}

#[tokio::test(flavor = "multi_thread")]
async fn exec() {
    replay("exec").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn sessions() {
    replay("session").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn messages() {
    replay("messages").await;
}

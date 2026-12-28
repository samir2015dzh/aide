//! The message commands and roster against the Go CLI's: two agents of
//! the owner's ("claude bot", a; "codex helper", b) write to each other and
//! to a session, on one Go world with the Rust exec and on another with Go's
//! cli.Exec; the documents match once each world's ids and times are set
//! aside, and so do the exit codes.

mod common;

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::Value;

struct Side {
    world: common::World,
    rust: Option<HashMap<&'static str, aide_cli::ExecOptions>>,
    sessions: Vec<String>,
    msgs: Vec<String>,
    names: common::Names,
}

impl Side {
    fn new(rust: bool) -> Side {
        let world = common::World::start();
        let rust = rust.then(|| {
            ["a", "b"]
                .into_iter()
                .map(|who| {
                    let opts = aide_cli::ExecOptions {
                        identity: common::identity_of(&world, who),
                        connector: aide_peer::Connector::Network,
                        peer: Some(Arc::new(aide_cli::Peer::new())),
                        adopted: None,
                        inbox_registered: None,
                    };
                    (who, opts)
                })
                .collect()
        });
        Side { world, rust, sessions: vec![], msgs: vec![], names: common::Names::default() }
    }

    async fn run(&mut self, who: &str, args: &[&str]) -> (Value, i32, String) {
        let args: Vec<String> = args
            .iter()
            .map(|a| {
                let mut a = a.to_string();
                for (i, id) in self.sessions.iter().enumerate() {
                    a = a.replace(&format!("{{s{}}}", i + 1), id);
                }
                a = a.replace("{file}", &note_file());
                for (i, id) in self.msgs.iter().enumerate() {
                    a = a.replace(&format!("{{m{}}}", i + 1), id);
                }
                a
            })
            .collect();
        let (doc, code) = match &self.rust {
            Some(o) => aide_cli::exec(o[who].clone(), &args).await,
            None => common::go_exec_as(&self.world, who, &args.iter().map(String::as_str).collect::<Vec<_>>()).await,
        };
        let mut v: Value = serde_json::from_str(&doc).unwrap_or_else(|e| panic!("{who} {args:?}: {e}: {doc}"));
        if args.get(1).map(String::as_str) == Some("start")
            && let Some(id) = v["session"]["session_id"].as_str()
        {
            self.sessions.push(id.into());
        }
        if args.get(1).map(String::as_str) == Some("send")
            && let Some(id) = v["message"]["id"].as_str()
        {
            self.msgs.push(id.into());
        }
        // The relay lists the owner's agents in no order: the roster's are
        // compared sorted by name.
        if let Some(es) = v.get_mut("endpoints").and_then(Value::as_array_mut) {
            es.sort_by_key(|e| e["name"].as_str().unwrap_or("").to_string());
        }
        self.names.normalize(&mut v, "", &self.world);
        (v, code, doc)
    }
}

/// A document's keys (common::skeleton), with the roster's endpoints in
/// name order.
fn skeleton(doc: &str) -> Vec<String> {
    let v: Value = serde_json::from_str(doc).unwrap();
    let names: Vec<String> = v["endpoints"]
        .as_array()
        .map(|es| es.iter().map(|e| e["name"].as_str().unwrap_or("").to_string()).collect())
        .unwrap_or_default();
    let lines = common::skeleton(doc);
    let Some(first) = lines.iter().position(|l| l == "6 address") else { return lines };
    let mut groups: Vec<Vec<String>> = Vec::new();
    let mut rest = Vec::new();
    for l in &lines[first..] {
        if l == "6 address" {
            groups.push(Vec::new());
        }
        if l.starts_with("2 ") {
            rest.push(l.clone());
        } else {
            groups.last_mut().unwrap().push(l.clone());
        }
    }
    let mut named: Vec<(String, Vec<String>)> = names.into_iter().zip(groups).collect();
    named.sort_by(|x, y| x.0.cmp(&y.0));
    let mut out = lines[..first].to_vec();
    out.extend(named.into_iter().flat_map(|(_, g)| g));
    out.extend(rest);
    out
}

/// A file to attach, at the same path for both sides.
fn note_file() -> String {
    let p = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("aide-cli-note.txt");
    std::fs::write(&p, "a note\n").unwrap();
    p.to_string_lossy().into_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn as_go() {
    let mut r = Side::new(true);
    let mut g = Side::new(false);
    let steps: &[(&str, &[&str])] = &[
        // b's inbox registers at its first command.
        ("b", &["message", "list"]),
        ("a", &["message", "contacts"]),
        ("a", &["roster"]),
        ("a", &["message", "list"]),
        ("a", &["message", "status", "--", "msg_nosuch"]),
        // Refused before anything goes.
        ("a", &["message", "send", "--to=codex helper"]),
        ("a", &["message", "send", "--to=*", "--message=x"]),
        ("a", &["message", "send", "--to=repo:o/r", "--message=x"]),
        ("a", &["message", "send", "--to=codex helper", "--message=x", "--model=a/b"]),
        ("a", &["message", "send", "--to=dsh_abcdefgh_x", "--message=x", "--model=bad"]),
        ("a", &["message", "send", "--to=dsh_abcdefgh_x", "--message=x", "--model=a/b", "--wait"]),
        ("a", &["message", "send", "--to=codex helper", "--message=x", "--workspace-request=bad"]),
        (
            "a",
            &["message", "send", "--to=codex helper", "--message=x", "--workspace-request=wr_1", "--status=approved"],
        ),
        ("a", &["message", "send", "--to=codex helper", "--message=x", "--file=/nonexistent/aide-file"]),
        ("a", &["message", "send", "--to=codex helper", "--message=x", "--file=/"]),
        ("a", &["message", "send", "--to=nobody", "--message=x"]),
        ("a", &["message", "send", "--to=c_nosuchagent", "--message=x"]),
        ("a", &["message", "send", "--to=s_nosuchmach_1", "--message=x"]),
        ("a", &["message", "send", "--to=m_nosuchmachine", "--message=x"]),
        ("a", &["message", "send", "--to=@nobody", "--message=x"]),
        ("a", &["message", "send", "--to=codex helper/Bad Name!", "--message=x"]),
        ("a", &["message", "send", "--to=codex helper", "--message=my password = hunter2"]),
        ("a", &["message", "send", "--to=codex helper", "--subject=password = x", "--message=hi"]),
        ("a", &["message", "ack", "--held", "--refused", "--", "msg_x"]),
        ("a", &["message", "list", "--wait", "--timeout=1s"]),
        // a to b, b answers.
        ("a", &["message", "send", "--to=codex helper", "--message=hello b", "--subject=greeting"]),
        ("a", &["message", "status", "--", "{m1}"]),
        ("b", &["message", "list"]),
        ("b", &["message", "list", "--limit=1"]),
        ("a", &["message", "status", "--", "{m1}"]),
        ("b", &["message", "ack", "--", "{m1}"]),
        ("a", &["message", "status", "--", "{m1}", "msg_nosuch"]),
        ("b", &["message", "send", "--to=claude bot", "--message=hi a", "--reply-to={m1}"]),
        ("a", &["message", "list", "--wait", "--timeout=10s"]),
        ("a", &["message", "ack", "--held", "--", "{m2}"]),
        ("a", &["message", "status", "--", "{m2}"]),
        ("a", &["message", "list"]),
        // To a name of b's.
        ("a", &["message", "send", "--to=codex helper/ops", "--message=for ops"]),
        ("b", &["message", "list"]),
        ("b", &["message", "list", "--as=ops"]),
        ("b", &["message", "ack", "--refused", "--as=ops", "--", "{m3}"]),
        ("b", &["message", "send", "--to=claude bot", "--message=no answer", "--wait", "--timeout=2s"]),
        ("a", &["message", "list"]),
        ("a", &["message", "ack", "--", "{m4}"]),
        // To a session.
        ("a", &["session", "start", "--project=m1/demo", "--prompt=say hi", "--title=chat one", "--wait"]),
        ("a", &["message", "send", "--to={s1}", "--message=say again"]),
        ("a", &["session", "wait", "--timeout=20s", "--", "{s1}"]),
        ("a", &["message", "send", "--to=m1/chat-one", "--message=say third", "--wait", "--timeout=20s"]),
        ("a", &["message", "send", "--to=chat-one", "--message=say four", "--wait", "--timeout=20s"]),
        ("a", &["message", "send", "--to=m1/chat-one", "--message=say five", "--subject=s", "--fyi"]),
        ("a", &["session", "wait", "--timeout=20s", "--", "{s1}"]),
        ("a", &["message", "send", "--to=m1/chat-one", "--message=password = x"]),
        (
            "a",
            &[
                "message",
                "send",
                "--to=m1/chat-one",
                "--message=read the note",
                "--file={file}",
                "--wait",
                "--timeout=20s",
            ],
        ),
        ("a", &["message", "send", "--to=codex helper", "--message=a note", "-f", "{file}"]),
        ("a", &["session", "start", "--project=m1/demo", "--file={file}", "--title=two", "--wait"]),
        ("a", &["session", "events", "--limit=3", "--", "{s2}"]),
        ("a", &["roster"]),
        ("a", &["session", "archive", "--", "{s1}"]),
        ("a", &["message", "send", "--to={s1}", "--message=archived"]),
        ("a", &["session", "unarchive", "--", "{s1}"]),
    ];
    for (who, args) in steps {
        let (rv, rc, rd) = r.run(who, args).await;
        let (gv, gc, gd) = g.run(who, args).await;
        if rv != gv {
            let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
            std::fs::write(dir.join("rust.json"), serde_json::to_string_pretty(&rv).unwrap()).unwrap();
            std::fs::write(dir.join("go.json"), serde_json::to_string_pretty(&gv).unwrap()).unwrap();
        }
        assert_eq!(rv, gv, "{who} {args:?}\nrust: {rd}\ngo:   {gd}");
        assert_eq!(rc, gc, "{who} {args:?}\nrust: {rd}\ngo:   {gd}");
        assert_eq!(skeleton(&rd), skeleton(&gd), "key order: {who} {args:?}\nrust: {rd}\ngo:   {gd}");
        if std::env::var("SHOW").is_ok() {
            eprintln!("{who} {args:?} => {rc}\n{rd}");
        }
    }
}

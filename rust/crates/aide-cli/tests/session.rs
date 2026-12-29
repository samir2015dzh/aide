//! The session commands against the Go CLI's: the same scenario, run by the
//! Rust exec on one Go world and by Go's cli.Exec on another, gives the same
//! documents once each world's ids, times and paths are set aside, and the
//! same exit codes.

mod common;

use std::sync::Arc;

use serde_json::Value;

/// One side of the comparison: a world and how commands run on it.
struct Side {
    world: common::World,
    rust: Option<aide_cli::ExecOptions>,
    ids: Vec<String>,
    names: common::Names,
}

impl Side {
    async fn run(&mut self, args: &[&str]) -> (Value, i32, String) {
        let args: Vec<String> = args
            .iter()
            .map(|a| {
                let mut a = a.to_string();
                for (i, id) in self.ids.iter().enumerate() {
                    a = a.replace(&format!("{{s{}}}", i + 1), id);
                }
                a
            })
            .collect();
        let (doc, code) = match &self.rust {
            Some(o) => aide_cli::exec(o.clone(), &args).await,
            None => common::go_exec(&self.world, &args.iter().map(String::as_str).collect::<Vec<_>>()).await,
        };
        let mut v: Value = serde_json::from_str(&doc).unwrap_or_else(|e| panic!("{args:?}: {e}: {doc}"));
        if matches!(args.get(1).map(String::as_str), Some("start" | "fork"))
            && let Some(id) = v["session"]["session_id"].as_str()
        {
            self.ids.push(id.into());
        }
        self.names.normalize(&mut v, "", &self.world);
        (v, code, doc)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn as_go() {
    let rw = common::World::start();
    let opts = aide_cli::ExecOptions {
        identity: common::identity(&rw),
        connector: aide_peer::Connector::Network,
        peer: Some(Arc::new(aide_cli::Peer::new())),
        adopted: None,
        inbox_registered: None,
    };
    let mut r = Side { world: rw, rust: Some(opts), ids: vec![], names: common::Names::default() };
    let mut g = Side { world: common::World::start(), rust: None, ids: vec![], names: common::Names::default() };
    let steps: &[&[&str]] = &[
        // Usage first: nothing is asked of a machine.
        &["session", "start"],
        &["session", "start", "--project=a", "--repo=b"],
        &["session", "start", "--project=a", "--machine=m1"],
        &["session", "start", "--repo=o/r", "--base=main"],
        &["session", "start", "--project=m1/demo"],
        &["session", "start", "--project=nosuch", "--prompt=x"],
        &["session", "start", "--project=m9/demo", "--prompt=x"],
        &["session", "start", "--project=m1/nosuch", "--prompt=x"],
        &["session", "get", "dsh_abcdefgh_x"],
        &["session", "interrupt", "dsh_abcdefgh_x"],
        &["session", "get", "s_nosuchmach_1"],
        &["session", "list", "--status=bogus"],
        &["session", "list"],
        // s1: a turn that says something.
        &["session", "start", "--project=m1/demo", "--prompt=say hello", "--wait"],
        &["session", "get", "--", "{s1}"],
        &["session", "events", "--", "{s1}"],
        &["session", "events", "--limit=2", "--", "{s1}"],
        &["session", "events", "--after=2", "--", "{s1}"],
        &["session", "events", "--before=3", "--", "{s1}"],
        &["session", "events", "--after=1", "--before=2", "--", "{s1}"],
        &["session", "wait", "--", "{s1}"],
        &["session", "list"],
        &["session", "list", "--status=idle"],
        &["session", "list", "--status=running"],
        &["session", "list", "--machine=m1", "--since=1h"],
        &["session", "list", "--native"],
        &["session", "diff", "--", "{s1}"],
        &["session", "diff", "--stat", "--", "{s1}"],
        &["session", "insights", "--", "{s1}"],
        &["session", "push", "--", "{s1}"],
        &["session", "rollback", "--", "{s1}"],
        &["session", "rollback", "--turn=0", "--", "{s1}"],
        &["session", "fork", "--turn=0", "--", "{s1}"],
        &["session", "fork", "--turn=0", "--message=again", "--", "{s1}"],
        &["session", "answer", "--choose=1", "--", "{s1}"],
        // s2: a question.
        &["session", "start", "--project=demo", "--prompt=ask Pick|Which one?|red,blue"],
        &["session", "wait", "--", "{s2}"],
        &["session", "answer", "--choose=purple", "--", "{s2}"],
        &["session", "answer", "--item=x=1", "--", "{s2}"],
        &["session", "answer", "--", "{s2}"],
        &["session", "answer", "--choose=2", "--wait", "--", "{s2}"],
        // s3: a turn that fails.
        &["session", "start", "--project=m1/demo", "--prompt=fail boom", "--wait"],
        &["session", "wait", "--", "{s3}"],
        // s4: a wait that runs out, then an interrupt.
        &["session", "start", "--project=m1/demo", "--prompt=sleep 30s", "--wait", "--timeout=2s"],
        &["session", "interrupt", "--", "{s4}"],
        &["session", "wait", "--timeout=20s", "--", "{s4}"],
        // s5: worktree work, its diff, a rollback and a fork (s6).
        &["session", "start", "--project=m1/wt", "--prompt=write a.txt one", "--wait", "--title=five"],
        &["session", "diff", "--", "{s5}"],
        &["session", "diff", "--stat", "--", "{s5}"],
        &["session", "diff", "--turn=1", "--", "{s5}"],
        &["session", "insights", "--", "{s5}"],
        &["session", "push", "--", "{s5}"],
        &["session", "fork", "--turn=1", "--message=say forked", "--title=six", "--", "{s5}"],
        &["session", "wait", "--timeout=20s", "--", "{s6}"],
        &["session", "rollback", "--turn=0", "--", "{s5}"],
        &["session", "rollback", "--turn=0", "--yes", "--", "{s5}"],
        &["session", "diff", "--", "{s5}"],
        &["session", "events", "--", "{s5}"],
        // Archived and back.
        &["session", "archive", "--", "{s1}"],
        &["session", "wait", "--", "{s1}"],
        &["session", "list", "--archived"],
        &["session", "unarchive", "--", "{s1}"],
        &["session", "list", "--status=archived"],
    ];
    for args in steps {
        let (mut rv, rc, rd) = r.run(args).await;
        let (mut gv, gc, gd) = g.run(args).await;
        // The answer to an interrupt has the turn as it ends or as it still
        // runs, whichever comes first; the wait after it has the end.
        let racing = args[..2] == ["session", "interrupt"] && rv["ok"] == true && gv["ok"] == true;
        if racing {
            for v in [&mut rv, &mut gv] {
                let s = v["session"].as_object_mut().unwrap();
                for k in ["last_event_seq", "last_failure", "result", "state", "state_text", "status", "turns"] {
                    assert!(s.remove(k).is_some(), "{k}: {args:?}\nrust: {rd}\ngo:   {gd}");
                }
            }
        }
        if rv != gv {
            let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
            std::fs::write(dir.join("rust.json"), serde_json::to_string_pretty(&rv).unwrap()).unwrap();
            std::fs::write(dir.join("go.json"), serde_json::to_string_pretty(&gv).unwrap()).unwrap();
        }
        assert_eq!(rv, gv, "{args:?}\nrust: {rd}\ngo:   {gd}");
        assert_eq!(rc, gc, "{args:?}\nrust: {rd}\ngo:   {gd}");
        if !racing {
            assert_eq!(common::skeleton(&rd), common::skeleton(&gd), "key order: {args:?}\nrust: {rd}\ngo:   {gd}");
        }
        if std::env::var("SHOW").is_ok() {
            eprintln!("{args:?} => {rc}\n{rd}");
        }
    }
}

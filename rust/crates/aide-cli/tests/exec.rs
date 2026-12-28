//! exec against the Go CLI's cli.Exec, for the same client of the same Go
//! relay and machine (testdata/cligo world): the same document, word for
//! word once times are set aside, and the same exit code.

mod common;

use std::sync::Arc;

use common::{go_exec, identity};
use serde_json::Value;

/// Times, durations and the version set aside.
fn normalize(v: &mut Value, key: &str) {
    match v {
        Value::String(s) => {
            let b = s.as_bytes();
            if b.len() >= 20 && b[4] == b'-' && b[10] == b'T' && s.ends_with('Z') {
                *s = "<time>".into();
            } else if key == "version" {
                *s = "<version>".into();
            } else if let Some(i) = s.find(" · ").filter(|_| s.ends_with(" ms")) {
                *s = format!("{} · N ms", &s[..i]);
            }
        }
        Value::Number(_) if key == "duration_ms" => *v = Value::from(0),
        Value::Array(a) => a.iter_mut().for_each(|x| normalize(x, key)),
        Value::Object(o) => o.iter_mut().for_each(|(k, x)| normalize(x, k)),
        _ => {}
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn as_go() {
    let w = common::World::start();
    let opts = aide_cli::ExecOptions {
        identity: identity(&w),
        connector: aide_peer::Connector::Network,
        peer: Some(Arc::new(aide_cli::Peer::new())),
        adopted: None,
        inbox_registered: None,
    };
    let cases: &[&[&str]] = &[
        &["auth", "status"],
        &["project", "list"],
        &["project", "list", "--machine=m1"],
        &["project", "list", "--machine=nosuch"],
        &["project", "list", "--as=alice"],
        &["project", "list", "--as=a/b"],
        &["agent", "list"],
        &["agent", "list", "--agent=claude"],
        &["agent", "list", "--agent=none"],
        &["machine", "exec", "--command=echo hi", "--", "m1"],
        &["machine", "exec", "--", "m1"],
        &["machine", "exec", "--command=x", "--", "nosuch"],
        &["machine", "exec", "--command=x", "--", "m1", "y"],
        &["machine", "exec", "--timeout=1.5s", "--command=x", "--", "m1"],
        &["machine", "exec", "--timeout=11m", "--command=x", "--", "m1"],
        &["project", "list", "--nope"],
        &["project", "list", "x"],
        &["project", "list", "--machine"],
        &["machine", "exec", "--timeout=soon", "--", "m1"],
        &["session", "nosuch"],
    ];
    for args in cases {
        let owned: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let (rd, rc) = aide_cli::exec(opts.clone(), &owned).await;
        let (gd, gc) = go_exec(&w, args).await;
        let (mut r, mut g): (Value, Value) = (serde_json::from_str(&rd).unwrap(), serde_json::from_str(&gd).unwrap());
        normalize(&mut r, "");
        normalize(&mut g, "");
        assert_eq!(r, g, "{args:?}\nrust: {rd}\ngo:   {gd}");
        assert_eq!(rc, gc, "{args:?}");
        if std::env::var("SHOW").is_ok() {
            eprintln!("{args:?} => {rc}\n{rd}");
        }
        // Key order and formatting too, once the times are the same.
        if !gd.contains("\"20") && !gd.contains("\"version\"") && !gd.contains(" ms\"") && !gd.contains("duration_ms") {
            assert_eq!(rd, gd, "{args:?}");
        }
    }
}

//! The tools are the Go CLI's, word for word (cli.Tools), and the
//! arguments they make are Go's (Tool.Args).

mod common;

use std::process::Command;

#[test]
fn tools_are_gos() {
    let out = Command::new(common::cligo()).arg("tools").output().unwrap();
    assert!(out.status.success());
    let go: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let rust = serde_json::to_value(aide_cli::tools()).unwrap();
    let (go, rust) = (go.as_array().unwrap(), rust.as_array().unwrap());
    assert_eq!(go.len(), rust.len());
    for (g, r) in go.iter().zip(rust) {
        assert_eq!(g, r, "{}", g["Name"]);
    }
}

#[test]
fn args() {
    let tools = aide_cli::tools();
    let t = |n: &str| tools.iter().find(|t| t.name == n).unwrap();
    let v = |s: &str| serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(s).unwrap();
    assert_eq!(
        t("session_start")
            .args(&v(r#"{"project":"m/p","prompt":"hi","wait":true,"expect":["a","b"],"timeout":"5m"}"#))
            .unwrap(),
        ["session", "start", "--expect=a", "--expect=b", "--project=m/p", "--prompt=hi", "--timeout=5m", "--wait=true"]
    );
    assert_eq!(t("session_get").args(&v(r#"{"session_id":"s_1"}"#)).unwrap(), ["session", "get", "--", "s_1"]);
    assert_eq!(t("message_ack").args(&v(r#"{"message_id":["a","b"]}"#)).unwrap(), ["message", "ack", "--", "a", "b"]);
    assert_eq!(
        t("session_events").args(&v(r#"{"session_id":"s","limit":3}"#)).unwrap(),
        ["session", "events", "--limit=3", "--", "s"]
    );
    assert_eq!(t("session_events").args(&v(r#"{"session_id":"s","limit":1.5}"#)).unwrap_err(), "limit: a whole number");
    assert_eq!(t("message_send").args(&v(r#"{}"#)).unwrap_err(), "to is required");
    assert_eq!(t("session_get").args(&v(r#"{}"#)).unwrap_err(), "session_id is required");
    assert_eq!(
        t("message_ack").args(&v(r#"{"message_id":[]}"#)).unwrap_err(),
        "message_id is required: a list of strings"
    );
}

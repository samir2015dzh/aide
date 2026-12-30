//! The tools are the Go CLI's, word for word (tests/golden/tools.json, its
//! cli.Tools), and the arguments they make are Go's (Tool.Args).

#[test]
fn tools_are_gos() {
    let tools = serde_json::to_value(aide_cli::tools()).unwrap();
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/tools.json");
    aide_fakes::golden::text(path, &format!("{tools:#}\n"));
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
    assert_eq!(
        t("message_ack").args(&v(r#"{"message_id":["a"],"held":true}"#)).unwrap(),
        ["message", "ack", "--held=true", "--", "a"]
    );
    // What starts with a dash is a value all the same.
    let answer = t("session_answer");
    assert_eq!(
        answer.args(&v(r#"{"session_id":"-s_x","choose":["Yes","2"],"wait":true,"text":"--danger"}"#)).unwrap(),
        ["session", "answer", "--choose=Yes", "--choose=2", "--text=--danger", "--wait=true", "--", "-s_x"]
    );
    assert!(answer.args(&v("{}")).is_err(), "the session id is required");
    assert!(answer.args(&v(r#"{"session_id":"s","wait":"yes"}"#)).is_err(), "wait is a boolean");
}

/// Embedded, an agent the owner did not approve yet is told so without the
/// relay being asked, and a usage error is a document too.
#[tokio::test]
async fn exec_without_a_grant() {
    let ask = async |relay_url: &str, args: &[&str]| {
        let identity = aide_cli::Identity {
            relay_url: relay_url.into(),
            owner_id: "o_x".into(),
            key: aide_identity::SoftwareKey::generate(),
            root_chain: Default::default(),
            grant: None,
            inbox_key: vec![],
            takes_messages: String::new(),
            inbox_registered: String::new(),
        };
        let connector = aide_peer::Connector::Network;
        let opts = aide_cli::ExecOptions { identity, connector, peer: None, adopted: None, inbox_registered: None };
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        let (doc, code) = aide_cli::exec(opts, &args).await;
        (serde_json::from_str::<serde_json::Value>(&doc).unwrap(), code)
    };
    let (d, code) = ask("http://relay.invalid", &["project", "list"]).await;
    assert_eq!((&d["ok"], &d["error"]["kind"], code), (&false.into(), &"not_paired".into(), 3), "{d}");
    let (d, code) = ask("", &["session", "get"]).await;
    assert_eq!((&d["ok"], code), (&false.into(), 2), "{d}");
}

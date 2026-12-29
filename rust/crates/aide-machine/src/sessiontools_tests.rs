//! A session's tools: writing to the owner's other agents (Go covers these
//! end to end alone), what they may write, and what goes with a session.

use std::collections::HashMap;

use aide_identity::{ContactInfo, Signer as _, SoftwareKey};
use aide_proto::aide::inbox::v1::Message;
use aide_provider::Info;

use super::{ToolRequest, agent_for, session_write_policy};
use crate::defaults::DSH_AGENT;
use crate::machine::test_machine;
use crate::store::{Project, SessionRow};

fn agent(inbox: &str, name: &str) -> ContactInfo {
    ContactInfo {
        inbox: inbox.into(),
        name: name.into(),
        kind: "mcp".into(),
        key: SoftwareKey::generate().public(),
        inbox_key: Vec::new(),
        takes_messages: String::new(),
        tier: String::new(),
        category: String::new(),
        category_machine_id: String::new(),
    }
}

/// An agent is written to by its address or its name, maybe with a name
/// under it; "@name" is a woken name, under one agent alone.
#[test]
fn an_agent_by_address_or_name() {
    let list = [agent("c_muse", "Muse"), agent("c_grok", "Grok Bot"), agent("c_a", "Twin"), agent("c_b", "Twin")];
    let list = [&list[..], &[agent("c_slash", "a/b")]].concat();
    let woken: HashMap<String, Vec<String>> = [
        ("c_muse".to_string(), vec!["tech-demos".to_string(), "both".into()]),
        ("c_grok".to_string(), vec!["both".into()]),
    ]
    .into();
    let to = |to: &str| {
        agent_for(to, &list, &woken).map(|(c, conv)| (c.inbox, conv)).map_err(|e| e.message.unwrap_or_default())
    };
    for (at, inbox, conv) in [
        ("c_muse", "c_muse", ""),
        ("Muse", "c_muse", ""),
        ("Grok Bot/Tech Demos", "c_grok", "tech-demos"),
        ("c_grok/t1", "c_grok", "t1"),
        ("a/b", "c_slash", ""),
        ("a/b/c", "c_slash", "c"),
        ("@Tech Demos", "c_muse", "tech-demos"),
    ] {
        assert_eq!(to(at), Ok((inbox.into(), conv.into())), "{at:?}");
    }
    for (at, why) in [
        ("Nobody", r#"no agent "Nobody" among the owner's: see message_contacts"#),
        ("c_none/t", r#"no agent "c_none" among"#),
        ("Twin", r#"2 agents are called "Twin": give an address"#),
        ("@both", "@both is a woken name of 2 agents: write <agent>/both"),
        ("@none", "@none is a woken name of 0 agents"),
        ("Muse/--", "a name has a letter or a digit"),
    ] {
        let e = to(at).expect_err(at);
        assert!(e.contains(why), "{at:?}: {e}");
    }
}

/// What is said before the post office is asked, and that a message waits
/// while the machine is not connected.
#[tokio::test]
async fn a_message_that_cannot_go_says_why() {
    let (_dir, n) = test_machine();
    for (text, to, why) in [
        (" ", "Muse", "the message is empty"),
        ("hi", "", "no such session"),
        ("hi", "m_other", "sessions write to agents, not to other sessions"),
        ("hi", "s_other", "sessions write to agents, not to other sessions"),
        ("hi", "Muse", "this machine is not connected: messages wait until it is"),
    ] {
        let req = ToolRequest { text: text.into(), to: to.into(), ..Default::default() };
        let e = n.tool_send("s1", &req).await.expect_err(why);
        assert_eq!(e.message.as_deref(), Some(why), "{text:?} to {to:?}");
    }
    let e = n.tool_contacts().await.expect_err("not connected");
    assert_eq!(e.message.as_deref(), Some("this machine is not connected: messages wait until it is"));
}

/// An archived or deleted session leaves nothing behind in memory.
/// TestForgetSession.
#[test]
fn forget_session() {
    let (_dir, n) = test_machine();
    n.tools().path = "/tmp/x.sock".into();
    assert!(n.mcp_servers("s1").len() == 1 && n.tools().by_id.len() == 1, "no token made");
    for s in ["s1", "s2"] {
        let to = aide_proto::aide::inbox::v1::Address { session: s.into(), ..Default::default() };
        let to = buffa::MessageField::some(to);
        n.took_chain(&Message { to, trace_id: "t".into(), hop: 1, ..Default::default() });
        n.acc().session_usage_tokens.insert(s.into(), 1);
        n.m4_2.burn_live.lock().unwrap().insert(s.into(), Default::default());
        n.m3_4.ws_reqs.lock().unwrap().insert(s.into(), Default::default());
    }
    n.handed_to_turn("s1", "m");
    n.forget_session("s1");
    let t = n.tools();
    assert!(t.by_id.is_empty() && t.tokens.is_empty(), "its tools: {:?}", t.by_id);
    drop(t);
    assert_ne!(n.chain_from("s1").0, "t", "its chain");
    assert_eq!(n.chain_from("s2").0, "t", "the other's chain");
    assert!(n.handed("s1").is_empty(), "what its turn took");
    let only_s2 = |k: Vec<String>| assert_eq!(k, ["s2"]);
    only_s2(n.acc().session_usage_tokens.keys().cloned().collect());
    only_s2(n.m4_2.burn_live.lock().unwrap().keys().cloned().collect());
    only_s2(n.m3_4.ws_reqs.lock().unwrap().keys().cloned().collect());
}

/// Which modes let a session's tools write files, and which let them run a
/// verify command: one not known to allow it does not.
/// TestSessionWritePolicyFailClosed.
#[test]
fn session_write_policy_fail_closed() {
    for (agent, mode, preset, write, verify) in [
        ("claude", "plan", None, false, false),
        ("claude", "default", None, false, false),
        ("claude", "dontAsk", None, false, false),
        ("claude", "acceptEdits", None, true, false),
        ("claude", "acceptEdits", Some("read-only"), false, false),
        ("claude", "", Some("workspace-write"), true, false),
        (DSH_AGENT, "", Some("read-only"), false, false),
        (DSH_AGENT, "custom-ro", None, false, false),
        (DSH_AGENT, "workspace-write", None, true, false),
        (DSH_AGENT, "danger-full-access", None, true, true),
    ] {
        let row = SessionRow { agent: agent.into(), mode: mode.into(), ..Default::default() };
        let proj = preset.map(|p| Project { dsh_preset: p.to_string(), ..Default::default() });
        let got = session_write_policy(&row, proj.as_ref(), &Info::default());
        assert_eq!(got, (write, verify), "{agent} {mode:?} in a project of {preset:?}");
    }
}

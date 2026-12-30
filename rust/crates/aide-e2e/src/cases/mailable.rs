use aide_e2e::*;
use aide_identity::{Signer, SoftwareKey, marshal_public_key};

/// 工单 #161: the owner's list of agents says whether a message can go to
/// each, as the post office knows it. An agent that joined and never
/// registered an inbox is listed not mailable (the apps' roster then says it
/// can't take messages and the chat box says so before anything is sent); one
/// logged in with Aide's command line, which registers its inbox, is mailable,
/// and the owner hears of it without asking again.
pub fn TestMailable(t: &T) {
    let w = OwnerMac::fake(t);
    let mailable = |label: &str| {
        let l = w.app().list_clients(Default::default()).ok()?.clients;
        l.into_iter().find(|c| c.label == label)?.mailable
    };

    // Joined at the relay, no inbox: listed, not mailable.
    let joiner = rv1::Joiner {
        kind: rv1::JoinKind::JOIN_KIND_AGENT.into(),
        public_key: marshal_public_key(&SoftwareKey::generate().public()),
        label: "No inbox".into(),
        ..Default::default()
    };
    let req = rv1::LogInRequest {
        account: ACCOUNT.into(),
        password: PASSWORD.into(),
        joiner: joiner.into(),
        ..Default::default()
    };
    let config = aide_peer::client_config(w.server.parse().or_fatal(t, "the relay's address"));
    let transport = aide_cli::public::PublicTransport { connector: aide_peer::Connector::Network };
    let relay = rv1::RelayPublicServiceClient::new(transport, config);
    block(relay.log_in(req)).or_fatal(t, "join at the relay");
    let says = |label: &str, want: bool| {
        let what = format!("the agent {label} listed, mailable {want}");
        eventually(t, secs(30), &what, || mailable(label) == Some(want));
    };
    says("No inbox", false);

    // Logged in with the command line, which registers its inbox: mailable.
    w.login_agent(&[format!("AIDE_HOME={}", join(&[&w.tmp, "agent-inbox"]))], "With inbox", None);
    says("With inbox", true);
    let m = mailable("No inbox");
    if m != Some(false) {
        fatal!(t, "the agent with no inbox: mailable {m:?}");
    }
}

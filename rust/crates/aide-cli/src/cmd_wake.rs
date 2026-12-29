//! message wake (message.go, docs/agent-names.md §7.2): asks for a one-time
//! link with which the owner sets up the caller's doorbell: the webhook's
//! key goes from the owner to Aide, never through the agent.

use aide_proto::aide::relay::v1::WakeLinkRequest;

use crate::app::{App, messages};
use crate::cmd_session::closing;
use crate::errors::{EXIT_USAGE, Failure, Result};
use crate::flags::Parsed;
use crate::gotime::{of_ts, time_json};
use crate::obj;

pub(crate) async fn wake(a: &mut App, p: &Parsed) -> Result<()> {
    let url = p.str("url").trim().to_string();
    let (c, _) = a.connect(|_| Vec::new()).await?;
    let r = async {
        let ms = messages(&c).await?;
        // The key from a file (工单 #228): it goes to the relay's vault,
        // never through the agent's model or its output.
        let authorization =
            secret_of(&p.str("authorization-file"), "the key", "give the file that holds the Authorization value")?;
        let signing_secret = secret_of(
            &p.str("signing-secret-file"),
            "the signing secret",
            "give the file that holds the whsec_… secret your endpoint checks",
        )?;
        let req = WakeLinkRequest {
            name: a.as_.clone(),
            url: url.clone(),
            authorization,
            signing_secret,
            ..Default::default()
        };
        Ok(ms.wake_link(req).await?.into_owned())
    }
    .await;
    let res = closing(&c, r)?;
    let tell = wake_tell(if res.page.is_empty() { &res.link } else { &res.page }, !url.is_empty());
    let problems: Vec<String> = res.problems.iter().map(|p| p.message.clone()).collect();
    if a.text() {
        for p in problems {
            a.say(format!("Put right first: {p}"));
        }
        a.say(format!("Tell your owner: {tell}"));
        return Ok(());
    }
    let expires = res.expires_at.as_option().cloned().unwrap_or_default();
    let mut w = obj! {"link" => &res.link, "expires_at" => time_json(Some(of_ts(&expires)))};
    if !res.page.is_empty() {
        w.push("page", &res.page);
    }
    if !problems.is_empty() {
        w.push("problems", problems);
    }
    a.report(None, vec![("wake".into(), w), ("tell_owner".into(), tell.into())])
}

/// What the file at path holds; nothing where none is named.
fn secret_of(path: &str, what: &str, hint: &str) -> Result<String> {
    if path.is_empty() {
        return Ok(String::new());
    }
    let b = crate::cmd_session::read_file(path)
        .map_err(|e| Failure::exit(EXIT_USAGE, "usage", format!("can't read {what}: {e}")).hint(hint))?;
    Ok(String::from_utf8_lossy(&b).trim().to_string())
}

/// wakeTell is what an agent tells its owner about a wake link, as the MCP
/// gateway's message_wake says it: it waits in the owner's Aide apps too
/// (工单 #228); given, the owner only approves it.
fn wake_tell(link: &str, given: bool) -> String {
    let place = if link.starts_with("aide://") || link.contains("/wake/") {
        "on a device with the Aide app"
    } else {
        "signed in to Aide"
    };
    let what = if given {
        "check the webhook and its key's fingerprint there, and approve"
    } else {
        "paste the webhook's URL and key there"
    };
    format!(
        "It is waiting in your Aide app (Needs You); or open {link} {place}. Then {what} (it works once, for 30 minutes)."
    )
}

//! What the owner needs of `internal/machine` even without a machine of its
//! own (a phone's): pure helpers, here until the Rust machine (工单 #320 M)
//! takes them.

/// `SanitizeName`: a machine's name as it keeps it: lowercase letters,
/// digits and `-`, "machine" when nothing is left.
pub fn sanitize_name(s: &str) -> String {
    let s = clean_name(s);
    if s.is_empty() { "machine".to_string() } else { s }
}

/// `CleanName`: `sanitize_name` without the fallback: "" when nothing is
/// left (a name all Chinese, say), which a rename refuses.
pub fn clean_name(s: &str) -> String {
    let lower: String = s.trim().chars().map(aide_base::unicode::to_lower).collect();
    let lower = lower.strip_suffix(".local").unwrap_or(&lower);
    // nameRE, `[^a-z0-9-]+`, replaced by "-".
    let mut out = String::with_capacity(lower.len());
    let mut run = false;
    for c in lower.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' {
            out.push(c);
            run = false;
        } else if !run {
            out.push('-');
            run = true;
        }
    }
    let mut s = out.trim_matches('-').to_string();
    if s.len() > 63 {
        s = s[..63].trim_matches('-').to_string();
    }
    s
}

/// `Version`: what this build says it is (set at build time, as Go's
/// ldflags set machine.Version).
pub const VERSION: &str = aide_cli::VERSION;

use aide_identity::Trust;
use aide_identity::pb::Credentials;
use aide_proto::aide::relay::v1::{JoinKind, Joiner, LogInRequest, LogInResponse};
use connectrpc::ErrorCode;

/// `LogInTo` logs in to the server at relay_url with the account and
/// password, as j, and checks what it answered (CheckLogIn).
pub(crate) async fn log_in_to(
    public: &crate::relay::Public,
    account: &str,
    password: &str,
    j: &Joiner,
) -> crate::Result<LogInResponse> {
    if account.trim().is_empty() || password.is_empty() {
        return Err(crate::Error::new(ErrorCode::InvalidArgument, "the account and the password are needed"));
    }
    let res = public
        .log_in(LogInRequest {
            account: account.to_string(),
            password: password.to_string(),
            joiner: buffa::MessageField::some(j.clone()),
            ..Default::default()
        })
        .await?
        .into_owned();
    check_log_in(&res, j)?;
    Ok(res)
}

/// `CheckLogIn` verifies what a server answered a login (or a setup) with.
pub(crate) fn check_log_in(res: &LogInResponse, j: &Joiner) -> crate::Result<()> {
    use aide_identity::pb::__buffa::oneof::credentials::Subject;
    let trust = Trust::new(res.owner_id.clone());
    let chain = res.root_chain.as_option().cloned().unwrap_or_default();
    trust
        .accept_root_chain(&chain)
        .map_err(|e| crate::plain(format!("the server's root chain does not check out: {e}")))?;
    let cred = Box::new(res.credential.as_option().cloned().unwrap_or_default());
    let subject = match j.kind.as_known() {
        Some(JoinKind::JOIN_KIND_DEVICE) => Some(Subject::DeviceCert(cred)),
        Some(JoinKind::JOIN_KIND_MACHINE) => Some(Subject::MachineCert(cred)),
        Some(JoinKind::JOIN_KIND_AGENT) => Some(Subject::Grant(cred)),
        _ => None,
    };
    let creds = Credentials { root_chain: res.root_chain.clone(), subject, ..Default::default() };
    let sub = trust
        .verify_credentials(&creds, std::time::SystemTime::now())
        .map_err(|e| crate::plain(format!("the server's answer does not check out: {e}")))?;
    if aide_identity::parse_public_key(&j.public_key).ok() != Some(sub.public_key) {
        return Err(crate::plain("the server signed another key"));
    }
    if !j.machine_public_key.is_empty() {
        let mc = res.machine_cert.as_option().cloned().unwrap_or_default();
        let (_, pub_key) = trust.verify_machine_cert(&mc).map_err(crate::plain)?;
        if aide_identity::parse_public_key(&j.machine_public_key).ok() != Some(pub_key) {
            return Err(crate::plain("the server signed another machine's key"));
        }
    }
    Ok(())
}

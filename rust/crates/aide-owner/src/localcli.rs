//! `localcli.go`: this computer's `aide` CLI, logged in through this
//! device (work order #39, docs/accounts.md §3.1). The CLI keeps its own
//! key: it asks over the local socket (this user's alone) for a grant for
//! it, and this device, logged in as the owner, has the server sign and
//! publish one, as a password login would give an agent. Nothing about the
//! account or password reaches the CLI, and nothing crosses the network
//! but the grant to sign. Whoever can open the socket already acts as the
//! owner (it can grant itself as much through UpdateClient), so this adds
//! no power.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use aide_identity::pb::{Grant, TaskVisibility};
use aide_proto::aide::local::v1::{IssueLocalClientGrantResponse, LocalCLI};
use aide_proto::aide::relay::v1::PublishGrantRequest;
use buffa::MessageField;
use buffa_types::google::protobuf::Timestamp;
use connectrpc::ErrorCode;
use serde::Deserialize;

use crate::login::{Unsigned, now_ts};
use crate::owner::Owner;
use crate::profiles::Device;
use crate::relay::err_left;
use crate::{Error, Result};

fn ts(t: SystemTime) -> Timestamp {
    let d = t.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
    Timestamp { seconds: d.as_secs() as i64, nanos: d.subsec_nanos() as i32, ..Default::default() }
}

/// The name a CLI asks for, as IssueLocalClient keeps it: its words, one
/// space between them, nothing else that is space or control.
pub(crate) fn clean_label(label: &str) -> String {
    label.split(|c: char| c.is_whitespace() || c.is_control()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}

impl Owner {
    /// `IssueLocalClient` signs and publishes an agent grant for pub_key,
    /// named label: every machine, project and coding agent, its own
    /// tasks, until revoked (as a password login's, pkg/relay
    /// DefaultGrant).
    pub async fn issue_local_client(
        self: &Arc<Self>,
        pub_key: &[u8],
        label: &str,
    ) -> Result<IssueLocalClientGrantResponse> {
        self.require_init()?;
        if aide_identity::parse_public_key(pub_key).is_err() {
            return Err(Error::new(ErrorCode::InvalidArgument, "not a public key"));
        }
        let label = clean_label(label);
        if label.is_empty() || label.len() > 64 {
            return Err(Error::new(ErrorCode::InvalidArgument, "a name is 1 to 64 bytes"));
        }
        let now = SystemTime::now();
        let (owner_id, relay_url, account) = {
            let s = self.state.lock().unwrap();
            (s.owner_id.clone(), s.relay_url.clone(), s.account.clone())
        };
        let g = Grant {
            owner_id: owner_id.clone(),
            grant_id: format!("g_{}", aide_identity::random_code(26).to_lowercase()),
            version: 1,
            client_id: aide_identity::client_id(pub_key),
            client_public_key: pub_key.to_vec(),
            client_label: label.clone(),
            machine_ids: vec!["*".into()],
            project_ids: vec!["*".into()],
            agents: vec!["*".into()],
            task_visibility: TaskVisibility::TASK_VISIBILITY_OWN.into(),
            not_before: MessageField::some(ts(now - Duration::from_secs(60))),
            expires_at: MessageField::some(Timestamp { seconds: aide_identity::NO_EXPIRY_UNIX, ..Default::default() }),
            first_issued_at: MessageField::some(now_ts()),
            ..Default::default()
        };
        let signed = self.sign_root(&[Unsigned::of(&g)]).await?;
        let (ctl, _) = self.control().await?;
        ctl.publish_grant(PublishGrantRequest { grant: MessageField::some(signed[0].clone()), ..Default::default() })
            .await?;
        let _ = self.st.put_grant(&signed[0], false);
        let o = self.clone();
        tokio::spawn(async move { o.refresh_cards().await });
        self.info(
            "this computer's CLI logged in through the app",
            &[("client", g.client_id.clone()), ("grant", g.grant_id.clone()), ("label", label)],
        );
        // The trust is gone once it left meanwhile (工单 #239).
        let Some(trust) = self.state.lock().unwrap().trust.clone() else {
            return Err(err_left());
        };
        Ok(IssueLocalClientGrantResponse {
            relay_url,
            owner_id,
            account,
            root_chain: trust.root_chain().map(MessageField::some).unwrap_or_default(),
            grant: MessageField::some(signed[0].clone()),
            ..Default::default()
        })
    }
}

/// `cliProgram` is the `aide` CLI installed with this aided (beside it, as
/// the app and the installers put them); None when there is none.
pub(crate) fn cli_program() -> Option<PathBuf> {
    let b = aide_base::brandenv::get("CLI_BIN");
    if !b.is_empty() {
        return Some(b.into());
    }
    let exe = std::env::current_exe().ok()?;
    let name = if cfg!(windows) { "aide.exe" } else { "aide" };
    let p = exe.parent()?.join(name);
    match std::fs::metadata(&p) {
        Ok(m) if !m.is_dir() => Some(p),
        _ => None,
    }
}

/// `cliDoc` is the part of the CLI's documents read here
/// (docs/cli-output.md).
#[derive(Deserialize, Default)]
struct CliDoc {
    #[serde(default)]
    ok: bool,
    #[serde(default)]
    error: Option<CliError>,
    #[serde(default)]
    auth: Option<CliAuth>,
    #[serde(default)]
    logout: Option<serde_json::Value>,
}

#[derive(Deserialize, Default)]
struct CliError {
    #[serde(default)]
    message: String,
}

#[derive(Deserialize, Default)]
struct CliAuth {
    #[serde(default)]
    identity: Option<CliIdentity>,
    #[serde(default)]
    home: String,
}

#[derive(Deserialize, Default)]
struct CliIdentity {
    #[serde(default)]
    client: String,
    #[serde(default)]
    client_id: String,
    #[serde(default)]
    owner_id: String,
}

/// "the aide CLI is not installed beside the app".
fn err_no_cli() -> Error {
    Error::new(ErrorCode::FailedPrecondition, "the aide CLI is not installed beside the app")
}

impl Device {
    /// `runCLI` runs the CLI with args and -o json, pointed at this
    /// device's local socket, and decodes its document. A non-zero exit is
    /// not an error by itself: the document says what happened.
    async fn run_cli(&self, args: &[&str]) -> std::result::Result<CliDoc, String> {
        let Some(bin) = cli_program() else {
            return Err("no aide CLI beside aided".into());
        };
        let mut cmd = std::process::Command::new(&bin);
        cmd.args(args).args(["-o", "json"]);
        crate::proc::hide_window(&mut cmd);
        let sock = self.sock.lock().unwrap().clone();
        for kv in aide_base::brandenv::both("APP_SOCKET", &sock) {
            let (k, v) = kv.split_once('=').unwrap_or((&kv, ""));
            cmd.env(k, v);
        }
        cmd.stdin(std::process::Stdio::null());
        let mut cmd = tokio::process::Command::from(cmd);
        cmd.kill_on_drop(true);
        let out = match tokio::time::timeout(Duration::from_secs(90), cmd.output()).await {
            Err(_) => return Err("signal: killed".into()),
            Ok(Err(e)) => return Err(e.to_string()),
            Ok(Ok(out)) => out,
        };
        if out.stdout.is_empty() && !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            if !stderr.is_empty() {
                return Err(stderr);
            }
            return Err(exit_text(&out.status));
        }
        serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())
    }

    /// `LocalCLI` is this computer's CLI as `aide auth status` reports it:
    /// logged in as the owner's, its name and grant as this device lists the
    /// owner's agents.
    pub async fn local_cli(&self) -> LocalCLI {
        let mut out = LocalCLI { found: cli_program().is_some(), ..Default::default() };
        if !out.found {
            return out;
        }
        let doc = match self.run_cli(&["auth", "status"]).await {
            Ok(d) => d,
            Err(e) => {
                out.error = e;
                return out;
            }
        };
        if let Some(a) = doc.auth {
            out.home = a.home;
            if let Some(id) = a.identity.filter(|id| !id.client_id.is_empty()) {
                out.logged_in = true;
                out.label = id.client;
                out.client_id = id.client_id;
                let o = self.owner();
                let owner_id = o.state.lock().unwrap().owner_id.clone();
                out.same_owner = !owner_id.is_empty() && id.owner_id == owner_id;
                if out.same_owner
                    && let Ok(list) = o.list_clients().await
                {
                    // Its name and grant as this device lists the owner's agents.
                    for c in list.iter().filter(|c| c.client_id == out.client_id && !c.revoked) {
                        out.grant_id = c.grant_id.clone();
                        if !c.label.is_empty() {
                            out.label = c.label.clone();
                        }
                    }
                }
            }
        }
        out
    }

    /// `LogInLocalCLI` has the CLI log in through this device (aide auth
    /// login --from-app), and reports it after.
    pub async fn log_in_local_cli(&self, label: &str) -> Result<LocalCLI> {
        let o = self.owner();
        o.require_init()?;
        if cli_program().is_none() {
            return Err(err_no_cli());
        }
        let mut args = vec!["auth", "login", "--from-app"];
        if !label.is_empty() {
            args.extend(["--name", label]);
        }
        let doc = self.run_cli(&args).await.map_err(|e| Error::new(ErrorCode::Unavailable, e))?;
        if !doc.ok
            && let Some(e) = doc.error
        {
            return Err(Error::new(ErrorCode::FailedPrecondition, e.message));
        }
        Ok(self.local_cli().await)
    }

    /// `LogOutLocalCLI` logs the CLI out: its grant revoked (aide auth
    /// logout, which asks this device to revoke it), its key and grant
    /// forgotten.
    pub async fn log_out_local_cli(&self) -> Result<LocalCLI> {
        if cli_program().is_none() {
            return Err(err_no_cli());
        }
        let doc = self.run_cli(&["auth", "logout"]).await.map_err(|e| Error::new(ErrorCode::Unavailable, e))?;
        let _ = doc.logout;
        if !doc.ok
            && let Some(e) = doc.error
        {
            return Err(Error::new(ErrorCode::FailedPrecondition, e.message));
        }
        Ok(self.local_cli().await)
    }
}

/// Go's `*exec.ExitError` text.
fn exit_text(st: &std::process::ExitStatus) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = st.signal() {
            return format!("signal: {}", signal_name(sig));
        }
    }
    format!("exit status {}", st.code().unwrap_or(-1))
}

#[cfg(unix)]
fn signal_name(sig: i32) -> String {
    match sig {
        9 => "killed".into(),
        15 => "terminated".into(),
        2 => "interrupt".into(),
        n => format!("signal {n}"),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn labels() {
        assert_eq!(super::clean_label("  my\tlaptop\u{0007} cli \n"), "my laptop cli");
        assert_eq!(super::clean_label("\u{3000}"), "");
    }
}

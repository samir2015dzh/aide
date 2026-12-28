//! `agentaccounts.go`: several accounts for one coding agent (工单 #191,
//! docs/agent-accounts.md).
//!
//! An account is only a folder: Aide makes it under its data folder
//! (accounts/<agent>/<id>) and points the agent's process at it with the
//! variable the agent reads its home from (Claude Code's CLAUDE_CONFIG_DIR,
//! Codex's CODEX_HOME, Antigravity's GEMINI_HOME); the agent writes its own
//! sign-in there when the owner signs it in. Aide never reads, copies,
//! moves or rewrites a credential: not the agent's normal home's, not an
//! account folder's.
//!
//! One account of each agent is the active one ("" the system default, the
//! agent's normal home, as without accounts). New sessions start with it and
//! keep it for their life, resumes included; the agent's checks, its
//! sign-in from Aide, its models and its plan usage go with it. What a
//! check found of the models, the sign-in and the plan usage is kept apart
//! for each account (account_key), so nothing of one shows for another.

use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::SystemTime;

use aide_proto::aide::machine::v1::{
    AgentAccount as AgentAccountPb, AgentAccountSignIn, AgentLoginState, ChangeAgentAccountRequest,
    ChangeAgentAccountResponse, change_agent_account_request::Change,
};
use aide_proto::aide::session::v1::{FailureKind, SessionStatus};
use aide_provider::{Homed, Info};
use buffa::{EnumValue, MessageField};
use connectrpc::ErrorCode;
use serde::{Deserialize, Serialize};

use crate::audit::AuditRecord;
use crate::checks::timestamp;
use crate::m4_2_state::Acc;
use crate::machine::Core;
use crate::sessions::reason;
use crate::{Machine, Result, cerr};

/// `kAgentAccounts`.
pub(crate) const K_AGENT_ACCOUNTS: &str = "agent_accounts";

/// `accountLabelMax`: the longest label, in characters.
const ACCOUNT_LABEL_MAX: usize = 40;

/// `accountIDRE`: an account's id is Aide's own, 16 hex digits; nothing
/// else is taken for one, so an id is never a path.
static ACCOUNT_ID_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"^[0-9a-f]{16}$").expect("account id regexp"));

/// `agentAccount`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct AgentAccount {
    #[serde(default)]
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) seen: Option<AccountSeen>,
}

/// `accountSeen`: what an account's sign-in was when last checked, and the
/// account as the agent named it then (工单 #294; "" none named).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct AccountSeen {
    #[serde(default)]
    pub(crate) sign_in: i32,
    #[serde(default, with = "go_time_field")]
    pub(crate) at: Option<SystemTime>,
    #[serde(default, rename = "as", skip_serializing_if = "String::is_empty")]
    pub(crate) r#as: String,
}

impl AccountSeen {
    fn new(s: AgentAccountSignIn, at: SystemTime) -> AccountSeen {
        AccountSeen { sign_in: s as i32, at: Some(at), r#as: String::new() }
    }
}

/// Go's `time.Time` in JSON: RFC 3339, the zero time for none.
mod go_time_field {
    use std::time::SystemTime;

    use serde::{Deserialize, Deserializer, Serializer};

    const ZERO: &str = "0001-01-01T00:00:00Z";

    pub(crate) fn serialize<S: Serializer>(t: &Option<SystemTime>, s: S) -> Result<S::Ok, S::Error> {
        match t {
            Some(t) => s.serialize_str(&crate::go_time_json(*t)),
            None => s.serialize_str(ZERO),
        }
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<SystemTime>, D::Error> {
        let s = Option::<String>::deserialize(d)?.unwrap_or_default();
        if s.is_empty() || s == ZERO {
            return Ok(None);
        }
        Ok(crate::parse_go_time(&s))
    }
}

/// `agentAccounts`: one agent's accounts, the active one, and what the
/// system default's sign-in was when it was last active.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct AgentAccounts {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) list: Vec<AgentAccount>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) active: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) default: Option<AccountSeen>,
}

impl AgentAccounts {
    pub(crate) fn find(&self, id: &str) -> Option<usize> {
        self.list.iter().position(|x| x.id == id)
    }

    fn by_id(&self, id: &str) -> AgentAccount {
        self.find(id).map(|i| self.list[i].clone()).unwrap_or_default()
    }

    /// `setSeen`: keeps what account id's sign-in was ("" the system
    /// default's).
    pub(crate) fn set_seen(&mut self, id: &str, s: Option<AccountSeen>) {
        let Some(s) = s else { return };
        if id.is_empty() {
            self.default = Some(s);
        } else if let Some(i) = self.find(id) {
            self.list[i].seen = Some(s);
        }
    }
}

/// `activeID` of an agent's accounts (none: the system default).
pub(crate) fn active_id(acc: &Acc, agent: &str) -> String {
    acc.accounts.get(agent).map(|a| a.active.clone()).unwrap_or_default()
}

/// `find` of an agent's accounts (none: not listed).
pub(crate) fn listed(acc: &Acc, agent: &str, id: &str) -> bool {
    acc.accounts.get(agent).and_then(|a| a.find(id)).is_some()
}

/// `accountKey`: what what is kept of agent for account is kept under: the
/// agent's name for the system default, "<agent>@<id>" for one Aide added.
pub(crate) fn account_key(agent: &str, account: &str) -> String {
    if account.is_empty() { agent.to_string() } else { format!("{agent}@{account}") }
}

/// `accountSuffix`: what a key for the system default gets added for
/// another account: "" or "@<id>".
pub(crate) fn account_suffix(key: &str) -> String {
    match key.split_once('@') {
        Some((_, id)) => format!("@{id}"),
        None => String::new(),
    }
}

/// `accountDir`: the folder of agent's account id under root: refused for
/// an id that is not Aide's own or an agent name that could leave root.
pub(crate) fn account_dir(root: &Path, agent: &str, id: &str) -> std::result::Result<PathBuf, String> {
    if !ACCOUNT_ID_RE.is_match(id) || agent.is_empty() || agent.contains(['/', '\\', '.', ':']) {
        return Err(format!("no account {id:?} of {agent:?}"));
    }
    Ok(root.join(agent).join(id))
}

/// `removeAccountDir`: deletes the folder Aide made for agent's account id,
/// and nothing else: not a folder outside root, not what a link in it
/// points to (a link itself is removed, never followed).
pub(crate) fn remove_account_dir(root: &Path, agent: &str, id: &str) -> std::result::Result<(), String> {
    let dir = account_dir(root, agent, id)?;
    match std::fs::symlink_metadata(&dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(&dir).map_err(|e| e.to_string()),
        Ok(_) => std::fs::remove_file(&dir).map_err(|e| e.to_string()),
    }
}

/// `loginCommand`: what the owner runs in a terminal on the machine to
/// sign agent in to the account at dir, for an agent Aide does not sign in
/// itself (Codex); "" for the others.
pub(crate) fn login_command(agent: &str, dir: &str, goos: &str) -> String {
    if agent != "codex" || dir.is_empty() {
        return String::new();
    }
    if goos == "windows" {
        // PowerShell, a Windows terminal's own.
        return format!("$env:CODEX_HOME='{}'; codex login", dir.replace('\'', "''"));
    }
    format!("CODEX_HOME='{}' codex login", dir.replace('\'', r"'\''"))
}

/// `accountSeenOf`: what a check found of the account in use's sign-in;
/// None for an agent not found.
pub(crate) fn account_seen_of(i: &Info) -> Option<AccountSeen> {
    if !i.available {
        return None;
    }
    let s = if i.logged_in {
        AgentAccountSignIn::AGENT_ACCOUNT_SIGN_IN_SIGNED_IN
    } else if i.login_unconfirmed {
        AgentAccountSignIn::AGENT_ACCOUNT_SIGN_IN_UNCONFIRMED
    } else {
        AgentAccountSignIn::AGENT_ACCOUNT_SIGN_IN_SIGNED_OUT
    };
    let mut seen = AccountSeen::new(s, i.checked_at.unwrap_or_else(SystemTime::now));
    seen.r#as = i.signed_in_as.clone();
    Some(seen)
}

fn missing() -> crate::Error {
    reason(ErrorCode::NotFound, "account_missing", "no such account of this agent here", &[])
}

/// `accountGone`: why a process of an account removed since does not
/// start.
pub(crate) fn account_gone() -> aide_provider::Error {
    aide_provider::fail(
        FailureKind::FAILURE_KIND_START_FAILED,
        "the account this session started with was removed from Aide, and its folder with it: start a new session",
    )
}

/// `accountLabel`.
fn account_label(label: &str) -> Result<String> {
    let label = label.trim();
    if label.is_empty() || label.chars().count() > ACCOUNT_LABEL_MAX || label.contains(['\r', '\n', '\t']) {
        return Err(reason(
            ErrorCode::InvalidArgument,
            "account_label",
            format!("an account's name is one line of 1 to {ACCOUNT_LABEL_MAX} characters"),
            &[],
        ));
    }
    Ok(label.to_string())
}

/// A hold of an account (`holdAccount`'s release): let go when dropped.
#[derive(Default)]
pub(crate) struct AccountHold(Option<(Arc<Mutex<Acc>>, String)>);

impl AccountHold {
    /// `release()`.
    pub(crate) fn release(&mut self) {
        if let Some((mu, key)) = self.0.take() {
            let mut acc = mu.lock().unwrap();
            let n = acc.account_holds.entry(key.clone()).or_insert(0);
            *n -= 1;
            if *n <= 0 {
                acc.account_holds.remove(&key);
            }
        }
    }
}

impl Drop for AccountHold {
    fn drop(&mut self) {
        self.release();
    }
}

/// What a process of an agent's account is given (`accountEnv`): its
/// folder's variable, and the account held until `hold` is dropped.
#[derive(Default)]
pub(crate) struct AccountEnv {
    pub(crate) env: Vec<String>,
    pub(crate) hold: AccountHold,
}

/// `accountCheck`: the account a check or a plan-usage reading of agent
/// began under: its key, and the count of agent's selects then (gen). What
/// it found is taken only while that count stands: a select meanwhile,
/// back to the same account included, makes it another account's.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct AccountCheck {
    pub(crate) agent: String,
    pub(crate) key: String,
    pub(crate) generation: u64,
}

/// `accountNowLocked`.
pub(crate) fn account_now_locked(acc: &Acc, agent: &str) -> AccountCheck {
    AccountCheck {
        agent: agent.into(),
        key: account_key(agent, &active_id(acc, agent)),
        generation: acc.account_gen.get(agent).copied().unwrap_or(0),
    }
}

/// `stillLocked`: no account of c's agent was selected since c began.
pub(crate) fn still_locked(acc: &Acc, c: &AccountCheck) -> bool {
    acc.account_gen.get(&c.agent).copied().unwrap_or(0) == c.generation
}

impl Machine {
    /// M4.2's state under Go's `n.mu`.
    pub(crate) fn acc(&self) -> std::sync::MutexGuard<'_, Acc> {
        self.m4_2.mu.lock().unwrap()
    }

    /// `homed`: the built-in agent name when it takes an account folder.
    pub(crate) fn homed(&self, name: &str) -> Option<&dyn Homed> {
        self.cfg.providers.get(name).and_then(|p| p.as_homed()).filter(|h| !h.home_var().is_empty())
    }

    pub(crate) fn accounts_root(&self) -> PathBuf {
        self.cfg.data_dir.join("accounts")
    }

    /// `loadAgentAccounts`.
    pub(crate) fn load_agent_accounts(&self) {
        let mut acc = self.acc();
        acc.accounts = Default::default();
        if let Ok(Some(b)) = self.st.get(K_AGENT_ACCOUNTS)
            && let Ok(m) = serde_json::from_slice(&b)
        {
            acc.accounts = m;
        }
        let root = self.accounts_root();
        let agents: Vec<String> = acc.accounts.keys().cloned().collect();
        for agent in agents {
            let Some(h) = self.homed(&agent) else { continue };
            let a = acc.accounts.get_mut(&agent).unwrap();
            if a.active.is_empty() {
                continue;
            }
            let dir = account_dir(&root, &agent, &a.active);
            let Ok(dir) = dir.ok().filter(|_| a.find(&a.active).is_some()).ok_or(()) else {
                self.warn(
                    "the active account kept for an agent is not one of its accounts; the system default stands",
                    &[("agent", agent.clone())],
                );
                a.active.clear();
                continue;
            };
            let _ = make_dir(&dir); // taken away by hand: the agent signs in again
            h.set_home(&dir.to_string_lossy());
        }
    }

    /// `saveAccountsLocked`.
    pub(crate) fn save_accounts_locked(&self, acc: &Acc) -> Result<()> {
        let b = serde_json::to_vec(&acc.accounts).map_err(crate::plain)?;
        self.st.set(K_AGENT_ACCOUNTS, &b)
    }

    /// `activeAccount`: the id of agent's active account ("" the system
    /// default).
    pub(crate) fn active_account(&self, agent: &str) -> String {
        active_id(&self.acc(), agent)
    }

    /// `activeKey`: account_key for agent's active account.
    pub(crate) fn active_key(&self, agent: &str) -> String {
        account_key(agent, &self.active_account(agent))
    }

    /// `accountNow`: agent's active account, for a check about to begin.
    pub(crate) fn account_now(&self, agent: &str) -> AccountCheck {
        account_now_locked(&self.acc(), agent)
    }

    /// `still`.
    pub(crate) fn still(&self, c: &AccountCheck) -> bool {
        still_locked(&self.acc(), c)
    }

    /// The variable a process of agent's account is given, without holding
    /// it ("" the system default: nothing).
    pub(crate) fn account_vars(
        &self,
        agent: &str,
        account: &str,
    ) -> std::result::Result<Vec<String>, aide_provider::Error> {
        if account.is_empty() {
            return Ok(Vec::new());
        }
        let h = self.homed(agent).ok_or_else(account_gone)?;
        let dir = account_dir(&self.accounts_root(), agent, account).map_err(|_| account_gone())?;
        if !listed(&self.acc(), agent, account) {
            return Err(account_gone());
        }
        Ok(vec![format!("{}={}", h.home_var(), dir.to_string_lossy())])
    }

    /// `accountEnv`: what a process of agent for account is given: its
    /// folder's variable ("" the system default: nothing). An account
    /// removed since is refused: what its sessions knew went with its
    /// folder. The account is held until the hold is dropped, which the
    /// caller does once the process is no longer starting.
    pub(crate) fn account_env(
        &self,
        agent: &str,
        account: &str,
    ) -> std::result::Result<AccountEnv, aide_provider::Error> {
        if account.is_empty() {
            return Ok(AccountEnv::default());
        }
        let h = self.homed(agent).ok_or_else(account_gone)?;
        let dir = account_dir(&self.accounts_root(), agent, account).map_err(|_| account_gone())?;
        let hold = self.hold_account(agent, account).ok_or_else(account_gone)?;
        Ok(AccountEnv { env: vec![format!("{}={}", h.home_var(), dir.to_string_lossy())], hold })
    }

    /// `holdAccount`: takes agent's account for a process about to start
    /// with its folder: it is not removed until the hold is let go. The
    /// system default ("") takes nothing; None for an account no longer
    /// listed.
    pub(crate) fn hold_account(&self, agent: &str, account: &str) -> Option<AccountHold> {
        if account.is_empty() {
            return Some(AccountHold::default());
        }
        let key = account_key(agent, account);
        let mut acc = self.acc();
        if !listed(&acc, agent, account) {
            return None;
        }
        *acc.account_holds.entry(key.clone()).or_insert(0) += 1;
        *acc.account_uses.entry(key.clone()).or_insert(0) += 1;
        Some(AccountHold(Some((self.m4_2.mu.clone(), key))))
    }

    /// `accountHome`: the folder of agent's account ("" the system
    /// default's).
    pub(crate) fn account_home(&self, agent: &str, account: &str) -> String {
        if account.is_empty() {
            return String::new();
        }
        account_dir(&self.accounts_root(), agent, account).map(|d| d.to_string_lossy().into_owned()).unwrap_or_default()
    }

    /// `ChangeAgentAccount`: adds, renames, selects or removes an account
    /// of a coding agent here, on the owner's word.
    pub(crate) async fn change_agent_account(
        self: &Arc<Self>,
        req: &ChangeAgentAccountRequest,
    ) -> Result<ChangeAgentAccountResponse> {
        let agent = req.agent.as_str();
        if self.homed(agent).is_none() {
            return Err(reason(
                ErrorCode::InvalidArgument,
                "account_agent",
                "this coding agent takes no accounts in Aide: only Claude Code, Codex and Antigravity do",
                &[],
            ));
        }
        match &req.change {
            Some(Change::Add(label)) => self.add_account(agent, label),
            Some(Change::Rename(r)) => self.rename_account(agent, &r.id, &r.label),
            Some(Change::Select(id)) => self.select_account(agent, id),
            Some(Change::Remove(id)) => {
                self.remove_account(agent, id).await?;
                Ok(ChangeAgentAccountResponse::default())
            }
            None => Err(cerr(ErrorCode::InvalidArgument, "no change asked")),
        }
    }

    fn add_account(&self, agent: &str, label: &str) -> Result<ChangeAgentAccountResponse> {
        let label = account_label(label)?;
        let mut b = [0u8; 8];
        rand_core::RngCore::fill_bytes(&mut rand_core::OsRng, &mut b);
        let id = crate::rooms::hex(&b);
        let dir = account_dir(&self.accounts_root(), agent, &id).map_err(crate::plain)?;
        make_dir(&dir).map_err(|e| {
            cerr(
                ErrorCode::FailedPrecondition,
                format!("could not make the account's folder: {}", aide_proc::gosys::error_text(&e)),
            )
        })?;
        let (err, out) = {
            let c = self.mu.lock().unwrap();
            let mut acc = self.acc();
            let a = acc.accounts.entry(agent.into()).or_default();
            a.list.push(AgentAccount { id: id.clone(), label, seen: None });
            let x = a.list.last().cloned().unwrap();
            let err = self.save_accounts_locked(&acc).err();
            (err, self.account_proto_locked(&c, &mut acc, agent, &x))
        };
        if let Some(e) = err {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(e);
        }
        self.audit_log(AuditRecord {
            kind: "agent.account".into(),
            subject: "owner".into(),
            decision: "allow".into(),
            detail: format!("{agent} add {id}"),
            ..Default::default()
        });
        Ok(ChangeAgentAccountResponse { account: MessageField::some(out), ..Default::default() })
    }

    fn rename_account(&self, agent: &str, id: &str, label: &str) -> Result<ChangeAgentAccountResponse> {
        let label = account_label(label)?;
        let c = self.mu.lock().unwrap();
        let mut acc = self.acc();
        let Some(a) = acc.accounts.get_mut(agent) else { return Err(missing()) };
        let Some(i) = a.find(id) else { return Err(missing()) };
        a.list[i].label = label;
        let x = a.list[i].clone();
        self.save_accounts_locked(&acc)?;
        let out = self.account_proto_locked(&c, &mut acc, agent, &x);
        Ok(ChangeAgentAccountResponse { account: MessageField::some(out), ..Default::default() })
    }

    /// `selectAccount`: makes id agent's active account: its next
    /// processes run with its folder (sessions running keep theirs), and
    /// the agent is checked again at once, its models and plan usage those
    /// of this account.
    fn select_account(self: &Arc<Self>, agent: &str, id: &str) -> Result<ChangeAgentAccountResponse> {
        let Some(h) = self.homed(agent) else { return Err(missing()) };
        let mut dir = String::new();
        if !id.is_empty() {
            dir = account_dir(&self.accounts_root(), agent, id).map_err(|_| missing())?.to_string_lossy().into_owned();
        }
        let out = {
            let mut c = self.mu.lock().unwrap();
            let mut acc = self.acc();
            let a = acc.accounts.entry(agent.into()).or_default();
            if !id.is_empty() && a.find(id).is_none() {
                return Err(missing());
            }
            if a.active == id {
                let x = a.by_id(id);
                let out = self.account_proto_locked(&c, &mut acc, agent, &x);
                return Ok(ChangeAgentAccountResponse { account: MessageField::some(out), ..Default::default() });
            }
            if acc.logins.get(agent).is_some_and(|l| l.st.state == AgentLoginState::AGENT_LOGIN_STATE_WAITING) {
                return Err(reason(
                    ErrorCode::FailedPrecondition,
                    "account_login_waiting",
                    "a sign-in of this agent is under way: finish or cancel it first",
                    &[],
                ));
            }
            // What the account it leaves showed last, for its row while
            // another is active.
            let seen = c.infos.get(agent).filter(|i| i.available).and_then(account_seen_of);
            let a = acc.accounts.get_mut(agent).unwrap();
            let prev = a.active.clone();
            a.set_seen(&prev, seen);
            a.active = id.to_string();
            if let Err(e) = self.save_accounts_locked(&acc) {
                acc.accounts.get_mut(agent).unwrap().active = prev;
                return Err(e);
            }
            if !dir.is_empty() {
                let _ = make_dir(Path::new(&dir));
            }
            h.set_home(&dir);
            // A check under way is the last account's: not taken for this
            // one (AccountCheck). Nothing it found shows meanwhile; this
            // one's own check is due.
            *acc.account_gen.entry(agent.into()).or_insert(0) += 1;
            c.infos.remove(agent);
            c.pending.insert(agent.into());
            self.swap_usage_locked(&mut acc, agent);
            let x = acc.accounts[agent].by_id(id);
            self.account_proto_locked(&c, &mut acc, agent, &x)
        };
        self.audit_log(AuditRecord {
            kind: "agent.account".into(),
            subject: "owner".into(),
            decision: "allow".into(),
            detail: format!("{agent} select {}", if id.is_empty() { "default" } else { id }),
            ..Default::default()
        });
        self.recheck_account(agent);
        self.kick_status();
        Ok(ChangeAgentAccountResponse { account: MessageField::some(out), ..Default::default() })
    }

    /// `recheck` (customagents.go) as a select needs it: one agent checked
    /// again, in the background, as CheckAgents does. One that ran under an
    /// account no longer active is not taken.
    pub(crate) fn recheck_account(self: &Arc<Self>, name: &str) {
        let Some(p) = self.cfg.providers.get(name).cloned() else { return };
        {
            let mut c = self.mu.lock().unwrap();
            c.infos.remove(name);
            c.pending.insert(name.into());
        }
        let n = self.clone();
        let name = name.to_string();
        tokio::spawn(async move {
            let (mut info, ck) = n.discover_as(&name, p.as_ref(), false).await;
            info.checked_at = Some(SystemTime::now());
            let info = n.steadied(&name, &ck.key, info, false);
            let mut c = n.mu.lock().unwrap();
            if still_locked(&n.acc(), &ck) {
                if n.cfg.providers.get(&name).is_some_and(|q| Arc::ptr_eq(q, &p)) {
                    let i = crate::defaults::with_offers(&c, &name, info);
                    c.infos.insert(name.clone(), i);
                }
                c.pending.remove(&name);
            }
        });
    }

    /// `removeAccount`: forgets agent's account id and deletes the folder
    /// Aide made for it, and only that. Not the active one (select another
    /// first), not one a sign-in or a session at work uses, nor one a
    /// process is starting with (hold_account); its sessions' idle
    /// processes are let go first.
    async fn remove_account(&self, agent: &str, id: &str) -> Result<()> {
        let root = self.accounts_root();
        if account_dir(&root, agent, id).is_err() {
            return Err(missing());
        }
        let key = account_key(agent, id);
        let in_use = || {
            reason(
                ErrorCode::FailedPrecondition,
                "account_in_use",
                "a session, a test or a sign-in is starting with this account: wait for it, or stop it, first",
                &[],
            )
        };
        // refused says why it can't go now.
        let refused = |acc: &Acc| -> Option<crate::Error> {
            let a = acc.accounts.get(agent);
            if a.and_then(|a| a.find(id)).is_none() {
                return Some(missing());
            }
            if a.is_some_and(|a| a.active == id) {
                return Some(reason(
                    ErrorCode::FailedPrecondition,
                    "account_active",
                    "this is the account in use: select another first",
                    &[],
                ));
            }
            if acc
                .logins
                .get(agent)
                .is_some_and(|l| l.st.state == AgentLoginState::AGENT_LOGIN_STATE_WAITING && l.st.account == id)
            {
                return Some(reason(
                    ErrorCode::FailedPrecondition,
                    "account_login_waiting",
                    "a sign-in to this account is under way: finish or cancel it first",
                    &[],
                ));
            }
            if acc.account_holds.get(&key).copied().unwrap_or(0) > 0 {
                return Some(in_use());
            }
            None
        };
        let uses = {
            let acc = self.acc();
            if let Some(e) = refused(&acc) {
                return Err(e);
            }
            acc.account_uses.get(&key).copied().unwrap_or(0)
        };
        if self.sessions.release_account(agent, id) {
            return Err(reason(
                ErrorCode::FailedPrecondition,
                "account_in_use",
                "a session is at work with this account: wait for it, or stop it, first",
                &[],
            ));
        }
        {
            let mut acc = self.acc();
            if let Some(e) = refused(&acc) {
                return Err(e);
            }
            if acc.account_uses.get(&key).copied().unwrap_or(0) != uses {
                // Taken since release_account looked: not removed under it.
                return Err(in_use());
            }
            let a = acc.accounts.get_mut(agent).unwrap();
            let i = a.find(id).unwrap();
            let removed = a.list.remove(i);
            if let Err(e) = self.save_accounts_locked(&acc) {
                acc.accounts.get_mut(agent).unwrap().list.insert(i, removed);
                return Err(e);
            }
            acc.account_uses.remove(&key); // no longer listed: never taken again
        }
        self.audit_log(AuditRecord {
            kind: "agent.account".into(),
            subject: "owner".into(),
            decision: "allow".into(),
            detail: format!("{agent} remove {id}"),
            ..Default::default()
        });
        if let Err(e) = remove_account_dir(&root, agent, id) {
            self.warn("deleting a removed account's folder", &[("agent", agent.into()), ("err", e.clone())]);
            return Err(cerr(
                ErrorCode::Internal,
                format!("the account is forgotten, but its folder could not be deleted: {e}"),
            ));
        }
        self.kick_status();
        Ok(())
    }

    /// `noteAccountSignIn`: keeps what a sign-in from Aide to account
    /// showed, for an account not the active one (the active one's is its
    /// check's).
    pub(crate) fn note_account_sign_in(&self, agent: &str, account: &str, signed_in: bool) {
        let mut acc = self.acc();
        let Some(a) = acc.accounts.get_mut(agent) else { return };
        let s = if signed_in {
            AgentAccountSignIn::AGENT_ACCOUNT_SIGN_IN_SIGNED_IN
        } else {
            AgentAccountSignIn::AGENT_ACCOUNT_SIGN_IN_SIGNED_OUT
        };
        a.set_seen(account, Some(AccountSeen::new(s, SystemTime::now())));
        if let Err(e) = self.save_accounts_locked(&acc) {
            self.warn("keeping an account's sign-in", &[("agent", agent.into()), ("err", crate::go_text(&e))]);
        }
    }

    /// `accountProtoLocked`: account x of agent as the status shows it.
    pub(crate) fn account_proto_locked(
        &self,
        c: &Core,
        acc: &mut Acc,
        agent: &str,
        x: &AgentAccount,
    ) -> AgentAccountPb {
        let active = active_id(acc, agent);
        let mut out = AgentAccountPb { id: x.id.clone(), label: x.label.clone(), ..Default::default() };
        let mut seen = x.seen.clone();
        if x.id.is_empty() {
            if let Some(a) = acc.accounts.get(agent) {
                seen = a.default.clone();
            }
        } else {
            out.dir = account_dir(&self.accounts_root(), agent, &x.id)
                .map(|d| d.to_string_lossy().into_owned())
                .unwrap_or_default();
            out.login_command = login_command(agent, &out.dir, goos());
        }
        if x.id == active {
            // The active one's is what its last check found.
            if let Some(i) = c.infos.get(agent)
                && !c.pending.contains(agent)
                && let Some(s) = account_seen_of(i)
            {
                seen = Some(s);
            }
        }
        let mut r#as = String::new();
        if let Some(s) = &seen {
            out.sign_in = EnumValue::from(s.sign_in);
            if let Some(at) = s.at {
                out.checked_at = MessageField::some(timestamp(at));
            }
            r#as = s.r#as.clone();
        }
        self.account_usage_locked(c, acc, agent, x, &r#as, &mut out); // its name and usage (工单 #294)
        out
    }

    /// `accountsStatusLocked`: agent's accounts for its status (the system
    /// default first), the active one and its folder's variable; none for
    /// an agent that takes no accounts.
    pub(crate) fn accounts_status_locked(
        &self,
        c: &Core,
        acc: &mut Acc,
        agent: &str,
    ) -> (Vec<AgentAccountPb>, String, String) {
        let Some(h) = self.homed(agent) else { return (Vec::new(), String::new(), String::new()) };
        let mut out = vec![self.account_proto_locked(c, acc, agent, &AgentAccount::default())];
        let list = acc.accounts.get(agent).map(|a| a.list.clone()).unwrap_or_default();
        for x in &list {
            out.push(self.account_proto_locked(c, acc, agent, x));
        }
        (out, active_id(acc, agent), h.home_var())
    }

    /// `loginTarget`: the account a sign-in from Aide is for: account, or
    /// the active one when "", and the folder to give the agent when it is
    /// not the active one ("" when it is: its own home is set). The
    /// account is held until the hold is let go, once the sign-in ended.
    pub(crate) fn login_target(&self, agent: &str, account: &str) -> Result<(String, String, AccountHold)> {
        let active = self.active_account(agent);
        if account.is_empty() || account == active {
            let hold = self.hold_account(agent, &active).ok_or_else(missing)?;
            return Ok((active, String::new(), hold));
        }
        let dir = account_dir(&self.accounts_root(), agent, account).map_err(|_| missing())?;
        if self.homed(agent).is_none() {
            return Err(missing());
        }
        let hold = self.hold_account(agent, account).ok_or_else(missing)?;
        let _ = make_dir(&dir); // held: not removed meanwhile
        Ok((account.into(), dir.to_string_lossy().into_owned(), hold))
    }

    /// `sessionSignedIn` (machine.go): what a session of the agent with
    /// account (工单 #191) just showed of its sign-in: the agent's, when
    /// account is the active one; else only that account's, kept for it.
    pub(crate) fn session_signed_in(&self, name: &str, account: &str, signed_in: bool, why: &str) {
        let seen = self.saw_sign_in_kept(&account_key(name, account), signed_in, why);
        let active = {
            let mut c = self.mu.lock().unwrap();
            let active = account == active_id(&self.acc(), name);
            if active
                && let Some(i) = c.infos.get_mut(name)
                && i.available
            {
                // What it rests on now (工单 #180): this run.
                i.logged_in = signed_in;
                i.login_unconfirmed = false;
                i.sign_in_seen = Some(seen);
            }
            active
        };
        if !active {
            self.note_account_sign_in(name, account, signed_in);
        }
    }
}

impl crate::sessions::Sessions {
    /// `activeAccount`, through the machine the sessions are of.
    pub(crate) fn active_account(&self, agent: &str) -> String {
        self.machine().map(|n| n.active_account(agent)).unwrap_or_default()
    }

    /// `accountEnv`, through the machine the sessions are of.
    pub(crate) fn account_env(
        &self,
        agent: &str,
        account: &str,
    ) -> std::result::Result<AccountEnv, aide_provider::Error> {
        match self.machine() {
            Some(n) => n.account_env(agent, account),
            None => Ok(AccountEnv::default()),
        }
    }

    /// `releaseAccount`: lets go of the idle agent processes of agent's
    /// sessions with account, as the idle limit would (their next message
    /// is refused: the account is gone); busy when one is at work (a turn,
    /// a question, work left running in the background), and then none is
    /// let go.
    pub(crate) fn release_account(&self, agent: &str, account: &str) -> bool {
        let idle_or_crashed = |s: EnumValue<SessionStatus>| {
            s == SessionStatus::SESSION_STATUS_IDLE || s == SessionStatus::SESSION_STATUS_CRASHED
        };
        let mut idle = Vec::new();
        for l in self.all_live() {
            let (mine, ps, st) = {
                let st = l.mu.lock().unwrap();
                let mine = st.row.agent == agent && st.row.account == account && st.sess.is_some();
                (mine, st.sess.clone(), st.row.status)
            };
            if !mine {
                continue;
            }
            let bg = ps.as_ref().and_then(|p| p.as_backgrounder()).is_some_and(|b| b.background());
            if !idle_or_crashed(st) || bg {
                return true;
            }
            idle.push(l);
        }
        for l in idle {
            let ps = {
                let mut st = l.mu.lock().unwrap();
                if st.sess.is_some() && idle_or_crashed(st.row.status) {
                    st.row.pgid = 0;
                    st.sess.take()
                } else {
                    None
                }
            };
            if let Some(ps) = ps {
                self.store_quietly(&l); // its group forgotten (工单 #239 S-01)
                tokio::spawn(async move {
                    let _ = ps.close().await;
                });
            }
        }
        false
    }
}

/// `os.MkdirAll(dir, 0o700)`.
pub(crate) fn make_dir(dir: &Path) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(dir)
}

/// `runtime.GOOS`.
pub(crate) fn goos() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        o => o,
    }
}

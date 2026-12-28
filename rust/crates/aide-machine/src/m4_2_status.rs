//! M4.2's part of the machine's status (machine.go's Status): each agent's
//! accounts, update check, plan usage and sign-in from Aide; the readings
//! a status kicks off; what uses quota while nobody watches.

use std::sync::Arc;
use std::time::SystemTime;

use aide_proto::aide::machine::v1::{AgentStatus, MachineStatus};
use aide_provider::Info;
use buffa::MessageField;

use crate::Machine;
use crate::machine::Core;

/// What a status claimed to start once it is out (`kickUsage`,
/// `kickAccounts`).
#[derive(Clone, Copy, Default)]
pub(crate) struct Kicks {
    usage: bool,
    accounts: bool,
}

impl Machine {
    /// One agent's M4.2 part, n.mu held.
    pub(crate) fn m4_2_agent_status(&self, c: &Core, a: &mut AgentStatus, name: &str, i: &Info) {
        let mut acc = self.acc();
        let (accounts, active, var) = self.accounts_status_locked(c, &mut acc, name);
        a.accounts = accounts;
        a.active_account = active;
        a.account_variable = var;
        a.update =
            crate::agentupdate::update_of_locked(&acc, name, &i.version).map(MessageField::some).unwrap_or_default();
        // Asked at its check (工单 #143); Claude Code's is the last reading.
        let usage = if name == "claude" { acc.usage.clone() } else { acc.agent_usage.get(name).cloned() };
        a.usage = usage.map(MessageField::some).unwrap_or_default();
        if name == "claude" || name == "antigravity" {
            // Its sign-in from Aide (工单 #118, #183).
            a.login = Machine::login_of_locked(&acc, name).map(MessageField::some).unwrap_or_default();
        }
    }

    /// The readings a status starts, claimed under n.mu.
    pub(crate) fn m4_2_kicks(&self, c: &Core) -> Kicks {
        let mut acc = self.acc();
        Kicks { usage: self.usage_due(c, &mut acc), accounts: self.accounts_due_locked(c, &mut acc) }
    }

    /// The machine's M4.2 part, n.mu let go.
    pub(crate) fn m4_2_status(self: &Arc<Self>, st: &mut MachineStatus, k: Kicks) {
        let rt = tokio::runtime::Handle::try_current().ok();
        if k.usage {
            let n = self.clone();
            match &rt {
                Some(rt) => drop(rt.spawn(async move { n.refresh_usage().await })),
                None => self.acc().usage_fetch = false,
            }
        }
        if k.accounts {
            let n = self.clone();
            match &rt {
                Some(rt) => drop(rt.spawn(async move { n.read_accounts().await })),
                None => self.acc().acct_round = false,
            }
        }
        st.silent_burns = self.silent_burns(SystemTime::now());
    }
}

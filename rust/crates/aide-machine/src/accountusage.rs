//! `accountusage.go`: every account of a coding agent with its own name
//! and plan usage, read only (工单 #294): the active account's are the
//! agent's own (its check's signed_in_as, its usage of claudeusage.rs);
//! each of the others is asked with its folder, as the active one is,
//! through the same sources — Claude Code's cache, its /usage and (the
//! system default's alone) the usage endpoint; Codex's and Antigravity's
//! own answers (AccountReader). Nothing of one account ever shows for
//! another, nothing changes which account is in use, and no credential is
//! read.
//!
//! Paced so that N accounts are not N asks at once (工单 #86's 429): one
//! round at a time reads the accounts due, one after another,
//! ACCOUNT_READ_GAP apart; an account is due USAGE_EVERY after it was last
//! read, as the active one is; a reading kept from when it was active
//! counts as read then. A read that fails keeps the last reading, stale,
//! with when it was read.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use aide_proto::aide::machine::v1::{AgentAccount as AgentAccountPb, AgentAccountSignIn, AgentLoginState, ClaudeUsage};
use aide_provider::claude::Usage;
use aide_provider::{AccountReading, Check, Info, USAGE_NONE};
use buffa::{Message as _, MessageField};

use crate::Machine;
use crate::agentaccounts::{AccountSeen, AgentAccount, account_key, account_suffix, active_id};
use crate::claudeusage::{K_AGENT_USAGE, K_CLAUDE_USAGE, USAGE_EVERY, USAGE_SOURCES, fetched_at, usage_to_proto};
use crate::m4_2_state::Acc;
use crate::machine::Core;
use crate::rooms::time_of;

/// `accountReadGap`: the pause between two accounts' reads in a round.
pub(crate) const ACCOUNT_READ_GAP: Duration = Duration::from_secs(10);

/// `accountOutEvery`: how soon an account found not signed in is asked
/// again (its sign-in alone).
pub(crate) const ACCOUNT_OUT_EVERY: Duration = Duration::from_secs(60);

/// `accountRead`: what was last read of an account: its last reading
/// (None none) and when it was asked (of one not in use); its name as the
/// agent said it, and when that was asked (of the one in use, when its
/// check names none). active: it was the one in use when last shown. out:
/// its last read found it not signed in.
#[derive(Clone, Debug, Default)]
pub(crate) struct AccountRead {
    pub(crate) usage: Option<ClaudeUsage>,
    pub(crate) tried: Option<SystemTime>,
    pub(crate) r#as: String,
    pub(crate) named: Option<SystemTime>,
    pub(crate) active: bool,
    pub(crate) out: bool,
}

/// `accountTarget`: an account to read.
#[derive(Clone, Debug, Default)]
pub(crate) struct AccountTarget {
    pub(crate) agent: String,
    pub(crate) id: String,
    pub(crate) home: String,
    pub(crate) binary: String,
    pub(crate) version: String,
    pub(crate) name_only: bool,
}

fn read_gap(_acc: &Acc) -> Duration {
    #[cfg(test)]
    if let Some(d) = _acc.acct_gap {
        return d;
    }
    ACCOUNT_READ_GAP
}

fn out_every(_acc: &Acc) -> Duration {
    #[cfg(test)]
    if let Some(d) = _acc.acct_out_every {
        return d;
    }
    ACCOUNT_OUT_EVERY
}

/// `usageKeyOf`: where the last good reading of agent's account key is
/// kept: the same place as while it is the active one.
pub(crate) fn usage_key_of(agent: &str, key: &str) -> String {
    if agent == "claude" { format!("{K_CLAUDE_USAGE}{}", account_suffix(key)) } else { format!("{K_AGENT_USAGE}{key}") }
}

impl Machine {
    /// `loadKept`: the reading kept of the account (stale), and when it
    /// was read.
    fn load_kept(&self, agent: &str, key: &str) -> (Option<ClaudeUsage>, Option<SystemTime>) {
        let Some(u) = self.kept_usage(&usage_key_of(agent, key)) else { return (None, None) };
        let tried = if u.last_attempt_at.is_set() { time_of(&u.last_attempt_at) } else { fetched_at(&u) };
        (Some(u), Some(tried))
    }

    /// `accountReadLocked`: what is known of agent's account id: at first
    /// the reading kept from when it was last read, or active.
    pub(crate) fn account_read_locked<'a>(&self, acc: &'a mut Acc, agent: &str, id: &str) -> &'a mut AccountRead {
        let key = account_key(agent, id);
        if !acc.acct_reads.contains_key(&key) {
            let (usage, tried) = self.load_kept(agent, &key);
            acc.acct_reads.insert(key.clone(), AccountRead { usage, tried, ..Default::default() });
        }
        acc.acct_reads.get_mut(&key).unwrap()
    }

    /// `accountUsageLocked`: fills in account x's name and plan usage, for
    /// its row in agent's status; as is its name as its last check or read
    /// said it.
    pub(crate) fn account_usage_locked(
        &self,
        _c: &Core,
        acc: &mut Acc,
        agent: &str,
        x: &AgentAccount,
        r#as: &str,
        out: &mut AgentAccountPb,
    ) {
        if !self.usage_on() {
            return;
        }
        let key = account_key(agent, &x.id);
        let mut name = r#as.to_string();
        if x.id == active_id(acc, agent) {
            // The agent's own, read by its usage source; its name its
            // check's, else as last asked.
            let u = if agent == "claude" { acc.usage.clone() } else { acc.agent_usage.get(agent).cloned() };
            let r = self.account_read_locked(acc, agent, &x.id);
            r.active = true;
            if let Some(u) = u {
                out.usage = MessageField::some(u);
            }
            if name.is_empty() {
                name = r.r#as.clone();
            }
        } else {
            let r = self.account_read_locked(acc, agent, &x.id);
            if r.active {
                // In use until now: its last reading is where it was kept.
                r.active = false;
                let (usage, tried) = self.load_kept(agent, &key);
                let r = self.account_read_locked(acc, agent, &x.id);
                r.usage = usage;
                r.tried = tried;
            }
            let r = self.account_read_locked(acc, agent, &x.id);
            if let Some(u) = &r.usage {
                out.usage = MessageField::some(u.clone());
            }
        }
        if out.sign_in == AgentAccountSignIn::AGENT_ACCOUNT_SIGN_IN_SIGNED_IN {
            out.signed_in_as = name;
        }
        out.no_usage = !out.usage.is_set() && acc.acct_no_usage.get(&key).copied().unwrap_or(false);
    }

    /// `accountsDueLocked`: an account is due a read and no round is under
    /// way; the round is claimed.
    pub(crate) fn accounts_due_locked(&self, c: &Core, acc: &mut Acc) -> bool {
        if acc.acct_round || acc.usage_closed || !self.usage_on() {
            return false;
        }
        if self.next_account_locked(c, acc, SystemTime::now()).is_none() {
            return false;
        }
        acc.acct_round = true;
        true
    }

    /// `nextAccountLocked`: the account read longest ago, when it is due:
    /// of an agent that took accounts beside the system default and can be
    /// asked of one (AccountReader), found here, not being signed in to
    /// now. One not in use is due USAGE_EVERY after it was last asked
    /// (ACCOUNT_OUT_EVERY, found not signed in); the one in use only for
    /// its name, when its check named none.
    pub(crate) fn next_account_locked(&self, c: &Core, acc: &mut Acc, now: SystemTime) -> Option<AccountTarget> {
        let mut best: Option<(AccountTarget, Option<SystemTime>)> = None;
        for agent in USAGE_SOURCES {
            let reads = self.cfg.providers.get(agent).is_some_and(|p| p.as_account_reader().is_some());
            let Some(i) = c.infos.get(agent) else { continue };
            let Some(a) = acc.accounts.get(agent) else { continue };
            if !reads || self.homed(agent).is_none() || !i.available || a.list.is_empty() {
                continue;
            }
            let active = a.active.clone();
            let mut ids = vec![String::new()];
            ids.extend(a.list.iter().map(|x| x.id.clone()));
            for id in ids {
                if acc
                    .logins
                    .get(agent)
                    .is_some_and(|l| l.st.state == AgentLoginState::AGENT_LOGIN_STATE_WAITING && l.st.account == id)
                {
                    continue;
                }
                let r = self.account_read_locked(acc, agent, &id).clone();
                let name_only = id == active;
                let (mut last, mut every) = (r.tried, USAGE_EVERY);
                if name_only {
                    if !i.signed_in_as.is_empty() || !i.logged_in || c.pending.contains(agent) {
                        continue;
                    }
                    last = r.named;
                } else if r.out {
                    every = out_every(acc);
                }
                if let Some(l) = last
                    && now.duration_since(l).unwrap_or_default() < every
                {
                    continue;
                }
                let older = match &best {
                    None => true,
                    Some((_, oldest)) => last < *oldest,
                };
                if older {
                    let t = AccountTarget {
                        agent: agent.into(),
                        id: id.clone(),
                        home: self.account_home(agent, &id),
                        binary: i.binary.clone(),
                        version: i.version.clone(),
                        name_only,
                    };
                    best = Some((t, last));
                }
            }
        }
        best.map(|(t, _)| t)
    }

    /// `readAccounts`: a round: the accounts due, one at a time,
    /// ACCOUNT_READ_GAP apart. It runs in a task of its own, claimed by
    /// accounts_due_locked.
    pub(crate) async fn read_accounts(self: &Arc<Self>) {
        struct Done<'a>(&'a Machine);
        impl Drop for Done<'_> {
            fn drop(&mut self) {
                self.0.acc().acct_round = false;
            }
        }
        let _done = Done(self);
        let mut first = true;
        loop {
            if !first {
                let gap = read_gap(&self.acc());
                tokio::select! {
                    _ = tokio::time::sleep(gap) => {}
                    _ = self.link.stop.cancelled() => return,
                }
            }
            first = false;
            let (t, closed) = {
                let c = self.mu.lock().unwrap();
                let mut acc = self.acc();
                let t = self.next_account_locked(&c, &mut acc, SystemTime::now());
                if let Some(t) = &t {
                    // Taken: not picked again meanwhile.
                    let r = self.account_read_locked(&mut acc, &t.agent, &t.id);
                    if t.name_only {
                        r.named = Some(SystemTime::now());
                    } else {
                        r.tried = Some(SystemTime::now());
                    }
                }
                (t, acc.usage_closed)
            };
            let Some(t) = t.filter(|_| !closed) else { return };
            self.read_account(&t).await;
            self.kick_status();
        }
    }

    /// `readAccount`: asks agent of account t, with its folder, and keeps
    /// what came: its sign-in and name, and its plan usage (the last
    /// reading kept, stale, when none came); of the one in use, its name
    /// alone. Held meanwhile: not removed under it. What came for an
    /// account made active meanwhile, or no longer, or removed, is not
    /// kept.
    pub(crate) async fn read_account(&self, t: &AccountTarget) {
        let Some(_hold) = self.hold_account(&t.agent, &t.id) else { return };
        let Some(p) = self.cfg.providers.get(&t.agent).cloned() else { return };
        let Some(reader) = p.as_account_reader() else { return };
        let check = Check::default().within(Duration::from_secs(90));
        let key = account_key(&t.agent, &t.id);
        if t.name_only {
            let r = reader.read_account(check, &t.home, &t.version, false).await;
            let mut acc = self.acc();
            if active_id(&acc, &t.agent) == t.id {
                self.account_read_locked(&mut acc, &t.agent, &t.id).r#as = r.r#as;
            }
            return;
        }
        let prev = {
            let mut acc = self.acc();
            self.account_read_locked(&mut acc, &t.agent, &t.id).usage.clone()
        };
        let (r, u, good, none): (AccountReading, Option<ClaudeUsage>, bool, bool);
        if t.agent == "claude" {
            // Its name from Claude Code; its usage through the sources of
            // the active one's, with its folder: the usage endpoint for the
            // system default's alone.
            r = reader.read_account(check, &t.home, &t.version, false).await;
            let info = Info {
                available: true,
                logged_in: r.signed_in,
                binary: t.binary.clone(),
                version: t.version.clone(),
                ..Default::default()
            };
            let (cu, older) = self.read_usage(&t.home, &info).await;
            let mut kept = prev.clone();
            if let Some(o) = &older
                && kept.as_ref().is_none_or(|k| {
                    k.windows.is_empty() || fetched_at(k) < o.fetched_at.unwrap_or(crate::claudeusage::go_zero_time())
                })
            {
                kept = Some(usage_to_proto(o, None));
            }
            let mut uu = Some(usage_to_proto(&cu, kept.as_ref()));
            good = cu.unavailable.is_empty();
            if !good && r.told && !r.signed_in {
                uu = prev.clone(); // signed out, said so: no reading, its last one stands
            }
            u = uu;
            none = false;
        } else {
            r = reader.read_account(check, &t.home, &t.version, true).await;
            match &r.usage {
                None => {
                    // Not signed in: not asked; its last reading stands.
                    (u, good, none) = (prev.clone(), false, false);
                }
                Some(pu) if pu.unavailable.is_empty() => {
                    let rd = Usage {
                        windows: pu.windows.clone(),
                        fetched_at: pu.at,
                        source: format!("{}_account", t.agent),
                        plan: pu.plan.clone(),
                        ..Default::default()
                    };
                    (u, good, none) = (Some(usage_to_proto(&rd, None)), true, false);
                }
                Some(pu) if pu.unavailable == USAGE_NONE => {
                    (u, good, none) = (None, false, true);
                }
                Some(pu) => {
                    let rd = Usage {
                        unavailable: "failed".into(),
                        detail: pu.detail.clone(),
                        fetched_at: pu.at,
                        ..Default::default()
                    };
                    (u, good, none) = (Some(usage_to_proto(&rd, prev.as_ref())), false, false);
                }
            }
        }
        let err = {
            let mut acc = self.acc();
            let Some(a) = acc.accounts.get(&t.agent) else { return };
            if a.active == t.id || (!t.id.is_empty() && a.find(&t.id).is_none()) {
                return;
            }
            let ar = self.account_read_locked(&mut acc, &t.agent, &t.id);
            ar.usage = u.clone();
            ar.r#as = r.r#as.clone();
            ar.out = r.told && !r.signed_in;
            acc.acct_no_usage.insert(key.clone(), none);
            let s = if r.told && r.signed_in {
                AgentAccountSignIn::AGENT_ACCOUNT_SIGN_IN_SIGNED_IN
            } else if r.told {
                AgentAccountSignIn::AGENT_ACCOUNT_SIGN_IN_SIGNED_OUT
            } else {
                AgentAccountSignIn::AGENT_ACCOUNT_SIGN_IN_UNCONFIRMED
            };
            let seen = AccountSeen { sign_in: s as i32, at: Some(SystemTime::now()), r#as: r.r#as.clone() };
            acc.accounts.get_mut(&t.agent).unwrap().set_seen(&t.id, Some(seen));
            self.save_accounts_locked(&acc).err()
        };
        if let Some(e) = err {
            self.warn("keeping an account's sign-in", &[("agent", t.agent.clone()), ("err", crate::go_text(&e))]);
        }
        if good && let Some(u) = &u {
            let _ = self.st.set(&usage_key_of(&t.agent, &key), &u.encode_to_vec());
        }
    }
}

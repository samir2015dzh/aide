//! A DSH session's own: its first turn sent again for a key DSH had not
//! loaded yet (`dshkeys.go`), its compactions found in its log
//! (`dshcompact.go`), and the turns DSH Desktop begins in a session it runs
//! (`hostTurn`, `_aide/turn`).

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Instant;

use aide_proto::aide::session::v1::FailureKind;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Inner, Pending, RpcResult};
use crate::acp::config::SessionConfig;
use crate::acp::{CallError, RpcError, dshnative, lock};
use crate::{Event, EventKind, Failure};

/// `codeInternal`: JSON-RPC's internal error.
const CODE_INTERNAL: i64 = -32603;

/// `dshCompact`: DSH says nothing over ACP when it compacts a session's
/// context (its updates are messages, thoughts, tool calls and usage): it
/// writes the compaction in the session's log, and the context it reports
/// next (usage_update.used) is smaller. A drop sends Aide to the log, and
/// each compaction finished there since this process started is told once
/// (工单 #292). The log may be written after DSH reports: one not there
/// yet is looked for again as the turn ends.
#[derive(Default)]
pub(super) struct Compact {
    /// Unix ms: when this process started.
    pub since: i64,
    /// The last usage_update's used.
    pub used: u64,
    /// Compactions told.
    pub told: usize,
    /// The context dropped, and no compaction was told since.
    pub pending: bool,
}

impl Inner {
    /// `dshUsed`: what a usage_update of DSH's said the context holds.
    pub(super) fn dsh_used(&self, used: u64) {
        let mut c = lock(&self.compact);
        if used == 0 {
            return;
        }
        if c.used > 0 && used < c.used {
            c.pending = true;
            self.dsh_compactions(&mut c, true);
        }
        c.used = used;
    }

    /// `dshTurnEnded`: looks again for a compaction the context's drop
    /// pointed to, as the turn ends.
    pub(super) fn dsh_turn_ended(&self) {
        let mut c = lock(&self.compact);
        if c.pending {
            self.dsh_compactions(&mut c, false);
            c.pending = false;
        }
    }

    /// `dshCompactionsLocked`: tells the compactions in the log not told
    /// yet; mid-turn, after what the agent wrote before them (as a tool
    /// call does, its message so far is one).
    fn dsh_compactions(&self, c: &mut Compact, mid_turn: bool) {
        let Ok(home) = dshnative::home(&self.env) else { return };
        let n = match dshnative::compactions(&home, &self.session_id(), c.since) {
            Ok(n) if n > c.told => n,
            _ => return,
        };
        if mid_turn {
            self.flush();
        }
        while c.told < n {
            self.emit(Event { kind: EventKind::Compacted, ..Default::default() });
            c.told += 1;
        }
        c.pending = false;
    }

    // A DSH process's first turn, failed for a key DSH had not loaded yet
    // (工单 #172). DSH keeps the keys its owner types in in its credentials
    // store, which it loads as its process starts, alongside answering ACP:
    // a turn it runs before then fails "no API key for provider route …".
    // One that failed so is sent again once, only when DSH now says it has
    // that key: the provider of the model the session runs offers more than
    // that model (with no key, DSH lists that model alone). A key that is
    // missing indeed fails as before, at once.

    /// `keyNotLoaded`: the first turn's request when f, its failure, is a
    /// missing key, none has been sent again yet and the owner has not
    /// stopped the turn.
    pub(super) fn key_not_loaded(&self, f: Option<&Failure>) -> Option<Value> {
        if !self.dsh || f.is_none_or(|f| f.kind != FailureKind::FAILURE_KIND_MISSING_CREDENTIALS) {
            return None;
        }
        if self.interrupted.load(Ordering::SeqCst) {
            return None;
        }
        let mut st = lock(&self.st);
        if st.sent != 1 {
            return None;
        }
        st.first_prompt.take()
    }

    /// `retryForKey`: sends the first turn's request again if DSH now has
    /// the key its model needs; else ends the turn as it failed, or as
    /// interrupted when the owner stopped it meanwhile.
    pub(super) async fn retry_for_key(self: Arc<Self>, params: Value, mut failed: Event) {
        let loaded = self.key_loaded().await;
        let stop = self.stop_mu.lock().await;
        let stopped = self.interrupted.load(Ordering::SeqCst);
        let mut sent = false;
        if loaded && !stopped {
            {
                let mut st = lock(&self.st);
                st.prompt_sent_at = Some(Instant::now());
                st.first_output_at = None;
            }
            sent = self.request("session/prompt", params, Pending::Prompt).await.is_ok();
        }
        drop(stop);
        if sent {
            return;
        }
        if stopped {
            failed.text = "interrupted".into();
            failed.failure = None;
        }
        self.prompting.store(false, Ordering::SeqCst);
        self.emit(failed);
    }

    /// `keyLoaded`: the provider of the model the session runs offers
    /// models besides it, as DSH says now (its model set to itself: the
    /// answer is every option as it now is).
    async fn key_loaded(&self) -> bool {
        let (config_id, current) = {
            let cfg = lock(&self.cfg);
            let Some(c) = cfg.as_ref() else { return false };
            match c
                .model_options()
                .into_iter()
                .map(|m| (m.id.clone(), m.current()))
                .find(|(_, v)| !route_of(v).is_empty())
            {
                Some(x) => x,
                None => return false,
            }
        };
        let provider = route_of(&current);
        let params = json!({"sessionId": self.session_id(), "configId": config_id, "value": current});
        let Ok(res) = self.call("session/set_config_option", params).await else { return false };
        if serde_json::from_slice::<Value>(&res).is_err() {
            return false;
        }
        let now = SessionConfig::parse(&res);
        let n: usize = now
            .model_options()
            .iter()
            .map(|m| m.choices().iter().filter(|x| route_of(&x.value) == provider).count())
            .sum();
        n > 1
    }

    /// `hostTurn`: _aide/turn: a turn begun in DSH Desktop (the owner went
    /// on with the session there, or DSH did by itself) started, or ended
    /// as a session/prompt would.
    pub(super) fn host_turn(self: &Arc<Self>, params: &[u8]) {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct P {
            #[serde(deserialize_with = "crate::acp::nul")]
            state: String,
            #[serde(deserialize_with = "crate::acp::nul")]
            by: String,
            #[serde(deserialize_with = "crate::acp::nul")]
            error: String,
        }
        let p: P = serde_json::from_slice(params).unwrap_or_default();
        match p.state.as_str() {
            "started" => {
                if self.prompting.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_err() {
                    return; // a prompt of Aide's is on its way: its answer ends both
                }
                self.flush();
                Inner::begin_turn(&mut lock(&self.st));
                self.waking.store(true, Ordering::SeqCst);
                let text = format!("DSH Desktop: {}", p.by);
                let text = text.strip_suffix(": ").unwrap_or(&text).to_string();
                self.emit(Event { kind: EventKind::Wake, text, ..Default::default() });
            }
            "ended" => {
                if self.waking.compare_exchange(true, false, Ordering::SeqCst, Ordering::SeqCst).is_err() {
                    return;
                }
                let r: RpcResult = if p.error.is_empty() {
                    Ok(params.to_vec())
                } else {
                    Err(CallError::Rpc(RpcError { code: CODE_INTERNAL, message: p.error, data: None }))
                };
                self.turn_done(r);
            }
            _ => {}
        }
    }
}

/// `routeOf`: the provider route of a DSH model value
/// (["provider","model"]).
pub(crate) fn route_of(value: &str) -> String {
    match serde_json::from_str::<Vec<String>>(value) {
        Ok(v) if v.len() == 2 => v[0].clone(),
        _ => String::new(),
    }
}

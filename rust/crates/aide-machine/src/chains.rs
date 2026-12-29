//! `chains.go`: chains of messages and what became of the ones the
//! sessions took (docs/agent-messages.md §15).

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::SystemTime;

use aide_cli::msgchain;
use aide_proto::aide::inbox::v1::Message;

use crate::Machine;

/// `chainAt`: a chain, and the hop a message in it was at.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ChainAt {
    trace: String,
    hop: u32,
}

/// What Go's machine keeps of the chains under its mu: how often each chain
/// came round to each session (`chains`), the chain each session last took
/// (`lastChain`), and the messages from the post office its turn took
/// (`handedTurns`).
#[derive(Default)]
pub(crate) struct Chains {
    mu: Mutex<ChainsState>,
    /// What the post office was told of messages, for tests: id, outcome.
    #[cfg(test)]
    pub(crate) acked: Mutex<Vec<(String, &'static str)>>,
}

#[derive(Default)]
struct ChainsState {
    guard: msgchain::Guard,
    last: HashMap<String, ChainAt>,
    handed: HashMap<String, Vec<String>>,
}

/// `msgchain.Next`: the chain trace goes on, one hop more; a new one when
/// there is none.
pub(crate) fn next_hop(trace: &str, hop: u32) -> (String, u32) {
    if trace.is_empty() {
        return msgchain::new();
    }
    (trace.to_string(), hop + 1)
}

impl Machine {
    /// `chainCheck`: why to hold a message for the owner, "" to take it:
    /// its chain has gone too far, or comes round to its session too often.
    pub(crate) fn chain_check(&self, m: &Message) -> String {
        let to = m.to.as_option().map(|a| a.session.as_str()).unwrap_or("");
        let endpoint = format!("{}/{to}", self.machine_id);
        self.chains.mu.lock().unwrap().guard.check(&endpoint, &m.trace_id, m.hop, SystemTime::now())
    }

    /// `tookChain`: keeps the chain of a message its session took: what
    /// the session writes next goes on with it.
    pub(crate) fn took_chain(&self, m: &Message) {
        if m.trace_id.is_empty() {
            return;
        }
        let to = m.to.as_option().map(|a| a.session.clone()).unwrap_or_default();
        self.chains.mu.lock().unwrap().last.insert(to, ChainAt { trace: m.trace_id.clone(), hop: m.hop });
    }

    /// `chainFrom`: the chain a message a session writes goes on with: the
    /// one it last took, one hop more, or a new one.
    pub(crate) fn chain_from(&self, session: &str) -> (String, u32) {
        let c = self.chains.mu.lock().unwrap().last.get(session).cloned();
        match c {
            Some(c) => next_hop(&c.trace, c.hop),
            None => msgchain::new(),
        }
    }

    /// `handedToTurn`: keeps a message from the post office that a
    /// session's turn took ("handed"): acknowledged handled once the turn
    /// ends.
    pub(crate) fn handed_to_turn(&self, session: &str, id: &str) {
        self.chains.mu.lock().unwrap().handed.entry(session.to_string()).or_default().push(id.to_string());
    }

    /// `turnEnded`: acknowledges handled the messages the session's turn
    /// took.
    pub(crate) fn turn_ended(&self, session: &str) {
        let ids = self.chains.mu.lock().unwrap().handed.remove(session).unwrap_or_default();
        if ids.is_empty() {
            return;
        }
        self.ack_handled(session, ids);
    }

    /// The messages a turn took that wait for it to end (tests).
    #[cfg(test)]
    pub(crate) fn handed(&self, session: &str) -> Vec<String> {
        self.chains.mu.lock().unwrap().handed.get(session).cloned().unwrap_or_default()
    }
}

impl Chains {
    /// forgetSession's part (sessiontools.rs): the chain session last took
    /// and the messages its turn took; a new turn starts afresh.
    pub(crate) fn forget(&self, session: &str) {
        let mut c = self.mu.lock().unwrap();
        c.last.remove(session);
        c.handed.remove(session);
    }
}

#[cfg(test)]
mod tests {
    use aide_proto::aide::inbox::v1::Address;
    use buffa::MessageField;

    use super::*;

    fn letter(session: &str, trace: &str, hop: u32) -> Message {
        Message {
            to: MessageField::some(Address { session: session.into(), ..Default::default() }),
            trace_id: trace.into(),
            hop,
            ..Default::default()
        }
    }

    #[test]
    fn a_session_goes_on_with_the_chain_it_took() {
        let (_d, n) = crate::machine::test_machine();
        let (t, h) = n.chain_from("s_a");
        assert!(!t.is_empty());
        assert_eq!(h, 1, "a new chain, at its first hop");
        n.took_chain(&letter("s_a", "", 3));
        let (t2, _) = n.chain_from("s_a");
        assert_ne!(t2, t, "a message of no chain starts none");
        n.took_chain(&letter("s_a", "tr1", 2));
        assert_eq!(n.chain_from("s_a"), ("tr1".to_string(), 3));
        assert_eq!(n.chain_check(&letter("s_a", "tr1", 2)), "");
        let far = n.chain_check(&letter("s_a", "tr1", 9));
        assert!(far.contains("more than 4 hops"), "{far}");
    }

    #[test]
    fn a_turn_ending_lets_go_what_it_took() {
        let (_d, n) = crate::machine::test_machine();
        n.handed_to_turn("s_a", "m1");
        n.handed_to_turn("s_a", "m2");
        n.handed_to_turn("s_b", "m3");
        assert_eq!(n.handed("s_a"), ["m1", "m2"]);
        n.turn_ended("s_a");
        assert!(n.handed("s_a").is_empty());
        assert_eq!(n.handed("s_b"), ["m3"]);
    }
}

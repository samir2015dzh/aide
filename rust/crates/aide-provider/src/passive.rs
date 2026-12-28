//! `passive.go` and the ctx marks of `planusage.go`: what a check of a
//! coding agent may do.
//!
//! Checks are passive (工单 #112, after t3code's providers rule): a check
//! reads what needs no agent started (its version, its own sign-in status
//! command, its files) and never opens a session, starts an agent's MCP
//! servers or hooks, or begins a sign-in. What only a running agent can
//! tell (the models it offers here) is asked only when the owner checks on
//! purpose (Check Again), or once for an agent (a version) never asked
//! before; every other check keeps what that found.
//!
//! Go carries these as context values (`OnPurpose`, `AskUsage`) and the
//! check's deadline as the context's; Rust passes them in a [`Check`].

use std::time::{Duration, Instant};

/// A check's marks and deadline (Go's ctx for `Discover`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Check {
    /// `OnPurpose`/`IsOnPurpose`: a check the owner asked for, or one that
    /// may ask an agent what only it can tell.
    pub on_purpose: bool,
    /// `AskUsage`/`AsksUsage`: the check may also ask the agent its plan
    /// usage (工单 #143): the machine reads plan usage (aided's ClaudeUsage
    /// switch). It asks only when the check starts the agent anyway
    /// (on_purpose) and the agent is signed in.
    pub ask_usage: bool,
    /// When the check must be done by (None: no deadline).
    pub deadline: Option<Instant>,
}

impl Check {
    /// `OnPurpose`.
    pub fn on_purpose(mut self) -> Check {
        self.on_purpose = true;
        self
    }

    /// `AskUsage`.
    pub fn ask_usage(mut self) -> Check {
        self.ask_usage = true;
        self
    }

    /// `context.WithTimeout`: the earlier of the deadline it has and d
    /// from now.
    pub fn within(mut self, d: Duration) -> Check {
        let at = Instant::now() + d;
        self.deadline = Some(self.deadline.map_or(at, |x| x.min(at)));
        self
    }

    /// Whether the deadline has passed (`ctx.Err() != nil`).
    pub fn expired(&self) -> bool {
        self.deadline.is_some_and(|d| Instant::now() >= d)
    }

    /// Runs f within the deadline: None when it ran out first.
    pub async fn run<T>(&self, f: impl std::future::Future<Output = T>) -> Option<T> {
        match self.deadline {
            Some(d) => tokio::time::timeout_at(d.into(), f).await.ok(),
            None => Some(f.await),
        }
    }
}

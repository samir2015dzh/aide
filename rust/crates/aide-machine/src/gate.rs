//! `gate.go`: the tool gate for a session. A grant fully trusts its client,
//! so every tool call is allowed except during cache warmup turns; each
//! call is audited. M1.4 hands it each live session (its id, creator and
//! warming flag).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use aide_provider::{Decision, Gate, ToolAction};

use crate::audit::{Audit, AuditRecord};

/// `Sessions.gate`: the gate of session id, started by by; warming is the
/// live session's cache warmup flag.
pub(crate) fn gate(id: String, by: String, warming: Arc<AtomicBool>, audit: Option<Arc<Audit>>) -> Gate {
    let audit_log = move |r: AuditRecord| {
        if let Some(a) = &audit {
            a.log(r);
        }
    };
    Gate::new(move |a: &ToolAction| {
        let action = format!("{} {}: {}", a.kind, a.name, a.summary);
        if warming.load(Ordering::SeqCst) {
            audit_log(AuditRecord {
                kind: "tool".into(),
                subject: by.clone(),
                session: id.clone(),
                action,
                decision: "deny".into(),
                detail: "cache warmup".into(),
                ..Default::default()
            });
            return Decision { allow: false, reason: "cache warmup turn denies tool calls".into() };
        }
        audit_log(AuditRecord {
            kind: "tool".into(),
            subject: by.clone(),
            session: id.clone(),
            action,
            decision: "allow".into(),
            ..Default::default()
        });
        Decision { allow: true, reason: String::new() }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn warmup_denies() {
        let warming = Arc::new(AtomicBool::new(false));
        let g = gate("s1".into(), "c1".into(), warming.clone(), None);
        let a = ToolAction {
            kind: aide_provider::ToolKind::Read,
            name: "Read".into(),
            summary: "a.go".into(),
            ..Default::default()
        };
        assert!(g.decide(a.clone()).await.allow);
        warming.store(true, Ordering::SeqCst);
        let d = g.decide(a).await;
        assert!(!d.allow);
        assert_eq!(d.reason, "cache warmup turn denies tool calls");
    }
}

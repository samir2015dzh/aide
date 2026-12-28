//! Stand-in for `audit.go` (M1.7): the audit log's record. Until M1.7, a
//! record is dropped.

/// `AuditRecord`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct AuditRecord {
    pub(crate) kind: String,
    pub(crate) subject: String,
    pub(crate) session: String,
    pub(crate) action: String,
    pub(crate) decision: String,
    pub(crate) reason: String,
    pub(crate) detail: String,
}

/// `Audit.Log`.
pub(crate) fn audit_log(_r: AuditRecord) {}

/// `checkErase` (erase.go, the machine's side of O1.6's erase, M1.7): the
/// owner's erase order, acked and carried out once it came. None before.
pub(crate) async fn check_erase(_n: &std::sync::Arc<crate::Machine>) -> bool {
    false
}

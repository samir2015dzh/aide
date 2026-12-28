//! Stand-ins for what M3.6 (news, receipts, messages) ports, which M1.4's
//! sessions call: the notices of a project's change the sessions send
//! their watchers (`Sessions.changes().project`), and a receipt's
//! recipient's new state (`receiptDelivered`, receipts277.go). M3.6 removes
//! this file.

use aide_proto::aide::session::v1::receipt_recipient::State;

use crate::sessions::Sessions;

/// `Sessions.changes().project(id)`: the watchers are told project id
/// changed (M1.5's Stream and M3.7's sessionlist listen).
pub(crate) fn project_changed(_id: &str) {}

/// `receiptDelivered`: the recipient of session id's last receipt message
/// msg is now in state.
pub(crate) fn receipt_delivered(
    _s: &Sessions,
    _id: &str,
    _msg: &str,
    _state: State,
    _reason: &str,
    _redirected_from: &str,
    _name: &str,
) {
}

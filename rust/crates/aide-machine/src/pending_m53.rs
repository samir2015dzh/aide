//! Stand-ins for what M5.3 (dshtidy.go) ports, which M1.4's sessions
//! call: a DSH session an agent dispatched is archived once the agent read
//! its result back (工单 #317). M5.3 removes this file.

use aide_proto::aide::session::v1::Session;

use crate::sessionmeta::ReceiptMeta;
use crate::sessions::{LiveState, Principal, Sessions};
use crate::store::SessionRow;

/// `noteResultRead`: p read sess's result (Get).
pub(crate) fn note_result_read(_s: &Sessions, _p: &Principal, _sess: &Session) {}

/// `awaitsReadBack`: the session waits for its receipt's agent to read its
/// result back, to be archived (its mu held).
pub(crate) fn awaits_read_back(_st: &LiveState, _r: &ReceiptMeta) -> bool {
    false
}

/// `dshDispatched`: r is a DSH session an agent dispatched.
pub(crate) fn dsh_dispatched(_r: &SessionRow) -> bool {
    false
}

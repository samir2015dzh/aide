//! `machineonly.go`: a computer that is only a machine (no owner of its
//! own: an owner's machine, set up from another device). Here: whether a
//! profile is one; the rest is O1.3's.

use crate::owner::{K_MACHINE_ONLY, Owner};

impl Owner {
    /// `machineOnly`.
    pub(crate) fn machine_only(&self) -> bool {
        self.st.get_or_empty(K_MACHINE_ONLY) == b"1"
    }
}

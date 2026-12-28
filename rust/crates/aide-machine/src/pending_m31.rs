//! Stand-in for what M3.1 (rooms I) ports: `moveRooms`, which gives an
//! agent that connected again its rooms back (工单 #234).

use crate::machine::Machine;

impl Machine {
    /// `moveRooms`.
    pub(crate) fn move_rooms(&self) {}
}

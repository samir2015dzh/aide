//! `replica.go`: this device's copy of the owner's world, which the List
//! calls answer from. Not ported yet (O1.4): here is only the type `Owner`
//! holds, and what the relay connection (O1.2) tells it.

/// `replica` (O1.4 fills it in).
#[derive(Default)]
pub(crate) struct Replica {}

impl Replica {
    /// `kickLocked`: the screens look again now (the status changed).
    /// Nothing follows the machines before O1.4.
    pub(crate) fn kick(&self) {}

    /// `restart`: follows the machines again from what it holds (the
    /// network changed).
    pub(crate) fn restart(&self) {}

    /// `pause`: stops following them, keeping what it holds (the phone's
    /// app left the front).
    pub(crate) fn pause(&self) {}
}

//! The machine's state of batch M3.1, rooms I (rooms.go): the rooms book and its members, charter and rounds.
//!
//! Held in `Machine::m3_1`; the batch fills this struct (its fields are
//! the Go `Machine` fields its files own) and touches no other batch's.

use std::sync::{Mutex, OnceLock};

use crate::rooms::{Book, LettersSeen, RoomSend};

/// Batch M3.1's state.
#[derive(Default)]
pub(crate) struct State {
    /// `rooms`: the rooms book, read from its folder the first time
    /// (Machine::book).
    pub(crate) book: OnceLock<Mutex<Book>>,
    /// `roomBook.send`: a test's own way to send a room's messages; none:
    /// the post office.
    pub(crate) send: Mutex<Option<RoomSend>>,
    /// `lettersSeen`: the messages delivered to sessions, or being, and
    /// the room wakes taken, by id.
    pub(crate) letters_seen: Mutex<LettersSeen>,
}

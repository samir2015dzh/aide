//! yamux, as github.com/hashicorp/yamux speaks it (v0.1.2): the relay's
//! peers multiplex their one connection with it (`transport.YamuxConfig`).
//! A port of its session and stream state machines, not a reimplementation
//! from the spec: windows grow and are acknowledged as it does, a stream's
//! close is a half close (FIN), a session closes when a stream it opened is
//! not acknowledged within the open timeout, and `ping` answers with the
//! round trip, which the relay's own keepalive needs.

mod frame;
mod session;
mod stream;

pub use session::{Config, Session};
pub use stream::{Closer, Stream};

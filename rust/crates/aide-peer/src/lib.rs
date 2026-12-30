//! Aide's peers in Rust (工单 #320): what an agent or an owner device uses
//! to reach machines, and what a machine uses to be reached (Go:
//! pkg/transport, internal/peer, internal/reason). One connection to the
//! relay (a WebSocket carrying yamux), its control stream for the relay's
//! own services, and a tunnel per machine with end-to-end TLS 1.3 in it,
//! where both ends present self-signed certificates that carry their Aide
//! credentials; the machine takes the tunnels the relay opens to it and
//! serves HTTP/2 in them.
//!
//! The MCP gateway runs its connections' commands with it; the relay shares
//! its limits, refusals and HTTP/2 server; the Rust aide CLI and machine
//! will use it too.

pub mod debug;
pub mod e2e;
mod error;
pub mod frame;
pub mod h2;
pub mod limits;
pub mod peer;
pub mod reason;
pub mod relayconn;
pub mod tlscert;
pub mod ws;

pub use error::Error;
pub use peer::{Client, Machine, client_config};
pub use relayconn::{BoxIo, Connector, Dialer, LinkDial, LocalDial, RelayConn};

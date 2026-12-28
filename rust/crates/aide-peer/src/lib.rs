//! Aide's client side in Rust (工单 #320): what an agent or an owner device
//! uses to reach machines (Go: pkg/transport's dialing side and
//! internal/peer). One connection to the relay (a WebSocket carrying
//! yamux), its control stream for the relay's own services, and a tunnel per
//! machine with end-to-end TLS 1.3 in it, where both ends present
//! self-signed certificates that carry their Aide credentials.
//!
//! The MCP gateway runs its connections' commands with it; the Rust aide CLI
//! will too.

pub mod e2e;
mod error;
pub mod frame;
pub mod h2;
pub mod peer;
pub mod relayconn;
pub mod tlscert;
pub mod ws;

pub use error::Error;
pub use peer::{Client, Machine};
pub use relayconn::{Connector, Dialer, RelayConn};

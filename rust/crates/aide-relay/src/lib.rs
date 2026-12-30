//! aide-relay in Rust (工单 #320): the Go relay's protocol and store, one
//! part at a time. Stage 2 is its connections: the WebSocket, admission,
//! keepalive, the streams peers open (control calls, tunnels to machines).

mod account;
mod botdirections;
mod callsize;
mod control;
mod doorbells;
pub mod env;
mod fanout;
mod gateway;
pub use aide_peer::frame;
pub mod gofmt;
mod heard;
mod hooks;
mod http;
pub mod limits;
pub mod log;
mod messages;
pub mod metrics;
mod migrations;
mod ownerwatch;
mod personas;
mod push;
mod rpc;
mod server;
mod services;
mod spool;
pub mod store;
mod store_account;
mod store_messages;
mod store_personas;
mod store_push;
#[cfg(test)]
mod tests;
pub use aide_peer::ws;

pub use frame::{read_frame, write_frame};
pub use http::{SUBPROTOCOL, accept};
pub use server::{Config, Server, admit_message};

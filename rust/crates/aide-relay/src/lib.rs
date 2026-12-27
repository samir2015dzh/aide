//! aide-relay in Rust (工单 #320): the Go relay's protocol and store, one
//! part at a time. Stage 2 is its connections: the WebSocket, admission,
//! keepalive, the streams peers open (control calls, tunnels to machines).

mod control;
mod frame;
mod gofmt;
mod heard;
mod http;
pub mod limits;
mod log;
mod migrations;
mod server;
pub mod store;
mod ws;

pub use frame::{read_frame, write_frame};
pub use http::SUBPROTOCOL;
pub use server::{Config, Server, admit_message};

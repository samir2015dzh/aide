//! The MCP gateway (`pkg/mcpgw`), in the relay's process.
//!
//! So far: its store, the same SQLite database (`mcp.db`) the Go gateway
//! keeps, table for table, so that either relay opens what the other
//! wrote; its vault, which seals the keys it holds for agents
//! (`mcp-vault.key`); and its authorization server: OAuth, client
//! registration, the consent page and the connections it makes.

pub mod fetch;
pub mod gateway;
pub mod store;
pub mod vault;
pub mod web;

mod clients;
mod connections;
mod consent;
mod consent_text;
mod descriptions_text;
mod doorbells;
mod gojson;
#[cfg(test)]
mod gotests;
use aide_base::gourl;
mod goval;
mod hooks;
mod inbox;
mod mcp;
mod oauth;
mod push;
mod schema;
mod segjson;
mod tools;
mod trace;
mod uploads;

pub use doorbells::{CallCode, CallError};
pub use gateway::{BoxFuture, Config, ErrorCode, Gateway, Log, Relay, RelayError};

pub use store::{
    Authorization, Client, Code, Connection, ConnectionFilter, Doorbell, Hook, HookReceipt, Inbox, Store, StoreError,
    Token, WakeLink, WakeProblem, WakeRing,
};
pub use vault::Vault;

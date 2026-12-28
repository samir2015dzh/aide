//! The MCP gateway (`pkg/mcpgw`), in the relay's process.
//!
//! So far: its store, the same SQLite database (`mcp.db`) the Go gateway
//! keeps, table for table, so that either relay opens what the other
//! wrote; and its vault, which seals the keys it holds for agents
//! (`mcp-vault.key`).

pub mod store;
pub mod vault;

mod gojson;
mod schema;

pub use store::{
    Authorization, Client, Code, Connection, ConnectionFilter, Doorbell, Hook, HookReceipt, Inbox, Store, StoreError,
    Token, WakeLink, WakeProblem, WakeRing,
};
pub use vault::Vault;

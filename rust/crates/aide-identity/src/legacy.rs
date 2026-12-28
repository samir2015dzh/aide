//! The bytes of the product's name before it was called Aide
//! (`internal/legacy`): in data already signed and sealed, so never renamed.

/// Starts the input of every signature.
pub const SIGN_PREFIX: &str = "hermesh-sig-v1\x00";
/// Starts a peer's admission proof to the relay.
pub const ADMIT: &str = "hermesh-admit-v1\x00";
/// The HPKE info of a notice sealed to a phone.
pub const NOTICE: &str = "hermesh-notice-v1";
/// Starts the HPKE info of an agent inbox message.
pub const MESSAGE: &str = "hermesh-message-v1\x00";
/// The AAD of a password login from before accounts.
pub const PASSWORD_KEY: &str = "hermesh password key\x00";
/// Starts the hash of a wake link's code.
pub const WAKE_LINK: &str = "hermesh-wake-link-v1\x00";
/// The AAD of the MCP gateway's sealed client keys.
pub const MCP_KEY: &str = "hermesh-mcp-key-v1\x00";
/// The AAD of the MCP gateway's sealed doorbell secrets.
pub const MCP_DOORBELL: &str = "hermesh-mcp-doorbell-v1\x00";
/// The AAD of the MCP gateway's sealed inbox keys.
pub const MCP_INBOX: &str = "hermesh-mcp-inbox-v1\x00";
/// Starts the hash of a secret the MCP gateway handed out (with its domain).
pub const MCP_SECRET: &str = "hermesh-mcp-";

/// The name a message type is signed under: its full name, with the
/// packages' name from before the rename.
pub fn signed_type(full_name: &str) -> String {
    match full_name.strip_prefix("aide.") {
        Some(rest) => format!("hermesh.{rest}"),
        None => full_name.to_string(),
    }
}

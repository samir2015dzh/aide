//! The product's name before it was called Aide (`internal/legacy`): the
//! bytes of data already signed and sealed, so never renamed, and the
//! names of what was installed before the rename, so still found.

/// Starts the input of every signature (pkg/identity).
pub const SIGN_PREFIX: &str = "hermesh-sig-v1\x00";
/// Starts a device's, machine's or agent's admission proof to the relay.
pub const ADMIT: &str = "hermesh-admit-v1\x00";
/// The HPKE info of a notice sealed to a phone.
pub const NOTICE: &str = "hermesh-notice-v1";
/// Starts the HPKE info of an agent inbox message.
pub const MESSAGE: &str = "hermesh-message-v1\x00";
/// Starts each signed record of a machine's audit log.
pub const AUDIT: &str = "hermesh-audit-v1\x00";
/// The DPAPI entropy of custom agents' secrets (Windows).
pub const AGENT_SECRET_ENTROPY: &str = "hermesh custom agent environment";
/// The AAD of a password login from before accounts.
pub const PASSWORD_KEY: &str = "hermesh password key\x00";
/// The AAD of the MCP gateway's sealed client keys.
pub const MCP_KEY: &str = "hermesh-mcp-key-v1\x00";
/// The AAD of the MCP gateway's sealed doorbell secrets.
pub const MCP_DOORBELL: &str = "hermesh-mcp-doorbell-v1\x00";
/// The AAD of the MCP gateway's sealed inbox keys.
pub const MCP_INBOX: &str = "hermesh-mcp-inbox-v1\x00";
/// Starts the hash of a secret the MCP gateway handed out (with its domain).
pub const MCP_SECRET: &str = "hermesh-mcp-";
/// Starts the hash of a wake link's code.
pub const WAKE_LINK: &str = "hermesh-wake-link-v1\x00";

/// The proto packages' name before the rename (`protoPackage`).
const PROTO_PACKAGE: &str = "hermesh.";

/// `SignedType`: the name a message type is signed under: its full name,
/// with the packages' name from before the rename.
pub fn signed_type(full_name: &str) -> String {
    match full_name.strip_prefix("aide.") {
        Some(rest) => format!("{PROTO_PACKAGE}{rest}"),
        None => full_name.to_string(),
    }
}

/// The data directory's name (~/.local/share/hermesh, …).
pub const DATA_DIR: &str = "hermesh";
/// Its name on macOS and Windows (Application Support, %LOCALAPPDATA%).
pub const DATA_DIR_TITLE: &str = "Hermesh";
/// The daemon's name, which its services, logon tasks and agents' hooks
/// run; it also named the machine's database (<Daemon>.db) and the
/// service's task definition (<Daemon>.xml).
pub const DAEMON: &str = "hermeshd";
/// The daemon without a window (Windows).
pub const DAEMON_WINDOWLESS: &str = "hermeshdw";
/// The command line's name.
pub const CLI: &str = "hermesh";
/// The systemd unit of its background service.
pub const SYSTEMD_UNIT: &str = "hermeshd.service";
/// The launchd agent of its background service.
pub const LAUNCH_AGENT: &str = "com.hermesh.daemon";
/// The logon task of its background service (Windows).
pub const LOGON_TASK: &str = "Hermesh";
/// The prefix of its sessions' git branches (hermesh/<session>).
pub const BRANCH: &str = "hermesh/";
/// Where its plugin in DSH Desktop meets the machine, in the DSH home,
/// while that plugin is the one installed there.
pub const DSH_BRIDGE_DIR: &str = "hermesh-bridge";
/// Starts the request id of a message it sent DSH, as DSH's session logs
/// keep it.
pub const DSH_REQUEST: &str = "hermesh-";
/// Starts the environment variables it read (HERMESH_X).
pub const ENV_PREFIX: &str = "HERMESH_";

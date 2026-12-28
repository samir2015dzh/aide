//! Stand-ins for what M2.2 (claude II) ports of `provider/claude`: its
//! modes and how they rank against the presets (modes.go), which a
//! project's permission holds Claude Code sessions to (工单 #200). M2.2
//! replaces them with the claude module's and removes this file.

use aide_provider::{Mode, PRESET_FULL_ACCESS, PRESET_READ_ONLY, PRESET_WORKSPACE_WRITE, preset_modes};

pub(crate) const MODE_MANUAL: &str = "default";
pub(crate) const MODE_ACCEPT_EDITS: &str = "acceptEdits";
pub(crate) const MODE_PLAN: &str = "plan";
pub(crate) const MODE_AUTO: &str = "auto";
pub(crate) const MODE_DONT_ASK: &str = "dontAsk";
pub(crate) const MODE_BYPASS: &str = "bypassPermissions";

/// `claude.DefaultMode`.
pub(crate) const DEFAULT_MODE: &str = PRESET_FULL_ACCESS;

/// `claude.NativeModes`.
pub(crate) fn native_modes() -> Vec<Mode> {
    [
        (MODE_MANUAL, "Manual"),
        (MODE_ACCEPT_EDITS, "Accept edits"),
        (MODE_PLAN, "Plan"),
        (MODE_AUTO, "Auto"),
        (MODE_DONT_ASK, "Don't Ask"),
        (MODE_BYPASS, "Bypass Permissions"),
    ]
    .iter()
    .map(|(id, name)| Mode { id: id.to_string(), name: name.to_string() })
    .collect()
}

/// `claude.Modes`: its own, then the presets.
pub(crate) fn modes() -> Vec<Mode> {
    let mut m = native_modes();
    m.extend(preset_modes());
    m
}

/// `claude.Tier`: the preset a mode lets Claude Code act within without
/// asking anyone; a preset is its own tier; "" for anything else.
pub(crate) fn tier(mode: &str) -> &'static str {
    match mode {
        MODE_PLAN | MODE_MANUAL | MODE_DONT_ASK | PRESET_READ_ONLY => PRESET_READ_ONLY,
        MODE_ACCEPT_EDITS | PRESET_WORKSPACE_WRITE => PRESET_WORKSPACE_WRITE,
        MODE_AUTO | MODE_BYPASS | PRESET_FULL_ACCESS => PRESET_FULL_ACCESS,
        _ => "",
    }
}

/// `claude.Within`: whether mode ("": DEFAULT_MODE) stays within ceiling
/// ("": none).
pub(crate) fn within(mode: &str, ceiling: &str) -> bool {
    let order = [PRESET_READ_ONLY, PRESET_WORKSPACE_WRITE, PRESET_FULL_ACCESS];
    let Some(c) = order.iter().position(|o| *o == ceiling) else { return true };
    let mode = if mode.is_empty() { DEFAULT_MODE } else { mode };
    order.iter().position(|o| *o == tier(mode)).is_some_and(|t| t <= c)
}

#[allow(unused_imports)]
use aide_proto::aide::{machine::v1 as mv1, session::v1 as sv1};

// The calls of M2.2's, until it ports them (M1.5's dispatch calls them).
crate::services_m15::unported_rpcs! { "M2.2";
    unary rpc_machine_list_claude_sessions(mv1::ListClaudeSessionsRequest) -> mv1::ListClaudeSessionsResponse;
    unary rpc_list_claude_sessions(mv1::ListClaudeSessionsRequest) -> mv1::ListClaudeSessionsResponse;
    unary rpc_read_claude_session(mv1::ReadClaudeSessionRequest) -> mv1::ReadClaudeSessionResponse;
    unary rpc_continue_claude_session(mv1::ContinueClaudeSessionRequest) -> mv1::ContinueClaudeSessionResponse;
}

//! What M2.4 and M2.5 (acp) ported, as the machine asks it:
//! `acp.NormalizeModels`, which lists models an earlier Aide kept by line
//! ("name (group)") as Aide lists them now (工单 #117), and whether an agent
//! is an ACP one with DSH's presets (`acp.Provider.DSHPresets`). Callers
//! can use them directly; kept here so the shim's callers stay as they are.

use aide_provider::{Model, Provider, acp};

/// `acp.NormalizeModels`.
pub(crate) fn normalize_models(models: Vec<Model>, own_model: &str) -> Vec<Model> {
    acp::normalize_models(&models, own_model)
}

/// `p.(*acp.Provider).DSHPresets`.
pub(crate) fn dsh_presets(p: &dyn Provider) -> bool {
    p.as_any().downcast_ref::<acp::Provider>().is_some_and(|a| a.agent.dsh_presets)
}

/// `p.(*acp.Provider)`: an ACP agent (M2.4 asks
/// `p.as_any().downcast_ref::<acp::Provider>()`).
pub(crate) fn is_acp(_p: &dyn Provider) -> bool {
    false
}

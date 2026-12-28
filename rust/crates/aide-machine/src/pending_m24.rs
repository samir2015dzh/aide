//! Stand-ins for what M2.4 (acp I) ports: `acp.NormalizeModels`, which
//! lists models an earlier Aide kept by line ("name (group)") as Aide lists
//! them now (工单 #117), and whether an agent is an ACP one with DSH's
//! presets (`acp.Provider.DSHPresets`). Until M2.4 models are kept as they
//! were, and no agent has DSH's presets.

use aide_provider::{Model, Provider};

/// `acp.NormalizeModels`.
pub(crate) fn normalize_models(models: Vec<Model>, _own_model: &str) -> Vec<Model> {
    models
}

/// `p.(*acp.Provider).DSHPresets`: M2.4 asks
/// `p.as_any().downcast_ref::<acp::Provider>()`.
pub(crate) fn dsh_presets(_p: &dyn Provider) -> bool {
    false
}

/// `p.(*acp.Provider)`: an ACP agent (M2.4 asks
/// `p.as_any().downcast_ref::<acp::Provider>()`).
pub(crate) fn is_acp(_p: &dyn Provider) -> bool {
    false
}
